use super::Streams;
use super::context::refuse_seat_host;
use super::exe_watch::ExeWatch;
use super::home::{
    CliEnv, HostLastError, InstallationHome, PauseState, RegisteredEntry, RegisteredInstance,
    try_lock_host_with_retry,
};
use super::host::{
    HostMode, HostSession, ensure_trail_initialized, load_host_state, mint_clock_power,
};
use super::refusal::{cli_refusal, render_refusal};
use super::turn_pool::NewTurns;
use core::time::Duration;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::PathBuf;
use telar_core::protocol::{ExactJson, parse_exact_json};
use telar_core::world::Clock;
use telar_powers::clock::ClockPower;
use telar_powers::files::HeldLock;
use telar_powers::process::ExitCode;
use telar_std::host::format_utc_iso;

const DISCOVERY_POLL_MS: i64 = 1_000;
const DISCOVERY_POLL_MS_U64: u64 = 1_000;
const MIN_WAIT_MS: i64 = 10;
const DEFAULT_BACKOFF_BASE_MS: i64 = 5_000;
const MAX_BACKOFF_MS: i64 = 60_000;

struct SupervisedInstance {
    home: InstallationHome,
    config_dir: PathBuf,
    session: Option<HostSession>,
    draining: bool,
    lock: Option<HeldLock>,
    next_due_ms: i64,
    last_poll_ms: i64,
    consecutive_errors: u32,
}

impl SupervisedInstance {
    fn new(reg: RegisteredInstance) -> Self {
        Self {
            home: reg.home,
            config_dir: reg.config_dir,
            session: None,
            draining: false,
            lock: None,
            next_due_ms: 0,
            last_poll_ms: DEFAULT_BACKOFF_BASE_MS,
            consecutive_errors: 0,
        }
    }

    fn drop_session(&mut self) {
        self.draining = self.has_turns();
        if !self.draining {
            self.session = None;
        }
    }

    fn has_turns(&self) -> bool {
        self.session.as_ref().is_some_and(HostSession::has_turns)
    }
}

struct Supervisor {
    instances: BTreeMap<String, SupervisedInstance>,
    reported_invalid: BTreeMap<String, String>,
    mode: HostMode,
}

impl Supervisor {
    const fn new(mode: HostMode) -> Self {
        Self {
            instances: BTreeMap::new(),
            reported_invalid: BTreeMap::new(),
            mode,
        }
    }

    fn has_turns(&self) -> bool {
        self.instances.values().any(SupervisedInstance::has_turns)
    }

    fn hold_turns(&mut self, new_turns: NewTurns) {
        for session in self
            .instances
            .values_mut()
            .filter_map(|i| i.session.as_mut())
        {
            session.hold_turns(new_turns);
        }
    }

    fn sync_registered(&mut self, cli_env: &CliEnv, clock: &ClockPower) -> Result<(), String> {
        let entries = InstallationHome::list_registered(cli_env)?;
        let mut active = BTreeMap::new();
        let mut invalid = BTreeMap::new();
        for entry in entries {
            match entry {
                RegisteredEntry::Valid(reg) if reg.paused == PauseState::Active => {
                    active.insert(reg.home.name.clone(), reg);
                }
                RegisteredEntry::Valid(_) => {}
                RegisteredEntry::Invalid { home, error } => {
                    self.record_invalid(&home, &error, clock);
                    invalid.insert(home.name, error);
                }
            }
        }
        self.reported_invalid
            .retain(|name, _| invalid.contains_key(name));
        self.instances
            .retain(|name, inst| active.contains_key(name) || inst.has_turns());
        for (name, reg) in active {
            self.upsert_registered(name, reg);
        }
        Ok(())
    }

    fn record_invalid(&mut self, home: &InstallationHome, error: &str, clock: &ClockPower) {
        if self.reported_invalid.get(&home.name).map(String::as_str) == Some(error) {
            return;
        }
        let now = clock.now_utc_ms().as_i64();
        let record = HostLastError {
            at: now,
            code: String::from("INVALID_REGISTRATION"),
            message: error.to_owned(),
        };
        drop(home.write_last_error(&record));
        append_stamped(home, clock, &record);
        self.reported_invalid
            .insert(home.name.clone(), error.to_owned());
    }

    fn upsert_registered(&mut self, name: String, reg: RegisteredInstance) {
        let Some(existing) = self.instances.get_mut(&name) else {
            self.instances.insert(name, SupervisedInstance::new(reg));
            return;
        };
        if existing.config_dir != reg.config_dir {
            existing.config_dir = reg.config_dir;
            existing.drop_session();
            existing.next_due_ms = 0;
        }
    }

    fn tick(&mut self, cli_env: &CliEnv, clock: &ClockPower) -> Result<(), String> {
        self.sync_registered(cli_env, clock)?;
        let names: Vec<String> = self.instances.keys().cloned().collect();
        for name in names {
            self.tick_named(&name, clock);
        }
        Ok(())
    }

    fn tick_named(&mut self, name: &str, clock: &ClockPower) {
        let now = clock.now_utc_ms().as_i64();
        let Some(inst) = self.instances.get_mut(name) else {
            return;
        };
        if now < inst.next_due_ms {
            return;
        }
        match inst.home.read_host_meta() {
            Ok(Some(meta)) if meta.paused == PauseState::Active => {
                if inst.config_dir != meta.config_dir {
                    inst.config_dir = meta.config_dir;
                    inst.drop_session();
                }
                if inst.draining {
                    drain_instance(inst, clock);
                } else {
                    tick_instance(inst, clock, self.mode);
                }
            }
            _ if inst.has_turns() => drain_instance(inst, clock),
            Ok(_) => {
                self.instances.remove(name);
            }
            Err(error) => {
                let home = inst.home.clone();
                self.instances.remove(name);
                self.record_invalid(&home, &error, clock);
            }
        }
    }

    fn next_wait_ms(&self, now: i64) -> u64 {
        let cap = now.saturating_add(DISCOVERY_POLL_MS);
        let earliest = self
            .instances
            .values()
            .map(|inst| inst.next_due_ms)
            .min()
            .map_or(cap, |due| due.min(cap));
        let wait = earliest.saturating_sub(now).max(MIN_WAIT_MS);
        u64::try_from(wait).unwrap_or(DISCOVERY_POLL_MS_U64)
    }
}

pub(super) fn cmd_host_all<O: Write, E: Write>(
    mode: HostMode,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if let Err(refusal) = refuse_seat_host(cli_env, "host") {
        return streams.refused(&refusal);
    }
    let clock = match mint_clock_power() {
        Ok(clock) => clock,
        Err(msg) => return streams.failed(&msg),
    };
    let mut supervisor = Supervisor::new(mode);
    match mode {
        HostMode::Once => match supervisor.tick(cli_env, &clock) {
            Ok(()) => Ok(ExitCode::SUCCESS),
            Err(msg) => streams.failed(&msg),
        },
        HostMode::Loop => {
            let mut watch = ExeWatch::start(&cli_env.argv);
            loop {
                if let Some(watch) = watch.as_mut() {
                    let new_turns =
                        watch.reexec_if_replaced(streams.err, || supervisor.has_turns())?;
                    supervisor.hold_turns(new_turns);
                }
                if let Err(msg) = supervisor.tick(cli_env, &clock) {
                    writeln!(streams.err, "{msg}")?;
                }
                let wait_ms = supervisor.next_wait_ms(clock.now_utc_ms().as_i64());
                clock.wait_interval(Duration::from_millis(wait_ms));
            }
        }
    }
}

fn drain_instance(inst: &mut SupervisedInstance, clock: &ClockPower) {
    let mut log = StampedLines::new(clock);
    let result = inst
        .session
        .as_mut()
        .map_or(Ok(()), |s| s.collect_turns(clock, &mut log, HostMode::Loop));
    if !log.buf.is_empty() {
        drop(
            inst.home
                .append_host_log(&String::from_utf8_lossy(&log.buf)),
        );
    }
    if let Err(msg) = result {
        record_fault(inst, clock, &msg);
        return;
    }
    if inst.draining && !inst.has_turns() {
        inst.drop_session();
    }
    let now = clock.now_utc_ms().as_i64();
    inst.next_due_ms = now.saturating_add(inst.last_poll_ms);
}

fn tick_instance(inst: &mut SupervisedInstance, clock: &ClockPower, mode: HostMode) {
    if !acquire_lock(inst, clock) {
        return;
    }
    let mut log = StampedLines::new(clock);
    let result = run_instance_pass(inst, &mut log, mode);
    if !log.buf.is_empty() {
        let text = String::from_utf8_lossy(&log.buf);
        drop(inst.home.append_host_log(&text));
    }
    match result {
        Ok(poll_ms) => {
            inst.consecutive_errors = 0;
            inst.last_poll_ms = i64::try_from(poll_ms).unwrap_or(DEFAULT_BACKOFF_BASE_MS);
            drop(inst.home.clear_last_error());
            inst.next_due_ms = clock
                .now_utc_ms()
                .as_i64()
                .saturating_add(inst.last_poll_ms);
        }
        Err(msg) => {
            inst.drop_session();
            record_fault(inst, clock, &msg);
        }
    }
}

struct StampedLines<'c> {
    buf: Vec<u8>,
    clock: &'c ClockPower,
    at_line_start: bool,
}

impl<'c> StampedLines<'c> {
    const fn new(clock: &'c ClockPower) -> Self {
        Self {
            buf: Vec::new(),
            clock,
            at_line_start: true,
        }
    }
}

impl Write for StampedLines<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for line in buf.split_inclusive(|b| *b == b'\n') {
            if self.at_line_start {
                let stamp = format_utc_iso(self.clock.now_utc_ms().as_i64());
                self.buf.extend_from_slice(stamp.as_bytes());
                self.buf.push(b' ');
            }
            self.buf.extend_from_slice(line);
            self.at_line_start = line.ends_with(b"\n");
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn acquire_lock(inst: &mut SupervisedInstance, clock: &ClockPower) -> bool {
    if inst.lock.is_some() {
        return true;
    }
    let state = match inst.home.state_files() {
        Ok(state) => state,
        Err(msg) => {
            record_fault(inst, clock, &msg);
            return false;
        }
    };
    if let Err(err) = state.ensure_root() {
        record_fault(inst, clock, &format!("HOME_ERROR: {err}"));
        return false;
    }
    match try_lock_host_with_retry(&state, clock) {
        Ok(Some(held)) => {
            inst.lock = Some(held);
            true
        }
        Ok(None) => {
            inst.next_due_ms = clock
                .now_utc_ms()
                .as_i64()
                .saturating_add(DISCOVERY_POLL_MS);
            false
        }
        Err(msg) => {
            record_fault(inst, clock, &msg);
            false
        }
    }
}

fn run_instance_pass(
    inst: &mut SupervisedInstance,
    log: &mut impl Write,
    mode: HostMode,
) -> Result<u64, String> {
    if inst.session.is_none() {
        let loaded = load_host_state(&inst.config_dir)?;
        if loaded.config.name != inst.home.name {
            return Err(render_refusal(&cli_refusal(
                "CONFIG_NAME_CHANGED",
                format!(
                    "host.json names {} but telar.config.ts names {}",
                    inst.home.name, loaded.config.name
                ),
                "Run telar check in the configuration directory to re-register it.",
            )));
        }
        inst.home.ensure_data_and_state_dirs()?;
        inst.home
            .record_disk_budget(loaded.config.disk_budget_bytes)?;
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &inst.home)?;
        let dir = inst.config_dir.clone();
        let session = HostSession::from_loaded(dir, loaded, inst.home.clone(), None);
        inst.session = Some(match mode {
            HostMode::Once => session.join_turns(),
            HostMode::Loop => session,
        });
    }
    let Some(session) = inst.session.as_mut() else {
        return Err(String::from("HOST_ERROR: host state failed to load"));
    };
    let _ = session.run_pass(log)?;
    Ok(session.poll_interval_ms())
}

fn append_stamped(home: &InstallationHome, clock: &ClockPower, record: &HostLastError) {
    let mut log = StampedLines::new(clock);
    if writeln!(log, "{}: {}", record.code, record.message).is_ok() {
        drop(home.append_host_log(&String::from_utf8_lossy(&log.buf)));
    }
}

fn record_fault(inst: &mut SupervisedInstance, clock: &ClockPower, msg: &str) {
    let now = clock.now_utc_ms().as_i64();
    inst.consecutive_errors = inst.consecutive_errors.saturating_add(1);
    let (code, message) = parse_error_parts(msg);
    let record = HostLastError {
        at: now,
        code,
        message,
    };
    drop(inst.home.write_last_error(&record));
    append_stamped(&inst.home, clock, &record);
    let shift = inst.consecutive_errors.saturating_sub(1).min(4);
    let base = inst
        .last_poll_ms
        .clamp(MIN_WAIT_MS, DEFAULT_BACKOFF_BASE_MS);
    let factor = 1_i64.checked_shl(shift).unwrap_or(16);
    let backoff = base.saturating_mul(factor).min(MAX_BACKOFF_MS);
    inst.next_due_ms = now.saturating_add(backoff);
}

fn parse_error_parts(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if let Ok(parsed) = parse_exact_json(trimmed)
        && let (Some(code), Some(message)) = (
            parsed.get("code").and_then(ExactJson::as_str),
            parsed.get("message").and_then(ExactJson::as_str),
        )
    {
        return (code.to_owned(), message.to_owned());
    }
    if let Some((head, rest)) = trimmed.split_once(": ")
        && !head.is_empty()
        && head
            .chars()
            .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
    {
        return (head.to_owned(), rest.to_owned());
    }
    (String::from("HOST_ERROR"), trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{StampedLines, Supervisor};
    use crate::cli::lib::Streams;
    use crate::cli::lib::args::Format;
    use crate::cli::lib::config_update::cmd_update;
    use crate::cli::lib::home::{CliEnv, InstallationHome, PauseState, Terminal};
    use crate::cli::lib::host::{HostMode, HostSession, mint_clock_power};
    use crate::cli::lib::host_runner_test::crash_seam::{GroupGoneGate, set_gate};
    use crate::cli::lib::host_runner_test::unresolved_launch_crash::{
        work_recorded, write_two_step_custom_end_team,
    };
    use std::fs;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use telar_powers::process::ExitCode;
    use telar_scratch::scratch;

    fn utc_stamped(line: &str) -> bool {
        let shape = "0000-00-00T00:00:00.000Z ";
        line.len() > shape.len()
            && line
                .chars()
                .zip(shape.chars())
                .all(|(c, s)| if s == '0' { c.is_ascii_digit() } else { c == s })
    }

    #[test]
    fn stamped_lines_stamps_each_line_as_it_starts() {
        let clock = mint_clock_power().unwrap();
        let mut log = StampedLines::new(&clock);
        write!(log, "first\nsecond ha").unwrap();
        writeln!(log, "lf").unwrap();
        let text = String::from_utf8(log.buf).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines.iter().all(|l| utc_stamped(l)), "{text}");
        assert!(
            lines[0].ends_with("Z first") && lines[1].ends_with("Z second half"),
            "{text}"
        );
    }

    fn test_env(root: &Path) -> CliEnv {
        CliEnv {
            xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
            home: None,
            telar_seat: None,
            cwd: None,
            explicit_instance: None,
            terminal: Terminal::default(),
            argv: Vec::new(),
        }
    }

    fn tick_due(sup: &mut Supervisor, name: &str) {
        if let Some(inst) = sup.instances.get_mut(name) {
            inst.next_due_ms = 0;
        }
        sup.tick_named(name, &mint_clock_power().unwrap());
    }

    fn register_gated_team(root: &Path, env: &CliEnv) -> (InstallationHome, PathBuf) {
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        let cnt = write_two_step_custom_end_team(&team);
        let mut streams = Streams {
            out: &mut Vec::new(),
            err: &mut Vec::new(),
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("acme", env).unwrap();
        home.ensure_created(&team).unwrap();
        home.set_paused(PauseState::Active).unwrap();
        (home, cnt)
    }

    #[test]
    fn pause_mid_turn_keeps_the_turn_and_lock_and_resume_launches_no_second_turn() {
        let root = scratch("multi-host-pause-mid-turn").unwrap();
        let env = test_env(&root);
        let (home, cnt) = register_gated_team(&root, &env);
        let (reached, gone) = mpsc::channel();
        let (release, held) = mpsc::channel();
        set_gate(GroupGoneGate {
            reached,
            release: held,
        });
        let mut sup = Supervisor::new(HostMode::Loop);
        sup.sync_registered(&env, &mint_clock_power().unwrap())
            .unwrap();
        tick_due(&mut sup, "acme");
        gone.recv().unwrap();

        home.set_paused(PauseState::Paused).unwrap();
        tick_due(&mut sup, "acme");
        assert!(sup.instances.contains_key("acme"));
        assert!(home.state_dir.join("host.lock").exists());

        home.set_paused(PauseState::Active).unwrap();
        tick_due(&mut sup, "acme");
        assert_eq!(fs::read_to_string(&cnt).unwrap().trim(), "1");
        assert_eq!(work_recorded(&home), 0);

        release.send(()).unwrap();
        let inst = sup.instances.get_mut("acme").unwrap();
        inst.session = inst.session.take().map(HostSession::join_turns);
        tick_due(&mut sup, "acme");
        assert_eq!(work_recorded(&home), 1);
        assert_eq!(fs::read_to_string(&cnt).unwrap().trim(), "1");
    }

    #[test]
    fn tick_named_skips_and_drops_instance_paused_before_its_pass() {
        let root = scratch("multi-host-midtick-pause").unwrap();
        let env = test_env(&root);
        let home = InstallationHome::resolve("alpha", &env).unwrap();
        home.ensure_created(&root.join("missing-checkout")).unwrap();
        home.set_paused(PauseState::Active).unwrap();
        let clock = mint_clock_power().unwrap();
        let mut sup = Supervisor::new(HostMode::Loop);
        sup.sync_registered(&env, &clock).unwrap();
        assert!(sup.instances.contains_key("alpha"));

        home.set_paused(PauseState::Paused).unwrap();
        sup.tick_named("alpha", &clock);
        assert!(!sup.instances.contains_key("alpha"));
        assert!(!home.state_dir.join("host.lock").exists());
        assert!(home.read_last_error().unwrap().is_none());
    }

    #[test]
    fn tick_named_drops_removed_registration_without_recreating_host_json() {
        let root = scratch("multi-host-removed-reg").unwrap();
        let env = test_env(&root);
        let home = InstallationHome::resolve("alpha", &env).unwrap();
        home.ensure_created(&root.join("missing-checkout")).unwrap();
        home.set_paused(PauseState::Active).unwrap();
        let clock = mint_clock_power().unwrap();
        let mut sup = Supervisor::new(HostMode::Loop);
        sup.sync_registered(&env, &clock).unwrap();
        assert!(sup.instances.contains_key("alpha"));

        let meta_path = home.config_dir.join("host.json");
        fs::remove_file(&meta_path).unwrap();
        sup.tick_named("alpha", &clock);
        assert!(!sup.instances.contains_key("alpha"));
        assert!(!meta_path.exists());
        assert!(!home.state_dir.join("host.lock").exists());
    }
}

#![cfg(test)]
#![expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]

use crate::host_runners::tests::World;
use assert_cmd::Command;
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use telar_cli::cli::{StatusScope, WatchEnv, WatchSource, watch_status_with_source};
use telar_core::protocol::sha256_hex;
use telar_core::world::{GrantIssuer, PowerKind};
use telar_powers::files::FilesPower;
use telar_powers::process::ExitCode;
use telar_scenario::fixture::{Applied, Stdio, apply, installation, write_trail};
pub(super) use telar_scratch::TemporaryMode;
use telar_scratch::{Scratch, scratch};

pub(super) fn watch_single(
    env: WatchEnv,
    source: impl WatchSource,
    out: &mut Vec<u8>,
    err: &mut Vec<u8>,
) -> ExitCode {
    watch_status_with_source(env, StatusScope::Single, source, out, err).unwrap()
}

pub(super) fn files_at(dir: &Path) -> FilesPower {
    let kind = PowerKind::Files {
        root: dir.display().to_string(),
    };
    let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
    FilesPower::from_grant(grant).unwrap()
}

pub(super) fn pass_wakeup(w: &World) -> impl Fn() {
    entry_wakeup(&w.xdg[2].join("telar/acme/last-pass.json"))
}

#[cfg(target_os = "macos")]
fn entry_wakeup(path: &Path) -> impl Fn() + use<> {
    use kqueue::{EventFilter, FilterFlag, Watcher};

    let mut queue = Watcher::new().unwrap();
    queue
        .add_filename(
            path.parent().unwrap(),
            EventFilter::EVFILT_VNODE,
            FilterFlag::NOTE_WRITE,
        )
        .unwrap();
    queue.watch().unwrap();
    move || assert!(!queue.poll_forever(None).unwrap().is_err())
}

#[cfg(not(target_os = "macos"))]
fn entry_wakeup(path: &Path) -> impl Fn() + use<> {
    let events = files_at(path.parent().unwrap())
        .watch(path.file_name().unwrap().to_str().unwrap())
        .unwrap();
    move || {
        events.recv().unwrap();
    }
}

pub(super) fn wait_on_pass<T>(w: &World, read: impl Fn() -> Option<T>) -> T {
    if let Some(result) = read() {
        return result;
    }
    let wakeup = pass_wakeup(w);
    loop {
        if let Some(result) = read() {
            return result;
        }
        wakeup();
    }
}

pub(super) fn wait_for_entry(path: &Path) {
    if path.exists() {
        return;
    }
    let wakeup = entry_wakeup(path);
    while !path.exists() {
        wakeup();
    }
}

const EXPLORE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../telar-scenario/tests/fixtures/explore"
);

pub(super) fn telar_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_telar"))
}

pub(super) fn telar_process() -> process::Command {
    #[expect(
        clippy::disallowed_methods,
        reason = "the one builder that runs the compiled telar binary in tests"
    )]
    let mut cmd = process::Command::new(telar_bin());
    cmd.env_clear().env("PATH", "/usr/bin:/bin");
    cmd
}

pub(super) fn world_process(w: &World, exe: &Path) -> process::Command {
    #[expect(
        clippy::disallowed_methods,
        reason = "runs the compiled telar host or its re-exec probe in an isolated test world"
    )]
    let mut cmd = process::Command::new(exe);
    cmd.current_dir(&w.dir)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", w.bin.display()))
        .env("XDG_CONFIG_HOME", &w.xdg[0])
        .env("XDG_DATA_HOME", &w.xdg[1])
        .env("XDG_STATE_HOME", &w.xdg[2])
        .env(
            "XDG_CACHE_HOME",
            shared_cache_dir(w.xdg[2].with_file_name("xdg-cache")),
        );
    cmd
}

pub(super) fn telar_cmd() -> Command {
    Command::from_std(telar_process())
}

pub(super) fn without_ambient_telar(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    for (key, _) in env::vars_os() {
        if key.to_string_lossy().starts_with("TELAR_") {
            cmd.env_remove(key);
        }
    }
    cmd
}

pub(super) fn shared_cache_dir(fallback: PathBuf) -> PathBuf {
    env::var_os("TELAR_TEST_CACHE_DIR").map_or(fallback, PathBuf::from)
}

pub(super) struct Home {
    pub(super) root: Scratch,
    cache: Scratch,
    pub(super) config: PathBuf,
    pub(super) name: String,
}

impl Home {
    pub(super) fn new(tag: &str, name: &str) -> Self {
        let root = scratch(tag).unwrap();
        let cache = scratch(&format!("{tag}-cache")).unwrap();
        let config = root.join("team");
        fs::create_dir_all(&config).unwrap();
        let home = Self {
            root,
            cache,
            config,
            name: name.to_owned(),
        };
        let host_dir = home.root.join("xdg-config/telar").join(name);
        fs::create_dir_all(&host_dir).unwrap();
        let host = json!({"format": "telar.home/1", "name": name, "configDir": home.config.canonicalize().unwrap()});
        fs::write(host_dir.join("host.json"), format!("{host}\n")).unwrap();
        home
    }

    pub(super) fn installed(tag: &str, name: &str, module: &str) -> Self {
        let home = Self::new(tag, name);
        fs::write(home.config.join("installation.mjs"), module).unwrap();
        home.telar()
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        home
    }

    pub(super) fn fixture(tag: &str) -> Self {
        Self::installed(tag, "fixture", &installation(&[]))
    }

    pub(super) fn checkable(tag: &str) -> Self {
        let read = |file: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(format!("{EXPLORE}/{file}")).unwrap()).unwrap()
        };
        let mut scenario = read("clean.scenario.json");
        scenario["spec"] = read("clean.spec.json");
        Self::installed(tag, "fixture", &installation(&[scenario]))
    }

    pub(super) fn state_dir(&self) -> PathBuf {
        self.root.join("xdg-state/telar").join(&self.name)
    }

    pub(super) fn share_dir(&self) -> PathBuf {
        let data = self.root.join("xdg-data/telar").join(&self.name);
        fs::create_dir_all(&data).unwrap();
        data
    }

    pub(super) fn trail(&self) -> PathBuf {
        self.root
            .join("xdg-data/telar")
            .join(&self.name)
            .join("trail.sqlite")
    }

    pub(super) fn place(&self, scenario: &Path, plugins: &[Stdio<'_>]) -> PathBuf {
        let trail = self.trail();
        let data = trail.parent().unwrap();
        fs::create_dir_all(data).unwrap();
        for file in ["trail.sqlite", "trail.sqlite-wal", "trail.sqlite-shm"] {
            if data.join(file).exists() {
                fs::remove_file(data.join(file)).unwrap();
            }
        }
        write_trail(scenario, &trail, plugins).unwrap();
        trail
    }

    pub(super) fn place_value(&self, scenario: &Value, plugins: &[Stdio<'_>]) -> PathBuf {
        let path = self.root.join("seed.scenario.json");
        fs::write(&path, scenario.to_string()).unwrap();
        self.place(&path, plugins)
    }

    pub(super) fn apply(&self, spec: Option<&Value>, inputs: &[Value]) -> Applied {
        let trail = self.trail();
        fs::create_dir_all(trail.parent().unwrap()).unwrap();
        let applied = apply(&trail, spec, inputs, &[]).unwrap();
        assert_eq!(applied.refusal, None, "{applied:?}");
        applied
    }

    pub(super) fn telar(&self) -> Command {
        let mut cmd = telar_cmd();
        cmd.current_dir(&self.config)
            .env(
                "XDG_CACHE_HOME",
                shared_cache_dir(self.cache.join("xdg-cache")),
            )
            .env("XDG_CONFIG_HOME", self.root.join("xdg-config"))
            .env("XDG_DATA_HOME", self.root.join("xdg-data"))
            .env("XDG_STATE_HOME", self.root.join("xdg-state"));
        cmd
    }

    pub(super) fn seat(&self, seat: &str) -> Command {
        let mut cmd = self.telar();
        cmd.env("TELAR_SEAT", format!("{}/{seat}", self.name));
        cmd
    }
}

pub(super) fn send_hook_installation(verdict: &str) -> String {
    format!(
        r#"const verdict = {verdict};
export const guild = {{ config: (settings) => settings }};
export const declare = {{ type: "declare", v: 1, name: "guild", capabilities: [], opens: [], fills: ["hook:guild.send"], wraps: [] }};
export function call(frame) {{
  const answer = (value) => ({{ type: "answer", id: frame.id, value }});
  if (frame.point === "install:admit" || frame.point === "install:pack") return answer([]);
  if (frame.point === "install:spec") return answer(null);
  if (frame.point === "install:test") return answer([]);
  if (frame.point === "hook:guild.send") return answer(verdict(frame));
  return {{ type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point }};
}}
"#
    )
}

pub(super) fn parse_refusal(stdout: &[u8]) -> Value {
    let text = String::from_utf8_lossy(stdout);
    let body = text
        .strip_prefix("error: ")
        .unwrap_or_else(|| panic!("not a refusal: {text}"))
        .trim_end_matches('\n');
    let (body, guide) = body
        .split_once("\n  guide: ")
        .map_or((body, None), |(head, guide)| (head, Some(guide)));
    let (head, fix) = body.split_once("\n  try: ").unwrap_or((body, ""));
    let (message, code) = head
        .rsplit_once(" (")
        .and_then(|(message, code)| Some((message, code.strip_suffix(')')?)))
        .unwrap_or_else(|| panic!("refusal without a code: {text}"));
    let mut shown = json!({ "code": code, "message": message, "fix": fix });
    if let Some(guide) = guide {
        shown["guide"] = json!(guide);
    }
    shown
}

fn acme_documents(w: &World, module: &str) -> [(PathBuf, Value); 2] {
    let lock = json!({
        "format": "telar.lock/1",
        "imports": [{"source": "./installation.ts", "sha256": sha256_hex(module)}],
    });
    let home = json!({
        "format": "telar.home/1",
        "name": "acme",
        "configDir": w.dir.canonicalize().unwrap(),
        "diskBudgetBytes": 53_687_091_200_u64,
        "paused": true,
    });
    [
        (w.dir.join("telar.lock"), lock),
        (w.xdg[0].join("telar/acme/host.json"), home),
    ]
}

pub(super) fn install_local_acme(w: &World, module: &str) {
    fs::write(w.dir.join("installation.ts"), module).unwrap();
    for (path, document) in acme_documents(w, module) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_vec_pretty(&document).unwrap()).unwrap();
    }
}

pub(super) fn assert_acme_init(module: &str) {
    let w = World::new("acme-init");
    fs::write(w.dir.join("installation.ts"), module).unwrap();
    w.telar()
        .args(["init", "./installation.ts"])
        .assert()
        .code(0);
    for (path, document) in acme_documents(&w, module) {
        let actual: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(actual, document);
    }
}

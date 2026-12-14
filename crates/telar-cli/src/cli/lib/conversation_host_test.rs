#[cfg(test)]
pub(in crate::cli::lib) mod kit {
    use super::super::super::HostSession;
    use crate::cli::lib::conversation_host::{Authority, ConversationDriver, ConversationService};
    use crate::cli::lib::home::files_for_dir;
    use core::time::Duration;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::files::{Lines, PeerRead, UnixEndpoint, UnixPeer};

    struct Echo {
        io: UnixEndpoint,
        peers: Vec<(UnixPeer, Lines)>,
    }

    impl ConversationDriver for Echo {
        fn turn(&mut self, now_ms: i64) -> usize {
            let mut work = 0_usize;
            while let Ok(Some(peer)) = self.io.accept() {
                self.peers.push((peer, Lines::default()));
                work = work.saturating_add(1);
            }
            self.peers
                .retain_mut(|(peer, lines)| echo(peer, lines, now_ms, &mut work));
            work
        }

        fn wait(&self, timeout: Duration) {
            let peers: Vec<(&UnixPeer, bool)> =
                self.peers.iter().map(|(p, _)| (p, false)).collect();
            self.io.wait(&peers, timeout).unwrap();
        }

        fn set_authority(&mut self, _: Authority) {}
    }

    fn echo(peer: &mut UnixPeer, lines: &mut Lines, now_ms: i64, work: &mut usize) -> bool {
        let mut chunk = [0_u8; 4096];
        let read = peer.read_some(&mut chunk);
        if let Ok(PeerRead::Data(n)) = read {
            lines.feed(&chunk[..n], now_ms);
            *work = work.saturating_add(n);
        }
        while let Some(Ok(line)) = lines.next_line(4096, now_ms) {
            drop(peer.write_some(format!("ok {line}\n").as_bytes()));
        }
        matches!(read, Ok(PeerRead::Data(_) | PeerRead::Pending))
    }

    pub(in crate::cli::lib) fn socket(state: &Path) -> PathBuf {
        state.join("conversation/host.sock")
    }

    pub(in crate::cli::lib) fn serve(session: &mut HostSession, state: &Path) {
        let files = files_for_dir(state).unwrap();
        let echo = Echo {
            io: UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap(),
            peers: Vec::new(),
        };
        let clock = Box::new(ManualClock::new(TimestampMs::new(0)));
        session.conversation.service =
            Some(ConversationService::start(Box::new(echo), clock).unwrap());
    }

    pub(in crate::cli::lib) fn ping(state: &Path, word: &str) -> String {
        let stream = UnixStream::connect(socket(state)).unwrap();
        (&stream).write_all(format!("{word}\n").as_bytes()).unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        line
    }

    pub(in crate::cli::lib) fn stalled(state: &Path) -> UnixStream {
        let stream = UnixStream::connect(socket(state)).unwrap();
        (&stream).write_all(b"{\"auth\":\"telar.conv").unwrap();
        stream
    }
}

#[cfg(test)]
mod tests {
    use super::kit::{ping, serve, socket, stalled};
    use crate::cli::lib::exe_watch::ExecGate;
    use crate::cli::lib::home::{HOST_LOCK, InstallationHome, files_for_dir};
    use crate::cli::lib::host::{
        HostSession, ensure_trail_initialized, hold_host_lock, load_host_state,
    };
    use crate::cli::lib::host_runner_test::unresolved_launch_crash::{
        gated_team, session_pass, test_cli_env, work_recorded,
    };
    use std::fs::{File, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::thread;
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{scratch, socket_dir};

    const NOW: i64 = 1_797_069_595_000;

    fn locked(home: &InstallationHome) -> bool {
        files_for_dir(&home.state_dir)
            .unwrap()
            .is_locked(HOST_LOCK)
            .unwrap()
    }

    fn session(team: &Path, home: &InstallationHome) -> HostSession {
        let loaded = load_host_state(team).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, home).unwrap();
        let lock = hold_host_lock(home).unwrap();
        HostSession::from_loaded(team.to_path_buf(), loaded, home.clone(), Some(lock)).join_turns()
    }

    #[test]
    fn a_session_pass_collects_its_turn_beside_a_stalled_peer() {
        let root = scratch("conv-host-stalled").unwrap();
        let (team, home, _) = gated_team(&root, &test_cli_env(&root));
        let mut session = session(&team, &home);
        let state = socket_dir("conv-host-stalled").unwrap();
        serve(&mut session, &state);
        let stuck = stalled(&state);
        session_pass(&mut session, NOW);
        assert_eq!(work_recorded(&home), 1);
        assert_eq!(ping(&state, "after"), "ok after\n");
        drop(stuck);
    }

    #[test]
    fn stop_closes_the_service_before_the_lock_and_drop_closes_both() {
        let root = scratch("conv-host-stop").unwrap();
        let (team, home, _) = gated_team(&root, &test_cli_env(&root));
        let mut first = session(&team, &home);
        let state = socket_dir("conv-host-stop").unwrap();
        serve(&mut first, &state);
        first
            .stop(&ManualClock::new(TimestampMs::new(NOW)), &mut Vec::new())
            .unwrap();
        assert!(!socket(&state).exists());
        assert!(locked(&home));
        drop(first);
        assert!(!locked(&home));
        let mut second = session(&team, &home);
        serve(&mut second, &state);
        assert_eq!(ping(&state, "fresh"), "ok fresh\n");
        second.close_conversation();
        assert!(!socket(&state).exists());
        assert!(!second.park());
        serve(&mut second, &state);
        drop(second);
        assert!(!socket(&state).exists());
        assert!(!locked(&home));
    }

    fn pass_err(session: &mut HostSession, clock: &ManualClock) -> String {
        let mut err = Vec::new();
        session.run_pass_with_clock(clock, &mut err).unwrap();
        String::from_utf8_lossy(&err).into_owned()
    }

    struct RestoreMode(File, Permissions);

    impl RestoreMode {
        fn set(path: &Path, mode: u32) -> Self {
            let file = File::open(path).unwrap();
            let prev = file.metadata().unwrap().permissions();
            file.set_permissions(Permissions::from_mode(mode)).unwrap();
            Self(file, prev)
        }
    }

    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let res = self.0.set_permissions(self.1.clone());
            if !thread::panicking() {
                res.unwrap();
            }
        }
    }

    #[test]
    fn conversation_requests_sync_failure_refusal_recovers_notice_once() {
        use crate::cli::lib::conversation_auth::Binding;
        use crate::cli::lib::conversation_requests::{
            ConversationRequests, Reason, Receipt, Target,
        };

        let root = scratch("conv-req-sync-refusal").unwrap();
        let (team, home, _) = gated_team(&root, &test_cli_env(&root));
        let journal = ConversationRequests::open(&home.state_dir, &home.name);
        let b = Binding {
            instance: home.name.clone(),
            surface: "acme/surface/chat/1".into(),
            seat: "s-000001".into(),
            generation: "gen-1".into(),
        };
        let text = "secret composer payload";
        let target = Target::new("p", "s", "a");
        assert_eq!(
            journal.submit(&b, "r1", &target, text),
            Ok(Receipt::Pending)
        );
        assert_eq!(
            journal.refuse_unnotified("s-000001", Reason::SessionChanged),
            Ok(true)
        );
        let req_dir = home.state_dir.join("requests");
        let guard = RestoreMode::set(&req_dir, 0o300);
        let clock = ManualClock::new(TimestampMs::new(NOW));
        let mut first = session(&team, &home);
        let err1 = pass_err(&mut first, &clock);
        assert!(err1.contains("REQUESTS_BLOCKED"), "{err1}");
        assert!(!err1.contains("conversation request is refused"), "{err1}");
        assert_eq!(work_recorded(&home), 0);
        drop(first);
        drop(guard);
        assert_eq!(journal.reserved("s-000001"), Ok(true));
        let mut second = session(&team, &home);
        let err2 = pass_err(&mut second, &clock);
        let note = "seat s-000001: its conversation request is refused: its session changed";
        assert_eq!(err2.matches(note).count(), 1, "{err2}");
        assert!(!err2.contains(text) && !err2.contains("r1"), "{err2}");
        assert_eq!(journal.reserved("s-000001"), Ok(false));
        assert_eq!(
            journal.status(&b, "r1"),
            Ok(Some(Receipt::Refused(Reason::SessionChanged)))
        );
        let err3 = pass_err(&mut second, &clock);
        assert!(!err3.contains("conversation request is refused"), "{err3}");
        assert_eq!(work_recorded(&home), 1);
    }

    #[test]
    fn conversation_requests_readonly_requests_dir_does_not_duplicate_notice() {
        use crate::cli::lib::conversation_auth::Binding;
        use crate::cli::lib::conversation_requests::{
            ConversationRequests, Reason, Receipt, Target,
        };

        let root = scratch("conv-req-ro-dir").unwrap();
        let (team, home, _) = gated_team(&root, &test_cli_env(&root));
        let journal = ConversationRequests::open(&home.state_dir, &home.name);
        let b = Binding {
            instance: home.name.clone(),
            surface: "acme/surface/chat/1".into(),
            seat: "s-000001".into(),
            generation: "gen-1".into(),
        };
        let text = "secret composer payload";
        let target = Target::new("p", "s", "a");
        assert_eq!(
            journal.submit(&b, "r1", &target, text),
            Ok(Receipt::Pending)
        );
        assert_eq!(
            journal.refuse_unnotified("s-000001", Reason::SessionChanged),
            Ok(true)
        );
        let req_dir = home.state_dir.join("requests");
        let guard = RestoreMode::set(&req_dir, 0o500);
        let clock = ManualClock::new(TimestampMs::new(NOW));
        let mut first = session(&team, &home);
        let err1 = pass_err(&mut first, &clock);
        assert!(err1.contains("REQUESTS_BLOCKED"), "{err1}");
        assert!(!err1.contains("conversation request is refused"), "{err1}");
        assert_eq!(work_recorded(&home), 0);
        assert_eq!(journal.reserved("s-000001"), Ok(true));
        drop(first);
        drop(guard);
        let mut second = session(&team, &home);
        let err2 = pass_err(&mut second, &clock);
        let note = "seat s-000001: its conversation request is refused: its session changed";
        assert_eq!(err2.matches(note).count(), 1, "{err2}");
        assert!(!err2.contains(text) && !err2.contains("r1"), "{err2}");
        assert_eq!(journal.reserved("s-000001"), Ok(false));
        let err3 = pass_err(&mut second, &clock);
        assert!(!err3.contains("conversation request is refused"), "{err3}");
        assert_eq!(work_recorded(&home), 1);
    }
}

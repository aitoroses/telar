#[cfg(test)]
mod tests {
    use crate::conversation_kit::{Echo, authority, ping, socket, stalled};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::sync::{Arc, mpsc};
    use telar_cli::cli::{Authority, ConversationService};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::socket_dir;

    fn start(echo: Echo) -> ConversationService {
        let clock = Box::new(ManualClock::new(TimestampMs::new(1_000)));
        ConversationService::start(Box::new(echo), clock).unwrap()
    }

    fn served(path: &Path) -> BufReader<UnixStream> {
        let stream = UnixStream::connect(path).unwrap();
        (&stream).write_all(b"held\n").unwrap();
        let mut io = BufReader::new(stream);
        let mut line = String::new();
        io.read_line(&mut line).unwrap();
        assert_eq!(line, "ok held\n");
        io
    }

    #[test]
    fn stopping_joins_the_worker_closes_peers_and_a_restart_starts_fresh() {
        let state = socket_dir("life-stop").unwrap();
        let service = start(Echo::bind(&state));
        let mut held = served(&socket(&state));
        drop(service);
        assert!(!socket(&state).exists());
        assert_eq!(held.get_mut().read(&mut [0_u8; 8]).unwrap(), 0);
        let again = Echo::bind(&state);
        let fresh = Arc::clone(&again.seen);
        let service = start(again);
        assert_eq!(ping(&socket(&state), "new"), "ok new\n");
        assert!(fresh.lock().unwrap().is_empty());
        drop(service);
    }

    #[test]
    fn a_handoff_while_the_worker_is_busy_keeps_the_latest_revocation() {
        let state = socket_dir("life-handoff").unwrap();
        let mut echo = Echo::bind(&state);
        let ((entered, reached), (release, held)) = (mpsc::channel(), mpsc::channel());
        echo.gate = Some((entered, held));
        let seen = Arc::clone(&echo.seen);
        let service = start(echo);
        reached.recv().unwrap();
        let revoked = Authority {
            seats: [].into(),
            ..authority("gen-1")
        };
        service.offer(authority("gen-1"));
        service.offer(authority("gen-2"));
        service.offer(revoked.clone());
        release.send(()).unwrap();
        for word in 0..1_000 {
            if !seen.lock().unwrap().is_empty() {
                break;
            }
            assert_eq!(
                ping(&socket(&state), &word.to_string()),
                format!("ok {word}\n")
            );
        }
        assert_eq!(*seen.lock().unwrap(), vec![revoked]);
        drop(service);
    }

    #[test]
    fn a_worker_that_always_has_work_still_stops() {
        let state = socket_dir("life-busy").unwrap();
        let mut echo = Echo::bind(&state);
        echo.busy = true;
        let service = start(echo);
        assert_eq!(ping(&socket(&state), "busy"), "ok busy\n");
        drop(service);
        assert!(!socket(&state).exists());
    }

    #[test]
    fn a_stalled_peer_delays_no_other_peer_and_roots_stay_separate() {
        let (a, b) = (socket_dir("life-a").unwrap(), socket_dir("life-b").unwrap());
        let (first, second) = (start(Echo::bind(&a)), start(Echo::bind(&b)));
        let stuck = stalled(&socket(&a));
        assert_eq!(ping(&socket(&a), "beside"), "ok beside\n");
        drop(first);
        assert!(!socket(&a).exists());
        assert_eq!(ping(&socket(&b), "other"), "ok other\n");
        drop((stuck, second));
        assert!(!socket(&b).exists());
    }
}

#[cfg(test)]
mod host {
    use crate::conversation_kit::{Keys, authority, private_dir};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use telar_cli::cli::{ConversationEndpoint, NoHistory};
    use telar_scratch::socket_dir;

    fn open(dir: &Path, keys: &Keys) -> Result<ConversationEndpoint, String> {
        ConversationEndpoint::open(dir, &keys.host, authority("gen-1"), Box::new(NoHistory))
    }

    #[test]
    fn a_stale_socket_is_reclaimed_and_live_or_foreign_entries_are_refused() {
        let dir = socket_dir("life-stale").unwrap();
        let keys = Keys::new("life-stale");
        let conv = dir.join("conversation");
        private_dir(&conv);
        drop(UnixListener::bind(conv.join("host.sock")).unwrap());
        let live = open(&dir, &keys).unwrap();
        let err = open(&dir, &keys).unwrap_err();
        assert!(err.contains("live endpoint"), "{err}");
        drop(live);
        assert!(!conv.join("host.sock").exists());
        fs::write(conv.join("host.sock"), "not a socket").unwrap();
        let err = open(&dir, &keys).unwrap_err();
        assert!(err.contains("foreign entry"), "{err}");
        fs::remove_file(conv.join("host.sock")).unwrap();
        fs::set_permissions(&conv, fs::Permissions::from_mode(0o755)).unwrap();
        let err = open(&dir, &keys).unwrap_err();
        assert!(err.contains("not a private directory"), "{err}");
    }
}

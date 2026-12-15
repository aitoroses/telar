#[cfg(test)]
mod tests {
    use crate::attach::tests::{files_at, mkfifo};
    use crate::conversation_kit::{StepTime, private_dir, socket, within};
    use core::time::Duration;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use std::sync::Arc;
    use telar_powers::files::{
        LineError, Lines, PeerRead, PeerWrite, UnixEndpoint, UnixPeer, read_private,
    };
    use telar_powers::process::Monotonic;
    use telar_scratch::{scratch, socket_dir};

    const PREFACE: usize = 4096;
    const FRAME: usize = 1_048_576;
    const WAIT: Duration = Duration::from_secs(20);
    const SOCK: (&str, &str) = ("conversation", "host.sock");

    fn line_of(len: usize) -> Vec<u8> {
        let mut bytes = vec![b'x'; len];
        bytes.push(b'\n');
        bytes
    }

    #[test]
    fn conversation_wire_lines_bound_every_line_even_when_its_lf_is_buffered() {
        for max in [PREFACE, FRAME] {
            let mut lines = Lines::default();
            lines.feed(&line_of(max), 0);
            assert_eq!(lines.next_line(max, 0).unwrap().unwrap().len(), max);
            lines.feed(&line_of(max + 1), 0);
            assert_eq!(lines.next_line(max, 0), Some(Err(LineError::Oversized)));
            let mut open = Lines::default();
            open.feed(&vec![b'x'; max + 1], 0);
            assert_eq!(open.next_line(max, 0), Some(Err(LineError::Oversized)));
        }
        let mut bad = Lines::default();
        bad.feed(b"ok\xff\n", 0);
        assert_eq!(bad.next_line(PREFACE, 0), Some(Err(LineError::InvalidUtf8)));
    }

    #[test]
    fn conversation_wire_lines_join_partial_split_coalesced_and_keep_surplus() {
        let mut lines = Lines::default();
        lines.feed(b"{\"a\":", 10);
        assert_eq!(lines.next_line(PREFACE, 10), None);
        assert!(!lines.stale(20, 10));
        assert!(lines.stale(21, 10));
        lines.feed(b"1}\n{\"b\":2}\n{\"c\"", 30);
        assert_eq!(lines.next_line(PREFACE, 30).unwrap().unwrap(), "{\"a\":1}");
        assert!(lines.has_line());
        assert_eq!(lines.next_line(PREFACE, 30).unwrap().unwrap(), "{\"b\":2}");
        assert_eq!((lines.next_line(PREFACE, 30), lines.buffered()), (None, 4));
        assert!(!lines.stale(40, 10));
    }

    #[test]
    fn conversation_socket_is_owner_only_and_reclaims_only_its_own_dead_entry() {
        let dir = socket_dir("sock-own").unwrap();
        let files = files_at(&dir);
        let conv = dir.join("conversation");
        private_dir(&conv);
        drop(UnixListener::bind(socket(&dir)).unwrap());
        let live = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap();
        let mode = |p: &Path| fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(conv.as_path()), mode(live.path())), (0o700, 0o600));
        let err = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap_err();
        assert!(err.to_string().contains("live endpoint"), "{err}");
        drop(live);
        assert!(!socket(&dir).exists());
        fs::write(socket(&dir), "not a socket").unwrap();
        let err = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap_err();
        assert!(err.to_string().contains("foreign entry"), "{err}");
        fs::remove_file(socket(&dir)).unwrap();
        fs::set_permissions(&conv, fs::Permissions::from_mode(0o755)).unwrap();
        let err = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap_err();
        assert!(err.to_string().contains("not a private directory"), "{err}");
        let long = "x".repeat(100);
        let err = UnixEndpoint::bind(&files, &long, "host.sock").unwrap_err();
        assert!(
            err.to_string().contains("longer than a socket path"),
            "{err}"
        );
    }

    #[test]
    fn conversation_socket_drop_leaves_a_successor_socket_in_place() {
        let dir = socket_dir("sock-succ").unwrap();
        let files = files_at(&dir);
        let first = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap();
        fs::remove_file(socket(&dir)).unwrap();
        let second = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap();
        drop(first);
        assert!(socket(&dir).exists());
        drop(second);
        assert!(!socket(&dir).exists());
    }

    #[test]
    fn conversation_socket_probes_and_connects_never_block_on_a_full_backlog() {
        let dir = socket_dir("sock-full").unwrap();
        let files = files_at(&dir);
        let busy = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap();
        let mut queued = Vec::new();
        let refused = loop {
            match UnixPeer::connect(&files, SOCK, within(WAIT)) {
                Ok(peer) => queued.push(peer),
                Err(e) => break e,
            }
            assert!(queued.len() < 100_000, "the backlog never filled");
        };
        assert!(!queued.is_empty(), "{refused}");
        let err = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap_err();
        assert!(err.to_string().contains("live endpoint"), "{err}");
        drop(busy);
    }

    fn pair(tag: &str) -> (telar_scratch::Scratch, UnixEndpoint, UnixPeer, UnixPeer) {
        let dir = socket_dir(tag).unwrap();
        let files = files_at(&dir);
        let host = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap();
        let client = UnixPeer::connect(&files, SOCK, within(WAIT)).unwrap();
        host.wait(&[], WAIT).unwrap();
        let served = host.accept().unwrap().unwrap();
        (dir, host, client, served)
    }

    fn push(peer: &mut UnixPeer, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            match peer.write_some(bytes).unwrap() {
                PeerWrite::Written(n) => bytes = &bytes[n..],
                PeerWrite::Pending => {}
                PeerWrite::Closed => panic!("peer closed while pushing"),
            }
        }
    }

    #[test]
    fn conversation_transport_recv_line_refuses_over_limit_and_invalid_utf8() {
        let (_dir, _host, mut client, mut served) = pair("tr-limit");
        push(&mut served, &line_of(PREFACE));
        assert_eq!(client.recv_line(PREFACE).unwrap().len(), PREFACE);
        push(&mut served, &line_of(PREFACE + 1));
        let err = client.recv_line(PREFACE).unwrap_err();
        assert!(err.to_string().contains("oversized"), "{err}");
        let (_dir, _host, mut client, mut served) = pair("tr-utf8");
        push(&mut served, b"\xff\xfe\n");
        let err = client.recv_line(PREFACE).unwrap_err();
        assert!(err.to_string().contains("not UTF-8"), "{err}");
    }

    #[test]
    fn conversation_transport_drains_complete_replies_after_peer_exit() {
        let (_dir, _host, mut client, mut served) = pair("tr-exit");
        push(&mut served, b"one\ntwo\npartial");
        drop(served);
        assert_eq!(client.recv_line(PREFACE).unwrap(), "one");
        assert_eq!(client.recv_line(PREFACE).unwrap(), "two");
        let err = client.recv_line(PREFACE).unwrap_err();
        assert!(err.to_string().contains("closed"), "{err}");
    }

    #[test]
    fn conversation_transport_recv_line_keeps_coalesced_lines_and_joins_partial_ones() {
        let (_dir, host, mut client, mut served) = pair("tr-lines");
        push(&mut served, b"one\ntwo\nthr");
        assert_eq!(client.recv_line(PREFACE).unwrap(), "one");
        push(&mut served, b"ee\n");
        assert_eq!(client.recv_line(PREFACE).unwrap(), "two");
        assert_eq!(client.recv_line(PREFACE).unwrap(), "three");
        client.send_line("hello").unwrap();
        let mut buf = [0_u8; 16];
        served_read(&host, &mut served, &mut buf, b"hello\n");
    }

    fn served_read(host: &UnixEndpoint, served: &mut UnixPeer, buf: &mut [u8], want: &[u8]) {
        let mut got = Vec::new();
        while got.len() < want.len() {
            host.wait(&[(&*served, false)], WAIT).unwrap();
            match served.read_some(buf).unwrap() {
                PeerRead::Data(n) => got.extend_from_slice(&buf[..n]),
                PeerRead::Pending => {}
                PeerRead::Closed => break,
            }
        }
        assert_eq!(got, want);
    }

    #[test]
    fn conversation_transport_never_blocks_on_a_reader_that_never_reads() {
        let (_dir, host, client, mut served) = pair("tr-slow");
        let chunk = vec![b'y'; 65_536];
        let mut sent = 0_usize;
        while matches!(served.write_some(&chunk).unwrap(), PeerWrite::Written(_)) {
            sent += 1;
            assert!(sent < 100_000, "the socket never filled");
        }
        assert_eq!(served.write_some(&chunk).unwrap(), PeerWrite::Pending);
        drop(client);
        host.wait(&[(&served, false)], WAIT).unwrap();
        let mut buf = [0_u8; 8];
        assert_eq!(served.read_some(&mut buf).unwrap(), PeerRead::Closed);
    }

    #[test]
    fn conversation_transport_recv_line_times_out_on_a_silent_peer() {
        let dir = socket_dir("tr-silent").unwrap();
        let files = files_at(&dir);
        let _host = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap();
        let expired = Duration::ZERO;
        let mut client = UnixPeer::connect(&files, SOCK, within(expired)).unwrap();
        let err = client.recv_line(PREFACE).unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
    }

    #[test]
    fn conversation_peer_expiry_is_terminal_for_a_ready_line_and_any_further_write() {
        let dir = socket_dir("tr-expire").unwrap();
        let files = files_at(&dir);
        let host = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap();
        let time = Arc::new(StepTime::default());
        let shared: Arc<dyn Monotonic> = Arc::<StepTime>::clone(&time);
        let mut client = UnixPeer::connect(&files, SOCK, (shared, WAIT)).unwrap();
        host.wait(&[], WAIT).unwrap();
        let mut served = host.accept().unwrap().unwrap();
        client.send_line("hello").unwrap();
        assert_eq!(
            served.write_some(b"ready\nqueued\n").unwrap(),
            PeerWrite::Written(13)
        );
        assert_eq!(client.recv_line(PREFACE).unwrap(), "ready");
        time.jump(WAIT);
        let read = client.recv_line(PREFACE).unwrap_err();
        let wrote = client.send_line("proof").unwrap_err();
        for err in [read, wrote] {
            assert!(err.to_string().contains("timed out"), "{err}");
        }
        drop(client);
        assert_eq!(served.recv_line(PREFACE).unwrap(), "hello");
        let rest = served.recv_line(PREFACE).unwrap_err();
        assert!(rest.to_string().contains("closed"), "{rest}");
    }

    #[test]
    fn conversation_peer_refuses_a_deadline_the_clock_cannot_hold_before_connecting() {
        let dir = socket_dir("tr-overflow").unwrap();
        let files = files_at(&dir);
        let host = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap();
        let time = Arc::new(StepTime::default());
        time.jump(Duration::from_millis(1));
        let err = UnixPeer::connect(&files, SOCK, (time, Duration::MAX)).unwrap_err();
        assert!(err.to_string().contains("deadline"), "{err}");
        assert!(host.accept().unwrap().is_none());
    }

    #[test]
    fn conversation_socket_reads_only_private_regular_key_files() {
        let root = scratch("sock-private").unwrap();
        let keys = root.join("keys");
        private_dir(&keys);
        let files = files_at(&keys);
        fs::write(keys.join("k"), "secret").unwrap();
        fs::set_permissions(keys.join("k"), fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_private(&files, "k", 6).unwrap(), b"secret");
        symlink(keys.join("k"), keys.join("link")).unwrap();
        assert!(read_private(&files, "link", 6).is_err());
        assert!(read_private(&files, "missing", 6).is_err());
        let big = read_private(&files, "k", 5).unwrap_err();
        assert!(big.to_string().contains("larger than a key"), "{big}");
        mkfifo(&keys.join("fifo"));
        let fifo = read_private(&files, "fifo", 6).unwrap_err();
        assert!(fifo.to_string().contains("not a private file"), "{fifo}");
        fs::set_permissions(keys.join("k"), fs::Permissions::from_mode(0o640)).unwrap();
        assert!(read_private(&files, "k", 6).is_err());
        fs::set_permissions(keys.join("k"), fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&keys, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(read_private(&files, "k", 6).is_err());
    }
}

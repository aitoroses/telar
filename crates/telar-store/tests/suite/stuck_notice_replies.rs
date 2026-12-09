#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::{Arc, Barrier};
    use std::thread;
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_scratch::scratch;
    use telar_store::sqlite::{StoredNoticeReply, StuckNoticeReplyStore};

    const DB_NAME: &str = "stuck-notice-replies.sqlite";

    fn granted_files(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_string_lossy().into_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    fn stored(binding: &str, reply: &str) -> StoredNoticeReply {
        StoredNoticeReply {
            binding: binding.to_owned(),
            reply: reply.to_owned(),
        }
    }

    #[test]
    fn crud_and_open_existing_on_empty_db() {
        let root = scratch("stuck-replies-crud").unwrap();
        let files = granted_files(&root);

        let empty_db = files.open_sqlite("empty.sqlite").unwrap();
        drop(empty_db);
        let ro_empty = StuckNoticeReplyStore::open_existing(
            files.open_existing_sqlite("empty.sqlite").unwrap(),
        )
        .unwrap();
        assert_eq!(ro_empty.read_all().unwrap(), BTreeMap::new());

        let mut store = StuckNoticeReplyStore::open(files.open_sqlite(DB_NAME).unwrap()).unwrap();
        store.record("f-000001", "bind-1a", "first reply").unwrap();
        store.record("f-000002", "bind-2", "second reply").unwrap();
        store
            .record("f-000001", "bind-1b", "updated reply")
            .unwrap();

        let ro = StuckNoticeReplyStore::open_existing(files.open_existing_sqlite(DB_NAME).unwrap())
            .unwrap();
        let expected = BTreeMap::from([
            (String::from("f-000001"), stored("bind-1b", "updated reply")),
            (String::from("f-000002"), stored("bind-2", "second reply")),
        ]);
        assert_eq!(ro.read_all().unwrap(), expected);

        store.remove("f-000001").unwrap();
        let remaining =
            BTreeMap::from([(String::from("f-000002"), stored("bind-2", "second reply"))]);
        assert_eq!(ro.read_all().unwrap(), remaining);
    }

    fn run_writer(dir: &Path, gate: &Barrier, worker: usize, per_writer: usize) {
        let files = granted_files(dir);
        gate.wait();
        for idx in 0..per_writer {
            let id = format!("f-new-{worker:02}-{idx:03}");
            let binding = format!("bind-{worker}-{idx}");
            let reply = format!("reply-{worker}-{idx}");
            let mut store =
                StuckNoticeReplyStore::open(files.open_sqlite(DB_NAME).unwrap()).unwrap();
            store.record(&id, &binding, &reply).unwrap();
        }
    }

    fn run_remover(dir: &Path, gate: &Barrier, worker: usize, per_remover: usize) {
        let files = granted_files(dir);
        gate.wait();
        for idx in 0..per_remover {
            let id = format!("f-old-{worker:02}-{idx:03}");
            let mut store = StuckNoticeReplyStore::open_existing(
                files.open_existing_sqlite_rw(DB_NAME).unwrap(),
            )
            .unwrap();
            store.remove(&id).unwrap();
        }
    }

    fn run_reader(dir: &Path, gate: &Barrier, reads: usize) {
        let files = granted_files(dir);
        gate.wait();
        for _ in 0..reads {
            let store =
                StuckNoticeReplyStore::open_existing(files.open_existing_sqlite(DB_NAME).unwrap())
                    .unwrap();
            drop(store.read_all().unwrap());
        }
    }

    fn seed_old_replies(files: &FilesPower, removers: usize, per_remover: usize) {
        let mut seed = StuckNoticeReplyStore::open(files.open_sqlite(DB_NAME).unwrap()).unwrap();
        for worker in 0..removers {
            for idx in 0..per_remover {
                let id = format!("f-old-{worker:02}-{idx:03}");
                seed.record(&id, "stale-bind", "stale reply").unwrap();
            }
        }
    }

    fn expected_new_replies(
        writers: usize,
        per_writer: usize,
    ) -> BTreeMap<String, StoredNoticeReply> {
        let mut expected = BTreeMap::new();
        for worker in 0..writers {
            for idx in 0..per_writer {
                expected.insert(
                    format!("f-new-{worker:02}-{idx:03}"),
                    stored(
                        &format!("bind-{worker}-{idx}"),
                        &format!("reply-{worker}-{idx}"),
                    ),
                );
            }
        }
        expected
    }

    #[test]
    fn concurrent_records_and_removes_never_lose_inserts_or_restore_deletes() {
        let root = scratch("stuck-replies-concurrent").unwrap();
        let files = granted_files(&root);
        let (writers, per_writer) = (4, 25);
        let (removers, per_remover) = (4, 25);
        let (readers, reads) = (2, 20);
        seed_old_replies(&files, removers, per_remover);

        let barrier = Arc::new(Barrier::new(writers + removers + readers));
        let mut handles = Vec::new();
        for worker in 0..writers {
            let (dir, gate) = (root.to_path_buf(), Arc::clone(&barrier));
            handles.push(thread::spawn(move || {
                run_writer(&dir, &gate, worker, per_writer);
            }));
        }
        for worker in 0..removers {
            let (dir, gate) = (root.to_path_buf(), Arc::clone(&barrier));
            handles.push(thread::spawn(move || {
                run_remover(&dir, &gate, worker, per_remover);
            }));
        }
        for _ in 0..readers {
            let (dir, gate) = (root.to_path_buf(), Arc::clone(&barrier));
            handles.push(thread::spawn(move || run_reader(&dir, &gate, reads)));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let final_store =
            StuckNoticeReplyStore::open_existing(files.open_existing_sqlite(DB_NAME).unwrap())
                .unwrap();
        assert_eq!(
            final_store.read_all().unwrap(),
            expected_new_replies(writers, per_writer)
        );
    }
}

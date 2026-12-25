use super::super::super::context::authorize_cross_instance;
use super::{
    COUNTERS, CaseCmd, CaseCounters, CaseId, CaseMode, Connection, DataMap, ENGINE_CHECKPOINT,
    ExitCode, Format, InstallationSource, PagerMode, Path, PhaseFilter, ProtocolName, RoleName,
    SeatId, SeatKey, StatusScope, Streams, TimestampMs, TrailMode, Value, WatchMode,
    base_cases_cmd, cmd_case, fs, open_inspect_reusing, open_trail_from, run_counted_cases,
    run_counted_status, setup_section_home, sha256_hex, status_specs, test_env, with_fixed_now,
};
use telar_view::build::StoryMode;

#[test]
fn inspect_many_specs_preserves_checkpoint_replay_and_first_refusal() {
    let (root, home) = setup_section_home("cli-inspect-history", 2);
    let trail = home.share_dir.join("trail.sqlite");
    let open = |mode| open_trail_from(&home, mode, InstallationSource::None);
    let canonical = open(TrailMode::ReadOnly)
        .unwrap()
        .engine
        .cases_spec()
        .canonical_cases_json()
        .to_owned();
    let insert = |hash: &str, json: &str| {
        Connection::open(&trail)
            .unwrap()
            .execute(
                "INSERT INTO spec_artifacts (cases_hash, canonical_json, stored_at_ms) VALUES (?1, ?2, 0)",
                [hash, json],
            )
            .unwrap();
    };
    for name in ["previous", "earlier"] {
        let json = canonical.replace("sec-open", name);
        insert(&sha256_hex(&json), &json);
    }
    let status = || run_counted_status(&root, None, &status_specs()[0]);
    with_fixed_now(TimestampMs::new(1_000), || {
        let (warm, counts) = status();
        assert_eq!((counts.checkpoint_restores, counts.facts_replayed), (1, 0));
        let checkpoint = home.state_dir.join(ENGINE_CHECKPOINT);
        let bytes = fs::read(&checkpoint).unwrap();
        fs::remove_file(&checkpoint).unwrap();
        let (cold, counts) = status();
        assert!(counts.facts_replayed > 0);
        assert_eq!(warm, cold);
        fs::write(checkpoint, bytes).unwrap();
    });

    let refusal = |mode| open(mode).err().unwrap();
    insert(&sha256_hex("{}"), "{}");
    let invalid = refusal(TrailMode::ReadOnly);
    assert!(invalid.contains(&sha256_hex("{}")), "{invalid}");
    assert_eq!(refusal(TrailMode::Inspect), invalid);

    let bad = "0".repeat(64);
    insert(&bad, &canonical);
    let serial = refusal(TrailMode::ReadOnly);
    assert!(serial.contains(&bad), "{serial}");
    assert_eq!(refusal(TrailMode::Inspect), serial);
}

#[test]
fn orphaned_nonempty_wal_without_shm_stays_readonly_and_reads_new_case() {
    let (root, home) = setup_section_home("cli-f1c2-orphan-wal", 5);
    let mut rw = open_trail_from(&home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
    rw.engine
        .store()
        .handle()
        .execute_batch("PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    let opened = rw
        .engine
        .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
        .unwrap();
    rw.commit().unwrap();
    let trail_path = home.share_dir.join("trail.sqlite");
    let wal_path = home.share_dir.join("trail.sqlite-wal");
    let (db_bytes, wal_bytes) = (fs::read(&trail_path).unwrap(), fs::read(&wal_path).unwrap());
    assert_ne!(wal_bytes.len(), 0);
    drop(rw);
    fs::write(&trail_path, &db_bytes).unwrap();
    fs::write(&wal_path, &wal_bytes).unwrap();
    let shm = home.share_dir.join("trail.sqlite-shm");
    if shm.exists() {
        fs::remove_file(&shm).unwrap();
    }
    let inspected = open_trail_from(&home, TrailMode::Inspect, InstallationSource::None).unwrap();
    let db_paths: Vec<String> = inspected
        .engine
        .store()
        .handle()
        .query_rows("PRAGMA database_list", &[], |row| row.get(2))
        .unwrap();
    assert_eq!(db_paths, vec![String::new()]);
    assert!(inspected.engine.snapshot(&opened.case_id).is_some());
    drop(inspected);
    let (cases_out, c) = run_counted_cases(
        &root,
        None,
        &base_cases_cmd(PhaseFilter::Open, Format::Json, None),
    );
    assert_eq!((c.trail_opens, c.facts_replayed), (1, 0));
    assert!(cases_out.contains(opened.case_id.as_str()));
    assert!(!shm.exists());
    assert_eq!(fs::read(&trail_path).unwrap(), db_bytes);
    assert_eq!(fs::read(&wal_path).unwrap(), wal_bytes);
}

#[test]
fn live_nonempty_wal_inspect_stays_on_disk_and_reads_new_case() {
    let (root, home) = setup_section_home("cli-f1c2-live-wal", 20);
    let mut rw = open_trail_from(&home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
    rw.engine
        .store()
        .handle()
        .execute_batch("PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    let opened = rw
        .engine
        .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
        .unwrap();
    rw.commit().unwrap();
    assert!(home.share_dir.join("trail.sqlite-shm").exists());
    assert!(
        fs::metadata(home.share_dir.join("trail.sqlite-wal"))
            .unwrap()
            .len()
            > 0
    );

    let inspected = open_trail_from(&home, TrailMode::Inspect, InstallationSource::None).unwrap();
    let db_paths: Vec<String> = inspected
        .engine
        .store()
        .handle()
        .query_rows("PRAGMA database_list", &[], |row| row.get(2))
        .unwrap();
    let expected = home.share_dir.join("trail.sqlite").canonicalize().unwrap();
    assert_eq!(db_paths, vec![expected.to_string_lossy().into_owned()]);
    assert!(inspected.engine.snapshot(&opened.case_id).is_some());
    drop(inspected);

    let (cases_out, c) = run_counted_cases(
        &root,
        None,
        &base_cases_cmd(PhaseFilter::Open, Format::Json, None),
    );
    assert_eq!((c.trail_opens, c.facts_replayed), (1, 0));
    assert!(cases_out.contains(opened.case_id.as_str()));
    drop(rw);
}

#[test]
fn unmigrated_trail_story_stays_readonly_and_rw_restores_seat_closed_index() {
    let (root, home) = setup_section_home("cli-f1c2-unmigrated-idx", 5);
    let mut rw = open_trail_from(&home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
    let sid = SeatId::new("s-000001").unwrap();
    rw.engine.close_seat(&sid).unwrap();
    rw.commit().unwrap();
    drop(rw);

    let trail = home.share_dir.join("trail.sqlite");
    let conn = Connection::open(&trail).unwrap();
    conn.execute_batch("DROP INDEX idx_facts_seat_closed_seat_seq;")
        .unwrap();
    let has_index = |path: &Path| -> bool {
        let db = Connection::open(path).unwrap();
        let n: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_facts_seat_closed_seat_seq'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        n == 1
    };
    assert!(!has_index(&trail));

    let env = test_env(&root, None);
    let cmd = CaseCmd {
        query: vec![String::from("c-000001")],
        mode: CaseMode::Story(StoryMode::Folded),
        fields: Vec::new(),
        pager: PagerMode::Never,
        watch: WatchMode::Once,
        format: Format::Json,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut streams = Streams {
        out: &mut out,
        err: &mut err,
        format: Format::Json,
    };
    assert_eq!(
        cmd_case(&cmd, &env, &mut streams).unwrap(),
        ExitCode::SUCCESS
    );
    assert!(!has_index(&trail));

    let rw2 = open_trail_from(&home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
    rw2.commit().unwrap();
    drop(rw2);
    assert!(has_index(&trail));
}

#[test]
fn status_all_reads_each_seat_state_once_however_many_cases_are_open() {
    let status_all = |cases: usize, seats: usize| {
        let (root, home) = setup_section_home(&format!("cli-seat-reads-{cases}-{seats}"), cases);
        let mut rw =
            open_trail_from(&home, TrailMode::ReadWrite, InstallationSource::None).unwrap();
        let role = RoleName::new("lead").unwrap();
        for idx in 1..=seats {
            let case_id = CaseId::new(format!("c-{idx:06}")).unwrap();
            rw.engine
                .bind_seat(role.clone(), SeatKey::Case { case_id })
                .unwrap();
        }
        rw.commit().unwrap();
        let active = rw
            .engine
            .seats()
            .values()
            .filter(|r| r.as_active().is_some())
            .count();
        drop(rw);
        let mut cmd = status_specs()[0].clone();
        cmd.scope = StatusScope::All;
        let (out, counts) = run_counted_status(&root, None, &cmd);
        let doc: Value = serde_json::from_str(&out).unwrap();
        let rows = doc["yourTurn"].as_array().unwrap().len();
        assert_eq!(
            (rows, counts.seat_state_reads),
            (cases, u64::try_from(active).unwrap())
        );
        active
    };
    let (few, many) = (status_all(3, 3), status_all(9, 3));
    let more_seats = status_all(9, 5);
    assert_eq!(few, many);
    assert_eq!(more_seats, many + 2);
}

const SEAT: &str = "sec-open/s-000001";

fn add_sibling_specs(home: &super::InstallationHome, names: &[&str]) {
    let canonical = open_trail_from(home, TrailMode::ReadOnly, InstallationSource::None)
        .unwrap()
        .engine
        .cases_spec()
        .canonical_cases_json()
        .to_owned();
    let conn = Connection::open(home.share_dir.join("trail.sqlite")).unwrap();
    for name in names {
        let json = canonical.replace("sec-open", name);
        conn.execute(
            "INSERT INTO spec_artifacts (cases_hash, canonical_json, stored_at_ms) VALUES (?1, ?2, 0)",
            [sha256_hex(&json), json],
        )
        .unwrap();
    }
}

#[test]
fn status_all_decodes_each_spec_once_for_the_seat_and_the_operator() {
    let (root, home) = setup_section_home("cli-decode-once", 2);
    add_sibling_specs(&home, &["one", "two", "three"]);
    let mut cmd = status_specs()[0].clone();
    cmd.scope = StatusScope::All;
    with_fixed_now(TimestampMs::new(1_000), || {
        let (operator_out, operator) = run_counted_status(&root, None, &cmd);
        let (seat_out, seat) = run_counted_status(&root, Some(SEAT), &cmd);
        assert_eq!(operator_out, seat_out);
        assert!(operator.spec_decodes >= 3, "{}", operator.spec_decodes);
        assert_eq!(seat.spec_decodes, operator.spec_decodes);
    });
}

#[test]
fn inspection_after_authorization_reads_the_current_spec_rows() {
    let (root, home) = setup_section_home("cli-decode-fresh", 2);
    add_sibling_specs(&home, &["one", "two", "three"]);
    let env = test_env(&root, Some(SEAT));
    let carried = authorize_cross_instance(&env).unwrap().unwrap();
    let trail = home.share_dir.join("trail.sqlite");
    let conn = Connection::open(&trail).unwrap();

    let plain = open_trail_from(&home, TrailMode::Inspect, InstallationSource::None).unwrap();
    let reused = open_inspect_reusing(&home, Some(&carried.decoded)).unwrap();
    assert_eq!(plain.engine.cases_spec(), reused.engine.cases_spec());
    drop((plain, reused));

    add_sibling_specs(&home, &["fresh"]);
    let reused = open_inspect_reusing(&home, Some(&carried.decoded)).unwrap();
    assert!(
        reused
            .engine
            .cases_spec()
            .canonical_cases_json()
            .contains("sec-open")
    );
    drop(reused);

    let one = sha256_hex(
        &open_trail_from(&home, TrailMode::ReadOnly, InstallationSource::None)
            .unwrap()
            .engine
            .cases_spec()
            .canonical_cases_json()
            .replace("sec-open", "one"),
    );
    conn.execute_batch(
        "DROP TRIGGER spec_artifacts_no_update; DROP TRIGGER spec_artifacts_no_delete;",
    )
    .unwrap();
    conn.execute(
        "UPDATE spec_artifacts SET canonical_json = '{}' WHERE cases_hash = ?1",
        [&one],
    )
    .unwrap();
    let substituted = open_inspect_reusing(&home, Some(&carried.decoded))
        .err()
        .unwrap();
    let plain = open_trail_from(&home, TrailMode::Inspect, InstallationSource::None)
        .err()
        .unwrap();
    assert_eq!(substituted, plain);
    assert!(substituted.contains(&one), "{substituted}");

    conn.execute("DELETE FROM spec_artifacts WHERE cases_hash = ?1", [&one])
        .unwrap();
    assert!(open_inspect_reusing(&home, Some(&carried.decoded)).is_ok());
}

pub(super) fn assert_warm_authorization(root: &Path) {
    let env = test_env(root, Some("sec-open/s-000001"));
    COUNTERS.with(|c| *c.borrow_mut() = CaseCounters::default());
    authorize_cross_instance(&env).unwrap();
    COUNTERS.with(|c| {
        let auth = c.borrow();
        assert_eq!(auth.checkpoint_restores, 1);
        assert_eq!(auth.facts_replayed, 0);
    });
}

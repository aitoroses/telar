#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use rusqlite::Connection;
    use std::path::{Path, PathBuf};
    use telar_scratch::scratch;

    const EXAMPLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/design/examples");
    const START_MS: i64 = 1_767_225_600_000;

    const DENY_SECRET_SCRIPT: &str = concat!(
        r#"printf '%s\n' '{"type":"declare","v":1,"name":"guild-send","fills":["hook:guild.send"]}';"#,
        r#"while IFS= read -r line; do "#,
        r#"id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p');"#,
        r#"case "$line" in *secret*) printf '{"type":"answer","id":"%s","value":{"allow":false,"reason":"held"}}\n' "$id";;"#,
        r#"*) printf '{"type":"answer","id":"%s","value":{"allow":true}}\n' "$id";; esac; done"#
    );

    fn telar() -> Command {
        assert_cmd::cargo::cargo_bin_cmd!("telar")
    }

    fn run_then_replay(dir: &Path, name: &str) -> PathBuf {
        let trail = dir.join("trail.sqlite");
        let scenario = format!("{EXAMPLES}/t9a-ack-{name}.scenario.json");
        telar()
            .args(["scenario", "run", "--trail"])
            .arg(&trail)
            .args(["--plugin", "guild", "--exec", "/bin/sh", "--arg", "-c"])
            .args(["--arg", DENY_SECRET_SCRIPT])
            .arg(&scenario)
            .assert()
            .code(0)
            .stdout(contains("PASSED"))
            .stdout(contains("replay ok"));
        telar()
            .args(["scenario", "replay"])
            .arg(&trail)
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));
        trail
    }

    fn kinds(trail: &Path) -> Vec<String> {
        let conn = Connection::open(trail).unwrap();
        let mut stmt = conn.prepare("SELECT kind FROM facts ORDER BY seq").unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn count(kinds: &[String], kind: &str) -> usize {
        kinds.iter().filter(|k| *k == kind).count()
    }

    fn receipts_by_label(trail: &Path) -> Vec<(String, String, i64)> {
        let conn = Connection::open(trail).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT r.kind, json_extract(s.payload, '$.labels.model'), r.at_ms
                 FROM facts r JOIN facts s
                   ON s.kind = 'seat-bound'
                  AND json_extract(s.payload, '$.seat_id') = json_extract(r.payload, '$.seat_id')
                 WHERE r.kind IN ('message-read', 'message-acked')
                 ORDER BY r.seq",
            )
            .unwrap();
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn read_ack_met_runs_replays_and_joins_each_read_to_its_seat_labels() {
        let dir = scratch("t9a-read-met").unwrap();
        let trail = run_then_replay(&dir, "read-met");
        let kinds = kinds(&trail);
        assert_eq!(count(&kinds, "message-read"), 2);
        assert_eq!(count(&kinds, "ack-missed"), 0);
        let read = |label: &str, at| ("message-read".to_owned(), label.to_owned(), at);
        assert_eq!(
            receipts_by_label(&trail),
            vec![read("m-1", START_MS), read("m-2", START_MS + 5000)]
        );
    }

    #[test]
    fn answer_ack_met_on_a_closed_case_runs_replays_and_joins_to_its_seat_labels() {
        let dir = scratch("t9a-answer-closed").unwrap();
        let trail = run_then_replay(&dir, "answer-closed");
        let kinds = kinds(&trail);
        let closed = kinds.iter().position(|k| k == "case-closed").unwrap();
        let acked = kinds.iter().position(|k| k == "message-acked").unwrap();
        assert!(closed < acked);
        assert_eq!(count(&kinds, "ack-missed"), 0);
        assert_eq!(
            receipts_by_label(&trail),
            vec![("message-acked".to_owned(), "m-1".to_owned(), START_MS)]
        );
    }

    #[test]
    fn two_misses_then_silence_runs_and_replays() {
        let dir = scratch("t9a-two-misses").unwrap();
        let kinds = kinds(&run_then_replay(&dir, "two-misses"));
        assert_eq!(count(&kinds, "ack-missed"), 2);
        assert_eq!(count(&kinds, "message-acked"), 0);
        assert_eq!(count(&kinds, "case-opened"), 2);
        assert_eq!(count(&kinds, "clock-advanced"), 3);
    }

    #[test]
    fn a_withheld_read_is_refused_and_the_trail_replays() {
        let dir = scratch("t9a-withheld").unwrap();
        let kinds = kinds(&run_then_replay(&dir, "withheld-read"));
        assert_eq!(count(&kinds, "message-withheld"), 1);
        assert_eq!(count(&kinds, "ack-missed"), 0);
        assert_eq!(count(&kinds, "message-read"), 0);
        assert_eq!(count(&kinds, "message-delivered"), 0);
    }
}

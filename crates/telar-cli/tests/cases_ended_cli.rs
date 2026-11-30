mod support;

#[cfg(test)]
mod tests {
    use super::support::Home;
    use predicates::str::contains;
    use rusqlite::Connection;
    use std::path::{Path, PathBuf};

    const EXAMPLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/design/examples");

    fn steps(trail: &Path) -> Vec<(String, String)> {
        let conn = Connection::open(trail).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT json_extract(payload, '$.case_id'), json_extract(payload, '$.step')
                 FROM facts WHERE kind = 'step-taken' ORDER BY seq",
            )
            .unwrap();
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn a_queued_outcome_stays_put_until_the_case_it_follows_closes_and_replay_agrees() {
        let home = Home::fixture("cases-ended-queued");
        let scenario = PathBuf::from(format!("{EXAMPLES}/cases-ended-queued.scenario.json"));
        home.place(&scenario, &[]);
        home.telar()
            .arg("replay")
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));
        let taken: Vec<(&str, &str)> = [
            ("c-000002", "start"),
            ("c-000001", "start"),
            ("c-000001", "release"),
            ("c-000001", "finish"),
            ("c-000002", "release"),
        ]
        .to_vec();
        let got = steps(&home.trail());
        let got: Vec<(&str, &str)> = got.iter().map(|(c, s)| (c.as_str(), s.as_str())).collect();
        assert_eq!(got, taken);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use telar_core::case::{Engine, EngineError};
    use telar_core::protocol::{InstallationSpec, NonEmptyString, RoleName, ValidatorRegistry};
    use telar_core::seat::{SeatId, SeatIdentity, SeatKey};
    use telar_core::trail::{Fact, MemoryTrailStore, TrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};
    use telar_std::host::{
        RunnerReport, RunnerState, SeatRunnerState, fit_trail_seat, holder_rotations,
        merge_seat_holder, partition_holder, record_report, report_changes_trail_seat,
    };

    fn make_report(pairs: &[(&str, &str)]) -> RunnerReport {
        RunnerReport {
            runner_ref: String::from("thread-1"),
            state: RunnerState::Working,
            holder: pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            identity: None,
            work: Vec::new(),
            answers: Vec::new(),
            last_reply: None,
        }
    }

    fn minimal_engine() -> (Engine<MemoryTrailStore, ManualClock>, SeatId) {
        let spec_json = r#"{"format":"telar.spec/1","name":"acme","schemas":{"d":{"kind":"struct","fields":{}}},"classes":{"ops":{"authorizedRoles":["worker"],"requires":[],"admitsImpossible":false}},"roles":{"worker":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"work","protocols":{"work":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"go","from":"open","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"d"}],"then":[]}]}},"roster":{"seating":{},"bindings":{"worker":{"by":"all"}},"caps":{},"grants":{}}}"#;
        let mut eng = Engine::new(
            InstallationSpec::from_json(spec_json).unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let seat = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        (eng, seat)
    }

    #[test]
    fn seat_binding_partition_routes_poll_runtime_state_off_trail() {
        let big_turns = "t".repeat(10_000);
        let long_account = "a".repeat(200);
        let holder = BTreeMap::from([
            (String::from("runner"), String::from("bb")),
            (String::from("provider"), String::from("anthropic")),
            (String::from("model"), String::from("claude-opus-4-6")),
            (String::from("effort"), String::from("high")),
            (String::from("account"), long_account.clone()),
            (String::from("runtime"), String::from("claude-code")),
            (String::from("thread"), String::from("thread-1")),
            (String::from("rotations"), String::from("2")),
            (String::from("pollLastSeq"), String::from("42")),
            (String::from("pollRecentTurns"), big_turns.clone()),
            (String::from("failedAccounts"), String::from("acct-x")),
        ]);
        let parts = partition_holder(&holder);
        let trail_keys: Vec<&str> = parts.trail.keys().map(String::as_str).collect();
        assert_eq!(
            trail_keys,
            vec![
                "effort",
                "model",
                "provider",
                "rotations",
                "runner",
                "runtime",
                "thread"
            ]
        );
        assert_eq!(parts.runtime.get("account"), Some(&long_account));
        assert_eq!(parts.runtime.get("pollLastSeq"), Some(&String::from("42")));
        assert_eq!(parts.runtime.get("pollRecentTurns"), Some(&big_turns));

        let mut state = SeatRunnerState::default();
        state.merge_holder(&holder);
        assert_eq!(state.runtime_state, parts.runtime);
        state.merge_holder(&BTreeMap::from([
            (String::from("account"), String::from("acct-ok")),
            (String::from("failedAccounts"), String::new()),
            (String::from("pollLastSeq"), String::from("43")),
        ]));
        assert!(!state.runtime_state.contains_key("account"));
        assert!(!state.runtime_state.contains_key("failedAccounts"));
        assert_eq!(
            state.runtime_state.get("pollLastSeq").map(String::as_str),
            Some("43")
        );
        assert_eq!(state.runtime_state.get("pollRecentTurns"), Some(&big_turns));
    }

    #[test]
    fn seat_bound_record_report_payload_stays_under_1024_bytes() {
        let (mut eng, seat) = minimal_engine();
        let big_x = "x".repeat(10_240);
        let first_report = make_report(&[
            ("runner", "bb"),
            ("provider", "anthropic"),
            ("model", "claude-opus-4-6"),
            ("effort", "high"),
            ("account", "acct-1"),
            ("runtime", "claude-code"),
            ("thread", "thread-1"),
            ("rotations", "1"),
            ("pollLastSeq", "99"),
            ("pollRecentTurns", &big_x),
            ("failedAccounts", "acct-bad"),
        ]);
        let first = record_report(&mut eng, &seat, &first_report).unwrap();
        assert_eq!(first.entries.len(), 1);
        assert!(matches!(first.entries[0].fact(), Fact::SeatBound { .. }));
        let payload = eng
            .store()
            .read_all()
            .unwrap()
            .last()
            .unwrap()
            .payload
            .to_json_string();
        assert!(payload.len() < 1024, "{}", payload.len());
        for forbidden in ["pollLastSeq", "pollRecentTurns", "failedAccounts"] {
            assert!(!payload.contains(forbidden), "{payload}");
        }
        let big_y = "y".repeat(12_000);
        let second = make_report(&[("pollLastSeq", "100"), ("pollRecentTurns", &big_y)]);
        assert!(!report_changes_trail_seat(&eng, &seat, &second));
        assert_eq!(
            record_report(&mut eng, &seat, &second)
                .unwrap()
                .entries
                .len(),
            0
        );
    }

    #[test]
    fn seat_bound_encoded_payload_budget_spills_keys_and_refuses_impossible_ref() {
        let (mut eng, seat) = minimal_engine();
        let vals: Vec<String> = ["r", "p", "m", "e", "a", "u", "t", "f", "i"]
            .into_iter()
            .map(|ch| ch.repeat(128))
            .collect();
        let mut report = make_report(&[
            ("runner", &vals[0]),
            ("provider", &vals[1]),
            ("model", &vals[2]),
            ("effort", &vals[3]),
            ("account", &vals[4]),
            ("runtime", &vals[5]),
            ("thread", &vals[6]),
            ("rotations", "1"),
        ]);
        report.runner_ref.clone_from(&vals[7]);
        report.identity = Some(SeatIdentity {
            env: NonEmptyString::new("FAKE_THREAD").unwrap(),
            value: NonEmptyString::new(&vals[8]).unwrap(),
        });
        let first = record_report(&mut eng, &seat, &report).unwrap();
        assert_eq!(first.entries.len(), 1);
        assert!(first.delta.spilled.contains_key("account"));
        let payload = eng
            .store()
            .read_all()
            .unwrap()
            .last()
            .unwrap()
            .payload
            .to_json_string();
        assert!(payload.len() < 1024, "{}", payload.len());
        assert!(!report_changes_trail_seat(&eng, &seat, &report));
        let second = record_report(&mut eng, &seat, &report).unwrap();
        assert_eq!(second.entries.len(), 0);
        assert_eq!(second.delta.spilled, first.delta.spilled);

        let mut impossible = make_report(&[]);
        impossible.runner_ref = "x".repeat(950);
        let count_before = eng.store().read_all().unwrap().len();
        let err = record_report(&mut eng, &seat, &impossible).unwrap_err();
        assert!(matches!(err, EngineError::InvalidSeatBinding { .. }));
        assert_eq!(eng.store().read_all().unwrap().len(), count_before);
    }

    #[test]
    fn seat_bound_spilled_rotations_and_relay_refused_merge_and_clear() {
        let (eng, seat_id) = minimal_engine();
        let seat = eng.seats().get(&seat_id).unwrap();
        let mut tight = make_report(&[("rotations", "18446744073709551615")]);
        tight.runner_ref = "f".repeat(128);
        tight.identity = Some(SeatIdentity {
            env: NonEmptyString::new("FAKE_THREAD").unwrap(),
            value: NonEmptyString::new("i".repeat(755)).unwrap(),
        });
        let fitted = fit_trail_seat(seat, &tight, Some("c-000001:INVALID_ANSWER")).unwrap();
        assert_eq!(
            fitted.delta.spilled.get("rotations").map(String::as_str),
            Some("18446744073709551615")
        );
        assert_eq!(
            fitted.delta.spilled.get("relayRefused").map(String::as_str),
            Some("c-000001:INVALID_ANSWER")
        );
        let mut state = SeatRunnerState::default();
        state.apply_poll_with_delta(&tight, &fitted.delta);
        let merged = merge_seat_holder(&fitted.holder, &state.runtime_state);
        assert_eq!(holder_rotations(&merged), Some(u64::MAX));
        assert_eq!(
            merged.get("relayRefused").map(String::as_str),
            Some("c-000001:INVALID_ANSWER")
        );
        let cleared = fit_trail_seat(seat, &tight, Some("")).unwrap();
        assert!(cleared.delta.cleared.iter().any(|k| k == "relayRefused"));
        state.apply_poll_with_delta(&tight, &cleared.delta);
        assert!(!state.runtime_state.contains_key("relayRefused"));
    }
}

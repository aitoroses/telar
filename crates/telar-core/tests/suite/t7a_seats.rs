#[cfg(test)]
mod tests {
    use crate::fixture::fixture_store;
    use telar_core::case::{
        DebtSubject::State, Engine, EngineError, ReplayError, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, InstallationSpec, JsonInteger, JsonNumber, LabelKey,
        LabelValue, NonEmptyString, ProtocolName, RoleName, SpecProblem, StoredInstallationSpec,
        ValidatorRegistry, canonicalize_json, parse_exact_json, sha256_hex,
    };
    use telar_core::seat::{SeatHolder, SeatId, SeatIdentity, SeatKey, SeatLabels};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{
        CanonicalUtc, Fact, ReadingsScope, StoredEntry, StoredProvenance, TrailError, TrailStore,
        Work, WorkEvidence, WorkOutcome,
    };
    use telar_core::world::TimestampMs;
    use telar_core::world::{ManualClock, NoEvaluators};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"t7a-seats","schemas":{"str":{"kind":"string","nonEmpty":true},"answer":{"kind":"struct","fields":{"text":{"schema":{"kind":"ref","schema":"str"}}}},"open":{"kind":"struct","fields":{"input":{"schema":{"kind":"ref","schema":"str"}}}},"data":{"kind":"struct","fields":{"input":{"schema":{"kind":"ref","schema":"str"}},"inputHash":{"schema":{"kind":"ref","schema":"str"}},"who":{"schema":{"kind":"ref","schema":"str"},"optional":true},"role":{"schema":{"kind":"ref","schema":"str"},"optional":true},"causes":{"schema":{"kind":"array","item":{"kind":"ref","schema":"str"}},"optional":true}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all","seatLabels":{"rung":["cheap","strong"]}},"other":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["asking","mid","done"],"start":"asking","final":["done"],"data":"data","openData":"open","engineManagedFields":{"inputHash":{"digestOf":"input","allowFromParentEffect":false}},"children":[],"steps":[{"name":"ask1","from":"asking","to":"mid","needs":[{"kind":"answer","roles":["lead"],"shape":"answer","seatLabel":{"key":"rung","values":["cheap"]}}],"then":[{"kind":"record-data","mode":"set","targetField":"who","value":{"$seat":"id"}},{"kind":"record-data","mode":"set","targetField":"role","value":{"$seat":"role"}},{"kind":"record-data","mode":"append","targetField":"causes","value":{"$cause":"fact"}}]},{"name":"ask2","from":"mid","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"answer","seatLabel":{"key":"rung","values":["cheap","strong"]}}],"then":[{"kind":"record-data","mode":"append","targetField":"causes","value":{"$cause":"fact"}},{"kind":"record-data","mode":"set","targetField":"input","value":{"$answer":"text"}}]}]}},"roster":{"seating":{},"bindings":{"lead":{"by":"all"},"other":{"by":"all"}},"caps":{},"grants":{}}}"#;

    fn engine() -> Engine<MemoryTrailStore, ManualClock> {
        let spec: InstallationSpec = StoredInstallationSpec::from_json_str(SPEC)
            .unwrap()
            .admit()
            .unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        Engine::new(
            spec,
            MemoryTrailStore::default(),
            clock,
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn dm(pairs: &[(&str, &str)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), parse_exact_json(v).unwrap()))
            .collect()
    }

    fn open(eng: &mut Engine<MemoryTrailStore, ManualClock>, input: &str) -> CaseId {
        let data = dm(&[("input", &format!("\"{input}\""))]);
        let name = ProtocolName::new("p").unwrap();
        eng.open_case(&name, data).unwrap().case_id
    }

    fn label(key: &str, value: &str) -> SeatLabels {
        let pair = (LabelKey::new(key).unwrap(), LabelValue::new(value).unwrap());
        SeatLabels::from([pair])
    }

    fn rung(value: &str) -> SeatLabels {
        label("rung", value)
    }

    fn role_name(role: &str) -> RoleName {
        RoleName::new(role).unwrap()
    }

    fn seat(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        role: &str,
        labels: SeatLabels,
    ) -> Result<SeatId, EngineError> {
        eng.bind_seat_with_labels(role_name(role), SeatKey::All, labels)
            .map(|bound| bound.seat_id)
    }

    fn say(text: &str) -> DataMap {
        dm(&[("text", &format!("\"{text}\""))])
    }

    fn code(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        case: &CaseId,
        seat: &SeatId,
        payload: &DataMap,
    ) -> &'static str {
        eng.admit_answer(case, seat, State, payload)
            .and_then(|admitted| eng.submit_answer(seat, admitted))
            .unwrap_err()
            .code()
    }

    fn field(eng: &Engine<MemoryTrailStore, ManualClock>, case: &CaseId, name: &str) -> ExactJson {
        eng.snapshot(case)
            .unwrap()
            .data()
            .get(name)
            .unwrap()
            .clone()
    }

    fn hash(eng: &Engine<MemoryTrailStore, ManualClock>, case: &CaseId) -> String {
        field(eng, case, "inputHash").as_str().unwrap().to_owned()
    }

    fn digest(text: &str) -> String {
        let jcs = canonicalize_json(&ExactJson::String(text.to_owned()).to_value()).unwrap();
        sha256_hex(&jcs)
    }

    #[test]
    fn rung_answer_from_unlabelled_seat_is_wrong_seat_label() {
        let mut eng = engine();
        let case = open(&mut eng, "alpha");
        let plain = seat(&mut eng, "lead", SeatLabels::new()).unwrap();
        let strong = seat(&mut eng, "lead", rung("strong")).unwrap();
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        let before = eng.store().read_all().unwrap().len();
        assert_eq!(code(&mut eng, &case, &plain, &say("x")), "WRONG_SEAT_LABEL");
        assert_eq!(
            code(&mut eng, &case, &strong, &say("x")),
            "WRONG_SEAT_LABEL"
        );
        assert_eq!(eng.store().read_all().unwrap().len(), before);
        assert_eq!(eng.debts(&case).len(), 1);
        eng.admit_answer(&case, &cheap, State, &say("x"))
            .and_then(|admitted| eng.submit_answer(&cheap, admitted))
            .unwrap();
    }

    #[test]
    fn an_answer_admitted_for_a_labelled_seat_cannot_be_submitted_by_an_unlabelled_one() {
        let mut eng = engine();
        let case = open(&mut eng, "alpha");
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        let plain = seat(&mut eng, "lead", SeatLabels::new()).unwrap();
        let before = eng.store().read_all().unwrap().len();
        let admitted = eng.admit_answer(&case, &cheap, State, &say("x")).unwrap();
        let err = eng.submit_answer(&plain, admitted).unwrap_err();
        assert_eq!(err.code(), "WRONG_SEAT_LABEL", "{err}");
        assert_eq!(eng.store().read_all().unwrap().len(), before);
    }

    #[test]
    fn label_set_admits_any_listed_value() {
        let mut eng = engine();
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        let strong = seat(&mut eng, "lead", rung("strong")).unwrap();
        for who in [&cheap, &strong] {
            let case = open(&mut eng, "alpha");
            eng.admit_answer(&case, &cheap, State, &say("x"))
                .and_then(|admitted| eng.submit_answer(&cheap, admitted))
                .unwrap();
            eng.admit_answer(&case, who, State, &say("y"))
                .and_then(|admitted| eng.submit_answer(who, admitted))
                .unwrap();
            assert_eq!(eng.snapshot(&case).unwrap().state().as_str(), "done");
        }
    }

    #[test]
    fn refusal_order_puts_the_label_after_the_role() {
        let mut eng = engine();
        let case = open(&mut eng, "alpha");
        let plain = seat(&mut eng, "lead", SeatLabels::new()).unwrap();
        let other = seat(&mut eng, "other", SeatLabels::new()).unwrap();
        let shape = code(&mut eng, &case, &plain, &dm(&[("nope", "1")]));
        assert_eq!(shape, "INVALID_ANSWER_SHAPE");
        assert_eq!(code(&mut eng, &case, &other, &say("x")), "WRONG_ROLE");
        assert_eq!(code(&mut eng, &case, &plain, &say("x")), "WRONG_SEAT_LABEL");
    }

    #[test]
    fn debt_is_hidden_from_an_unlabelled_seat_of_the_right_role() {
        let mut eng = engine();
        let case = open(&mut eng, "alpha");
        let plain = seat(&mut eng, "lead", SeatLabels::new()).unwrap();
        let strong = seat(&mut eng, "lead", rung("strong")).unwrap();
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        let asking_debts = eng.debts(&case);
        assert_eq!(asking_debts.len(), 1);
        let asking_label = asking_debts[0].seat_label().unwrap();
        assert_eq!(asking_label.key().as_str(), "rung");
        let asking_vals: Vec<&str> = asking_label
            .values()
            .iter()
            .map(LabelValue::as_str)
            .collect();
        assert_eq!(asking_vals, ["cheap"]);
        let counts = [&plain, &strong, &cheap].map(|s| eng.seat_debts(s).len());
        assert_eq!(counts, [0, 0, 1]);
        assert_eq!(eng.seat_debts(&cheap), asking_debts);
        eng.admit_answer(&case, &cheap, State, &say("x"))
            .and_then(|admitted| eng.submit_answer(&cheap, admitted))
            .unwrap();
        let mid_debts = eng.debts(&case);
        assert_eq!(mid_debts.len(), 1);
        let mid_label = mid_debts[0].seat_label().unwrap();
        let mid_vals: Vec<&str> = mid_label.values().iter().map(LabelValue::as_str).collect();
        assert_eq!(mid_vals, ["cheap", "strong"]);
        assert_eq!(eng.seat_debts(&strong), mid_debts);
        assert_eq!(eng.seat_debts(&plain).len(), 0);
        let replayed = replay_from_store(eng.store(), eng.validators()).unwrap();
        assert_eq!(replayed.debts(&case), mid_debts.as_slice());
    }

    #[test]
    fn binding_a_label_the_role_does_not_declare_is_refused() {
        let mut eng = engine();
        let attempts = [
            ("lead", "rung", "medium"),
            ("lead", "tier", "a"),
            ("other", "rung", "cheap"),
        ];
        for (role, key, value) in attempts {
            let err = seat(&mut eng, role, label(key, value)).unwrap_err();
            assert_eq!(err.code(), "INVALID_SEAT_BINDING", "{err}");
        }
    }

    #[test]
    fn seat_id_and_role_are_stored_by_record_data() {
        let mut eng = engine();
        let case = open(&mut eng, "alpha");
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        eng.admit_answer(&case, &cheap, State, &say("x"))
            .and_then(|admitted| eng.submit_answer(&cheap, admitted))
            .unwrap();
        assert_eq!(field(&eng, &case, "who").as_str().unwrap(), cheap.as_str());
        assert_eq!(field(&eng, &case, "role").as_str().unwrap(), "lead");
    }

    #[test]
    fn cause_fact_differs_for_two_equal_answers() {
        let mut eng = engine();
        let case = open(&mut eng, "alpha");
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        eng.admit_answer(&case, &cheap, State, &say("same"))
            .and_then(|admitted| eng.submit_answer(&cheap, admitted))
            .unwrap();
        eng.admit_answer(&case, &cheap, State, &say("same"))
            .and_then(|admitted| eng.submit_answer(&cheap, admitted))
            .unwrap();
        let ExactJson::Array(causes) = field(&eng, &case, "causes") else {
            panic!("causes is an array");
        };
        assert_eq!(causes.len(), 2);
        assert_ne!(causes.first(), causes.get(1));
        let answers: Vec<String> = eng
            .store()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "answer-recorded")
            .map(|e| e.id)
            .collect();
        let recorded: Vec<String> = causes
            .iter()
            .map(|c| c.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(recorded, answers);
        let replayed = replay_from_store(eng.store(), eng.validators()).unwrap();
        assert_eq!(replayed.cases(), &eng.snapshots());
    }

    fn forged(
        eng: &Engine<MemoryTrailStore, ManualClock>,
        edit: impl Fn(&mut StoredEntry),
    ) -> MemoryTrailStore {
        let mut entries = eng.store().read_all().unwrap();
        entries.iter_mut().for_each(edit);
        let artifacts = eng.store().read_spec_artifacts().unwrap();
        MemoryTrailStore::from_parts(artifacts, entries)
    }

    fn set_value(entry: &mut StoredEntry, key: &str, value: ExactJson) {
        if let ExactJson::Object(map) = &mut entry.payload {
            map.insert(key.to_owned(), value);
        }
    }

    #[test]
    fn digest_of_is_set_on_open_and_recomputed_after_a_write() {
        let mut eng = engine();
        let case = open(&mut eng, "alpha");
        assert_eq!(hash(&eng, &case), digest("alpha"));
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        eng.admit_answer(&case, &cheap, State, &say("x"))
            .and_then(|admitted| eng.submit_answer(&cheap, admitted))
            .unwrap();
        assert_eq!(hash(&eng, &case), digest("alpha"));
        eng.admit_answer(&case, &cheap, State, &say("beta"))
            .and_then(|admitted| eng.submit_answer(&cheap, admitted))
            .unwrap();
        assert_eq!(field(&eng, &case, "input").as_str().unwrap(), "beta");
        assert_eq!(hash(&eng, &case), digest("beta"));
    }

    #[test]
    fn a_tampered_digest_fails_replay() {
        let mut eng = engine();
        let case = open(&mut eng, "alpha");
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        eng.admit_answer(&case, &cheap, State, &say("x"))
            .and_then(|admitted| eng.submit_answer(&cheap, admitted))
            .unwrap();
        eng.admit_answer(&case, &cheap, State, &say("beta"))
            .and_then(|admitted| eng.submit_answer(&cheap, admitted))
            .unwrap();
        let wrong = || ExactJson::String(digest("forged"));
        let on_write = forged(&eng, |entry| {
            let is_digest =
                entry.payload.get("field").and_then(ExactJson::as_str) == Some("inputHash");
            if entry.kind == "case-data-recorded" && is_digest {
                set_value(entry, "value", wrong());
            }
        });
        let err = replay_from_store(&on_write, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::UnjustifiedEffect { .. }),
            "{err:?}"
        );
        let on_open = forged(&eng, |entry| {
            if entry.kind == "case-opened"
                && let ExactJson::Object(map) = &mut entry.payload
                && let Some(ExactJson::Object(data)) = map.get_mut("data")
            {
                data.insert("inputHash".to_owned(), wrong());
            }
        });
        let err = replay_from_store(&on_open, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::ForbiddenInitialField { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn replay_refuses_an_answer_from_a_seat_that_lost_its_label() {
        let mut eng = engine();
        let case = open(&mut eng, "alpha");
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        eng.admit_answer(&case, &cheap, State, &say("x"))
            .and_then(|admitted| eng.submit_answer(&cheap, admitted))
            .unwrap();
        let stripped = forged(&eng, |entry| {
            if entry.kind == "seat-bound"
                && let ExactJson::Object(map) = &mut entry.payload
            {
                map.remove("labels");
            }
        });
        let err = replay_from_store(&stripped, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::UnjustifiedTransition { .. }),
            "{err:?}"
        );
    }

    fn holder(pairs: &[(&str, &str)]) -> SeatHolder {
        pairs
            .iter()
            .map(|(k, v)| {
                (
                    NonEmptyString::new(*k).unwrap(),
                    NonEmptyString::new(*v).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn a_holder_change_is_a_new_seat_bound_that_keeps_the_seats_authority() {
        let mut eng = engine();
        let case = open(&mut eng, "alpha");
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        let opus = holder(&[("model", "claude-opus-5-5"), ("thread", "t-1")]);
        assert_eq!(eng.hold_seat(&cheap, opus.clone(), None).unwrap().len(), 1);
        assert_eq!(eng.hold_seat(&cheap, opus.clone(), None).unwrap().len(), 0);
        let sonnet = holder(&[("model", "sonnet"), ("thread", "t-1")]);
        assert_eq!(
            eng.hold_seat(&cheap, sonnet.clone(), None).unwrap().len(),
            1
        );
        eng.admit_answer(&case, &cheap, State, &say("x"))
            .and_then(|admitted| eng.submit_answer(&cheap, admitted))
            .unwrap();
        let replayed = replay_from_store(eng.store(), eng.validators()).unwrap();
        assert_eq!(replayed.seats(), eng.seats());
        assert_eq!(eng.seats().get(&cheap).unwrap().holder(), &sonnet);
        let unknown = SeatId::new("s-000099").unwrap();
        assert!(matches!(
            eng.hold_seat(&unknown, opus, None),
            Err(EngineError::UnknownSeat { .. })
        ));
    }

    fn identity(value: &str) -> SeatIdentity {
        SeatIdentity {
            env: NonEmptyString::new("FAKE_THREAD").unwrap(),
            value: NonEmptyString::new(value).unwrap(),
        }
    }

    #[test]
    fn a_declared_identity_finds_its_active_seat_and_replays() {
        let mut eng = engine();
        drop(open(&mut eng, "alpha"));
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        let strong = seat(&mut eng, "lead", rung("strong")).unwrap();
        let held = holder(&[("thread", "t-1")]);
        let t1 = Some(identity("t-1"));
        assert_eq!(
            eng.hold_seat(&cheap, held.clone(), t1.clone())
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            eng.hold_seat(&cheap, held.clone(), t1.clone())
                .unwrap()
                .len(),
            0
        );
        let is = |v: &'static str| move |id: &SeatIdentity| id.value.as_str() == v;
        assert_eq!(eng.seats_with_identity(is("t-1")), vec![cheap.clone()]);
        assert_eq!(eng.seats_with_identity(is("t-2")), Vec::<SeatId>::new());
        let replayed = replay_from_store(eng.store(), eng.validators()).unwrap();
        assert_eq!(replayed.seats(), eng.seats());
        assert_eq!(eng.hold_seat(&strong, held, t1).unwrap().len(), 1);
        assert_eq!(eng.seats_with_identity(is("t-1")).len(), 2);
        eng.close_seat(&cheap).unwrap();
        assert_eq!(eng.seats_with_identity(is("t-1")), vec![strong]);
    }

    #[test]
    fn replay_refuses_a_later_seat_bound_that_changes_more_than_the_holder() {
        let mut eng = engine();
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        eng.hold_seat(&cheap, holder(&[("model", "sonnet")]), None)
            .unwrap();
        let relabelled = forged(&eng, |entry| {
            if entry.kind == "seat-bound" && entry.payload.get("holder").is_some() {
                set_value(
                    entry,
                    "labels",
                    parse_exact_json(r#"{"rung":"strong"}"#).unwrap(),
                );
            }
        });
        let unchanged = forged(&eng, |entry| {
            if entry.kind == "seat-bound" {
                set_value(
                    entry,
                    "holder",
                    parse_exact_json(r#"{"model":"sonnet"}"#).unwrap(),
                );
            }
        });
        for store in [relabelled, unchanged] {
            let err = replay_from_store(&store, &ValidatorRegistry::new()).unwrap_err();
            assert!(matches!(err, ReplayError::DuplicateSeat { .. }), "{err:?}");
        }
    }

    fn work(id: &str) -> Work {
        let text = |v: &str| NonEmptyString::new(v).unwrap();
        let usd = parse_exact_json("0.25")
            .unwrap()
            .as_number()
            .unwrap()
            .clone();
        Work {
            id: text(id),
            started_at: text("2026-11-30T10:00:00.000Z"),
            ended_at: text("2026-11-30T10:00:05.000Z"),
            evidence: Some(WorkEvidence {
                readings: [(text("usd"), usd)].into(),
                ..WorkEvidence::default()
            }),
            cases: Vec::new(),
            outcome: None,
            profile: None,
            session: None,
        }
    }

    const PRE_W60: &str = include_str!("../fixtures/pre-w60-work-readings-trail.json");

    fn patch_fixture(kind: &str, raw: &str) -> MemoryTrailStore {
        let store = fixture_store(PRE_W60);
        let mut entries = store.read_all().unwrap();
        if let Some(e) = entries.iter_mut().find(|e| e.kind == kind) {
            set_value(e, "evidence", parse_exact_json(raw).unwrap());
        }
        MemoryTrailStore::from_parts(store.read_spec_artifacts().unwrap(), entries)
    }

    fn replay_err(store: &MemoryTrailStore) -> String {
        replay_from_store(store, &ValidatorRegistry::new())
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn legacy_pre_w60_replays_both_duration_mappings_and_refuses_conflicts() {
        let rep = replay_from_store(&fixture_store(PRE_W60), &ValidatorRegistry::new()).unwrap();
        let (mut works, mut checks) = (Vec::new(), Vec::new());
        for e in rep.entries() {
            if let Fact::WorkRecorded { work, .. } = e.fact() {
                works.push(work);
            } else if let Fact::CheckObserved { evidence, .. } = e.fact() {
                checks.push(evidence);
            }
        }
        let usd = NonEmptyString::new("usd").unwrap();
        let dur = NonEmptyString::new("durationMs").unwrap();
        let w0 = works[0].evidence.as_ref().unwrap();
        assert_eq!(w0.readings.get(&usd).map(JsonNumber::as_str), Some("0.25"));
        assert!(!w0.readings.contains_key(&dur) && works[1].evidence.is_none());
        let c0 = checks[0].as_ref().unwrap();
        assert_eq!(c0.duration_ms.map(JsonInteger::as_i64), Some(120));
        assert!(!c0.readings.contains_key(&dur));
        let dual_work = patch_fixture("work-recorded", r#"{"readings":{"usd":0.25}}"#);
        assert!(replay_err(&dual_work).contains("both evidence"));
        let dual_dur = patch_fixture(
            "check-observed",
            r#"{"durationMs":10,"readings":{"durationMs":10}}"#,
        );
        assert!(replay_err(&dual_dur).contains("both durationMs"));
    }

    #[test]
    fn evidence_at_accepts_only_canonical_iso_utc_and_work_refuses_times() {
        let ok = patch_fixture("check-observed", r#"{"at":"2026-11-30T10:00:00.000Z"}"#);
        assert!(replay_from_store(&ok, &ValidatorRegistry::new()).is_ok());
        for raw in [
            "2026-11-30T10:00:00Z",
            "2026-11-30T10:00:00.0Z",
            "2026-11-30T10:00:00.000+00:00",
            "2026-02-29T00:00:00.000Z",
        ] {
            let want = "YYYY-MM-DDTHH:MM:SS.sssZ";
            assert!(CanonicalUtc::parse(raw).unwrap_err().contains(want));
            let bad = patch_fixture("check-observed", &format!(r#"{{"at":"{raw}"}}"#));
            assert!(replay_err(&bad).contains(want));
        }
        let mut eng = engine();
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        eng.record_work(&cheap, work("w-time")).unwrap();
        let mut bad_w = work("w-dur");
        let dur_num = parse_exact_json("10").unwrap().as_number().unwrap().clone();
        bad_w.evidence = Some(WorkEvidence {
            readings: [(NonEmptyString::new("durationMs").unwrap(), dur_num)].into(),
            ..WorkEvidence::default()
        });
        let werr = eng.record_work(&cheap, bad_w).unwrap_err();
        assert_eq!(werr.code(), "INVALID_EVIDENCE");
        assert!(werr.fix().contains("use evidence.durationMs (observers)"));
        for raw in [
            r#"{"at":"2026-11-30T10:00:00.000Z"}"#,
            r#"{"durationMs":5}"#,
        ] {
            let ev = parse_exact_json(raw).unwrap();
            let bad = forged(&eng, |e| {
                let _ = (e.kind == "work-recorded").then(|| set_value(e, "evidence", ev.clone()));
            });
            assert!(
                replay_err(&bad)
                    .contains("work time is startedAt/endedAt; the host measures actions")
            );
        }
    }

    #[test]
    fn readings_scope_turn_is_recorded_and_kept_on_replay() {
        let mut eng = engine();
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        let mut turn = work("w-turn");
        if let Some(ev) = turn.evidence.as_mut() {
            ev.readings_scope = Some(ReadingsScope::Work);
        }
        eng.record_work(&cheap, turn).unwrap();
        let stored = eng.store().read_all().unwrap();
        let payload = stored.iter().find(|e| e.kind == "work-recorded").unwrap();
        let want = parse_exact_json(r#"{"readings":{"usd":0.25},"readingsScope":"turn"}"#);
        assert_eq!(payload.payload.get("evidence"), Some(&want.unwrap()));
        let replayed = replay_from_store(eng.store(), eng.validators()).unwrap();
        let scopes: Vec<_> = replayed
            .entries()
            .iter()
            .filter_map(|e| {
                let Fact::WorkRecorded { work, .. } = e.fact() else {
                    return None;
                };
                work.evidence.as_ref()?.readings_scope
            })
            .collect();
        assert_eq!(scopes, vec![ReadingsScope::Work]);
    }

    #[test]
    fn readings_scope_is_refused_off_turn_without_readings_and_off_work() {
        let mut eng = engine();
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        eng.record_work(&cheap, work("w-plain")).unwrap();
        for (raw, want) in [
            (
                r#"{"readings":{"usd":1},"readingsScope":"session"}"#,
                "must be \"turn\"",
            ),
            (
                r#"{"refs":[{"kind":"url"}],"readingsScope":"turn"}"#,
                "needs readings",
            ),
            (
                r#"{"readings":{"durationMs":1},"readingsScope":"turn"}"#,
                "cannot cover readings.durationMs",
            ),
        ] {
            let ev = parse_exact_json(raw).unwrap();
            let wire = WorkEvidence::from_wire_json(&ev, "work-recorded").unwrap_err();
            assert!(wire.to_string().contains(want), "{wire}");
            let bad = forged(&eng, |e| {
                let _ = (e.kind == "work-recorded").then(|| set_value(e, "evidence", ev.clone()));
            });
            assert!(replay_err(&bad).contains(want));
        }
        let before = eng.store().read_all().unwrap();
        let mut empty = work("w-empty");
        empty.evidence = Some(WorkEvidence {
            status: Some(200),
            readings_scope: Some(ReadingsScope::Work),
            ..WorkEvidence::default()
        });
        let refused = eng.record_work(&cheap, empty).unwrap_err();
        assert_eq!(refused.code(), "INVALID_EVIDENCE");
        assert_eq!(eng.store().read_all().unwrap(), before);
        let observed = patch_fixture(
            "check-observed",
            r#"{"readings":{"usd":1},"readingsScope":"turn"}"#,
        );
        assert!(replay_err(&observed).contains("readingsScope"));
    }

    #[test]
    fn work_is_recorded_once_per_seat_and_replay_refuses_a_second() {
        let mut eng = engine();
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        let strong = seat(&mut eng, "lead", rung("strong")).unwrap();
        assert_eq!(eng.record_work(&cheap, work("w-1")).unwrap().len(), 1);
        assert_eq!(eng.record_work(&cheap, work("w-1")).unwrap().len(), 0);
        assert_eq!(eng.record_work(&strong, work("w-1")).unwrap().len(), 1);
        assert_eq!(eng.record_work(&cheap, work("w-2")).unwrap().len(), 1);
        let replayed = replay_from_store(eng.store(), eng.validators()).unwrap();
        assert_eq!(replayed.seats(), eng.seats());
        let repeated = forged(&eng, |entry| {
            if entry.kind == "work-recorded"
                && entry.payload.get("work_id").and_then(ExactJson::as_str) == Some("w-2")
            {
                set_value(entry, "work_id", ExactJson::String(String::from("w-1")));
            }
        });
        let err = replay_from_store(&repeated, &ValidatorRegistry::new()).unwrap_err();
        assert!(matches!(err, ReplayError::DuplicateWork { .. }), "{err:?}");
    }

    #[test]
    fn work_recorded_without_cases_round_trips_byte_identical() {
        let raw = r#"{"ended_at":"2026-11-30T10:00:05.000Z","evidence":{"readings":{"usd":0.25},"readingsScope":"turn"},"seat_id":"s-000001","started_at":"2026-11-30T10:00:00.000Z","work_id":"w-legacy"}"#;
        let stored = StoredEntry {
            seq: Some(1),
            batch_id: String::from("b-000001"),
            id: String::from("f-000001"),
            at_ms: 100,
            spec_version: "a".repeat(64),
            case_id: None,
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("record-work"),
            },
            kind: String::from("work-recorded"),
            payload: parse_exact_json(raw).unwrap(),
        };
        let entry = stored.check().unwrap();
        let Fact::WorkRecorded { work, .. } = entry.fact() else {
            panic!("expected work-recorded");
        };
        assert_eq!(work.cases, Vec::new());
        assert_eq!(work.outcome, None);
        assert_eq!(work.profile, None);
        assert_eq!(work.session, None);
        let reencoded = canonicalize_json(&entry.fact().to_payload_exact().to_value()).unwrap();
        assert_eq!(reencoded.as_bytes(), raw.as_bytes());
        let rep = replay_from_store(&fixture_store(PRE_W60), &ValidatorRegistry::new()).unwrap();
        for e in rep.entries() {
            if let Fact::WorkRecorded { work, .. } = e.fact() {
                assert_eq!(work.cases, Vec::new());
                assert_eq!(work.outcome, None);
                assert_eq!(work.profile, None);
                assert_eq!(work.session, None);
            }
        }
    }

    #[test]
    fn work_recorded_without_outcome_profile_session_replays() {
        let rep = replay_from_store(&fixture_store(PRE_W60), &ValidatorRegistry::new()).unwrap();
        let works: Vec<&Work> = rep
            .entries()
            .iter()
            .filter_map(|e| {
                if let Fact::WorkRecorded { work, .. } = e.fact() {
                    Some(work)
                } else {
                    None
                }
            })
            .collect();
        assert!(
            !works.is_empty(),
            "expected work-recorded entries in fixture"
        );
        for w in works {
            assert_eq!(w.outcome, None);
            assert_eq!(w.profile, None);
            assert_eq!(w.session, None);
        }
        let mut eng = engine();
        let s = seat(&mut eng, "lead", rung("cheap")).unwrap();
        let mut turn = work("w-with-meta");
        turn.outcome = Some(WorkOutcome::Done);
        turn.profile = Some(NonEmptyString::new("telar.std/runtime/acp/1@primary").unwrap());
        turn.session = Some(NonEmptyString::new("sess-abc-123").unwrap());
        eng.record_work(&s, turn.clone()).unwrap();
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        let recorded = replayed
            .entries()
            .iter()
            .find_map(|e| {
                if let Fact::WorkRecorded { work, .. } = e.fact()
                    && work.id.as_str() == "w-with-meta"
                {
                    Some(work)
                } else {
                    None
                }
            })
            .expect("recorded turn");
        assert_eq!(recorded, &turn);
    }

    fn open_p_case(eng: &mut Engine<MemoryTrailStore, ManualClock>, input: &str) -> CaseId {
        let proto = ProtocolName::new("p").unwrap();
        let val = format!("\"{input}\"");
        eng.open_case(&proto, dm(&[("input", &val)]))
            .unwrap()
            .case_id
    }

    #[test]
    fn work_recorded_cases_omitted_when_empty_and_kept_when_set() {
        let mut eng = engine();
        let (c1, c2) = (open_p_case(&mut eng, "one"), open_p_case(&mut eng, "two"));
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        eng.record_work(&cheap, work("w-empty-cases")).unwrap();
        let mut two = work("w-two-cases");
        let want = vec![c2, c1];
        two.cases = want.clone();
        eng.record_work(&cheap, two).unwrap();
        let stored = eng.store().read_all().unwrap();
        let find_work = |wid: &str| {
            stored
                .iter()
                .find(|e| e.payload.get("work_id").and_then(ExactJson::as_str) == Some(wid))
                .unwrap()
        };
        assert!(find_work("w-empty-cases").payload.get("cases").is_none());
        let two_raw = find_work("w-two-cases");
        assert_eq!(
            two_raw.payload.get("cases"),
            Some(&parse_exact_json(r#"["c-000002","c-000001"]"#).unwrap())
        );
        let replayed = replay_from_store(eng.store(), eng.validators()).unwrap();
        let cases_by_id: Vec<_> = replayed
            .entries()
            .iter()
            .filter_map(|e| {
                let Fact::WorkRecorded { work, .. } = e.fact() else {
                    return None;
                };
                Some((work.id.as_str(), work.cases.as_slice()))
            })
            .collect();
        assert_eq!(
            cases_by_id,
            vec![
                ("w-empty-cases", [].as_slice()),
                ("w-two-cases", want.as_slice())
            ]
        );
        for bad_cases in [r#""c-000001""#, r#"[""]"#, "[123]"] {
            let mut bad = two_raw.clone();
            set_value(&mut bad, "cases", parse_exact_json(bad_cases).unwrap());
            assert!(matches!(
                bad.check().unwrap_err(),
                TrailError::MalformedPayload { .. }
            ));
        }
    }

    #[test]
    fn work_recorded_refuses_unknown_cases_live_and_on_replay() {
        let mut eng = engine();
        let proto = ProtocolName::new("p").unwrap();
        let c1 = eng
            .open_case(&proto, dm(&[("input", "\"one\"")]))
            .unwrap()
            .case_id;
        let cheap = seat(&mut eng, "lead", rung("cheap")).unwrap();
        let mut bad = work("w-unknown");
        bad.cases = vec![c1.clone(), CaseId::new("c-999999").unwrap()];
        let err = eng.record_work(&cheap, bad).unwrap_err();
        assert!(
            matches!(err, EngineError::UnknownCase { ref case_id } if case_id == "c-999999"),
            "{err:?}"
        );
        let mut good = work("w-good");
        good.cases = vec![c1];
        eng.record_work(&cheap, good).unwrap();
        let forged_store = forged(&eng, |entry| {
            if entry.kind == "work-recorded" {
                set_value(
                    entry,
                    "cases",
                    parse_exact_json(r#"["c-000001","c-999999"]"#).unwrap(),
                );
            }
        });
        let rerr = replay_from_store(&forged_store, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(rerr, ReplayError::UnknownCase { ref case_id } if case_id == "c-999999"),
            "{rerr:?}"
        );
    }

    const OUTER: &str = r#""outer":{"states":["start","waiting","closed"],"start":"start","final":["closed"],"data":"open","openData":"open","children":["p"],"steps":[{"name":"spawn","from":"start","to":"waiting","needs":[],"then":[{"kind":"open-child","protocol":"p","forRole":"lead","dataMap":{"input":{"$field":"input"}HASH}}]},{"name":"finish","from":"waiting","to":"closed","needs":[{"kind":"answer","roles":["lead"],"shape":"answer"}],"then":[]}]},"#;

    fn parent_spec(hash: &str) -> Result<InstallationSpec, Vec<SpecProblem>> {
        let outer = OUTER.replace("HASH", hash);
        let json = SPEC.replace(r#""protocols":{"#, &format!(r#""protocols":{{{outer}"#));
        StoredInstallationSpec::from_json_str(&json).and_then(StoredInstallationSpec::admit)
    }

    #[test]
    fn a_parent_opens_a_child_whose_digest_of_field_the_engine_fills() {
        let spec = parent_spec("").unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let validators = ValidatorRegistry::new();
        let store = MemoryTrailStore::default();
        let mut eng = Engine::new(
            spec,
            store,
            clock,
            validators,
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let outer = ProtocolName::new("outer").unwrap();
        let parent = eng
            .open_case(&outer, dm(&[("input", "\"alpha\"")]))
            .unwrap()
            .case_id;
        let snapshots = eng.snapshots();
        let child = snapshots.keys().find(|id| **id != parent).unwrap();
        assert_eq!(snapshots[child].protocol().as_str(), "p");
        assert_eq!(hash(&eng, child), digest("alpha"));
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &snapshots);

        let supplied = parent_spec(r#","inputHash":{"$field":"input"}"#).unwrap_err();
        assert!(
            supplied.iter().any(|p| p
                .message
                .contains("managed field \"inputHash\" forbids open-child")),
            "{supplied:?}"
        );
    }
}

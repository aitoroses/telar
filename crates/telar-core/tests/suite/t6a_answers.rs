#[cfg(test)]
mod tests {
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{Entry, TrailStore};
    use telar_core::world::TimestampMs;

    use telar_core::case::{
        DebtSubject::State, Engine, EngineError, OpenDebt, answer_instructions,
        answer_instructions_for_variant, replay_from_store,
    };
    use telar_core::protocol::{
        Audience, CaseId, DataMap, ExactJson, FieldProblem, FieldProblems, InstallationSpec,
        JsonPointer, NonEmptyString, ProblemCode, ProtocolName, RoleName, ValidatorId,
        ValidatorRegistry, ValueValidator, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::world::{ManualClock, NoEvaluators};

    struct NoBang;
    impl ValueValidator for NoBang {
        fn check(&self, value: &ExactJson, at: &JsonPointer) -> Vec<FieldProblem> {
            if !value.as_str().is_some_and(|s| s.contains('!')) {
                return Vec::new();
            }
            vec![FieldProblem::new(
                at.clone(),
                ProblemCode::Validator(ValidatorId::new("test.ns/no-bang/1").unwrap()),
                NonEmptyString::new("bang is not allowed").unwrap(),
                NonEmptyString::new("remove '!' from text").unwrap(),
            )]
        }
    }

    const SPEC_JSON: &str = r#"{"format":"telar.spec/1","name":"t6a-ans","governedBy":"ops","schemas":{"d":{"kind":"struct","fields":{}},"note-str":{"kind":"string","nonEmpty":true,"maxLength":8,"validator":"test.ns/no-bang/1","description":"Short note","examples":["ok"],"audience":"person"},"matrix-ans":{"kind":"struct","fields":{"title":{"schema":{"kind":"ref","schema":"note-str","description":"Title line"}},"count":{"schema":{"kind":"number","integer":true,"min":1,"max":5,"description":"Retry count","audience":"agent"}},"level":{"schema":{"kind":"enum","values":["low","high"]}},"tags":{"schema":{"kind":"array","item":{"kind":"string","nonEmpty":true},"nonEmpty":true}}}},"union-ans":{"kind":"union","tag":"_tag","description":"Action choice","variants":{"Note":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Note"}},"text":{"schema":{"kind":"ref","schema":"note-str"}}}},"Merge":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Merge"}},"head":{"schema":{"kind":"string","nonEmpty":true,"description":"Commit sha"}}}},"Close":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Close"}}}}}}},"classes":{"ops":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}},"roles":{"actor":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"s-note","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"union-ans","variants":["Note"]}],"then":[]},{"name":"s-merge","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"union-ans","variants":["Merge"]}],"then":[]}]}},"roster":{"seating":{},"bindings":{"actor":{"by":"all"}},"caps":{},"grants":{}}}"#;

    fn dm(pairs: &[(&str, &str)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, r)| ((*k).to_owned(), parse_exact_json(r).unwrap()))
            .collect()
    }

    fn reg() -> ValidatorRegistry {
        let mut r = ValidatorRegistry::new();
        r.register("test.ns/no-bang/1", Box::new(NoBang));
        r
    }

    const UNION_STEPS: &str = r#""steps":[{"name":"s-note","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"union-ans","variants":["Note"]}],"then":[]},{"name":"s-merge","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"union-ans","variants":["Merge"]}],"then":[]}]"#;
    const MATRIX_STEPS: &str = r#""steps":[{"name":"s-mat","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"matrix-ans"}],"then":[]}]"#;

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn seated(steps: &str) -> (Eng, CaseId, SeatId) {
        let spec = InstallationSpec::from_json(&SPEC_JSON.replace(UNION_STEPS, steps)).unwrap();
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(0)),
            reg(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let cid = eng
            .open_case(&ProtocolName::new("p").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let sid = eng
            .bind_seat(RoleName::new("actor").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        (eng, cid, sid)
    }

    fn open_debt(steps: &str) -> OpenDebt {
        let (eng, _, sid) = seated(steps);
        eng.seat_debts(&sid).into_iter().next().unwrap()
    }

    fn admit_problems(steps: &str, payload: &DataMap) -> FieldProblems {
        let (eng, cid, sid) = seated(steps);
        match eng.admit_answer(&cid, &sid, State, payload) {
            Err(EngineError::InvalidAnswerShape { problems, .. }) => *problems,
            other => panic!("expected InvalidAnswerShape, got {other:?}"),
        }
    }

    #[test]
    fn check_answer_returns_only_failing_fields() {
        let p = dm(&[
            ("title", r#""good""#),
            ("count", "10"),
            ("level", r#""low""#),
            ("tags", r#"["a"]"#),
        ]);
        let errs = admit_problems(MATRIX_STEPS, &p);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs.first().path.as_str(), "/count");
        assert_eq!(errs.first().code, ProblemCode::OutOfRange);
    }

    #[test]
    fn wrong_tag_lists_allowed_variants() {
        for bad in [r#""Unknown""#, r#""Close""#] {
            let errs = admit_problems(UNION_STEPS, &dm(&[("_tag", bad)]));
            assert_eq!(errs.len(), 1);
            assert_eq!(errs.first().path.as_str(), "/_tag");
            assert_eq!(errs.first().code, ProblemCode::WrongVariant);
            let fix = errs.first().fix.as_str();
            assert!(fix.contains("Merge") && fix.contains("Note") && !fix.contains("Close"));
        }
    }

    #[test]
    fn field_problem_matrix_covers_every_problem_code() {
        let base = |ov: &[(&str, &str)]| {
            let mut m = dm(&[
                ("title", r#""ok""#),
                ("count", "1"),
                ("level", r#""low""#),
                ("tags", r#"["a"]"#),
            ]);
            for &(k, v) in ov {
                m.insert(k.to_owned(), parse_exact_json(v).unwrap());
            }
            m
        };
        let mut missing = base(&[]);
        missing.remove("title");
        let vid = ValidatorId::new("test.ns/no-bang/1").unwrap();
        let cases = [
            ("/title", missing, ProblemCode::Missing),
            ("/extra", base(&[("extra", "1")]), ProblemCode::UnknownField),
            ("/count", base(&[("count", "1.5")]), ProblemCode::WrongType),
            ("/title", base(&[("title", r#""""#)]), ProblemCode::TooShort),
            (
                "/title",
                base(&[("title", r#""123456789""#)]),
                ProblemCode::TooLong,
            ),
            ("/count", base(&[("count", "0")]), ProblemCode::OutOfRange),
            (
                "/level",
                base(&[("level", r#""mid""#)]),
                ProblemCode::NotInEnum,
            ),
            (
                "/title",
                base(&[("title", r#""hi!""#)]),
                ProblemCode::Validator(vid),
            ),
        ];
        for (path, payload, code) in &cases {
            let errs = admit_problems(MATRIX_STEPS, payload);
            assert_eq!(errs.len(), 1);
            assert_eq!(errs.first().path.as_str(), *path);
            assert_eq!(&errs.first().code, code);
        }
    }

    #[test]
    fn too_long_reports_actual_char_count_for_ascii_and_utf8() {
        for title in [r#""123456789""#, r#""ééééééééé""#] {
            let payload = dm(&[
                ("title", title),
                ("count", "1"),
                ("level", r#""low""#),
                ("tags", r#"["a"]"#),
            ]);
            let errs = admit_problems(MATRIX_STEPS, &payload);
            assert_eq!(errs.len(), 1);
            let prob = errs.first();
            assert_eq!(prob.path.as_str(), "/title");
            assert_eq!(prob.code, ProblemCode::TooLong);
            assert_eq!(prob.message.as_str(), "string length 9 exceeds maxLength 8");
            assert_eq!(prob.fix.as_str(), "shorten to at most 8 characters");
        }
    }

    #[test]
    fn answer_instructions_emits_annotations_and_variants() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let md = open_debt(MATRIX_STEPS);
        let inst = answer_instructions(spec.cases(), &md);
        assert_eq!(inst, answer_instructions(spec.cases(), &md));
        let title = inst
            .fields
            .iter()
            .find(|f| f.path.as_str() == "/title")
            .unwrap();
        assert_eq!(
            title.description.as_ref().map(NonEmptyString::as_str),
            Some("Title line")
        );
        assert_eq!(title.audience, Some(Audience::Person));
        assert_eq!(title.limits.max_length, Some(8));
        let ud = open_debt(UNION_STEPS);
        assert_eq!(
            ud.variants(),
            Some(&[String::from("Merge"), String::from("Note")][..])
        );
        let merge = answer_instructions_for_variant(spec.cases(), &ud, "Merge").unwrap();
        assert_eq!(merge.variants, vec![String::from("Merge")]);
        assert!(
            merge
                .fields
                .iter()
                .any(|f| f.path.as_str() == "/head" && f.required)
        );
        assert!(answer_instructions_for_variant(spec.cases(), &ud, "Close").is_none());
    }

    #[test]
    fn admitted_answer_round_trips_and_goes_stale_once_its_debt_closes() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(0)),
            reg(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let cid = eng
            .open_case(&ProtocolName::new("p").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let sid = eng
            .bind_seat(RoleName::new("actor").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let bad = eng
            .admit_answer(
                &cid,
                &sid,
                State,
                &dm(&[("_tag", r#""Note""#), ("text", r#""bad!""#)]),
            )
            .unwrap_err();
        assert!(matches!(bad, EngineError::InvalidAnswerShape { .. }));
        let note = dm(&[("_tag", r#""Note""#), ("text", r#""clean""#)]);
        let admitted = eng.admit_answer(&cid, &sid, State, &note).unwrap();
        let stale = eng.admit_answer(&cid, &sid, State, &note).unwrap();
        eng.submit_answer(&sid, admitted).unwrap();
        assert!(eng.submit_answer(&sid, stale).is_err());
        assert_eq!(
            replay_from_store(eng.store(), eng.validators())
                .unwrap()
                .cases()
                .get(&cid),
            eng.snapshot(&cid)
        );
    }

    #[test]
    fn open_existing_reconstructs_state_and_submits_answer() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(10)),
            reg(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let cid = eng
            .open_case(&ProtocolName::new("p").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let sid = eng
            .bind_seat(RoleName::new("actor").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let cloned_store = MemoryTrailStore::from_parts(
            eng.store().read_spec_artifacts().unwrap(),
            eng.store().read_all().unwrap(),
        );
        let clock = ManualClock::new(TimestampMs::new(20));
        let mut reopened = Engine::open_existing(
            cloned_store,
            clock,
            reg(),
            (Box::new(NoEvaluators), |_hook| Ok(None)),
        )
        .unwrap();
        let open_debt = reopened.seat_debts(&sid).into_iter().next().unwrap();
        let inst = answer_instructions(reopened.cases_spec(), &open_debt);
        assert!(inst.to_json_value().get("fields").is_some());
        let note = dm(&[("_tag", r#""Note""#), ("text", r#""clean""#)]);
        let admitted = reopened.admit_answer(&cid, &sid, State, &note).unwrap();
        reopened.submit_answer(&sid, admitted).unwrap();
        let replayed = replay_from_store(reopened.store(), reopened.validators()).unwrap();
        assert_eq!(replayed.cases().get(&cid), reopened.snapshot(&cid));
    }

    #[test]
    fn a_rehearsed_answer_stages_what_submit_appends_and_writes_nothing() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(0)),
            reg(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let cid = eng
            .open_case(&ProtocolName::new("p").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let sid = eng
            .bind_seat(RoleName::new("actor").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let note = dm(&[("_tag", r#""Note""#), ("text", r#""clean""#)]);
        let before = (
            eng.store().read_all().unwrap().len(),
            eng.snapshot(&cid).cloned(),
        );
        let rehearsed = eng
            .rehearse_answer(&sid, eng.admit_answer(&cid, &sid, State, &note).unwrap())
            .unwrap();
        assert_eq!(
            (
                eng.store().read_all().unwrap().len(),
                eng.snapshot(&cid).cloned()
            ),
            before
        );
        let submitted = eng
            .submit_answer(&sid, eng.admit_answer(&cid, &sid, State, &note).unwrap())
            .unwrap();
        let facts =
            |entries: &[Entry]| entries.iter().map(|e| e.fact().clone()).collect::<Vec<_>>();
        assert_ne!(rehearsed, Vec::new());
        assert_eq!(facts(&rehearsed), facts(&submitted));
    }
}

#[cfg(test)]
mod variant_instructions {
    use telar_core::trail::MemoryTrailStore;

    use telar_core::case::{Engine, answer_instructions};
    use telar_core::protocol::{
        DataMap, InstallationSpec, NonEmptyString, ProtocolName, RoleName, ValidatorRegistry,
    };
    use telar_core::seat::SeatKey;
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"t6a-var","governedBy":"ops","schemas":{"d":{"kind":"struct","fields":{}},"ans":{"kind":"union","tag":"_tag","variants":{"Defer":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Defer"}},"shared":{"schema":{"kind":"number","integer":true,"description":"Defer days"}}}},"Merge":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Merge"}},"shared":{"schema":{"kind":"string","nonEmpty":true,"description":"Merge summary"}}}}}}},"classes":{"ops":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}},"roles":{"actor":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"s-defer","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"ans","variants":["Defer"]}],"then":[]},{"name":"s-merge","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"ans","variants":["Merge"]}],"then":[]}]}},"roster":{"seating":{},"bindings":{"actor":{"by":"all"}},"caps":{},"grants":{}}}"#;

    #[test]
    fn instructions_stay_distinct_per_variant_when_field_contracts_differ() {
        let spec = InstallationSpec::from_json(SPEC).unwrap();
        let cases = spec.cases().clone();
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(0)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        eng.open_case(&ProtocolName::new("p").unwrap(), DataMap::new())
            .unwrap();
        let sid = eng
            .bind_seat(RoleName::new("actor").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let debt = eng.seat_debts(&sid).into_iter().next().unwrap();
        let inst = answer_instructions(&cases, &debt);
        assert_eq!(inst.tag.as_deref(), Some("_tag"));
        let shared: Vec<_> = inst
            .fields
            .iter()
            .filter(|f| f.path.as_str() == "/shared")
            .map(|f| {
                (
                    f.variant.as_deref(),
                    f.kind,
                    f.required,
                    f.description.as_ref().map(NonEmptyString::as_str),
                )
            })
            .collect();
        assert_eq!(
            shared,
            vec![
                (Some("Defer"), "number", true, Some("Defer days")),
                (Some("Merge"), "string", true, Some("Merge summary")),
            ]
        );
    }
}

#[cfg(test)]
mod tests {
    include!("common/mod.rs");

    use telar_core::case::{Engine, EngineError, replay_from_store};
    use telar_core::protocol::{
        DataMap, ExactJson, FieldProblem, FieldProblems, InstallationSpec, JsonPointer,
        NonEmptyString, ProblemCode, ProtocolName, RoleName, ValidatorId, ValidatorRegistry,
        ValueValidator, parse_exact_json,
    };
    use telar_core::seat::SeatBinding;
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

    const SPEC_JSON: &str = r#"{"format":"telar.spec/1","name":"t6a-ans","governedBy":"ops","schemas":{"d":{"kind":"struct","fields":{}},"note-str":{"kind":"string","nonEmpty":true,"maxLength":8,"validator":"test.ns/no-bang/1","description":"Short note","examples":["ok"],"audience":"person"},"matrix-ans":{"kind":"struct","fields":{"title":{"schema":{"kind":"ref","schema":"note-str","description":"Title line"}},"count":{"schema":{"kind":"number","integer":true,"min":1,"max":5,"description":"Retry count","audience":"agent"}},"level":{"schema":{"kind":"enum","values":["low","high"]}},"tags":{"schema":{"kind":"array","item":{"kind":"string","nonEmpty":true},"nonEmpty":true}}}},"union-ans":{"kind":"union","tag":"_tag","description":"Action choice","variants":{"Note":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Note"}},"text":{"schema":{"kind":"ref","schema":"note-str"}}}},"Merge":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Merge"}},"head":{"schema":{"kind":"string","nonEmpty":true,"description":"Commit sha"}}}},"Close":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Close"}}}}}}},"classes":{"ops":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}},"roles":{"actor":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"s-note","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"union-ans","variants":["Note"]}],"then":[]},{"name":"s-merge","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"union-ans","variants":["Merge"]}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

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

    fn admit_problems(steps: &str, payload: &DataMap) -> FieldProblems {
        let spec = InstallationSpec::from_json(&SPEC_JSON.replace(UNION_STEPS, steps)).unwrap();
        let mut eng = Engine::new(
            spec,
            TestStore::default(),
            ManualClock::new(TimestampMs::new(0)),
            reg(),
            Box::new(NoEvaluators),
        )
        .unwrap();
        let cid = eng
            .open_case(&ProtocolName::new("p").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let sid = eng
            .bind_seat(RoleName::new("actor").unwrap(), SeatBinding::All)
            .unwrap()
            .seat_id;
        match eng.admit_answer(&cid, &sid, payload) {
            Err(EngineError::InvalidAnswerShape { problems }) => problems,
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
    fn admitted_answer_round_trips_and_goes_stale_once_its_debt_closes() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let mut eng = Engine::new(
            spec,
            TestStore::default(),
            ManualClock::new(TimestampMs::new(0)),
            reg(),
            Box::new(NoEvaluators),
        )
        .unwrap();
        let cid = eng
            .open_case(&ProtocolName::new("p").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let sid = eng
            .bind_seat(RoleName::new("actor").unwrap(), SeatBinding::All)
            .unwrap()
            .seat_id;
        let bad = eng
            .admit_answer(
                &cid,
                &sid,
                &dm(&[("_tag", r#""Note""#), ("text", r#""bad!""#)]),
            )
            .unwrap_err();
        assert!(matches!(bad, EngineError::InvalidAnswerShape { .. }));
        let note = dm(&[("_tag", r#""Note""#), ("text", r#""clean""#)]);
        let admitted = eng.admit_answer(&cid, &sid, &note).unwrap();
        let stale = eng.admit_answer(&cid, &sid, &note).unwrap();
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
    fn a_rehearsed_answer_stages_what_submit_appends_and_writes_nothing() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let mut eng = Engine::new(
            spec,
            TestStore::default(),
            ManualClock::new(TimestampMs::new(0)),
            reg(),
            Box::new(NoEvaluators),
        )
        .unwrap();
        let cid = eng
            .open_case(&ProtocolName::new("p").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        let sid = eng
            .bind_seat(RoleName::new("actor").unwrap(), SeatBinding::All)
            .unwrap()
            .seat_id;
        let note = dm(&[("_tag", r#""Note""#), ("text", r#""clean""#)]);
        let before = (eng.store().entries.len(), eng.snapshot(&cid).cloned());
        let rehearsed = eng
            .rehearse_answer(&sid, eng.admit_answer(&cid, &sid, &note).unwrap())
            .unwrap();
        assert_eq!(
            (eng.store().entries.len(), eng.snapshot(&cid).cloned()),
            before
        );
        let submitted = eng
            .submit_answer(&sid, eng.admit_answer(&cid, &sid, &note).unwrap())
            .unwrap();
        let facts =
            |entries: &[Entry]| entries.iter().map(|e| e.fact().clone()).collect::<Vec<_>>();
        assert_ne!(rehearsed, Vec::new());
        assert_eq!(facts(&rehearsed), facts(&submitted));
    }
}

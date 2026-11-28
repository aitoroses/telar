#[cfg(test)]
mod tests {
    include!("common/mod.rs");

    use telar_core::case::{
        Engine, EngineError, OpenDebt, answer_instructions, answer_instructions_for_variant,
        check_answer, replay_from_store,
    };
    use telar_core::protocol::{
        Audience, CaseId, DataMap, ExactJson, FieldProblem, InstallationSpec, JsonPointer,
        NonEmptyString, ProblemCode, ProtocolName, RoleName, SchemaName, ValidatorId,
        ValidatorRegistry, ValueValidator, parse_exact_json,
    };
    use telar_core::seat::SeatBinding;
    use telar_core::trail::AnswerShape;
    use telar_core::world::ManualClock;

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

    fn debt(shape: &str, variants: Option<Vec<&str>>) -> OpenDebt {
        OpenDebt {
            case_id: CaseId::from_counter(1),
            role: RoleName::new("actor").unwrap(),
            shape: AnswerShape::schema(SchemaName::new(shape).unwrap()).unwrap(),
            variants: variants.map(|v| v.into_iter().map(ToOwned::to_owned).collect()),
            reason: None,
        }
    }

    #[test]
    fn check_answer_returns_only_failing_fields() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let p = dm(&[
            ("title", r#""good""#),
            ("count", "10"),
            ("level", r#""low""#),
            ("tags", r#"["a"]"#),
        ]);
        let errs = check_answer(spec.cases(), &debt("matrix-ans", None), &p, &reg()).unwrap_err();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs.first().path.as_str(), "/count");
        assert_eq!(errs.first().code, ProblemCode::OutOfRange);
    }

    #[test]
    fn wrong_tag_lists_allowed_variants() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let d = debt("union-ans", Some(vec!["Merge", "Note"]));
        for bad in [r#""Unknown""#, r#""Close""#] {
            let errs = check_answer(spec.cases(), &d, &dm(&[("_tag", bad)]), &reg()).unwrap_err();
            assert_eq!(errs.len(), 1);
            assert_eq!(errs.first().path.as_str(), "/_tag");
            assert_eq!(errs.first().code, ProblemCode::WrongVariant);
            let fix = errs.first().fix.as_str();
            assert!(fix.contains("Merge") && fix.contains("Note") && !fix.contains("Close"));
        }
    }

    #[test]
    fn field_problem_matrix_covers_every_problem_code() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let d = debt("matrix-ans", None);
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
            let errs = check_answer(spec.cases(), &d, payload, &reg()).unwrap_err();
            assert_eq!(errs.len(), 1);
            assert_eq!(errs.first().path.as_str(), *path);
            assert_eq!(&errs.first().code, code);
        }
    }

    #[test]
    fn answer_instructions_emits_annotations_and_variants() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let inst = answer_instructions(spec.cases(), &debt("matrix-ans", None));
        assert_eq!(
            inst,
            answer_instructions(spec.cases(), &debt("matrix-ans", None))
        );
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
        let ud = debt("union-ans", Some(vec!["Merge", "Note"]));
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
    fn submit_admitted_answer_round_trip() {
        let spec = InstallationSpec::from_json(SPEC_JSON).unwrap();
        let mut eng = Engine::new(
            spec,
            TestStore::default(),
            ManualClock::new(TimestampMs::new(0)),
            reg(),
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
        let open_debt = eng.seat_debts(&sid).into_iter().next().unwrap();
        let bad = eng
            .submit_answer(
                &cid,
                &sid,
                dm(&[("_tag", r#""Note""#), ("text", r#""bad!""#)]),
            )
            .unwrap_err();
        assert!(matches!(bad, EngineError::InvalidAnswerShape { .. }));
        let admitted = check_answer(
            eng.cases_spec(),
            &open_debt,
            &dm(&[("_tag", r#""Note""#), ("text", r#""clean""#)]),
            eng.validators(),
        )
        .unwrap();
        eng.submit_admitted_answer(&sid, admitted).unwrap();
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
            TestStore::default(),
            ManualClock::new(TimestampMs::new(10)),
            reg(),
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
        let cloned_store = TestStore {
            artifacts: eng.store().artifacts.clone(),
            entries: eng.store().entries.clone(),
        };
        let mut reopened =
            Engine::open_existing(cloned_store, ManualClock::new(TimestampMs::new(20)), reg())
                .unwrap();
        let open_debt = reopened.seat_debts(&sid).into_iter().next().unwrap();
        let inst = answer_instructions(reopened.cases_spec(), &open_debt);
        assert!(inst.to_json_value().get("fields").is_some());
        let admitted = check_answer(
            reopened.cases_spec(),
            &open_debt,
            &dm(&[("_tag", r#""Note""#), ("text", r#""clean""#)]),
            reopened.validators(),
        )
        .unwrap();
        reopened.submit_admitted_answer(&sid, admitted).unwrap();
        let replayed = replay_from_store(reopened.store(), reopened.validators()).unwrap();
        assert_eq!(replayed.cases().get(&cid), reopened.snapshot(&cid));
    }
}

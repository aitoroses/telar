#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use telar_core::case::{
        AwaitedCheck, BriefCondition, Candidate, CheckOutcome, DebtSubject::State, Engine,
        EngineError, NeedStatus, ReplayError, ReplayedWorld, replay_from_store_with,
        replay_view_from_store_with,
    };
    use telar_core::protocol::{
        CheckId, DataMap, EvaluatorId, ExactJson, InstallationSpec, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{Principal, SeatId, SeatKey};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{StoredEntry, TrailStore};
    use telar_core::world::TimestampMs;
    use telar_core::world::{CheckEvaluator, Evaluation, EvaluatorError, ManualClock};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"t7a-computed","schemas":{"cmp-args":{"kind":"struct","fields":{"left":{"schema":{"kind":"number"}},"right":{"schema":{"kind":"number"}}}},"pos-args":{"kind":"struct","fields":{"left":{"schema":{"kind":"number","min":0}},"right":{"schema":{"kind":"number"}}}},"ci-args":{"kind":"struct","fields":{"tag":{"schema":{"kind":"string","nonEmpty":true}}}},"data":{"kind":"struct","fields":{"score":{"schema":{"kind":"number"}},"limit":{"schema":{"kind":"number"}},"tag":{"schema":{"kind":"string","nonEmpty":true}},"missing":{"schema":{"kind":"number"},"optional":true}}},"ans":{"kind":"struct","fields":{"text":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"}},"checks":{"cmp.gt":{"input":"cmp-args","evaluator":"telar.std/compare/1"},"cmp.pos":{"input":"pos-args","evaluator":"telar.std/compare/1"},"guild.gt":{"input":"cmp-args","evaluator":"guild.gt"},"guild.alias":{"input":"cmp-args","evaluator":"guild.gt"},"world.ci":{"input":"ci-args"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["waiting","left","right"],"start":"waiting","final":["left","right"],"data":"data","openData":"data","children":[],"steps":[STEPS]}},"roster":{"seating":{},"bindings":{"lead":{"by":"all"}},"caps":{},"grants":{}}}"#;
    const CI: &str = r#"{"kind":"check","check":"world.ci","args":{"tag":{"$field":"tag"}}}"#;
    const ANSWER: &str = r#"{"kind":"answer","roles":["lead"],"shape":"ans"}"#;

    #[derive(Debug)]
    struct GreaterThan;

    impl CheckEvaluator for GreaterThan {
        fn evaluate(
            &mut self,
            _: &EvaluatorId,
            args: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            let num = |k: &str| {
                args.get(k)
                    .and_then(|v| v.to_json_string().parse::<f64>().ok())
            };
            Ok(if num("left") > num("right") {
                Evaluation::pass(None)
            } else {
                Evaluation::fail(None)
            })
        }
    }

    #[derive(Debug)]
    struct Counting(Rc<Cell<usize>>);

    impl CheckEvaluator for Counting {
        fn evaluate(
            &mut self,
            id: &EvaluatorId,
            args: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            self.0.set(self.0.get().saturating_add(1));
            GreaterThan.evaluate(id, args)
        }
    }

    fn cmp(check: &str) -> String {
        format!(
            r#"{{"kind":"check","check":"{check}","args":{{"left":{{"$field":"score"}},"right":{{"$field":"limit"}}}}}}"#
        )
    }

    fn step(name: &str, to: &str, needs: &[&str]) -> String {
        let needs = needs.join(",");
        format!(r#"{{"name":"{name}","from":"waiting","to":"{to}","needs":[{needs}],"then":[]}}"#)
    }

    #[derive(Debug)]
    struct FailingPlugin;

    impl CheckEvaluator for FailingPlugin {
        fn evaluate(
            &mut self,
            id: &EvaluatorId,
            args: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            match id {
                EvaluatorId::Plugin(_) => Err(EvaluatorError {
                    evaluator: id.clone(),
                    reason: "plugin down".to_owned(),
                }),
                EvaluatorId::Std(_) => GreaterThan.evaluate(id, args),
            }
        }
    }

    fn engine(steps: &[String]) -> Engine<MemoryTrailStore, ManualClock> {
        engine_with(steps, Box::new(GreaterThan))
    }

    fn engine_with(
        steps: &[String],
        evaluator: Box<dyn CheckEvaluator>,
    ) -> Engine<MemoryTrailStore, ManualClock> {
        let json = SPEC.replace("STEPS", &steps.join(","));
        let spec: InstallationSpec = StoredInstallationSpec::from_json_str(&json)
            .unwrap()
            .admit()
            .unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        Engine::new(
            spec,
            MemoryTrailStore::default(),
            clock,
            ValidatorRegistry::new(),
            (evaluator, None),
        )
        .unwrap()
    }

    fn dm(pairs: &[(&str, &str)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, raw)| ((*k).to_owned(), parse_exact_json(raw).unwrap()))
            .collect()
    }

    fn data(score: &str) -> DataMap {
        dm(&[("score", score), ("limit", "3"), ("tag", "\"t\"")])
    }

    fn proto() -> ProtocolName {
        ProtocolName::new("p").unwrap()
    }

    fn ci_id() -> CheckId {
        CheckId::new("world.ci").unwrap()
    }

    fn observe_ci(eng: &mut Engine<MemoryTrailStore, ManualClock>) -> Result<(), EngineError> {
        let args = dm(&[("tag", "\"t\"")]);
        eng.observe_check(&ci_id(), &args, CheckOutcome::Passed, None)
            .map(drop)
    }

    fn gated() -> Engine<MemoryTrailStore, ManualClock> {
        engine(&[step("go", "left", &[CI, &cmp("cmp.gt")])])
    }

    fn replay(eng: &Engine<MemoryTrailStore, ManualClock>) -> ReplayedWorld {
        replay_from_store_with(eng.store(), eng.validators(), &mut GreaterThan).unwrap()
    }

    fn computed(eng: &Engine<MemoryTrailStore, ManualClock>) -> usize {
        let facts = eng.store().read_all().unwrap();
        facts
            .iter()
            .filter(|e| e.payload.get("method").is_some())
            .count()
    }

    #[test]
    fn computed_check_gates_step_and_replays() {
        let mut eng = gated();
        let held = eng.open_case(&proto(), data("5")).unwrap().case_id;
        let blocked = eng.open_case(&proto(), data("1")).unwrap().case_id;
        observe_ci(&mut eng).unwrap();
        assert_eq!(eng.snapshot(&held).unwrap().state().as_str(), "left");
        assert_eq!(eng.snapshot(&blocked).unwrap().state().as_str(), "waiting");
        assert_eq!(computed(&eng), 1);
        assert_eq!(eng.awaited_checks().len(), 0);
        assert_eq!(replay(&eng).cases(), &eng.snapshots());
    }

    #[test]
    fn world_event_for_computed_check_is_refused() {
        let mut eng = gated();
        eng.open_case(&proto(), data("5")).unwrap();
        let args = dm(&[("left", "5"), ("right", "3")]);
        let check = CheckId::new("cmp.gt").unwrap();
        let err = eng
            .observe_check(&check, &args, CheckOutcome::Passed, None)
            .unwrap_err();
        assert_eq!(err.code(), "COMPUTED_CHECK_NOT_OBSERVABLE");
    }

    #[test]
    fn two_steps_holding_is_ambiguous() {
        let exit = |name, to| step(name, to, &[&cmp("cmp.gt")]);
        let mut eng = engine(&[exit("a", "left"), exit("b", "right")]);
        let err = eng.open_case(&proto(), data("5")).unwrap_err();
        assert!(matches!(&err, EngineError::AmbiguousStep { steps, .. } if steps == &["a", "b"]));
        assert_eq!(err.code(), "AMBIGUOUS_STEP");
        assert_eq!(eng.store().read_all().unwrap().len(), 0);

        let both = |name, to| step(name, to, &[CI, &cmp("cmp.gt")]);
        let mut eng = engine(&[both("a", "left"), both("b", "right")]);
        eng.open_case(&proto(), data("5")).unwrap();
        assert_eq!(observe_ci(&mut eng).unwrap_err().code(), "AMBIGUOUS_STEP");
    }

    #[test]
    fn no_step_holding_in_deciding_state_is_no_decision() {
        let mut eng = engine(&[step("a", "left", &[&cmp("cmp.gt")])]);
        let err = eng.open_case(&proto(), data("1")).unwrap_err();
        assert_eq!(err.code(), "NO_DECISION");
        assert_eq!(eng.store().read_all().unwrap().len(), 0);
        assert_eq!(eng.open_case(&proto(), data("5")).unwrap().entries.len(), 4);
    }

    #[test]
    fn malformed_check_arguments_fail_with_invalid_check_args() {
        let mut eng = engine(&[step("go", "left", &[CI, &cmp("cmp.pos")])]);
        eng.open_case(&proto(), data("-1")).unwrap();
        assert_eq!(
            observe_ci(&mut eng).unwrap_err().code(),
            "INVALID_CHECK_ARGS"
        );
    }

    #[test]
    fn awaited_checks_only_evaluate_steps_with_observations() {
        let calls = Rc::new(Cell::new(0));
        let mut eng = engine_with(
            &[step("reply", "left", &[ANSWER, &cmp("cmp.gt")])],
            Box::new(Counting(Rc::clone(&calls))),
        );
        let case = eng.open_case(&proto(), data("5")).unwrap().case_id;
        calls.set(0);
        assert_eq!(eng.case_awaited_checks(&case), Vec::<AwaitedCheck>::new());
        assert_eq!(calls.get(), 0);
        assert_eq!(eng.debts(&case).len(), 1);
        assert!(calls.get() > 0);
    }

    #[test]
    fn answer_step_needs_its_computed_check_at_submission() {
        let mut eng = engine(&[step("reply", "left", &[ANSWER, &cmp("cmp.gt")])]);
        let lead = RoleName::new("lead").unwrap();
        let seat = eng.bind_seat(lead, SeatKey::All).unwrap().seat_id;
        let reply = || dm(&[("text", "\"ok\"")]);
        let refused = eng.open_case(&proto(), data("1")).unwrap().case_id;
        let before = eng.store().read_all().unwrap().len();
        let err = eng
            .admit_answer(&refused, &seat, State, &reply())
            .and_then(|admitted| eng.submit_answer(&seat, admitted))
            .unwrap_err();
        assert_eq!(err.code(), "UNSATISFIED_NEED");
        assert_eq!(eng.store().read_all().unwrap().len(), before);
        let (debts, needs) = (eng.debts(&refused), eng.payable_answer_needs(&refused));
        assert!(debts.is_empty(), "{debts:?}");
        assert!(eng.seat_debts(&seat).is_empty(), "seat debts listed");
        assert!(needs.is_empty(), "{needs:?}");
        let candidate = Candidate::Answer { variant: None };
        let admission = eng.admission((&refused, &seat), &candidate).unwrap_err();
        assert_eq!(admission.code(), "UNSATISFIED_NEED");

        let accepted = eng.open_case(&proto(), data("5")).unwrap().case_id;
        assert_eq!(eng.debts(&accepted).len(), 1);
        assert_eq!(eng.payable_answer_needs(&accepted).len(), 1);
        eng.admit_answer(&accepted, &seat, State, &reply())
            .and_then(|admitted| eng.submit_answer(&seat, admitted))
            .unwrap();
        assert_eq!(eng.snapshot(&accepted).unwrap().state().as_str(), "left");
        assert_eq!(computed(&eng), 1);
        assert_eq!(replay(&eng).cases(), &eng.snapshots());
    }

    #[test]
    fn a_ruled_out_step_with_invalid_check_args_is_refused_as_submission_refuses_it() {
        let needs = [ANSWER, &cmp("cmp.gt"), &cmp("cmp.pos")];
        let mut eng = engine(&[step("reply", "left", &needs)]);
        let lead = RoleName::new("lead").unwrap();
        let seat = eng.bind_seat(lead, SeatKey::All).unwrap().seat_id;
        let case = eng.open_case(&proto(), data("-1")).unwrap().case_id;
        let (debts, needs) = (eng.debts(&case), eng.payable_answer_needs(&case));
        assert!(debts.is_empty(), "{debts:?}");
        assert!(needs.is_empty(), "{needs:?}");
        let candidate = Candidate::Answer { variant: None };
        let listed = eng.admission((&case, &seat), &candidate).unwrap_err();
        let reply = dm(&[("text", "\"ok\"")]);
        let submitted = eng
            .admit_answer(&case, &seat, State, &reply)
            .and_then(|admitted| eng.submit_answer(&seat, admitted))
            .unwrap_err();
        let [listed, submitted] = [listed, submitted].map(|e| format!("{} {e}", e.code()));
        assert_eq!(listed, submitted);
        assert!(listed.starts_with("INVALID_CHECK_ARGS"), "{listed}");
    }

    #[test]
    fn a_ruled_out_step_with_a_failing_plugin_check_is_refused_by_both_paths() {
        let needs = [ANSWER, &cmp("cmp.gt"), &cmp("guild.gt"), &cmp("cmp.pos")];
        let mut eng = engine_with(&[step("reply", "left", &needs)], Box::new(FailingPlugin));
        let lead = RoleName::new("lead").unwrap();
        let seat = eng.bind_seat(lead, SeatKey::All).unwrap().seat_id;
        let case = eng.open_case(&proto(), data("-1")).unwrap().case_id;
        let before = eng.store().read_all().unwrap().len();
        let (debts, needs) = (eng.debts(&case), eng.payable_answer_needs(&case));
        assert!(debts.is_empty(), "{debts:?}");
        assert!(needs.is_empty(), "{needs:?}");
        let candidate = Candidate::Answer { variant: None };
        let listed = eng.admission((&case, &seat), &candidate).unwrap_err();
        let reply = dm(&[("text", "\"ok\"")]);
        let submitted = eng
            .admit_answer(&case, &seat, State, &reply)
            .and_then(|admitted| eng.submit_answer(&seat, admitted))
            .unwrap_err();
        assert_eq!(listed.code(), "INVALID_CHECK_ARGS");
        assert_eq!(submitted.code(), "EVALUATOR_FAILED");
        assert_eq!(eng.store().read_all().unwrap().len(), before);
    }

    #[test]
    fn an_answer_step_with_one_std_branch_still_open_stays_listed() {
        let below = r#"{"kind":"check","check":"cmp.gt","args":{"left":{"$field":"limit"},"right":{"$field":"score"}}}"#;
        let either = format!(r#"{{"kind":"any","of":[{},{below}]}}"#, cmp("cmp.gt"));
        let mut eng = engine(&[step("reply", "left", &[ANSWER, &either])]);
        let lead = RoleName::new("lead").unwrap();
        eng.bind_seat(lead, SeatKey::All).unwrap();
        let case = eng.open_case(&proto(), data("1")).unwrap().case_id;
        assert_eq!(eng.debts(&case).len(), 1);
        assert_eq!(eng.payable_answer_needs(&case).len(), 1);
    }

    #[test]
    fn an_answer_step_gated_by_a_plugin_check_stays_listed() {
        let mut eng = engine(&[step("reply", "left", &[ANSWER, &cmp("guild.gt")])]);
        let lead = RoleName::new("lead").unwrap();
        eng.bind_seat(lead, SeatKey::All).unwrap();
        let case = eng.open_case(&proto(), data("1")).unwrap().case_id;
        assert_eq!(eng.debts(&case).len(), 1);
        assert_eq!(eng.payable_answer_needs(&case).len(), 1);
    }

    #[test]
    fn tampered_ok_fails_replay() {
        let mut eng = gated();
        eng.open_case(&proto(), data("5")).unwrap();
        observe_ci(&mut eng).unwrap();
        let mut entries = eng.store().read_all().unwrap();
        for entry in entries.iter_mut().filter(|e| e.kind == "check-observed") {
            if let ExactJson::Object(map) = &mut entry.payload
                && map.contains_key("method")
            {
                map.insert("ok".to_owned(), ExactJson::Bool(false));
            }
        }
        let artifacts = eng.store().read_spec_artifacts().unwrap();
        let forged = MemoryTrailStore::from_parts(artifacts, entries);
        let err = replay_from_store_with(&forged, &ValidatorRegistry::new(), &mut GreaterThan)
            .unwrap_err();
        assert!(
            matches!(err, ReplayError::InvalidCheckMethod { .. }),
            "{err:?}"
        );
    }

    fn cut(eng: &Engine<MemoryTrailStore, ManualClock>, keep: usize) -> ReplayError {
        let mut entries = eng.store().read_all().unwrap();
        entries.truncate(keep);
        let artifacts = eng.store().read_spec_artifacts().unwrap();
        let cut = MemoryTrailStore::from_parts(artifacts, entries);
        replay_from_store_with(&cut, &ValidatorRegistry::new(), &mut GreaterThan).unwrap_err()
    }

    #[test]
    fn replay_refuses_a_batch_cut_before_its_computed_step() {
        let mut eng = gated();
        eng.open_case(&proto(), data("5")).unwrap();
        observe_ci(&mut eng).unwrap();
        let err = cut(&eng, 2);
        assert!(
            matches!(&err, ReplayError::IncompleteBatchPendingStep { step, .. } if step == "go"),
            "{err:?}"
        );
    }

    #[test]
    fn replay_refuses_a_deciding_case_left_without_its_std_exit() {
        let mut eng = engine(&[step("a", "left", &[&cmp("cmp.gt")])]);
        eng.open_case(&proto(), data("5")).unwrap();
        let err = cut(&eng, 1);
        assert!(
            matches!(&err, ReplayError::IncompleteBatchPendingStep { step, .. } if step == "a"),
            "{err:?}"
        );
    }

    #[test]
    fn replay_refuses_a_deciding_case_left_without_its_plugin_exit() {
        let mut eng = engine(&[step("a", "left", &[&cmp("guild.gt")])]);
        eng.open_case(&proto(), data("5")).unwrap();
        assert_eq!(replay(&eng).cases(), &eng.snapshots());
        let err = cut(&eng, 1);
        assert!(
            matches!(&err, ReplayError::UndecidedBatch { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn a_repeated_computed_check_is_called_and_recorded_once() {
        let calls = Rc::new(Cell::new(0));
        let (std, plugin) = (cmp("cmp.gt"), cmp("guild.gt"));
        let json = SPEC.replace(
            "STEPS",
            &step("go", "left", &[&std, &plugin, &std, &plugin]),
        );
        let spec: InstallationSpec = StoredInstallationSpec::from_json_str(&json)
            .unwrap()
            .admit()
            .unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
            clock,
            ValidatorRegistry::new(),
            (Box::new(Counting(Rc::clone(&calls))), None),
        )
        .unwrap();
        let case = eng.open_case(&proto(), data("5")).unwrap().case_id;
        assert_eq!(eng.snapshot(&case).unwrap().state().as_str(), "left");
        assert_eq!(calls.get(), 2);
        assert_eq!(computed(&eng), 2);
        assert_eq!(replay(&eng).cases(), &eng.snapshots());
    }

    #[test]
    fn an_unresolved_computed_alternative_does_not_stop_a_held_any() {
        let missing = r#"{"kind":"check","check":"cmp.gt","args":{"left":{"$field":"missing"},"right":{"$field":"limit"}}}"#;
        let any = format!(r#"{{"kind":"any","of":[{CI},{missing}]}}"#);
        let mut eng = engine(&[step("go", "left", &[&any])]);
        let case = eng.open_case(&proto(), data("5")).unwrap().case_id;
        observe_ci(&mut eng).unwrap();
        assert_eq!(eng.snapshot(&case).unwrap().state().as_str(), "left");
        assert_eq!(replay(&eng).cases(), &eng.snapshots());
    }

    fn forge(
        eng: &Engine<MemoryTrailStore, ManualClock>,
        edit: impl FnOnce(&mut Vec<StoredEntry>),
    ) -> Result<ReplayedWorld, ReplayError> {
        let mut entries = eng.store().read_all()?;
        edit(&mut entries);
        let artifacts = eng.store().read_spec_artifacts()?;
        let forged = MemoryTrailStore::from_parts(artifacts, entries);
        replay_from_store_with(&forged, &ValidatorRegistry::new(), &mut GreaterThan)
    }

    fn set_open_score(entries: &mut [StoredEntry], score: &str) {
        let opened = entries
            .iter_mut()
            .find(|e| e.kind == "case-opened")
            .unwrap();
        let ExactJson::Object(payload) = &mut opened.payload else {
            panic!("case-opened payload is not an object");
        };
        let Some(ExactJson::Object(data)) = payload.get_mut("data") else {
            panic!("case-opened has no data");
        };
        data.insert("score".to_owned(), parse_exact_json(score).unwrap());
    }

    fn undecided(err: &ReplayError, needle: &str) -> bool {
        matches!(err, ReplayError::UndecidedStep { reason, .. } | ReplayError::UndecidedBatch { reason, .. } if reason.contains(needle))
    }

    #[test]
    fn replay_refuses_an_exit_taken_where_an_altered_open_value_makes_two_hold() {
        let always = r#"{"kind":"check","check":"cmp.gt","args":{"left":{"$literal":4},"right":{"$literal":3}}}"#;
        let mut eng = engine(&[
            step("a", "left", &[always]),
            step("b", "right", &[&cmp("cmp.gt")]),
        ]);
        let case = eng.open_case(&proto(), data("1")).unwrap().case_id;
        assert_eq!(eng.snapshot(&case).unwrap().state().as_str(), "left");
        assert!(forge(&eng, |_| {}).is_ok());
        let err = forge(&eng, |e| set_open_score(e, "5")).unwrap_err();
        assert!(undecided(&err, "hold together"), "{err:?}");
    }

    const KID: &str = r#""kid":{"states":["open","done"],"start":"open","final":["done"],"data":"ans","openData":"ans","children":[],"steps":[{"name":"finish","from":"open","to":"done","needs":[ANSWER],"then":[]}]}"#;

    fn spawning(check: &str) -> Engine<MemoryTrailStore, ManualClock> {
        let spawn = r#"{"name":"spawn","from":"start","to":"waiting","needs":[],"then":[{"kind":"open-child","protocol":"kid","forRole":"lead","dataMap":{"text":{"$literal":"n"}}}]}"#;
        let finish = format!(
            r#"{{"name":"finish","from":"waiting","to":"left","needs":[{}],"then":[]}}"#,
            cmp(check)
        );
        let json = SPEC
            .replace(r#""states":["waiting","#, r#""states":["start","waiting","#)
            .replace(r#""start":"waiting""#, r#""start":"start""#)
            .replace(
                r#""children":[],"steps":[STEPS]}"#,
                &format!(
                    r#""children":["kid"],"steps":[{spawn},{finish}]}},{}"#,
                    KID.replace("ANSWER", ANSWER)
                ),
            );
        let spec: InstallationSpec = StoredInstallationSpec::from_json_str(&json)
            .unwrap()
            .admit()
            .unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        Engine::new(
            spec,
            MemoryTrailStore::default(),
            clock,
            ValidatorRegistry::new(),
            (Box::new(GreaterThan), None),
        )
        .unwrap()
    }

    #[test]
    fn replay_refuses_a_stay_whose_blocked_exit_does_not_hold() {
        let mut eng = spawning("cmp.gt");
        assert_eq!(
            eng.open_case(&proto(), data("1")).unwrap_err().code(),
            "NO_DECISION"
        );
        let case = eng.open_case(&proto(), data("5")).unwrap().case_id;
        assert_eq!(eng.snapshot(&case).unwrap().state().as_str(), "waiting");
        assert!(forge(&eng, |_| {}).is_ok());
        let err = forge(&eng, |e| set_open_score(e, "1")).unwrap_err();
        assert!(undecided(&err, "no exit of deciding state"), "{err:?}");
    }

    #[test]
    fn a_blocked_plugin_exit_is_recorded_and_replays_without_its_plugin() {
        let mut eng = spawning("guild.gt");
        let case = eng.open_case(&proto(), data("5")).unwrap().case_id;
        assert_eq!(eng.snapshot(&case).unwrap().state().as_str(), "waiting");
        assert_eq!(computed(&eng), 1);
        assert_eq!(forge(&eng, |_| {}).unwrap().cases(), &eng.snapshots());
        let err = forge(&eng, |e| e.retain(|e| e.payload.get("method").is_none())).unwrap_err();
        assert!(undecided(&err, "no exit of deciding state"), "{err:?}");
    }

    fn twin_plugin_checks() -> Engine<MemoryTrailStore, ManualClock> {
        let twin = cmp("guild.gt").replace("guild.gt", "guild.alias");
        let any = format!(r#"{{"kind":"any","of":[{},{twin}]}}"#, cmp("guild.gt"));
        let mut eng = engine(&[step("go", "left", &[&any])]);
        eng.open_case(&proto(), data("5")).unwrap();
        assert_eq!(computed(&eng), 2);
        assert!(forge(&eng, |_| {}).is_ok());
        eng
    }

    #[test]
    fn replay_refuses_two_answers_to_one_plugin_evaluation_in_a_batch() {
        let eng = twin_plugin_checks();
        let err = forge(&eng, |entries| {
            let first = entries
                .iter_mut()
                .find(|e| e.payload.get("method").is_some())
                .unwrap();
            if let ExactJson::Object(map) = &mut first.payload {
                map.insert("ok".to_owned(), ExactJson::Bool(false));
            }
        })
        .unwrap_err();
        assert!(
            matches!(&err, ReplayError::ConflictingCheckAnswer { check, .. } if check == "guild.alias"),
            "{err:?}"
        );
    }

    #[test]
    fn replay_refuses_a_step_whose_recorded_checks_are_not_its_decisions() {
        let eng = twin_plugin_checks();
        let err = forge(&eng, |entries| {
            let last = entries
                .iter()
                .rposition(|e| e.payload.get("method").is_some())
                .unwrap();
            entries.remove(last);
        })
        .unwrap_err();
        assert!(undecided(&err, "recorded checks"), "{err:?}");
    }

    #[derive(Debug)]
    struct CompareEq;

    impl CheckEvaluator for CompareEq {
        fn evaluate(
            &mut self,
            _: &EvaluatorId,
            args: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            let eq = args.get("left") == args.get("right");
            Ok(if eq {
                Evaluation::pass(None)
            } else {
                Evaluation::fail(None)
            })
        }
    }

    fn closing_anyof_spec() -> InstallationSpec {
        let raw = r#"{"format":"telar.spec/1","name":"closing-anyof","schemas":{"cmp-str":{"kind":"struct","fields":{"left":{"schema":{"kind":"string","nonEmpty":true}},"right":{"schema":{"kind":"string","nonEmpty":true}}}},"health-args":{"kind":"struct","fields":{"repo":{"schema":{"kind":"string","nonEmpty":true}}}},"data":{"kind":"struct","fields":{"repo":{"schema":{"kind":"string","nonEmpty":true}}}},"ans":{"kind":"union","tag":"_tag","variants":{"Close":{"kind":"struct","fields":{}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"}},"checks":{"guild.compare-string":{"input":"cmp-str","evaluator":"telar.std/compare/1"},"health.no-regression":{"input":"health-args"}},"actions":{},"messages":{},"root":"outcome","protocols":{"outcome":{"states":["closing","closed"],"start":"closing","final":["closed"],"data":"data","openData":"data","children":[],"steps":[{"name":"close","from":"closing","to":"closed","needs":[{"kind":"answer","roles":["lead"],"shape":"ans","variants":["Close"]},{"kind":"any","of":[{"kind":"check","check":"health.no-regression","args":{"repo":{"$field":"repo"}}},{"kind":"check","check":"guild.compare-string","args":{"left":{"$field":"repo"},"right":{"$literal":"telar"}}}]}],"then":[]}]}},"roster":{"seating":{},"bindings":{"lead":{"by":"all"}},"caps":{},"grants":{}}}"#;
        StoredInstallationSpec::from_json_str(raw)
            .unwrap()
            .admit()
            .unwrap()
    }

    fn assert_replay_parity(eng: &Engine<MemoryTrailStore, ManualClock>, lead: &SeatId) {
        let (replayed, snap) = replay_view_from_store_with(
            eng.store(),
            eng.validators(),
            &mut CompareEq,
            &Principal::Installation,
        )
        .unwrap();
        let live_snap = eng.read_snapshot(&Principal::Installation);
        assert_eq!(replayed.awaited_checks(), eng.awaited_checks().as_slice());
        for cid in eng.snapshots().keys() {
            assert_eq!(replayed.debts(cid), eng.debts(cid).as_slice());
            assert_eq!(snap.debts(cid), live_snap.debts(cid));
        }
        assert_eq!(replayed.seat_debts(lead), eng.seat_debts(lead).as_slice());
        assert_eq!(replayed.seat_brief(lead), eng.seat_brief(lead).as_ref());
    }

    fn assert_closing_case_b(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        lead: &SeatId,
        outcome: &ProtocolName,
    ) {
        let case_b = eng
            .open_case(outcome, dm(&[("repo", "\"other\"")]))
            .unwrap()
            .case_id;
        assert_eq!(eng.case_awaited_checks(&case_b).len(), 1);
        assert_eq!(
            eng.case_awaited_checks(&case_b)[0].check().as_str(),
            "health.no-regression"
        );
        assert!(!eng.debts(&case_b)[0].is_waiting());
        let brief_b = eng.seat_brief(lead).unwrap();
        let owe_b = brief_b
            .owes
            .as_ref()
            .unwrap()
            .iter()
            .find(|d| d.debt.case_id() == &case_b)
            .unwrap();
        assert_eq!(owe_b.missing.len(), 1);
        assert_eq!(owe_b.missing[0].kind, "any");
        assert!(!owe_b.missing[0].met);
        assert_replay_parity(eng, lead);

        eng.observe_check(
            &CheckId::new("health.no-regression").unwrap(),
            &dm(&[("repo", "\"other\"")]),
            CheckOutcome::Passed,
            None,
        )
        .unwrap();
        assert_eq!(eng.awaited_checks(), Vec::<AwaitedCheck>::new());
        assert!(eng.debts(&case_b)[0].is_waiting());
        let brief_after = eng.seat_brief(lead).unwrap();
        assert!(
            brief_after
                .owes
                .as_ref()
                .unwrap()
                .iter()
                .all(|d| d.missing.is_empty())
        );
        assert_replay_parity(eng, lead);
    }

    #[test]
    fn anyof_with_satisfied_std_computed_clears_awaited_and_sets_waiting_and_brief_met() {
        let mut eng = Engine::new(
            closing_anyof_spec(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(CompareEq), None),
        )
        .unwrap();
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let outcome = ProtocolName::new("outcome").unwrap();

        let case_a = eng
            .open_case(&outcome, dm(&[("repo", "\"telar\"")]))
            .unwrap()
            .case_id;
        assert_eq!(eng.awaited_checks(), Vec::<AwaitedCheck>::new());
        assert_eq!(eng.case_awaited_checks(&case_a), Vec::<AwaitedCheck>::new());
        assert!(eng.debts(&case_a)[0].is_waiting());
        assert!(eng.seat_debts(&lead)[0].is_waiting());
        let brief_a = eng.seat_brief(&lead).unwrap();
        let owe_a = &brief_a.owes.as_ref().unwrap()[0];
        assert_eq!(owe_a.missing, Vec::<BriefCondition>::new());
        assert!(owe_a.steps[0].conditions.iter().all(|c| c.met));
        assert_replay_parity(&eng, &lead);
        assert_closing_case_b(&mut eng, &lead, &outcome);
    }

    fn nested_and_ruled_out_spec() -> InstallationSpec {
        let raw = r#"{"format":"telar.spec/1","name":"nested-anyof","schemas":{"cmp-str":{"kind":"struct","fields":{"left":{"schema":{"kind":"string","nonEmpty":true}},"right":{"schema":{"kind":"string","nonEmpty":true}}}},"tag-args":{"kind":"struct","fields":{"tag":{"schema":{"kind":"string","nonEmpty":true}}}},"data":{"kind":"struct","fields":{"mode":{"schema":{"kind":"string","nonEmpty":true}},"tag":{"schema":{"kind":"string","nonEmpty":true}}}},"ans":{"kind":"struct","fields":{"text":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"}},"checks":{"cmp.eq":{"input":"cmp-str","evaluator":"telar.std/compare/1"},"obs.a":{"input":"tag-args"},"obs.b":{"input":"tag-args"},"obs.ci":{"input":"tag-args"}},"actions":{},"messages":{},"root":"nested","protocols":{"nested":{"states":["open","done"],"start":"open","final":["done"],"data":"data","openData":"data","children":[],"steps":[{"name":"finish","from":"open","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"ans"},{"kind":"any","of":[{"kind":"check","check":"obs.a","args":{"tag":{"$field":"tag"}}},{"kind":"any","of":[{"kind":"check","check":"obs.b","args":{"tag":{"$field":"tag"}}},{"kind":"check","check":"cmp.eq","args":{"left":{"$field":"mode"},"right":{"$literal":"fast"}}}]}]}],"then":[]}]},"branched":{"states":["open","done"],"start":"open","final":["done"],"data":"data","openData":"data","children":[],"steps":[{"name":"ci-path","from":"open","to":"done","needs":[{"kind":"check","check":"cmp.eq","args":{"left":{"$field":"mode"},"right":{"$literal":"ci"}}},{"kind":"check","check":"obs.ci","args":{"tag":{"$field":"tag"}}}],"then":[]},{"name":"manual-path","from":"open","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"ans"}],"then":[]}]}},"roster":{"seating":{},"bindings":{"lead":{"by":"all"}},"caps":{},"grants":{}}}"#;
        StoredInstallationSpec::from_json_str(raw)
            .unwrap()
            .admit()
            .unwrap()
    }

    #[test]
    fn nested_anyof_and_ruled_out_step_computed_checks() {
        let mut eng = Engine::new(
            nested_and_ruled_out_spec(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(CompareEq), None),
        )
        .unwrap();
        let nested = ProtocolName::new("nested").unwrap();
        let fast = eng
            .open_case(&nested, dm(&[("mode", "\"fast\""), ("tag", "\"t\"")]))
            .unwrap()
            .case_id;
        assert_eq!(eng.case_awaited_checks(&fast), Vec::<AwaitedCheck>::new());
        assert!(eng.debts(&fast)[0].is_waiting());

        let slow = eng
            .open_case(&nested, dm(&[("mode", "\"slow\""), ("tag", "\"t\"")]))
            .unwrap()
            .case_id;
        let slow_awaited = eng.case_awaited_checks(&slow);
        let awaited: Vec<&str> = slow_awaited.iter().map(|c| c.check().as_str()).collect();
        assert_eq!(awaited, vec!["obs.a", "obs.b"]);
        assert!(!eng.debts(&slow)[0].is_waiting());

        let branched = ProtocolName::new("branched").unwrap();
        let manual = eng
            .open_case(&branched, dm(&[("mode", "\"manual\""), ("tag", "\"t\"")]))
            .unwrap()
            .case_id;
        assert_eq!(eng.case_awaited_checks(&manual), Vec::<AwaitedCheck>::new());
        assert!(eng.debts(&manual)[0].is_waiting());

        let ci = eng
            .open_case(&branched, dm(&[("mode", "\"ci\""), ("tag", "\"t\"")]))
            .unwrap()
            .case_id;
        assert_eq!(eng.case_awaited_checks(&ci).len(), 1);
        assert_eq!(eng.case_awaited_checks(&ci)[0].check().as_str(), "obs.ci");
        assert!(!eng.debts(&ci)[0].is_waiting());
    }

    #[test]
    fn next_steps_evaluates_std_computed_guards_and_keeps_observed_pending() {
        let mut eng = Engine::new(
            nested_and_ruled_out_spec(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(CompareEq), None),
        )
        .unwrap();
        let nested = ProtocolName::new("nested").unwrap();
        let fast = eng
            .open_case(&nested, dm(&[("mode", "\"fast\""), ("tag", "\"t\"")]))
            .unwrap()
            .case_id;
        let branched = ProtocolName::new("branched").unwrap();
        let manual = eng
            .open_case(&branched, dm(&[("mode", "\"manual\""), ("tag", "\"t\"")]))
            .unwrap()
            .case_id;
        let ci = eng
            .open_case(&branched, dm(&[("mode", "\"ci\""), ("tag", "\"t\"")]))
            .unwrap()
            .case_id;
        let world = eng.replay_store(eng.store()).unwrap();
        for (live, rep) in [
            (eng.next_steps(&fast), world.next_steps(&fast)),
            (eng.next_steps(&manual), world.next_steps(&manual)),
            (eng.next_steps(&ci), world.next_steps(&ci)),
        ] {
            assert_eq!(live.as_slice(), rep);
        }
        assert_eq!(eng.next_steps(&fast)[0].needs[1].status, NeedStatus::Met);
        assert_eq!(eng.next_steps(&ci)[0].needs[0].status, NeedStatus::Met);
        assert_eq!(eng.next_steps(&ci)[0].needs[1].status, NeedStatus::Pending);
        assert_eq!(
            eng.next_steps(&manual)[0].needs[0].status,
            NeedStatus::Failed
        );
        assert_eq!(
            eng.next_steps(&manual)[0].needs[1].status,
            NeedStatus::Pending
        );
    }

    #[test]
    fn anyof_computed_only_state_preserves_base_write_and_replay_semantics() {
        let any_gt = format!(
            r#"{{"kind":"any","of":[{},{}]}}"#,
            cmp("cmp.gt"),
            cmp("cmp.gt")
        );
        let mut single = engine(&[step("a", "left", &[&any_gt])]);
        assert!(
            !single
                .cases_spec()
                .protocols()
                .get(&proto())
                .unwrap()
                .deciding_states
                .iter()
                .any(|s| s.as_str() == "waiting")
        );
        let stayed = single.open_case(&proto(), data("1")).unwrap().case_id;
        assert_eq!(
            single.snapshot(&stayed).unwrap().state().as_str(),
            "waiting"
        );
        assert_eq!(replay(&single).cases(), &single.snapshots());

        let taken = single.open_case(&proto(), data("5")).unwrap().case_id;
        assert_eq!(single.snapshot(&taken).unwrap().state().as_str(), "left");
        assert_eq!(replay(&single).cases(), &single.snapshots());

        let mut two = engine(&[
            step("a", "left", &[&any_gt]),
            step("b", "right", &[&any_gt]),
        ]);
        assert_eq!(
            two.open_case(&proto(), data("5")).unwrap_err().code(),
            "AMBIGUOUS_STEP"
        );
    }

    #[test]
    fn read_queries_never_invoke_plugin_evaluators() {
        let calls = Rc::new(Cell::new(0));
        let any_plugin = format!(r#"{{"kind":"any","of":[{CI},{}]}}"#, cmp("guild.gt"));
        let json = SPEC.replace("STEPS", &step("go", "left", &[ANSWER, &any_plugin]));
        let spec: InstallationSpec = StoredInstallationSpec::from_json_str(&json)
            .unwrap()
            .admit()
            .unwrap();
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(Counting(Rc::clone(&calls))), None),
        )
        .unwrap();
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let case = eng.open_case(&proto(), data("5")).unwrap().case_id;
        assert_eq!(calls.get(), 0);
        assert_eq!(eng.awaited_checks().len(), 1);
        assert!(!eng.debts(&case)[0].is_waiting());
        assert!(!eng.seat_debts(&lead)[0].is_waiting());
        assert!(eng.seat_brief(&lead).is_some());
        assert_eq!(calls.get(), 0);
    }
}

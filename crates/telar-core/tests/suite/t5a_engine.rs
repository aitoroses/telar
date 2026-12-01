#[cfg(test)]
mod tests {
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::TrailStore;
    use telar_core::world::TimestampMs;

    use telar_core::case::{
        CasePhase, DebtSubject::State, Engine, OpenCaseRequest, RoleAvailability,
        SendMessageRequest, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, FieldName, FieldProblem, InstallationSpec, JsonPointer,
        MessageKindName, NonEmptyString, ProblemCode, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorId, ValidatorRegistry, ValueValidator, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey, SeatPhase};
    use telar_core::trail::AnswerShape;
    use telar_core::world::{ManualClock, NoEvaluators};

    const GUILD_LIKE_SPEC: &str = include_str!("../fixtures/guild-like.spec.json");

    fn dm(pairs: &[(&str, &str)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, raw)| ((*k).to_owned(), parse_exact_json(raw).unwrap()))
            .collect()
    }

    fn make_engine() -> Engine<MemoryTrailStore, ManualClock> {
        let mut spec: serde_json::Value = serde_json::from_str(GUILD_LIKE_SPEC).unwrap();
        spec["roster"]["bindings"] = serde_json::json!({"cos": {"by": "all"}, "owner": {"by": "all"},
            "lead": {"by": "field", "field": "project"}});
        let spec: InstallationSpec = StoredInstallationSpec::from_json_str(&spec.to_string())
            .unwrap()
            .admit()
            .unwrap();
        Engine::new(
            spec,
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn assert_replay_matches(engine: &Engine<MemoryTrailStore, ManualClock>) {
        let world = replay_from_store(engine.store(), engine.validators()).unwrap();
        assert_eq!(world.cases(), &engine.snapshots());
        assert_eq!(world.seats(), engine.seats());
        for cid in engine.snapshots().keys() {
            assert_eq!(world.debts(cid), engine.debts(cid).as_slice());
        }
        for sid in engine.seats().keys() {
            assert_eq!(world.seat_debts(sid), engine.seat_debts(sid).as_slice());
            assert_eq!(world.seat_view(sid), engine.seat_view(sid).as_ref());
        }
    }

    #[test]
    fn open_data_guard_refuses_engine_managed_fields_and_fills_defaults() {
        let mut eng = make_engine();
        let conv = ProtocolName::new("conv").unwrap();
        let out = ProtocolName::new("outcome").unwrap();
        assert_eq!(
            eng.open_case(&conv, dm(&[("area", r#""beta""#), ("decisions", "[]")]))
                .unwrap_err()
                .code(),
            "FORBIDDEN_INITIAL_FIELD"
        );
        assert_eq!(
            eng.open_case(&out, dm(&[("project", r#""p1""#), ("governing", "[]")]))
                .unwrap_err()
                .code(),
            "FORBIDDEN_INITIAL_FIELD"
        );
        assert_eq!(eng.store().read_all().unwrap().len(), 0);

        let c1 = eng
            .open_case(&conv, dm(&[("area", r#""beta""#)]))
            .unwrap()
            .case_id;
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "talking");
        assert_eq!(
            eng.snapshot(&c1).unwrap().data().get("decisions"),
            Some(&ExactJson::Array(Vec::new()))
        );
        assert_replay_matches(&eng);
    }

    #[test]
    fn seat_binding_validation_and_closing_match_replay() {
        let mut eng = make_engine();
        let conv = ProtocolName::new("conv").unwrap();
        let c1 = eng
            .open_case(&conv, dm(&[("area", r#""alpha""#)]))
            .unwrap()
            .case_id;
        let lead = RoleName::new("lead").unwrap();
        let on_c1 = SeatKey::Case {
            case_id: c1.clone(),
        };
        for key in [SeatKey::All, on_c1] {
            let refused = eng.bind_seat(lead.clone(), key).unwrap_err();
            assert_eq!(refused.code(), "BINDING_KIND_MISMATCH");
            assert_eq!(refused.fix(), "bind lead by field project");
        }
        assert_eq!(
            eng.bind_seat(
                RoleName::new("lead").unwrap(),
                SeatKey::Case {
                    case_id: CaseId::new("c-999").unwrap(),
                },
            )
            .unwrap_err()
            .code(),
            "UNKNOWN_CASE"
        );
        let s_cos = eng
            .bind_seat(RoleName::new("cos").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        assert!(eng.seat_view(&s_cos).is_some());
        assert_eq!(eng.seat_debts(&s_cos).len(), 1);
        eng.close_seat(&s_cos).unwrap();
        assert_eq!(eng.seats().get(&s_cos).unwrap().phase(), SeatPhase::Closed);
        assert_eq!(
            eng.close_seat(&SeatId::new("s-999").unwrap())
                .unwrap_err()
                .code(),
            "UNKNOWN_SEAT"
        );
        assert_eq!(eng.snapshot(&c1).unwrap().phase(), CasePhase::Open);
        assert_replay_matches(&eng);
    }

    #[test]
    fn availability_and_cascading_cancel_match_replay() {
        let mut eng = make_engine();
        let conv = ProtocolName::new("conv").unwrap();
        let out = ProtocolName::new("outcome").unwrap();
        let c1 = eng
            .open_case(&conv, dm(&[("area", r#""alpha""#)]))
            .unwrap()
            .case_id;
        let o1 = eng
            .open_case_with(OpenCaseRequest {
                protocol: out,
                parent: Some(c1.clone()),
                for_role: Some(RoleName::new("lead").unwrap()),
                scope: Some(NonEmptyString::new("beta").unwrap()),
                data: dm(&[("project", r#""beta""#)]),
            })
            .unwrap()
            .case_id;
        let s_lead = eng
            .bind_seat(
                RoleName::new("lead").unwrap(),
                SeatKey::Field {
                    field: FieldName::new("project").unwrap(),
                    value: NonEmptyString::new("beta").unwrap(),
                },
            )
            .unwrap()
            .seat_id;
        assert_eq!(eng.seat_debts(&s_lead).len(), 1);
        eng.set_role_availability(
            RoleName::new("owner").unwrap(),
            RoleAvailability::Away,
            Some(NonEmptyString::new("offline").unwrap()),
        )
        .unwrap();
        assert_eq!(
            eng.role_availability()
                .get(&RoleName::new("owner").unwrap()),
            Some(&false)
        );
        eng.cancel_case(&c1, String::from("abort-all")).unwrap();
        assert_eq!(eng.snapshot(&c1).unwrap().phase(), CasePhase::Cancelled);
        assert_eq!(eng.snapshot(&o1).unwrap().phase(), CasePhase::Cancelled);
        assert_replay_matches(&eng);
    }

    fn str_dm(pairs: &[(&str, &str)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), ExactJson::String((*v).to_owned())))
            .collect()
    }

    fn ans(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        cid: &CaseId,
        sid: &SeatId,
        p: &[(&str, &str)],
    ) {
        eng.admit_answer(cid, sid, State, &str_dm(p))
            .and_then(|admitted| eng.submit_answer(sid, admitted))
            .unwrap();
    }

    fn ans_err(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        cid: &CaseId,
        sid: &SeatId,
        p: &[(&str, &str)],
    ) -> &'static str {
        eng.admit_answer(cid, sid, State, &str_dm(p))
            .and_then(|admitted| eng.submit_answer(sid, admitted))
            .unwrap_err()
            .code()
    }

    fn seat(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        role: &str,
        binding: SeatKey,
    ) -> SeatId {
        eng.bind_seat(RoleName::new(role).unwrap(), binding)
            .unwrap()
            .seat_id
    }

    fn open_conv(eng: &mut Engine<MemoryTrailStore, ManualClock>, area: &str) -> CaseId {
        eng.open_case(
            &ProtocolName::new("conv").unwrap(),
            str_dm(&[("area", area)]),
        )
        .unwrap()
        .case_id
    }

    #[test]
    fn refusal_precedence_matrix_for_case_seat_shape_and_role() {
        let mut eng = make_engine();
        let c1 = open_conv(&mut eng, "beta");
        let s_cos = seat(&mut eng, "cos", SeatKey::All);
        let s_own = seat(&mut eng, "owner", SeatKey::All);
        let s_lead_a = project_seat(&mut eng, "alpha");
        let s_closed = seat(&mut eng, "cos", SeatKey::All);
        eng.close_seat(&s_closed).unwrap();
        let (bad_c, bad_s) = (CaseId::new("c-999").unwrap(), SeatId::new("s-999").unwrap());
        let (note, bad) = ([("_tag", "Note"), ("text", "x")], [("_tag", "Bad")]);
        assert_eq!(ans_err(&mut eng, &bad_c, &s_cos, &[]), "UNKNOWN_CASE");
        assert_eq!(ans_err(&mut eng, &c1, &bad_s, &[]), "UNKNOWN_SEAT");
        assert_eq!(ans_err(&mut eng, &c1, &s_closed, &[]), "SEAT_CLOSED");
        assert_eq!(
            ans_err(&mut eng, &c1, &s_lead_a, &note),
            "SEAT_NOT_ELIGIBLE"
        );
        assert_eq!(ans_err(&mut eng, &c1, &s_own, &bad), "INVALID_ANSWER_SHAPE");
        assert_eq!(ans_err(&mut eng, &c1, &s_own, &note), "WRONG_ROLE");
        assert_replay_matches(&eng);
    }

    #[test]
    fn authorization_delegation_reserved_guard_and_unified_debt() {
        let mut eng = make_engine();
        let c1 = open_conv(&mut eng, "beta");
        let (s_cos, s_own) = (
            seat(&mut eng, "cos", SeatKey::All),
            seat(&mut eng, "owner", SeatKey::All),
        );
        let owner = RoleName::new("owner").unwrap();
        eng.set_role_availability(owner, RoleAvailability::Away, None)
            .unwrap();
        let spend = [("_tag", "DecideSpend"), ("outcome", "approve")];
        let resolve = [("_tag", "ResolveDecision"), ("outcome", "approve")];
        let ask_m = [("_tag", "AskMoney"), ("msg", "pay?")];
        let ask_o = [("_tag", "AskOps"), ("msg", "prio?")];
        assert_eq!(ans_err(&mut eng, &c1, &s_cos, &spend), "UNAUTHORIZED_CLASS");
        ans(&mut eng, &c1, &s_cos, &ask_m);
        let debts = eng.debts(&c1);
        let owner_debt = debts.iter().find(|d| d.role().as_str() == "owner").unwrap();
        assert_eq!(owner_debt.shape().as_str(), "wait-ans");
        assert_eq!(
            owner_debt.variants(),
            Some(&["ResolveDecision".to_owned(), "UserReply".to_owned()][..])
        );
        assert_eq!(
            ans_err(&mut eng, &c1, &s_cos, &resolve),
            "UNAUTHORIZED_CLASS"
        );
        ans(&mut eng, &c1, &s_own, &resolve);
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "talking");
        ans(&mut eng, &c1, &s_cos, &ask_o);
        ans(&mut eng, &c1, &s_cos, &resolve);
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "talking");
        assert_replay_matches(&eng);
    }

    fn project_seat(eng: &mut Engine<MemoryTrailStore, ManualClock>, project: &str) -> SeatId {
        let binding = SeatKey::Field {
            field: FieldName::new("project").unwrap(),
            value: NonEmptyString::new(project).unwrap(),
        };
        seat(eng, "lead", binding)
    }

    #[test]
    fn shared_budget_closing_hold_and_no_open_children() {
        let mut eng = make_engine();
        let c1 = open_conv(&mut eng, "alpha");
        let (s_cos, s_own) = (
            seat(&mut eng, "cos", SeatKey::All),
            seat(&mut eng, "owner", SeatKey::All),
        );
        let (s_beta, s_alpha) = (
            project_seat(&mut eng, "beta"),
            project_seat(&mut eng, "alpha"),
        );
        let (order, done) = (
            [("_tag", "Order"), ("project", "beta")],
            [("_tag", "OutcomeResult")],
        );
        ans(&mut eng, &c1, &s_cos, &order);
        let o1 = CaseId::new("c-000002").unwrap();
        assert_eq!(
            (
                eng.seat_debts(&s_beta).len(),
                eng.seat_debts(&s_alpha).len()
            ),
            (1, 0)
        );
        assert_eq!(ans_err(&mut eng, &o1, &s_alpha, &done), "SEAT_NOT_ELIGIBLE");
        let ask = [("_tag", "AskOps"), ("msg", "hi")];
        let reply = [("_tag", "UserReply"), ("reply", "ok")];
        ans(&mut eng, &c1, &s_cos, &ask);
        ans(&mut eng, &c1, &s_own, &reply);
        ans(&mut eng, &c1, &s_cos, &[("_tag", "Close")]);
        assert_eq!(
            ans_err(&mut eng, &c1, &s_cos, &[("reason", "more")]),
            "BOUND_REACHED"
        );
        assert_eq!(eng.debts(&c1)[0].shape(), &AnswerShape::bound_resolution());
        let hold = [("_tag", "Hold"), ("rationale", "wait child")];
        let esc_ans = [("_tag", "Escalate"), ("area", "beta")];
        ans(&mut eng, &c1, &s_cos, &hold);
        ans(&mut eng, &o1, &s_beta, &esc_ans);
        let esc = CaseId::new("c-000003").unwrap();
        assert_eq!(
            ans_err(&mut eng, &o1, &s_beta, &done),
            "OPEN_CHILDREN_REMAIN"
        );
        eng.cancel_case(&esc, String::from("resolved")).unwrap();
        ans(&mut eng, &o1, &s_beta, &done);
        assert_eq!(eng.snapshot(&o1).unwrap().phase(), CasePhase::Closed);
        assert_eq!(eng.snapshot(&c1).unwrap().phase(), CasePhase::Closed);
        assert_replay_matches(&eng);
    }

    #[test]
    fn talking_hold_non_abort_and_direct_message() {
        let mut eng = make_engine();
        let c1 = open_conv(&mut eng, "alpha");
        let s_cos = seat(&mut eng, "cos", SeatKey::All);
        let owner = RoleName::new("owner").unwrap();
        let n1 = [("_tag", "Note"), ("text", "n1")];
        let ask = [("_tag", "AskOps"), ("msg", "q")];
        let res = [("_tag", "ResolveDecision"), ("outcome", "approve")];
        let n3 = [("_tag", "Note"), ("text", "n3")];
        let hold = [("_tag", "Hold"), ("rationale", "close")];
        ans(&mut eng, &c1, &s_cos, &n1);
        ans(&mut eng, &c1, &s_cos, &ask);
        eng.set_role_availability(owner.clone(), RoleAvailability::Away, None)
            .unwrap();
        ans(&mut eng, &c1, &s_cos, &res);
        assert_eq!(ans_err(&mut eng, &c1, &s_cos, &n3), "BOUND_REACHED");
        ans(&mut eng, &c1, &s_cos, &hold);
        let req = SendMessageRequest {
            case_id: c1.clone(),
            seat_id: s_cos.clone(),
            to_role: owner,
            message_kind: MessageKindName::new("ask-brief").unwrap(),
            payload: str_dm(&[("msg", "ping")]),
        };
        eng.send_message(req).unwrap();
        ans(&mut eng, &c1, &s_cos, &[("_tag", "Close")]);
        assert_eq!(eng.snapshot(&c1).unwrap().phase(), CasePhase::Closed);
        assert_replay_matches(&eng);
    }

    #[test]
    fn bound_abort_cascades_cancel_to_open_children() {
        let mut eng = make_engine();
        let c1 = open_conv(&mut eng, "alpha");
        let s_cos = seat(&mut eng, "cos", SeatKey::All);
        let ord = [("_tag", "Order"), ("project", "alpha")];
        let n2 = [("_tag", "Note"), ("text", "n2")];
        let n3 = [("_tag", "Note"), ("text", "n3")];
        let abort = [("_tag", "Abort"), ("reason", "stop")];
        ans(&mut eng, &c1, &s_cos, &ord);
        ans(&mut eng, &c1, &s_cos, &n2);
        assert_eq!(ans_err(&mut eng, &c1, &s_cos, &n3), "BOUND_REACHED");
        ans(&mut eng, &c1, &s_cos, &abort);
        let child = CaseId::new("c-000002").unwrap();
        assert_eq!(eng.snapshot(&c1).unwrap().phase(), CasePhase::Cancelled);
        assert_eq!(eng.snapshot(&child).unwrap().phase(), CasePhase::Cancelled);
        assert_replay_matches(&eng);
    }

    fn ans_res(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        cid: &CaseId,
        sid: &SeatId,
        p: &DataMap,
    ) -> (&'static str, String) {
        let e = eng
            .admit_answer(cid, sid, State, p)
            .and_then(|admitted| eng.submit_answer(sid, admitted))
            .unwrap_err();
        (e.code(), e.to_string())
    }

    fn mini_engine(
        schemas: &str,
        messages: &str,
        root: &str,
        protocols: &str,
        validators: ValidatorRegistry,
    ) -> Engine<MemoryTrailStore, ManualClock> {
        let json = format!(
            r#"{{"format":"telar.spec/1","name":"t","governedBy":"p","schemas":{{{schemas}}},"classes":{{"p":{{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}}}},"roles":{{"actor":{{"view":"all"}}}},"checks":{{}},"actions":{{}},"messages":{{{messages}}},"root":"{root}","protocols":{{{protocols}}},"roster":{{"seating":{{}},"bindings":{{"actor":{{"by":"all"}}}},"caps":{{}},"grants":{{}}}}}}"#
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
            validators,
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn open_and_seat(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        proto: &str,
    ) -> (CaseId, SeatId) {
        let p = ProtocolName::new(proto).unwrap();
        let c = eng.open_case(&p, dm(&[])).unwrap().case_id;
        (c, seat(eng, "actor", SeatKey::All))
    }

    fn send_ping(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        c: &CaseId,
        s: &SeatId,
    ) -> Option<&'static str> {
        let req = SendMessageRequest {
            case_id: c.clone(),
            seat_id: s.clone(),
            to_role: RoleName::new("actor").unwrap(),
            message_kind: MessageKindName::new("ping").unwrap(),
            payload: dm(&[]),
        };
        eng.send_message(req).err().map(|e| e.code())
    }

    #[test]
    fn f1_b1_b4_message_is_batch_local_and_multi_need_refuses_cleanly() {
        let mut eng = mini_engine(
            r#""d":{"kind":"struct","fields":{}},"r":{"kind":"struct","fields":{"note":{"schema":{"kind":"string"}}}},"m":{"kind":"struct","fields":{}}"#,
            r#""ping":{"payload":"m","template":"ping","ack":{"kind":"none"}}"#,
            "w",
            r#""w":{"states":["open","wait","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"enter","from":"open","to":"wait","needs":[{"kind":"answer","roles":["actor"],"shape":"r"}],"then":[]},{"name":"finish","from":"wait","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"r"},{"kind":"message","messageKind":"ping","fromRoles":["actor"]}],"then":[]}]}"#,
            ValidatorRegistry::new(),
        );
        let (c, s) = open_and_seat(&mut eng, "w");
        assert_eq!(send_ping(&mut eng, &c, &s), None);
        ans(&mut eng, &c, &s, &[("note", "ok")]);
        let before = eng.store().read_all().unwrap().len();
        assert_eq!(
            ans_err(&mut eng, &c, &s, &[("note", "ok")]),
            "UNSATISFIED_NEED"
        );
        assert_eq!(eng.store().read_all().unwrap().len(), before);
        assert_replay_matches(&eng);
    }

    #[test]
    fn b2_pending_bound_blocks_ordinary_answer_and_message_step() {
        let mut eng = mini_engine(
            r#""d":{"kind":"struct","fields":{}},"r":{"kind":"union","tag":"_tag","variants":{"Go":{"kind":"struct","fields":{}},"Close":{"kind":"struct","fields":{}}}},"m":{"kind":"struct","fields":{}}"#,
            r#""ping":{"payload":"m","template":"ping","ack":{"kind":"none"}}"#,
            "w",
            r#""w":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"go","from":"open","to":"open","needs":[{"kind":"answer","roles":["actor"],"shape":"r","variants":["Go"]}],"then":[],"bound":{"max":1,"onLimit":"actor"}},{"name":"close","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"r","variants":["Close"]}],"then":[]},{"name":"mping","from":"open","to":"done","needs":[{"kind":"message","messageKind":"ping","fromRoles":["actor"]}],"then":[]}]}"#,
            ValidatorRegistry::new(),
        );
        let (c, s) = open_and_seat(&mut eng, "w");
        let (go, close) = ([("_tag", "Go")], [("_tag", "Close")]);
        let hold = [("_tag", "Hold"), ("rationale", "ok")];
        ans(&mut eng, &c, &s, &go);
        assert_eq!(ans_err(&mut eng, &c, &s, &go), "BOUND_REACHED");
        assert_eq!(ans_err(&mut eng, &c, &s, &close), "INVALID_ANSWER_SHAPE");
        assert_eq!(send_ping(&mut eng, &c, &s), None);
        assert_eq!(eng.snapshot(&c).unwrap().phase(), CasePhase::Open);
        ans(&mut eng, &c, &s, &hold);
        ans(&mut eng, &c, &s, &close);
        assert_eq!(eng.snapshot(&c).unwrap().phase(), CasePhase::Closed);
        assert_replay_matches(&eng);
    }

    #[test]
    fn f5_f6_b3_custom_tag_and_ordinary_hold_abort_variants_replay() {
        let mut eng = mini_engine(
            r#""d":{"kind":"struct","fields":{}},"r":{"kind":"union","tag":"kind","variants":{"Hold":{"kind":"struct","fields":{"note":{"schema":{"kind":"string"}}}},"Abort":{"kind":"struct","fields":{}}}}"#,
            "",
            "w",
            r#""w":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"hold","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"r","variants":["Hold"]}],"then":[]}]}"#,
            ValidatorRegistry::new(),
        );
        let (c, s) = open_and_seat(&mut eng, "w");
        let (code, msg) = ans_res(&mut eng, &c, &s, &str_dm(&[("kind", "Abort")]));
        assert!(code == "INVALID_ANSWER_SHAPE" && msg.contains("kind"));
        ans(&mut eng, &c, &s, &[("kind", "Hold"), ("note", "ok")]);
        assert_eq!(eng.snapshot(&c).unwrap().phase(), CasePhase::Closed);
        assert_replay_matches(&eng);
    }

    #[test]
    fn f7_bounded_message_step_emits_payable_bound_debt() {
        let mut eng = mini_engine(
            r#""d":{"kind":"struct","fields":{}},"r":{"kind":"struct","fields":{}},"m":{"kind":"struct","fields":{}}"#,
            r#""ping":{"payload":"m","template":"ping","ack":{"kind":"none"}}"#,
            "w",
            r#""w":{"states":["open","wait","done"],"start":"open","final":["done"],"data":"d","children":[],"bounds":{"budget":{"max":1,"onLimit":"actor"}},"steps":[{"name":"first","from":"open","to":"wait","needs":[{"kind":"message","messageKind":"ping","fromRoles":["actor"]}],"then":[],"bound":{"ref":"budget"}},{"name":"second","from":"wait","to":"done","needs":[{"kind":"message","messageKind":"ping","fromRoles":["actor"]}],"then":[],"bound":{"ref":"budget"}},{"name":"leave","from":"wait","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"r"}],"then":[]}]}"#,
            ValidatorRegistry::new(),
        );
        let (c, s) = open_and_seat(&mut eng, "w");
        let hold = [("_tag", "Hold"), ("rationale", "ok")];
        assert_eq!(send_ping(&mut eng, &c, &s), None);
        assert_eq!(send_ping(&mut eng, &c, &s), Some("BOUND_REACHED"));
        assert_eq!(eng.debts(&c)[0].shape(), &AnswerShape::bound_resolution());
        ans(&mut eng, &c, &s, &hold);
        ans(&mut eng, &c, &s, &[]);
        assert_eq!(eng.snapshot(&c).unwrap().phase(), CasePhase::Closed);
        assert_replay_matches(&eng);
    }

    #[test]
    fn f8_implicit_universal_closure_guard_holds_until_child_ends() {
        let mut eng = mini_engine(
            r#""d":{"kind":"struct","fields":{}},"r":{"kind":"struct","fields":{}}"#,
            "",
            "parent",
            r#""parent":{"states":["open","closing","closed"],"start":"open","final":["closed"],"data":"d","children":["child"],"steps":[{"name":"to-close","from":"open","to":"closing","needs":[{"kind":"answer","roles":["actor"],"shape":"r"}],"then":[]},{"name":"finish","from":"closing","to":"closed","needs":[],"then":[]}]},"child":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"end","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"r"}],"then":[]}]}"#,
            ValidatorRegistry::new(),
        );
        let (p, s) = open_and_seat(&mut eng, "parent");
        let req = OpenCaseRequest {
            protocol: ProtocolName::new("child").unwrap(),
            parent: Some(p.clone()),
            for_role: Some(RoleName::new("actor").unwrap()),
            scope: None,
            data: dm(&[]),
        };
        let ch = eng.open_case_with(req).unwrap().case_id;
        ans(&mut eng, &p, &s, &[]);
        assert_eq!(eng.snapshot(&p).unwrap().state().as_str(), "closing");
        ans(&mut eng, &ch, &s, &[]);
        assert_eq!(eng.snapshot(&p).unwrap().phase(), CasePhase::Closed);
        assert_replay_matches(&eng);
    }

    struct RejectBadValidator;
    impl ValueValidator for RejectBadValidator {
        fn check(&self, value: &ExactJson, at: &JsonPointer) -> Vec<FieldProblem> {
            if value.get("ok").and_then(ExactJson::as_bool) == Some(true) {
                return Vec::new();
            }
            vec![FieldProblem::new(
                at.clone(),
                ProblemCode::Validator(ValidatorId::new("test.v/check/1").unwrap()),
                NonEmptyString::new("custom validator rejected payload").unwrap(),
                NonEmptyString::new("set ok to true").unwrap(),
            )]
        }
    }

    #[test]
    fn f12_invalid_answer_preserves_field_and_validator_error_paths() {
        let mut vals = ValidatorRegistry::new();
        vals.register("test.v/check/1", Box::new(RejectBadValidator));
        let mut eng = mini_engine(
            r#""d":{"kind":"struct","fields":{}},"inner":{"kind":"struct","fields":{"ok":{"schema":{"kind":"boolean"}}},"validator":"test.v/check/1"},"r":{"kind":"struct","fields":{"note":{"schema":{"kind":"string"}},"nested":{"schema":{"kind":"ref","schema":"inner"}}}}"#,
            "",
            "w",
            r#""w":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"end","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"r"}],"then":[]}]}"#,
            vals,
        );
        let (c, s) = open_and_seat(&mut eng, "w");
        let (k1, m1) = ans_res(
            &mut eng,
            &c,
            &s,
            &dm(&[("note", "2"), ("nested", r#"{"ok":true}"#)]),
        );
        assert!(k1 == "INVALID_ANSWER_SHAPE" && m1.contains("note"));
        let (k2, m2) = ans_res(
            &mut eng,
            &c,
            &s,
            &dm(&[("note", r#""ok""#), ("nested", r#"{"ok":false}"#)]),
        );
        assert!(
            k2 == "INVALID_ANSWER_SHAPE"
                && m2.contains("nested")
                && m2.contains("custom validator rejected payload")
        );
    }
}

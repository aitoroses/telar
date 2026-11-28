#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        CasePhase, Engine, OpenCaseRequest, RoleAvailability, SendMessageRequest, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CasesHash, DataMap, InstallationSpec, MessageKindName, NonEmptyString,
        ProtocolName, RoleName, StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::{SeatBinding, SeatId, SeatPhase};
    use telar_core::trail::{
        AnswerShape, Entry, Seq, StoreError, StoredEntry, StoredSpecArtifact, TrailStore,
    };
    use telar_core::world::{ManualClock, TimestampMs};

    const GUILD_LIKE_SPEC: &str = r#"{"format":"telar.spec/1","name":"t5a-engine","governedBy":"ops","schemas":{"conv-open":{"kind":"struct","fields":{"area":{"schema":{"kind":"string","nonEmpty":true}}}},"conv-data":{"kind":"struct","fields":{"area":{"schema":{"kind":"string","nonEmpty":true}},"notes":{"schema":{"kind":"array","item":{"kind":"string","nonEmpty":true}}},"decisions":{"schema":{"kind":"array","item":{"kind":"struct","fields":{"outcome":{"schema":{"kind":"string","nonEmpty":true}},"class":{"schema":{"kind":"string","nonEmpty":true}}}}}},"pendingClass":{"schema":{"kind":"string","nonEmpty":true},"optional":true}}},"out-open":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}}}},"out-data":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}},"governing":{"schema":{"kind":"array","item":{"kind":"struct","fields":{"outcome":{"schema":{"kind":"string","nonEmpty":true}},"class":{"schema":{"kind":"string","nonEmpty":true}}}}}}}},"talk-ans":{"kind":"union","tag":"_tag","variants":{"Note":{"kind":"struct","fields":{"text":{"schema":{"kind":"string","nonEmpty":true}}}},"DecideSpend":{"kind":"struct","fields":{"outcome":{"schema":{"kind":"string","nonEmpty":true}}}},"AskOps":{"kind":"struct","fields":{"msg":{"schema":{"kind":"string","nonEmpty":true}}}},"AskMoney":{"kind":"struct","fields":{"msg":{"schema":{"kind":"string","nonEmpty":true}}}},"Order":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}}}},"Close":{"kind":"struct","fields":{}}}},"wait-ans":{"kind":"union","tag":"_tag","variants":{"UserReply":{"kind":"struct","fields":{"reply":{"schema":{"kind":"string","nonEmpty":true}}}},"ResolveDecision":{"kind":"struct","fields":{"outcome":{"schema":{"kind":"string","nonEmpty":true}}}}}},"reopen-ans":{"kind":"struct","fields":{"reason":{"schema":{"kind":"string","nonEmpty":true}}}},"out-ans":{"kind":"union","tag":"_tag","variants":{"Escalate":{"kind":"struct","fields":{"area":{"schema":{"kind":"string","nonEmpty":true}}}},"OutcomeResult":{"kind":"struct","fields":{}}}},"brief-msg":{"kind":"struct","fields":{"msg":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"ops":{"authorizedRoles":["owner"],"delegatedWhenAway":[{"role":"cos","forRole":"owner"}],"requires":[],"admitsImpossible":false},"money":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"},"cos":{"view":"all"},"lead":{"view":"lineage"}},"checks":{},"actions":{},"messages":{"ask-brief":{"payload":"brief-msg","template":"Ask: {{msg}}","ack":{"kind":"none"}}},"root":"conv","protocols":{"conv":{"states":["open","talking","waiting","closing","closed"],"start":"open","final":["closed"],"data":"conv-data","openData":"conv-open","engineManagedFields":{"notes":{"default":[],"allowFromParentEffect":false},"decisions":{"default":[],"allowFromParentEffect":false},"pendingClass":{"allowFromParentEffect":false}},"children":["outcome"],"bounds":{"exchanges":{"max":5,"byField":{"field":"area","values":{"alpha":2,"beta":50}},"onLimit":"cos"}},"steps":[{"name":"start","from":"open","to":"talking","needs":[],"then":[]},{"name":"exchange","from":"talking","to":"talking","needs":[{"kind":"answer","roles":["cos"],"shape":"talk-ans","variants":["Note"]}],"then":[{"kind":"record-data","mode":"append","targetField":"notes","fromAnswerField":"text"}],"bound":{"ref":"exchanges"}},{"name":"decide-money","from":"talking","to":"talking","needs":[{"kind":"answer","roles":["owner","cos"],"shape":"talk-ans","variants":["DecideSpend"]},{"kind":"authorization","class":"money"}],"then":[{"kind":"record-data","mode":"append","targetField":"decisions","valueMap":{"outcome":{"$answer":"outcome"},"class":{"$literal":"money"}}}],"bound":{"ref":"exchanges"}},{"name":"order-outcome","from":"talking","to":"talking","needs":[{"kind":"answer","roles":["cos"],"shape":"talk-ans","variants":["Order"]}],"then":[{"kind":"open-child","protocol":"outcome","forRole":"lead","seatScopeFromField":"project","dataMap":{"project":{"$answer":"project"},"governing":{"$field":"decisions"}}}],"bound":{"ref":"exchanges"}},{"name":"ask-ops","from":"talking","to":"waiting","needs":[{"kind":"answer","roles":["cos"],"shape":"talk-ans","variants":["AskOps"]}],"then":[{"kind":"record-data","mode":"set","targetField":"pendingClass","value":{"$literal":"ops"}},{"kind":"emit-message","messageKind":"ask-brief","toRole":"owner","payloadMap":{"msg":{"$answer":"msg"}}}],"bound":{"ref":"exchanges"}},{"name":"ask-money","from":"talking","to":"waiting","needs":[{"kind":"answer","roles":["cos"],"shape":"talk-ans","variants":["AskMoney"]}],"then":[{"kind":"record-data","mode":"set","targetField":"pendingClass","value":{"$literal":"money"}},{"kind":"emit-message","messageKind":"ask-brief","toRole":"owner","payloadMap":{"msg":{"$answer":"msg"}}}],"bound":{"ref":"exchanges"}},{"name":"user-answers","from":"waiting","to":"talking","needs":[{"kind":"answer","roles":["owner"],"shape":"wait-ans","variants":["UserReply"]}],"then":[{"kind":"record-data","mode":"append","targetField":"notes","fromAnswerField":"reply"}]},{"name":"resolve-pending","from":"waiting","to":"talking","needs":[{"kind":"answer","roles":["owner","cos"],"shape":"wait-ans","variants":["ResolveDecision"]},{"kind":"authorization","classFromCaseField":"pendingClass","allowedClasses":["ops","money"]}],"then":[{"kind":"record-data","mode":"append","targetField":"decisions","valueMap":{"outcome":{"$answer":"outcome"},"class":{"$field":"pendingClass"}}}]},{"name":"begin-close","from":"talking","to":"closing","needs":[{"kind":"answer","roles":["owner","cos"],"shape":"talk-ans","variants":["Close"]}],"then":[]},{"name":"reopen-close","from":"closing","to":"talking","needs":[{"kind":"answer","roles":["owner","cos"],"shape":"reopen-ans"}],"then":[],"bound":{"ref":"exchanges"}},{"name":"finish","from":"closing","to":"closed","needs":[{"kind":"children","condition":"ended","allowEmpty":true}],"then":[]}]},"outcome":{"states":["ordered","closed"],"start":"ordered","final":["closed"],"data":"out-data","openData":"out-open","engineManagedFields":{"governing":{"default":[],"allowFromParentEffect":true}},"children":["conv"],"steps":[{"name":"escalate","from":"ordered","to":"ordered","needs":[{"kind":"answer","roles":["lead"],"shape":"out-ans","variants":["Escalate"]}],"then":[{"kind":"open-child","protocol":"conv","forRole":"cos","dataMap":{"area":{"$answer":"area"}}}],"bound":{"max":3,"onLimit":"lead"}},{"name":"complete","from":"ordered","to":"closed","needs":[{"kind":"answer","roles":["lead"],"shape":"out-ans","variants":["OutcomeResult"]},{"kind":"children","condition":"ended","allowEmpty":true}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    #[derive(Default)]
    struct MemStore {
        artifacts: Vec<StoredSpecArtifact>,
        entries: Vec<StoredEntry>,
    }

    impl TrailStore for MemStore {
        fn put_spec_artifact(
            &mut self,
            cases_hash: &CasesHash,
            canonical_cases_json: &str,
            stored_at: TimestampMs,
        ) -> Result<(), StoreError> {
            self.artifacts.push(StoredSpecArtifact {
                cases_hash: cases_hash.as_str().into(),
                canonical_json: canonical_cases_json.into(),
                stored_at_ms: stored_at.as_i64(),
            });
            Ok(())
        }
        fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
            Ok(self.artifacts.clone())
        }
        fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
            let mut seqs = Vec::new();
            for e in entries {
                let s = u64::try_from(self.entries.len())
                    .unwrap_or(0)
                    .saturating_add(1);
                self.entries
                    .push(e.clone().with_seq(Seq::new(s)).to_stored());
                seqs.push(Seq::new(s));
            }
            Ok(seqs)
        }
        fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(self.entries.clone())
        }
        fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(self
                .entries
                .iter()
                .filter(|e| e.seq.is_some_and(|s| s > after.as_u64()))
                .cloned()
                .collect())
        }
    }

    fn dm(pairs: &[(&str, Value)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    fn make_engine() -> Engine<MemStore, ManualClock> {
        let spec: InstallationSpec = StoredInstallationSpec::from_json_str(GUILD_LIKE_SPEC)
            .unwrap()
            .admit()
            .unwrap();
        Engine::new(
            spec,
            MemStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
        )
        .unwrap()
    }

    fn assert_replay_matches(engine: &Engine<MemStore, ManualClock>) {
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
            eng.open_case(
                &conv,
                dm(&[("area", json!("beta")), ("decisions", json!([]))])
            )
            .unwrap_err()
            .code(),
            "FORBIDDEN_INITIAL_FIELD"
        );
        assert_eq!(
            eng.open_case(
                &out,
                dm(&[("project", json!("p1")), ("governing", json!([]))])
            )
            .unwrap_err()
            .code(),
            "FORBIDDEN_INITIAL_FIELD"
        );
        assert_eq!(eng.store().read_all().unwrap().len(), 0);

        let c1 = eng
            .open_case(&conv, dm(&[("area", json!("beta"))]))
            .unwrap()
            .case_id;
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "talking");
        assert_eq!(
            eng.snapshot(&c1).unwrap().data().get("decisions"),
            Some(&json!([]))
        );
        assert_replay_matches(&eng);
    }

    #[test]
    fn seat_binding_validation_and_closing_match_replay() {
        let mut eng = make_engine();
        let conv = ProtocolName::new("conv").unwrap();
        let c1 = eng
            .open_case(&conv, dm(&[("area", json!("alpha"))]))
            .unwrap()
            .case_id;
        assert_eq!(
            eng.bind_seat(RoleName::new("lead").unwrap(), SeatBinding::All)
                .unwrap_err()
                .code(),
            "INVALID_SEAT_BINDING"
        );
        assert_eq!(
            eng.bind_seat(
                RoleName::new("lead").unwrap(),
                SeatBinding::Case {
                    case_id: CaseId::new("c-999").unwrap(),
                },
            )
            .unwrap_err()
            .code(),
            "UNKNOWN_CASE"
        );
        let s_cos = eng
            .bind_seat(RoleName::new("cos").unwrap(), SeatBinding::All)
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
            .open_case(&conv, dm(&[("area", json!("alpha"))]))
            .unwrap()
            .case_id;
        let o1 = eng
            .open_case_with(OpenCaseRequest {
                protocol: out,
                parent: Some(c1.clone()),
                for_role: Some(RoleName::new("lead").unwrap()),
                scope: Some(NonEmptyString::new("beta").unwrap()),
                data: dm(&[("project", json!("beta"))]),
            })
            .unwrap()
            .case_id;
        let s_lead = eng
            .bind_seat(
                RoleName::new("lead").unwrap(),
                SeatBinding::Scope {
                    scope: NonEmptyString::new("beta").unwrap(),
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

    fn ans(
        eng: &mut Engine<MemStore, ManualClock>,
        cid: &CaseId,
        sid: &SeatId,
        p: &[(&str, Value)],
    ) {
        eng.submit_answer(cid, sid, dm(p)).unwrap();
    }

    fn ans_err(
        eng: &mut Engine<MemStore, ManualClock>,
        cid: &CaseId,
        sid: &SeatId,
        p: &[(&str, Value)],
    ) -> &'static str {
        eng.submit_answer(cid, sid, dm(p)).unwrap_err().code()
    }

    fn seat(eng: &mut Engine<MemStore, ManualClock>, role: &str, binding: SeatBinding) -> SeatId {
        eng.bind_seat(RoleName::new(role).unwrap(), binding)
            .unwrap()
            .seat_id
    }

    fn open_conv(eng: &mut Engine<MemStore, ManualClock>, area: &str) -> CaseId {
        eng.open_case(
            &ProtocolName::new("conv").unwrap(),
            dm(&[("area", json!(area))]),
        )
        .unwrap()
        .case_id
    }

    #[test]
    fn refusal_precedence_matrix_for_case_seat_shape_and_role() {
        let mut eng = make_engine();
        let c1 = open_conv(&mut eng, "beta");
        let s_cos = seat(&mut eng, "cos", SeatBinding::All);
        let s_lead_c1 = seat(
            &mut eng,
            "lead",
            SeatBinding::Case {
                case_id: c1.clone(),
            },
        );
        let s_lead_a = seat(
            &mut eng,
            "lead",
            SeatBinding::Scope {
                scope: NonEmptyString::new("alpha").unwrap(),
            },
        );
        let s_closed = seat(&mut eng, "cos", SeatBinding::All);
        eng.close_seat(&s_closed).unwrap();

        let bad_c = CaseId::new("c-999").unwrap();
        let bad_s = SeatId::new("s-999").unwrap();
        let note = [("_tag", json!("Note")), ("text", json!("x"))];
        assert_eq!(ans_err(&mut eng, &bad_c, &s_cos, &[]), "UNKNOWN_CASE");
        assert_eq!(ans_err(&mut eng, &c1, &bad_s, &[]), "UNKNOWN_SEAT");
        assert_eq!(ans_err(&mut eng, &c1, &s_closed, &[]), "SEAT_CLOSED");
        assert_eq!(
            ans_err(&mut eng, &c1, &s_lead_a, &note),
            "SEAT_NOT_ELIGIBLE"
        );
        assert_eq!(
            ans_err(&mut eng, &c1, &s_lead_c1, &[("_tag", json!("Bad"))]),
            "INVALID_ANSWER_SHAPE"
        );
        assert_eq!(ans_err(&mut eng, &c1, &s_lead_c1, &note), "WRONG_ROLE");
        assert_replay_matches(&eng);
    }

    #[test]
    fn authorization_delegation_reserved_guard_and_unified_debt() {
        let mut eng = make_engine();
        let c1 = open_conv(&mut eng, "beta");
        let s_cos = seat(&mut eng, "cos", SeatBinding::All);
        let s_own = seat(&mut eng, "owner", SeatBinding::All);
        eng.set_role_availability(
            RoleName::new("owner").unwrap(),
            RoleAvailability::Away,
            None,
        )
        .unwrap();

        let spend = [
            ("_tag", json!("DecideSpend")),
            ("outcome", json!("approve")),
        ];
        let resolve = [
            ("_tag", json!("ResolveDecision")),
            ("outcome", json!("approve")),
        ];
        assert_eq!(ans_err(&mut eng, &c1, &s_cos, &spend), "UNAUTHORIZED_CLASS");
        ans(
            &mut eng,
            &c1,
            &s_cos,
            &[("_tag", json!("AskMoney")), ("msg", json!("pay?"))],
        );
        let debts = eng.debts(&c1);
        let owner_debt = debts.iter().find(|d| d.role.as_str() == "owner").unwrap();
        assert_eq!(owner_debt.shape.as_str(), "wait-ans");
        assert_eq!(
            owner_debt.variants.as_deref(),
            Some(&["ResolveDecision".to_owned(), "UserReply".to_owned()][..])
        );
        assert_eq!(
            ans_err(&mut eng, &c1, &s_cos, &resolve),
            "UNAUTHORIZED_CLASS"
        );
        ans(&mut eng, &c1, &s_own, &resolve);
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "talking");

        ans(
            &mut eng,
            &c1,
            &s_cos,
            &[("_tag", json!("AskOps")), ("msg", json!("prio?"))],
        );
        ans(&mut eng, &c1, &s_cos, &resolve);
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "talking");
        assert_replay_matches(&eng);
    }

    fn scope_seat(eng: &mut Engine<MemStore, ManualClock>, role: &str, scope: &str) -> SeatId {
        let binding = SeatBinding::Scope {
            scope: NonEmptyString::new(scope).unwrap(),
        };
        seat(eng, role, binding)
    }

    #[test]
    fn shared_budget_closing_hold_and_no_open_children() {
        let mut eng = make_engine();
        let c1 = open_conv(&mut eng, "alpha");
        let s_cos = seat(&mut eng, "cos", SeatBinding::All);
        let s_own = seat(&mut eng, "owner", SeatBinding::All);
        let s_beta = scope_seat(&mut eng, "lead", "beta");
        let s_alpha = scope_seat(&mut eng, "lead", "alpha");

        let order = [("_tag", json!("Order")), ("project", json!("beta"))];
        let done = [("_tag", json!("OutcomeResult"))];
        ans(&mut eng, &c1, &s_cos, &order);
        let o1 = CaseId::new("c-000002").unwrap();
        assert_eq!(eng.seat_debts(&s_beta).len(), 1);
        assert_eq!(eng.seat_debts(&s_alpha).len(), 0);
        assert_eq!(ans_err(&mut eng, &o1, &s_alpha, &done), "SEAT_NOT_ELIGIBLE");

        let ask = [("_tag", json!("AskOps")), ("msg", json!("hi"))];
        let reply = [("_tag", json!("UserReply")), ("reply", json!("ok"))];
        ans(&mut eng, &c1, &s_cos, &ask);
        ans(&mut eng, &c1, &s_own, &reply);
        ans(&mut eng, &c1, &s_cos, &[("_tag", json!("Close"))]);
        assert_eq!(
            ans_err(&mut eng, &c1, &s_cos, &[("reason", json!("more"))]),
            "BOUND_REACHED"
        );
        assert_eq!(eng.debts(&c1)[0].shape, AnswerShape::BoundResolution);

        let hold = [("_tag", json!("Hold")), ("rationale", json!("wait child"))];
        let esc_ans = [("_tag", json!("Escalate")), ("area", json!("beta"))];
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
        let s_cos = seat(&mut eng, "cos", SeatBinding::All);
        let owner = RoleName::new("owner").unwrap();
        let n1 = [("_tag", json!("Note")), ("text", json!("n1"))];
        let ask = [("_tag", json!("AskOps")), ("msg", json!("q"))];
        let res = [
            ("_tag", json!("ResolveDecision")),
            ("outcome", json!("approve")),
        ];
        let n3 = [("_tag", json!("Note")), ("text", json!("n3"))];
        let hold = [("_tag", json!("Hold")), ("rationale", json!("close"))];
        ans(&mut eng, &c1, &s_cos, &n1);
        ans(&mut eng, &c1, &s_cos, &ask);
        eng.set_role_availability(owner.clone(), RoleAvailability::Away, None)
            .unwrap();
        ans(&mut eng, &c1, &s_cos, &res);
        assert_eq!(ans_err(&mut eng, &c1, &s_cos, &n3), "BOUND_REACHED");
        ans(&mut eng, &c1, &s_cos, &hold);
        eng.send_message(SendMessageRequest {
            case_id: c1.clone(),
            seat_id: s_cos.clone(),
            to_role: owner,
            message_kind: MessageKindName::new("ask-brief").unwrap(),
            payload: dm(&[("msg", json!("ping"))]),
        })
        .unwrap();
        ans(&mut eng, &c1, &s_cos, &[("_tag", json!("Close"))]);
        assert_eq!(eng.snapshot(&c1).unwrap().phase(), CasePhase::Closed);
        assert_replay_matches(&eng);
    }

    #[test]
    fn bound_abort_cascades_cancel_to_open_children() {
        let mut eng = make_engine();
        let c1 = open_conv(&mut eng, "alpha");
        let s_cos = seat(&mut eng, "cos", SeatBinding::All);
        ans(
            &mut eng,
            &c1,
            &s_cos,
            &[("_tag", json!("Order")), ("project", json!("alpha"))],
        );
        ans(
            &mut eng,
            &c1,
            &s_cos,
            &[("_tag", json!("Note")), ("text", json!("n2"))],
        );
        assert_eq!(
            ans_err(
                &mut eng,
                &c1,
                &s_cos,
                &[("_tag", json!("Note")), ("text", json!("n3"))]
            ),
            "BOUND_REACHED"
        );
        ans(
            &mut eng,
            &c1,
            &s_cos,
            &[("_tag", json!("Abort")), ("reason", json!("stop"))],
        );
        assert_eq!(eng.snapshot(&c1).unwrap().phase(), CasePhase::Cancelled);
        assert_eq!(
            eng.snapshot(&CaseId::new("c-000002").unwrap())
                .unwrap()
                .phase(),
            CasePhase::Cancelled
        );
        assert_replay_matches(&eng);
    }
}

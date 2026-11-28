#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        CasePhase, Engine, OpenCaseRequest, RoleAvailability, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CasesHash, DataMap, InstallationSpec, NonEmptyString, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::{SeatBinding, SeatId, SeatPhase};
    use telar_core::trail::{Entry, Seq, StoreError, StoredEntry, StoredSpecArtifact, TrailStore};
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
}

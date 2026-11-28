#[cfg(test)]
mod tests {
    use serde_json::{Value, from_str};
    use telar_core::case::{CasePhase, ReplayError, ReplayedWorld, replay_from_store};
    use telar_core::protocol::{
        CaseId, CasesHash, InstallationSpec, StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::SeatId;
    use telar_core::trail::{
        Entry, Seq, StoreError, StoredEntry, StoredProvenance, StoredSpecArtifact, TrailStore,
    };
    use telar_core::world::TimestampMs;

    const SPLIT_CHECK_SPEC: &str = r#"{"format":"telar.spec/1","name":"split-checks","governedBy":"ops","schemas":{"d":{"kind":"struct","fields":{"v":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"ops":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"}},"checks":{"ci":{"input":"d"},"health":{"input":"d"}},"actions":{},"messages":{},"root":"rel","protocols":{"rel":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"ship","from":"open","to":"done","needs":[{"kind":"check","check":"ci","args":{"v":{"$field":"v"}}},{"kind":"check","check":"health","args":{"v":{"$field":"v"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    const T5A_SPEC: &str = r#"{"format":"telar.spec/1","name":"t5a-replay","governedBy":"ops","schemas":{"conv-open":{"kind":"struct","fields":{"area":{"schema":{"kind":"string","nonEmpty":true}}}},"conv-data":{"kind":"struct","fields":{"area":{"schema":{"kind":"string","nonEmpty":true}},"decisions":{"schema":{"kind":"array","item":{"kind":"struct","fields":{"outcome":{"schema":{"kind":"string","nonEmpty":true}},"class":{"schema":{"kind":"string","nonEmpty":true}}}}}},"pendingClass":{"schema":{"kind":"string","nonEmpty":true},"optional":true}}},"child-data":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}}}},"talk-ans":{"kind":"union","tag":"_tag","variants":{"Ask":{"kind":"struct","fields":{"msg":{"schema":{"kind":"string","nonEmpty":true}}}},"Order":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}}}},"Close":{"kind":"struct","fields":{}}}},"wait-ans":{"kind":"union","tag":"_tag","variants":{"Resolve":{"kind":"struct","fields":{"outcome":{"schema":{"kind":"string","nonEmpty":true}}}}}},"child-ans":{"kind":"union","tag":"_tag","variants":{"Done":{"kind":"struct","fields":{}}}},"brief-msg":{"kind":"struct","fields":{"msg":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"ops":{"authorizedRoles":["owner"],"delegatedWhenAway":[{"role":"cos","forRole":"owner"}],"requires":[],"admitsImpossible":false},"money":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"},"cos":{"view":"all"},"lead":{"view":"lineage"}},"checks":{},"actions":{},"messages":{"ask-brief":{"payload":"brief-msg","template":"Ask: {{msg}}","ack":{"kind":"none"}}},"root":"conv","protocols":{"conv":{"states":["talking","waiting","closing","closed"],"start":"talking","final":["closed"],"data":"conv-data","openData":"conv-open","engineManagedFields":{"decisions":{"default":[],"allowFromParentEffect":false},"pendingClass":{"allowFromParentEffect":false}},"children":["child"],"bounds":{"exchanges":{"max":1,"byField":{"field":"area","values":{"alpha":1,"beta":5}},"onLimit":"cos"}},"steps":[{"name":"ask","from":"talking","to":"waiting","needs":[{"kind":"answer","roles":["cos"],"shape":"talk-ans","variants":["Ask"]}],"then":[{"kind":"record-data","mode":"set","targetField":"pendingClass","value":{"$literal":"ops"}},{"kind":"emit-message","messageKind":"ask-brief","toRole":"owner","payloadMap":{"msg":{"$answer":"msg"}}}],"bound":{"ref":"exchanges"}},{"name":"order","from":"talking","to":"talking","needs":[{"kind":"answer","roles":["cos"],"shape":"talk-ans","variants":["Order"]}],"then":[{"kind":"open-child","protocol":"child","forRole":"lead","seatScopeFromField":"project","dataMap":{"project":{"$answer":"project"}}}],"bound":{"ref":"exchanges"}},{"name":"resolve","from":"waiting","to":"talking","needs":[{"kind":"answer","roles":["owner","cos"],"shape":"wait-ans","variants":["Resolve"]},{"kind":"authorization","classFromCaseField":"pendingClass","allowedClasses":["ops","money"]}],"then":[{"kind":"record-data","mode":"append","targetField":"decisions","valueMap":{"outcome":{"$answer":"outcome"},"class":{"$field":"pendingClass"}}}]},{"name":"begin-close","from":"talking","to":"closing","needs":[{"kind":"answer","roles":["owner","cos"],"shape":"talk-ans","variants":["Close"]}],"then":[]},{"name":"finish","from":"closing","to":"closed","needs":[{"kind":"children","condition":"ended","allowEmpty":true}],"then":[]}]},"child":{"states":["ordered","closed"],"start":"ordered","final":["closed"],"data":"child-data","children":[],"steps":[{"name":"complete","from":"ordered","to":"closed","needs":[{"kind":"answer","roles":["lead"],"shape":"child-ans","variants":["Done"]}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    struct FakeStore {
        artifacts: Vec<StoredSpecArtifact>,
        entries: Vec<StoredEntry>,
    }

    impl FakeStore {
        fn build(spec: &InstallationSpec, lines: &[&str]) -> Self {
            let h = spec.cases().cases_hash().as_str();
            let mut entries = Vec::new();
            for (i, &line) in lines.iter().enumerate() {
                let mut p = line.splitn(4, '|');
                let (batch, kind, cid, raw) = (
                    p.next().unwrap(),
                    p.next().unwrap(),
                    p.next().unwrap(),
                    p.next().unwrap(),
                );
                let seq = u64::try_from(i).unwrap().saturating_add(1);
                entries.push(StoredEntry {
                    seq: Some(seq),
                    batch_id: batch.into(),
                    id: format!("f-{seq:06}"),
                    at_ms: 100,
                    spec_version: h.into(),
                    case_id: (cid != "-").then(|| cid.into()),
                    provenance: StoredProvenance {
                        source: "engine".into(),
                        r#ref: None,
                        method: "test".into(),
                    },
                    kind: kind.into(),
                    payload: from_str::<Value>(raw).unwrap(),
                });
            }
            Self {
                artifacts: vec![StoredSpecArtifact {
                    cases_hash: h.into(),
                    canonical_json: spec.cases().canonical_cases_json().into(),
                    stored_at_ms: 100,
                }],
                entries,
            }
        }

        fn run(spec: &InstallationSpec, lines: &[&str]) -> Result<ReplayedWorld, ReplayError> {
            replay_from_store(&Self::build(spec, lines), &ValidatorRegistry::new())
        }
    }

    impl TrailStore for FakeStore {
        fn put_spec_artifact(
            &mut self,
            _: &CasesHash,
            _: &str,
            _: TimestampMs,
        ) -> Result<(), StoreError> {
            Ok(())
        }
        fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
            Ok(self.artifacts.clone())
        }
        fn append_batch(&mut self, _: &[Entry]) -> Result<Vec<Seq>, StoreError> {
            Ok(Vec::new())
        }
        fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(self.entries.clone())
        }
        fn read_since(&self, _: Seq) -> Result<Vec<StoredEntry>, StoreError> {
            Ok(Vec::new())
        }
    }

    fn t5a_spec() -> InstallationSpec {
        StoredInstallationSpec::from_json_str(T5A_SPEC)
            .unwrap()
            .admit()
            .unwrap()
    }

    #[test]
    fn split_conjunction_checks_advance_across_batches_on_same_visit() {
        let spec = StoredInstallationSpec::from_json_str(SPLIT_CHECK_SPEC)
            .unwrap()
            .admit()
            .unwrap();
        let world = FakeStore::run(&spec, &[
            r#"b-1|case-opened|c-1|{"case_id":"c-1","protocol":"rel","origin":{"kind":"external"},"data":{"v":"1"}}"#,
            r#"b-2|check-observed|c-1|{"case_id":"c-1","check":"ci","args":{"v":"1"},"ok":true}"#,
            r#"b-3|check-observed|c-1|{"case_id":"c-1","check":"health","args":{"v":"1"},"ok":true}"#,
            r#"b-3|step-taken|c-1|{"case_id":"c-1","step":"ship","from":"open","to":"done","visit":1}"#,
            r#"b-3|case-closed|c-1|{"case_id":"c-1","state":"done"}"#,
        ]).unwrap();
        assert_eq!(
            world.cases()[&CaseId::new("c-1").unwrap()].phase(),
            CasePhase::Closed
        );
    }

    #[test]
    fn forged_external_open_and_orphan_child_open_rejected() {
        let spec = t5a_spec();
        let err = FakeStore::run(&spec, &[
            r#"b-1|case-opened|c-1|{"case_id":"c-1","protocol":"conv","origin":{"kind":"external"},"data":{"area":"alpha","decisions":[{"outcome":"approve","class":"money"}]}}"#,
        ]).unwrap_err();
        assert!(
            matches!(err, ReplayError::ForbiddenInitialField { ref field, .. } if field == "decisions")
        );

        let err2 = FakeStore::run(&spec, &[
            r#"b-1|case-opened|c-1|{"case_id":"c-1","protocol":"conv","origin":{"kind":"external"},"data":{"area":"alpha","decisions":[]}}"#,
            r#"b-2|case-opened|c-2|{"case_id":"c-2","protocol":"child","parent":"c-1","for_role":"lead","scope":"alpha","origin":{"kind":"child-effect","parent_case_id":"c-1","parent_step":"order"},"data":{"project":"alpha"}}"#,
        ]).unwrap_err();
        assert!(matches!(err2, ReplayError::UnjustifiedChildOpen { .. }));
    }

    const BASE_SETUP: &[&str] = &[
        r#"b-1|case-opened|c-1|{"case_id":"c-1","protocol":"conv","origin":{"kind":"external"},"data":{"area":"alpha","decisions":[]}}"#,
        r#"b-2|seat-bound|-|{"seat_id":"s-cos","role":"cos","binding":{"kind":"all"}}"#,
        r#"b-3|seat-bound|-|{"seat_id":"s-own","role":"owner","binding":{"kind":"all"}}"#,
        r#"b-4|role-availability-changed|-|{"role":"owner","available":false,"reason":"away"}"#,
    ];

    const VALID_ASK: &[&str] = &[
        r#"b-5|answer-recorded|c-1|{"case_id":"c-1","seat_id":"s-cos","role":"cos","shape":"talk-ans","payload":{"_tag":"Ask","msg":"ok?"}}"#,
        r#"b-5|step-taken|c-1|{"case_id":"c-1","step":"ask","from":"talking","to":"waiting","visit":1}"#,
        r#"b-5|case-data-recorded|c-1|{"case_id":"c-1","field":"pendingClass","mode":"set","value":"ops"}"#,
        r#"b-5|message-recorded|c-1|{"case_id":"c-1","origin":{"kind":"step-effect","step":"ask"},"from_role":"cos","to_role":"owner","message_kind":"ask-brief","payload":{"msg":"ok?"},"rendered":"Ask: ok?"}"#,
    ];

    const VALID_RESOLVE: &[&str] = &[
        r#"b-6|answer-recorded|c-1|{"case_id":"c-1","seat_id":"s-cos","role":"cos","shape":"wait-ans","payload":{"_tag":"Resolve","outcome":"approve"}}"#,
        r#"b-6|authorization-recorded|c-1|{"case_id":"c-1","class":"ops","by_seat":"s-cos","by_role":"cos","on_behalf_of":"owner"}"#,
        r#"b-6|step-taken|c-1|{"case_id":"c-1","step":"resolve","from":"waiting","to":"talking","visit":2}"#,
        r#"b-6|case-data-recorded|c-1|{"case_id":"c-1","field":"decisions","mode":"append","value":{"class":"ops","outcome":"approve"}}"#,
    ];

    fn chain<'a>(parts: &[&[&'a str]]) -> Vec<&'a str> {
        parts.iter().flat_map(|s| s.iter().copied()).collect()
    }

    #[test]
    fn causal_positive_replay_debts_views_and_bound_resolution_parity() {
        let spec = t5a_spec();
        let lines = chain(&[
            BASE_SETUP,
            VALID_ASK,
            VALID_RESOLVE,
            &[
                r#"b-7|bound-limit-reached|c-1|{"case_id":"c-1","bound":{"kind":"shared","name":"exchanges"},"step":"ask","limit":1,"owner_role":"cos"}"#,
                r#"b-8|answer-recorded|c-1|{"case_id":"c-1","seat_id":"s-cos","role":"cos","shape":"bound-resolution","payload":{"_tag":"Hold","rationale":"closing"}}"#,
                r#"b-8|bound-resolved|c-1|{"case_id":"c-1","bound":{"kind":"shared","name":"exchanges"},"step":"ask","resolution":"hold","note":"closing"}"#,
            ],
        ]);
        let world = FakeStore::run(&spec, &lines).unwrap();
        let c1 = CaseId::new("c-1").unwrap();
        let cos = SeatId::new("s-cos").unwrap();
        assert_eq!(world.debts(&c1).len(), 2);
        assert_eq!(world.seat_debts(&cos).len(), 1);
        assert!(world.seat_view(&cos).unwrap().visible_cases().contains(&c1));

        let bad_bound = chain(&[
            BASE_SETUP,
            VALID_ASK,
            VALID_RESOLVE,
            &[
                r#"b-7|bound-limit-reached|c-1|{"case_id":"c-1","bound":{"kind":"shared","name":"exchanges"},"step":"ask","limit":1,"owner_role":"cos"}"#,
                r#"b-8|answer-recorded|c-1|{"case_id":"c-1","seat_id":"s-cos","role":"cos","shape":"bound-resolution","payload":{"_tag":"Hold","rationale":"closing"}}"#,
                r#"b-8|bound-resolved|c-1|{"case_id":"c-1","bound":{"kind":"shared","name":"exchanges"},"step":"ask","resolution":"hold","note":"tampered"}"#,
            ],
        ]);
        assert!(matches!(
            FakeStore::run(&spec, &bad_bound),
            Err(ReplayError::InvalidBound { .. })
        ));
    }

    #[test]
    fn causal_tamper_auth_and_data_rejected() {
        let spec = t5a_spec();
        let no_auth = chain(&[
            BASE_SETUP,
            VALID_ASK,
            &[VALID_RESOLVE[0], VALID_RESOLVE[2], VALID_RESOLVE[3]],
        ]);
        assert!(matches!(
            FakeStore::run(&spec, &no_auth),
            Err(ReplayError::UnjustifiedTransition { .. })
        ));

        let bad_auth = chain(&[
            BASE_SETUP,
            VALID_ASK,
            &[
                VALID_RESOLVE[0],
                r#"b-6|authorization-recorded|c-1|{"case_id":"c-1","class":"ops","by_seat":"s-own","by_role":"owner"}"#,
                VALID_RESOLVE[2],
                VALID_RESOLVE[3],
            ],
        ]);
        assert!(matches!(
            FakeStore::run(&spec, &bad_auth),
            Err(ReplayError::UnjustifiedAuthorization { .. })
        ));

        let bad_data = chain(&[
            BASE_SETUP,
            VALID_ASK,
            &[
                VALID_RESOLVE[0],
                VALID_RESOLVE[1],
                VALID_RESOLVE[2],
                r#"b-6|case-data-recorded|c-1|{"case_id":"c-1","field":"decisions","mode":"append","value":{"class":"ops","outcome":"reject"}}"#,
            ],
        ]);
        assert!(matches!(
            FakeStore::run(&spec, &bad_data),
            Err(ReplayError::UnjustifiedEffect { .. })
        ));
    }

    #[test]
    fn causal_tamper_message_provenance_and_dropped_effects_rejected() {
        let spec = t5a_spec();
        let bad_msg_payload = chain(&[
            BASE_SETUP,
            &[
                VALID_ASK[0],
                VALID_ASK[1],
                VALID_ASK[2],
                r#"b-5|message-recorded|c-1|{"case_id":"c-1","origin":{"kind":"step-effect","step":"ask"},"from_role":"cos","to_role":"owner","message_kind":"ask-brief","payload":{"msg":"spoof"},"rendered":"Ask: spoof"}"#,
            ],
        ]);
        assert!(matches!(
            FakeStore::run(&spec, &bad_msg_payload),
            Err(ReplayError::UnjustifiedEffect { .. })
        ));

        let bad_msg_role = chain(&[
            BASE_SETUP,
            &[
                VALID_ASK[0],
                VALID_ASK[1],
                VALID_ASK[2],
                r#"b-5|message-recorded|c-1|{"case_id":"c-1","origin":{"kind":"step-effect","step":"ask"},"from_role":"owner","to_role":"owner","message_kind":"ask-brief","payload":{"msg":"ok?"},"rendered":"Ask: ok?"}"#,
            ],
        ]);
        assert!(matches!(
            FakeStore::run(&spec, &bad_msg_role),
            Err(ReplayError::UnjustifiedEffect { .. })
        ));

        let bad_msg_step = chain(&[
            BASE_SETUP,
            &[
                VALID_ASK[0],
                VALID_ASK[1],
                VALID_ASK[2],
                r#"b-5|message-recorded|c-1|{"case_id":"c-1","origin":{"kind":"step-effect","step":"order"},"from_role":"cos","to_role":"owner","message_kind":"ask-brief","payload":{"msg":"ok?"},"rendered":"Ask: ok?"}"#,
            ],
        ]);
        assert!(matches!(
            FakeStore::run(&spec, &bad_msg_step),
            Err(ReplayError::UnjustifiedEffect { .. })
        ));

        let dropped_eff = chain(&[BASE_SETUP, &[VALID_ASK[0], VALID_ASK[1], VALID_ASK[2]]]);
        assert!(matches!(
            FakeStore::run(&spec, &dropped_eff),
            Err(ReplayError::IncompleteBatchPendingEffects { .. })
        ));
    }

    #[test]
    fn close_blocked_by_open_child_and_allowed_after_child_ended() {
        let spec = t5a_spec();
        let open_child = chain(&[
            BASE_SETUP,
            &[
                r#"b-5|answer-recorded|c-1|{"case_id":"c-1","seat_id":"s-cos","role":"cos","shape":"talk-ans","payload":{"_tag":"Order","project":"alpha"}}"#,
                r#"b-5|step-taken|c-1|{"case_id":"c-1","step":"order","from":"talking","to":"talking","visit":1}"#,
                r#"b-5|case-opened|c-2|{"case_id":"c-2","protocol":"child","parent":"c-1","for_role":"lead","scope":"alpha","origin":{"kind":"child-effect","parent_case_id":"c-1","parent_step":"order"},"data":{"project":"alpha"}}"#,
                r#"b-6|answer-recorded|c-1|{"case_id":"c-1","seat_id":"s-cos","role":"cos","shape":"talk-ans","payload":{"_tag":"Close"}}"#,
                r#"b-6|step-taken|c-1|{"case_id":"c-1","step":"begin-close","from":"talking","to":"closing","visit":2}"#,
            ],
        ]);
        let world = FakeStore::run(&spec, &open_child).unwrap();
        assert_eq!(
            world.cases()[&CaseId::new("c-1").unwrap()].state().as_str(),
            "closing"
        );

        let mut premature = open_child.clone();
        premature.push(r#"b-7|step-taken|c-1|{"case_id":"c-1","step":"finish","from":"closing","to":"closed","visit":3}"#);
        assert!(matches!(
            FakeStore::run(&spec, &premature),
            Err(ReplayError::UnjustifiedTransition { .. })
        ));

        let mut finish_all = open_child;
        finish_all.extend_from_slice(&[
            r#"b-7|seat-bound|-|{"seat_id":"s-lead","role":"lead","binding":{"kind":"scope","scope":"alpha"}}"#,
            r#"b-8|answer-recorded|c-2|{"case_id":"c-2","seat_id":"s-lead","role":"lead","shape":"child-ans","payload":{"_tag":"Done"}}"#,
            r#"b-8|step-taken|c-2|{"case_id":"c-2","step":"complete","from":"ordered","to":"closed","visit":1}"#,
            r#"b-8|case-closed|c-2|{"case_id":"c-2","state":"closed"}"#,
            r#"b-8|child-ended|c-1|{"parent_case_id":"c-1","child_case_id":"c-2","protocol":"child","outcome":"closed"}"#,
            r#"b-8|step-taken|c-1|{"case_id":"c-1","step":"finish","from":"closing","to":"closed","visit":3}"#,
            r#"b-8|case-closed|c-1|{"case_id":"c-1","state":"closed"}"#,
        ]);
        let closed = FakeStore::run(&spec, &finish_all).unwrap();
        assert_eq!(
            closed.cases()[&CaseId::new("c-1").unwrap()].phase(),
            CasePhase::Closed
        );
    }
}

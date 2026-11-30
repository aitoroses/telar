#[cfg(test)]
mod tests {
    include!("common/mod.rs");
    use telar_core::trail::{Entry, StoredEntry, StoredSpecArtifact, TrailStore};
    use telar_core::world::TimestampMs;

    use serde_json::{Value, json};
    use telar_core::case::{CasePhase, DebtSubject::State, Engine, EngineError, replay_from_store};
    use telar_core::protocol::{
        CaseId, CasesSpec, DataMap, InstallationSpec, JsonInteger, ProtocolName, RoleName,
        SpecProblem, SpecProblemKind, StateName, StoredInstallationSpec, ValidatorRegistry,
        parse_exact_json, parse_strict_json,
    };
    use telar_core::seat::{SeatBinding, SeatId};
    use telar_core::trail::{AnswerShape, Fact, StoredProvenance};
    use telar_core::world::{ManualClock, NoEvaluators};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"t8a-cb","governedBy":"ops","schemas":{"str":{"kind":"string","nonEmpty":true},"parent-data":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"reading-data":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"parent-ans":{"kind":"union","tag":"_tag","variants":{"StartRound":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"Reopen":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"LoopEscalation":{"kind":"struct","fields":{"note":{"schema":{"kind":"ref","schema":"str"}}}},"Ping":{"kind":"struct","fields":{}},"Merge":{"kind":"struct","fields":{}}}},"reading-ans":{"kind":"union","tag":"_tag","variants":{"Ready":{"kind":"struct","fields":{}},"Reopen":{"kind":"struct","fields":{}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"},"reader":{"view":"lineage"}},"checks":{},"actions":{},"messages":{},"root":"outcome","protocols":{"reading":{"states":["open","ready","reopen"],"start":"open","final":["ready","reopen"],"data":"reading-data","children":[],"steps":[{"name":"mark-ready","from":"open","to":"ready","needs":[{"kind":"answer","roles":["reader"],"shape":"reading-ans","variants":["Ready"]}],"then":[]},{"name":"mark-reopen","from":"open","to":"reopen","needs":[{"kind":"answer","roles":["reader"],"shape":"reading-ans","variants":["Reopen"]}],"then":[]}]},"outcome":{"states":["working","escalated","merged"],"start":"working","final":["escalated","merged"],"data":"parent-data","children":["reading"],"steps":[{"name":"start-round","from":"working","to":"working","bound":{"max":5,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"parent-ans","variants":["StartRound"]}],"then":[{"kind":"record-data","mode":"set","targetField":"head","fromAnswerField":"head"},{"kind":"open-child","protocol":"reading","forRole":"reader","dataMap":{"head":{"$answer":"head"}}},{"kind":"open-child","protocol":"reading","forRole":"reader","dataMap":{"head":{"$answer":"head"}}}]},{"name":"reopen","from":"working","to":"working","bound":{"max":2,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"parent-ans","variants":["Reopen"]}],"then":[{"kind":"record-data","mode":"set","targetField":"head","fromAnswerField":"head"}]},{"name":"loop-escalation","from":"working","to":"escalated","needs":[{"kind":"bound-reached","step":"reopen"},{"kind":"answer","roles":["lead"],"shape":"parent-ans","variants":["LoopEscalation"]}],"then":[]},{"name":"ping","from":"working","to":"working","bound":{"max":1,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"parent-ans","variants":["Ping"]}],"then":[]},{"name":"merge","from":"working","to":"merged","needs":[{"kind":"answer","roles":["lead"],"shape":"parent-ans","variants":["Merge"]},{"kind":"children","protocol":"reading","condition":"ended-in","state":"ready","where":{"childField":"head","parentField":"head"},"allowEmpty":false}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn admit_val(val: &Value) -> Result<InstallationSpec, Vec<SpecProblem>> {
        StoredInstallationSpec::from_json_str(&val.to_string())?.admit()
    }

    fn data(pairs: &[(&str, Value)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), parse_exact_json(&v.to_string()).unwrap()))
            .collect()
    }

    fn new_engine() -> (Eng, SeatId) {
        engine_for(SPEC)
    }

    fn engine_for(spec: &str) -> (Eng, SeatId) {
        let mut eng = Engine::new(
            InstallationSpec::from_json(spec).unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatBinding::All)
            .unwrap()
            .seat_id;
        (eng, lead)
    }

    fn open_outcome(eng: &mut Eng, head: &str) -> CaseId {
        eng.open_case(
            &ProtocolName::new("outcome").unwrap(),
            data(&[("head", json!(head))]),
        )
        .unwrap()
        .case_id
    }

    fn ans(
        eng: &mut Eng,
        cid: &CaseId,
        seat: &SeatId,
        pairs: &[(&str, Value)],
    ) -> Result<Vec<Entry>, EngineError> {
        eng.admit_answer(cid, seat, State, &data(pairs))
            .and_then(|admitted| eng.submit_answer(seat, admitted))
    }

    fn reopen(
        eng: &mut Eng,
        cid: &CaseId,
        lead: &SeatId,
        head: &str,
    ) -> Result<Vec<Entry>, EngineError> {
        ans(
            eng,
            cid,
            lead,
            &[("_tag", json!("Reopen")), ("head", json!(head))],
        )
    }

    fn finish_round(eng: &mut Eng, parent: &CaseId, lead: &SeatId, head: &str, tag: &str) {
        let entries = ans(
            eng,
            parent,
            lead,
            &[("_tag", json!("StartRound")), ("head", json!(head))],
        )
        .unwrap();
        let kids: Vec<CaseId> = entries
            .iter()
            .filter_map(|e| match e.fact() {
                Fact::CaseOpened { case_id, .. } => Some(case_id.clone()),
                Fact::SeatBound { .. }
                | Fact::SeatClosed { .. }
                | Fact::RoleAvailabilityChanged { .. }
                | Fact::AnswerRecorded { .. }
                | Fact::AuthorizationRecorded { .. }
                | Fact::MessageRecorded { .. }
                | Fact::CaseDataRecorded { .. }
                | Fact::BoundLimitReached { .. }
                | Fact::BoundResolved { .. }
                | Fact::CheckObserved { .. }
                | Fact::StepTaken { .. }
                | Fact::CaseClosed { .. }
                | Fact::CaseCancelled { .. }
                | Fact::ChildEnded { .. }
                | Fact::ExtensionObserved(_)
                | Fact::MessageDelivered(_)
                | Fact::MessageWithheld { .. }
                | Fact::ClockAdvanced { .. }
                | Fact::MessageRead { .. }
                | Fact::MessageAcked { .. }
                | Fact::AckMissed { .. }
                | Fact::AckMissOpenRefused { .. }
                | Fact::ActionRequested { .. }
                | Fact::ActionCompleted { .. } => None,
            })
            .collect();
        assert_eq!(kids.len(), 2);
        for cid in kids {
            let seat = eng
                .bind_seat(
                    RoleName::new("reader").unwrap(),
                    SeatBinding::Case {
                        case_id: cid.clone(),
                    },
                )
                .unwrap()
                .seat_id;
            ans(eng, &cid, &seat, &[("_tag", json!(tag))]).unwrap();
        }
    }

    fn assert_bad_path(mutator: impl FnOnce(&mut Value), want: &str) {
        let mut s = parse_strict_json(SPEC).unwrap();
        mutator(&mut s);
        let errs = admit_val(&s).unwrap_err();
        assert!(
            errs.iter().any(|e| e.path == want),
            "want {want}, got {errs:?}"
        );
    }

    #[test]
    fn children_where_counts_only_matching_head() {
        let (mut eng, lead) = new_engine();
        let parent = open_outcome(&mut eng, "a");
        finish_round(&mut eng, &parent, &lead, "a", "Reopen");
        finish_round(&mut eng, &parent, &lead, "b", "Ready");
        reopen(&mut eng, &parent, &lead, "a").unwrap();
        assert!(matches!(
            ans(&mut eng, &parent, &lead, &[("_tag", json!("Merge"))]),
            Err(EngineError::UnsatisfiedNeed { .. })
        ));
        reopen(&mut eng, &parent, &lead, "b").unwrap();
        ans(&mut eng, &parent, &lead, &[("_tag", json!("Merge"))]).unwrap();
        assert_eq!(eng.snapshot(&parent).unwrap().phase(), CasePhase::Closed);
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases()[&parent].phase(), CasePhase::Closed);
    }

    #[test]
    fn ended_in_refuses_non_final_state_at_admission() {
        assert_bad_path(
            |s| s["protocols"]["outcome"]["steps"][4]["needs"][1]["state"] = json!("open"),
            "protocols.outcome.steps[4].needs[1].state",
        );
        assert_bad_path(
            |s| {
                s["protocols"]["outcome"]["steps"][4]["needs"][1]["where"]["childField"] =
                    json!("missing");
            },
            "protocols.outcome.steps[4].needs[1].where.childField",
        );
        assert_bad_path(
            |s| {
                s["protocols"]["outcome"]["steps"][4]["needs"][1]["where"]["parentField"] =
                    json!("missing");
            },
            "protocols.outcome.steps[4].needs[1].where.parentField",
        );
        let mut bad_role = parse_strict_json(SPEC).unwrap();
        bad_role["protocols"]["outcome"]["steps"][2]["needs"][1]["roles"] = json!(["reader"]);
        let errs = admit_val(&bad_role).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.kind == SpecProblemKind::SchemaViolation)
        );
    }

    #[test]
    fn bound_reached_step_absent_from_debt_until_limit() {
        let (mut eng, lead) = new_engine();
        let cid = open_outcome(&mut eng, "h0");
        let has_esc = |e: &Eng| {
            e.debts(&cid).iter().any(|d| {
                d.variants()
                    .as_ref()
                    .is_some_and(|vs| vs.iter().any(|v| v == "LoopEscalation"))
            })
        };
        assert!(!has_esc(&eng));
        for h in ["h1", "h2"] {
            reopen(&mut eng, &cid, &lead, h).unwrap();
            assert!(!has_esc(&eng));
        }
        let early = ans(
            &mut eng,
            &cid,
            &lead,
            &[("_tag", json!("LoopEscalation")), ("note", json!("early"))],
        );
        assert!(matches!(early, Err(EngineError::UnsatisfiedNeed { .. })));
    }

    #[test]
    fn linked_bound_at_limit_owes_its_step_not_bound_resolution() {
        let (mut eng, lead) = new_engine();
        let cid = open_outcome(&mut eng, "h0");
        for h in ["h1", "h2"] {
            reopen(&mut eng, &cid, &lead, h).unwrap();
        }
        let third = reopen(&mut eng, &cid, &lead, "h3").unwrap_err();
        assert!(
            matches!(third, EngineError::BoundReached { ref entries, .. } if entries.len() == 1)
        );
        let fourth = reopen(&mut eng, &cid, &lead, "h4").unwrap_err();
        assert!(
            matches!(fourth, EngineError::BoundReached { ref entries, .. } if entries.is_empty())
        );
        assert_eq!(
            eng.store()
                .read_all()
                .unwrap()
                .iter()
                .filter(|e| e.kind == "bound-limit-reached")
                .count(),
            1
        );
        let live_debts = eng.debts(&cid);
        assert_eq!(live_debts.len(), 1);
        assert!(!live_debts[0].shape().is_bound_resolution());
        let vars = live_debts[0].variants().unwrap();
        assert!(vars.iter().any(|v| v == "LoopEscalation") && !vars.iter().any(|v| v == "Reopen"));
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.debts(&cid), live_debts.as_slice());
        ans(
            &mut eng,
            &cid,
            &lead,
            &[("_tag", json!("LoopEscalation")), ("note", json!("stuck"))],
        )
        .unwrap();
        assert_eq!(
            eng.snapshot(&cid).unwrap().state(),
            &StateName::new("escalated").unwrap()
        );
        let unlinked = open_outcome(&mut eng, "u0");
        ans(&mut eng, &unlinked, &lead, &[("_tag", json!("Ping"))]).unwrap();
        let over = ans(&mut eng, &unlinked, &lead, &[("_tag", json!("Ping"))]);
        assert!(matches!(over, Err(EngineError::BoundReached { .. })));
        assert_eq!(
            eng.debts(&unlinked)[0].shape(),
            &AnswerShape::bound_resolution()
        );
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
    }

    #[test]
    fn bound_reached_remedy_cannot_spend_the_bound_it_resolves() {
        assert_bad_path(
            |s| {
                let o = &mut s["protocols"]["outcome"];
                o["bounds"] = json!({ "tries": { "max": 2, "onLimit": "lead" } });
                o["steps"][1]["bound"] = json!({ "ref": "tries" });
                o["steps"][2]["bound"] = json!({ "ref": "tries" });
            },
            "protocols.outcome.steps[2].needs[0]",
        );
    }

    #[test]
    fn linked_bound_debt_offers_an_owner_answer_nested_in_any() {
        let mut spec = parse_strict_json(SPEC).unwrap();
        spec["protocols"]["outcome"]["steps"][2]["needs"][1] = json!({ "kind": "any", "of": [
            { "kind": "answer", "roles": ["lead"], "shape": "parent-ans", "variants": ["LoopEscalation"] },
            { "kind": "answer", "roles": ["reader"], "shape": "parent-ans", "variants": ["LoopEscalation"] }
        ] });
        let (mut eng, lead) = engine_for(&spec.to_string());
        let cid = open_outcome(&mut eng, "h0");
        for h in ["h1", "h2"] {
            reopen(&mut eng, &cid, &lead, h).unwrap();
        }
        reopen(&mut eng, &cid, &lead, "h3").unwrap_err();
        let lead_debt = eng
            .debts(&cid)
            .into_iter()
            .find(|d| d.role().as_str() == "lead")
            .unwrap();
        assert!(
            lead_debt
                .variants()
                .unwrap()
                .iter()
                .any(|v| v == "LoopEscalation")
        );
    }

    fn fixture_store(raw: &str) -> MemoryTrailStore {
        let v: Value = serde_json::from_str(raw).unwrap();
        let text = |e: &Value, k: &str| e[k].as_str().unwrap().to_owned();
        let int = |n: &Value| {
            JsonInteger::from_exact(&parse_exact_json(&n.to_string()).unwrap())
                .unwrap()
                .as_i64()
        };
        MemoryTrailStore::from_parts(
            v["artifacts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| StoredSpecArtifact {
                    cases_hash: text(a, "cases_hash"),
                    canonical_json: text(a, "canonical_json"),
                    stored_at_ms: int(&a["stored_at_ms"]),
                })
                .collect(),
            v["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| StoredEntry {
                    seq: u64::try_from(int(&e["seq"])).ok(),
                    batch_id: text(e, "batch_id"),
                    id: text(e, "id"),
                    at_ms: int(&e["at_ms"]),
                    spec_version: text(e, "spec_version"),
                    case_id: e["case_id"].as_str().map(str::to_owned),
                    provenance: StoredProvenance {
                        source: text(&e["provenance"], "source"),
                        r#ref: e["provenance"]["ref"].as_str().map(str::to_owned),
                        method: text(&e["provenance"], "method"),
                    },
                    kind: text(e, "kind"),
                    payload: parse_exact_json(&e["payload"].to_string()).unwrap(),
                })
                .collect(),
        )
    }

    #[test]
    fn pre_t8a_trail_with_bound_reached_step_replays_as_written() {
        let store = fixture_store(include_str!("fixtures/t8a-pre-legacy-bound-trail.json"));
        let replayed = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        for cid in ["c-000001", "c-000002"] {
            let snap = &replayed.cases()[&CaseId::new(cid).unwrap()];
            assert_eq!(snap.phase(), CasePhase::Closed);
            assert_eq!(snap.state(), &StateName::new("escalated").unwrap());
        }
    }

    #[test]
    fn pre_t8a_trail_whose_remedy_spends_its_bound_still_admits_and_replays() {
        let store = fixture_store(include_str!(
            "fixtures/t8a-pre-legacy-shared-bound-trail.json"
        ));
        let pinned =
            CasesSpec::from_canonical_json(&store.read_spec_artifacts().unwrap()[0].canonical_json)
                .unwrap();
        let mut fresh = parse_strict_json(pinned.canonical_cases_json()).unwrap();
        fresh["roster"] = json!({ "seating": {}, "caps": {}, "grants": {} });
        let errs = admit_val(&fresh).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.path == "protocols.outcome.steps[2].needs[0]")
        );
        let replayed = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        let cid = CaseId::new("c-000001").unwrap();
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Open);
        let debts = replayed.debts(&cid);
        assert_eq!(debts.len(), 1);
        assert!(!debts[0].shape().is_bound_resolution());
    }

    #[test]
    fn limit_outside_the_remedy_state_keeps_a_payable_bound_resolution() {
        let mut spec = parse_strict_json(SPEC).unwrap();
        let o = &mut spec["protocols"]["outcome"];
        o["states"] = json!(["working", "escalated", "merged", "running"]);
        o["steps"][1]["from"] = json!("running");
        o["steps"][1]["to"] = json!("running");
        o["steps"][3]["to"] = json!("running");
        o["steps"][4]["from"] = json!("running");
        let (mut eng, lead) = engine_for(&spec.to_string());
        let cid = open_outcome(&mut eng, "h0");
        ans(&mut eng, &cid, &lead, &[("_tag", json!("Ping"))]).unwrap();
        for h in ["h1", "h2"] {
            reopen(&mut eng, &cid, &lead, h).unwrap();
        }
        reopen(&mut eng, &cid, &lead, "h3").unwrap_err();
        assert_eq!(eng.debts(&cid)[0].shape(), &AnswerShape::bound_resolution());
        let hold = [("_tag", json!("Hold")), ("rationale", json!("stuck"))];
        ans(&mut eng, &cid, &lead, &hold).unwrap();
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
    }

    #[test]
    fn every_pre_t8a_fixture_admits_as_a_pinned_artifact_and_replays() {
        for raw in [
            include_str!("fixtures/t8a-pre-legacy-bound-trail.json"),
            include_str!("fixtures/t8a-pre-legacy-shared-bound-trail.json"),
            include_str!("fixtures/t8a-pre-legacy-nonowner-trail.json"),
        ] {
            let store = fixture_store(raw);
            CasesSpec::from_canonical_json(&store.read_spec_artifacts().unwrap()[0].canonical_json)
                .unwrap();
            replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        }
        let store = fixture_store(include_str!("fixtures/t8a-pre-legacy-nonowner-trail.json"));
        let pinned =
            CasesSpec::from_canonical_json(&store.read_spec_artifacts().unwrap()[0].canonical_json)
                .unwrap();
        let mut fresh = parse_strict_json(pinned.canonical_cases_json()).unwrap();
        fresh["roster"] = json!({ "seating": {}, "caps": {}, "grants": {} });
        let errs = admit_val(&fresh).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.path == "protocols.outcome.steps[2].needs[0]")
        );
    }

    #[test]
    fn pre_t6a_message_trail_replays_as_it_did() {
        let store = fixture_store(include_str!("fixtures/t6a-pre-delivery-message-trail.json"));
        let replayed = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.entries().len(), 4);
        let cid = CaseId::new("c-000001").unwrap();
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Open);
    }
}

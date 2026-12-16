#[cfg(test)]
mod tests {
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{Entry, StoredEntry, StoredSpecArtifact, TrailStore};
    use telar_core::world::TimestampMs;

    use serde_json::{Value, json};
    use telar_core::case::{
        Admission, BoundUsage, Candidate, CaseMove, CasePhase, DebtSubject::State, Engine,
        EngineError, ReplayError, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CasesSpec, DataMap, InstallationSpec, JsonInteger, ProtocolName, RoleName,
        SpecProblem, SpecProblemKind, StateName, StoredInstallationSpec, ValidatorRegistry,
        parse_exact_json, parse_strict_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{AnswerShape, Fact, StoredProvenance};
    use telar_core::world::{ManualClock, NoEvaluators};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"t8a-cb","schemas":{"str":{"kind":"string","nonEmpty":true},"parent-data":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"reading-data":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"parent-ans":{"kind":"union","tag":"_tag","variants":{"StartRound":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"Reopen":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"LoopEscalation":{"kind":"struct","fields":{"note":{"schema":{"kind":"ref","schema":"str"}}}},"Ping":{"kind":"struct","fields":{}},"Merge":{"kind":"struct","fields":{}}}},"reading-ans":{"kind":"union","tag":"_tag","variants":{"Ready":{"kind":"struct","fields":{}},"Reopen":{"kind":"struct","fields":{}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"},"reader":{"view":"lineage"}},"checks":{},"actions":{},"messages":{},"root":"outcome","protocols":{"reading":{"states":["open","ready","reopen"],"start":"open","final":["ready","reopen"],"data":"reading-data","children":[],"steps":[{"name":"mark-ready","from":"open","to":"ready","needs":[{"kind":"answer","roles":["reader"],"shape":"reading-ans","variants":["Ready"]}],"then":[]},{"name":"mark-reopen","from":"open","to":"reopen","needs":[{"kind":"answer","roles":["reader"],"shape":"reading-ans","variants":["Reopen"]}],"then":[]}]},"outcome":{"states":["working","escalated","merged"],"start":"working","final":["escalated","merged"],"data":"parent-data","children":["reading"],"steps":[{"name":"start-round","from":"working","to":"working","bound":{"max":5,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"parent-ans","variants":["StartRound"]}],"then":[{"kind":"record-data","mode":"set","targetField":"head","fromAnswerField":"head"},{"kind":"open-child","protocol":"reading","forRole":"reader","dataMap":{"head":{"$answer":"head"}}},{"kind":"open-child","protocol":"reading","forRole":"reader","dataMap":{"head":{"$answer":"head"}}}]},{"name":"reopen","from":"working","to":"working","bound":{"max":2,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"parent-ans","variants":["Reopen"]}],"then":[{"kind":"record-data","mode":"set","targetField":"head","fromAnswerField":"head"}]},{"name":"loop-escalation","from":"working","to":"escalated","needs":[{"kind":"bound-reached","step":"reopen"},{"kind":"answer","roles":["lead"],"shape":"parent-ans","variants":["LoopEscalation"]}],"then":[]},{"name":"ping","from":"working","to":"working","bound":{"max":1,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"parent-ans","variants":["Ping"]}],"then":[]},{"name":"merge","from":"working","to":"merged","needs":[{"kind":"answer","roles":["lead"],"shape":"parent-ans","variants":["Merge"]},{"kind":"children","protocol":"reading","condition":"ended-in","state":"ready","where":{"childField":"head","parentField":"head"},"allowEmpty":false}],"then":[]}]}},"roster":{"seating":{},"bindings":{"lead":{"by":"all"}},"caps":{},"grants":{}}}"#;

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

    fn engine_from_spec(spec: InstallationSpec) -> (Eng, SeatId) {
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        (eng, lead)
    }

    fn engine_for(spec: &str) -> (Eng, SeatId) {
        engine_from_spec(InstallationSpec::from_json(spec).unwrap())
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
            .filter_map(|e| {
                if let Fact::CaseOpened { case_id, .. } = e.fact() {
                    Some(case_id.clone())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(kids.len(), 2);
        for cid in kids {
            let seat = eng
                .bind_seat(
                    RoleName::new("reader").unwrap(),
                    SeatKey::Case {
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
        let esc = |note: &str| [("_tag", json!("LoopEscalation")), ("note", json!(note))];
        assert!(!has_variant(&eng, &cid, "LoopEscalation"));
        assert!(matches!(
            ans(&mut eng, &cid, &lead, &esc("early0")),
            Err(EngineError::UnsatisfiedNeed { .. })
        ));
        reopen(&mut eng, &cid, &lead, "h1").unwrap();
        assert!(!has_variant(&eng, &cid, "LoopEscalation"));
        assert!(matches!(
            ans(&mut eng, &cid, &lead, &esc("early1")),
            Err(EngineError::UnsatisfiedNeed { .. })
        ));
        reopen(&mut eng, &cid, &lead, "h2").unwrap();
        assert!(has_variant(&eng, &cid, "LoopEscalation"));
        ans(&mut eng, &cid, &lead, &esc("at-limit")).unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().phase(), CasePhase::Closed);
        assert_eq!(
            eng.snapshot(&cid).unwrap().state(),
            &StateName::new("escalated").unwrap()
        );
        let hits = (eng.store().read_all().unwrap().iter())
            .filter(|e| e.kind == "bound-limit-reached")
            .count();
        assert_eq!(hits, 0);
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Closed);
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
        let store = fixture_store(include_str!("../fixtures/t8a-pre-legacy-bound-trail.json"));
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
            "../fixtures/t8a-pre-legacy-shared-bound-trail.json"
        ));
        let pinned =
            CasesSpec::from_canonical_json(&store.read_spec_artifacts().unwrap()[0].canonical_json)
                .unwrap();
        let mut fresh = parse_strict_json(pinned.canonical_cases_json()).unwrap();
        fresh.as_object_mut().unwrap().remove("governedBy");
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
            include_str!("../fixtures/t8a-pre-legacy-bound-trail.json"),
            include_str!("../fixtures/t8a-pre-legacy-shared-bound-trail.json"),
            include_str!("../fixtures/t8a-pre-legacy-nonowner-trail.json"),
        ] {
            let store = fixture_store(raw);
            CasesSpec::from_canonical_json(&store.read_spec_artifacts().unwrap()[0].canonical_json)
                .unwrap();
            replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        }
        let store = fixture_store(include_str!(
            "../fixtures/t8a-pre-legacy-nonowner-trail.json"
        ));
        let pinned =
            CasesSpec::from_canonical_json(&store.read_spec_artifacts().unwrap()[0].canonical_json)
                .unwrap();
        let mut fresh = parse_strict_json(pinned.canonical_cases_json()).unwrap();
        fresh.as_object_mut().unwrap().remove("governedBy");
        fresh["roster"] = json!({ "seating": {}, "caps": {}, "grants": {} });
        let errs = admit_val(&fresh).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.path == "protocols.outcome.steps[2].needs[0]")
        );
    }

    fn has_variant(eng: &Eng, cid: &CaseId, variant: &str) -> bool {
        eng.debts(cid).iter().any(|d| {
            d.variants()
                .is_some_and(|vs| vs.iter().any(|v| v == variant))
        })
    }

    fn spec_with_reopen_max(max: u64, note_field: Option<&str>) -> InstallationSpec {
        let mut val = parse_strict_json(SPEC).unwrap();
        val["protocols"]["outcome"]["steps"][1]["bound"]["max"] = json!(max);
        if let Some(name) = note_field {
            val["schemas"]["parent-data"]["fields"][name] = json!({
                "schema": { "kind": "ref", "schema": "str" },
                "optional": true
            });
        }
        admit_val(&val).unwrap()
    }

    fn adopt_and_move(eng: &mut Eng, cid: &CaseId, next: InstallationSpec) {
        eng.adopt_spec(next, None).unwrap();
        eng.move_cases(&[CaseMove::plain(cid.clone())]).unwrap();
    }

    fn two_bound_spec(reopen_max: u64, mode: &str) -> InstallationSpec {
        let mut steps = vec![
            json!({"name": "reopen", "from": "working", "to": "working", "bound": {"max": reopen_max, "onLimit": "lead"}, "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans", "variants": ["Reopen"]}], "then": []}),
            json!({"name": "retry", "from": "working", "to": "working", "bound": {"max": 1, "onLimit": "lead"}, "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans", "variants": ["Retry"]}], "then": []}),
        ];
        match mode {
            "and" => {
                steps.push(json!({"name": "esc-reopen", "from": "working", "to": "escalated", "needs": [{"kind": "bound-reached", "step": "reopen"}, {"kind": "answer", "roles": ["lead"], "shape": "ans", "variants": ["EscReopen"]}], "then": []}));
                steps.push(json!({"name": "both", "from": "working", "to": "escalated", "needs": [{"kind": "bound-reached", "step": "reopen"}, {"kind": "bound-reached", "step": "retry"}, {"kind": "answer", "roles": ["lead"], "shape": "ans", "variants": ["Both"]}], "then": []}));
            }
            "any" => {
                steps.push(json!({"name": "esc-any", "from": "working", "to": "escalated", "needs": [{"kind": "any", "of": [{"kind": "bound-reached", "step": "reopen"}, {"kind": "bound-reached", "step": "retry"}]}, {"kind": "answer", "roles": ["lead"], "shape": "ans", "variants": ["EscAny"]}], "then": []}));
            }
            other => panic!("unexpected mode {other}"),
        }
        let unit = json!({"kind": "struct", "fields": {}});
        let raw = json!({
            "format": "telar.spec/1", "name": "t8a-two-bound",
            "schemas": {
                "empty": unit,
                "ans": {"kind": "union", "tag": "_tag", "variants": {
                    "Reopen": unit, "Retry": unit, "EscReopen": unit, "Both": unit, "EscAny": unit
                }}
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "outcome",
            "protocols": {"outcome": {
                "states": ["working", "escalated"], "start": "working", "final": ["escalated"],
                "data": "empty", "children": [], "steps": steps
            }},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        admit_val(&raw).unwrap()
    }

    fn open_empty(spec: InstallationSpec) -> (Eng, SeatId, CaseId) {
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let cid = eng
            .open_case(&ProtocolName::new("outcome").unwrap(), data(&[]))
            .unwrap()
            .case_id;
        (eng, lead, cid)
    }

    #[test]
    fn direct_loop_escalation_across_spec_move_and_after_limit_lowered() {
        let (mut eng, lead) = new_engine();
        let moved_at_limit = open_outcome(&mut eng, "h0");
        reopen(&mut eng, &moved_at_limit, &lead, "h1").unwrap();
        reopen(&mut eng, &moved_at_limit, &lead, "h2").unwrap();
        adopt_and_move(
            &mut eng,
            &moved_at_limit,
            spec_with_reopen_max(2, Some("v2")),
        );
        assert!(has_variant(&eng, &moved_at_limit, "LoopEscalation"));
        ans(
            &mut eng,
            &moved_at_limit,
            &lead,
            &[("_tag", json!("LoopEscalation")), ("note", json!("moved"))],
        )
        .unwrap();
        assert_eq!(
            eng.snapshot(&moved_at_limit).unwrap().phase(),
            CasePhase::Closed
        );
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();

        let (mut eng2, lead2) = engine_from_spec(spec_with_reopen_max(3, None));
        let lowered = open_outcome(&mut eng2, "l0");
        reopen(&mut eng2, &lowered, &lead2, "l1").unwrap();
        reopen(&mut eng2, &lowered, &lead2, "l2").unwrap();
        assert!(!has_variant(&eng2, &lowered, "LoopEscalation"));
        adopt_and_move(
            &mut eng2,
            &lowered,
            spec_with_reopen_max(1, Some("lowered")),
        );
        assert!(has_variant(&eng2, &lowered, "LoopEscalation"));
        ans(
            &mut eng2,
            &lowered,
            &lead2,
            &[
                ("_tag", json!("LoopEscalation")),
                ("note", json!("lowered")),
            ],
        )
        .unwrap();
        assert_eq!(eng2.snapshot(&lowered).unwrap().phase(), CasePhase::Closed);
        replay_from_store(eng2.store(), &ValidatorRegistry::new()).unwrap();
    }

    #[test]
    fn live_bounded_step_hit_after_limit_lowered_records_fact_and_replays() {
        let (mut eng, lead) = engine_from_spec(spec_with_reopen_max(3, None));
        let cid = open_outcome(&mut eng, "h0");
        reopen(&mut eng, &cid, &lead, "h1").unwrap();
        reopen(&mut eng, &cid, &lead, "h2").unwrap();
        let usage = |eng: &Eng| {
            eng.next_steps(&cid)
                .into_iter()
                .find(|s| s.step.as_str() == "reopen")
                .unwrap()
                .bound
        };
        assert_eq!(usage(&eng), None);
        adopt_and_move(&mut eng, &cid, spec_with_reopen_max(1, Some("lowered")));
        assert_eq!(usage(&eng), Some(BoundUsage { used: 2, limit: 1 }));

        let hit = reopen(&mut eng, &cid, &lead, "h3").unwrap_err();
        assert!(
            matches!(hit, EngineError::BoundReached { ref entries, limit, .. } if entries.len() == 1 && limit.get() == 1)
        );
        assert!(!has_variant(&eng, &cid, "Reopen"));
        assert!(has_variant(&eng, &cid, "LoopEscalation"));
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.debts(&cid), eng.debts(&cid).as_slice());

        ans(
            &mut eng,
            &cid,
            &lead,
            &[
                ("_tag", json!("LoopEscalation")),
                ("note", json!("after-hit")),
            ],
        )
        .unwrap();
        let after = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(after.cases()[&cid].phase(), CasePhase::Closed);
    }

    #[test]
    fn forged_bound_limit_reached_below_effective_limit_still_fails_replay() {
        let (mut eng, lead) = engine_from_spec(spec_with_reopen_max(3, None));
        let cid = open_outcome(&mut eng, "h0");
        reopen(&mut eng, &cid, &lead, "h1").unwrap();
        let entries = eng.store().read_all().unwrap();
        let last = entries.last().unwrap().clone();
        let mut forged = entries;
        forged.push(StoredEntry {
            seq: Some(last.seq.unwrap() + 1),
            batch_id: String::from("b-forged"),
            id: String::from("f-forged"),
            at_ms: last.at_ms,
            spec_version: last.spec_version,
            case_id: Some(cid.as_str().to_owned()),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("bound-limit"),
            },
            kind: String::from("bound-limit-reached"),
            payload: parse_exact_json(
                &json!({
                    "case_id": cid.as_str(),
                    "bound": { "kind": "inline", "step": "reopen" },
                    "step": "reopen",
                    "limit": 3,
                    "owner_role": "lead"
                })
                .to_string(),
            )
            .unwrap(),
        });
        let store =
            MemoryTrailStore::from_parts(eng.store().read_spec_artifacts().unwrap(), forged);
        let err = replay_from_store(&store, &ValidatorRegistry::new()).unwrap_err();
        assert!(matches!(err, ReplayError::InvalidBound { .. }), "{err:?}");
    }

    #[test]
    fn unlinked_bound_keeps_hold_or_abort_guard_without_premature_debt() {
        let (mut eng, lead) = new_engine();
        let cid = open_outcome(&mut eng, "u0");
        ans(&mut eng, &cid, &lead, &[("_tag", json!("Ping"))]).unwrap();
        assert!(!eng.debts(&cid)[0].shape().is_bound_resolution());
        assert!(has_variant(&eng, &cid, "Ping"));

        let hit = ans(&mut eng, &cid, &lead, &[("_tag", json!("Ping"))]).unwrap_err();
        assert!(matches!(hit, EngineError::BoundReached { ref entries, .. } if entries.len() == 1));
        assert_eq!(eng.debts(&cid)[0].shape(), &AnswerShape::bound_resolution());

        let hold = [("_tag", json!("Hold")), ("rationale", json!("unlinked"))];
        ans(&mut eng, &cid, &lead, &hold).unwrap();
        assert!(!has_variant(&eng, &cid, "Ping"));
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.debts(&cid), eng.debts(&cid).as_slice());
    }

    #[test]
    fn legacy_one_bound_hit_then_limit_raised_replays_as_on_3_3_0() {
        let (mut eng, lead) = engine_from_spec(spec_with_reopen_max(1, None));
        let cid = open_outcome(&mut eng, "h0");
        reopen(&mut eng, &cid, &lead, "h1").unwrap();
        let hit = reopen(&mut eng, &cid, &lead, "h2").unwrap_err();
        assert!(matches!(hit, EngineError::BoundReached { ref entries, .. } if entries.len() == 1));
        assert!(has_variant(&eng, &cid, "LoopEscalation"));

        adopt_and_move(&mut eng, &cid, spec_with_reopen_max(3, Some("raised")));
        assert!(has_variant(&eng, &cid, "LoopEscalation"));
        assert!(has_variant(&eng, &cid, "Reopen"));
        let mid = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(mid.debts(&cid), eng.debts(&cid).as_slice());

        ans(
            &mut eng,
            &cid,
            &lead,
            &[("_tag", json!("LoopEscalation")), ("note", json!("kept"))],
        )
        .unwrap();
        let end = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(end.cases()[&cid].phase(), CasePhase::Closed);
    }

    #[test]
    fn legacy_two_bound_hit_limit_raised_retry_hit_both_replays_as_on_3_3_0() {
        let (mut eng, lead, cid) = open_empty(two_bound_spec(1, "and"));
        ans(&mut eng, &cid, &lead, &[("_tag", json!("Reopen"))]).unwrap();
        let r_hit = ans(&mut eng, &cid, &lead, &[("_tag", json!("Reopen"))]).unwrap_err();
        assert!(
            matches!(r_hit, EngineError::BoundReached { ref entries, .. } if entries.len() == 1)
        );

        adopt_and_move(&mut eng, &cid, two_bound_spec(3, "and"));
        ans(&mut eng, &cid, &lead, &[("_tag", json!("Retry"))]).unwrap();
        let t_hit = ans(&mut eng, &cid, &lead, &[("_tag", json!("Retry"))]).unwrap_err();
        assert!(
            matches!(t_hit, EngineError::BoundReached { ref entries, .. } if entries.len() == 1)
        );

        let live_prefix = eng.debts(&cid);
        assert_eq!(live_prefix.len(), 1);
        assert!(!live_prefix[0].shape().is_bound_resolution());
        assert!(has_variant(&eng, &cid, "Both"));
        let replayed_prefix = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed_prefix.debts(&cid), live_prefix.as_slice());

        ans(&mut eng, &cid, &lead, &[("_tag", json!("Both"))]).unwrap();
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Closed);
    }

    #[test]
    fn legacy_any_reopen_retry_remedy_trail_replays_hold_as_on_3_3_0() {
        let (mut eng, lead, cid) = open_empty(two_bound_spec(1, "any"));
        ans(&mut eng, &cid, &lead, &[("_tag", json!("Reopen"))]).unwrap();
        let r_hit = ans(&mut eng, &cid, &lead, &[("_tag", json!("Reopen"))]).unwrap_err();
        assert!(
            matches!(r_hit, EngineError::BoundReached { ref entries, .. } if entries.len() == 1)
        );
        assert!(!eng.debts(&cid)[0].shape().is_bound_resolution());

        adopt_and_move(&mut eng, &cid, two_bound_spec(3, "any"));
        ans(&mut eng, &cid, &lead, &[("_tag", json!("Retry"))]).unwrap();
        let t_hit = ans(&mut eng, &cid, &lead, &[("_tag", json!("Retry"))]).unwrap_err();
        assert!(
            matches!(t_hit, EngineError::BoundReached { ref entries, .. } if entries.len() == 1)
        );

        assert_eq!(eng.debts(&cid)[0].shape(), &AnswerShape::bound_resolution());
        let hold = [("_tag", json!("Hold")), ("rationale", json!("any-remedy"))];
        ans(&mut eng, &cid, &lead, &hold).unwrap();
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.debts(&cid), eng.debts(&cid).as_slice());
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Open);
    }

    #[test]
    fn v3_3_0_trail_with_any_bound_reached_or_answer_replays_open_and_accepts_escalation() {
        let store = fixture_store(include_str!(
            "../fixtures/v3_3_0-any-bound-or-answer-trail.json"
        ));
        let replayed = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        let cid = CaseId::new("c-000001").unwrap();
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Open);
        assert_eq!(
            replayed.cases()[&cid].state(),
            &StateName::new("working").unwrap()
        );

        let mut spec = parse_strict_json(SPEC).unwrap();
        spec["protocols"]["outcome"]["steps"][2]["needs"] = json!([{
            "kind": "any",
            "of": [
                { "kind": "bound-reached", "step": "reopen" },
                { "kind": "answer", "roles": ["lead"], "shape": "parent-ans", "variants": ["LoopEscalation"] }
            ]
        }]);
        let (mut eng, lead) = engine_for(&spec.to_string());
        let live_cid = open_outcome(&mut eng, "h0");
        reopen(&mut eng, &live_cid, &lead, "h1").unwrap();
        reopen(&mut eng, &live_cid, &lead, "h2").unwrap();
        assert_eq!(eng.snapshot(&live_cid).unwrap().phase(), CasePhase::Open);
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();

        ans(
            &mut eng,
            &live_cid,
            &lead,
            &[
                ("_tag", json!("LoopEscalation")),
                ("note", json!("answer-any")),
            ],
        )
        .unwrap();
        assert_eq!(eng.snapshot(&live_cid).unwrap().phase(), CasePhase::Closed);
        assert_eq!(
            eng.snapshot(&live_cid).unwrap().state(),
            &StateName::new("escalated").unwrap()
        );
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
    }

    #[test]
    fn v3_3_0_trail_with_any_auth_shortcircuit_replays_and_submits_cleanly() {
        let store = fixture_store(include_str!(
            "../fixtures/v3_3_0-any-auth-shortcircuit-trail.json"
        ));
        let replayed = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        let cid = CaseId::new("c-000001").unwrap();
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Closed);
        assert_eq!(
            replayed.cases()[&cid].state(),
            &StateName::new("escalated").unwrap()
        );

        let mut spec = parse_strict_json(SPEC).unwrap();
        spec["classes"]["other"] = spec["classes"]["ops"].clone();
        spec["protocols"]["outcome"]["steps"]
            .as_array_mut()
            .unwrap()
            .retain(|s| s["name"] != "ping");
        spec["protocols"]["outcome"]["steps"][2]["needs"] = json!([
            {
                "kind": "any",
                "of": [
                    { "kind": "children", "protocol": "reading", "condition": "ended-in", "state": "ready", "where": { "childField": "head", "parentField": "head" }, "allowEmpty": true },
                    { "kind": "any", "of": [
                        { "kind": "authorization", "class": "other" },
                        { "kind": "answer", "roles": ["lead"], "shape": "parent-ans", "variants": ["Ping"] }
                    ] }
                ]
            },
            { "kind": "answer", "roles": ["lead"], "shape": "parent-ans", "variants": ["LoopEscalation"] },
            { "kind": "authorization", "class": "ops" }
        ]);
        let (mut eng, lead) = engine_for(&spec.to_string());
        let live_cid = open_outcome(&mut eng, "h0");
        ans(
            &mut eng,
            &live_cid,
            &lead,
            &[("_tag", json!("LoopEscalation")), ("note", json!("ops-ok"))],
        )
        .unwrap();
        assert_eq!(eng.snapshot(&live_cid).unwrap().phase(), CasePhase::Closed);
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
    }

    fn seat_has_variant(eng: &Eng, lead: &SeatId, cid: &CaseId, variant: &str) -> bool {
        eng.seat_debts(lead).iter().any(|d| {
            d.case_id() == cid
                && d.variants()
                    .is_some_and(|vs| vs.iter().any(|v| v == variant))
        })
    }

    fn spec_with_any_other_answer(ping_branch: &Value) -> InstallationSpec {
        let mut spec = parse_strict_json(SPEC).unwrap();
        spec["protocols"]["outcome"]["steps"]
            .as_array_mut()
            .unwrap()
            .retain(|s| s["name"] != "ping");
        spec["protocols"]["outcome"]["steps"][2]["needs"] = json!([
            {
                "kind": "any",
                "of": [
                    { "kind": "bound-reached", "step": "reopen" },
                    ping_branch
                ]
            },
            { "kind": "answer", "roles": ["lead"], "shape": "parent-ans", "variants": ["LoopEscalation"] }
        ]);
        admit_val(&spec).unwrap()
    }

    fn assert_any_other_answer_offers_outer_remedy(ping_branch: &Value) {
        let (mut eng, lead) = engine_from_spec(spec_with_any_other_answer(ping_branch));
        let cid = open_outcome(&mut eng, "h0");
        let esc = Candidate::Answer {
            variant: Some(String::from("LoopEscalation")),
        };
        let ping = Candidate::Answer {
            variant: Some(String::from("Ping")),
        };
        assert!(!has_variant(&eng, &cid, "LoopEscalation"));
        assert!(!seat_has_variant(&eng, &lead, &cid, "LoopEscalation"));
        assert!(matches!(
            eng.admission((&cid, &lead), &esc),
            Err(EngineError::UnsatisfiedNeed { .. })
        ));

        reopen(&mut eng, &cid, &lead, "h1").unwrap();
        reopen(&mut eng, &cid, &lead, "h2").unwrap();

        assert!(has_variant(&eng, &cid, "LoopEscalation"));
        assert!(seat_has_variant(&eng, &lead, &cid, "LoopEscalation"));
        assert!(!has_variant(&eng, &cid, "Ping"));
        assert!(!seat_has_variant(&eng, &lead, &cid, "Ping"));
        assert!(matches!(
            eng.admission((&cid, &lead), &esc),
            Ok(Admission::Step(name)) if name.as_str() == "loop-escalation"
        ));
        assert!(matches!(
            eng.admission((&cid, &lead), &ping),
            Err(EngineError::UnsatisfiedNeed { .. })
        ));
        assert!(matches!(
            ans(&mut eng, &cid, &lead, &[("_tag", json!("Ping"))]),
            Err(EngineError::UnsatisfiedNeed { .. })
        ));

        ans(
            &mut eng,
            &cid,
            &lead,
            &[("_tag", json!("LoopEscalation")), ("note", json!("ok"))],
        )
        .unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().phase(), CasePhase::Closed);
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Closed);
        assert_eq!(
            replayed.cases()[&cid].state(),
            &StateName::new("escalated").unwrap()
        );
    }

    #[test]
    fn any_with_other_answer_offers_and_accepts_outer_remedy_when_bound_blocked() {
        let ping = json!({
            "kind": "answer",
            "roles": ["lead"],
            "shape": "parent-ans",
            "variants": ["Ping"]
        });
        assert_any_other_answer_offers_outer_remedy(&ping);
        assert_any_other_answer_offers_outer_remedy(&json!({
            "kind": "any",
            "of": [
                { "kind": "bound-reached", "step": "start-round" },
                ping
            ]
        }));
    }

    #[test]
    fn nested_any_with_matching_answer_consumes_answer_when_bound_blocked() {
        let mut spec = parse_strict_json(SPEC).unwrap();
        spec["protocols"]["outcome"]["steps"][2]["needs"] = json!([{
            "kind": "any",
            "of": [
                { "kind": "bound-reached", "step": "reopen" },
                {
                    "kind": "any",
                    "of": [
                        { "kind": "bound-reached", "step": "start-round" },
                        { "kind": "answer", "roles": ["lead"], "shape": "parent-ans", "variants": ["LoopEscalation"] }
                    ]
                }
            ]
        }]);
        let (mut eng, lead) = engine_from_spec(admit_val(&spec).unwrap());
        let cid = open_outcome(&mut eng, "h0");
        reopen(&mut eng, &cid, &lead, "h1").unwrap();
        reopen(&mut eng, &cid, &lead, "h2").unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().phase(), CasePhase::Open);
        assert!(seat_has_variant(&eng, &lead, &cid, "LoopEscalation"));
        ans(
            &mut eng,
            &cid,
            &lead,
            &[("_tag", json!("LoopEscalation")), ("note", json!("nested"))],
        )
        .unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().phase(), CasePhase::Closed);
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
    }

    #[test]
    fn pre_t6a_message_trail_replays_as_it_did() {
        let store = fixture_store(include_str!(
            "../fixtures/t6a-pre-delivery-message-trail.json"
        ));
        let replayed = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.entries().len(), 4);
        let cid = CaseId::new("c-000001").unwrap();
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Open);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        CheckOutcome, DebtSubject, Engine, NeedStatus, OpenCaseRequest, Refusal, replay_from_store,
    };
    use telar_core::protocol::{
        BriefPiece, CaseId, CheckId, DataMap, ExactJson, InstallationSpec, LabelKey, LabelValue,
        ProtocolName, RoleName, SpecProblem, SpecProblemKind, StoredInstallationSpec,
        ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey, SeatLabels};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type MemEngine = Engine<MemoryTrailStore, ManualClock>;
    type SpecMut = fn(&mut Value);

    fn admit_val(val: &Value) -> Result<InstallationSpec, Vec<SpecProblem>> {
        let Ok(raw) = parse_exact_json(&val.to_string()) else {
            return Err(Vec::new());
        };
        StoredInstallationSpec::from_exact(raw).admit()
    }

    fn data(val: &Value) -> DataMap {
        let ExactJson::Object(map) = parse_exact_json(&val.to_string()).unwrap() else {
            panic!("expected json object");
        };
        map
    }

    fn new_engine(spec: InstallationSpec, store: MemoryTrailStore, at: i64) -> MemEngine {
        Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(at)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn base_schemas(v: &str) -> Value {
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let file = json!({"schema": {"kind": "string", "brand": "File", "nonEmpty": true}});
        json!({
            "work-data": {"kind": "struct", "fields": {"item": text, "branch": text, "file": file}},
            "parent-data": {"kind": "struct", "fields": {"title": text, "item": text}},
            "check-in": {"kind": "struct", "fields": {"ref": text}},
            "done-ans": {"kind": "struct", "guide": format!("{v}-contract"), "fields": {"note": text}}
        })
    }

    fn base_protocols(v: &str) -> Value {
        json!({
            "parent": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "parent-data", "children": ["work"],
                "steps": [{
                    "name": "close", "from": "open", "to": "done", "then": [],
                    "needs": [
                        {"kind": "answer", "roles": ["lead"], "shape": "done-ans"},
                        {"kind": "children", "protocol": "work", "condition": "ended", "allowEmpty": false,
                         "guide": format!("{v}-wait-children for {{{{item}}}}")}
                    ]
                }]
            },
            "work": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "work-data", "children": [],
                "guide": format!("{v}-proto for {{{{item}}}}"),
                "roleBriefs": {"lead": ["you", "owes"]},
                "bounds": {"retry": {"max": 1, "onLimit": "lead",
                    "guide": format!("{v}-bound for {{{{item}}}}")}},
                "steps": [{
                    "name": "finish", "from": "open", "to": "done", "then": [],
                    "guide": format!("{v}-step for {{{{item}}}}"),
                    "needs": [
                        {"kind": "answer", "roles": ["worker"], "shape": "done-ans"},
                        {"kind": "check", "check": "ci.green", "args": {"ref": {"$field": "branch"}},
                         "guide": format!("{v}-check on {{{{ref}}}} for {{{{item}}}}")}
                    ]
                }]
            }
        })
    }

    fn base_spec(v: &str) -> Value {
        json!({
            "format": "telar.spec/1", "name": "guides-test", "root": "parent",
            "schemas": base_schemas(v),
            "roles": {
                "worker": {
                    "view": "all", "guide": format!("{v}-role"),
                    "brief": ["you", "owes", "guide", "parentOrder", "file", "summary"]
                },
                "lead": {"view": "all", "guide": format!("{v}-lead-role")}
            },
            "classes": {"ship": {"authorizedRoles": ["lead"], "requires": [],
                "admitsImpossible": false, "guide": format!("{v}-class-ship")}},
            "checks": {"ci.green": {"input": "check-in",
                "guide": format!("{v}-check-decl on {{{{ref}}}}")}},
            "actions": {"run.ci": {"input": "check-in", "output": "done-ans",
                "guide": format!("{v}-action on {{{{ref}}}} -> {{{{note}}}}")}},
            "messages": {},
            "protocols": base_protocols(v),
            "roster": {"seating": {}, "caps": {}, "grants": {}}
        })
    }

    fn bound_by_all(mut spec: Value, role: &str) -> Value {
        spec["roster"]["bindings"] = json!({role: {"by": "all"}});
        spec
    }

    fn assert_unknown_hole(spec: &Value, expected_path: &str) {
        let errs = admit_val(spec).expect_err("invalid hole must be refused");
        assert!(
            errs.iter()
                .any(|p| p.kind == SpecProblemKind::UnknownReference && p.path == expected_path),
            "expected UNKNOWN_REFERENCE at {expected_path}, got {errs:?}"
        );
    }

    fn bind_case(eng: &mut MemEngine, role: &str, case_id: &CaseId) -> SeatId {
        eng.bind_seat(
            RoleName::new(role).unwrap(),
            SeatKey::Case {
                case_id: case_id.clone(),
            },
        )
        .unwrap()
        .seat_id
    }

    fn open_work(eng: &mut MemEngine, parent: Option<CaseId>, item: &str, branch: &str) -> CaseId {
        let file = format!("{item}.rs");
        eng.open_case_with(OpenCaseRequest {
            protocol: ProtocolName::new("work").unwrap(),
            parent,
            for_role: None,
            scope: None,
            data: data(&json!({"item": item, "branch": branch, "file": file})),
        })
        .unwrap()
        .case_id
    }

    #[test]
    fn p5_refuses_unknown_guide_holes_with_code_and_path() {
        let cases: [(&str, SpecMut); 10] = [
            ("roles.worker.guide", |s| {
                s["roles"]["worker"]["guide"] = json!("bad {{item}}");
            }),
            ("classes.ship.guide", |s| {
                s["classes"]["ship"]["guide"] = json!("bad {{item}}");
            }),
            ("checks.ci.green.guide", |s| {
                s["checks"]["ci.green"]["guide"] = json!("bad {{nope}}");
            }),
            ("actions.run.ci.guide", |s| {
                s["actions"]["run.ci"]["guide"] = json!("bad {{nope}}");
            }),
            ("schemas.done-ans.guide", |s| {
                s["schemas"]["done-ans"]["guide"] = json!("bad {{nope}}");
            }),
            ("protocols.work.guide", |s| {
                s["protocols"]["work"]["guide"] = json!("bad {{nope}}");
            }),
            ("protocols.work.bounds.retry.guide", |s| {
                s["protocols"]["work"]["bounds"]["retry"]["guide"] = json!("bad {{nope}}");
            }),
            ("protocols.work.steps[0].guide", |s| {
                s["protocols"]["work"]["steps"][0]["guide"] = json!("bad {{nope}}");
            }),
            ("protocols.work.steps[0].needs[1].guide", |s| {
                s["protocols"]["work"]["steps"][0]["needs"][1]["guide"] = json!("bad {{nope}}");
            }),
            ("protocols.work.steps[0].bound.guide", |s| {
                s["protocols"]["work"]["steps"][0]["bound"] =
                    json!({"max": 1, "onLimit": "lead", "guide": "bad {{nope}}"});
            }),
        ];
        for (path, mutate) in cases {
            let mut s = base_spec("v1");
            mutate(&mut s);
            assert_unknown_hole(&s, path);
        }
    }

    #[test]
    fn p5_refuses_bad_template_syntax_and_unknown_brief_piece() {
        let mut bad_syntax = base_spec("v1");
        bad_syntax["protocols"]["work"]["steps"][0]["guide"] = json!("unclosed {{item");
        let errs = admit_val(&bad_syntax).expect_err("unclosed placeholder must fail");
        assert!(
            errs.iter()
                .any(|p| p.kind == SpecProblemKind::SchemaViolation
                    && p.path == "protocols.work.steps[0].guide")
        );

        let mut bad_piece = base_spec("v1");
        bad_piece["roles"]["worker"]["brief"] = json!(["you", "bogus"]);
        let errs = admit_val(&bad_piece).expect_err("unknown brief piece must fail");
        assert!(
            errs.iter()
                .any(|p| p.kind == SpecProblemKind::SchemaViolation)
        );

        let mut bad_role = base_spec("v1");
        bad_role["protocols"]["work"]["roleBriefs"]["ghost"] = json!(["you"]);
        let errs = admit_val(&bad_role).expect_err("unknown roleBriefs key must fail");
        assert!(
            errs.iter()
                .any(|p| p.kind == SpecProblemKind::UnknownReference
                    && p.path == "protocols.work.roleBriefs.ghost")
        );
    }

    fn pass_ci(eng: &mut MemEngine, branch: &str) {
        eng.observe_check(
            &CheckId::new("ci.green").unwrap(),
            &data(&json!({"ref": branch})),
            CheckOutcome::Passed,
            None,
        )
        .unwrap();
    }

    fn admit_refusal(eng: &MemEngine, cid: &CaseId, sid: &SeatId, body: &Value) -> Refusal {
        eng.admit_answer(cid, sid, DebtSubject::State, &data(body))
            .unwrap_err()
            .to_refusal()
    }

    fn submit_refusal(eng: &mut MemEngine, cid: &CaseId, sid: &SeatId, body: &Value) -> Refusal {
        let adm = eng
            .admit_answer(cid, sid, DebtSubject::State, &data(body))
            .unwrap();
        eng.submit_answer(sid, adm).unwrap_err().to_refusal()
    }

    fn submit_ok(eng: &mut MemEngine, cid: &CaseId, sid: &SeatId, body: &Value) {
        let adm = eng
            .admit_answer(cid, sid, DebtSubject::State, &data(body))
            .unwrap();
        eng.submit_answer(sid, adm).unwrap();
    }

    #[test]
    fn w2_brief_composes_configured_pieces_and_renders_guides_with_replay_parity() {
        let mut eng = new_engine(
            admit_val(&base_spec("v1")).unwrap(),
            MemoryTrailStore::new(),
            100,
        );
        let parent = eng
            .open_case(
                &ProtocolName::new("parent").unwrap(),
                data(&json!({"title": "Ship release", "item": "rel-1"})),
            )
            .unwrap()
            .case_id;
        let work = open_work(&mut eng, Some(parent.clone()), "alpha", "main");
        let worker_seat = bind_case(&mut eng, "worker", &work);
        let lead_seat = bind_case(&mut eng, "lead", &work);

        let before = eng.seat_brief(&worker_seat).unwrap();
        assert_eq!(before.pieces.len(), 6);
        assert!(before.asked.is_none());
        assert_eq!(
            before.you.as_ref().unwrap().guide.as_deref(),
            Some("v1-role")
        );
        let gcase = &before.guide.as_ref().unwrap().cases[1];
        assert_eq!(gcase.protocol_guide.as_deref(), Some("v1-proto for alpha"));
        assert_eq!(gcase.steps[0].guide, "v1-step for alpha");
        assert_eq!(gcase.conditions[0].guide, "v1-check on main for alpha");
        assert!(!gcase.conditions[0].met);
        assert_eq!(before.parent_order.as_ref().unwrap()[0].parent_id, parent);
        assert_eq!(before.file.as_ref().unwrap()[0].path, "alpha.rs");
        assert_eq!(before.summary.as_ref().unwrap().len(), 2);

        pass_ci(&mut eng, "main");
        let brief = eng.seat_brief(&worker_seat).unwrap();
        let debt = &brief.owes.as_ref().unwrap()[0];
        assert_eq!(debt.contract_guide.as_deref(), Some("v1-contract"));
        assert_eq!(debt.steps[0].guide.as_deref(), Some("v1-step for alpha"));
        assert_eq!(debt.missing.len(), 0);

        let lead_brief = eng.seat_brief(&lead_seat).unwrap();
        assert_eq!(lead_brief.pieces, vec![BriefPiece::You, BriefPiece::Owes]);
        assert!(lead_brief.guide.is_none());
        assert!(lead_brief.summary.is_none());

        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.seat_brief(&worker_seat), Some(&brief));
        assert_eq!(replayed.seat_brief(&lead_seat), Some(&lead_brief));
    }

    #[test]
    fn w2_lasting_seat_brief_focuses_on_open_debt_cases() {
        let spec = admit_val(&bound_by_all(base_spec("v1"), "worker")).unwrap();
        let mut eng = new_engine(spec, MemoryTrailStore::new(), 100);
        let c1 = open_work(&mut eng, None, "first", "b1");
        let seat = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        eng.observe_check(
            &CheckId::new("ci.green").unwrap(),
            &data(&json!({"ref": "b1"})),
            CheckOutcome::Passed,
            None,
        )
        .unwrap();
        let adm = eng
            .admit_answer(
                &c1,
                &seat,
                DebtSubject::State,
                &data(&json!({"note": "ok"})),
            )
            .unwrap();
        eng.submit_answer(&seat, adm).unwrap();

        let c2 = open_work(&mut eng, None, "second", "b2");
        let brief = eng.seat_brief(&seat).unwrap();
        let summaries = brief.summary.as_ref().unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].case_id, c2);
        let guide_cases = &brief.guide.as_ref().unwrap().cases;
        assert_eq!(guide_cases.len(), 1);
        assert_eq!(guide_cases[0].case_id, c2);
    }

    fn refusal_spec() -> Value {
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        json!({
            "format": "telar.spec/1", "name": "refusal-test", "root": "p",
            "schemas": {
                "case-data": {"kind": "struct", "fields": {"item": text}},
                "act": {"kind": "union", "tag": "_tag", "guide": "union-guide", "variants": {
                    "Ship": {"kind": "struct", "guide": "ship-variant-guide", "fields": {"note": text}},
                    "Retry": {"kind": "struct", "fields": {}}
                }}
            },
            "roles": {
                "worker": {"view": "all", "seatLabels": {"tier": ["gold", "silver"]}, "guide": "worker-role-guide"},
                "lead": {"view": "all", "seatLabels": {"tier": ["gold", "silver"]}}
            },
            "classes": {"ship": {"authorizedRoles": ["lead"], "requires": [],
                "admitsImpossible": false, "guide": "only-lead-ships"}},
            "checks": {}, "actions": {}, "messages": {},
            "protocols": {"p": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "case-data", "children": [],
                "steps": [
                    {"name": "ship", "from": "open", "to": "done", "then": [], "needs": [
                        {"kind": "answer", "roles": ["worker", "lead"], "shape": "act", "variants": ["Ship"],
                         "seatLabel": {"key": "tier", "values": ["gold"]}, "guide": "need-gold-seat for {{item}}"},
                        {"kind": "authorization", "class": "ship"}
                    ]},
                    {"name": "retry", "from": "open", "to": "open", "then": [],
                     "bound": {"max": 1, "onLimit": "lead", "guide": "retry-limit for {{item}}"},
                     "needs": [{"kind": "answer", "roles": ["worker"], "shape": "act", "variants": ["Retry"]}]}
                ]
            }},
            "roster": {"seating": {}, "caps": {}, "grants": {}}
        })
    }

    fn bind_tier(eng: &mut MemEngine, case_id: &CaseId, tier: &str) -> SeatId {
        eng.bind_seat_with_labels(
            RoleName::new("worker").unwrap(),
            SeatKey::Case {
                case_id: case_id.clone(),
            },
            SeatLabels::from([(
                LabelKey::new("tier").unwrap(),
                LabelValue::new(tier).unwrap(),
            )]),
        )
        .unwrap()
        .seat_id
    }

    #[test]
    fn w2_refusals_carry_condition_and_contract_guides() {
        let mut eng = new_engine(
            admit_val(&refusal_spec()).unwrap(),
            MemoryTrailStore::new(),
            10,
        );
        let cid = eng
            .open_case(
                &ProtocolName::new("p").unwrap(),
                data(&json!({"item": "box-7"})),
            )
            .unwrap()
            .case_id;
        let silver = bind_tier(&mut eng, &cid, "silver");
        let gold = bind_tier(&mut eng, &cid, "gold");

        let bad_shape = admit_refusal(&eng, &cid, &gold, &json!({"_tag": "Ship", "note": ""}));
        assert_eq!(bad_shape.code(), "INVALID_ANSWER_SHAPE");
        assert_eq!(bad_shape.guide(), Some("ship-variant-guide"));
        assert_ne!(bad_shape.fix(), "");

        let wrong_label =
            admit_refusal(&eng, &cid, &silver, &json!({"_tag": "Ship", "note": "ok"}));
        assert_eq!(wrong_label.code(), "WRONG_SEAT_LABEL");
        assert_eq!(wrong_label.guide(), Some("need-gold-seat for box-7"));

        let unauth = submit_refusal(
            &mut eng,
            &cid,
            &gold,
            &json!({"_tag": "Ship", "note": "ok"}),
        );
        assert_eq!(unauth.code(), "UNAUTHORIZED_CLASS");
        assert_eq!(unauth.guide(), Some("only-lead-ships"));

        submit_ok(&mut eng, &cid, &gold, &json!({"_tag": "Retry"}));
        let bound = submit_refusal(&mut eng, &cid, &gold, &json!({"_tag": "Retry"}));
        assert_eq!(bound.code(), "BOUND_REACHED");
        assert_eq!(bound.guide(), Some("retry-limit for box-7"));
    }

    #[test]
    fn next_step_explains_only_the_unmet_group_not_a_single_alternative() {
        let mut spec = base_spec("v1");
        let need = &mut spec["protocols"]["work"]["steps"][0]["needs"][1];
        let first = need.clone();
        let other = json!({"kind":"check","check":"ci.green","args":{"ref":{"$literal":"other"}}});
        *need =
            json!({"kind":"any","of":[first,other],"guide":"Pick a passing build for {{item}}"});
        let mut eng = new_engine(admit_val(&spec).unwrap(), MemoryTrailStore::new(), 10);
        let work = open_work(&mut eng, None, "task", "feat");
        let group = |eng: &MemEngine| eng.next_steps(&work)[0].needs[1].clone();
        assert_eq!(
            group(&eng).guide.as_deref(),
            Some("Pick a passing build for task")
        );
        eng.observe_check(
            &CheckId::new("ci.green").unwrap(),
            &data(&json!({"ref":"feat"})),
            CheckOutcome::Failed,
            None,
        )
        .unwrap();
        pass_ci(&mut eng, "other");
        assert_eq!(group(&eng).status, NeedStatus::Met);
        assert!(group(&eng).guide.is_none());
    }

    #[test]
    fn w2_open_children_and_check_refusals_carry_guides() {
        let mut eng = new_engine(
            admit_val(&base_spec("v1")).unwrap(),
            MemoryTrailStore::new(),
            10,
        );
        let parent = eng
            .open_case(
                &ProtocolName::new("parent").unwrap(),
                data(&json!({"title": "Top", "item": "epic-1"})),
            )
            .unwrap()
            .case_id;
        let child = open_work(&mut eng, Some(parent.clone()), "task-1", "feat");
        let lead = bind_case(&mut eng, "lead", &parent);
        let worker = bind_case(&mut eng, "worker", &child);

        let adm_p = eng
            .admit_answer(
                &parent,
                &lead,
                DebtSubject::State,
                &data(&json!({"note": "done"})),
            )
            .unwrap();
        let children_refusal = eng.submit_answer(&lead, adm_p).unwrap_err().to_refusal();
        assert_eq!(children_refusal.code(), "OPEN_CHILDREN_REMAIN");
        assert_eq!(
            children_refusal.guide(),
            Some("v1-wait-children for epic-1")
        );

        let adm_c = eng
            .admit_answer(
                &child,
                &worker,
                DebtSubject::State,
                &data(&json!({"note": "done"})),
            )
            .unwrap();
        let step = &eng.next_steps(&child)[0];
        assert_eq!(
            step.needs[1].guide.as_deref(),
            Some("v1-check on feat for task-1")
        );
        assert_eq!(
            eng.next_steps(&parent)[0].needs[1].guide.as_deref(),
            Some("v1-wait-children for epic-1")
        );
        let check_refusal = eng.submit_answer(&worker, adm_c).unwrap_err().to_refusal();
        assert_eq!(check_refusal.code(), "UNSATISFIED_NEED");
        assert_eq!(check_refusal.guide(), Some("v1-check on feat for task-1"));
    }

    fn assert_version_guides(
        eng: &mut MemEngine,
        (cid, sid): (&CaseId, &SeatId),
        expected: (&str, &str, &str, &str),
    ) {
        let brief = eng.seat_brief(sid).unwrap();
        assert_eq!(
            brief.you.as_ref().unwrap().guide.as_deref(),
            Some(expected.0)
        );
        let gcase = brief
            .guide
            .as_ref()
            .unwrap()
            .cases
            .iter()
            .find(|c| &c.case_id == cid)
            .unwrap();
        assert_eq!(gcase.role.as_deref(), Some(expected.0));
        assert_eq!(gcase.steps[0].guide, expected.1);
        assert_eq!(gcase.contracts[0].guide, expected.2);
        let adm = eng
            .admit_answer(cid, sid, DebtSubject::State, &data(&json!({"note": "ok"})))
            .unwrap();
        let refusal = eng.submit_answer(sid, adm).unwrap_err().to_refusal();
        assert_eq!(refusal.guide(), Some(expected.3));
    }

    #[test]
    fn p3_v1_case_keeps_v1_guides_after_v2_is_adopted() {
        let v1 = admit_val(&bound_by_all(base_spec("v1"), "lead")).unwrap();
        let v2 = admit_val(&bound_by_all(base_spec("v2"), "lead")).unwrap();
        assert_ne!(v1.cases().cases_hash(), v2.cases().cases_hash());

        let mut eng = new_engine(v1, MemoryTrailStore::new(), 10);
        let c1 = open_work(&mut eng, None, "alpha", "main");
        let s1 = bind_case(&mut eng, "worker", &c1);

        eng.adopt_spec(v2, None).unwrap();
        let c2 = open_work(&mut eng, None, "beta", "dev");
        let s2 = bind_case(&mut eng, "worker", &c2);

        let g1 = (
            "v1-role",
            "v1-step for alpha",
            "v1-contract",
            "v1-check on main for alpha",
        );
        let g2 = (
            "v2-role",
            "v2-step for beta",
            "v2-contract",
            "v2-check on dev for beta",
        );
        assert_version_guides(&mut eng, (&c1, &s1), g1);
        assert_version_guides(&mut eng, (&c2, &s2), g2);

        pass_ci(&mut eng, "main");
        let b1_payable = eng.seat_brief(&s1).unwrap();
        assert_eq!(
            b1_payable.owes.as_ref().unwrap()[0].steps[0]
                .guide
                .as_deref(),
            Some("v1-step for alpha")
        );
        submit_ok(&mut eng, &c1, &s1, &json!({"note": "done"}));

        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.seat_brief(&s2), eng.seat_brief(&s2).as_ref());
    }

    #[test]
    fn default_brief_omits_redundant_pieces_with_replay_parity() {
        let mut raw = base_spec("v1");
        raw["roles"]["worker"]
            .as_object_mut()
            .unwrap()
            .remove("brief");
        raw["protocols"]["work"]
            .as_object_mut()
            .unwrap()
            .remove("roleBriefs");
        let mut eng = new_engine(admit_val(&raw).unwrap(), MemoryTrailStore::new(), 100);
        let parent = eng
            .open_case(
                &ProtocolName::new("parent").unwrap(),
                data(&json!({"title": "Ship release", "item": "rel-1"})),
            )
            .unwrap()
            .case_id;
        let work = open_work(&mut eng, Some(parent), "alpha", "main");
        let seat = bind_case(&mut eng, "worker", &work);

        let brief = eng.seat_brief(&seat).unwrap();
        assert_eq!(
            brief.pieces,
            vec![
                BriefPiece::You,
                BriefPiece::Owes,
                BriefPiece::Guide,
                BriefPiece::File,
            ]
        );
        assert!(brief.you.is_some());
        assert!(brief.owes.is_some());
        assert!(brief.guide.is_some());
        assert!(brief.file.is_some());
        assert!(brief.parent_order.is_none());
        assert!(brief.summary.is_none());
        assert!(brief.asked.is_none());

        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.seat_brief(&seat), Some(&brief));
    }

    #[test]
    fn parent_order_deduplicates_shared_parent_across_sibling_children() {
        let spec = admit_val(&bound_by_all(base_spec("v1"), "worker")).unwrap();
        let mut eng = new_engine(spec, MemoryTrailStore::new(), 100);
        let parent = eng
            .open_case(
                &ProtocolName::new("parent").unwrap(),
                data(&json!({"title": "Ship release", "item": "rel-1"})),
            )
            .unwrap()
            .case_id;
        open_work(&mut eng, Some(parent.clone()), "alpha", "b1");
        open_work(&mut eng, Some(parent.clone()), "beta", "b2");
        let seat = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;

        let brief = eng.seat_brief(&seat).unwrap();
        let parents = brief.parent_order.as_ref().unwrap();
        assert_eq!(parents.len(), 1);
        assert_eq!(parents[0].parent_id, parent);
    }

    #[test]
    fn display_prompt_and_link_validate_case_fields_and_preserve_cases_hash_when_omitted() {
        let mut base = refusal_spec();
        base["protocols"]["p"]["display"] = json!({"title": "Ship {{item}}"});
        let admitted_base = admit_val(&base).unwrap();
        let mut with_both = base.clone();
        with_both["protocols"]["p"]["display"] = json!({
            "title": "Ship {{item}}",
            "prompt": "Approve {{item}}?",
            "link": "https://chat.example/t/{{item}}"
        });
        let admitted_both = admit_val(&with_both).unwrap();
        let display = admitted_both.cases().protocols()[&ProtocolName::new("p").unwrap()]
            .display
            .as_ref()
            .unwrap();
        let sample = data(&json!({"item": "box-7"}));
        assert_eq!(
            display.prompt.as_ref().unwrap().render(&sample).unwrap(),
            "Approve box-7?"
        );
        assert_eq!(
            display.link.as_ref().unwrap().render(&sample).unwrap(),
            "https://chat.example/t/box-7"
        );
        assert_ne!(
            admitted_base.cases().cases_hash(),
            admitted_both.cases().cases_hash()
        );
        assert_eq!(
            admitted_base.cases().cases_hash(),
            admit_val(&base).unwrap().cases().cases_hash()
        );
        for (field, template) in [
            ("prompt", "Approve {{ghost}}?"),
            ("link", "https://chat.example/t/{{ghost}}"),
        ] {
            let mut bad = base.clone();
            bad["protocols"]["p"]["display"] = json!({ "title": "Ship {{item}}", field: template });
            let problems = admit_val(&bad).unwrap_err();
            let path = format!("protocols.p.display.{field}");
            assert!(
                problems.iter().any(
                    |p| p.path == path && p.message.contains("unknown payload field \"ghost\"")
                ),
                "{field}: {problems:?}"
            );
        }
    }
}

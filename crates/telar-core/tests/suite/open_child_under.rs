#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        Admission, Candidate, CaseMove, CasePhase, DebtSubject, Engine, EngineError, ReplayError,
        replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, InstallationSpec, NonEmptyString, ProtocolName, RoleName, SpecProblemKind,
        StepName, StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, Fact, MemoryTrailStore, OpenOrigin, StoredEntry, TrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn schemas_json() -> Value {
        json!({
            "str": {"kind": "string", "nonEmpty": true},
            "data": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}},
            "ans": {"kind": "union", "tag": "_tag", "variants": {
                "Spawn": {"kind": "struct", "fields": {}},
                "Nest": {"kind": "struct", "fields": {}},
                "Escalate": {"kind": "struct", "fields": {}},
                "FollowUp": {"kind": "struct", "fields": {}},
                "Finish": {"kind": "struct", "fields": {}}
            }}
        })
    }

    fn lead_ans(tag: &str) -> Value {
        json!({"kind": "answer", "roles": ["lead"], "shape": "ans", "variants": [tag]})
    }

    fn open_eff(proto: &str, under: Option<&str>) -> Value {
        let mut obj = json!({
            "kind": "open-child",
            "protocol": proto,
            "forRole": "lead",
            "dataMap": {"title": {"$field": "title"}}
        });
        if let Some(u) = under {
            obj["under"] = json!(u);
        }
        obj
    }

    fn protocols_json() -> Value {
        json!({
            "conv": {
                "states": ["open", "done"],
                "start": "open",
                "final": ["done"],
                "data": "data",
                "children": ["conv", "outcome", "followup"],
                "steps": [
                    {"name": "nest", "from": "open", "to": "open", "needs": [lead_ans("Nest")], "bound": {"max": 3, "onLimit": "lead"}, "then": [open_eff("conv", None)]},
                    {"name": "spawn", "from": "open", "to": "open", "needs": [lead_ans("Spawn")], "bound": {"max": 3, "onLimit": "lead"}, "then": [open_eff("outcome", None)]},
                    {"name": "followup-up", "from": "open", "to": "open", "needs": [lead_ans("FollowUp")], "bound": {"max": 3, "onLimit": "lead"}, "then": [open_eff("followup", Some("conv"))]},
                    {"name": "finish", "from": "open", "to": "done", "needs": [lead_ans("Finish")], "then": []}
                ]
            },
            "outcome": {
                "states": ["open", "done"],
                "start": "open",
                "final": ["done"],
                "data": "data",
                "children": ["esc"],
                "steps": [
                    {"name": "escalate", "from": "open", "to": "open", "needs": [lead_ans("Escalate")], "bound": {"max": 3, "onLimit": "lead"}, "then": [open_eff("esc", None)]},
                    {"name": "followup", "from": "open", "to": "open", "needs": [lead_ans("FollowUp")], "bound": {"max": 3, "onLimit": "lead"}, "then": [open_eff("followup", Some("conv"))]},
                    {"name": "finish", "from": "open", "to": "done", "needs": [lead_ans("Finish")], "then": []}
                ],
                "withdraw": {"roles": ["lead"], "then": []}
            },
            "esc": {
                "states": ["open", "done"],
                "start": "open",
                "final": ["done"],
                "data": "data",
                "children": [],
                "steps": [
                    {"name": "followup", "from": "open", "to": "open", "needs": [lead_ans("FollowUp")], "bound": {"max": 3, "onLimit": "lead"}, "then": [open_eff("followup", Some("conv"))]},
                    {"name": "finish", "from": "open", "to": "done", "needs": [lead_ans("Finish")], "then": []}
                ],
                "withdraw": {"roles": ["lead"], "then": []}
            },
            "followup": {
                "states": ["open", "done"],
                "start": "open",
                "final": ["done"],
                "data": "data",
                "children": [],
                "steps": [
                    {"name": "finish", "from": "open", "to": "done", "needs": [lead_ans("Finish")], "then": []}
                ]
            }
        })
    }

    fn base_spec() -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "open-child-under",
            "schemas": schemas_json(),
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "conv",
            "protocols": protocols_json(),
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn admit(spec: &Value) -> InstallationSpec {
        StoredInstallationSpec::from_json_str(&spec.to_string())
            .unwrap()
            .admit()
            .unwrap()
    }

    fn admit_err(spec: &Value) -> Vec<(String, SpecProblemKind)> {
        StoredInstallationSpec::from_json_str(&spec.to_string())
            .unwrap()
            .admit()
            .unwrap_err()
            .into_iter()
            .map(|p| (p.path, p.kind))
            .collect()
    }

    fn map_of(pairs: &[(&str, &str)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| {
                (
                    (*k).to_owned(),
                    parse_exact_json(&json!(v).to_string()).unwrap(),
                )
            })
            .collect()
    }

    struct World {
        eng: Eng,
        lead: SeatId,
        root: CaseId,
    }

    impl World {
        fn new(spec: &Value) -> Self {
            let mut eng = Engine::new(
                admit(spec),
                MemoryTrailStore::default(),
                ManualClock::new(TimestampMs::new(1_000)),
                ValidatorRegistry::new(),
                (Box::new(NoEvaluators), None),
            )
            .unwrap();
            let lead = eng
                .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
                .unwrap()
                .seat_id;
            let root = eng
                .open_case(
                    &ProtocolName::new("conv").unwrap(),
                    map_of(&[("title", "root")]),
                )
                .unwrap()
                .case_id;
            Self { eng, lead, root }
        }

        fn answer(&mut self, case: &CaseId, tag: &str) -> Result<Vec<Entry>, EngineError> {
            let admitted = self.eng.admit_answer(
                case,
                &self.lead,
                DebtSubject::State,
                &map_of(&[("_tag", tag)]),
            )?;
            self.eng.submit_answer(&self.lead, admitted)
        }

        fn replay_ok(&self) {
            let replayed = replay_from_store(self.eng.store(), &ValidatorRegistry::new()).unwrap();
            assert_eq!(replayed.cases(), &self.eng.snapshots());
        }
    }

    fn opened_id(entries: &[Entry]) -> CaseId {
        entries
            .iter()
            .find_map(|e| {
                if let Fact::CaseOpened { case_id, .. } = e.fact() {
                    Some(case_id.clone())
                } else {
                    None
                }
            })
            .unwrap()
    }

    #[test]
    fn admission_checks_under_target_children_and_strict_ancestry() {
        let mut unknown = base_spec();
        unknown["protocols"]["esc"]["steps"][0]["then"][0]["under"] = json!("ghost");
        let probs = admit_err(&unknown);
        assert!(probs.iter().any(|(p, k)| {
            p == "protocols.esc.steps[0].then[0].under" && *k == SpecProblemKind::UnknownReference
        }));

        let mut not_child = base_spec();
        not_child["protocols"]["conv"]["children"] = json!(["conv", "outcome"]);
        let probs = admit_err(&not_child);
        assert!(probs.iter().any(|(p, k)| {
            p == "protocols.esc.steps[0].then[0].protocol"
                && *k == SpecProblemKind::UnknownReference
        }));

        let mut non_ancestor = base_spec();
        non_ancestor["protocols"]["followup"]["children"] = json!(["followup"]);
        non_ancestor["protocols"]["esc"]["steps"][0]["then"][0]["under"] = json!("followup");
        let probs = admit_err(&non_ancestor);
        assert!(probs.iter().any(|(p, k)| {
            p == "protocols.esc.steps[0].then[0].under" && *k == SpecProblemKind::SchemaViolation
        }));

        let mut self_non_recursive = base_spec();
        self_non_recursive["protocols"]["outcome"]["children"] = json!(["esc", "followup"]);
        self_non_recursive["protocols"]["outcome"]["steps"][1]["then"][0]["under"] =
            json!("outcome");
        let probs = admit_err(&self_non_recursive);
        assert!(probs.iter().any(|(p, k)| {
            p == "protocols.outcome.steps[1].then[0].under"
                && *k == SpecProblemKind::SchemaViolation
        }));
    }

    #[test]
    fn under_attaches_to_ancestor_survives_withdraw_and_replays() {
        let mut w = World::new(&base_spec());
        let root = w.root.clone();
        let outcome = opened_id(&w.answer(&root, "Spawn").unwrap());
        let esc = opened_id(&w.answer(&outcome, "Escalate").unwrap());
        let follow_entries = w.answer(&esc, "FollowUp").unwrap();
        let followup = opened_id(&follow_entries);

        let open_fact = follow_entries
            .iter()
            .find_map(|e| {
                if let Fact::CaseOpened {
                    case_id,
                    parent,
                    origin,
                    ..
                } = e.fact()
                    && case_id == &followup
                {
                    Some((parent.clone(), origin.clone()))
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(open_fact.0, Some(root.clone()));
        assert_eq!(
            open_fact.1,
            OpenOrigin::ChildEffect {
                parent_case_id: esc.clone(),
                parent_step: StepName::new("followup").unwrap(),
            }
        );

        let reason = NonEmptyString::new("superseded").unwrap();
        w.eng
            .withdraw_case(&esc, &w.lead, Some(reason.clone()))
            .unwrap();
        assert_eq!(w.eng.snapshot(&esc).unwrap().phase(), CasePhase::Cancelled);
        assert_eq!(w.eng.snapshot(&followup).unwrap().phase(), CasePhase::Open);

        w.eng
            .withdraw_case(&outcome, &w.lead, Some(reason))
            .unwrap();
        assert_eq!(
            w.eng.snapshot(&outcome).unwrap().phase(),
            CasePhase::Cancelled
        );
        assert_eq!(w.eng.snapshot(&followup).unwrap().phase(), CasePhase::Open);
        assert_eq!(w.eng.snapshot(&followup).unwrap().parent(), Some(&root));
        w.replay_ok();
    }

    #[test]
    fn under_attaches_to_nearest_open_ancestor_in_nested_same_protocol_tree() {
        let mut w = World::new(&base_spec());
        let outer_conv = w.root.clone();
        let inner_conv = opened_id(&w.answer(&outer_conv, "Nest").unwrap());
        let outcome = opened_id(&w.answer(&inner_conv, "Spawn").unwrap());
        let followup = opened_id(&w.answer(&outcome, "FollowUp").unwrap());
        assert_eq!(
            w.eng.snapshot(&followup).unwrap().parent(),
            Some(&inner_conv)
        );
        assert_ne!(
            w.eng.snapshot(&followup).unwrap().parent(),
            Some(&outer_conv)
        );

        let from_inner = opened_id(&w.answer(&inner_conv, "FollowUp").unwrap());
        assert_eq!(
            w.eng.snapshot(&from_inner).unwrap().parent(),
            Some(&outer_conv)
        );
        w.replay_ok();
    }

    fn seat_variants(eng: &Eng, seat: &SeatId, case: &CaseId) -> Vec<String> {
        let mut out: Vec<String> = eng
            .seat_debts(seat)
            .into_iter()
            .filter(|d| d.case_id() == case)
            .flat_map(|d| d.variants().unwrap_or(&[]).to_vec())
            .collect();
        out.sort();
        out
    }

    fn next_step_names(eng: &Eng, case: &CaseId) -> Vec<String> {
        eng.next_steps(case)
            .into_iter()
            .map(|s| s.step.as_str().to_owned())
            .collect()
    }

    #[test]
    fn under_with_no_matching_open_ancestor_is_not_listed_and_refuses_atomically() {
        let mut w = World::new(&base_spec());
        let root = w.root.clone();
        assert!(!seat_variants(&w.eng, &w.lead, &root).contains(&String::from("FollowUp")));
        assert!(!next_step_names(&w.eng, &root).contains(&String::from("followup-up")));
        let cand = Candidate::Answer {
            variant: Some(String::from("FollowUp")),
        };
        assert_eq!(
            w.eng.admission((&root, &w.lead), &cand).unwrap_err().code(),
            "UNSATISFIED_NEED"
        );

        let before_len = w.eng.store().read_all().unwrap().len();
        let before_snaps = w.eng.snapshots();
        let err = w.answer(&root, "FollowUp").unwrap_err();
        assert_eq!(err.code(), "UNSATISFIED_NEED");
        assert_eq!(w.eng.store().read_all().unwrap().len(), before_len);
        assert_eq!(w.eng.snapshots(), before_snaps);

        let inner = opened_id(&w.answer(&root, "Nest").unwrap());
        assert!(seat_variants(&w.eng, &w.lead, &inner).contains(&String::from("FollowUp")));
        assert!(next_step_names(&w.eng, &inner).contains(&String::from("followup-up")));
        assert!(matches!(
            w.eng.admission((&inner, &w.lead), &cand).unwrap(),
            Admission::Step(s) if s.as_str() == "followup-up"
        ));
        let followup = opened_id(&w.answer(&inner, "FollowUp").unwrap());
        assert_eq!(w.eng.snapshot(&followup).unwrap().parent(), Some(&root));
        w.replay_ok();
    }

    #[test]
    fn automatic_under_step_skips_when_missing_ancestor_and_fires_when_nested() {
        let mut spec = base_spec();
        spec["protocols"]["conv"]["states"] = json!(["open", "spawned", "done"]);
        spec["protocols"]["conv"]["steps"] = json!([
            {"name": "auto-followup", "from": "open", "to": "spawned", "needs": [], "then": [open_eff("followup", Some("conv"))]},
            {"name": "nest", "from": "open", "to": "open", "needs": [lead_ans("Nest")], "bound": {"max": 3, "onLimit": "lead"}, "then": [open_eff("conv", None)]},
            {"name": "finish-open", "from": "open", "to": "done", "needs": [lead_ans("Finish")], "then": []},
            {"name": "finish-spawned", "from": "spawned", "to": "done", "needs": [lead_ans("Finish")], "then": []}
        ]);
        let mut w = World::new(&spec);
        let root = w.root.clone();
        assert_eq!(w.eng.snapshot(&root).unwrap().state().as_str(), "open");
        assert!(!next_step_names(&w.eng, &root).contains(&String::from("auto-followup")));

        let entries = w.answer(&root, "Nest").unwrap();
        let opened: Vec<_> = entries
            .iter()
            .filter_map(|e| {
                if let Fact::CaseOpened {
                    case_id,
                    protocol,
                    parent,
                    ..
                } = e.fact()
                {
                    Some((
                        case_id.clone(),
                        protocol.as_str().to_owned(),
                        parent.clone(),
                    ))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(opened.len(), 2);
        let inner = &opened[0].0;
        let followup = &opened[1].0;
        assert_eq!(w.eng.snapshot(inner).unwrap().state().as_str(), "spawned");
        assert_eq!(opened[1].1, "followup");
        assert_eq!(opened[1].2.as_ref(), Some(&root));
        assert_eq!(w.eng.snapshot(followup).unwrap().parent(), Some(&root));
        w.replay_ok();
    }

    fn mixed_v1_no_followup() -> Value {
        let mut v1 = base_spec();
        v1["protocols"]["conv"]["children"] = json!(["outcome"]);
        v1["protocols"]["conv"]["steps"] = json!([
            {"name": "spawn", "from": "open", "to": "open", "needs": [lead_ans("Spawn")], "bound": {"max": 3, "onLimit": "lead"}, "then": [open_eff("outcome", None)]},
            {"name": "finish", "from": "open", "to": "done", "needs": [lead_ans("Finish")], "then": []}
        ]);
        v1["protocols"]["outcome"]["children"] = json!([]);
        v1["protocols"]["outcome"]["steps"] = json!([
            {"name": "finish", "from": "open", "to": "done", "needs": [lead_ans("Finish")], "then": []}
        ]);
        v1["protocols"].as_object_mut().unwrap().remove("esc");
        v1["protocols"].as_object_mut().unwrap().remove("followup");
        v1
    }

    #[test]
    fn mixed_version_incompatible_under_placement_is_ineligible() {
        let mut w = World::new(&mixed_v1_no_followup());
        let conv = w.root.clone();
        let outcome = opened_id(&w.answer(&conv, "Spawn").unwrap());

        let v2 = admit(&base_spec());
        w.eng.adopt_spec(v2, None).unwrap();
        w.eng
            .move_cases(&[CaseMove::plain(outcome.clone())])
            .unwrap();

        let cand = Candidate::Answer {
            variant: Some(String::from("FollowUp")),
        };
        assert!(!seat_variants(&w.eng, &w.lead, &outcome).contains(&String::from("FollowUp")));
        assert!(!next_step_names(&w.eng, &outcome).contains(&String::from("followup")));
        assert_eq!(
            w.eng
                .admission((&outcome, &w.lead), &cand)
                .unwrap_err()
                .code(),
            "UNSATISFIED_NEED"
        );
        let before_len = w.eng.store().read_all().unwrap().len();
        let err = w.answer(&outcome, "FollowUp").unwrap_err();
        assert_eq!(err.code(), "UNSATISFIED_NEED");
        assert_eq!(w.eng.store().read_all().unwrap().len(), before_len);

        w.eng.move_cases(&[CaseMove::plain(conv.clone())]).unwrap();
        assert!(seat_variants(&w.eng, &w.lead, &outcome).contains(&String::from("FollowUp")));
        let followup = opened_id(&w.answer(&outcome, "FollowUp").unwrap());
        assert_eq!(w.eng.snapshot(&followup).unwrap().parent(), Some(&conv));
        w.replay_ok();
    }

    fn fallback_spec(followup_final: &str) -> Value {
        let mut s = base_spec();
        s["protocols"]["conv"]["children"] = json!(["outcome", "followup"]);
        s["protocols"]["conv"]["steps"] = json!([
            {"name": "spawn", "from": "open", "to": "open", "needs": [lead_ans("Spawn")], "bound": {"max": 3, "onLimit": "lead"}, "then": [open_eff("outcome", None)]},
            {"name": "finish", "from": "open", "to": "done", "needs": [
                lead_ans("Finish"),
                {"kind": "children", "protocol": "followup", "condition": "ended-in", "state": followup_final, "allowEmpty": true}
            ], "then": []}
        ]);
        s["protocols"]["followup"]["states"] = json!(["open", followup_final]);
        s["protocols"]["followup"]["final"] = json!([followup_final]);
        s["protocols"]["followup"]["steps"] = json!([
            {"name": "finish", "from": "open", "to": followup_final, "needs": [lead_ans("Finish")], "then": []}
        ]);
        s["protocols"].as_object_mut().unwrap().remove("esc");
        s["protocols"]["outcome"]["children"] = json!([]);
        s["protocols"]["outcome"]["steps"] = json!([
            {"name": "followup", "from": "open", "to": "open", "needs": [lead_ans("FollowUp")], "bound": {"max": 3, "onLimit": "lead"}, "then": [open_eff("followup", Some("conv"))]},
            {"name": "finish", "from": "open", "to": "done", "needs": [lead_ans("Finish")], "then": []}
        ]);
        s
    }

    #[test]
    fn mixed_version_under_falls_back_to_attachment_parent_pinned_spec() {
        let v1_raw = fallback_spec("v1-done");
        let v1_hash = admit(&v1_raw).cases().cases_hash().clone();
        let mut w = World::new(&v1_raw);
        let conv = w.root.clone();
        let outcome = opened_id(&w.answer(&conv, "Spawn").unwrap());

        let v2 = admit(&fallback_spec("v2-done"));
        let v2_hash = v2.cases().cases_hash().clone();
        w.eng.adopt_spec(v2, None).unwrap();
        w.eng
            .move_cases(&[CaseMove::plain(outcome.clone())])
            .unwrap();
        assert_eq!(w.eng.snapshot(&conv).unwrap().spec_version(), &v1_hash);
        assert_eq!(w.eng.snapshot(&outcome).unwrap().spec_version(), &v2_hash);

        let followup = opened_id(&w.answer(&outcome, "FollowUp").unwrap());
        assert_eq!(w.eng.snapshot(&followup).unwrap().parent(), Some(&conv));
        assert_eq!(w.eng.snapshot(&followup).unwrap().spec_version(), &v1_hash);

        w.answer(&followup, "Finish").unwrap();
        assert_eq!(
            w.eng.snapshot(&followup).unwrap().state().as_str(),
            "v1-done"
        );
        w.answer(&outcome, "Finish").unwrap();
        w.answer(&conv, "Finish").unwrap();
        assert_eq!(w.eng.snapshot(&conv).unwrap().phase(), CasePhase::Closed);
        w.replay_ok();
    }

    fn fallback_v2_with_helper(followup_final: &str, conv_needs_final: Option<&str>) -> Value {
        let mut s = fallback_spec(followup_final);
        s["roles"]["helper"] = json!({"view": "all"});
        s["roster"]["bindings"]["helper"] = json!({"by": "all"});
        s["protocols"]["outcome"]["steps"][0]["then"][0]["forRole"] = json!("helper");
        s["protocols"]["followup"]["steps"][0]["needs"] = json!([
            {"kind": "answer", "roles": ["helper"], "shape": "ans", "variants": ["Finish"]}
        ]);
        if let Some(state) = conv_needs_final {
            s["protocols"]["conv"]["steps"][1]["needs"][1] = json!({
                "kind": "children", "protocol": "followup", "condition": "ended-in", "state": state, "allowEmpty": true
            });
        } else {
            s["protocols"]["conv"]["steps"][1]["needs"][1] = json!({
                "kind": "children", "protocol": "followup", "condition": "ended", "allowEmpty": true
            });
        }
        s
    }

    #[test]
    fn mixed_version_fallback_missing_role_is_ineligible_and_refuses_atomically() {
        let v1_raw = fallback_spec("v1-done");
        let mut w = World::new(&v1_raw);
        let conv = w.root.clone();
        let outcome = opened_id(&w.answer(&conv, "Spawn").unwrap());

        let v2_raw = fallback_v2_with_helper("v2-done", Some("v2-done"));
        let v2 = admit(&v2_raw);
        let v2_hash = v2.cases().cases_hash().clone();
        w.eng.adopt_spec(v2, None).unwrap();
        w.eng
            .move_cases(&[CaseMove::plain(outcome.clone())])
            .unwrap();

        let cand = Candidate::Answer {
            variant: Some(String::from("FollowUp")),
        };
        assert!(!seat_variants(&w.eng, &w.lead, &outcome).contains(&String::from("FollowUp")));
        assert!(!next_step_names(&w.eng, &outcome).contains(&String::from("followup")));
        assert_eq!(
            w.eng
                .admission((&outcome, &w.lead), &cand)
                .unwrap_err()
                .code(),
            "UNSATISFIED_NEED"
        );

        let before_len = w.eng.store().read_all().unwrap().len();
        let before_snaps = w.eng.snapshots();
        let err = w.answer(&outcome, "FollowUp").unwrap_err();
        assert_eq!(err.code(), "UNSATISFIED_NEED");
        assert_eq!(w.eng.store().read_all().unwrap().len(), before_len);
        assert_eq!(w.eng.snapshots(), before_snaps);

        w.eng.move_cases(&[CaseMove::plain(conv.clone())]).unwrap();
        assert!(seat_variants(&w.eng, &w.lead, &outcome).contains(&String::from("FollowUp")));
        assert!(next_step_names(&w.eng, &outcome).contains(&String::from("followup")));
        assert!(matches!(
            w.eng.admission((&outcome, &w.lead), &cand).unwrap(),
            Admission::Step(s) if s.as_str() == "followup"
        ));
        let followup = opened_id(&w.answer(&outcome, "FollowUp").unwrap());
        assert_eq!(w.eng.snapshot(&followup).unwrap().parent(), Some(&conv));
        assert_eq!(w.eng.snapshot(&followup).unwrap().spec_version(), &v2_hash);
        assert_eq!(
            w.eng
                .snapshot(&followup)
                .unwrap()
                .for_role()
                .map(RoleName::as_str),
            Some("helper")
        );
        w.replay_ok();
    }

    #[test]
    fn mixed_version_automatic_under_skips_when_no_candidate_can_open_child() {
        let v1_raw = fallback_spec("v1-done");
        let mut w = World::new(&v1_raw);
        let conv = w.root.clone();
        let outcome = opened_id(&w.answer(&conv, "Spawn").unwrap());

        let mut v2_raw = fallback_v2_with_helper("v2-done", Some("v2-done"));
        v2_raw["protocols"]["outcome"]["states"] = json!(["open", "spawned", "done"]);
        v2_raw["protocols"]["outcome"]["steps"] = json!([
            {"name": "auto-followup", "from": "open", "to": "spawned", "needs": [], "then": [
                {"kind": "open-child", "protocol": "followup", "under": "conv", "forRole": "helper", "dataMap": {"title": {"$field": "title"}}}
            ]},
            {"name": "finish-open", "from": "open", "to": "done", "needs": [lead_ans("Finish")], "then": []},
            {"name": "finish-spawned", "from": "spawned", "to": "done", "needs": [lead_ans("Finish")], "then": []}
        ]);
        w.eng.adopt_spec(admit(&v2_raw), None).unwrap();
        w.eng
            .move_cases(&[CaseMove::plain(outcome.clone())])
            .unwrap();

        assert_eq!(w.eng.snapshot(&outcome).unwrap().state().as_str(), "open");
        assert!(!next_step_names(&w.eng, &outcome).contains(&String::from("auto-followup")));
        w.replay_ok();
    }

    #[test]
    fn mixed_version_fallback_data_schema_mismatch_is_ineligible_and_refuses_atomically() {
        let v1_raw = fallback_spec("v1-done");
        let mut w = World::new(&v1_raw);
        let conv = w.root.clone();
        let outcome = opened_id(&w.answer(&conv, "Spawn").unwrap());

        let mut v2_raw = fallback_spec("v2-done");
        v2_raw["schemas"]["followup-data"] = json!({
            "kind": "struct",
            "fields": {
                "title": {"schema": {"kind": "ref", "schema": "str"}},
                "tag": {"schema": {"kind": "ref", "schema": "str"}}
            }
        });
        v2_raw["protocols"]["followup"]["data"] = json!("followup-data");
        v2_raw["protocols"]["outcome"]["steps"][0]["then"][0]["dataMap"] = json!({
            "title": {"$field": "title"},
            "tag": {"$literal": "urgent"}
        });
        w.eng.adopt_spec(admit(&v2_raw), None).unwrap();
        w.eng
            .move_cases(&[CaseMove::plain(outcome.clone())])
            .unwrap();

        let cand = Candidate::Answer {
            variant: Some(String::from("FollowUp")),
        };
        assert!(!seat_variants(&w.eng, &w.lead, &outcome).contains(&String::from("FollowUp")));
        assert!(!next_step_names(&w.eng, &outcome).contains(&String::from("followup")));
        assert_eq!(
            w.eng
                .admission((&outcome, &w.lead), &cand)
                .unwrap_err()
                .code(),
            "UNSATISFIED_NEED"
        );
        let before_len = w.eng.store().read_all().unwrap().len();
        let err = w.answer(&outcome, "FollowUp").unwrap_err();
        assert_eq!(err.code(), "UNSATISFIED_NEED");
        assert_eq!(w.eng.store().read_all().unwrap().len(), before_len);
        w.replay_ok();
    }

    #[test]
    fn mixed_version_compatible_adopted_under_opens_with_new_role_on_adopted_spec() {
        let mut v1_raw = fallback_spec("v1-done");
        v1_raw["protocols"]["conv"]["steps"][1]["needs"][1] = json!({
            "kind": "children", "protocol": "followup", "condition": "ended", "allowEmpty": true
        });
        let v1_hash = admit(&v1_raw).cases().cases_hash().clone();
        let mut w = World::new(&v1_raw);
        let conv = w.root.clone();
        let outcome = opened_id(&w.answer(&conv, "Spawn").unwrap());

        let v2_raw = fallback_v2_with_helper("v2-done", None);
        let v2 = admit(&v2_raw);
        let v2_hash = v2.cases().cases_hash().clone();
        w.eng.adopt_spec(v2, None).unwrap();
        w.eng
            .move_cases(&[CaseMove::plain(outcome.clone())])
            .unwrap();
        assert_eq!(w.eng.snapshot(&conv).unwrap().spec_version(), &v1_hash);
        assert_eq!(w.eng.snapshot(&outcome).unwrap().spec_version(), &v2_hash);

        let cand = Candidate::Answer {
            variant: Some(String::from("FollowUp")),
        };
        assert!(seat_variants(&w.eng, &w.lead, &outcome).contains(&String::from("FollowUp")));
        assert!(next_step_names(&w.eng, &outcome).contains(&String::from("followup")));
        assert!(matches!(
            w.eng.admission((&outcome, &w.lead), &cand).unwrap(),
            Admission::Step(s) if s.as_str() == "followup"
        ));
        let followup = opened_id(&w.answer(&outcome, "FollowUp").unwrap());
        assert_eq!(w.eng.snapshot(&followup).unwrap().parent(), Some(&conv));
        assert_eq!(w.eng.snapshot(&followup).unwrap().spec_version(), &v2_hash);
        assert_eq!(
            w.eng
                .snapshot(&followup)
                .unwrap()
                .for_role()
                .map(RoleName::as_str),
            Some("helper")
        );
        w.replay_ok();
    }

    #[test]
    fn replay_rejects_forged_parent_on_under_child_open() {
        let mut w = World::new(&base_spec());
        let root = w.root.clone();
        let outcome = opened_id(&w.answer(&root, "Spawn").unwrap());
        let esc = opened_id(&w.answer(&outcome, "Escalate").unwrap());
        w.answer(&esc, "FollowUp").unwrap();

        let mut stored: Vec<StoredEntry> = w.eng.store().read_all().unwrap();
        let last_open = stored
            .iter_mut()
            .rev()
            .find(|e| e.kind == "case-opened")
            .unwrap();
        let mut payload: Value = serde_json::from_str(&last_open.payload.to_json_string()).unwrap();
        payload["parent"] = json!(esc.as_str());
        last_open.payload = parse_exact_json(&payload.to_string()).unwrap();

        let forged =
            MemoryTrailStore::from_parts(w.eng.store().read_spec_artifacts().unwrap(), stored);
        let err = replay_from_store(&forged, &ValidatorRegistry::new()).unwrap_err();
        assert!(matches!(err, ReplayError::UnjustifiedChildOpen { .. }));
    }
}

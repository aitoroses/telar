#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        CasePhase, DebtSubject, Engine, EngineError, ReplayError, replay_from_store,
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

    #[test]
    fn under_with_no_matching_open_ancestor_refuses_atomically() {
        let mut w = World::new(&base_spec());
        let root = w.root.clone();
        let before_len = w.eng.store().read_all().unwrap().len();
        let before_snaps = w.eng.snapshots();
        let err = w.answer(&root, "FollowUp").unwrap_err();
        assert!(matches!(
            err,
            EngineError::Replay(ReplayError::UnjustifiedEffect { .. })
        ));
        assert_eq!(w.eng.store().read_all().unwrap().len(), before_len);
        assert_eq!(w.eng.snapshots(), before_snaps);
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

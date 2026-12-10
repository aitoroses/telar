#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{CasePhase, DebtSubject, Engine, seat_is_actionable};
    use telar_core::protocol::{
        DataMap, InstallationSpec, ProtocolName, RoleName, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::SeatKey;
    use telar_core::trail::{Fact::CaseOpened, MemoryTrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    #[expect(
        clippy::too_many_lines,
        reason = "protocol spec is unavoidably verbose"
    )]
    fn spec_json() -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "child-completion-test",
            "schemas": {
                "obj": {"kind": "struct", "fields": {}},
                "parent-ans": {"kind": "union", "tag": "_tag", "variants": {
                    "Close": {"kind": "struct", "fields": {}}
                }},
                "child-ans": {"kind": "union", "tag": "_tag", "variants": {
                    "Complete": {"kind": "struct", "fields": {}}
                }}
            },
            "classes": {},
            "roles": {"owner": {"view": "all"}},
            "checks": {},
            "actions": {},
            "root": "parent",
            "protocols": {
                "parent": {
                    "guide": "Parent",
                    "states": ["init", "wait", "done"],
                    "start": "init",
                    "final": ["done"],
                    "data": "obj",
                    "children": ["child"],
                    "steps": [
                        {
                            "name": "open",
                            "from": "init",
                            "to": "wait",
                            "needs": [],
                            "then": [{"kind": "open-child", "protocol": "child", "forRole": "owner", "dataMap": {}}]
                        },
                        {
                            "name": "close",
                            "from": "wait",
                            "to": "done",
                            "needs": [{"kind": "answer", "roles": ["owner"], "shape": "parent-ans", "variants": ["Close"]}],
                            "then": []
                        }
                    ]
                },
                "child": {
                    "guide": "Child",
                    "states": ["init", "done"],
                    "start": "init",
                    "final": ["done"],
                    "data": "obj",
                    "children": [],
                    "steps": [
                        {
                            "name": "complete",
                            "from": "init",
                            "to": "done",
                            "needs": [{"kind": "answer", "roles": ["owner"], "shape": "child-ans", "variants": ["Complete"]}],
                            "then": [{"kind": "emit-message", "messageKind": "child-completed", "toRole": "owner"}]
                        }
                    ]
                }
            },
            "messages": {
                "child-completed": {
                    "template": "Child completed",
                    "ack": {"kind": "none"},
                    "payload": "obj"
                }
            },
            "roster": {
                "seating": {},
                "bindings": {"owner": {"by": "all"}},
                "caps": {},
                "grants": {}
            }
        })
    }

    fn new_engine() -> Eng {
        let spec = InstallationSpec::from_json(&spec_json().to_string()).unwrap();
        Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn data_map(v: &Value) -> DataMap {
        parse_exact_json(&v.to_string())
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "test setup requires protocol spec")]
    fn child_completion_message_actionable_when_parent_open() {
        let mut engine = new_engine();
        let owner = engine
            .bind_seat(RoleName::new("owner").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;

        let opened = engine
            .open_case(&ProtocolName::new("parent").unwrap(), data_map(&json!({})))
            .unwrap();
        let parent = opened.case_id;

        let child = opened
            .entries
            .iter()
            .find_map(|e| {
                if let CaseOpened {
                    case_id,
                    parent: parent_opt,
                    ..
                } = e.fact()
                {
                    (parent_opt.as_ref() == Some(&parent)).then(|| case_id.clone())
                } else {
                    None
                }
            })
            .unwrap();

        engine
            .submit_answer(
                &owner,
                engine
                    .admit_answer(
                        &child,
                        &owner,
                        DebtSubject::State,
                        &data_map(&json!({"_tag": "Complete"})),
                    )
                    .unwrap(),
            )
            .unwrap();

        assert_eq!(engine.snapshot(&child).unwrap().phase(), CasePhase::Closed);
        assert_eq!(engine.snapshot(&parent).unwrap().phase(), CasePhase::Open);

        let messages = engine.seat_messages(&owner);
        let completion = messages
            .iter()
            .find(|m| m.message_kind.as_str() == "child-completed")
            .unwrap();

        assert!(completion.is_unread());
        assert_eq!(completion.case_phase, CasePhase::Closed);
        assert_eq!(completion.parent_phase, Some(CasePhase::Open));
        assert!(completion.is_actionable_unread());

        let debts = engine.seat_debts(&owner);
        assert!(
            seat_is_actionable(&debts, &messages),
            "seat should be actionable when parent is open and child completion message is unread"
        );
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "test setup requires protocol spec")]
    fn child_completion_message_not_actionable_when_parent_closed() {
        let mut engine = new_engine();
        let owner = engine
            .bind_seat(RoleName::new("owner").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;

        let opened = engine
            .open_case(&ProtocolName::new("parent").unwrap(), data_map(&json!({})))
            .unwrap();
        let parent = opened.case_id;

        let child = opened
            .entries
            .iter()
            .find_map(|e| {
                if let CaseOpened {
                    case_id,
                    parent: parent_opt,
                    ..
                } = e.fact()
                {
                    (parent_opt.as_ref() == Some(&parent)).then(|| case_id.clone())
                } else {
                    None
                }
            })
            .unwrap();

        engine
            .submit_answer(
                &owner,
                engine
                    .admit_answer(
                        &child,
                        &owner,
                        DebtSubject::State,
                        &data_map(&json!({"_tag": "Complete"})),
                    )
                    .unwrap(),
            )
            .unwrap();

        engine
            .submit_answer(
                &owner,
                engine
                    .admit_answer(
                        &parent,
                        &owner,
                        DebtSubject::State,
                        &data_map(&json!({"_tag": "Close"})),
                    )
                    .unwrap(),
            )
            .unwrap();

        assert_eq!(engine.snapshot(&parent).unwrap().phase(), CasePhase::Closed);

        let messages = engine.seat_messages(&owner);
        let completion = messages
            .iter()
            .find(|m| m.message_kind.as_str() == "child-completed")
            .unwrap();

        assert!(completion.is_unread());
        assert_eq!(completion.parent_phase, Some(CasePhase::Closed));
        assert!(!completion.is_actionable_unread());

        let debts = engine.seat_debts(&owner);
        assert!(
            !seat_is_actionable(&debts, &messages),
            "seat should not be actionable when both parent and child are closed (preserves PR #513)"
        );
    }
}

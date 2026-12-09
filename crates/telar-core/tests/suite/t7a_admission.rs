#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::{
        ArgValue, CaseField, CauseField, CheckId, CheckKind, EffectSpec, EvaluatorId, FieldName,
        InstallationSpec, LabelValue, ManagedFieldSource, NeedSpec, ProtocolName, RecordDataSource,
        RoleName, SeatField, SpecProblem, SpecProblemKind, StoredInstallationSpec,
        parse_strict_json,
    };

    const BASE: &str = r#"{
      "format": "telar.spec/1",
      "name": "t7a-judgment",
      "schemas": {
        "str": {"kind": "string", "nonEmpty": true},
        "answer": {"kind": "struct", "fields": {"text": {"schema": {"kind": "ref", "schema": "str"}}}},
        "check-args": {"kind": "struct", "fields": {"input": {"schema": {"kind": "ref", "schema": "str"}}}},
        "open-data": {"kind": "struct", "fields": {"input": {"schema": {"kind": "ref", "schema": "str"}}}},
        "data": {"kind": "struct", "fields": {"input": {"schema": {"kind": "ref", "schema": "str"}}, "inputHash": {"schema": {"kind": "ref", "schema": "str"}, "optional": true}, "who": {"schema": {"kind": "ref", "schema": "str"}, "optional": true}, "cause": {"schema": {"kind": "ref", "schema": "str"}, "optional": true}, "count": {"schema": {"kind": "number", "integer": true}, "optional": true}}}
      },
      "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
      "roles": {
        "lead": {"view": "all", "seatLabels": {"rung": ["cheap", "strong"], "tier": ["a"]}},
        "other": {"view": "all"}
      },
      "checks": {
        "std.ladder": {"input": "check-args", "evaluator": "telar.std/ladder/1"},
        "guild.majority": {"input": "check-args", "evaluator": "guild.majority"},
        "world.ci": {"input": "check-args"}
      },
      "actions": {},
      "messages": {},
      "root": "judge",
      "protocols": { "judge": {
        "states": ["asking", "deciding", "done"],
        "start": "asking",
        "final": ["done"],
        "data": "data",
        "openData": "open-data",
        "engineManagedFields": {"inputHash": {"digestOf": "input", "allowFromParentEffect": false}, "who": {"allowFromParentEffect": false}, "cause": {"allowFromParentEffect": false}},
        "children": [],
        "steps": [
          {"name": "ask", "from": "asking", "to": "deciding", "needs": [{"kind": "answer", "roles": ["lead"], "shape": "answer", "seatLabel": {"key": "rung", "values": ["cheap"]}}], "then": [{"kind": "record-data", "mode": "set", "targetField": "who", "value": {"$seat": "id"}}, {"kind": "record-data", "mode": "set", "targetField": "cause", "value": {"$cause": "fact"}}, {"kind": "record-data", "mode": "set", "targetField": "who", "value": {"$seat": "role"}}]},
          {"name": "decide", "from": "deciding", "to": "done", "needs": [{"kind": "check", "check": "std.ladder", "args": {"input": {"$field": "input"}}}], "then": []}
        ]
      } },
      "roster": {"seating": {}, "caps": {}, "grants": {}}
    }"#;

    fn base() -> Value {
        parse_strict_json(BASE).unwrap()
    }

    fn admit(spec: &Value) -> Result<InstallationSpec, Vec<SpecProblem>> {
        StoredInstallationSpec::from_json_str(&spec.to_string())
            .and_then(StoredInstallationSpec::admit)
    }

    const STEP0: &str = "/protocols/judge/steps/0";
    const STEP1: &str = "/protocols/judge/steps/1";

    fn refused(pointer: &str, value: Value) -> Vec<SpecProblem> {
        let mut spec = base();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        spec.pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(key.to_owned(), value);
        admit(&spec).unwrap_err()
    }

    fn assert_refused_at(pointer: &str, value: Value, path: &str, kind: SpecProblemKind) {
        let problems = refused(pointer, value);
        let found = problems.iter().find(|p| p.path == path);
        assert_eq!(found.map(|p| p.kind), Some(kind), "{path}: {problems:?}");
    }

    #[test]
    fn checks_decode_as_observed_or_computed_with_the_evaluator_decided_once() {
        let spec = admit(&base()).unwrap();
        let kind = |id: &str| {
            spec.cases().checks()[&CheckId::new(id).unwrap()]
                .kind
                .clone()
        };
        assert_eq!(kind("world.ci"), CheckKind::Observed);
        assert_eq!(
            kind("std.ladder"),
            CheckKind::Computed(EvaluatorId::new("telar.std/ladder/1").unwrap())
        );
        assert!(matches!(
            kind("guild.majority"),
            CheckKind::Computed(EvaluatorId::Plugin(_))
        ));
        assert!(matches!(
            kind("std.ladder"),
            CheckKind::Computed(EvaluatorId::Std(_))
        ));
    }

    #[test]
    fn seat_label_seat_cause_and_digest_of_decode() {
        let spec = admit(&base()).unwrap();
        let cases = spec.cases();
        let proto = &cases.protocols()[&ProtocolName::new("judge").unwrap()];
        let NeedSpec::Answer { seat_label, .. } = &proto.steps[0].needs[0] else {
            panic!("expected an answer need");
        };
        let label = seat_label.as_ref().unwrap();
        let values: Vec<&str> = label.values().iter().map(LabelValue::as_str).collect();
        assert_eq!((label.key().as_str(), values), ("rung", vec!["cheap"]));
        let labels = |role: &str| &cases.role_seat_labels()[&RoleName::new(role).unwrap()];
        assert!(labels("lead").admits(label));
        assert!(!labels("other").admits(label));
        let sources: Vec<&ArgValue> = proto.steps[0]
            .then
            .iter()
            .filter_map(|e| match e {
                EffectSpec::RecordData {
                    source: RecordDataSource::Value(arg),
                    ..
                } => Some(arg),
                EffectSpec::RecordData { .. }
                | EffectSpec::OpenChild { .. }
                | EffectSpec::EmitMessage { .. }
                | EffectSpec::CallAction { .. }
                | EffectSpec::CancelChildren { .. } => None,
            })
            .collect();
        let expected = [
            ArgValue::Seat(SeatField::Id),
            ArgValue::Cause(CauseField::Fact),
            ArgValue::Seat(SeatField::Role),
        ];
        assert_eq!(sources, expected.iter().collect::<Vec<_>>());
        let policy = &proto.engine_managed_fields["inputHash"];
        assert_eq!(
            policy.source,
            ManagedFieldSource::DigestOf(FieldName::new("input").unwrap())
        );
    }

    #[test]
    fn seat_or_cause_without_an_answer_need_or_in_check_args_is_refused() {
        for source in [json!({ "$seat": "id" }), json!({ "$cause": "fact" })] {
            let effect = json!([
                { "kind": "record-data", "mode": "set", "targetField": "who", "value": source }
            ]);
            let path = "protocols.judge.steps[1].then[0].value";
            assert_refused_at(
                &format!("{STEP1}/then"),
                effect,
                path,
                SpecProblemKind::SchemaViolation,
            );
            assert_refused_at(
                &format!("{STEP1}/needs/0/args/input"),
                source,
                "protocols.judge.steps[1].needs[0].args.input",
                SpecProblemKind::SchemaViolation,
            );
        }
    }

    type Refusal = (String, Value, String, String);

    const REFUSALS: &str = r#"[
      ["/protocols/judge/steps/0/needs/0/seatLabel/values", ["cheap", "medium"], "protocols.judge.steps[0].needs[0].seatLabel.values", "unknown"],
      ["/protocols/judge/steps/0/needs/0/seatLabel/key", "model", "protocols.judge.steps[0].needs[0].seatLabel.key", "unknown"],
      ["/protocols/judge/steps/0/needs/0/roles", ["lead", "other"], "protocols.judge.steps[0].needs[0].seatLabel.key", "unknown"],
      ["/protocols/judge/engineManagedFields/inputHash/digestOf", "missing", "protocols.judge.engineManagedFields.inputHash.digestOf", "unknown"],
      ["/schemas/open-data/fields/inputHash", {"schema": {"kind": "ref", "schema": "str"}}, "protocols.judge.openData", "violation"],
      ["/protocols/judge/engineManagedFields/inputHash/allowFromParentEffect", true, "protocols.judge.engineManagedFields.inputHash.allowFromParentEffect", "violation"],
      ["/protocols/judge/engineManagedFields/inputHash/default", "x", "protocols.judge.engineManagedFields.inputHash.digestOf", "violation"],
      ["/protocols/judge/engineManagedFields/inputHash/digestOf", "inputHash", "protocols.judge.engineManagedFields.inputHash.digestOf", "violation"],
      ["/protocols/judge/engineManagedFields/who", {"digestOf": "inputHash"}, "protocols.judge.engineManagedFields.who.digestOf", "violation"],
      ["/protocols/judge/engineManagedFields/count", {"digestOf": "input"}, "protocols.judge.engineManagedFields.count", "violation"]
    ]"#;

    #[test]
    fn seat_label_and_digest_of_refusals() {
        let cases: Vec<Refusal> = serde_json::from_str(REFUSALS).unwrap();
        for (pointer, value, path, kind) in cases {
            let kind = match kind.as_str() {
                "unknown" => SpecProblemKind::UnknownReference,
                _ => SpecProblemKind::SchemaViolation,
            };
            assert_refused_at(&pointer, value, &path, kind);
        }
    }

    #[test]
    fn seat_label_values_must_be_non_empty_unique_identifiers() {
        let at = "protocols.judge.steps[0].needs[0].seatLabel";
        for values in [json!([]), json!(["cheap", "cheap"]), json!(["Cheap"])] {
            let problems = refused(&format!("{STEP0}/needs/0/seatLabel/values"), values);
            assert!(
                problems.iter().any(|p| p.path.starts_with(at)),
                "{problems:?}"
            );
        }
    }

    #[test]
    fn an_evaluator_must_be_a_std_or_a_plugin_id() {
        for evaluator in ["majority", "Guild.Majority", "telar.std/ladder", "a.b.c"] {
            let problems = refused("/checks/guild.majority/evaluator", json!(evaluator));
            let found = problems
                .iter()
                .any(|p| p.path.starts_with("checks.guild.majority.evaluator"));
            assert!(found, "{evaluator}: {problems:?}");
        }
    }

    #[test]
    fn a_step_cannot_write_a_digest_of_field() {
        let problems = refused(&format!("{STEP0}/then/0/targetField"), json!("inputHash"));
        let found = problems.iter().any(|p| {
            p.path.starts_with("protocols.judge.steps[0].then[0]") && p.message.contains("digestOf")
        });
        assert!(found, "{problems:?}");
    }

    #[test]
    fn case_id_is_admitted_on_automatic_steps_and_check_args() {
        let mut spec = base();
        spec["protocols"]["judge"]["steps"][1]["needs"][0]["args"]["input"] =
            json!({ "$case": "id" });
        spec["protocols"]["judge"]["steps"][1]["then"] = json!([
            { "kind": "record-data", "mode": "set", "targetField": "who", "value": { "$case": "id" } }
        ]);
        let admitted = admit(&spec).unwrap();
        let proto = &admitted.cases().protocols()[&ProtocolName::new("judge").unwrap()];
        let step1 = &proto.steps[1];
        let NeedSpec::Check { args, .. } = &step1.needs[0] else {
            panic!("expected check need");
        };
        assert_eq!(args.get("input"), Some(&ArgValue::Case(CaseField::Id)));
        let EffectSpec::RecordData {
            source: RecordDataSource::Value(arg),
            ..
        } = &step1.then[0]
        else {
            panic!("expected record-data value");
        };
        assert_eq!(arg, &ArgValue::Case(CaseField::Id));
    }

    #[test]
    fn case_arg_rejects_fields_other_than_id() {
        for bad in [
            json!({ "$case": "state" }),
            json!({ "$case": "parent" }),
            json!({ "$case": "protocol" }),
            json!({ "$case": 1 }),
        ] {
            let problems = refused(&format!("{STEP1}/needs/0/args/input"), bad.clone());
            assert!(
                problems.iter().any(|p| p.path.contains("$case")),
                "{bad}: {problems:?}"
            );
        }
    }
}

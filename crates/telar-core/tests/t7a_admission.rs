#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::{
        ArgValue, CasesSpec, CauseField, CheckId, CheckKind, EffectSpec, EvaluatorId,
        InstallationSpec, LabelValue, ManagedFieldSource, NeedSpec, ProtocolName, RecordDataSource,
        RoleName, SeatField, SpecProblem, SpecProblemKind, StoredInstallationSpec,
        parse_strict_json,
    };

    const BASE: &str = r#"{
      "format": "telar.spec/1",
      "name": "t7a-judgment",
      "governedBy": "ops",
      "schemas": {
        "str": { "kind": "string", "nonEmpty": true },
        "answer": { "kind": "struct", "fields": { "text": { "schema": { "kind": "ref", "schema": "str" } } } },
        "check-args": { "kind": "struct", "fields": { "input": { "schema": { "kind": "ref", "schema": "str" } } } },
        "open-data": { "kind": "struct", "fields": { "input": { "schema": { "kind": "ref", "schema": "str" } } } },
        "data": { "kind": "struct", "fields": {
          "input": { "schema": { "kind": "ref", "schema": "str" } },
          "inputHash": { "schema": { "kind": "ref", "schema": "str" }, "optional": true },
          "who": { "schema": { "kind": "ref", "schema": "str" }, "optional": true },
          "cause": { "schema": { "kind": "ref", "schema": "str" }, "optional": true },
          "count": { "schema": { "kind": "number", "integer": true }, "optional": true }
        } }
      },
      "classes": { "ops": { "authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false } },
      "roles": {
        "lead": { "view": "all", "seatLabels": { "rung": ["cheap", "strong"], "tier": ["a"] } },
        "other": { "view": "all" }
      },
      "checks": {
        "std.ladder": { "input": "check-args", "evaluator": "telar.std/ladder/1" },
        "guild.majority": { "input": "check-args", "evaluator": "guild.majority" },
        "world.ci": { "input": "check-args" }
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
        "engineManagedFields": {
          "inputHash": { "digestOf": "input", "allowFromParentEffect": false },
          "who": { "allowFromParentEffect": false },
          "cause": { "allowFromParentEffect": false }
        },
        "children": [],
        "steps": [
          { "name": "ask", "from": "asking", "to": "deciding",
            "needs": [ { "kind": "answer", "roles": ["lead"], "shape": "answer",
                         "seatLabel": { "key": "rung", "values": ["cheap"] } } ],
            "then": [
              { "kind": "record-data", "mode": "set", "targetField": "who", "value": { "$seat": "id" } },
              { "kind": "record-data", "mode": "set", "targetField": "cause", "value": { "$cause": "fact" } }
            ] },
          { "name": "decide", "from": "deciding", "to": "done",
            "needs": [ { "kind": "check", "check": "std.ladder", "args": { "input": { "$field": "input" } } } ],
            "then": [] }
        ]
      } },
      "roster": { "seating": {}, "caps": {}, "grants": {} }
    }"#;

    fn base() -> Value {
        parse_strict_json(BASE).unwrap()
    }

    fn refuse(spec: &Value) -> Vec<SpecProblem> {
        StoredInstallationSpec::from_json_str(&spec.to_string())
            .unwrap()
            .admit()
            .unwrap_err()
    }

    fn refused_at(spec: &Value, path: &str) -> SpecProblem {
        let problems = refuse(spec);
        problems
            .iter()
            .find(|p| p.path == path)
            .unwrap_or_else(|| panic!("no problem at {path}: {problems:?}"))
            .clone()
    }

    fn judge(spec: &mut Value) -> &mut Value {
        &mut spec["protocols"]["judge"]
    }

    fn cases() -> CasesSpec {
        InstallationSpec::from_json(BASE).unwrap().cases().clone()
    }

    #[test]
    fn checks_decode_as_observed_or_computed_with_the_evaluator_decided_once() {
        let cases = cases();
        let kind = |id: &str| cases.checks()[&CheckId::new(id).unwrap()].kind.clone();
        assert_eq!(kind("world.ci"), CheckKind::Observed);
        assert_eq!(
            kind("std.ladder"),
            CheckKind::Computed(EvaluatorId::new("telar.std/ladder/1").unwrap())
        );
        let plugin = kind("guild.majority");
        assert!(matches!(
            plugin,
            CheckKind::Computed(EvaluatorId::Plugin(_))
        ));
        assert!(matches!(
            kind("std.ladder"),
            CheckKind::Computed(EvaluatorId::Std(_))
        ));
    }

    #[test]
    fn an_answer_need_decodes_its_seat_label_and_roles_decode_their_label_sets() {
        let cases = cases();
        let proto = &cases.protocols()[&ProtocolName::new("judge").unwrap()];
        let NeedSpec::Answer { seat_label, .. } = &proto.steps[0].needs[0] else {
            panic!("expected an answer need");
        };
        let label = seat_label.as_ref().unwrap();
        assert_eq!(label.key().as_str(), "rung");
        let values: Vec<&str> = label.values().iter().map(LabelValue::as_str).collect();
        assert_eq!(values, ["cheap"]);
        let lead = &cases.role_seat_labels()[&RoleName::new("lead").unwrap()];
        assert!(lead.admits(label));
        let other = &cases.role_seat_labels()[&RoleName::new("other").unwrap()];
        assert!(!other.admits(label));
    }

    #[test]
    fn seat_and_cause_decode_in_effects_and_digest_of_decodes_on_the_managed_field() {
        let cases = cases();
        let proto = &cases.protocols()[&ProtocolName::new("judge").unwrap()];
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
                | EffectSpec::CallAction { .. } => None,
            })
            .collect();
        assert_eq!(
            sources,
            [
                &ArgValue::Seat(SeatField::Id),
                &ArgValue::Cause(CauseField::Fact)
            ]
        );
        let policy = &proto.engine_managed_fields["inputHash"];
        let ManagedFieldSource::DigestOf(source) = &policy.source else {
            panic!("expected digestOf");
        };
        assert_eq!(source.as_str(), "input");
    }

    #[test]
    fn seat_role_is_admitted_beside_seat_id() {
        let mut spec = base();
        judge(&mut spec)["steps"][0]["then"][0]["value"] = json!({ "$seat": "role" });
        assert!(
            StoredInstallationSpec::from_json_str(&spec.to_string())
                .unwrap()
                .admit()
                .is_ok()
        );
    }

    #[test]
    fn seat_or_cause_without_an_answer_need_is_refused() {
        for (source, path) in [
            (
                json!({ "$seat": "id" }),
                "protocols.judge.steps[1].then[0].value",
            ),
            (
                json!({ "$cause": "fact" }),
                "protocols.judge.steps[1].then[0].value",
            ),
        ] {
            let mut spec = base();
            judge(&mut spec)["steps"][1]["then"] = json!([
                { "kind": "record-data", "mode": "set", "targetField": "who", "value": source }
            ]);
            let problem = refused_at(&spec, path);
            assert_eq!(problem.kind, SpecProblemKind::SchemaViolation);
            assert!(problem.message.contains("answer need"), "{problem}");
        }
    }

    #[test]
    fn seat_or_cause_in_check_args_is_refused() {
        for source in [json!({ "$seat": "id" }), json!({ "$cause": "fact" })] {
            let mut spec = base();
            judge(&mut spec)["steps"][1]["needs"][0]["args"]["input"] = source;
            let problem = refused_at(&spec, "protocols.judge.steps[1].needs[0].args.input");
            assert_eq!(problem.kind, SpecProblemKind::SchemaViolation);
        }
    }

    #[test]
    fn seat_label_key_or_value_not_admitted_by_every_answering_role_is_refused() {
        let mut value = base();
        judge(&mut value)["steps"][0]["needs"][0]["seatLabel"]["values"] =
            json!(["cheap", "medium"]);
        refused_at(&value, "protocols.judge.steps[0].needs[0].seatLabel.values");

        let mut key = base();
        judge(&mut key)["steps"][0]["needs"][0]["seatLabel"]["key"] = json!("model");
        refused_at(&key, "protocols.judge.steps[0].needs[0].seatLabel.key");

        let mut unlabelled = base();
        judge(&mut unlabelled)["steps"][0]["needs"][0]["roles"] = json!(["lead", "other"]);
        refused_at(
            &unlabelled,
            "protocols.judge.steps[0].needs[0].seatLabel.key",
        );
    }

    #[test]
    fn seat_label_values_must_be_non_empty_and_unique_identifiers() {
        for values in [json!([]), json!(["cheap", "cheap"]), json!(["Cheap"])] {
            let mut spec = base();
            judge(&mut spec)["steps"][0]["needs"][0]["seatLabel"]["values"] = values;
            let problems = refuse(&spec);
            assert!(
                problems.iter().any(|p| p
                    .path
                    .starts_with("protocols.judge.steps[0].needs[0].seatLabel.values")),
                "{problems:?}"
            );
        }
    }

    #[test]
    fn digest_of_naming_an_undeclared_field_is_refused() {
        let mut spec = base();
        judge(&mut spec)["engineManagedFields"]["inputHash"]["digestOf"] = json!("missing");
        let problem = refused_at(
            &spec,
            "protocols.judge.engineManagedFields.inputHash.digestOf",
        );
        assert_eq!(problem.kind, SpecProblemKind::UnknownReference);
    }

    #[test]
    fn digest_of_in_open_data_is_refused() {
        let mut spec = base();
        spec["schemas"]["open-data"]["fields"]["inputHash"] =
            json!({ "schema": { "kind": "ref", "schema": "str" }, "optional": true });
        refused_at(&spec, "protocols.judge.openData");
    }

    #[test]
    fn digest_of_allowing_a_parent_effect_is_refused() {
        let mut spec = base();
        judge(&mut spec)["engineManagedFields"]["inputHash"]["allowFromParentEffect"] = json!(true);
        refused_at(
            &spec,
            "protocols.judge.engineManagedFields.inputHash.allowFromParentEffect",
        );
    }

    #[test]
    fn digest_of_is_refused_with_a_default_on_itself_or_on_another_digest() {
        let mut both = base();
        judge(&mut both)["engineManagedFields"]["inputHash"]["default"] = json!("x");
        refused_at(&both, "protocols.judge.engineManagedFields.inputHash");

        let mut selfish = base();
        judge(&mut selfish)["engineManagedFields"]["inputHash"]["digestOf"] = json!("inputHash");
        refused_at(
            &selfish,
            "protocols.judge.engineManagedFields.inputHash.digestOf",
        );

        let mut chained = base();
        judge(&mut chained)["engineManagedFields"]["who"] =
            json!({ "digestOf": "inputHash", "allowFromParentEffect": false });
        refused_at(&chained, "protocols.judge.engineManagedFields.who.digestOf");
    }

    #[test]
    fn digest_of_into_a_non_string_field_is_refused() {
        let mut spec = base();
        judge(&mut spec)["engineManagedFields"]["count"] =
            json!({ "digestOf": "input", "allowFromParentEffect": false });
        refused_at(&spec, "protocols.judge.engineManagedFields.count");
    }

    #[test]
    fn an_evaluator_must_be_a_std_or_a_plugin_id() {
        for evaluator in ["majority", "Guild.Majority", "telar.std/ladder", "a.b.c"] {
            let mut spec = base();
            spec["checks"]["guild.majority"]["evaluator"] = json!(evaluator);
            let problems = refuse(&spec);
            assert!(
                problems
                    .iter()
                    .any(|p| p.path.starts_with("checks.guild.majority.evaluator")),
                "{evaluator}: {problems:?}"
            );
        }
    }
}

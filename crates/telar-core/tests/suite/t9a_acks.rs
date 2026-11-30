#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        AckDecl, Attempt, CasesSpec, InstallationSpec, MessageField, MessageKindName, MissAction,
        MissArg, ProtocolName, RoleName, SpecProblem, SpecProblemKind, StoredInstallationSpec,
        ValidatorRegistry, builtin_ack_schema, parse_exact_json, validate_value,
    };

    const SPEC: &str = include_str!("../fixtures/t9a-acks.spec.json");

    fn spec() -> Value {
        serde_json::from_str(SPEC).unwrap()
    }

    fn admit(val: &Value) -> Result<InstallationSpec, Vec<SpecProblem>> {
        StoredInstallationSpec::from_json_str(&val.to_string())?.admit()
    }

    fn refused(ptr: &str, val: Option<Value>) -> Vec<SpecProblem> {
        let mut s = spec();
        let (p, k) = ptr.rsplit_once('/').unwrap();
        let obj = s.pointer_mut(p).unwrap().as_object_mut().unwrap();
        match val {
            Some(v) => obj.insert(k.to_owned(), v),
            None => obj.remove(k),
        };
        let text = s
            .to_string()
            .replace(r#""HALF""#, "5000.5")
            .replace(r#""NEAR_ONE""#, "0.99999999999999999");
        StoredInstallationSpec::from_json_str(&text)
            .and_then(StoredInstallationSpec::admit)
            .unwrap_err()
    }

    fn kind(s: &str) -> MessageKindName {
        MessageKindName::new(s).unwrap()
    }

    fn proto(s: &str) -> ProtocolName {
        ProtocolName::new(s).unwrap()
    }

    fn attempt(n: u32) -> Attempt {
        Attempt::new(n).unwrap()
    }

    #[test]
    fn attempt_lives_in_protocol_and_trail_re_exports_it() {
        use telar_core::trail::Attempt as TrailAttempt;
        let from_trail: TrailAttempt = Attempt::FIRST;
        assert_eq!(from_trail.next(), Attempt::new(2));
        assert_eq!(Attempt::new(u32::MAX).and_then(Attempt::next), None);
        assert_eq!(Attempt::new(0), None);
    }

    #[test]
    fn protocol_acks_override_message_kind_ack() {
        let inst = admit(&spec()).unwrap();
        let cases = inst.cases();
        let AckDecl::Answer {
            shape,
            within,
            on_miss,
        } = cases.effective_ack(&proto("work"), &kind("ask-brief"))
        else {
            panic!("work overrides ask-brief with an answer ack");
        };
        assert_eq!(shape.as_str(), "done-ans");
        assert_eq!(within.get(), 7_200_000);
        assert_eq!(on_miss.iter().count(), 1);
        let AckDecl::Read { within, on_miss } =
            cases.effective_ack(&proto("missed-ack"), &kind("ask-brief"))
        else {
            panic!("missed-ack keeps the message kind's read ack");
        };
        assert_eq!(within.get(), 14_400_000);
        assert!(matches!(
            on_miss.action_for(attempt(1)),
            Some(MissAction::Redeliver)
        ));
        let Some(MissAction::Open {
            protocol,
            for_role,
            data_map,
        }) = on_miss.action_for(attempt(2))
        else {
            panic!("attempt 2 opens a case");
        };
        assert_eq!(protocol, &proto("missed-ack"));
        assert_eq!(for_role, &RoleName::new("chief-of-staff").unwrap());
        assert_eq!(
            data_map.get("toRole"),
            Some(&MissArg::Message(MessageField::ToRole))
        );
        assert!(on_miss.action_for(attempt(3)).is_none());
        assert!(matches!(
            cases.effective_ack(&proto("work"), &kind("ping")),
            AckDecl::Answer { shape, .. } if shape.as_str() == "ack"
        ));
        assert_eq!(
            cases.effective_ack(&proto("work"), &kind("quiet")),
            &AckDecl::None
        );
    }

    fn assert_refused(ptr: &str, val: Option<Value>, want: &str) {
        let errs = refused(ptr, val);
        assert!(
            errs.iter().any(|e| e.path.starts_with(want)),
            "{ptr}: want a problem at {want}, got {errs:?}"
        );
    }

    const ASK: &str = "/messages/ask-brief/ack";
    const OPEN: &str = "/messages/ask-brief/ack/onMiss/1";
    const ASK_PATH: &str = "messages.ask-brief.ack";
    const OPEN_PATH: &str = "messages.ask-brief.ack.onMiss[1]";

    #[test]
    fn ack_deadline_and_policy_negatives() {
        let within = format!("{ASK}/within");
        for bad in [json!(0), json!("HALF"), json!("NEAR_ONE")] {
            assert_refused(&within, Some(bad), ASK_PATH);
        }
        assert_refused(&within, None, ASK_PATH);
        assert_refused(&format!("{ASK}/onMiss"), Some(json!([])), ASK_PATH);
        assert_refused(&format!("{OPEN}/kind"), Some(json!("page")), ASK_PATH);
        assert_refused(
            "/messages/quiet/ack/x",
            Some(json!(1)),
            "messages.quiet.ack",
        );
        let field = json!({ "$field": "x" });
        let work = "/protocols/work/acks/ask-brief/onMiss/0/dataMap/message";
        assert_refused(work, Some(field), "protocols.work.acks.ask-brief");
    }

    #[test]
    fn ack_reference_negatives() {
        let at = |k: &str| format!("{OPEN_PATH}.{k}");
        assert_refused(
            &format!("{OPEN}/protocol"),
            Some(json!("nowhere")),
            &at("protocol"),
        );
        assert_refused(
            &format!("{OPEN}/forRole"),
            Some(json!("nobody")),
            &at("forRole"),
        );
        let lit = json!({ "$literal": "x" });
        assert_refused(
            &format!("{OPEN}/dataMap/extra"),
            Some(lit),
            &at("dataMap.extra"),
        );
        assert_refused(&format!("{OPEN}/dataMap/messageKind"), None, &at("dataMap"));
        let bad_field = json!({ "$message": "payload" });
        assert_refused(
            &format!("{OPEN}/dataMap/message"),
            Some(bad_field),
            &at("dataMap.message"),
        );
        let missing = json!("missing-schema");
        assert_refused(
            "/messages/ping/ack/shape",
            Some(missing),
            "messages.ping.ack.shape",
        );
        let none = json!({ "kind": "none" });
        assert_refused(
            "/protocols/work/acks/nope",
            Some(none),
            "protocols.work.acks.nope",
        );
        let reserved = json!({ "kind": "struct", "fields": {} });
        assert_refused("/schemas/ack", Some(reserved), "schemas.ack");
    }

    #[test]
    fn open_miss_literal_that_does_not_fit_its_field_is_refused() {
        let at = format!("{OPEN_PATH}.dataMap.messageKind");
        let target = format!("{OPEN}/dataMap/messageKind");
        for bad in [json!({"$literal": 5}), json!({"$literal": ""})] {
            assert_refused(&target, Some(bad), &at);
        }
        let mut s = spec();
        s["messages"]["ask-brief"]["ack"]["onMiss"][1]["dataMap"]["messageKind"] =
            json!({"$literal": "late"});
        admit(&s).unwrap();
    }

    #[test]
    fn open_miss_message_field_that_is_not_a_string_is_refused() {
        let at = |k: &str| format!("{OPEN_PATH}.dataMap.{k}");
        let widen = |s: &mut Value, k: &str, schema: Value| {
            s["schemas"]["miss-data"]["fields"][k]["schema"] = schema;
        };
        let mut s = spec();
        widen(
            &mut s,
            "messageKind",
            json!({"kind": "number", "integer": true}),
        );
        widen(
            &mut s,
            "toRole",
            json!({"kind": "enum", "values": ["lead"]}),
        );
        let errs = admit(&s).unwrap_err();
        for k in ["messageKind", "toRole"] {
            assert!(errs.iter().any(|e| e.path == at(k)), "{k}: {errs:?}");
        }
        let roles = json!({"kind": "enum", "values": ["lead", "chief-of-staff"]});
        widen(&mut s, "toRole", roles);
        widen(
            &mut s,
            "messageKind",
            json!({"kind": "ref", "schema": "str"}),
        );
        admit(&s).unwrap();
    }

    #[test]
    fn open_miss_engine_id_aimed_at_a_field_it_cannot_always_fit_is_refused() {
        let id = format!("{OPEN_PATH}.dataMap.message");
        let case = "protocols.work.acks.ask-brief.onMiss[0].dataMap.message";
        let with = |schema: Value| {
            let mut s = spec();
            s["schemas"]["miss-data"]["fields"]["message"]["schema"] = schema;
            admit(&s)
        };
        let longest = "f-18446744073709551615".len();
        for narrow in [
            json!({"kind": "enum", "values": ["f-000001", "c-000001"]}),
            json!({"kind": "literal", "value": "c-000001"}),
            json!({"kind": "string", "maxLength": longest - 1}),
        ] {
            let errs = with(narrow.clone()).unwrap_err();
            for at in [id.as_str(), case] {
                assert!(
                    errs.iter().any(|e| e.path == at),
                    "{narrow} at {at}: {errs:?}"
                );
            }
        }
        with(json!({"kind": "string", "maxLength": longest})).unwrap();
        with(json!({"kind": "string", "nonEmpty": true})).unwrap();
    }

    #[test]
    fn within_is_read_from_the_exact_token() {
        let mut s = spec();
        s["messages"]["ask-brief"]["ack"]["within"] = json!("INTEGRAL");
        let text = s.to_string().replace(r#""INTEGRAL""#, "5000.0");
        let inst = StoredInstallationSpec::from_json_str(&text)
            .and_then(StoredInstallationSpec::admit)
            .unwrap();
        let AckDecl::Read { within, .. } = inst
            .cases()
            .effective_ack(&proto("missed-ack"), &kind("ask-brief"))
        else {
            panic!("read ack");
        };
        assert_eq!(within.get(), 5000);
    }

    #[test]
    fn builtin_ack_schema_validates_its_three_variants_only() {
        let schema = builtin_ack_schema();
        let schemas = BTreeMap::new();
        let validators = ValidatorRegistry::new();
        let check = |raw: &str| {
            let val = parse_exact_json(raw).unwrap();
            validate_value(&schema, &val, &schemas, &validators)
        };
        for ok in [
            r#"{"_tag":"Understood"}"#,
            r#"{"_tag":"WillDo"}"#,
            r#"{"_tag":"Cannot","reason":"busy"}"#,
        ] {
            assert!(check(ok).is_empty(), "{ok} should be valid");
        }
        for bad in [
            r#"{"_tag":"Cannot","reason":""}"#,
            r#"{"_tag":"Cannot"}"#,
            r#"{"_tag":"Cannot","reason":1}"#,
            r#"{"_tag":"Understood","extra":1}"#,
            r#"{"_tag":"WillDo","reason":"x"}"#,
            r#"{"_tag":"Other"}"#,
            "{}",
            r#""Understood""#,
        ] {
            assert!(!check(bad).is_empty(), "{bad} should be refused");
        }
    }

    #[test]
    fn open_miss_requires_unsourced_target_data_fields_even_with_open_data() {
        let mut s = spec();
        let str_ref = json!({"schema": {"kind": "ref", "schema": "str"}});
        s["schemas"]["miss-data"]["fields"]["source"] = str_ref;
        s["protocols"]["missed-ack"]["engineManagedFields"] =
            json!({"source": {"allowFromParentEffect": true}});
        let errs = admit(&s).unwrap_err();
        for want in [
            "messages.ask-brief.ack.onMiss[1].dataMap",
            "protocols.work.acks.ask-brief.onMiss[0].dataMap",
        ] {
            assert!(
                errs.iter().any(|e| e.path == want),
                "want missing required field at {want}, got {errs:?}"
            );
        }
        let lit = json!({"$literal": "escalation"});
        s["messages"]["ask-brief"]["ack"]["onMiss"][1]["dataMap"]["source"] = lit.clone();
        s["protocols"]["work"]["acks"]["ask-brief"]["onMiss"][0]["dataMap"]["source"] = lit;
        admit(&s).unwrap();
    }

    #[test]
    fn pinned_artifact_may_name_schema_ack_unless_an_answer_ack_uses_it() {
        let mut s = spec();
        s["schemas"]["ack"] = json!({"kind": "struct", "fields": {}});
        s["messages"]["ping"]["ack"] = json!({"kind": "none"});
        let fresh_errs = admit(&s).unwrap_err();
        assert!(
            fresh_errs
                .iter()
                .any(|e| e.path == "schemas.ack" && e.kind == SpecProblemKind::SchemaViolation),
            "new installation must refuse schemas.ack: {fresh_errs:?}"
        );
        let mut pinned = s.clone();
        pinned.as_object_mut().unwrap().remove("roster");
        CasesSpec::from_canonical_json(&pinned.to_string()).unwrap();

        let ack_ref = json!({
            "kind": "answer",
            "shape": "ack",
            "within": 3_600_000,
            "onMiss": [{"kind": "redeliver"}]
        });
        let mut by_msg = pinned.clone();
        by_msg["messages"]["ping"]["ack"] = ack_ref.clone();
        let mut by_proto = pinned;
        by_proto["protocols"]["work"]["acks"]["quiet"] = ack_ref;
        for case in [by_msg, by_proto] {
            let errs = CasesSpec::from_canonical_json(&case.to_string()).unwrap_err();
            assert!(
                errs.iter()
                    .any(|e| e.path == "schemas.ack" && e.kind == SpecProblemKind::SchemaViolation),
                "pinned artifact using built-in ack must refuse schemas.ack: {errs:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::{
        AckDecl, InstallationSpec, MessageField, MessageKindName, MissAction, MissArg,
        ProtocolName, RoleName, SpecProblem, StoredInstallationSpec,
    };

    const SPEC: &str = include_str!("fixtures/t9a-acks.spec.json");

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
        assert_eq!(on_miss.actions().len(), 1);
        let AckDecl::Read { within, on_miss } =
            cases.effective_ack(&proto("missed-ack"), &kind("ask-brief"))
        else {
            panic!("missed-ack keeps the message kind's read ack");
        };
        assert_eq!(within.get(), 14_400_000);
        assert!(matches!(on_miss.action_for(1), Some(MissAction::Redeliver)));
        let Some(MissAction::Open {
            protocol,
            for_role,
            data_map,
        }) = on_miss.action_for(2)
        else {
            panic!("attempt 2 opens a case");
        };
        assert_eq!(protocol, &proto("missed-ack"));
        assert_eq!(for_role, &RoleName::new("chief-of-staff").unwrap());
        assert_eq!(
            data_map.get("toRole"),
            Some(&MissArg::Message(MessageField::ToRole))
        );
        assert!(on_miss.action_for(3).is_none());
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
}

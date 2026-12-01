#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        ExactJson, InstallationSpec, MessageKindName, ProtocolName, RoleName, SchemaName,
        SpecProblem, SpecProblemKind, StateName, StepName, StoredInstallationSpec,
        parse_exact_json, parse_strict_json,
    };

    const BASE: &str = r#"{"format":"telar.spec/1","profile":"m1","name":"t5a-semantic","governedBy":"ops","schemas":{"str":{"kind":"string","nonEmpty":true},"dec":{"kind":"struct","fields":{"outcome":{"schema":{"kind":"enum","values":["approve","reject"]}},"class":{"schema":{"kind":"ref","schema":"str"}}}},"open-data":{"kind":"struct","fields":{"area":{"schema":{"kind":"ref","schema":"str"}},"prev":{"schema":{"kind":"ref","schema":"str"},"optional":true}}},"conv-data":{"kind":"struct","fields":{"area":{"schema":{"kind":"ref","schema":"str"}},"prev":{"schema":{"kind":"ref","schema":"str"},"optional":true},"notes":{"schema":{"kind":"array","item":{"kind":"ref","schema":"str"}}},"decisions":{"schema":{"kind":"array","item":{"kind":"ref","schema":"dec"}}},"pendingClass":{"schema":{"kind":"ref","schema":"str"},"optional":true}}},"child-data":{"kind":"struct","fields":{"project":{"schema":{"kind":"ref","schema":"str"}},"governing":{"schema":{"kind":"array","item":{"kind":"ref","schema":"dec"}}},"summary":{"schema":{"kind":"ref","schema":"str"},"optional":true}}},"talk-answer":{"kind":"union","tag":"_tag","variants":{"Note":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Note"}},"text":{"schema":{"kind":"ref","schema":"str"}}}},"Order":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Order"}},"project":{"schema":{"kind":"ref","schema":"str"}}}},"Close":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Close"}}}}}},"other-answer":{"kind":"struct","fields":{"text":{"schema":{"kind":"ref","schema":"str"}}}},"msg-payload":{"kind":"struct","fields":{"title":{"schema":{"kind":"ref","schema":"str"}},"count":{"schema":{"kind":"number","integer":true}},"meta":{"schema":{"kind":"ref","schema":"dec"}}}}},"classes":{"ops":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"},"worker":{"view":"lineage","includePredecessor":true}},"checks":{},"actions":{},"messages":{"ask":{"payload":"msg-payload","template":"{{title}} (#{{count}}): {{meta}}","ack":{"kind":"none"}}},"root":"conv","protocols":{"child":{"states":["ordered","done"],"start":"ordered","final":["done"],"data":"child-data","engineManagedFields":{"governing":{"default":[],"allowFromParentEffect":true},"summary":{"allowFromParentEffect":false}},"children":[],"steps":[{"name":"complete","from":"ordered","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"other-answer"}],"then":[{"kind":"record-data","mode":"set","targetField":"summary","fromAnswerField":"text"}]}]},"conv":{"states":["talking","closed"],"start":"talking","final":["closed"],"data":"conv-data","openData":"open-data","engineManagedFields":{"notes":{"default":[],"allowFromParentEffect":false},"decisions":{"default":[],"allowFromParentEffect":false},"pendingClass":{"allowFromParentEffect":false}},"predecessorField":"prev","children":["child"],"bounds":{"exchanges":{"max":5,"byField":{"field":"area","values":{"alpha":2}},"onLimit":"owner"}},"steps":[{"name":"note","from":"talking","to":"talking","bound":{"ref":"exchanges"},"needs":[{"kind":"answer","roles":["owner"],"shape":"talk-answer","variants":["Note"]},{"kind":"authorization","classFromCaseField":"pendingClass","allowedClasses":["ops"]}],"then":[{"kind":"record-data","mode":"append","targetField":"notes","fromAnswerField":"text"},{"kind":"record-data","mode":"append","targetField":"decisions","valueMap":{"outcome":{"$literal":"approve"},"class":{"$literal":"ops"}}},{"kind":"emit-message","messageKind":"ask","toRole":"worker","payloadMap":{"title":{"$answer":"text"},"count":{"$literal":2},"meta":{"$literal":{"outcome":"approve","class":"ops"}}}}]},{"name":"order","from":"talking","to":"talking","bound":{"ref":"exchanges"},"needs":[{"kind":"answer","roles":["owner"],"shape":"talk-answer","variants":["Order"]}],"then":[{"kind":"open-child","protocol":"child","forRole":"worker","seatScopeFromField":"project","dataMap":{"project":{"$answer":"project"},"governing":{"$field":"decisions"}}}]},{"name":"close","from":"talking","to":"closed","needs":[{"kind":"answer","roles":["owner"],"shape":"talk-answer","variants":["Close"]},{"kind":"children","condition":"ended","allowEmpty":true}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;
    const CUSTOM_UNION: &str = r#"{"kind":"union","tag":"kind","variants":{"Note":{"kind":"struct","fields":{"kind":{"schema":{"kind":"literal","value":"Note"}},"text":{"schema":{"kind":"ref","schema":"str"}}}},"Order":{"kind":"struct","fields":{"kind":{"schema":{"kind":"literal","value":"Order"}},"project":{"schema":{"kind":"ref","schema":"str"}}}},"Hold":{"kind":"struct","fields":{"kind":{"schema":{"kind":"literal","value":"Hold"}}}}}}"#;

    fn stored(val: &Value) -> StoredInstallationSpec {
        StoredInstallationSpec::from_json_str(&val.to_string()).unwrap()
    }

    fn admit_mut(ptr: &str, key: Option<&str>, val: Option<Value>) -> Vec<SpecProblem> {
        let mut s = parse_strict_json(BASE).unwrap();
        let slot = s.pointer_mut(ptr).unwrap();
        match (key, val) {
            (Some(k), Some(v)) => {
                slot.as_object_mut().unwrap().insert(k.to_owned(), v);
            }
            (Some(k), None) => {
                slot.as_object_mut().unwrap().remove(k);
            }
            (None, Some(v)) => *slot = v,
            (None, None) => {}
        }
        stored(&s).admit().unwrap_err()
    }

    fn set_c(sub: &str, val: Value, want: &str) {
        let p = format!("/protocols/conv/{sub}");
        let w = format!("protocols.conv.{want}");
        assert!(admit_mut(&p, None, Some(val)).iter().any(|e| e.path == w));
    }

    fn del_c(sub: &str, key: &str, want: &str) {
        let p = format!("/protocols/conv/{sub}");
        let w = format!("protocols.conv.{want}");
        assert!(admit_mut(&p, Some(key), None).iter().any(|e| e.path == w));
    }

    fn has_p(errs: &[SpecProblem], want: &str) {
        assert!(errs.iter().any(|e| e.path == want), "{want}");
    }

    #[test]
    fn valid_spec_admits_shapes_custom_tag_and_templates() {
        let spec = InstallationSpec::from_json(BASE).unwrap();
        let conv = &spec.cases().protocols()[&ProtocolName::new("conv").unwrap()];
        let key = (
            StateName::new("talking").unwrap(),
            RoleName::new("owner").unwrap(),
        );
        let rs = &conv.role_answer_shapes[&key];
        assert_eq!(rs.shape(), &SchemaName::new("talk-answer").unwrap());
        let note = StepName::new("note").unwrap();
        assert_eq!(rs.step_for_variant("Note"), Some(&note));
        assert_eq!(rs.catch_all_step(), None);
        let msg = &spec.cases().messages()[&MessageKindName::new("ask").unwrap()];
        let data = BTreeMap::from([
            ("title".into(), ExactJson::String("Need yes".into())),
            ("count".into(), parse_exact_json("3").unwrap()),
            (
                "meta".into(),
                parse_exact_json(r#"{"outcome":"approve","class":"ops"}"#).unwrap(),
            ),
        ]);
        let r = msg.parsed_template.render(&data).unwrap();
        assert_eq!(r, r#"Need yes (#3): {"class":"ops","outcome":"approve"}"#);
        let mut custom = parse_strict_json(BASE).unwrap();
        custom["schemas"]["talk-answer"] = parse_strict_json(CUSTOM_UNION).unwrap();
        custom["protocols"]["conv"]["steps"][2]["needs"][0]["variants"] = json!(["Hold"]);
        let adm = stored(&custom).admit().unwrap();
        let p = &adm.cases().protocols()[&ProtocolName::new("conv").unwrap()];
        let crs = &p.role_answer_shapes[&key];
        assert_eq!(crs.tag(), Some("kind"));
        let by_kind = BTreeMap::from([("kind".into(), ExactJson::String("Hold".into()))]);
        let by_tag = BTreeMap::from([("_tag".into(), ExactJson::String("Hold".into()))]);
        let close = StepName::new("close").unwrap();
        assert_eq!(crs.resolve_step(&by_kind), Some(&close));
        assert_eq!(crs.resolve_step(&by_tag), None);
        let mut n1 = parse_strict_json(BASE).unwrap();
        n1["classes"]["other"] = n1["classes"]["ops"].clone();
        n1["protocols"]["conv"]["engineManagedFields"]["pendingClass"]["default"] = json!("other");
        assert!(stored(&n1).admit().is_ok());
    }

    #[test]
    fn negative_path_invariants_rejected() {
        let arr = json!({"schema":{"kind":"array","item":{"kind":"ref","schema":"str"}}});
        let e = admit_mut("/schemas/open-data/fields", Some("notes"), Some(arr));
        has_p(&e, "protocols.conv.openData");
        let df = "engineManagedFields.notes.default";
        set_c("engineManagedFields/notes/default", json!(42), df);
        set_c("predecessorField", json!("notes"), "predecessorField");
        let br = json!([{"kind":"bound-reached","step":"exchanges"}]);
        set_c("steps/2/needs", br, "steps[2].needs[0].step");
        let e2 = admit_mut(
            "/protocols/conv/steps/1/then/0/dataMap",
            Some("summary"),
            Some(json!({"$literal":"x"})),
        );
        has_p(&e2, "protocols.conv.steps[1].then[0].dataMap.summary");
        set_c(
            "steps/0/then/0/targetField",
            json!("area"),
            "steps[0].then[0].targetField",
        );
        del_c(
            "steps/0/then/2/payloadMap",
            "count",
            "steps[0].then[2].payloadMap",
        );
    }

    #[test]
    fn f3_and_f5_invariants_rejected() {
        let other = parse_strict_json(BASE).unwrap()["schemas"]["other-answer"].clone();
        let cp = "steps[0].needs[1].classFromCaseField";
        del_c("engineManagedFields", "pendingClass", cp);
        set_c(
            "engineManagedFields/pendingClass/allowFromParentEffect",
            json!(true),
            cp,
        );
        let e = admit_mut("/schemas", Some("bound-resolution"), Some(other));
        has_p(&e, "schemas.bound-resolution");
        let mut s = parse_strict_json(BASE).unwrap();
        let r = r#"{"kind":"record-data","mode":"set","targetField":"pendingClass","fromAnswerField":"text"}"#;
        let rec = parse_strict_json(r).unwrap();
        s["protocols"]["conv"]["steps"][0]["then"]
            .as_array_mut()
            .unwrap()
            .push(rec);
        let errs = stored(&s).admit().unwrap_err();
        has_p(&errs, "protocols.conv.steps[0].then[3]");
    }

    #[test]
    fn negative_template_and_kind_invariants_rejected() {
        let bad = [
            "{{#title}}x{{/title}}",
            "unclosed {{title",
            "stray }}",
            "bad {{missing}}",
        ];
        for t in bad {
            has_p(
                &admit_mut("/messages/ask/template", None, Some(json!(t))),
                "messages.ask.template",
            );
        }
        let alt = json!({"kind":"answer","roles":["owner"],"shape":"other-answer"});
        let amb = SpecProblemKind::AmbiguousRoleDebtShape;
        assert!(
            admit_mut("/protocols/conv/steps/2/needs/0", None, Some(alt))
                .iter()
                .any(|e| e.kind == amb)
        );
        let dup = Some(json!(["Note", "Order"]));
        assert!(
            admit_mut("/protocols/conv/steps/1/needs/0/variants", None, dup)
                .iter()
                .any(|e| e.kind == amb)
        );
        let cyc = SpecProblemKind::UnboundedCycle;
        assert!(
            admit_mut("/protocols/conv/steps/0", Some("bound"), None)
                .iter()
                .any(|e| e.kind == cyc)
        );
    }
}

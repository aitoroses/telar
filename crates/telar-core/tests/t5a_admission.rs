#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        InstallationSpec, MessageKindName, ProtocolName, RoleName, SchemaName, SpecProblem,
        SpecProblemKind, StateName, StepName, StoredInstallationSpec, parse_strict_json,
    };

    const BASE_T5A_SPEC: &str = r#"{"format":"telar.spec/1","profile":"m1","name":"t5a-semantic","governedBy":"ops","schemas":{"str":{"kind":"string","nonEmpty":true},"dec":{"kind":"struct","fields":{"outcome":{"schema":{"kind":"enum","values":["approve","reject"]}},"class":{"schema":{"kind":"ref","schema":"str"}}}},"open-data":{"kind":"struct","fields":{"area":{"schema":{"kind":"ref","schema":"str"}},"prev":{"schema":{"kind":"ref","schema":"str"},"optional":true}}},"conv-data":{"kind":"struct","fields":{"area":{"schema":{"kind":"ref","schema":"str"}},"prev":{"schema":{"kind":"ref","schema":"str"},"optional":true},"notes":{"schema":{"kind":"array","item":{"kind":"ref","schema":"str"}}},"decisions":{"schema":{"kind":"array","item":{"kind":"ref","schema":"dec"}}},"pendingClass":{"schema":{"kind":"ref","schema":"str"},"optional":true}}},"child-data":{"kind":"struct","fields":{"project":{"schema":{"kind":"ref","schema":"str"}},"governing":{"schema":{"kind":"array","item":{"kind":"ref","schema":"dec"}}},"summary":{"schema":{"kind":"ref","schema":"str"},"optional":true}}},"talk-answer":{"kind":"union","tag":"_tag","variants":{"Note":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Note"}},"text":{"schema":{"kind":"ref","schema":"str"}}}},"Order":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Order"}},"project":{"schema":{"kind":"ref","schema":"str"}}}},"Close":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Close"}}}}}},"other-answer":{"kind":"struct","fields":{"text":{"schema":{"kind":"ref","schema":"str"}}}},"msg-payload":{"kind":"struct","fields":{"title":{"schema":{"kind":"ref","schema":"str"}},"count":{"schema":{"kind":"number","integer":true}},"meta":{"schema":{"kind":"ref","schema":"dec"}}}}},"classes":{"ops":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"},"worker":{"view":"lineage","includePredecessor":true}},"checks":{},"actions":{},"messages":{"ask":{"payload":"msg-payload","template":"{{title}} (#{{count}}): {{meta}}","ack":{"kind":"none"}}},"root":"conv","protocols":{"child":{"states":["ordered","done"],"start":"ordered","final":["done"],"data":"child-data","engineManagedFields":{"governing":{"default":[],"allowFromParentEffect":true},"summary":{"allowFromParentEffect":false}},"children":[],"steps":[{"name":"complete","from":"ordered","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"other-answer"}],"then":[{"kind":"record-data","mode":"set","targetField":"summary","fromAnswerField":"text"}]}]},"conv":{"states":["talking","closed"],"start":"talking","final":["closed"],"data":"conv-data","openData":"open-data","engineManagedFields":{"notes":{"default":[],"allowFromParentEffect":false},"decisions":{"default":[],"allowFromParentEffect":false},"pendingClass":{"allowFromParentEffect":false}},"predecessorField":"prev","children":["child"],"bounds":{"exchanges":{"max":5,"byField":{"field":"area","values":{"alpha":2}},"onLimit":"owner"}},"steps":[{"name":"note","from":"talking","to":"talking","bound":{"ref":"exchanges"},"needs":[{"kind":"answer","roles":["owner"],"shape":"talk-answer","variants":["Note"]},{"kind":"authorization","classFromCaseField":"pendingClass","allowedClasses":["ops"]}],"then":[{"kind":"record-data","mode":"append","targetField":"notes","fromAnswerField":"text"},{"kind":"record-data","mode":"append","targetField":"decisions","valueMap":{"outcome":{"$literal":"approve"},"class":{"$literal":"ops"}}},{"kind":"emit-message","messageKind":"ask","toRole":"worker","payloadMap":{"title":{"$answer":"text"},"count":{"$literal":2},"meta":{"$literal":{"outcome":"approve","class":"ops"}}}}]},{"name":"order","from":"talking","to":"talking","bound":{"ref":"exchanges"},"needs":[{"kind":"answer","roles":["owner"],"shape":"talk-answer","variants":["Order"]}],"then":[{"kind":"open-child","protocol":"child","forRole":"worker","seatScopeFromField":"project","dataMap":{"project":{"$answer":"project"},"governing":{"$field":"decisions"}}}]},{"name":"close","from":"talking","to":"closed","needs":[{"kind":"answer","roles":["owner"],"shape":"talk-answer","variants":["Close"]},{"kind":"children","condition":"ended","allowEmpty":true}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    fn admit_mut(ptr: &str, key: Option<&str>, val: Option<Value>) -> Vec<SpecProblem> {
        let mut s = parse_strict_json(BASE_T5A_SPEC).unwrap();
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
        StoredInstallationSpec::from_value(s).admit().unwrap_err()
    }

    fn set_p(ptr: &str, v: Value, want: &str) {
        let errs = admit_mut(ptr, None, Some(v));
        assert!(errs.iter().any(|e| e.path == want), "{ptr}: {errs:?}");
    }

    fn bad_p(ptr: &str, k: &str, v: Option<Value>, want: &str) {
        let errs = admit_mut(ptr, Some(k), v);
        assert!(errs.iter().any(|e| e.path == want), "{ptr}: {errs:?}");
    }

    fn bad_k(ptr: &str, k: Option<&str>, v: Option<Value>, want: SpecProblemKind) {
        let errs = admit_mut(ptr, k, v);
        assert!(errs.iter().any(|e| e.kind == want), "{ptr}: {errs:?}");
    }

    #[test]
    fn valid_t5a_spec_admits_role_shapes_and_renders_parsed_templates() {
        let spec = InstallationSpec::from_json(BASE_T5A_SPEC).unwrap();
        let conv = &spec.cases().protocols()[&ProtocolName::new("conv").unwrap()];
        let key = (
            StateName::new("talking").unwrap(),
            RoleName::new("owner").unwrap(),
        );
        let rs = &conv.role_answer_shapes[&key];
        assert_eq!(rs.shape(), &SchemaName::new("talk-answer").unwrap());
        assert_eq!(
            rs.step_for_variant("Note"),
            Some(&StepName::new("note").unwrap())
        );
        assert_eq!(
            rs.step_for_variant("Order"),
            Some(&StepName::new("order").unwrap())
        );
        assert_eq!(rs.catch_all_step(), None);
        let msg = &spec.cases().messages()[&MessageKindName::new("ask").unwrap()];
        let data = BTreeMap::from([
            (String::from("title"), json!("Need yes")),
            (String::from("count"), json!(3)),
            (
                String::from("meta"),
                json!({"outcome": "approve", "class": "ops"}),
            ),
        ]);
        let got = msg.parsed_template.render(&data).unwrap();
        assert_eq!(got, r#"Need yes (#3): {"class":"ops","outcome":"approve"}"#);
    }

    #[test]
    fn negative_path_invariants_rejected() {
        let cp = |s: &str| format!("/protocols/conv/{s}");
        let wp = |s: &str| format!("protocols.conv.{s}");
        let arr = json!({"schema":{"kind":"array","item":{"kind":"ref","schema":"str"}}});
        bad_p(
            "/schemas/open-data/fields",
            "notes",
            Some(arr),
            &wp("openData"),
        );
        let def_p = wp("engineManagedFields.notes.default");
        set_p(&cp("engineManagedFields/notes/default"), json!(42), &def_p);
        set_p(
            &cp("predecessorField"),
            json!("notes"),
            &wp("predecessorField"),
        );
        let br = json!([{"kind":"bound-reached","step":"exchanges"}]);
        set_p(&cp("steps/2/needs"), br, &wp("steps[2].needs[0].step"));
        let lit = json!({"$literal":"x"});
        let dm = wp("steps[1].then[0].dataMap.summary");
        bad_p(&cp("steps/1/then/0/dataMap"), "summary", Some(lit), &dm);
        let tf = wp("steps[0].then[0].targetField");
        set_p(&cp("steps/0/then/0/targetField"), json!("area"), &tf);
        let pm = wp("steps[0].then[2].payloadMap");
        bad_p(&cp("steps/0/then/2/payloadMap"), "count", None, &pm);
    }

    #[test]
    fn negative_template_and_kind_invariants_rejected() {
        let cp = |s: &str| format!("/protocols/conv/{s}");
        for t in [
            "{{#title}}x{{/title}}",
            "unclosed {{title",
            "stray }}",
            "bad {{missing}}",
        ] {
            set_p("/messages/ask/template", json!(t), "messages.ask.template");
        }
        let alt = json!({"kind":"answer","roles":["owner"],"shape":"other-answer"});
        let amb = SpecProblemKind::AmbiguousRoleDebtShape;
        bad_k(&cp("steps/2/needs/0"), None, Some(alt), amb);
        bad_k(
            &cp("steps/1/needs/0/variants"),
            None,
            Some(json!(["Note", "Order"])),
            amb,
        );
        bad_k(
            &cp("steps/0"),
            Some("bound"),
            None,
            SpecProblemKind::UnboundedCycle,
        );
    }
}

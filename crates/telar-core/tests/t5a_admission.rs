#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        InstallationSpec, MessageKindName, ProtocolName, RoleName, SchemaName, SpecProblem,
        SpecProblemKind, StateName, StepName, StoredInstallationSpec, parse_strict_json,
    };

    const BASE: &str = r#"{"format":"telar.spec/1","profile":"m1","name":"t5a-semantic","governedBy":"ops","schemas":{"str":{"kind":"string","nonEmpty":true},"dec":{"kind":"struct","fields":{"outcome":{"schema":{"kind":"enum","values":["approve","reject"]}},"class":{"schema":{"kind":"ref","schema":"str"}}}},"open-data":{"kind":"struct","fields":{"area":{"schema":{"kind":"ref","schema":"str"}},"prev":{"schema":{"kind":"ref","schema":"str"},"optional":true}}},"conv-data":{"kind":"struct","fields":{"area":{"schema":{"kind":"ref","schema":"str"}},"prev":{"schema":{"kind":"ref","schema":"str"},"optional":true},"notes":{"schema":{"kind":"array","item":{"kind":"ref","schema":"str"}}},"decisions":{"schema":{"kind":"array","item":{"kind":"ref","schema":"dec"}}},"pendingClass":{"schema":{"kind":"ref","schema":"str"},"optional":true}}},"child-data":{"kind":"struct","fields":{"project":{"schema":{"kind":"ref","schema":"str"}},"governing":{"schema":{"kind":"array","item":{"kind":"ref","schema":"dec"}}},"summary":{"schema":{"kind":"ref","schema":"str"},"optional":true}}},"talk-answer":{"kind":"union","tag":"_tag","variants":{"Note":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Note"}},"text":{"schema":{"kind":"ref","schema":"str"}}}},"Order":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Order"}},"project":{"schema":{"kind":"ref","schema":"str"}}}},"Close":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Close"}}}}}},"other-answer":{"kind":"struct","fields":{"text":{"schema":{"kind":"ref","schema":"str"}}}},"msg-payload":{"kind":"struct","fields":{"title":{"schema":{"kind":"ref","schema":"str"}},"count":{"schema":{"kind":"number","integer":true}},"meta":{"schema":{"kind":"ref","schema":"dec"}}}}},"classes":{"ops":{"authorizedRoles":["owner"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"},"worker":{"view":"lineage","includePredecessor":true}},"checks":{},"actions":{},"messages":{"ask":{"payload":"msg-payload","template":"{{title}} (#{{count}}): {{meta}}","ack":{"kind":"none"}}},"root":"conv","protocols":{"child":{"states":["ordered","done"],"start":"ordered","final":["done"],"data":"child-data","engineManagedFields":{"governing":{"default":[],"allowFromParentEffect":true},"summary":{"allowFromParentEffect":false}},"children":[],"steps":[{"name":"complete","from":"ordered","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"other-answer"}],"then":[{"kind":"record-data","mode":"set","targetField":"summary","fromAnswerField":"text"}]}]},"conv":{"states":["talking","closed"],"start":"talking","final":["closed"],"data":"conv-data","openData":"open-data","engineManagedFields":{"notes":{"default":[],"allowFromParentEffect":false},"decisions":{"default":[],"allowFromParentEffect":false},"pendingClass":{"allowFromParentEffect":false}},"predecessorField":"prev","children":["child"],"bounds":{"exchanges":{"max":5,"byField":{"field":"area","values":{"alpha":2}},"onLimit":"owner"}},"steps":[{"name":"note","from":"talking","to":"talking","bound":{"ref":"exchanges"},"needs":[{"kind":"answer","roles":["owner"],"shape":"talk-answer","variants":["Note"]},{"kind":"authorization","classFromCaseField":"pendingClass","allowedClasses":["ops"]}],"then":[{"kind":"record-data","mode":"append","targetField":"notes","fromAnswerField":"text"},{"kind":"record-data","mode":"append","targetField":"decisions","valueMap":{"outcome":{"$literal":"approve"},"class":{"$literal":"ops"}}},{"kind":"emit-message","messageKind":"ask","toRole":"worker","payloadMap":{"title":{"$answer":"text"},"count":{"$literal":2},"meta":{"$literal":{"outcome":"approve","class":"ops"}}}}]},{"name":"order","from":"talking","to":"talking","bound":{"ref":"exchanges"},"needs":[{"kind":"answer","roles":["owner"],"shape":"talk-answer","variants":["Order"]}],"then":[{"kind":"open-child","protocol":"child","forRole":"worker","seatScopeFromField":"project","dataMap":{"project":{"$answer":"project"},"governing":{"$field":"decisions"}}}]},{"name":"close","from":"talking","to":"closed","needs":[{"kind":"answer","roles":["owner"],"shape":"talk-answer","variants":["Close"]},{"kind":"children","condition":"ended","allowEmpty":true}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;
    const CUSTOM_UNION: &str = r#"{"kind":"union","tag":"kind","variants":{"Note":{"kind":"struct","fields":{"kind":{"schema":{"kind":"literal","value":"Note"}},"text":{"schema":{"kind":"ref","schema":"str"}}}},"Order":{"kind":"struct","fields":{"kind":{"schema":{"kind":"literal","value":"Order"}},"project":{"schema":{"kind":"ref","schema":"str"}}}},"Hold":{"kind":"struct","fields":{"kind":{"schema":{"kind":"literal","value":"Hold"}}}}}}"#;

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
        StoredInstallationSpec::from_value(s).admit().unwrap_err()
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
        assert_eq!(
            rs.step_for_variant("Note"),
            Some(&StepName::new("note").unwrap())
        );
        assert_eq!(rs.catch_all_step(), None);
        let msg = &spec.cases().messages()[&MessageKindName::new("ask").unwrap()];
        let data = BTreeMap::from([
            ("title".into(), json!("Need yes")),
            ("count".into(), json!(3)),
            ("meta".into(), json!({"outcome": "approve", "class": "ops"})),
        ]);
        assert_eq!(
            msg.parsed_template.render(&data).unwrap(),
            r#"Need yes (#3): {"class":"ops","outcome":"approve"}"#
        );

        let mut custom = parse_strict_json(BASE).unwrap();
        custom["schemas"]["talk-answer"] = parse_strict_json(CUSTOM_UNION).unwrap();
        custom["protocols"]["conv"]["steps"][2]["needs"][0]["variants"] = json!(["Hold"]);
        let adm = StoredInstallationSpec::from_value(custom).admit().unwrap();
        let crs =
            &adm.cases().protocols()[&ProtocolName::new("conv").unwrap()].role_answer_shapes[&key];
        assert_eq!(crs.tag(), Some("kind"));
        let by_kind = BTreeMap::from([("kind".into(), json!("Hold"))]);
        let by_tag = BTreeMap::from([("_tag".into(), json!("Hold"))]);
        assert_eq!(
            crs.resolve_step(&by_kind),
            Some(&StepName::new("close").unwrap())
        );
        assert_eq!(crs.resolve_step(&by_tag), None);
    }

    #[test]
    fn negative_path_invariants_rejected() {
        let arr = json!({"schema":{"kind":"array","item":{"kind":"ref","schema":"str"}}});
        let cp = |s: &str| format!("/protocols/conv/{s}");
        let wp = |s: &str| format!("protocols.conv.{s}");
        for (ptr, k, v, want) in [
            (
                "/schemas/open-data/fields".into(),
                Some("notes"),
                Some(arr),
                wp("openData"),
            ),
            (
                cp("engineManagedFields/notes/default"),
                None,
                Some(json!(42)),
                wp("engineManagedFields.notes.default"),
            ),
            (
                cp("predecessorField"),
                None,
                Some(json!("notes")),
                wp("predecessorField"),
            ),
            (
                cp("steps/2/needs"),
                None,
                Some(json!([{"kind":"bound-reached","step":"exchanges"}])),
                wp("steps[2].needs[0].step"),
            ),
            (
                cp("steps/1/then/0/dataMap"),
                Some("summary"),
                Some(json!({"$literal":"x"})),
                wp("steps[1].then[0].dataMap.summary"),
            ),
            (
                cp("steps/0/then/0/targetField"),
                None,
                Some(json!("area")),
                wp("steps[0].then[0].targetField"),
            ),
        ] {
            assert!(
                admit_mut(&ptr, k, v).iter().any(|e| e.path == want),
                "{want}"
            );
        }
    }

    #[test]
    fn f3_and_f5_invariants_rejected() {
        let pm = "protocols.conv.steps[0].then[2].payloadMap";
        assert!(
            admit_mut(
                "/protocols/conv/steps/0/then/2/payloadMap",
                Some("count"),
                None
            )
            .iter()
            .any(|e| e.path == pm)
        );
        let other = parse_strict_json(BASE).unwrap()["schemas"]["other-answer"].clone();
        let class_p = "protocols.conv.steps[0].needs[1].classFromCaseField";
        for (ptr, k, v, want) in [
            (
                "/protocols/conv/engineManagedFields",
                Some("pendingClass"),
                None,
                class_p,
            ),
            (
                "/protocols/conv/engineManagedFields/pendingClass/allowFromParentEffect",
                None,
                Some(json!(true)),
                class_p,
            ),
            (
                "/schemas",
                Some("bound-resolution"),
                Some(other),
                "schemas.bound-resolution",
            ),
        ] {
            assert!(
                admit_mut(ptr, k, v).iter().any(|e| e.path == want),
                "{want}"
            );
        }
        let mut s = parse_strict_json(BASE).unwrap();
        let rec = parse_strict_json(r#"{"kind":"record-data","mode":"set","targetField":"pendingClass","fromAnswerField":"text"}"#).unwrap();
        s["protocols"]["conv"]["steps"][0]["then"]
            .as_array_mut()
            .unwrap()
            .push(rec);
        let errs = StoredInstallationSpec::from_value(s).admit().unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.path == "protocols.conv.steps[0].then[3]")
        );
    }

    #[test]
    fn negative_template_and_kind_invariants_rejected() {
        for t in [
            "{{#title}}x{{/title}}",
            "unclosed {{title",
            "stray }}",
            "bad {{missing}}",
        ] {
            assert!(
                admit_mut("/messages/ask/template", None, Some(json!(t)))
                    .iter()
                    .any(|e| e.path == "messages.ask.template")
            );
        }
        let alt = json!({"kind":"answer","roles":["owner"],"shape":"other-answer"});
        let amb = SpecProblemKind::AmbiguousRoleDebtShape;
        for (ptr, k, v, kind) in [
            ("/protocols/conv/steps/2/needs/0", None, Some(alt), amb),
            (
                "/protocols/conv/steps/1/needs/0/variants",
                None,
                Some(json!(["Note", "Order"])),
                amb,
            ),
            (
                "/protocols/conv/steps/0",
                Some("bound"),
                None,
                SpecProblemKind::UnboundedCycle,
            ),
        ] {
            assert!(admit_mut(ptr, k, v).iter().any(|e| e.kind == kind));
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};
    use telar_core::protocol::{
        ExactJson, Namespace, NamespacedName, parse_exact_json, validate_json_schema,
    };
    use telar_core::trail::{ExtensionPoint, StepIndex};
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::process::ProcessPower;
    use telar_scenario::plugin::{
        DeclaredPlugin, PluginError, PluginHost, PluginSet, decode_wire_frame, encode_wire_frame,
        stdio_schema_value,
    };

    const FRAMES_JSON: &str = include_str!("../../../docs/design/examples/t4a-stdio-frames.json");

    fn host_for(script: &str) -> (ProcessPower, BTreeMap<Namespace, AllowedCommand>) {
        let cmd =
            AllowedCommand::new("/bin/sh", vec![String::from("-c"), script.to_owned()]).unwrap();
        let kind = PowerKind::Process {
            allowed_execs: vec![cmd.clone()],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        (
            power,
            BTreeMap::from([(Namespace::new("guild").unwrap(), cmd)]),
        )
    }

    #[test]
    fn stdio_frames_bidirectional_conformance_and_t4a_hook_subset() {
        let schema = stdio_schema_value().unwrap();
        let fixtures = parse_exact_json(FRAMES_JSON).unwrap();
        for case in fixtures.get("validFrames").unwrap().as_array().unwrap() {
            let name = case.get("name").unwrap().as_str().unwrap();
            let raw = case.get("frame").unwrap().to_value().to_string();
            let decoded = decode_wire_frame(&raw).unwrap_or_else(|e| panic!("{name}: {e}"));
            let encoded = encode_wire_frame(&decoded).unwrap();
            let errs = validate_json_schema(schema, &[], &parse_exact_json(&encoded).unwrap());
            assert!(errs.is_empty(), "re-encoded {name} failed schema: {errs:?}");
            if let Some(want) = case.get("t4aHookAccepted").and_then(ExactJson::as_bool) {
                let ns = Namespace::new(case.get("namespace").unwrap().as_str().unwrap()).unwrap();
                let res = DeclaredPlugin::from_declare(&ns, &BTreeSet::new(), decoded);
                assert_eq!(res.is_ok(), want, "hook check mismatch on {name}: {res:?}");
            }
        }
        for case in fixtures.get("invalidFrames").unwrap().as_array().unwrap() {
            let name = case.get("name").unwrap().as_str().unwrap();
            let raw = case.get("frame").unwrap().to_value().to_string();
            assert!(
                decode_wire_frame(&raw).is_err(),
                "{name} unexpectedly decoded"
            );
        }
    }

    #[test]
    fn plugin_host_enforces_declare_callbacks_and_active_call_invariants() {
        let script = concat!(
            r#"echo '{"type":"declare","v":1,"name":"echo-hook","capabilities":[],"opens":[],"fills":["input:guild.config-check"],"wraps":[]}';"#,
            r#"read -r _;"#,
            r#"echo '{"type":"call","id":"cb-1","point":"cap:files.read","args":{}}';"#,
            r#"read -r r1; case "$r1" in *'"code":"capability_refused"'*) ;; *) exit 91 ;; esac;"#,
            r#"echo '{"type":"call","id":"cb-2","point":"input:guild.config-check","args":{},"wrap":true}';"#,
            r#"read -r r2; case "$r2" in *'"code":"unsupported_wrap"'*) ;; *) exit 92 ;; esac;"#,
            r#"echo '{"type":"answer","id":"s-1","value":{"extensions":{"guild.ok":true}}}'"#
        );
        let (power, cmds) = host_for(script);
        let set = PluginSet::new(&power, cmds);
        let mut host = PluginHost::new(Some(&set));
        let pt = ExtensionPoint::parse("input:guild.config-check").unwrap();
        let (name, obs) = host
            .invoke(
                StepIndex::new(0),
                pt,
                &json!({"kind": "guild.config-check"}),
                None,
            )
            .unwrap();
        assert_eq!(name, "echo-hook");
        assert_eq!(
            obs.extensions()
                .entries()
                .get(&NamespacedName::new("guild.ok").unwrap()),
            Some(&json!(true))
        );
        let unreg = ExtensionPoint::parse("input:guild.unregistered-op").unwrap();
        assert!(matches!(
            host.invoke(StepIndex::new(1), unreg, &json!({}), None)
                .unwrap_err(),
            PluginError::UnregisteredPoint { .. }
        ));
        host.shutdown().unwrap();
    }
}

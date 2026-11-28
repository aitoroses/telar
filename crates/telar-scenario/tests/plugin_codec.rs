#[cfg(test)]
mod tests {
    use core::time::Duration;
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};
    use telar_core::protocol::{
        ExactJson, Namespace, NamespacedName, parse_exact_json, validate_json_schema,
    };
    use telar_core::trail::{ExtensionOutcome, ExtensionPoint, StepIndex};
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::process::{ProcessError, ProcessPower};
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
            let raw = case.get("frame").unwrap().to_json_string();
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
            let raw = case.get("frame").unwrap().to_json_string();
            assert!(
                decode_wire_frame(&raw).is_err(),
                "{name} unexpectedly decoded"
            );
        }
    }

    #[test]
    fn plugin_host_enforces_declare_callbacks_and_active_call_invariants() {
        let script = concat!(
            r#"echo '{"type":"declare","v":1.0,"name":"echo-hook","capabilities":[],"opens":[],"fills":["input:guild.config-check"],"wraps":[]}';"#,
            r#"read -r _;"#,
            r#"echo '{"type":"call","id":"cb-1","point":"cap:files.read","args":{}}';"#,
            r#"read -r r1; case "$r1" in *'"code":"capability_refused"'*) ;; *) exit 91 ;; esac;"#,
            r#"echo '{"type":"call","id":"cb-2","point":"input:guild.config-check","args":{},"wrap":true}';"#,
            r#"read -r r2; case "$r2" in *'"code":"unsupported_wrap"'*) ;; *) exit 92 ;; esac;"#,
            r#"echo '{"type":"answer","id":"s-1","value":{"extensions":{"guild.ok":true}}}'; read -r _;"#,
            r#"echo '{"type":"error","id":"s-2","code":"BAD","message":"sample error"}'"#
        );
        let (power, cmds) = host_for(script);
        let set = PluginSet::new(&power, cmds);
        let mut host = PluginHost::new(Some(&set));
        let pt = ExtensionPoint::parse("input:guild.config-check").unwrap();
        let req = json!({"kind": "guild.config-check"});
        let (name, obs) = host
            .invoke(StepIndex::new(0).unwrap(), pt.clone(), &req, None)
            .unwrap();
        assert_eq!(name, "echo-hook");
        let ok_key = NamespacedName::new("guild.ok").unwrap();
        assert_eq!(
            obs.extensions().unwrap().entries().get(&ok_key),
            Some(&json!(true))
        );
        let (_, err_obs) = host
            .invoke(StepIndex::new(1).unwrap(), pt, &req, None)
            .unwrap();
        assert_eq!(
            err_obs.outcome(),
            &ExtensionOutcome::Error {
                code: String::from("BAD"),
                message: String::from("sample error"),
            }
        );
        let unreg = ExtensionPoint::parse("input:guild.unregistered-op").unwrap();
        assert!(matches!(
            host.invoke(StepIndex::new(2).unwrap(), unreg, &json!({}), None)
                .unwrap_err(),
            PluginError::UnregisteredPoint { .. }
        ));
        host.shutdown().unwrap();
    }

    #[test]
    fn f2_plugin_host_rejects_missing_lf_and_trailing_shutdown_stdout() {
        let pt = ExtensionPoint::parse("input:guild.config-check").unwrap();
        let no_lf = concat!(
            r#"echo '{"type":"declare","v":1,"name":"nolf","fills":["input:guild.config-check"]}';"#,
            r#"read -r _;"#,
            r#"printf '{"type":"answer","id":"s-1","value":{"extensions":{"guild.ok":true}}}'"#
        );
        let (p1, c1) = host_for(no_lf);
        let s1 = PluginSet::new(&p1, c1);
        let mut h1 = PluginHost::new(Some(&s1));
        assert!(matches!(
            h1.invoke(StepIndex::new(0).unwrap(), pt.clone(), &json!({}), None)
                .unwrap_err(),
            PluginError::Process(_)
        ));

        for trailing in [
            "echo 'not a JSON frame'",
            r#"echo '{"type":"answer","id":"s-9","value":{}}'"#,
        ] {
            let script = format!(
                r#"echo '{{"type":"declare","v":1,"name":"tr","fills":["input:guild.config-check"]}}'; read -r _; echo '{{"type":"answer","id":"s-1","value":{{"extensions":{{"guild.ok":true}}}}}}'; cat >/dev/null; {trailing}"#
            );
            let (p, c) = host_for(&script);
            let s = PluginSet::new(&p, c);
            let mut h = PluginHost::new(Some(&s));
            h.invoke(StepIndex::new(0).unwrap(), pt.clone(), &json!({}), None)
                .unwrap();
            assert!(h.shutdown().is_err());
        }
    }

    #[test]
    fn f4_callbacks_do_not_extend_call_deadline() {
        let script = concat!(
            r#"echo '{"type":"declare","v":1,"name":"cb-slow","fills":["input:guild.config-check"]}';"#,
            r#"read -r _;"#,
            r#"sleep 0.4;"#,
            r#"echo '{"type":"call","id":"cb","point":"cap:clock.now"}';"#,
            r#"read -r _;"#,
            r#"sleep 0.4;"#,
            r#"echo '{"type":"answer","id":"s-1","value":{"extensions":{"guild.ok":true}}}'"#
        );
        let (power, cmds) = host_for(script);
        let set = PluginSet::new(&power, cmds);
        let mut host = PluginHost::new(Some(&set)).with_call_timeout(Duration::from_millis(600));
        let pt = ExtensionPoint::parse("input:guild.config-check").unwrap();
        let err = host
            .invoke(StepIndex::new(0).unwrap(), pt, &json!({}), None)
            .unwrap_err();
        assert!(
            matches!(err, PluginError::Process(ProcessError::TimedOut { .. })),
            "expected timeout across callback, got: {err}"
        );
    }
}

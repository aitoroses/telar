#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use telar_core::case::{ActionOutcome, CasePhase, Engine, EngineError, replay_from_store};
    use telar_core::protocol::{
        CaseId, ExactJson, FilesGrantDecl, FilesGrantMode, JsonInteger, NonEmptyString,
        ProtocolName, SpecProblemKind, StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::trail::{CanonicalUtc, Evidence, Fact, MemoryTrailStore};
    use telar_core::world::{
        AllowedCommand, AllowedOrigin, GrantError, GrantIssuer, HttpMethod, ManualClock,
        NetworkScheme, NoEvaluators, PowerKind, TimestampMs,
    };

    fn spec_with_grants(grants_json: &str) -> String {
        spec_with_checks_actions_grants("{}", "{}", grants_json)
    }

    fn spec_with_checks_actions_grants(
        checks_json: &str,
        actions_json: &str,
        grants_json: &str,
    ) -> String {
        format!(
            r#"{{"format":"telar.spec/1","name":"g","schemas":{{"d":{{"kind":"struct","fields":{{}}}}}},"classes":{{"ops":{{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}}}},"roles":{{"lead":{{"view":"all"}}}},"checks":{checks_json},"actions":{actions_json},"messages":{{}},"root":"p","protocols":{{"p":{{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{{"name":"done","from":"open","to":"done","needs":[],"then":[]}}]}}}},"roster":{{"seating":{{}},"caps":{{}},"grants":{grants_json}}}}}"#
        )
    }

    fn sample_issuer() -> GrantIssuer {
        let raw = spec_with_grants(
            r#"{
                "telar.std": {
                    "process": [
                        {"executable": "git", "argsPrefix": ["status"]},
                        {"executable": "echo", "args": ["ok"]}
                    ],
                    "roots": [{"root": "work/repo"}],
                    "network": [{
                        "scheme": "http",
                        "authority": "127.0.0.1:8080",
                        "methods": ["GET", "PUT"],
                        "pathPrefixes": ["/repos/org/"]
                    }],
                    "clock": true,
                    "git": {
                        "repos": ["org/repo"],
                        "pushBranches": ["feat/a"]
                    }
                }
            }"#,
        );
        let spec = StoredInstallationSpec::from_json_str(&raw)
            .unwrap()
            .admit()
            .unwrap();
        assert!(
            GrantIssuer::from_roster(spec.roster(), "unlisted")
                .issue(PowerKind::Clock)
                .is_err()
        );
        GrantIssuer::from_roster(spec.roster(), "telar.std")
    }

    #[test]
    fn scoped_process_and_clock_grants_refuse_escalation_and_a_root_grants_no_files_power() {
        let issuer = sample_issuer();
        let exact_git = AllowedCommand::new("git", vec!["status".into(), "-s".into()]).unwrap();
        assert!(
            issuer
                .issue(PowerKind::Process {
                    allowed_execs: vec![exact_git],
                })
                .is_ok()
        );
        let escalated_git = AllowedCommand::new("git", vec!["push".into()]).unwrap();
        assert!(matches!(
            issuer.issue(PowerKind::Process {
                allowed_execs: vec![escalated_git],
            }),
            Err(GrantError::NotGranted { .. })
        ));
        assert!(
            issuer
                .issue(PowerKind::Files {
                    root: "work/repo".into(),
                })
                .is_err()
        );
        assert!(issuer.issue(PowerKind::Clock).is_ok());
    }

    #[test]
    fn scoped_network_grants_refuse_ungranted_methods_and_paths() {
        let issuer = sample_issuer();
        let ok_origin = AllowedOrigin::new(
            NetworkScheme::Http,
            "127.0.0.1:8080",
            vec![HttpMethod::Get],
            vec!["/repos/org/app/pulls".into()],
        )
        .unwrap();
        assert!(
            issuer
                .issue(PowerKind::Network {
                    allowed_origins: vec![ok_origin],
                })
                .is_ok()
        );
        let bad_method = AllowedOrigin::new(
            NetworkScheme::Http,
            "127.0.0.1:8080",
            vec![HttpMethod::Delete],
            vec!["/repos/org/app".into()],
        )
        .unwrap();
        assert!(matches!(
            issuer.issue(PowerKind::Network {
                allowed_origins: vec![bad_method],
            }),
            Err(GrantError::NotGranted { .. })
        ));
        let bad_path = AllowedOrigin::new(
            NetworkScheme::Http,
            "127.0.0.1:8080",
            vec![HttpMethod::Get],
            vec!["/repos/other/".into()],
        )
        .unwrap();
        assert!(matches!(
            issuer.issue(PowerKind::Network {
                allowed_origins: vec![bad_path],
            }),
            Err(GrantError::NotGranted { .. })
        ));
    }

    #[test]
    fn rejects_invalid_roster_grant_shapes_at_admission() {
        let both_args = spec_with_grants(
            r#"{"g":{"process":[{"executable":"git","args":["status"],"argsPrefix":["status"]}]}}"#,
        );
        let errs = StoredInstallationSpec::from_json_str(&both_args)
            .unwrap()
            .admit()
            .unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.kind == SpecProblemKind::SchemaViolation)
        );

        let bad_authority = spec_with_grants(
            r#"{"g":{"network":[{"scheme":"http","authority":"example.com/path"}]}}"#,
        );
        assert!(
            StoredInstallationSpec::from_json_str(&bad_authority)
                .unwrap()
                .admit()
                .is_err()
        );

        let dotdot_prefix = spec_with_grants(
            r#"{"g":{"network":[{"scheme":"http","authority":"127.0.0.1:80","pathPrefixes":["/repos/../secret"]}]}}"#,
        );
        assert!(
            StoredInstallationSpec::from_json_str(&dotdot_prefix)
                .unwrap()
                .admit()
                .is_err()
        );

        let unknown_force = spec_with_grants(
            r#"{"g":{"git":{"repos":["a/b"],"pushBranches":["main"],"allowForce":true}}}"#,
        );
        assert!(
            StoredInstallationSpec::from_json_str(&unknown_force)
                .unwrap()
                .admit()
                .is_err()
        );
    }

    fn open_action_engine() -> (Engine<MemoryTrailStore, ManualClock>, CaseId) {
        let raw = r#"{"format":"telar.spec/1","name":"act","schemas":{"d":{"kind":"struct","fields":{"branch":{"schema":{"kind":"string","nonEmpty":true}}}},"in":{"kind":"struct","fields":{"branch":{"schema":{"kind":"string","nonEmpty":true}}}},"out":{"kind":"struct","fields":{"ok":{"schema":{"kind":"boolean"}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"}},"checks":{},"actions":{"acme/action/push/1":{"input":"in","output":"out"}},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"push","from":"open","to":"done","needs":[],"then":[{"kind":"call-action","action":"acme/action/push/1","args":{"branch":{"$field":"branch"}}}]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;
        let spec = StoredInstallationSpec::from_json_str(raw)
            .unwrap()
            .admit()
            .unwrap();
        let mut engine = Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let data = BTreeMap::from([("branch".into(), ExactJson::String("feat/a".into()))]);
        let opened = engine
            .open_case(&ProtocolName::new("p").unwrap(), data)
            .unwrap();
        (engine, opened.case_id)
    }

    #[test]
    fn step_call_action_records_request_and_completion_on_trail() {
        let (mut engine, case_id) = open_action_engine();
        assert_eq!(
            engine.snapshot(&case_id).unwrap().phase(),
            CasePhase::Closed
        );
        let pending = engine.pending_actions();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].action().as_str(), "acme/action/push/1");
        let req_id = pending[0].request().clone();
        let out = ExactJson::Object(BTreeMap::from([("ok".into(), ExactJson::Bool(true))]));
        let ev = Evidence {
            at: Some(CanonicalUtc::parse("2026-11-30T10:00:00.000Z").unwrap()),
            duration_ms: JsonInteger::from_u64(42),
            ..Evidence::default()
        };
        engine
            .record_action_result(
                &case_id,
                &req_id,
                ActionOutcome::Succeeded {
                    output: out.clone(),
                    evidence: Some(ev.clone()),
                },
            )
            .unwrap();
        assert_eq!(engine.pending_actions().len(), 0);
        let dup = engine.record_action_result(
            &case_id,
            &req_id,
            ActionOutcome::Failed {
                code: NonEmptyString::new("DUP").unwrap(),
                output: out,
                evidence: None,
            },
        );
        assert!(matches!(dup, Err(EngineError::UnknownPendingAction { .. })));
        let replayed = replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.pending_actions().len(), 0);
        assert!(
            replayed
                .entries()
                .iter()
                .any(|e| matches!(e.fact(), Fact::ActionRequested { .. }))
        );
        assert!(replayed.entries().iter().any(|e| matches!(
            e.fact(),
            Fact::ActionCompleted { ok: true, evidence: Some(got), .. } if *got == ev
        )));
    }

    #[test]
    fn network_origin_refuses_percent_encoded_dot_segments_and_slashes() {
        let (s, a, m) = (NetworkScheme::Https, "api.example.com", HttpMethod::Get);
        let origin = AllowedOrigin::new(s, a, vec![m], vec!["/api/".into()]).unwrap();
        for bad in [
            "/api/%2e%2e/admin",
            "/api/%2E%2E/admin",
            "/api/.%2e/admin",
            "/api/%2e/admin",
            "/api/a%2fb",
            "/api/a%2Fb",
            "/api/a%5cb",
            "/api/a%5Cb",
            "/api/a\\b",
        ] {
            assert!(!origin.matches(s, a, m, bad), "expected refusal for {bad}");
            assert!(AllowedOrigin::new(s, a, vec![m], vec![bad.into()]).is_err());
        }
        assert!(origin.matches(s, a, m, "/api/hello%20world?ref=feat%2Fdemo"));
    }

    #[test]
    fn network_grant_secrets_bind_per_method_and_path_entry() {
        let raw = spec_with_grants(
            r#"{"g":{"network":[{"scheme":"https","authority":"api.example.com","methods":["GET"],"pathPrefixes":["/repos/org/"],"secrets":["env:READ_TOKEN"]},{"scheme":"https","authority":"api.example.com","methods":["PUT"],"pathPrefixes":["/repos/org/"]},{"scheme":"https","authority":"api.example.com","methods":["GET"],"pathPrefixes":["/other/"]},{"scheme":"https","authority":"hooks.example.com","methods":["POST"],"pathPrefixes":["/hook"]}]}}"#,
        );
        let spec = StoredInstallationSpec::from_json_str(&raw)
            .unwrap()
            .admit()
            .unwrap();
        let (s, r) = (NetworkScheme::Https, spec.roster());
        let mk = |auth: &str, m: HttpMethod, p: &str| {
            AllowedOrigin::new(s, auth, vec![m], vec![p.into()]).unwrap()
        };
        let get_org = mk("api.example.com", HttpMethod::Get, "/repos/org/r");
        let put_org = mk("api.example.com", HttpMethod::Put, "/repos/org/r");
        let get_other = mk("api.example.com", HttpMethod::Get, "/other/r");
        let hook = mk("hooks.example.com", HttpMethod::Post, "/hook");
        assert!(GrantIssuer::allows_network_secret(
            r,
            "g",
            "env:READ_TOKEN",
            &get_org
        ));
        for (grantee, secret, origin) in [
            ("g", "env:OTHER", &get_org),
            ("g", "env:READ_TOKEN", &put_org),
            ("g", "env:READ_TOKEN", &get_other),
            ("g", "env:READ_TOKEN", &hook),
            ("other", "env:READ_TOKEN", &get_org),
        ] {
            assert!(!GrantIssuer::allows_network_secret(
                r, grantee, secret, origin
            ));
        }
    }

    #[test]
    fn network_grant_secrets_reject_non_env_refs() {
        for bad in [
            r#"{"g":{"network":[{"authority":"api.example.com","secrets":[""]}]}}"#,
            r#"{"g":{"network":[{"authority":"api.example.com","secrets":[" env:TOK "]}]}}"#,
            r#"{"g":{"network":[{"authority":"api.example.com","secrets":["gh_token"]}]}}"#,
            r#"{"g":{"network":[{"authority":"api.example.com","secrets":["github"]}]}}"#,
            r#"{"g":{"network":[{"authority":"api.example.com","secrets":["keychain:svc"]}]}}"#,
            r#"{"g":{"network":[{"authority":"api.example.com","secrets":["env:"]}]}}"#,
            r#"{"g":{"network":[{"authority":"api.example.com","secrets":["env:1BAD"]}]}}"#,
            r#"{"g":{"network":[{"authority":"api.github.com","secrets":["github:other"]}]}}"#,
        ] {
            assert!(
                StoredInstallationSpec::from_json_str(&spec_with_grants(bad))
                    .unwrap()
                    .admit()
                    .is_err(),
                "expected refusal for {bad}"
            );
        }
    }

    #[test]
    fn network_grant_github_token_requires_https_api_github_com() {
        let obs = r#"{"ci":{"input":"d","observe":{"observer":"g/observe/ci/1","params":{}}}}"#;
        for good in [
            r#"{"g":{"network":[{"scheme":"https","authority":"api.github.com","secrets":["github:token"]}]}}"#,
            r#"{"g":{"network":[{"authority":"API.GITHUB.COM","secrets":["github:token"]}]}}"#,
        ] {
            let raw = spec_with_checks_actions_grants(obs, "{}", good);
            let spec = StoredInstallationSpec::from_json_str(&raw)
                .unwrap()
                .admit()
                .unwrap();
            let origin = AllowedOrigin::new(
                NetworkScheme::Https,
                "api.github.com",
                vec![HttpMethod::Get],
                vec![String::from("/repos/org/r")],
            )
            .unwrap();
            assert!(GrantIssuer::allows_network_secret(
                spec.roster(),
                "g",
                "github:token",
                &origin
            ));
        }
        for bad in [
            r#"{"g":{"network":[{"scheme":"http","authority":"api.github.com","secrets":["github:token"]}]}}"#,
            r#"{"g":{"network":[{"scheme":"http","authority":"127.0.0.1:9","secrets":["github:token"]}]}}"#,
            r#"{"g":{"network":[{"scheme":"https","authority":"api.github.com:443","secrets":["github:token"]}]}}"#,
            r#"{"g":{"network":[{"scheme":"https","authority":"example.com","secrets":["github:token"]}]}}"#,
            r#"{"g":{"network":[{"scheme":"https","authority":"api.github.com.evil.test","secrets":["github:token"]}]}}"#,
        ] {
            let raw = spec_with_checks_actions_grants(obs, "{}", bad);
            let problems = StoredInstallationSpec::from_json_str(&raw)
                .unwrap()
                .admit()
                .unwrap_err();
            let joined = problems
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                joined.contains("github:token") && joined.contains("api.github.com"),
                "expected github:token + api.github.com error for {bad}, got: {joined}"
            );
        }
    }

    #[test]
    fn network_grant_github_token_requires_observer_or_action_owner() {
        let grants = r#"{"g":{"network":[{"scheme":"https","authority":"api.github.com","secrets":["github:token"]}]}}"#;
        let obs_g = r#"{"ci":{"input":"d","observe":{"observer":"g/observe/ci/1","params":{}}}}"#;
        let act_g = r#"{"g/action/rerun/1":{"input":"d","output":"d"}}"#;
        for (checks, actions) in [(obs_g, "{}"), ("{}", act_g)] {
            let raw = spec_with_checks_actions_grants(checks, actions, grants);
            assert!(
                StoredInstallationSpec::from_json_str(&raw)
                    .unwrap()
                    .admit()
                    .is_ok(),
                "expected admission for checks={checks} actions={actions}"
            );
        }
        let non_observed = r#"{"ci":{"input":"d"}}"#;
        let other_obs =
            r#"{"ci":{"input":"d","observe":{"observer":"other/observe/ci/1","params":{}}}}"#;
        let other_act = r#"{"other/action/rerun/1":{"input":"d","output":"d"}}"#;
        for (checks, actions) in [("{}", "{}"), (non_observed, "{}"), (other_obs, other_act)] {
            let raw = spec_with_checks_actions_grants(checks, actions, grants);
            let problems = StoredInstallationSpec::from_json_str(&raw)
                .unwrap()
                .admit()
                .unwrap_err();
            let joined = problems
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                joined.contains("github:token") && joined.contains("observer or action"),
                "expected owner refusal for checks={checks} actions={actions}, got: {joined}"
            );
        }
    }

    #[test]
    fn files_grants_admit_config_read_and_declared_roots() {
        let raw = spec_with_grants(
            r#"{
                "acme": {
                    "roots": [{"root": "workspaces"}, {"root": "cache"}],
                    "files": [
                        {"root": "config", "mode": "read"},
                        {"root": "workspaces"},
                        {"root": "cache", "mode": "read"}
                    ]
                }
            }"#,
        );
        let spec = StoredInstallationSpec::from_json_str(&raw)
            .unwrap()
            .admit()
            .unwrap();
        let grants = spec.roster().grants_for("acme").unwrap();
        assert_eq!(
            grants.files,
            vec![
                FilesGrantDecl {
                    root: String::from("config"),
                    mode: FilesGrantMode::Read,
                },
                FilesGrantDecl {
                    root: String::from("workspaces"),
                    mode: FilesGrantMode::ReadWrite,
                },
                FilesGrantDecl {
                    root: String::from("cache"),
                    mode: FilesGrantMode::Read,
                },
            ]
        );
    }

    #[test]
    fn files_grants_reject_config_write_unknown_root_and_duplicates() {
        for (label, bad) in [
            (
                "config read-write",
                r#"{"acme":{"files":[{"root":"config","mode":"read-write"}]}}"#,
            ),
            (
                "config default read-write",
                r#"{"acme":{"files":[{"root":"config"}]}}"#,
            ),
            (
                "unknown root",
                r#"{"acme":{"roots":[{"root":"workspaces"}],"files":[{"root":"cache"}]}}"#,
            ),
            (
                "duplicate state root",
                r#"{"acme":{"roots":[{"root":"workspaces"}],"files":[{"root":"workspaces"},{"root":"workspaces","mode":"read"}]}}"#,
            ),
            (
                "duplicate config root",
                r#"{"acme":{"files":[{"root":"config","mode":"read"},{"root":"config","mode":"read"}]}}"#,
            ),
            (
                "invalid mode",
                r#"{"acme":{"roots":[{"root":"workspaces"}],"files":[{"root":"workspaces","mode":"write"}]}}"#,
            ),
            (
                "dot root in files",
                r#"{"acme":{"roots":[{"root":"."}],"files":[{"root":"."}]}}"#,
            ),
            (
                "dot-slash root in files",
                r#"{"acme":{"roots":[{"root":"./."}],"files":[{"root":"./."}]}}"#,
            ),
        ] {
            let err = StoredInstallationSpec::from_json_str(&spec_with_grants(bad))
                .unwrap()
                .admit()
                .unwrap_err();
            assert!(!err.is_empty(), "{label}: expected refusal");
        }
    }
}

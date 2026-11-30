#[cfg(test)]
mod tests {
    use telar_core::protocol::{SpecProblemKind, StoredInstallationSpec};
    use telar_core::world::{
        AllowedCommand, AllowedOrigin, GrantError, GrantIssuer, HttpMethod, NetworkScheme,
        PowerKind,
    };

    fn spec_with_grants(grants_json: &str) -> String {
        format!(
            r#"{{"format":"telar.spec/1","name":"g","governedBy":"ops","schemas":{{"d":{{"kind":"struct","fields":{{}}}}}},"classes":{{"ops":{{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}}}},"roles":{{"lead":{{"view":"all"}}}},"checks":{{}},"actions":{{}},"messages":{{}},"root":"p","protocols":{{"p":{{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{{"name":"done","from":"open","to":"done","needs":[],"then":[]}}]}}}},"roster":{{"seating":{{}},"caps":{{}},"grants":{grants_json}}}}}"#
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
                    "files": [{"root": "/work/repo"}],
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
    fn scoped_process_files_and_clock_grants_refuse_escalation() {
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
                    root: "/work/repo/sub".into(),
                })
                .is_ok()
        );
        assert!(
            issuer
                .issue(PowerKind::Files {
                    root: "/work/other".into(),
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
}

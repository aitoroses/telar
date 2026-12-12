#[cfg(test)]
mod tests {
    use super::super::files_bridge::GrantedJsFilesBridge;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::symlink;
    use telar_core::protocol::{RosterSpec, StoredInstallationSpec};
    use telar_js::JsFilesBridge;
    use telar_scratch::{Scratch, scratch};
    use telar_std::host::{GrantedBridge, PieceId, WorldRoots};

    const SAMPLE_GRANTS: &str = r#"{
      "acme": {
        "roots": [{"root": "workspaces"}, {"root": "ro"}],
        "files": [
          {"root": "config", "mode": "read"},
          {"root": "workspaces"},
          {"root": "ro", "mode": "read"}
        ]
      }
    }"#;

    fn roster_from_grants(grants_json: &str) -> RosterSpec {
        let raw = format!(
            r#"{{
              "format":"telar.spec/1","name":"demo",
              "schemas":{{"empty":{{"kind":"struct","fields":{{}}}}}},
              "classes":{{"ops":{{"authorizedRoles":["w"],"requires":[],"admitsImpossible":false}}}},
              "roles":{{"w":{{"view":"all"}}}},
              "checks":{{}},"actions":{{}},"messages":{{}},"root":"p",
              "protocols":{{"p":{{"states":["open","done"],"start":"open","final":["done"],"data":"empty","children":[],"steps":[{{"name":"go","from":"open","to":"done","needs":[{{"kind":"answer","roles":["w"],"shape":"empty"}}],"then":[]}}]}}}},
              "roster":{{"seating":{{}},"caps":{{}},"grants":{grants_json}}}
            }}"#
        );
        StoredInstallationSpec::from_json_str(&raw)
            .unwrap()
            .admit()
            .unwrap()
            .roster()
            .clone()
    }

    fn call(bridge: &GrantedJsFilesBridge, req: &Value) -> Value {
        serde_json::from_str(&bridge.run_files(&req.to_string())).unwrap()
    }

    fn make_bridge(tag: &str) -> (Scratch, Scratch, GrantedJsFilesBridge) {
        let dir = scratch(tag).unwrap();
        let outside = scratch(&format!("{tag}-out")).unwrap();
        let cfg = dir.join("config");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(outside.join("secret.txt"), "nope").unwrap();
        let roots = WorldRoots {
            config: cfg,
            granted: dir.join("roots"),
            artifacts: dir.join("artifacts"),
        };
        let bridge = GrantedJsFilesBridge::new(roster_from_grants(SAMPLE_GRANTS), roots);
        (dir, outside, bridge)
    }

    #[test]
    fn check_writable_decides_from_grant_metadata_when_root_absent_on_disk() {
        let (dir, _out, bridge) = make_bridge("files-bridge-cw-meta");
        assert!(!dir.join("roots").exists());
        bridge.call_as(PieceId::parse("acme/runner/r/1"));
        for req in [
            json!({"op":"checkWritable","root":"ro"}),
            json!({"op":"checkWritable","root":"config"}),
            json!({"op":"checkWritable","root":"ungranted","path":"s-1"}),
        ] {
            assert_eq!(call(&bridge, &req)["code"], json!("GRANT_REFUSED"), "{req}");
        }
        let ok = json!({"op":"checkWritable","root":"workspaces","path":"s-1"});
        assert_eq!(call(&bridge, &ok), json!({"ok": true}));
        assert!(!dir.join("roots").exists());
    }

    #[test]
    fn check_writable_refuses_symlinked_prefix_and_keeps_target_unchanged() {
        let (dir, outside, bridge) = make_bridge("files-bridge-cw-sym");
        bridge.call_as(PieceId::parse("acme/runner/r/1"));
        fs::create_dir_all(dir.join("roots/workspaces/clean")).unwrap();
        fs::write(dir.join("roots/workspaces/clean/keep.txt"), "stay").unwrap();
        symlink(&outside, dir.join("roots/workspaces/escape")).unwrap();
        let clean = json!({"op":"checkWritable","root":"workspaces","path":"clean"});
        assert_eq!(call(&bridge, &clean), json!({"ok": true}));
        let esc = json!({"op":"checkWritable","root":"workspaces","path":"escape/s-1"});
        assert_eq!(call(&bridge, &esc)["code"], json!("GRANT_REFUSED"));
        assert_eq!(
            fs::read_to_string(dir.join("roots/workspaces/clean/keep.txt")).unwrap(),
            "stay"
        );
        assert_eq!(
            fs::read_to_string(outside.join("secret.txt")).unwrap(),
            "nope"
        );
    }

    #[test]
    fn remove_dir_bridge_removes_tree_and_refuses_root_and_readonly() {
        let (dir, outside, bridge) = make_bridge("files-bridge-rmdir");
        bridge.call_as(PieceId::parse("acme/runner/r/1"));
        fs::create_dir_all(dir.join("roots/workspaces/s-1/sub")).unwrap();
        fs::write(dir.join("roots/workspaces/s-1/sub/a.txt"), "hi").unwrap();
        symlink(&outside, dir.join("roots/workspaces/s-1/outlink")).unwrap();
        for req in [
            json!({"op":"removeDir","root":"workspaces","path":""}),
            json!({"op":"removeDir","root":"workspaces","path":"."}),
            json!({"op":"removeDir","root":"workspaces","path":".."}),
            json!({"op":"removeDir","root":"ro","path":"s-1"}),
        ] {
            assert_eq!(call(&bridge, &req)["code"], json!("GRANT_REFUSED"), "{req}");
        }
        let rm = json!({"op":"removeDir","root":"workspaces","path":"s-1"});
        assert_eq!(call(&bridge, &rm), json!({"ok": true, "removed": true}));
        assert!(!dir.join("roots/workspaces/s-1").exists());
        assert_eq!(call(&bridge, &rm), json!({"ok": true, "removed": false}));
        fs::remove_dir_all(dir.join("roots/workspaces")).unwrap();
        symlink(&outside, dir.join("roots/workspaces")).unwrap();
        assert_eq!(call(&bridge, &rm)["code"], json!("GRANT_REFUSED"));
        assert_eq!(
            fs::read_to_string(outside.join("secret.txt")).unwrap(),
            "nope"
        );
    }
}

use super::config::HostConfig;
use super::home::InstallationHome;
use super::refusal::cli_refusal;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Mutex;
use telar_core::case::Refusal;
use telar_core::protocol::{FilesGrantDecl, FilesGrantMode, RosterSpec};
use telar_core::world::{GrantIssuer, PowerKind};
use telar_js::JsFilesBridge;
use telar_powers::files::{FilesError, FilesPower};
use telar_std::host::{ARTIFACTS_ROOT, GRANTED_ROOTS_DIR, GrantedBridge, PieceId, WorldRoots};

#[derive(Clone, Copy)]
enum RootAccess {
    ReadExisting,
    CreateWrite,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum JsFilesReq {
    Read {
        root: String,
        path: String,
    },
    Write {
        root: String,
        path: String,
        content: String,
    },
    Remove {
        root: String,
        path: String,
    },
    RemoveDir {
        root: String,
        path: String,
    },
    CheckWritable {
        root: String,
        #[serde(default)]
        path: Option<String>,
    },
}

pub(super) struct GrantedJsFilesBridge {
    roster: RosterSpec,
    roots: WorldRoots,
    grantee: Mutex<Option<String>>,
    last_refusal: Mutex<Option<Refusal>>,
}

impl GrantedBridge for GrantedJsFilesBridge {
    fn call_as(&self, piece: Option<PieceId>) {
        if let Ok(mut guard) = self.grantee.lock() {
            *guard = piece.map(|p| p.grantee().to_owned());
        }
    }

    fn take_refusal(&self) -> Option<Refusal> {
        self.last_refusal.lock().ok().and_then(|mut g| g.take())
    }
}

impl GrantedJsFilesBridge {
    pub(super) const fn new(roster: RosterSpec, roots: WorldRoots) -> Self {
        Self {
            roster,
            roots,
            grantee: Mutex::new(None),
            last_refusal: Mutex::new(None),
        }
    }

    fn record(&self, refusal: Refusal) -> String {
        let reply = json!({ "ok": false, "code": refusal.code(), "message": refusal.message() })
            .to_string();
        if let Ok(mut guard) = self.last_refusal.lock() {
            *guard = Some(refusal);
        }
        reply
    }

    fn authorize_root(
        &self,
        root_name: &str,
        required: FilesGrantMode,
    ) -> Result<&FilesGrantDecl, Refusal> {
        let Some(grantee) = self.grantee.lock().ok().and_then(|g| g.clone()) else {
            return Err(cli_refusal(
                "GRANT_REFUSED",
                "a files call outside a piece operation is not granted",
                "Call powers.files only from a piece's operation.",
            ));
        };
        authorize_grantee_root(&self.roster, &grantee, root_name, required)
    }

    fn resolve_power(
        &self,
        root_name: &str,
        required: FilesGrantMode,
        access: RootAccess,
    ) -> Result<FilesPower, Refusal> {
        let decl = self.authorize_root(root_name, required)?;
        resolve_granted_power(&self.roots, decl, access)
    }

    fn check_writable_root(&self, root_name: &str, path: Option<&str>) -> Result<(), Refusal> {
        let decl = self.authorize_root(root_name, FilesGrantMode::ReadWrite)?;
        let base = files_power_for_dir(&self.roots.granted)?;
        base.check_contained_subroot_prefix(&decl.root, path)
            .map_err(|err| map_files_err(&err))
    }

    fn remove_dir_in_root(&self, root_name: &str, path: &str) -> Result<bool, Refusal> {
        let decl = self.authorize_root(root_name, FilesGrantMode::ReadWrite)?;
        let base = files_power_for_dir(&self.roots.granted)?;
        base.remove_dir_all_in_subroot(&decl.root, path)
            .map_err(|err| map_files_err(&err))
    }

    fn execute(&self, req: &JsFilesReq) -> Result<String, Refusal> {
        match req {
            JsFilesReq::Read { root, path } => {
                let power =
                    self.resolve_power(root, FilesGrantMode::Read, RootAccess::ReadExisting)?;
                match power.read_to_string(path) {
                    Ok(content) => Ok(json!({ "ok": true, "content": content }).to_string()),
                    Err(FilesError::NotFound { .. }) => {
                        Ok(json!({ "ok": true, "content": Value::Null }).to_string())
                    }
                    Err(err) => Err(map_files_err(&err)),
                }
            }
            JsFilesReq::Write {
                root,
                path,
                content,
            } => {
                let power =
                    self.resolve_power(root, FilesGrantMode::ReadWrite, RootAccess::CreateWrite)?;
                power
                    .replace_string(path, content)
                    .map_err(|err| map_files_err(&err))?;
                Ok(json!({ "ok": true }).to_string())
            }
            JsFilesReq::Remove { root, path } => {
                let power =
                    self.resolve_power(root, FilesGrantMode::ReadWrite, RootAccess::ReadExisting)?;
                let removed = power.remove_file(path).map_err(|err| map_files_err(&err))?;
                Ok(json!({ "ok": true, "removed": removed }).to_string())
            }
            JsFilesReq::RemoveDir { root, path } => {
                let removed = self.remove_dir_in_root(root, path)?;
                Ok(json!({ "ok": true, "removed": removed }).to_string())
            }
            JsFilesReq::CheckWritable { root, path } => {
                self.check_writable_root(root, path.as_deref())?;
                Ok(json!({ "ok": true }).to_string())
            }
        }
    }
}

pub(super) fn world_roots_for(config: &HostConfig, home: &InstallationHome) -> WorldRoots {
    WorldRoots {
        config: config.checkout_dir.clone(),
        granted: home.state_dir.join(GRANTED_ROOTS_DIR),
        artifacts: home.share_dir.join(ARTIFACTS_ROOT),
    }
}

pub(super) fn authorize_grantee_root<'a>(
    roster: &'a RosterSpec,
    grantee: &str,
    root_name: &str,
    required: FilesGrantMode,
) -> Result<&'a FilesGrantDecl, Refusal> {
    let decl = roster
        .grants_for(grantee)
        .and_then(|g| g.files.iter().find(|f| f.root == root_name))
        .ok_or_else(|| root_not_granted(grantee, root_name, required))?;
    if required == FilesGrantMode::ReadWrite && decl.mode != FilesGrantMode::ReadWrite {
        return Err(write_not_granted(grantee, decl));
    }
    Ok(decl)
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "dormant U2 cache_use policy; U3 and U4 wire live consumers"
    )
)]
pub(super) fn resolve_granted_root_readonly(
    roots: &WorldRoots,
    decl: &FilesGrantDecl,
) -> Result<FilesPower, Refusal> {
    resolve_granted_power(roots, decl, RootAccess::ReadExisting)
}

fn resolve_granted_power(
    roots: &WorldRoots,
    decl: &FilesGrantDecl,
    access: RootAccess,
) -> Result<FilesPower, Refusal> {
    if decl.root == "config" {
        return files_power_for_dir(&roots.config);
    }
    let base = files_power_for_dir(&roots.granted)?;
    let resolved = match access {
        RootAccess::ReadExisting => base.resolve_subroot(&decl.root),
        RootAccess::CreateWrite => base.ensure_subroot(&decl.root),
    }
    .map_err(|err| map_files_err(&err))?;
    files_power_for_dir(&resolved)
}

fn files_power_for_dir(dir: &Path) -> Result<FilesPower, Refusal> {
    let root_str = dir
        .to_str()
        .ok_or_else(|| files_err("granted root path is not valid UTF-8"))?
        .to_owned();
    let kind = PowerKind::Files { root: root_str };
    let grant = GrantIssuer::new(vec![kind.clone()])
        .issue(kind)
        .map_err(|err| files_err(&err.to_string()))?;
    FilesPower::from_grant(grant).map_err(|err| files_err(&err.to_string()))
}

impl JsFilesBridge for GrantedJsFilesBridge {
    fn run_files(&self, request_json: &str) -> String {
        let req = match serde_json::from_str::<JsFilesReq>(request_json) {
            Ok(r) => r,
            Err(e) => return self.record(files_err(&format!("invalid files request: {e}"))),
        };
        match self.execute(&req) {
            Ok(reply) => reply,
            Err(refusal) => self.record(refusal),
        }
    }
}

fn root_not_granted(grantee: &str, root: &str, required: FilesGrantMode) -> Refusal {
    let mode = if root == "config" || required == FilesGrantMode::Read {
        "read"
    } else {
        "read-write"
    };
    cli_refusal(
        "GRANT_REFUSED",
        format!("grantee {grantee:?} is not granted files access to root {root:?}"),
        format!(
            "Declare capabilities: [\"files\"] and add {{ root: {root:?}, mode: {mode:?} }} to roster.grants[{grantee:?}].files."
        ),
    )
}

fn write_not_granted(grantee: &str, decl: &FilesGrantDecl) -> Refusal {
    let fix = if decl.root == "config" {
        String::from(
            "Root \"config\" is read-only; write to a declared state root granted in roster.grants.",
        )
    } else {
        format!(
            "Set mode: \"read-write\" on {{ root: {:?} }} in roster.grants[{grantee:?}].files.",
            decl.root
        )
    };
    cli_refusal(
        "GRANT_REFUSED",
        format!(
            "grantee {grantee:?} has read-only files access to root {:?}",
            decl.root
        ),
        fix,
    )
}

fn map_files_err(err: &FilesError) -> Refusal {
    match err {
        FilesError::PathEscape { .. } | FilesError::SymlinkRejected { .. } => cli_refusal(
            "GRANT_REFUSED",
            err.to_string(),
            "Pass a relative path without '..' segments or symlinks under a granted root.",
        ),
        FilesError::InvalidRoot { .. }
        | FilesError::NotFound { .. }
        | FilesError::Io { .. }
        | FilesError::Sqlite { .. } => files_err(&err.to_string()),
    }
}

fn files_err(detail: &str) -> Refusal {
    cli_refusal(
        "FILES_ERROR",
        format!("files operation failed: {detail}"),
        "Check the root name, relative path, and file permissions passed to powers.files.",
    )
}

#[cfg(test)]
mod tests {
    use super::GrantedJsFilesBridge;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::symlink;
    use telar_core::protocol::{RosterSpec, StoredInstallationSpec};
    use telar_js::JsFilesBridge;
    use telar_scratch::scratch;
    use telar_std::host::{GrantedBridge, PieceId, WorldRoots};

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

    fn make_bridge(
        tag: &str,
        grants_json: &str,
    ) -> (
        telar_scratch::Scratch,
        telar_scratch::Scratch,
        GrantedJsFilesBridge,
    ) {
        let dir = scratch(tag).unwrap();
        let outside = scratch(&format!("{tag}-out")).unwrap();
        let cfg = dir.join("config");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("settings.txt"), "cfg-ok").unwrap();
        fs::write(outside.join("secret.txt"), "nope").unwrap();
        let roots = WorldRoots {
            config: cfg,
            granted: dir.join("roots"),
            artifacts: dir.join("artifacts"),
        };
        let bridge = GrantedJsFilesBridge::new(roster_from_grants(grants_json), roots);
        (dir, outside, bridge)
    }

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

    #[test]
    fn granted_files_bridge_reads_writes_and_removes_inside_roots() {
        let (_dir, _out, bridge) = make_bridge("files-bridge-rw", SAMPLE_GRANTS);
        bridge.call_as(PieceId::parse("acme/runner/r/1"));
        assert_eq!(
            call(
                &bridge,
                &json!({"op":"read","root":"config","path":"settings.txt"})
            ),
            json!({"ok": true, "content": "cfg-ok"})
        );
        assert_eq!(
            call(
                &bridge,
                &json!({"op":"read","root":"workspaces","path":"nested/a.txt"})
            ),
            json!({"ok": true, "content": null})
        );
        assert_eq!(
            call(
                &bridge,
                &json!({"op":"write","root":"workspaces","path":"nested/a.txt","content":"hello"})
            ),
            json!({"ok": true})
        );
        assert_eq!(
            call(
                &bridge,
                &json!({"op":"read","root":"workspaces","path":"nested/a.txt"})
            ),
            json!({"ok": true, "content": "hello"})
        );
        assert_eq!(
            call(
                &bridge,
                &json!({"op":"remove","root":"workspaces","path":"nested/a.txt"})
            ),
            json!({"ok": true, "removed": true})
        );
        assert_eq!(
            call(
                &bridge,
                &json!({"op":"remove","root":"workspaces","path":"nested/a.txt"})
            ),
            json!({"ok": true, "removed": false})
        );
    }

    #[test]
    fn granted_files_bridge_refuses_ungranted_readonly_escapes_and_symlinks() {
        let (dir, outside, bridge) = make_bridge("files-bridge-deny", SAMPLE_GRANTS);
        assert_eq!(
            call(
                &bridge,
                &json!({"op":"read","root":"workspaces","path":"a.txt"})
            )["code"],
            json!("GRANT_REFUSED")
        );
        bridge.call_as(PieceId::parse("acme/runner/r/1"));
        for req in [
            json!({"op":"write","root":"config","path":"settings.txt","content":"x"}),
            json!({"op":"remove","root":"config","path":"settings.txt"}),
            json!({"op":"write","root":"ro","path":"x","content":"y"}),
            json!({"op":"read","root":"other","path":"x"}),
            json!({"op":"read","root":"workspaces","path":"../secret.txt"}),
        ] {
            assert_eq!(call(&bridge, &req)["code"], json!("GRANT_REFUSED"), "{req}");
        }
        fs::create_dir_all(dir.join("roots/workspaces")).unwrap();
        symlink(
            outside.join("secret.txt"),
            dir.join("roots/workspaces/link.txt"),
        )
        .unwrap();
        for req in [
            json!({"op":"read","root":"workspaces","path":"link.txt"}),
            json!({"op":"remove","root":"workspaces","path":"link.txt"}),
        ] {
            assert_eq!(call(&bridge, &req)["code"], json!("GRANT_REFUSED"), "{req}");
        }
        assert_eq!(
            serde_json::from_str::<Value>(&bridge.run_files("{bad")).unwrap()["code"],
            json!("FILES_ERROR")
        );
    }

    const NESTED_GRANTS: &str = r#"{
      "acme": {
        "roots": [{"root": "workspaces"}, {"root": "a/b"}],
        "files": [
          {"root": "config", "mode": "read"},
          {"root": "workspaces"},
          {"root": "a/b"}
        ]
      }
    }"#;

    #[test]
    fn granted_files_bridge_refuses_symlinked_root_leaves_and_nested_ancestors() {
        let (dir, outside, bridge) = make_bridge("files-bridge-symroot", NESTED_GRANTS);
        bridge.call_as(PieceId::parse("acme/runner/r/1"));
        fs::create_dir_all(dir.join("roots")).unwrap();
        symlink(&outside, dir.join("roots/workspaces")).unwrap();
        symlink(&outside, dir.join("roots/a")).unwrap();
        for root in ["workspaces", "a/b"] {
            for req in [
                json!({"op":"read","root":root,"path":"secret.txt"}),
                json!({"op":"write","root":root,"path":"pwn.txt","content":"x"}),
                json!({"op":"remove","root":root,"path":"secret.txt"}),
            ] {
                assert_eq!(call(&bridge, &req)["code"], json!("GRANT_REFUSED"), "{req}");
            }
        }
        assert!(outside.join("secret.txt").exists());
        assert!(!outside.join("pwn.txt").exists());
        assert!(!outside.join("b").exists());
    }

    #[test]
    fn granted_files_bridge_refuses_symlinked_roots_base_and_config_root() {
        let dir = scratch("files-bridge-symbase").unwrap();
        let outside = scratch("files-bridge-symbase-out").unwrap();
        fs::write(outside.join("secret.txt"), "keep").unwrap();
        let sym_cfg = dir.join("config");
        let sym_base = dir.join("roots");
        symlink(&outside, &sym_cfg).unwrap();
        symlink(&outside, &sym_base).unwrap();
        let roots = WorldRoots {
            config: sym_cfg,
            granted: sym_base,
            artifacts: dir.join("artifacts"),
        };
        let bridge = GrantedJsFilesBridge::new(roster_from_grants(NESTED_GRANTS), roots);
        bridge.call_as(PieceId::parse("acme/runner/r/1"));
        for req in [
            json!({"op":"read","root":"config","path":"secret.txt"}),
            json!({"op":"read","root":"workspaces","path":"secret.txt"}),
            json!({"op":"write","root":"workspaces","path":"pwn.txt","content":"x"}),
            json!({"op":"remove","root":"workspaces","path":"secret.txt"}),
        ] {
            assert_eq!(call(&bridge, &req)["code"], json!("GRANT_REFUSED"), "{req}");
        }
        assert!(outside.join("secret.txt").exists());
        assert!(!outside.join("pwn.txt").exists());
    }
}

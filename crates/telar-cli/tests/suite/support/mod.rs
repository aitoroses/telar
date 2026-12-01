#![cfg(test)]
#![expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]

use assert_cmd::Command;
use serde_json::{Value, json};
use std::fs;
use std::iter;
use std::path::{Path, PathBuf};
use telar_scenario::fixture::{Applied, Stdio, apply, bundle, installation, write_trail};
use telar_scratch::{Scratch, scratch};

const EXPLORE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../telar-scenario/tests/fixtures/explore"
);

pub(super) struct Home {
    pub(super) root: Scratch,
    pub(super) config: PathBuf,
    pub(super) name: String,
}

impl Home {
    pub(super) fn new(tag: &str, name: &str) -> Self {
        let root = scratch(tag).unwrap();
        let config = root.join("team");
        fs::create_dir_all(&config).unwrap();
        let home = Self {
            root,
            config,
            name: name.to_owned(),
        };
        let host_dir = home.root.join("xdg-config/telar").join(name);
        fs::create_dir_all(&host_dir).unwrap();
        let host = json!({"format": "telar.home/1", "name": name, "configDir": home.config});
        fs::write(host_dir.join("host.json"), format!("{host}\n")).unwrap();
        home
    }

    pub(super) fn installed(tag: &str, name: &str, module: &str) -> Self {
        let home = Self::new(tag, name);
        let source = bundled(&home.config, module);
        home.telar().args(["init", &source]).assert().success();
        home
    }

    pub(super) fn fixture(tag: &str) -> Self {
        Self::installed(tag, "fixture", &installation(&[]))
    }

    pub(super) fn checkable(tag: &str) -> Self {
        let read = |file: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(format!("{EXPLORE}/{file}")).unwrap()).unwrap()
        };
        let mut scenario = read("clean.scenario.json");
        scenario["spec"] = read("clean.spec.json");
        Self::installed(tag, "fixture", &installation(&[scenario]))
    }

    pub(super) fn state_dir(&self) -> PathBuf {
        self.root.join("xdg-state/telar").join(&self.name)
    }

    pub(super) fn share_dir(&self) -> PathBuf {
        let data = self.root.join("xdg-data/telar").join(&self.name);
        fs::create_dir_all(&data).unwrap();
        data
    }

    pub(super) fn trail(&self) -> PathBuf {
        self.root
            .join("xdg-data/telar")
            .join(&self.name)
            .join("trail.sqlite")
    }

    pub(super) fn place(&self, scenario: &Path, plugins: &[Stdio<'_>]) -> PathBuf {
        let trail = self.trail();
        let data = trail.parent().unwrap();
        fs::create_dir_all(data).unwrap();
        for file in ["trail.sqlite", "trail.sqlite-wal", "trail.sqlite-shm"] {
            if data.join(file).exists() {
                fs::remove_file(data.join(file)).unwrap();
            }
        }
        write_trail(scenario, &trail, plugins).unwrap();
        trail
    }

    pub(super) fn place_value(&self, scenario: &Value, plugins: &[Stdio<'_>]) -> PathBuf {
        let path = self.root.join("seed.scenario.json");
        fs::write(&path, scenario.to_string()).unwrap();
        self.place(&path, plugins)
    }

    pub(super) fn apply(&self, spec: Option<&Value>, inputs: &[Value]) -> Applied {
        let trail = self.trail();
        fs::create_dir_all(trail.parent().unwrap()).unwrap();
        let applied = apply(&trail, spec, inputs, &[]).unwrap();
        assert_eq!(applied.refusal, None, "{applied:?}");
        applied
    }

    pub(super) fn telar(&self) -> Command {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
        cmd.current_dir(&self.config)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("XDG_CONFIG_HOME", self.root.join("xdg-config"))
            .env("XDG_DATA_HOME", self.root.join("xdg-data"))
            .env("XDG_STATE_HOME", self.root.join("xdg-state"));
        cmd
    }

    pub(super) fn seat(&self, seat: &str) -> Command {
        let mut cmd = self.telar();
        cmd.env("TELAR_SEAT", format!("{}/{seat}", self.name));
        cmd
    }
}

pub(super) fn declared_name(module: &str) -> String {
    let (_, rest) = module
        .split_once("export const declare = {")
        .or_else(|| module.split_once("defineInstallation({"))
        .unwrap();
    let (_, after) = rest.split_once("name:").unwrap();
    let (name, _) = after
        .trim_start()
        .strip_prefix('"')
        .unwrap()
        .split_once('"')
        .unwrap();
    name.to_owned()
}

pub(super) fn bundled(dir: &Path, module: &str) -> String {
    bundled_exporting(dir, module, &[])
}

pub(super) fn bundled_exporting(dir: &Path, module: &str, exports: &[&str]) -> String {
    let name = declared_name(module);
    let types: String = iter::once(name.as_str())
        .chain(exports.iter().copied())
        .enumerate()
        .map(|(at, export)| {
            if export
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                format!("export declare const {export}: any;\n")
            } else {
                format!("declare const export{at}: any;\nexport {{ export{at} as {export:?} }};\n")
            }
        })
        .collect();
    bundled_typed(dir, module, &types)
}

pub(super) fn bundled_typed(dir: &Path, module: &str, types: &str) -> String {
    let name = declared_name(module);
    let mut document: Value = serde_json::from_str(&bundle(&name, module)).unwrap();
    document["types"] = Value::from(types);
    fs::write(
        dir.join(format!("{name}.telar.json")),
        format!("{document}\n"),
    )
    .unwrap();
    format!("./{name}.telar.json")
}

pub(super) fn send_hook_installation(verdict: &str) -> String {
    format!(
        r#"const verdict = {verdict};
export const guild = {{ config: (settings) => settings }};
export const declare = {{ type: "declare", v: 1, name: "guild", capabilities: [], opens: [], fills: ["hook:guild.send"], wraps: [] }};
export function call(frame) {{
  const answer = (value) => ({{ type: "answer", id: frame.id, value }});
  if (frame.point === "install:admit" || frame.point === "install:pack") return answer([]);
  if (frame.point === "install:spec") return answer(null);
  if (frame.point === "install:test") return answer([]);
  if (frame.point === "hook:guild.send") return answer(verdict(frame));
  return {{ type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point }};
}}
"#
    )
}

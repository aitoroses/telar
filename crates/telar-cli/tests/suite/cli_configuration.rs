#[cfg(test)]
mod tests {
    use crate::support::{parse_refusal, telar_bin, telar_cmd, without_ambient_telar};
    use assert_cmd::Command;
    use predicates::prelude::PredicateBooleanExt;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;
    use std::process::Output;
    use std::thread::{self, JoinHandle};
    use telar_scratch::scratch;

    const BUNDLE: &str = include_str!("../fixtures/score-module.mjs");
    const TYPES: &str = include_str!("../../../../examples/score/installation.d.mts");
    const EMBED_INSTALL_TS: &str = r#"import {
  answer,
  compile,
  contract,
  defineClass,
  engine,
  fields,
  fromAnswer,
  installation,
  protocol,
  role,
  set,
  step,
  t,
  type Seating,
} from "telar/spec";
import { choiceKind, judgmentProtocol, ladder, withRungLabels } from "telar/std";
import { scenario } from "telar/scenario";

interface DemoConfig {
  readonly name: string;
  readonly seating?: Seating;
}

const reviewerBase = role("reviewer", { view: "blind" });
const userBase = role("user", { view: "all" });
const policy = ladder([{ role: reviewerBase, label: "cheap", threshold: 0.9 }], {
  role: userBase,
  label: "user",
});
const shipIt = judgmentProtocol({
  question: "ship-it",
  questionVersion: "1",
  input: t.struct({ title: t.string({ nonEmpty: true }) }),
  kind: choiceKind({ options: ["yes", "no"] }),
  rungs: policy.rungs,
  policy: policy.policy,
});
const reviewer = withRungLabels(reviewerBase, ["cheap"]);
const user = withRungLabels(userBase, ["user"]);
const ops = defineClass("ops", { authorized: [user] });
const noteAnswer = contract("note-answer", { text: t.string({ nonEmpty: true }) });
const noteData = fields({
  topic: t.string({ nonEmpty: true }),
  summary: engine(t.optional(t.string({ nonEmpty: true }))),
});
const noteProto = protocol("note", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: noteData,
  steps: [
    step("finish", {
      from: "open",
      to: "done",
      needs: [answer(user, noteAnswer)],
      then: [set(noteData.summary, fromAnswer("text"))],
    }),
  ],
});

function buildInst(config: DemoConfig) {
  return installation({
    name: config.name,
    roles: [reviewer, user],
    classes: [ops],
    root: shipIt.protocol,
    protocols: [shipIt.protocol, noteProto],
    roster: { seating: {}, caps: {}, grants: {} },
  });
}

export const demo = {
  config(settings: DemoConfig): DemoConfig {
    return settings;
  },
};

export const declare = {
  type: "declare",
  v: 1,
  name: "demo",
  capabilities: [],
  opens: [],
  fills: [],
  wraps: [],
};

interface CallFrame {
  readonly id: string;
  readonly point: string;
  readonly args?: { readonly config?: DemoConfig };
}

export function call(frame: CallFrame) {
  const cfg = frame.args?.config ?? { name: "demo" };
  if (frame.point === "install:admit") {
    return { type: "answer", id: frame.id, value: [] };
  }
  const inst = buildInst(cfg);
  if (frame.point === "install:spec") {
    return { type: "answer", id: frame.id, value: compile(inst) };
  }
  if (frame.point === "install:pack") {
    const sc = scenario({
      id: "embed/ship-it-settles",
      title: "embedded SDK compiles and runs a judgment scenario",
      stories: ["story-33"],
      spec: inst,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$j", {
        protocol: shipIt.protocol,
        data: {
          question: "ship-it",
          questionVersion: "1",
          outcomes: ["yes", "no"],
          input: { title: "outside-embed" },
        },
      })
      .bindSeat("$cheap", {
        binding: "case",
        role: reviewer,
        case: "$j",
        labels: { rung: "cheap" },
      })
      .answer(
        {
          case: "$j",
          seat: "$cheap",
          payload: { option: "yes", probability: 0.95, cost: 0.001, rationale: "Looks good" },
        },
        {
          expect: {
            states: { $j: "settled-yes" },
            phases: { $j: "closed" },
            data: { $j: { settled: "yes", settledRungIndex: 0 } },
          },
        },
      )
      .build();
    return { type: "answer", id: frame.id, value: [sc] };
  }
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
"#;

    fn telar(path: &Path) -> Command {
        let mut cmd = telar_cmd();
        cmd.current_dir(path)
            .env("PATH", "")
            .env("XDG_CONFIG_HOME", path.join(".xdg-config"))
            .env("XDG_DATA_HOME", path.join(".xdg-data"))
            .env("XDG_STATE_HOME", path.join(".xdg-state"));
        cmd
    }

    fn installation(path: &Path) {
        fs::write(path.join("installation.mjs"), BUNDLE).unwrap();
        fs::write(path.join("installation.d.mts"), TYPES).unwrap();
    }

    #[test]
    fn init_and_check_admit_and_replay_the_installation_pack() {
        let dir = scratch("init-check").unwrap();
        installation(&dir);
        telar(&dir)
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        assert!(dir.join("tsconfig.json").is_file());
        let config = fs::read_to_string(dir.join("telar.config.ts")).unwrap();
        assert!(config.contains("./installation.mjs"));
        telar(&dir)
            .arg("check")
            .assert()
            .success()
            .stdout(contains("1 scenarios, replay ok"));

        let project = "export const name: string = 'outside';\n";
        fs::write(dir.join("project.ts"), project).unwrap();
        fs::write(
            dir.join("telar.config.ts"),
            r#"
import { score } from "./installation.mjs";
import { name } from "./project.ts";
const cfg = score.config({ name, seating: { roles: { lead: { manual: true } } } });
export default cfg;
"#,
        )
        .unwrap();
        let lock = fs::read_to_string(dir.join("telar.lock")).unwrap();
        telar(&dir)
            .arg("check")
            .assert()
            .success()
            .stdout(contains("CHECKED outside"));
        assert_eq!(fs::read_to_string(dir.join("telar.lock")).unwrap(), lock);
        let locked: Value = serde_json::from_str(&lock).unwrap();
        assert_eq!(locked["imports"].as_array().unwrap().len(), 1);
        assert_eq!(locked["imports"][0]["source"], "./installation.mjs");

        fs::write(dir.join("project.ts"), "export const name = 14;\n").unwrap();
        telar(&dir)
            .arg("check")
            .assert()
            .failure()
            .stdout(contains("Type 'number' is not assignable to type 'string'"));
        assert_eq!(fs::read_to_string(dir.join("telar.lock")).unwrap(), lock);
    }

    #[test]
    fn check_refuses_a_stale_lock_and_only_update_rewrites_it() {
        let dir = scratch("stale-lock").unwrap();
        installation(&dir);
        telar(&dir)
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        let lock = fs::read_to_string(dir.join("telar.lock")).unwrap();
        let module = fs::read_to_string(dir.join("installation.mjs")).unwrap();
        fs::write(dir.join("installation.mjs"), format!("{module}\n")).unwrap();

        telar(&dir)
            .arg("check")
            .assert()
            .failure()
            .stdout(contains("LOCK_STALE").and(contains("run telar update")));
        assert_eq!(fs::read_to_string(dir.join("telar.lock")).unwrap(), lock);

        telar(&dir)
            .arg("update")
            .assert()
            .success()
            .stdout(contains("./installation.mjs ").and(contains(" -> ")));
        assert_ne!(fs::read_to_string(dir.join("telar.lock")).unwrap(), lock);
        telar(&dir).arg("check").assert().success();
    }

    fn make_types_stale(dir: &Path) -> String {
        let spec_types = dir.join(".telar/types/telar/spec.ts");
        let fresh = fs::read_to_string(&spec_types).unwrap();
        fs::write(&spec_types, "export type Stale = never;\n").unwrap();
        fs::remove_file(dir.join(".telar/types/telar/std.ts")).unwrap();
        fresh
    }

    fn assert_types_fresh(dir: &Path, fresh: &str) {
        let spec = fs::read_to_string(dir.join(".telar/types/telar/spec.ts")).unwrap();
        assert_eq!(spec, fresh, "update did not refresh spec.ts");
        let std_types = dir.join(".telar/types/telar/std.ts");
        assert!(std_types.is_file(), "update did not restore std.ts");
    }

    #[test]
    fn embedded_telar_sdk_resolves_spec_std_and_scenario_without_node() {
        let dir = scratch("embed-sdk-outside").unwrap();
        let cache = dir.join("cache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(dir.join("installation.ts"), EMBED_INSTALL_TS).unwrap();

        let mut init_cmd = telar(&dir);
        init_cmd.env("XDG_CACHE_HOME", &cache);
        init_cmd
            .args(["init", "./installation.ts"])
            .assert()
            .success();

        let tsconfig: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("tsconfig.json")).unwrap()).unwrap();
        for specifier in ["telar/spec", "telar/std", "telar/scenario"] {
            let mapped = tsconfig["compilerOptions"]["paths"][specifier][0]
                .as_str()
                .unwrap();
            assert!(
                mapped.starts_with("./.telar/types/") && dir.join(mapped).is_file(),
                "{mapped} is not a project-relative SDK file"
            );
        }

        let fresh = make_types_stale(&dir);

        let mut check_cmd = telar(&dir);
        check_cmd.env("XDG_CACHE_HOME", &cache);
        check_cmd
            .arg("check")
            .assert()
            .success()
            .stdout(contains("CHECKED demo (1 scenarios, replay ok"));
        let mut update_cmd = telar(&dir);
        update_cmd.env("XDG_CACHE_HOME", &cache);
        update_cmd.arg("update").assert().success();
        assert_types_fresh(&dir, &fresh);

        let lock = fs::read_to_string(dir.join("telar.lock")).unwrap();
        let locked: Value = serde_json::from_str(&lock).unwrap();
        assert_eq!(locked["imports"].as_array().unwrap().len(), 1);
        assert_eq!(locked["imports"][0]["source"], "./installation.ts");

        let broken = EMBED_INSTALL_TS.replace(r#"from: "open""#, r#"from: "missing""#);
        fs::write(dir.join("installation.ts"), broken).unwrap();
        let mut bad_cmd = telar(&dir);
        bad_cmd.env("XDG_CACHE_HOME", &cache);
        bad_cmd
            .arg("check")
            .assert()
            .failure()
            .stdout(contains("CONFIG_TYPES"));
        assert_eq!(fs::read_to_string(dir.join("telar.lock")).unwrap(), lock);
    }

    #[test]
    fn host_refuses_a_config_that_check_refuses_with_the_same_refusal() {
        let dir = scratch("host-admits-like-check").unwrap();
        let outside = scratch("host-admits-cache").unwrap();
        let cache = outside.join("missing").join("cache");
        fs::write(dir.join("installation.ts"), EMBED_INSTALL_TS).unwrap();
        let run = |args: &[&str]| {
            let mut cmd = telar(&dir);
            cmd.env("XDG_CACHE_HOME", &cache);
            for (key, sub) in [
                ("XDG_CONFIG_HOME", "config"),
                ("XDG_DATA_HOME", "data"),
                ("XDG_STATE_HOME", "state"),
            ] {
                cmd.env(key, dir.join(sub));
            }
            cmd.args(args).output().unwrap()
        };
        assert!(!cache.exists());
        assert!(run(&["init", "./installation.ts"]).status.success());
        let checked = run(&["check"]);
        assert!(checked.status.success(), "{checked:?}");
        assert!(run(&["check"]).status.success());
        assert!(run(&["host", "--once"]).status.success());

        fs::write(
            dir.join("telar.config.ts"),
            "import { demo as installation } from \"./installation.ts\";\n\nexport default installation.config({ name: \"demo\", areas: [] });\n",
        )
        .unwrap();
        let check = run(&["check"]);
        let host = run(&["host", "--once"]);
        assert_eq!(check.status.code(), Some(1));
        assert_eq!(host.status.code(), Some(1));
        assert_eq!(host.stderr, b"");
        let refusal = String::from_utf8(host.stdout).unwrap();
        assert!(refusal.contains("TS2353"), "{refusal}");
        assert_eq!(refusal, String::from_utf8(check.stdout).unwrap());
    }

    #[test]
    fn init_writes_a_config_that_checks_for_hyphenated_names() {
        for name in ["acme-desk", "telar-guild-config"] {
            let dir = scratch(&format!("init-{name}")).unwrap();
            let cache = dir.join("cache");
            fs::create_dir_all(&cache).unwrap();
            let module = EMBED_INSTALL_TS
                .replace("export const demo = {", "const demo = {")
                .replace(r#"name: "demo""#, &format!(r#"name: "{name}""#))
                + &format!("\nexport {{ demo as \"{name}\" }};\n");
            fs::write(dir.join("installation.ts"), module).unwrap();

            let mut init_cmd = telar(&dir);
            init_cmd.env("XDG_CACHE_HOME", &cache);
            init_cmd
                .args(["init", "./installation.ts"])
                .assert()
                .success();
            assert_eq!(
                fs::read_to_string(dir.join("telar.config.ts")).unwrap(),
                format!(
                    "import {{ \"{name}\" as installation }} from \"./installation.ts\";\n\nexport default installation.config({{\n  name: \"{name}\",\n  seating: {{\n    roles: {{\n      reviewer: {{ manual: true }},\n      user: {{ manual: true }},\n    }},\n  }},\n}});\n"
                )
            );

            let mut check_cmd = telar(&dir);
            check_cmd.env("XDG_CACHE_HOME", &cache);
            check_cmd
                .arg("check")
                .assert()
                .success()
                .stdout(contains(format!("CHECKED {name} (1 scenarios, replay ok")));
        }
    }

    #[test]
    fn init_and_check_refuse_a_module_without_an_export_under_its_declared_name() {
        let dir = scratch("init-export-missing").unwrap();
        let cache = dir.join("cache");
        fs::create_dir_all(&cache).unwrap();
        let module = EMBED_INSTALL_TS.replace(r#"name: "demo""#, r#"name: "acme-desk""#);
        fs::write(dir.join("installation.ts"), module).unwrap();
        let assert_refusal = |stdout: &[u8]| {
            let refusal = parse_refusal(stdout);
            assert_eq!(refusal["code"], "INSTALLATION_EXPORT_MISSING");
            assert_eq!(
                refusal["message"],
                r#"./installation.ts declares installation "acme-desk" but exports nothing under that name"#
            );
            assert_eq!(
                refusal["fix"],
                r#"Export the installation under its own name: export { installation as "acme-desk" };"#
            );
        };

        let mut init_cmd = telar(&dir);
        init_cmd.env("XDG_CACHE_HOME", &cache);
        let init = init_cmd
            .args(["init", "./installation.ts"])
            .assert()
            .failure();
        assert_refusal(&init.get_output().stdout);
        assert!(!dir.join("telar.config.ts").exists());

        fs::write(
            dir.join("telar.config.ts"),
            "import { demo as installation } from \"./installation.ts\";\n\nexport default installation.config({ name: \"acme-desk\" });\n",
        )
        .unwrap();
        let mut check_cmd = telar(&dir);
        check_cmd.env("XDG_CACHE_HOME", &cache);
        let check = check_cmd.arg("check").assert().failure();
        assert_refusal(&check.get_output().stdout);
    }

    #[test]
    fn check_installation_compat_script_passes_valid_and_catches_removed_export() {
        let dir = scratch("compat-script").unwrap();
        let ok_file = dir.join("ok/installation.ts");
        let bad_file = dir.join("bad/installation.ts");
        let poison = dir.join("poison");
        fs::create_dir_all(ok_file.parent().unwrap()).unwrap();
        fs::create_dir_all(bad_file.parent().unwrap()).unwrap();
        fs::create_dir_all(&poison).unwrap();
        fs::write(&ok_file, EMBED_INSTALL_TS).unwrap();
        let bad_source = EMBED_INSTALL_TS
            .replace(
                "withRungLabels } from \"telar/std\"",
                "withRungLabels, removedExport } from \"telar/std\"",
            )
            .replace(
                "const reviewerBase",
                "const gone = removedExport;\nconst reviewerBase",
            );
        fs::write(&bad_file, bad_source).unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/check-installation-compat.sh");
        let telar_bin = telar_bin().to_str().unwrap();

        without_ambient_telar(&script)
            .args([telar_bin, ok_file.to_str().unwrap()])
            .env("HOME", &poison)
            .env("XDG_CONFIG_HOME", poison.join("c"))
            .env("XDG_STATE_HOME", poison.join("s"))
            .env("XDG_DATA_HOME", poison.join("d"))
            .env("XDG_CACHE_HOME", poison.join("k"))
            .env("TELAR_SEAT", "telar/none")
            .env("TELAR_INSTANCE", "none")
            .assert()
            .success()
            .stdout(contains("CHECKED demo (1 scenarios, replay ok"));
        assert_eq!(fs::read_dir(&poison).unwrap().count(), 0);

        let bad_out = without_ambient_telar(&script)
            .args([telar_bin, bad_file.to_str().unwrap()])
            .assert()
            .failure()
            .get_output()
            .clone();
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&bad_out.stdout),
            String::from_utf8_lossy(&bad_out.stderr)
        );
        assert!(combined.contains("removedExport"), "{combined}");
    }

    fn warn_installation_ts(name: &str, warn_body: &str, caps: &str, grants: &str) -> String {
        format!(
            r#"import {{
  answer,
  contract,
  defineClass,
  defineInstallation,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
}} from "telar/spec";
import {{ scenario }} from "telar/scenario";

const lead = role("lead", {{ view: "all" }});
const ops = defineClass("ops", {{ authorized: [lead] }});
const done = contract("done", {{ note: t.string({{ nonEmpty: true }}) }});
const task = protocol("task", {{
  states: ["open", "closed"],
  start: "open",
  final: ["closed"],
  data: fields({{ title: t.string({{ nonEmpty: true }}) }}),
  steps: [step("close", {{ from: "open", to: "closed", needs: [answer(lead, done)], then: [] }})],
}});

const inst = defineInstallation({{
  name: "{name}",
  capabilities: [{caps}],
  spec: ({{ name: instName }}) =>
    installation({{
      name: instName,
      roles: [lead],
      classes: [ops],
      root: task,
      protocols: [task],
      roster: {{ seating: {{}}, caps: {{}}, grants: {grants} }},
    }}),
  test: (_cfg, spec) => [
    {{
      scenario: scenario({{ id: "{name}/open", title: "opens a task", spec }})
        .open("$t", {{ protocol: task, data: {{ title: "Ship" }} }})
        .build(),
    }},
  ],
  {warn_body}
}});

export {{ inst as {name} }};
export const declare = inst.declare;
export const call = inst.call;
"#
        )
    }

    fn handle_release_stream(mut stream: TcpStream) {
        let mut buf = [0_u8; 4096];
        let n = stream.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let body = if req.contains("/repos/org/released/releases") {
            r#"[{"tag_name":"v1.0.0"}]"#
        } else {
            "[]"
        };
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        drop(stream.write_all(resp.as_bytes()));
        drop(stream.flush());
    }

    fn spawn_releases_server(max: usize) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let authority = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        let handle = thread::spawn(move || {
            for stream in (0..max).filter_map(|_| listener.accept().ok().map(|(s, _)| s)) {
                handle_release_stream(stream);
            }
        });
        (authority, handle)
    }

    fn run_in_shared_xdg(root: &Path, cwd: &Path, args: &[&str]) -> Output {
        let mut cmd = telar_cmd();
        cmd.current_dir(cwd)
            .env("PATH", "")
            .env("XDG_CONFIG_HOME", root.join("xdg-config"))
            .env("XDG_DATA_HOME", root.join("xdg-data"))
            .env("XDG_STATE_HOME", root.join("xdg-state"))
            .args(args)
            .output()
            .unwrap()
    }

    fn run_json_shared(root: &Path, cwd: &Path, args: &[&str]) -> Value {
        let out = run_in_shared_xdg(root, cwd, args);
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn assert_warn_check_all(dir: &Path, warn_dir: &Path, quiet_dir: &Path) {
        assert!(
            run_in_shared_xdg(dir, warn_dir, &["resume", "alpha"])
                .status
                .success()
        );
        assert!(
            run_in_shared_xdg(dir, quiet_dir, &["resume", "beta"])
                .status
                .success()
        );
        let all_text =
            String::from_utf8(run_in_shared_xdg(dir, dir, &["check", "--all"]).stdout).unwrap();
        assert!(all_text.contains("ok (1 warning)"), "{all_text}");
        assert!(
            all_text.contains("alpha: WARN cfg.flag: flag has no target"),
            "{all_text}"
        );
        let all_json = run_json_shared(dir, dir, &["check", "--all", "--json"]);
        let alpha = all_json["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["instance"] == "alpha")
            .unwrap();
        assert_eq!(alpha["ok"], json!(true));
        assert_eq!(alpha["warnings"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn check_emits_non_blocking_warnings_in_text_json_and_check_all() {
        let dir = scratch("check-warn-basic").unwrap();
        let (warn_dir, quiet_dir) = (dir.join("warn-inst"), dir.join("quiet-inst"));
        fs::create_dir_all(&warn_dir).unwrap();
        fs::create_dir_all(&quiet_dir).unwrap();
        let warn_mod = warn_installation_ts(
            "alpha",
            r#"warn: () => [{ path: "cfg.flag", message: "flag has no target", fix: "set a target or turn flag off" }],"#,
            "",
            "{}",
        );
        fs::write(warn_dir.join("installation.ts"), warn_mod).unwrap();
        fs::write(
            quiet_dir.join("installation.ts"),
            warn_installation_ts("beta", "", "", "{}"),
        )
        .unwrap();
        assert!(
            run_in_shared_xdg(&dir, &warn_dir, &["init", "./installation.ts"])
                .status
                .success()
        );
        assert!(
            run_in_shared_xdg(&dir, &quiet_dir, &["init", "./installation.ts"])
                .status
                .success()
        );

        let warn_stdout =
            String::from_utf8(run_in_shared_xdg(&dir, &warn_dir, &["check"]).stdout).unwrap();
        assert!(warn_stdout.contains("CHECKED alpha"), "{warn_stdout}");
        assert!(
            warn_stdout
                .contains("WARN cfg.flag: flag has no target (fix: set a target or turn flag off)"),
            "{warn_stdout}"
        );
        let warn_json = run_json_shared(&dir, &warn_dir, &["check", "--json"]);
        assert_eq!(warn_json["ok"], json!(true));
        assert_eq!(warn_json["warnings"][0]["path"], "cfg.flag");

        let quiet_stdout =
            String::from_utf8(run_in_shared_xdg(&dir, &quiet_dir, &["check"]).stdout).unwrap();
        assert!(quiet_stdout.contains("CHECKED beta") && !quiet_stdout.contains("WARN "));
        assert_eq!(
            run_json_shared(&dir, &quiet_dir, &["check", "--json"])["warnings"],
            json!([])
        );
        assert_warn_check_all(&dir, &warn_dir, &quiet_dir);
    }

    fn probe_warn_module(authority: &str) -> String {
        let grants = format!(
            r#"{{ probe: {{ network: [{{ scheme: "http", authority: "{authority}", methods: ["GET"], pathPrefixes: ["/repos/"] }}] }} }}"#
        );
        let warn_body = format!(
            r#"warn: (_cfg, powers) => {{
    const out = [];
    for (const repo of ["org/unreleased", "org/released"]) {{
      const resp = powers.network!({{ url: `http://{authority}/repos/${{repo}}/releases` }});
      if (JSON.parse(resp.body).length === 0) {{
        out.push({{ path: `repos.${{repo}}`, message: `${{repo}} has no published releases`, fix: "publish a release" }});
      }}
    }}
    return out;
  }},"#
        );
        warn_installation_ts("probe", &warn_body, r#""network""#, &grants)
    }

    fn check_json_in(dir: &Path) -> Value {
        let out = telar(dir).args(["check", "--json"]).assert().success();
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    }

    #[test]
    fn check_warn_uses_granted_read_only_network_and_degrades_on_probe_error() {
        let dir = scratch("check-warn-net").unwrap();
        let (authority, handle) = spawn_releases_server(4);
        fs::write(dir.join("installation.ts"), probe_warn_module(&authority)).unwrap();
        telar(&dir)
            .args(["init", "./installation.ts"])
            .assert()
            .success();

        let text = telar(&dir).arg("check").assert().success();
        let stdout = String::from_utf8(text.get_output().stdout.clone()).unwrap();
        assert!(stdout.contains("CHECKED probe") && !stdout.contains("org/released"));
        assert!(
            stdout.contains(
                "WARN repos.org/unreleased: org/unreleased has no published releases (fix: publish a release)"
            ),
            "{stdout}"
        );
        let doc = check_json_in(&dir);
        assert_eq!(doc["warnings"].as_array().unwrap().len(), 1);
        assert_eq!(doc["warnings"][0]["path"], "repos.org/unreleased");
        handle.join().unwrap();

        let deg = telar(&dir).arg("check").assert().success();
        let deg_out = String::from_utf8(deg.get_output().stdout.clone()).unwrap();
        assert!(deg_out.contains("CHECKED probe") && deg_out.contains("WARN check.warn:"));
        let deg_json = check_json_in(&dir);
        assert_eq!(deg_json["ok"], json!(true));
        assert_eq!(deg_json["warnings"][0]["path"], "check.warn");

        telar(&dir).arg("test").assert().success();
        telar(&dir).args(["host", "--once"]).assert().success();
    }

    const ISOLATED_WARN_MODULE: &str = r#"import {
  answer,
  contract,
  defineClass,
  defineInstallation,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
} from "telar/spec";

const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const done = contract("done", { note: t.string({ nonEmpty: true }) });
const task = protocol("task", {
  states: ["open", "closed"],
  start: "open",
  final: ["closed"],
  data: fields({ title: t.string({ nonEmpty: true }) }),
  steps: [step("close", { from: "open", to: "closed", needs: [answer(lead, done)], then: [] })],
});

let teamValue = "alpha";
const inst = defineInstallation({
  name: "iso",
  spec: ({ name }) =>
    installation({
      name,
      roles: [lead],
      classes: [ops],
      root: task,
      protocols: [task],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  fills: {
    "input:iso.team": () => ({ extensions: { "iso.team": teamValue } }),
  },
  pack: (_cfg, spec) => [
    {
      format: "telar.scenario/1",
      id: "iso/fill",
      title: "pack reads unmutated fill state",
      spec,
      steps: [{ input: { kind: "iso.team" }, expect: { extensions: { "iso.team": "alpha" } } }],
    },
  ],
  warn: () => {
    teamValue = "corrupted";
    throw new Error("warn exploded after mutating state");
  },
});

export { inst as iso };
export const declare = inst.declare;
export const call = inst.call;
"#;

    #[test]
    fn check_warn_runs_on_disposable_transport_after_pack_validation() {
        let dir = scratch("check-warn-isolated").unwrap();
        fs::write(dir.join("installation.ts"), ISOLATED_WARN_MODULE).unwrap();
        telar(&dir)
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        let out = telar(&dir).arg("check").assert().success();
        let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();
        assert!(
            stdout.contains("CHECKED iso (1 scenarios, replay ok"),
            "{stdout}"
        );
        assert!(
            stdout.contains("WARN check.warn:") && stdout.contains("warn exploded"),
            "{stdout}"
        );
    }

    #[test]
    fn check_skips_install_warn_when_not_declared_in_fills() {
        let dir = scratch("check-warn-opt-in").unwrap();
        let raw_bundle = EMBED_INSTALL_TS.replace(
            r#"return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };"#,
            r#"if (frame.point === "install:warn") {
    return { type: "error", id: frame.id, code: "UNEXPECTED_CALL", message: "install:warn must not be called" };
  }
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };"#,
        );
        fs::write(dir.join("installation.ts"), raw_bundle).unwrap();
        telar(&dir)
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        let out = telar(&dir).arg("check").assert().success();
        let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();
        assert!(stdout.contains("CHECKED demo"), "{stdout}");
        assert!(!stdout.contains("WARN "), "{stdout}");
        assert_eq!(check_json_in(&dir)["warnings"], json!([]));
    }

    const WAIVED_QUERY_MODULE: &str = r#"import {
  answer,
  childrenEnded,
  contract,
  defineClass,
  defineInstallation,
  fields,
  fromAnswer,
  installation,
  openChild,
  protocol,
  role,
  set,
  step,
  t,
} from "telar/spec";
import { waivedFindings } from "telar/std";

const lead = role("lead", { view: "all" });
const reader = role("reader", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const findingItem = t.struct({
  title: t.string({ nonEmpty: true }),
  detail: t.string({ nonEmpty: true }),
});
const readVerdict = contract("read-verdict", {
  findings: t.array(findingItem),
});
const settleAns = contract(
  "settle-ans",
  t.union({
    AcceptWithWaiver: { reason: t.string({ nonEmpty: true }) },
  }),
);
const readingData = fields({
  findings: t.optional(t.array(findingItem)),
});
const reading = protocol("reading", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: readingData,
  steps: [
    step("report", {
      from: "open",
      to: "done",
      needs: [answer(reader, readVerdict)],
      then: [set(readingData.findings, fromAnswer("findings"))],
    }),
  ],
});
const outcome = protocol("outcome", {
  states: ["open", "reviewing", "done"],
  start: "open",
  final: ["done"],
  data: fields({ title: t.string({ nonEmpty: true }) }),
  children: [reading],
  steps: [
    step("start-review", {
      from: "open",
      to: "reviewing",
      needs: [],
      then: [openChild(reading, { for: reader, data: {} })],
    }),
    step("waive", {
      from: "reviewing",
      to: "done",
      needs: [
        childrenEnded({ protocol: reading, allowEmpty: false }),
        answer(lead, settleAns, { variants: ["AcceptWithWaiver"] }),
      ],
      then: [],
    }),
  ],
});

const inst = defineInstallation({
  name: "wf",
  views: [waivedFindings],
  spec: ({ name }) =>
    installation({
      name,
      roles: [lead, reader],
      classes: [ops],
      root: outcome,
      protocols: [outcome, reading],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
});

export { inst as wf };
export const declare = inst.declare;
export const call = inst.call;
"#;

    fn answer_json_file(dir: &Path, name: &str, case_id: &str, body: &Value) {
        let path = dir.join(name);
        fs::write(&path, body.to_string()).unwrap();
        telar(dir)
            .args(["answer", case_id, path.to_str().unwrap()])
            .assert()
            .success();
    }

    const WAIVED_QUERY_CONFIG: &str = r#"import { wf } from "./installation.ts";
export default {
  ...wf.config({
    name: "wf",
    seating: { roles: { lead: { manual: true }, reader: { manual: true } } },
  }),
  initialCases: [{ kind: "open", protocol: "outcome", data: { title: "Ship F7" } }],
};
"#;

    #[test]
    fn query_waived_findings_lists_waived_child_findings_with_text_and_reason() {
        let dir = scratch("query-waived-findings").unwrap();
        fs::write(dir.join("installation.ts"), WAIVED_QUERY_MODULE).unwrap();
        telar(&dir)
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        fs::write(dir.join("telar.config.ts"), WAIVED_QUERY_CONFIG).unwrap();
        telar(&dir).args(["host", "--once"]).assert().success();
        answer_json_file(
            &dir,
            "read.json",
            "c-000002",
            &json!({
                "findings": [
                    { "title": "Adjacent refactor", "detail": "This cleanup is out of scope" },
                    { "title": "API response bug", "detail": "This is not out of scope" },
                    { "title": "Doc typo", "detail": "Fix punctuation" }
                ]
            }),
        );
        telar(&dir).args(["host", "--once"]).assert().success();
        let reason = "The refactor is out of scope. The API response bug is in scope, but we are deferring it.";
        answer_json_file(
            &dir,
            "waive.json",
            "c-000001",
            &json!({ "_tag": "AcceptWithWaiver", "reason": reason }),
        );
        let out = telar(&dir)
            .args(["query", "waived-findings", "--json"])
            .assert()
            .success();
        let doc: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        let rows = doc["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3, "{doc}");
        assert_eq!(rows[0]["title"], "Adjacent refactor");
        assert_eq!(rows[1]["detail"], "This is not out of scope");
        assert_eq!(rows[2]["reason"], reason);
        for row in rows {
            assert!(row.get("scope").is_none(), "unexpected scope field: {row}");
        }
    }

    #[test]
    fn shared_cache_needs_positive_integer_max_bytes() {
        let dir = scratch("shared-cache-admit").unwrap();
        installation(&dir);
        telar(&dir)
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        let bad_cases = [
            ("missing", "{ cargo: {} }"),
            ("zero", "{ cargo: { maxBytes: 0 } }"),
            ("negative", "{ cargo: { maxBytes: -1 } }"),
            ("non-integer", "{ cargo: { maxBytes: 1.5 } }"),
            ("bad-name", r#"{ "../escape": { maxBytes: 1024 } }"#),
        ];
        for (label, expr) in bad_cases {
            let cfg = format!(
                "import {{ score }} from \"./installation.mjs\";\nexport default score.config({{ name: \"outside\", sharedCaches: {expr}, seating: {{ roles: {{ lead: {{ manual: true }} }} }} }} as never);\n"
            );
            fs::write(dir.join("telar.config.ts"), cfg).unwrap();
            let out = telar(&dir).arg("check").output().unwrap();
            assert!(!out.status.success(), "{label} unexpectedly passed");
            let stdout = String::from_utf8_lossy(&out.stdout);
            let refusal = parse_refusal(&out.stdout);
            assert_eq!(refusal["code"], "INVALID_CONFIG", "{label}: {stdout}");
        }
        let good = "import { score } from \"./installation.mjs\";\nexport default score.config({ name: \"outside\", sharedCaches: { cargo: { maxBytes: 1048576 } }, seating: { roles: { lead: { manual: true } } } } as never);\n";
        fs::write(dir.join("telar.config.ts"), good).unwrap();
        telar(&dir)
            .arg("check")
            .assert()
            .success()
            .stdout(contains("CHECKED outside"));
    }
}

#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::prelude::PredicateBooleanExt;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use telar_scenario::fixture::bundle;
    use telar_scratch::scratch;

    const SCORE_MODULE: &str = include_str!("../fixtures/score-module.mjs");
    const SCORE_TYPES: &str = include_str!("../../../../examples/score/installation.d.mts");
    const DEMO_TYPES: &str = "import type { InstallationConfigBase } from \"telar/spec\";\ndeclare const demo: { config(settings: InstallationConfigBase): InstallationConfigBase };\nexport { demo as \"__NAME__\" };\n";
    const EMBED_INSTALL_JS: &str = r#"import {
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
} from "telar/spec";
import { choiceKind, judgmentProtocol, ladder, withRungLabels } from "telar/std";
import { scenario } from "telar/scenario";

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

function buildInst(config) {
  return installation({
    name: config.name,
    governedBy: ops,
    roles: [reviewer, user],
    classes: [ops],
    root: shipIt.protocol,
    protocols: [shipIt.protocol, noteProto],
    roster: { seating: {}, caps: {}, grants: {} },
  });
}

export const demo = {
  config(settings) {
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

export function call(frame) {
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
        let mut cmd = Command::cargo_bin("telar").unwrap();
        cmd.current_dir(path).env("PATH", "");
        cmd
    }

    fn typed_bundle(name: &str, module: &str, types: &str) -> String {
        let mut document: Value = serde_json::from_str(&bundle(name, module)).unwrap();
        document["types"] = json!(types);
        format!("{document}\n")
    }

    fn installation(path: &Path) {
        fs::write(
            path.join("score.telar.json"),
            typed_bundle("score", SCORE_MODULE, SCORE_TYPES),
        )
        .unwrap();
    }

    fn demo(path: &Path, name: &str, module: &str) -> String {
        let source = format!("./{name}.telar.json");
        let types = DEMO_TYPES.replace("__NAME__", name);
        fs::write(path.join(&source), typed_bundle(name, module, &types)).unwrap();
        source
    }

    #[test]
    fn init_and_check_admit_and_replay_the_installation_pack() {
        let dir = scratch("init-check").unwrap();
        installation(&dir);
        telar(&dir)
            .args(["init", "./score.telar.json"])
            .assert()
            .success();
        assert!(dir.join("tsconfig.json").is_file());
        let config = fs::read_to_string(dir.join("telar.config.ts")).unwrap();
        assert!(config.contains("./score.telar.json"));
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
import { score } from "./score.telar.json";
import { name } from "./project.ts";
const cfg = score.config({ name });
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
        assert_eq!(locked["imports"][0]["source"], "./score.telar.json");

        fs::write(dir.join("project.ts"), "export const name = 14;\n").unwrap();
        telar(&dir)
            .arg("check")
            .assert()
            .failure()
            .stderr(contains("Type 'number' is not assignable to type 'string'"));
        assert_eq!(fs::read_to_string(dir.join("telar.lock")).unwrap(), lock);
    }

    #[test]
    fn check_refuses_a_stale_lock_and_only_update_rewrites_it() {
        let dir = scratch("stale-lock").unwrap();
        installation(&dir);
        telar(&dir)
            .args(["init", "./score.telar.json"])
            .assert()
            .success();
        let lock = fs::read_to_string(dir.join("telar.lock")).unwrap();
        let bundle = fs::read_to_string(dir.join("score.telar.json")).unwrap();
        fs::write(dir.join("score.telar.json"), format!("{bundle}\n")).unwrap();

        telar(&dir)
            .arg("check")
            .assert()
            .failure()
            .stderr(contains("LOCK_STALE").and(contains("run telar update")));
        assert_eq!(fs::read_to_string(dir.join("telar.lock")).unwrap(), lock);

        telar(&dir)
            .arg("update")
            .assert()
            .success()
            .stdout(contains("./score.telar.json ").and(contains(" -> ")));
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
        let source = demo(&dir, "demo", EMBED_INSTALL_JS);

        let mut init_cmd = telar(&dir);
        init_cmd.env("XDG_CACHE_HOME", &cache);
        init_cmd.args(["init", &source]).assert().success();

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
        assert_eq!(locked["imports"][0]["source"], "./demo.telar.json");

        let broken = DEMO_TYPES
            .replace("__NAME__", "demo")
            .replace("InstallationConfigBase", "MissingConfigBase");
        fs::write(
            dir.join("demo.telar.json"),
            typed_bundle("demo", EMBED_INSTALL_JS, &broken),
        )
        .unwrap();
        let mut bad_cmd = telar(&dir);
        bad_cmd.env("XDG_CACHE_HOME", &cache);
        bad_cmd
            .arg("check")
            .assert()
            .failure()
            .stderr(contains("CONFIG_TYPES"));
        assert_eq!(fs::read_to_string(dir.join("telar.lock")).unwrap(), lock);
    }

    #[test]
    fn host_refuses_a_config_that_check_refuses_with_the_same_refusal() {
        let dir = scratch("host-admits-like-check").unwrap();
        let outside = scratch("host-admits-cache").unwrap();
        let cache = outside.join("missing").join("cache");
        let source = demo(&dir, "demo", EMBED_INSTALL_JS);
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
        assert!(run(&["init", &source]).status.success());
        let checked = run(&["check"]);
        assert!(checked.status.success(), "{checked:?}");
        assert!(run(&["check"]).status.success());
        assert!(run(&["host", "--once"]).status.success());

        fs::write(
            dir.join("telar.config.ts"),
            "import { demo as installation } from \"./demo.telar.json\";\n\nexport default installation.config({ name: \"demo\", areas: [] });\n",
        )
        .unwrap();
        let check = run(&["check"]);
        let host = run(&["host", "--once"]);
        assert_eq!(check.status.code(), Some(1));
        assert_eq!(host.status.code(), Some(1));
        assert_eq!(host.stdout, b"");
        let refusal = String::from_utf8(host.stderr).unwrap();
        assert!(refusal.contains("TS2353"), "{refusal}");
        assert_eq!(refusal, String::from_utf8(check.stderr).unwrap());
    }

    #[test]
    fn init_writes_a_config_that_checks_for_hyphenated_names() {
        for name in ["acme-desk", "telar-guild-config"] {
            let dir = scratch(&format!("init-{name}")).unwrap();
            let cache = dir.join("cache");
            fs::create_dir_all(&cache).unwrap();
            let module = EMBED_INSTALL_JS
                .replace("export const demo = {", "const demo = {")
                .replace(r#"name: "demo""#, &format!(r#"name: "{name}""#))
                + &format!("\nexport {{ demo as \"{name}\" }};\n");
            let source = demo(&dir, name, &module);

            let mut init_cmd = telar(&dir);
            init_cmd.env("XDG_CACHE_HOME", &cache);
            init_cmd.args(["init", &source]).assert().success();
            assert_eq!(
                fs::read_to_string(dir.join("telar.config.ts")).unwrap(),
                format!(
                    "import {{ \"{name}\" as installation }} from \"./{name}.telar.json\";\n\nexport default installation.config({{ name: \"{name}\" }});\n"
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
        let module = EMBED_INSTALL_JS.replace(r#"name: "demo""#, r#"name: "acme-desk""#);
        let source = demo(&dir, "demo", &module);
        let assert_refusal = |stderr: &[u8]| {
            let refusal: Value = serde_json::from_slice(stderr).unwrap();
            assert_eq!(refusal["code"], "INSTALLATION_EXPORT_MISSING");
            assert_eq!(
                refusal["message"],
                r#"./demo.telar.json declares installation "acme-desk" but exports nothing under that name"#
            );
            assert_eq!(
                refusal["fix"],
                r#"Export the installation under its own name: export { installation as "acme-desk" };"#
            );
        };

        let mut init_cmd = telar(&dir);
        init_cmd.env("XDG_CACHE_HOME", &cache);
        let init = init_cmd.args(["init", &source]).assert().failure();
        assert_refusal(&init.get_output().stderr);
        assert!(!dir.join("telar.config.ts").exists());

        fs::write(
            dir.join("telar.config.ts"),
            "import { demo as installation } from \"./demo.telar.json\";\n\nexport default installation.config({ name: \"acme-desk\" });\n",
        )
        .unwrap();
        let mut check_cmd = telar(&dir);
        check_cmd.env("XDG_CACHE_HOME", &cache);
        let check = check_cmd.arg("check").assert().failure();
        assert_refusal(&check.get_output().stderr);
    }
}

#[cfg(test)]
mod tests {
    use crate::support::parse_refusal;
    use assert_cmd::Command;
    use predicates::prelude::PredicateBooleanExt;
    use predicates::str::contains;
    use serde_json::Value;
    use std::fs;
    use std::path::Path;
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
        let mut cmd = Command::cargo_bin("telar").unwrap();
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
        let telar_bin = env!("CARGO_BIN_EXE_telar");

        Command::new(&script)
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

        let bad_out = Command::new(&script)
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
}

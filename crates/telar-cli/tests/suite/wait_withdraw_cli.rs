#[cfg(test)]
mod tests {
    use crate::host_runners::tests::World;
    use crate::support::parse_refusal;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    const INSTALLATION: &str = r#"import { defineInstallation, defineRunner } from "telar/spec";

const str = { kind: "string", nonEmpty: true };
const spec = {
  format: "telar.spec/1",
  name: "ww",
  schemas: {
    empty: { kind: "struct", fields: {} },
    "work-data": { kind: "struct", fields: { title: { schema: str } } },
    "ci-in": { kind: "struct", fields: { title: { schema: str } } },
  },
  classes: { ops: { authorizedRoles: ["lead", "worker"], requires: [], admitsImpossible: false } },
  roles: { lead: { view: "all" }, worker: { view: "all" } },
  checks: { "ci.green": { input: "ci-in" } },
  actions: {},
  messages: {},
  root: "work",
  protocols: {
    batch: {
      states: ["start", "running", "done"],
      start: "start",
      final: ["done"],
      data: "work-data",
      children: ["work"],
      steps: [
        { name: "begin", from: "start", to: "running", needs: [], then: [{ kind: "open-child", protocol: "work", forRole: "worker", dataMap: { title: { $literal: "part" } } }] },
        { name: "finish", from: "running", to: "done", needs: [{ kind: "answer", roles: ["lead"], shape: "empty" }], then: [] },
      ],
    },
    work: {
      states: ["open", "built", "done"],
      start: "open",
      final: ["done"],
      data: "work-data",
      children: [],
      steps: [
        { name: "build", from: "open", to: "built", needs: [{ kind: "answer", roles: ["worker"], shape: "empty" }], then: [] },
        { name: "finish", from: "built", to: "done", needs: [{ kind: "answer", roles: ["lead"], shape: "empty" }], then: [] },
      ],
      withdraw: {
        roles: ["lead"],
        states: ["open"],
        guide: "finish {{title}} instead",
        then: [],
      },
    },
  },
  roster: { seating: {}, bindings: { lead: { by: "all" }, worker: { by: "all" } }, caps: {}, grants: { ww: { process: [{ executable: "fake-agent", argsPrefix: [] }] } } },
};

const fake = defineRunner({
  id: "ww/runner/fake/1",
  options: { "~standard": { version: 1, vendor: "ww", validate: (v) => ({ value: v ?? {} }) } },
  wake({ seat, ref }, p) {
    const args = ref ? ["wake-resume", ref] : ["wake-new", seat.seat];
    return JSON.parse(p.process({ executable: "fake-agent", args }).stdout);
  },
  poll({ ref }, p) { return JSON.parse(p.process({ executable: "fake-agent", args: ["poll", ref] }).stdout); },
  end({ seat, ref }, p) { p.process({ executable: "fake-agent", args: ["end", ref, seat.seat] }); },
});

export const ww = defineInstallation({ name: "ww", capabilities: ["process"], runners: [fake], spec: () => spec });
export const declare = ww.declare;
export const call = ww.call;
"#;

    const AGENT: &str = r#"#!/bin/sh
set -eu
case "$1" in
  wake-new) n=$(($(cat "$ROOT/count" 2>/dev/null || echo 0) + 1)); echo "$n" > "$ROOT/count"
    printf '{"ref":"thread-%s","state":"idle"}\n' "$n" ;;
  wake-resume) printf '{"ref":"%s","state":"idle"}\n' "$2" ;;
  poll) printf '{"ref":"%s","state":"idle"}\n' "$2" ;;
  end) : ;;
esac
"#;

    struct Out {
        code: i32,
        stdout: String,
        stderr: String,
    }

    fn root(w: &World) -> PathBuf {
        w.mode.parent().unwrap().to_path_buf()
    }

    const TWO_WORKS: &str = r#"{ kind: "open", protocol: "work", data: { title: "first" } },
    { kind: "open", protocol: "work", data: { title: "second" } },"#;

    fn setup(tag: &str) -> World {
        setup_with(tag, TWO_WORKS)
    }

    fn setup_with(tag: &str, initial: &str) -> World {
        let w = World::new(tag);
        let agent = w.bin.join("fake-agent");
        fs::write(
            &agent,
            AGENT.replace("$ROOT", &root(&w).display().to_string()),
        )
        .unwrap();
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(w.dir.join("installation.js"), INSTALLATION).unwrap();
        w.telar()
            .args(["init", "./installation.js"])
            .assert()
            .code(0);
        let config = format!(
            r#"import {{ ww as installation }} from "./installation.js";
export default installation.config({{
  name: "ww",
  initialCases: [
    {initial}
  ],
  seating: {{ runner: "ww/runner/fake/1", roles: {{ lead: {{ manual: true }} }} }},
}} as never);
"#
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        fs::write(w.dir.join("empty.json"), "{}").unwrap();
        w.host_once();
        w
    }

    fn run(w: &World, seat: Option<&str>, args: &[&str]) -> Out {
        let mut cmd = w.telar();
        if let Some(seat) = seat {
            cmd.env("TELAR_SEAT", format!("ww/{seat}"));
        }
        let out = cmd.args(args).output().unwrap();
        Out {
            code: out.status.code().unwrap(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    fn setup_partially_settled_wait() -> World {
        let initial = format!(
            r#"{TWO_WORKS}
            {{ kind: "open", protocol: "work", data: {{ title: "third" }} }},
            {{ kind: "open", protocol: "work", data: {{ title: "fourth" }} }},
            {{ kind: "open", protocol: "work", data: {{ title: "fifth" }} }},"#
        );
        let w = setup_with("status-summary", &initial);
        for args in [
            &["wait", "c-000002", "--on", "c-000001", "--on", "c-000005"][..],
            &["wait", "c-000003", "--on", "c-000002"],
            &["answer", "c-000005", "empty.json"],
        ] {
            let out = run(&w, Some("s-000001"), args);
            assert_eq!(out.code, 0, "{}", out.stderr);
        }
        w.host_once();
        let close = run(&w, Some("s-000002"), &["answer", "c-000005", "empty.json"]);
        assert_eq!(close.code, 0, "{} {}", close.stdout, close.stderr);
        let mixed = run(
            &w,
            Some("s-000001"),
            &[
                "wait",
                "c-000004",
                "--on",
                "c-000001",
                "--check",
                "ci.green",
                "--args",
                r#"{"title":"fourth"}"#,
            ],
        );
        assert_eq!(mixed.code, 0, "{}", mixed.stderr);
        w
    }

    #[test]
    fn status_summary_follows_case_waits_without_hiding_checks() {
        let w = setup_partially_settled_wait();
        let short = run(&w, None, &["status"]);
        let full = run(&w, None, &["status", "--all-cases"]);
        assert_eq!(short.code, full.code);
        assert!(
            short.stdout.contains("2 cases depend on c-000001"),
            "{}",
            short.stdout
        );
        assert!(short.stdout.contains("check ci.green"));
        assert!(!short.stdout.contains("c-000003"));
        assert!(full.stdout.contains("c-000003"), "{}", full.stdout);
        assert!(full.stdout.contains("waiting on c-000002"));
        assert!(full.stdout.contains("c-000005 (done)"), "{}", full.stdout);
        assert!(!full.stdout.contains("cases depend on"));
        for args in [
            vec!["status", "--json"],
            vec!["status", "--all-cases", "--json"],
        ] {
            let json = run(&w, None, &args);
            let doc: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
            assert_eq!(doc["format"], "telar.status/2");
            let waits = doc["waiting"].as_array().unwrap();
            assert_eq!(waits.len(), 3);
            assert!(waits.iter().all(|row| row.get("targets").is_none()));
        }
    }

    #[test]
    fn wait_records_refuses_cycles_and_supports_dry_run_and_check_targets() {
        let w = setup("wait-cli");
        let dry = run(
            &w,
            Some("s-000001"),
            &["wait", "c-000002", "--on", "c-000001", "--dry-run"],
        );
        assert_eq!(dry.code, 0, "{}", dry.stderr);
        assert_eq!(dry.stdout.trim(), "DRY_RUN c-000002");

        let ok = run(
            &w,
            Some("s-000001"),
            &[
                "wait",
                "c-000002",
                "--on",
                "c-000001",
                "--reason",
                "needs first",
            ],
        );
        assert_eq!(ok.code, 0, "{}", ok.stderr);
        assert_eq!(ok.stdout.trim(), "WAITING c-000002");

        let cyc = run(
            &w,
            Some("s-000001"),
            &["wait", "c-000001", "--on", "c-000002"],
        );
        assert_eq!(cyc.code, 1);
        assert_eq!(parse_refusal(cyc.stdout.as_bytes())["code"], "WAIT_CYCLE");

        let chk = run(
            &w,
            Some("s-000001"),
            &[
                "wait",
                "c-000002",
                "--check",
                "ci.green",
                "--args",
                r#"{"title":"second"}"#,
            ],
        );
        assert_eq!(chk.code, 0, "{}", chk.stderr);
        assert_eq!(chk.stdout.trim(), "WAITING c-000002");

        let story = run(&w, None, &["case", "c-000002", "--story"]);
        assert_eq!(story.code, 0, "{}", story.stderr);
        assert!(story.stdout.contains("waiting on check ci.green"));

        let replay = run(&w, None, &["replay"]);
        assert_eq!(replay.code, 0, "{}", replay.stderr);
        assert!(replay.stdout.contains("REPLAY_OK ww"));
    }

    #[test]
    fn withdraw_refuses_wrong_state_runs_dry_run_and_withdraws_with_manual_role() {
        let w = setup("withdraw-cli");
        let built = run(&w, Some("s-000001"), &["answer", "c-000001", "empty.json"]);
        assert_eq!(built.code, 0, "{}", built.stderr);

        let wrong_state = run(&w, None, &["withdraw", "c-000001", "--as", "lead"]);
        assert_eq!(wrong_state.code, 1);
        assert_eq!(
            parse_refusal(wrong_state.stdout.as_bytes())["code"],
            "WITHDRAW_NOT_ALLOWED_IN_STATE"
        );
        assert!(wrong_state.stdout.contains("finish first instead"));

        let dry = run(
            &w,
            None,
            &[
                "withdraw",
                "c-000002",
                "--as",
                "lead",
                "--reason",
                "obsolete",
                "--dry-run",
            ],
        );
        assert_eq!(dry.code, 0, "{}", dry.stderr);
        assert_eq!(dry.stdout.trim(), "DRY_RUN c-000002");

        let done = run(
            &w,
            None,
            &[
                "withdraw", "c-000002", "--as", "lead", "--reason", "obsolete",
            ],
        );
        assert_eq!(done.code, 0, "{}", done.stderr);
        assert_eq!(done.stdout.trim(), "WITHDRAWN c-000002");

        let story = run(&w, None, &["case", "c-000002", "--story"]);
        assert_eq!(story.code, 0, "{}", story.stderr);
        assert!(story.stdout.contains("withdrawn: obsolete"));

        let replay = run(&w, None, &["replay"]);
        assert_eq!(replay.code, 0, "{}", replay.stderr);
        assert!(replay.stdout.contains("REPLAY_OK ww"));
    }

    fn json(w: &World, args: &[&str]) -> serde_json::Value {
        let out = run(w, None, args);
        assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
        serde_json::from_str(&out.stdout).unwrap()
    }

    fn text_has(w: &World, args: &[&str], line: impl Fn(&str) -> bool) {
        let out = run(w, None, args);
        assert!(out.stdout.lines().any(line), "{}", out.stdout);
    }

    #[test]
    fn a_withdrawn_child_shows_as_cancelled_with_when_and_why() {
        let w = setup_with(
            "withdrawn-child",
            r#"{ kind: "open", protocol: "batch", data: { title: "batch" } },"#,
        );
        let reason = ["--as", "lead", "--reason", "obsolete"];
        let done = run(&w, None, &[&["withdraw", "c-000002"][..], &reason].concat());
        assert_eq!(done.code, 0, "{}{}", done.stdout, done.stderr);

        let head = |l: &str| l.starts_with("c-000002 work cancelled ") && l.contains("(was open)");
        text_has(&w, &["case", "c-000002"], head);
        text_has(&w, &["case", "c-000002"], |l| {
            l.starts_with("cancelled") && l.ends_with("obsolete")
        });
        let doc = json(&w, &["case", "c-000002", "--json"]);
        assert_eq!(doc["state"], "open");
        assert_eq!(doc["phase"], "cancelled");
        assert_eq!(doc["cancelled"]["reason"], "obsolete");
        assert_eq!(doc["cancelled"]["at"], doc["stateSince"]);

        text_has(&w, &["case", "c-000001"], |l| {
            l.starts_with("children") && l.ends_with("c-000002 work cancelled (was open)")
        });
        let doc = json(&w, &["case", "c-000001", "--json"]);
        assert_eq!(doc["children"][0]["phase"], "cancelled");
        assert_eq!(doc["children"][0]["state"], "open");

        let under = ["cases", "--all", "--under", "c-000001"];
        text_has(&w, &under, |l| {
            let cell = l.split_once(" cancelled ").map(|(_, rest)| rest);
            l.contains("c-000002 ") && cell.is_some_and(|c| c.contains(" ago (was open) "))
        });
        text_has(&w, &under, |l| l.trim() == "reason: obsolete");
        let doc = json(&w, &[&under[..], &["--json"]].concat());
        let rows = doc["rows"].as_array().unwrap();
        let row = rows.iter().find(|r| r["case"] == "c-000002").unwrap();
        assert_eq!(row["phase"], "cancelled");
        assert_eq!(row["cancelled"]["reason"], "obsolete");
    }

    #[test]
    fn wait_survives_update_and_clears_as_spec_moved_when_check_removed() {
        let w = setup("wait-move-cli");
        let on_case = run(
            &w,
            Some("s-000001"),
            &["wait", "c-000002", "--on", "c-000001"],
        );
        assert_eq!(on_case.code, 0, "{}", on_case.stderr);
        let on_check = run(
            &w,
            Some("s-000001"),
            &[
                "wait",
                "c-000001",
                "--check",
                "ci.green",
                "--args",
                r#"{"title":"first"}"#,
            ],
        );
        assert_eq!(on_check.code, 0, "{}", on_check.stderr);

        let v2 = INSTALLATION.replace(r#"name: "finish""#, r#"name: "finish-v2""#);
        fs::write(w.dir.join("installation.js"), v2).unwrap();
        w.telar().arg("update").assert().code(0);
        w.host_once();

        let status1 = run(&w, None, &["status"]);
        assert_eq!(status1.code, 0, "{}", status1.stderr);
        assert_eq!(status1.stdout.matches("waiting on").count(), 2);
        let story1 = run(&w, None, &["case", "c-000001", "--story"]);
        assert!(!story1.stdout.contains("wait cleared"));
        assert!(story1.stdout.contains("waiting on check ci.green"));
        assert_eq!(run(&w, None, &["replay"]).code, 0);

        let v3 = INSTALLATION.replace(
            r#"checks: { "ci.green": { input: "ci-in" } },"#,
            r#"checks: { "ci.other": { input: "ci-in" } },"#,
        );
        fs::write(w.dir.join("installation.js"), v3).unwrap();
        w.telar().arg("update").assert().code(0);
        w.host_once();

        let status2 = run(&w, None, &["status"]);
        assert_eq!(status2.code, 0, "{}", status2.stderr);
        assert_eq!(status2.stdout.matches("waiting on").count(), 1);
        let story2 = run(&w, None, &["case", "c-000001", "--story"]);
        assert!(story2.stdout.contains("wait cleared (spec-moved)"));
        let replay = run(&w, None, &["replay"]);
        assert_eq!(replay.code, 0, "{}", replay.stderr);
        assert!(replay.stdout.contains("REPLAY_OK ww"));
    }
}

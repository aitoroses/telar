#[cfg(test)]
mod tests {
    use crate::host_runners::tests::World;
    use crate::support::parse_refusal;
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use telar_core::case::Engine;
    use telar_core::protocol::ValidatorRegistry;
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_store::sqlite::SqliteTrailStore;

    const INSTALLATION: &str = r#"import { defineInstallation, defineRunner } from "telar/spec";

const str = { kind: "string", nonEmpty: true };
const spec = {
  format: "telar.spec/1",
  name: "acme",
  schemas: {
    empty: { kind: "struct", fields: {} },
    note: { kind: "struct", fields: { text: { schema: str } } },
  },
  classes: { ops: { authorizedRoles: ["writer", "lead"], requires: [], admitsImpossible: false } },
  roles: { writer: { view: "all" }, lead: { view: "all" }, chief: { view: "all" } },
  checks: {},
  actions: {},
  messages: { brief: { payload: "note", template: "{{text}}", ack: { kind: "read", within: 3600000, onMiss: [{ kind: "redeliver" }] } } },
  root: "work",
  protocols: {
    work: {
      states: ["open", "review", "done"],
      start: "open",
      final: ["done"],
      data: "empty",
      children: [],
      steps: [
        { name: "draft", from: "open", to: "review", needs: [{ kind: "answer", roles: ["writer"], shape: "empty" }], then: [] },
        { name: "approve", from: "review", to: "done", needs: [{ kind: "answer", roles: ["lead"], shape: "empty" }], then: [] },
      ],
    },
  },
  roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: "fake-agent", argsPrefix: [] }] } } },
};

const fake = defineRunner({
  id: "acme/runner/fake/1",
  options: { "~standard": { version: 1, vendor: "acme", validate: (v) => ({ value: v ?? {} }) } },
  wake({ seat, prompt, ref }, p) {
    const args = ref ? ["wake-resume", ref] : ["wake-new", seat.seat];
    return JSON.parse(p.process({ executable: "fake-agent", args, stdin: prompt }).stdout);
  },
  poll({ ref }, p) { return JSON.parse(p.process({ executable: "fake-agent", args: ["poll", ref] }).stdout); },
  end({ seat, ref }, p) { p.process({ executable: "fake-agent", args: ["end", ref, seat.seat] }); },
});

export const acme = defineInstallation({ name: "acme", capabilities: ["process"], runners: [fake], spec: () => spec });
export const declare = acme.declare;
export const call = acme.call;
"#;

    const AGENT: &str = r#"#!/bin/sh
set -eu
case "$1" in
  wake-new) n=$(($(cat "$ROOT/count" 2>/dev/null || echo 0) + 1)); echo "$n" > "$ROOT/count"
    printf 'WAKE ref=thread-%s seat=%s prompt=%s\n' "$n" "$2" "$(tr '\n' ' ')" >> "$ROOT/runner.log"
    printf '{"ref":"thread-%s","state":"idle"}\n' "$n" ;;
  wake-resume) printf 'WAKE ref=%s prompt=%s\n' "$2" "$(tr '\n' ' ')" >> "$ROOT/runner.log"
    printf '{"ref":"%s","state":"idle"}\n' "$2" ;;
  poll) printf '{"ref":"%s","state":"%s"}\n' "$2" "$(cat "$ROOT/poll-mode.txt" 2>/dev/null || echo idle)" ;;
  end) printf 'END ref=%s seat=%s\n' "$2" "$3" >> "$ROOT/runner.log" ;;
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

    fn gated() -> String {
        INSTALLATION
            .replace("  root: \"work\",", "  hooks: { send: \"acme.send\" },\n  root: \"work\",")
            .replace(
                "runners: [fake],",
                "runners: [fake], fills: { \"hook:acme.send\": (a) => (a.rendered === \"blocked\" || a.seat.labels.rung === \"strong\" ? { allow: false, reason: \"declined\" } : { allow: true }) },",
            )
    }

    fn two_rungs(text: &str) -> String {
        let rung = |name: &str, variant: &str| {
            format!(
                r#"{{ name: "{name}", from: "open", to: "review", needs: [{{ kind: "answer", roles: ["writer"], shape: "pick", variants: ["{variant}"], seatLabel: {{ key: "rung", values: ["{name}"] }} }}], then: [] }},"#
            )
        };
        text.replace(
            r#"writer: { view: "all" }"#,
            r#"writer: { view: "all", seatLabels: { rung: ["cheap", "strong"] } }"#,
        )
        .replace(
            "    empty: {",
            "    pick: { kind: \"union\", tag: \"_tag\", variants: { Cheap: { kind: \"struct\", fields: {} }, Strong: { kind: \"struct\", fields: {} } } },\n    empty: {",
        )
        .replace(
            r#"{ name: "draft", from: "open", to: "review", needs: [{ kind: "answer", roles: ["writer"], shape: "empty" }], then: [] },"#,
            &(rung("cheap", "Cheap") + &rung("strong", "Strong")),
        )
    }

    fn hosted(tag: &str) -> World {
        hosted_with(tag, INSTALLATION)
    }

    fn hosted_with(tag: &str, installation: &str) -> World {
        let w = World::new(tag);
        let agent = w.bin.join("fake-agent");
        let body = AGENT.replace("$ROOT", &root(&w).display().to_string());
        fs::write(&agent, body).unwrap();
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(w.dir.join("installation.js"), installation).unwrap();
        w.telar()
            .args(["init", "./installation.js"])
            .assert()
            .code(0);
        let config = r#"import { acme as installation } from "./installation.js";
export default installation.config({ name: "acme", initialCases: [{ kind: "open", protocol: "work", data: {} }], seating: { runner: "acme/runner/fake/1", roles: { chief: { manual: true } } } } as never);
"#;
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        for (name, text) in [
            (
                "w.json",
                r#"{"to":"writer","kind":"brief","payload":{"text":"hello"}}"#,
            ),
            (
                "l.json",
                r#"{"to":"lead","kind":"brief","payload":{"text":"hello"}}"#,
            ),
            ("empty.json", "{}"),
        ] {
            fs::write(w.dir.join(name), text).unwrap();
        }
        w.host_once();
        w
    }

    fn run(w: &World, seat: Option<&str>, args: &[&str]) -> Out {
        let mut cmd = w.telar();
        if let Some(seat) = seat {
            cmd.env("TELAR_SEAT", format!("acme/{seat}"));
        }
        let out = cmd.args(args).output().unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        Out {
            code: out.status.code().unwrap(),
            stdout: text(&out.stdout),
            stderr: text(&out.stderr),
        }
    }

    fn send(w: &World, args: &[&str]) -> Out {
        run(w, None, &[&["send", "c-000001"], args].concat())
    }

    fn sent_id(out: &Out) -> String {
        assert_eq!(out.code, 0, "{}", out.stderr);
        out.stdout.split(' ').nth(1).unwrap().to_owned()
    }

    fn shown(w: &World, seat: &str) -> Value {
        let out = run(w, Some(seat), &["show", "--json"]);
        serde_json::from_str(&out.stdout).unwrap()
    }

    fn delivery(w: &World, seat: &str, id: &str) -> Value {
        let shown = shown(w, seat);
        shown["unread"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["message"] == id)
            .map_or_else(|| Value::from("withheld"), |m| m["delivery"].clone())
    }

    fn unread(w: &World, seat: &str) -> Vec<(String, String)> {
        shown(w, seat)["unread"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["read"] == Value::Bool(false))
            .map(|m| {
                (
                    m["message"].as_str().unwrap().to_owned(),
                    m["text"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    fn active_seats(w: &World) -> Vec<(String, String)> {
        let root = w.xdg[1].join("telar/acme").to_str().unwrap().to_owned();
        let kind = PowerKind::Files { root };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let db = FilesPower::from_grant(grant)
            .unwrap()
            .open_sqlite("trail.sqlite")
            .unwrap();
        let store = SqliteTrailStore::open_granted(db).unwrap();
        let eng = Engine::open_existing(
            store,
            ManualClock::new(TimestampMs::new(0)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        eng.seats()
            .iter()
            .filter(|(_, rec)| rec.as_active().is_some())
            .map(|(sid, rec)| (sid.as_str().to_owned(), rec.role().as_str().to_owned()))
            .collect()
    }

    fn seat_roles(w: &World) -> Vec<String> {
        active_seats(w).into_iter().map(|(_, role)| role).collect()
    }

    fn trail(w: &World) -> Vec<u8> {
        fs::read(w.xdg[1].join("telar/acme/trail.sqlite")).unwrap()
    }

    fn wakes_since(w: &World, mark: usize) -> Vec<String> {
        w.log_text()
            .lines()
            .skip(mark)
            .filter(|l| l.starts_with("WAKE "))
            .map(ToOwned::to_owned)
            .collect()
    }

    fn assert_replays(w: &World) {
        let out = run(w, None, &["replay"]);
        assert!(
            out.stdout.starts_with("REPLAY_OK"),
            "{}{}",
            out.stdout,
            out.stderr
        );
    }

    fn told_once(w: &World, mark: usize, prefix: &str, id: &str) {
        let told = wakes_since(w, mark);
        assert!(
            matches!(told.as_slice(), [line] if line.starts_with(prefix) && line.contains(id)),
            "{told:?}"
        );
    }

    fn sent_and_told(tag: &str) -> (World, String) {
        let w = hosted(tag);
        let out = send(&w, &["w.json", "--as", "chief"]);
        let id = sent_id(&out);
        assert_eq!(
            out.stdout,
            format!("SENT {id} to writer on c-000001\nDELIVERED s-000001\n")
        );
        let mark = w.log_text().lines().count();
        w.host_once();
        told_once(&w, mark, "WAKE ref=thread-1 ", &id);
        (w, id)
    }

    #[test]
    fn a_manual_role_sends_to_a_seated_role_and_the_host_tells_its_thread() {
        let (w, id) = sent_and_told("send-tell");
        assert_eq!(unread(&w, "s-000001"), [(id, String::from("hello"))]);
        assert_eq!(seat_roles(&w), ["writer", "chief"]);
        assert_replays(&w);
    }

    #[test]
    fn after_the_runner_rotates_the_thread_the_message_is_told_to_the_new_ref() {
        let (w, id) = sent_and_told("send-rotation");
        fs::write(&w.mode, "ended").unwrap();
        w.host_once();
        assert!(!w.log_text().contains("END "), "{}", w.log_text());
        fs::write(&w.mode, "idle").unwrap();
        let mark = w.log_text().lines().count();
        w.host_once();
        told_once(&w, mark, "WAKE ref=thread-2 seat=s-000001 ", &id);
        assert_replays(&w);
    }

    #[test]
    fn a_send_to_a_role_with_no_seat_is_pending_until_a_seat_binds() {
        let w = hosted("send-pending");
        let out = send(&w, &["l.json", "--as", "chief"]);
        let id = sent_id(&out);
        assert_eq!(
            out.stdout,
            format!("SENT {id} to lead on c-000001\nPENDING\n")
        );
        assert_eq!(
            run(&w, Some("s-000001"), &["answer", "c-000001", "empty.json"]).code,
            0
        );
        w.host_once();
        let seat = active_seats(&w)
            .into_iter()
            .find(|(_, role)| role == "lead")
            .unwrap()
            .0;
        assert_eq!(unread(&w, &seat), [(id, String::from("hello"))]);
        assert_replays(&w);
    }

    #[test]
    fn dry_run_writes_nothing_and_binds_no_seat() {
        let w = hosted("send-dry-run");
        let before = trail(&w);
        let out = send(&w, &["w.json", "--as", "chief", "--dry-run"]);
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert!(out.stdout.starts_with("DRY_RUN f-"), "{}", out.stdout);
        assert!(trail(&w) == before);
        assert_eq!(seat_roles(&w), ["writer"]);
        assert_eq!(unread(&w, "s-000001"), []);
        assert_replays(&w);
    }

    #[test]
    fn only_a_manual_role_sends_from_outside_a_seat() {
        let w = hosted("send-sender-refusals");
        let before = trail(&w);
        for (args, code) in [
            (&["w.json", "--as", "writer"][..], "NOT_A_MANUAL_ROLE"),
            (&["w.json"][..], "SENDER_REQUIRED"),
        ] {
            let out = send(&w, args);
            assert_eq!(
                (
                    out.code,
                    parse_refusal(out.stdout.as_bytes())["code"].clone()
                ),
                (1, Value::from(code)),
                "{}",
                out.stdout
            );
            assert!(
                out.stdout.contains("The manual roles are: chief."),
                "{}",
                out.stderr
            );
        }
        assert!(trail(&w) == before);
        let out = run(&w, Some("s-000001"), &["send", "c-000001", "l.json"]);
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert!(
            out.stdout.ends_with("to lead on c-000001\nPENDING\n"),
            "{}",
            out.stdout
        );
    }

    #[test]
    fn engine_and_draft_refusals_write_nothing() {
        let w = hosted("send-engine-refusals");
        let before = trail(&w);
        let cases = [
            (
                r#"{"to":"writer","kind":"nope","payload":{"text":"hi"}}"#,
                "INVALID_MESSAGE",
            ),
            (
                r#"{"to":"writer","kind":"brief","payload":{"txt":"hi"}}"#,
                "INVALID_MESSAGE",
            ),
            (
                r#"{"to":"ghost","kind":"brief","payload":{"text":"hi"}}"#,
                "UNKNOWN_ROLE",
            ),
            (r#"{"to":"writer","kind":"brief"}"#, "INVALID_DRAFT"),
        ];
        for (text, code) in cases {
            fs::write(w.dir.join("bad.json"), text).unwrap();
            let out = send(&w, &["bad.json", "--as", "chief"]);
            assert_eq!(
                (
                    out.code,
                    parse_refusal(out.stdout.as_bytes())["code"].clone()
                ),
                (1, Value::from(code)),
                "{text}: {}",
                out.stdout
            );
        }
        assert!(trail(&w) == before);
        assert_eq!(seat_roles(&w), ["writer"]);
        assert_replays(&w);
    }

    #[test]
    fn a_seat_the_send_hook_declines_is_reported_withheld() {
        let w = hosted_with("send-withheld", &gated());
        fs::write(
            w.dir.join("b.json"),
            r#"{"to":"writer","kind":"brief","payload":{"text":"blocked"}}"#,
        )
        .unwrap();
        let out = send(&w, &["b.json", "--as", "chief"]);
        let id = sent_id(&out);
        assert_eq!(
            out.stdout,
            format!("SENT {id} to writer on c-000001\nWITHHELD s-000001\n")
        );
        assert_eq!(delivery(&w, "s-000001", &id), "withheld");
        assert_replays(&w);
    }

    #[test]
    fn a_send_reports_each_seat_it_delivered_to_or_withheld_from() {
        let w = hosted_with("send-delivered-withheld", &two_rungs(&gated()));
        let out = send(&w, &["w.json", "--as", "chief"]);
        let id = sent_id(&out);
        let mut expected = vec![format!("SENT {id} to writer on c-000001")];
        for seat in ["s-000001", "s-000002"] {
            let (word, state) = match shown(&w, seat)["seat"]["labels"]["rung"].as_str() {
                Some("strong") => ("WITHHELD", "withheld"),
                rung => {
                    assert_eq!(rung, Some("cheap"));
                    ("DELIVERED", "delivered")
                }
            };
            expected.push(format!("{word} {seat}"));
            assert_eq!(delivery(&w, seat, &id), state);
        }
        assert_eq!(out.stdout, expected.join("\n") + "\n");
        assert_replays(&w);
    }

    #[test]
    fn text_status_shows_a_send_hooked_installations_work_without_loading_it() {
        let w = hosted_with("send-status-text", &gated());
        let module = w.dir.join("installation.js");
        fs::rename(&module, root(&w).join("installation.js.away")).unwrap();
        for args in [&["-i", "acme", "status"][..], &["status", "--all"][..]] {
            let out = w.telar().current_dir(root(&w)).args(args).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(out.status.success(), "{args:?}: {text}");
            assert!(!text.contains("\nerror "), "{args:?}: {text}");
            assert!(
                text.contains("\nrunning\n")
                    && text
                        .lines()
                        .any(|l| l.contains("c-000001") && l.contains("writer")),
                "{args:?}: {text}"
            );
            assert!(!text.contains("s-000001"), "{args:?}: {text}");
        }
    }
}

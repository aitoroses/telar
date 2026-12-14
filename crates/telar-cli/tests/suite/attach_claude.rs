#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{read_acp_log, write_exec, write_fake_acp};
    use crate::attach::tests::{
        READ_ROOTS, acp_turns, assert_replay_ok, attach_targets, combined_out, hold_file_path,
        install_ctx, latest_seat_held, two_answering_turns, wait_for_trail_hold,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::thread;
    use telar_scratch::socket_dir;

    type Turns<'a> = &'a dyn Fn(&World) -> Value;

    const SESSION: &str = "sess-claude-1";

    const FAKE_CLAUDE_PY: &str = r#"#!/usr/bin/env python3
import datetime, json, os, sys

cfg_path, session = sys.argv[1], sys.argv[2]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)
cwd = os.getcwd()
with open(cfg["log"], "a", encoding="utf-8") as f:
    f.write(json.dumps({"cwd": cwd, "root": os.environ.get("CLAUDE_CONFIG_DIR", ""), "session": session}) + "\n")
with open(cfg["holdFile"], "r", encoding="utf-8") as hf:
    base = int(json.load(hf)["attachedAtMs"])

def iso(ms):
    t = datetime.datetime.fromtimestamp(ms // 1000, tz=datetime.timezone.utc)
    return t.strftime("%Y-%m-%dT%H:%M:%S.") + "%03dZ" % (ms % 1000)

def encode(path):
    return "".join(c if c.isascii() and c.isalnum() else "-" for c in path)

def record(row):
    if "raw" in row:
        return row["raw"]
    message = {"model": row.get("model", "model-a")}
    for key in ("id", "usage"):
        if key in row:
            message[key] = row[key]
    rec = {"type": "assistant", "sessionId": session, "cwd": cwd, "timestamp": iso(base + row["offsetMs"]), "message": message}
    if "uuid" in row:
        rec["uuid"] = row["uuid"]
    return json.dumps(rec)

for op in cfg["ops"]:
    folder = os.path.join(op["root"], "projects", encode(op.get("cwd") or cwd))
    os.makedirs(folder, exist_ok=True)
    path = os.path.join(folder, session + ".jsonl")
    text = "".join(record(r) + "\n" for r in op["rows"])
    if op.get("mode") == "replace":
        with open(path, "r", encoding="utf-8") as f:
            text = f.read() + text
        with open(path + ".new", "w", encoding="utf-8") as f:
            f.write(text)
        os.replace(path + ".new", path)
        continue
    with open(path, "w" if op.get("mode") == "truncate" else "a", encoding="utf-8") as f:
        f.write(text)
"#;

    struct Claude {
        w: World,
        root: PathBuf,
        physical: PathBuf,
        logical: PathBuf,
        writer: PathBuf,
    }

    fn enc(p: &Path) -> String {
        let s = p.display().to_string();
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect()
    }

    fn usage(input: u64, output: u64, cached: u64) -> Value {
        json!({ "input_tokens": input, "output_tokens": output, "cache_read_input_tokens": cached })
    }

    fn synthetic_zero() -> Value {
        json!({ "input_tokens": 0, "output_tokens": 0, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0, "output_tokens_details": null, "cache_creation": { "ephemeral_1h_input_tokens": 0, "ephemeral_5m_input_tokens": 0 }, "fallback_credit": null, "iterations": null, "speed": null, "service_tier": null })
    }

    fn synthetic(offset: i64, id: &str) -> Value {
        json!({ "offsetMs": offset, "id": id, "uuid": format!("u-{id}"), "model": "<synthetic>", "usage": synthetic_zero() })
    }

    fn row(offset: i64, id: &str, u: &Value) -> Value {
        json!({ "offsetMs": offset, "id": id, "uuid": format!("u-{id}-{offset}"), "usage": u })
    }

    impl Claude {
        fn new(name: &str, runtime: &str, turns: Turns<'_>) -> Self {
            Self::rooted(name, (runtime, "claude-a"), turns)
        }

        fn rooted(name: &str, (runtime, root): (&str, &str), turns: Turns<'_>) -> Self {
            let w = World::new(name);
            let root = w.dir.join(root);
            let physical = w.dir.join("physical-wt");
            let logical = w.xdg[2].join("telar/acme/roots/work/c-000001");
            fs::create_dir_all(&physical).unwrap();
            fs::create_dir_all(logical.parent().unwrap()).unwrap();
            symlink(&physical, &logical).unwrap();
            let physical = fs::canonicalize(&physical).unwrap();
            let acp = write_fake_acp(&w, &turns(&w));
            let writer = w.bin.join("fake-claude");
            write_exec(&writer, FAKE_CLAUDE_PY);
            let wcfg = w.dir.join("claude-cfg.json").display().to_string();
            let cfg = json!({
                "executable": acp.0, "args": [acp.1],
                "resumeCmd": [writer.display().to_string(), wcfg, "{session}"],
                "env": { "CLAUDE_CONFIG_DIR": root.display().to_string() },
                "transcriptLayout": "claude-project",
                "pricing": {
                    "model-a": { "input": 2, "output": 10, "cacheRead": 0.5 },
                    "model-b": { "input": 4, "output": 20, "cacheRead": 1 }
                }
            });
            install_ctx(&w, READ_ROOTS, runtime, &cfg);
            let c = Self {
                w,
                root,
                physical,
                logical,
                writer,
            };
            c.ops(&json!([]));
            c
        }

        fn own(&self) -> PathBuf {
            let dir = self.root.join("projects").join(enc(&self.physical));
            dir.join(format!("{SESSION}.jsonl"))
        }

        fn seed_history(&self) {
            fs::create_dir_all(self.own().parent().unwrap()).unwrap();
            let cwd = self.physical.display().to_string();
            let old = json!({ "type": "assistant", "sessionId": SESSION, "cwd": cwd, "uuid": "u-old", "timestamp": "2026-01-01T00:00:00.000Z", "message": { "id": "msg-old", "model": "model-a", "usage": usage(9000, 900, 0) } });
            let syn = json!({ "type": "assistant", "sessionId": SESSION, "cwd": cwd, "uuid": "u-syn-old", "timestamp": "2026-01-01T00:00:01.000Z", "message": { "id": "msg-syn-old", "model": "<synthetic>", "usage": synthetic_zero() } });
            fs::write(self.own(), format!("{old}\n{syn}\n")).unwrap();
        }

        fn ops(&self, ops: &Value) {
            self.seat_ops("s-000001", ops);
        }

        fn seat_ops(&self, seat: &str, ops: &Value) {
            let hold = self.w.xdg[2].join(format!("telar/acme/holds/{seat}.json"));
            let cfg = json!({
                "log": self.w.dir.join("claude.jsonl").display().to_string(),
                "holdFile": hold.display().to_string(),
                "ops": ops
            });
            fs::write(self.w.dir.join("claude-cfg.json"), cfg.to_string()).unwrap();
        }

        fn own_and_decoys(&self, rows: &Value) -> Value {
            let r = |root: &Path| root.display().to_string();
            let host_ws = self.w.xdg[2].join("telar/acme/seat-roots/s-000001/work");
            let decoy = json!([row(5, "msg-decoy", &usage(7000, 700, 0))]);
            json!([
                { "root": r(&self.root), "rows": rows },
                { "root": r(&self.root), "cwd": r(&host_ws), "rows": decoy },
                { "root": r(&self.root), "cwd": r(&self.logical), "rows": decoy },
                { "root": format!("{}-b", r(&self.root)), "rows": decoy }
            ])
        }

        fn attach_works(&self) -> Vec<Value> {
            self.seat_attach_works("s-000001")
        }

        fn seat_attach_works(&self, seat: &str) -> Vec<Value> {
            let works = self.w.payloads("work-recorded");
            let attach = works.iter().filter(|w| {
                let id = w["work_id"].as_str().unwrap_or_default();
                w["seat_id"] == json!(seat) && id.starts_with(&format!("{SESSION}:attach-"))
            });
            attach.cloned().collect()
        }

        fn attach_ok(&self, flags: &[&str]) -> Value {
            self.attach_seat("s-000001", flags)
        }

        fn attach_seat(&self, seat: &str, flags: &[&str]) -> Value {
            let mut cmd = self.w.telar();
            cmd.args(["attach", seat]).args(flags);
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
            self.seat_attach_works(seat).pop().unwrap()
        }

        fn assert_launched_in_the_physical_worktree(&self) {
            let log = read_acp_log(&self.w.dir.join("claude.jsonl"));
            let last = log.last().unwrap();
            assert_eq!(last["cwd"], json!(self.physical.display().to_string()));
            assert_eq!(last["root"], json!(self.root.display().to_string()));
            assert_eq!(last["session"], json!(SESSION));
        }
    }

    fn interval_rows() -> Value {
        json!([
            synthetic(0, "msg-syn-new"),
            row(0, "msg-new", &usage(2000, 7, 1000)),
            { "offsetMs": 1, "id": "msg-old", "usage": usage(9000, 900, 0) },
            { "offsetMs": 1, "uuid": "u-old", "usage": usage(9000, 900, 0) },
            row(2, "msg-new", &usage(2000, 300, 1000)),
            row(3_600_000, "msg-later", &usage(5000, 500, 0))
        ])
    }

    fn assert_priced(work: &Value) {
        assert_reads(work, [2000, 300, 1000], 0.0075);
    }

    fn assert_reads(work: &Value, [input, output, cached]: [u64; 3], usd: f64) {
        let r = &work["evidence"]["readings"];
        assert_eq!(r["tokens.input"], json!(input), "{work}");
        assert_eq!(r["tokens.output"], json!(output), "{work}");
        assert_eq!(r["tokens.cacheRead"], json!(cached), "{work}");
        assert!((r["usd"].as_f64().unwrap() - usd).abs() < 1e-12, "{work}");
        for other in ["tokens.cacheWrite", "tokens.cacheWrite1h", "tokens.thought"] {
            assert!(r.get(other).is_none(), "{work}");
        }
        assert_eq!(work["outcome"], json!("done"));
        assert_eq!(work["session"], json!(SESSION));
    }

    fn assert_unpriced(work: &Value) {
        assert_eq!(work["outcome"], json!("done"), "{work}");
        assert!(work["evidence"]["readings"].is_null(), "{work}");
    }

    fn held_turn(w: &World, hold: &Path, wait_for_cancel: &Value) -> Value {
        let turn = json!({ "sessionId": SESSION, "currentModelId": "model-a", "holdSocket": hold.display().to_string(), "waitForCancel": wait_for_cancel, "usage": { "inputTokens": 100, "outputTokens": 50 } });
        let next = json!({ "sessionId": SESSION, "currentModelId": "model-a", "answerCase": "c-000001", "usage": { "inputTokens": 10, "outputTokens": 5 } });
        acp_turns(w, &json!([turn, next]))
    }

    #[test]
    fn claude_attach_waiting_records_one_priced_row_for_its_own_interval() {
        let sockets = socket_dir("claude-wait").unwrap();
        let hold = sockets.join("acp.sock");
        let c = Claude::new("claude-attach-wait", "acme/runtime/ctx/1", &|w| {
            held_turn(w, &hold, &json!(false))
        });
        c.seed_history();
        c.ops(&c.own_and_decoys(&interval_rows()));
        let listener = UnixListener::bind(&hold).unwrap();
        thread::scope(|s| {
            let host = s.spawn(|| c.w.host_once());
            let (prompted, _) = listener.accept().unwrap();
            let attach = s.spawn(|| c.w.telar().args(["attach", "s-000001"]).output());
            wait_for_trail_hold(&c.w);
            drop(prompted);
            host.join().unwrap();
            let out = attach.join().unwrap().unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
        });
        let works = c.attach_works();
        assert_eq!(works.len(), 1, "{works:?}");
        assert_priced(&works[0]);
        let turns = c.w.payloads("work-recorded");
        assert_eq!(turns[0]["evidence"]["readings"]["tokens.input"], json!(100));
        c.assert_launched_in_the_physical_worktree();
        assert!(!hold_file_path(&c.w).exists());
        assert_eq!(latest_seat_held(&c.w), None);
        assert_replay_ok(&c.w);
        let replayed = c.attach_works();
        assert_eq!(replayed, works);
    }

    #[test]
    fn claude_attach_now_records_one_priced_row_beside_the_cancelled_turn() {
        let sockets = socket_dir("claude-now").unwrap();
        let hold = sockets.join("acp.sock");
        let c = Claude::new("claude-attach-now", "acme/runtime/ctx/1", &|w| {
            held_turn(w, &hold, &json!(true))
        });
        c.seed_history();
        c.ops(&c.own_and_decoys(&interval_rows()));
        let listener = UnixListener::bind(&hold).unwrap();
        thread::scope(|s| {
            let host = s.spawn(|| c.w.host_once());
            drop(listener.accept().unwrap());
            c.attach_ok(&["--now"]);
            host.join().unwrap();
        });
        let all = c.w.payloads("work-recorded");
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[0]["outcome"], json!("cancelled"));
        assert_eq!(all[0]["evidence"]["readings"]["tokens.input"], json!(100));
        assert_priced(&all[1]);
        c.assert_launched_in_the_physical_worktree();
        c.w.host_once();
        assert_eq!(c.attach_works().len(), 1);
        assert_replay_ok(&c.w);
    }

    #[test]
    fn claude_attach_prices_nothing_it_cannot_prove_and_launch_failure_records_no_work() {
        let c = Claude::new("claude-attach-unproven", "acme/runtime/ctx/1", &|w| {
            two_answering_turns(w, SESSION)
        });
        c.w.host_once();
        let own = |rows: Value, mode: &str| json!([{ "root": c.root.display().to_string(), "mode": mode, "rows": rows }]);
        assert_unpriced(&c.attach_ok(&[]));
        c.ops(&own(
            json!([row(1, "msg-a", &usage(2000, 300, 1000))]),
            "append",
        ));
        assert_priced(&c.attach_ok(&[]));
        c.ops(&own(
            json!([row(1, "msg-r", &usage(2000, 300, 1000))]),
            "replace",
        ));
        assert_unpriced(&c.attach_ok(&[]));
        c.ops(&own(
            json!([row(1, "msg-t", &usage(2000, 300, 1000))]),
            "truncate",
        ));
        assert_unpriced(&c.attach_ok(&[]));
        let null_counter = json!({ "input_tokens": 2000, "output_tokens": null });
        c.ops(&own(json!([row(1, "msg-n", &null_counter)]), "append"));
        assert_unpriced(&c.attach_ok(&[]));
        let unrated = json!([{ "offsetMs": 1, "id": "msg-z", "model": "model-z", "usage": usage(2000, 300, 1000) }]);
        fs::write(c.own(), "").unwrap();
        c.ops(&own(unrated, "append"));
        let tokens_only = c.attach_ok(&[]);
        assert_eq!(
            tokens_only["evidence"]["readings"]["tokens.input"],
            json!(2000)
        );
        assert!(tokens_only["evidence"]["readings"]["usd"].is_null());
        c.ops(&own(
            json!([row(1, "msg-ok", &usage(2000, 300, 1000))]),
            "append",
        ));
        assert_priced(&c.attach_ok(&[]));
        let before = c.w.payloads("work-recorded").len();
        fs::remove_file(&c.writer).unwrap();
        let out = c.w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(!out.status.success());
        assert!(combined_out(&out).contains("ATTACH_FAILED"));
        assert_eq!(c.w.payloads("work-recorded").len(), before);
        assert_eq!(latest_seat_held(&c.w), None);
        assert_replay_ok(&c.w);
    }

    #[test]
    fn claude_attach_with_a_resume_root_other_than_the_profiles_records_no_price() {
        let c = Claude::new("claude-attach-swap", "acme/runtime/swap/1", &|w| {
            two_answering_turns(w, SESSION)
        });
        c.w.host_once();
        let rows = json!([row(1, "msg-new", &usage(2000, 300, 1000))]);
        c.ops(&json!([{ "root": c.root.display().to_string(), "rows": rows }]));
        let work = c.attach_ok(&[]);
        assert_unpriced(&work);
        let log = read_acp_log(&c.w.dir.join("claude.jsonl"));
        assert_eq!(log[0]["root"], json!(format!("{}-b", c.root.display())));
        assert!(fs::read_to_string(c.own()).unwrap().contains("msg-new"));
        assert_replay_ok(&c.w);
    }

    fn model_rows(model: &str, u: &Value) -> Value {
        json!([{ "offsetMs": 1, "id": format!("msg-{model}"), "uuid": format!("u-{model}"), "model": model, "usage": u }])
    }

    fn assert_ambiguous_role(w: &World) {
        let targets = attach_targets(w);
        assert!(targets.iter().all(|target| target != "reviewer"));
        assert!(targets.iter().any(|target| target == "s-000001"));
        assert!(targets.iter().any(|target| target == "s-000002"));
        let before = w.payloads("seat-bound");
        let out = w
            .telar()
            .args(["attach", "acme/reviewer", "--now"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        let err = combined_out(&out);
        assert!(
            err.contains("AMBIGUOUS_SEAT") && err.contains("reviewer"),
            "{err}"
        );
        assert!(err.contains("acme/s-000001 (c-000001)"), "{err}");
        assert!(err.contains("acme/s-000002 (c-000002)"), "{err}");
        assert_eq!(w.payloads("seat-bound"), before);
    }

    #[test]
    fn claude_attach_prices_two_worktrees_sharing_a_profile_each_from_its_own_file() {
        let turn = |w: &World| {
            let seats = json!({ "acme/s-000001": "c-000001", "acme/s-000002": "c-000002" });
            let t = json!({ "sessionId": SESSION, "answerBySeat": seats, "usage": { "inputTokens": 10, "outputTokens": 5 } });
            acp_turns(w, &json!([t]))
        };
        let c = Claude::new("claude-attach-two-wt", "acme/runtime/ctx/1", &turn);
        let second = c.w.dir.join("physical-wt-2");
        fs::create_dir_all(&second).unwrap();
        symlink(&second, c.logical.with_file_name("c-000002")).unwrap();
        let second = fs::canonicalize(&second).unwrap();
        let config = fs::read_to_string(c.w.dir.join("telar.config.ts")).unwrap();
        let one = r#"{ kind: "open", protocol: "review", data: { title: "Review PR" } }"#;
        let two = format!("{one}, {}", one.replace("Review PR", "Review PR 2"));
        fs::write(c.w.dir.join("telar.config.ts"), config.replace(one, &two)).unwrap();
        c.w.host_once();
        assert_ambiguous_role(&c.w);
        let root = c.root.display().to_string();
        c.seat_ops(
            "s-000001",
            &json!([{ "root": root, "rows": model_rows("model-a", &usage(2000, 300, 1000)) }]),
        );
        let first = c.attach_seat("s-000001", &[]);
        c.assert_launched_in_the_physical_worktree();
        c.seat_ops(
            "s-000002",
            &json!([{ "root": root, "rows": model_rows("model-b", &usage(1000, 100, 500)) }]),
        );
        let other = c.attach_seat("s-000002", &[]);
        let log = read_acp_log(&c.w.dir.join("claude.jsonl"));
        assert_eq!(
            log.last().unwrap()["cwd"],
            json!(second.display().to_string())
        );
        assert_reads(&first, [2000, 300, 1000], 0.0075);
        assert_reads(&other, [1000, 100, 500], 0.0065);
        assert_eq!(c.seat_attach_works("s-000001").len(), 1);
        assert_eq!(c.seat_attach_works("s-000002").len(), 1);
        assert_replay_ok(&c.w);
    }

    #[test]
    fn claude_attach_prices_a_second_account_root_from_that_root_only() {
        let c = Claude::rooted(
            "claude-attach-root-b",
            ("acme/runtime/ctx/1", "claude-b"),
            &|w| two_answering_turns(w, SESSION),
        );
        c.w.host_once();
        let a = c.root.with_file_name("claude-a").display().to_string();
        c.ops(&json!([
            { "root": c.root.display().to_string(), "rows": model_rows("model-b", &usage(1000, 100, 500)) },
            { "root": a, "rows": model_rows("model-a", &usage(2000, 300, 1000)) }
        ]));
        let work = c.attach_ok(&[]);
        c.assert_launched_in_the_physical_worktree();
        assert_reads(&work, [1000, 100, 500], 0.0065);
        assert_replay_ok(&c.w);
    }
}

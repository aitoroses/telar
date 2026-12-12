#[cfg(test)]
mod tests {
    use crate::host_runners::tests::{
        BACKOFF_INST, World, count_calls, host_pass_at, runner_errors_json, turn_json,
        write_backoff_agent,
    };
    use serde_json::{Value, json};
    use std::fs;
    use telar_core::world::{ManualClock, TimestampMs};

    const HTTP_503: &str = "wake-resume:thread-1=RUNNER_ERROR==runner:wake: upstream returned HTTP 503 Service Unavailable\n";

    fn polled_note_world(tag: &str) -> World {
        let w = World::new(tag);
        let bin = write_backoff_agent(&w);
        let inst = BACKOFF_INST
            .replace(
                "import { RunnerError, answer,",
                "import { RunnerError, ack, answer, guide, message,",
            )
            .replace(
                "const empty = contract(\"empty\", {});\n",
                "const empty = contract(\"empty\", {});\nconst note = message(\"note\", { payload: contract(\"note-p\", { text: t.string({ nonEmpty: true }) }), template: (p) => guide`Note: ${p.text}`, ack: ack.none() });\n",
            )
            .replace(
                "root: work, protocols: [work],",
                "root: work, protocols: [work], messages: [note],",
            );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let bin_str = serde_json::to_string(&bin.to_string_lossy().into_owned()).unwrap();
        let cfg = format!(
            "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{ name: \"acme\", pollIntervalMs: 5000, bindings: {{ worker: {{ by: \"all\" }} }}, grants: {{ acme: {{ process: [{{ executable: {bin_str}, argsPrefix: [] }}] }} }}, initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Unreachable\" }} }}], seating: {{ runner: \"acme/runner/fake/1\", options: {{ bin: {bin_str} }}, roles: {{ worker: {{ manual: false }}, user: {{ manual: true }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        fs::write(&w.mode, "working").unwrap();
        w
    }

    fn send_user_note(w: &World) {
        let msg = w.dir.join("user-msg.json");
        let body = json!({ "to": "worker", "kind": "note", "payload": { "text": "context" } });
        fs::write(&msg, body.to_string()).unwrap();
        w.telar()
            .args(["send", "c-000001", msg.to_str().unwrap(), "--as", "user"])
            .assert()
            .code(0);
    }

    fn worker_reads_note(w: &World) {
        let out = w
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["show", "--json"])
            .output()
            .unwrap();
        let shown: Value = serde_json::from_slice(&out.stdout).unwrap();
        let unread = shown["unread"].as_array().unwrap();
        assert_eq!(unread.len(), 1, "{shown}");
        let id = unread[0]["message"].as_str().unwrap();
        w.telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["read", id])
            .assert()
            .code(0);
    }

    fn calls(w: &World) -> (usize, usize) {
        (count_calls(w, "poll"), count_calls(w, "wake-resume"))
    }

    #[test]
    fn a_polled_seat_that_reads_only_a_note_retries_a_failed_wake_before_its_deadline() {
        let w = polled_note_world("polled-read-retry");
        let t0 = 1_796_800_000_000_i64;
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");
        fs::write(&w.mode, "idle").unwrap();
        fs::write(&w.fail, HTTP_503).unwrap();
        send_user_note(&w);
        let failed = host_pass_at(&w, &mut clock, t0.saturating_add(1_000));
        assert!(failed.contains("HTTP 503"), "{failed}");
        let deadline = t0.saturating_add(6_000);
        let retry = runner_errors_json(&w)["s-000001"]["nextRetryAtMs"].clone();
        assert_eq!(retry, json!(deadline));

        let held = calls(&w);
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(2_000)), "");
        assert_eq!(calls(&w), held);

        worker_reads_note(&w);
        fs::remove_file(&w.fail).unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(3_000)), "");
        assert_eq!(
            calls(&w),
            (held.0.saturating_add(1), held.1.saturating_add(1))
        );
        assert_eq!(turn_json(&w, "s-000001")["phase"], json!("woken"));
        assert_eq!(runner_errors_json(&w), json!({}));
    }
}

#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use rusqlite::Connection;
    use std::fs;
    use std::path::Path;
    use telar_scratch::scratch;

    const NEAR: &str = "1.0000000000000002";

    const INT_SPEC: &str = r#"{"format":"telar.spec/1","name":"t5a-int","governedBy":"ops","schemas":{"d-open":{"kind":"struct","fields":{"area":{"schema":{"kind":"string","nonEmpty":true}},"count":{"schema":{"kind":"number","integer":true}}}},"d-full":{"kind":"struct","fields":{"area":{"schema":{"kind":"string","nonEmpty":true}},"count":{"schema":{"kind":"number","integer":true}},"recorded":{"schema":{"kind":"number","integer":true}}}},"ans":{"kind":"struct","fields":{"n":{"schema":{"kind":"number","integer":true}}}},"msg":{"kind":"struct","fields":{"n":{"schema":{"kind":"number","integer":true}}}}},"classes":{"ops":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}},"roles":{"actor":{"view":"all"}},"checks":{},"actions":{},"messages":{"note":{"payload":"msg","template":"n={{n}}","ack":{"kind":"none"}}},"root":"w","protocols":{"w":{"states":["open","done"],"start":"open","final":["done"],"data":"d-full","openData":"d-open","engineManagedFields":{"recorded":{"default":0,"allowFromParentEffect":false}},"children":[],"bounds":{"b":{"max":2,"byField":{"field":"area","values":{"alpha":1}},"onLimit":"actor"}},"steps":[{"name":"step1","from":"open","to":"open","needs":[{"kind":"answer","roles":["actor"],"shape":"ans"}],"then":[{"kind":"record-data","mode":"set","targetField":"recorded","fromAnswerField":"n"}],"bound":{"ref":"b"}},{"name":"finish","from":"open","to":"done","needs":[{"kind":"message","messageKind":"note","fromRoles":["actor"]}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    fn telar() -> Command {
        Command::cargo_bin("telar").unwrap()
    }

    fn scen_json(id: &str, spec: &str, world: &str, steps: &str) -> String {
        format!(
            r#"{{"format":"telar.scenario/1","id":"{id}","title":"{id}","spec":{spec},"world":{world},"steps":{steps}}}"#
        )
    }

    fn write_text(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        path.to_str().unwrap().to_owned()
    }

    fn run_trail(dir: &Path, name: &str, body: &str) -> String {
        let spath = write_text(dir, &format!("{name}.scenario.json"), body);
        let tpath = dir.join(format!("{name}.sqlite"));
        let tstr = tpath.to_str().unwrap().to_owned();
        telar()
            .args(["scenario", "run", &spath, "--trail", &tstr])
            .assert()
            .code(0)
            .stdout(contains("PASSED"));
        tstr
    }

    fn tamper_fact_and_expect_replay_err(src_trail: &str, dst: &Path, kind: &str, from: &str) {
        fs::copy(src_trail, dst).unwrap();
        let conn = Connection::open(dst).unwrap();
        let to = from.replace(['2', '1'], NEAR);
        conn.execute_batch("DROP TRIGGER facts_no_update;").unwrap();
        let changed = conn
            .execute(
                "UPDATE facts SET payload = replace(payload, ?1, ?2) WHERE kind = ?3",
                [from, to.as_str(), kind],
            )
            .unwrap();
        assert!(changed > 0, "expected row for kind {kind}");
        drop(conn);
        telar()
            .args(["scenario", "replay", dst.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("REPLAY_ERROR"));
    }

    #[test]
    fn t5a_open_data_near_integer_refused_live_and_on_replay() {
        let dir = scratch("t5a-int-open").unwrap();
        let live_steps = format!(
            r#"[{{"input":{{"kind":"open","protocol":"w","data":{{"area":"alpha","count":{NEAR}}}}},"expect":{{"result":{{"ok":false,"code":"INVALID_CASE_DATA"}}}}}}]"#
        );
        let live_path = write_text(
            &dir,
            "live.scenario.json",
            &scen_json("t5a/int-open-live", INT_SPEC, "{}", &live_steps),
        );
        telar()
            .args(["scenario", "run", &live_path])
            .assert()
            .code(0)
            .stdout(contains("PASSED"));

        let ok_steps = r#"[{"input":{"kind":"open","protocol":"w","data":{"area":"alpha","count":2.0},"as":"c"}}]"#;
        let trail = run_trail(
            &dir,
            "ok",
            &scen_json("t5a/int-open-ok", INT_SPEC, "{}", ok_steps),
        );
        tamper_fact_and_expect_replay_err(
            &trail,
            &dir.join("bad.sqlite"),
            "case-opened",
            r#""count":2"#,
        );
    }

    #[test]
    fn t5a_answer_and_record_data_near_integer_refused_live_and_on_replay() {
        let dir = scratch("t5a-int-ans").unwrap();
        let live_steps = format!(
            r#"[{{"input":{{"kind":"open","protocol":"w","data":{{"area":"beta","count":2}},"as":"c"}}}},{{"input":{{"kind":"bind-seat","binding":"all","role":"actor","as":"s"}}}},{{"input":{{"kind":"answer","case":"$c","seat":"$s","payload":{{"n":{NEAR}}}}},"expect":{{"result":{{"ok":false,"code":"INVALID_ANSWER_SHAPE"}}}}}}]"#
        );
        let live_path = write_text(
            &dir,
            "live.scenario.json",
            &scen_json("t5a/int-ans-live", INT_SPEC, "{}", &live_steps),
        );
        telar()
            .args(["scenario", "run", &live_path])
            .assert()
            .code(0)
            .stdout(contains("PASSED"));

        let ok_steps = r#"[{"input":{"kind":"open","protocol":"w","data":{"area":"beta","count":2},"as":"c"}},{"input":{"kind":"bind-seat","binding":"all","role":"actor","as":"s"}},{"input":{"kind":"answer","case":"$c","seat":"$s","payload":{"n":2.0}}}]"#;
        let trail = run_trail(
            &dir,
            "ok",
            &scen_json("t5a/int-ans-ok", INT_SPEC, "{}", ok_steps),
        );
        tamper_fact_and_expect_replay_err(
            &trail,
            &dir.join("bad-ans.sqlite"),
            "answer-recorded",
            r#""n":2"#,
        );
        tamper_fact_and_expect_replay_err(
            &trail,
            &dir.join("bad-data.sqlite"),
            "case-data-recorded",
            r#""value":2"#,
        );
    }

    #[test]
    fn t5a_message_payload_near_integer_refused_live_and_on_replay() {
        let dir = scratch("t5a-int-msg").unwrap();
        let live_steps = format!(
            r#"[{{"input":{{"kind":"open","protocol":"w","data":{{"area":"beta","count":2}},"as":"c"}}}},{{"input":{{"kind":"bind-seat","binding":"all","role":"actor","as":"s"}}}},{{"input":{{"kind":"message","case":"$c","seat":"$s","toRole":"actor","messageKind":"note","payload":{{"n":{NEAR}}}}},"expect":{{"result":{{"ok":false,"code":"INVALID_MESSAGE"}}}}}}]"#
        );
        let live_path = write_text(
            &dir,
            "live.scenario.json",
            &scen_json("t5a/int-msg-live", INT_SPEC, "{}", &live_steps),
        );
        telar()
            .args(["scenario", "run", &live_path])
            .assert()
            .code(0)
            .stdout(contains("PASSED"));

        let ok_steps = r#"[{"input":{"kind":"open","protocol":"w","data":{"area":"beta","count":2},"as":"c"}},{"input":{"kind":"bind-seat","binding":"all","role":"actor","as":"s"}},{"input":{"kind":"message","case":"$c","seat":"$s","toRole":"actor","messageKind":"note","payload":{"n":2.0}}}]"#;
        let trail = run_trail(
            &dir,
            "ok",
            &scen_json("t5a/int-msg-ok", INT_SPEC, "{}", ok_steps),
        );
        tamper_fact_and_expect_replay_err(
            &trail,
            &dir.join("bad.sqlite"),
            "message-recorded",
            r#""n":2"#,
        );
    }

    #[test]
    fn t5a_world_seats_payload_near_integer_refused_live_and_on_replay() {
        let dir = scratch("t5a-int-seats").unwrap();
        let steps = r#"[{"input":{"kind":"open","protocol":"w","data":{"area":"beta","count":2},"as":"c"}},{"input":{"kind":"bind-seat","binding":"all","role":"actor","as":"s"}}]"#;
        let bad_world = format!(
            r#"{{"seats":{{"actor":[{{"onCase":"$c","onShape":"ans","payload":{{"n":{NEAR}}}}}]}}}}"#
        );
        let bad_path = write_text(
            &dir,
            "bad.scenario.json",
            &scen_json("t5a/int-seats-bad", INT_SPEC, &bad_world, steps),
        );
        telar()
            .args(["scenario", "run", &bad_path])
            .assert()
            .code(1)
            .stderr(contains("FAILED"))
            .stderr(contains("INVALID_ANSWER_SHAPE"));

        let ok_world =
            r#"{"seats":{"actor":[{"onCase":"$c","onShape":"ans","payload":{"n":2.0}}]}}"#;
        let trail = run_trail(
            &dir,
            "ok",
            &scen_json("t5a/int-seats-ok", INT_SPEC, ok_world, steps),
        );
        tamper_fact_and_expect_replay_err(
            &trail,
            &dir.join("bad.sqlite"),
            "answer-recorded",
            r#""n":2"#,
        );
    }

    #[test]
    fn t5a_bind_index_and_bound_limit_near_integer_refused_live_and_on_replay() {
        let dir = scratch("t5a-int-bound").unwrap();
        let bad_bind = format!(
            r#"[{{"input":{{"kind":"open","protocol":"w","data":{{"area":"alpha","count":2}},"as":"c"}},"bind":{{"c2":{{"kind":"case","protocol":"w","index":{NEAR}}}}}}}]"#
        );
        let bind_path = write_text(
            &dir,
            "bind.scenario.json",
            &scen_json("t5a/int-bind", INT_SPEC, "{}", &bad_bind),
        );
        telar()
            .args(["check", "scenario", &bind_path])
            .assert()
            .code(1)
            .stderr(contains("steps[0].bind.c2.index"));

        let ok_steps = r#"[{"input":{"kind":"open","protocol":"w","data":{"area":"alpha","count":2},"as":"c"}},{"input":{"kind":"bind-seat","binding":"all","role":"actor","as":"s"}},{"input":{"kind":"answer","case":"$c","seat":"$s","payload":{"n":2}}},{"input":{"kind":"answer","case":"$c","seat":"$s","payload":{"n":2}},"expect":{"result":{"ok":false,"code":"BOUND_REACHED"}}}]"#;
        let trail = run_trail(
            &dir,
            "ok",
            &scen_json("t5a/int-bound-ok", INT_SPEC, "{}", ok_steps),
        );
        tamper_fact_and_expect_replay_err(
            &trail,
            &dir.join("bad-limit.sqlite"),
            "bound-limit-reached",
            r#""limit":1"#,
        );
    }

    #[test]
    fn t5a_spec_by_field_bound_near_integer_refused_live_and_on_replay() {
        let dir = scratch("t5a-int-spec").unwrap();
        let bad_spec = INT_SPEC.replace(r#""alpha":1"#, &format!(r#""alpha":{NEAR}"#));
        let steps = r#"[{"input":{"kind":"open","protocol":"w","data":{"area":"alpha","count":2},"as":"c"}}]"#;
        let bad_path = write_text(
            &dir,
            "bad-spec.scenario.json",
            &scen_json("t5a/int-spec-bad", &bad_spec, "{}", steps),
        );
        telar()
            .args(["check", "scenario", &bad_path])
            .assert()
            .code(1)
            .stderr(contains("INVALID"));

        let trail = run_trail(
            &dir,
            "ok",
            &scen_json("t5a/int-spec-ok", INT_SPEC, "{}", steps),
        );
        let dst = dir.join("bad-art.sqlite");
        fs::copy(&trail, &dst).unwrap();
        let conn = Connection::open(&dst).unwrap();
        conn.execute_batch("DROP TRIGGER spec_artifacts_no_update;")
            .unwrap();
        conn.execute(
            "UPDATE spec_artifacts SET canonical_json = replace(canonical_json, ?1, ?2)",
            [r#""alpha":1"#, &format!(r#""alpha":{NEAR}"#)],
        )
        .unwrap();
        drop(conn);
        telar()
            .args(["scenario", "replay", dst.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("REPLAY_ERROR"));
    }

    #[test]
    fn t5a_n1_overwritten_default_class_admits_and_replays() {
        let dir = scratch("t5a-n1").unwrap();
        let spec = r#"{"format":"telar.spec/1","name":"n1","governedBy":"policy","schemas":{"data":{"kind":"struct","fields":{"policy-name":{"schema":{"kind":"enum","values":["policy","other"]}}}},"reply":{"kind":"struct","fields":{"note":{"schema":{"kind":"string"}}}}},"classes":{"policy":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false},"other":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}},"roles":{"actor":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"work","protocols":{"work":{"states":["open","wait","done"],"start":"open","final":["done"],"data":"data","steps":[{"name":"prepare","from":"open","to":"wait","needs":[{"kind":"answer","roles":["actor"],"shape":"reply"},{"kind":"authorization","classFromCaseField":"policy-name","allowedClasses":["policy"]}],"then":[{"kind":"record-data","mode":"set","targetField":"policy-name","value":{"$literal":"other"}}]},{"name":"finish","from":"wait","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"reply"},{"kind":"authorization","classFromCaseField":"policy-name","allowedClasses":["other"]}],"then":[]}],"children":[],"engineManagedFields":{"policy-name":{"default":"policy","allowFromParentEffect":false}}}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;
        let steps = r#"[{"input":{"kind":"open","protocol":"work","as":"c"}},{"input":{"kind":"bind-seat","role":"actor","binding":"all","as":"s"}},{"input":{"kind":"answer","case":"$c","seat":"$s","payload":{"note":"ok"}},"expect":{"states":{"$c":"wait"}}},{"input":{"kind":"answer","case":"$c","seat":"$s","payload":{"note":"ok"}},"expect":{"phases":{"$c":"closed"}}}]"#;
        let trail = run_trail(&dir, "n1", &scen_json("t5a/n1", spec, "{}", steps));
        telar()
            .args(["scenario", "replay", &trail])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));
    }

    #[test]
    fn t5a_n2_exact_check_observation_matching() {
        let dir = scratch("t5a-n2").unwrap();
        let spec = r#"{"format":"telar.spec/1","name":"n2","governedBy":"policy","schemas":{"data":{"kind":"struct","fields":{"n":{"optional":true,"schema":{"kind":"number"}}}},"reply":{"kind":"struct","fields":{"n":{"schema":{"kind":"number"}}}}},"classes":{"policy":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}},"roles":{"actor":{"view":"all"}},"checks":{"test.value":{"input":"reply"}},"actions":{},"messages":{},"root":"work","protocols":{"work":{"states":["open","wait","done"],"start":"open","final":["done"],"data":"data","steps":[{"name":"capture","from":"open","to":"wait","needs":[{"kind":"answer","roles":["actor"],"shape":"reply"}],"then":[{"kind":"record-data","mode":"set","targetField":"n","fromAnswerField":"n"}]},{"name":"finish","from":"wait","to":"done","needs":[{"kind":"check","check":"test.value","args":{"n":{"$field":"n"}}}],"then":[]}],"children":[]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;
        let mismatch = format!(
            r#"[{{"input":{{"kind":"open","protocol":"work","as":"c"}}}},{{"input":{{"kind":"bind-seat","role":"actor","binding":"all","as":"s"}}}},{{"input":{{"kind":"answer","case":"$c","seat":"$s","payload":{{"n":{NEAR}}}}},"expect":{{"states":{{"$c":"wait"}}}}}},{{"input":{{"kind":"world-event","event":{{"kind":"check","check":"test.value","args":{{"n":1}},"ok":true}}}},"expect":{{"states":{{"$c":"wait"}}}}}}]"#
        );
        let wait_trail = run_trail(&dir, "n2-wait", &scen_json("t5a/n2", spec, "{}", &mismatch));
        telar()
            .args(["scenario", "replay", &wait_trail])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));

        let equiv = r#"[{"input":{"kind":"open","protocol":"work","as":"c"}},{"input":{"kind":"bind-seat","role":"actor","binding":"all","as":"s"}},{"input":{"kind":"answer","case":"$c","seat":"$s","payload":{"n":1}},"expect":{"states":{"$c":"wait"}}},{"input":{"kind":"world-event","event":{"kind":"check","check":"test.value","args":{"n":1.0},"ok":true}},"expect":{"phases":{"$c":"closed"}}}]"#;
        let equiv_trail = run_trail(&dir, "n2-eq", &scen_json("t5a/n2-eq", spec, "{}", equiv));
        telar()
            .args(["scenario", "replay", &equiv_trail])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));

        let exact = format!(
            r#"[{{"input":{{"kind":"open","protocol":"work","as":"c"}}}},{{"input":{{"kind":"bind-seat","role":"actor","binding":"all","as":"s"}}}},{{"input":{{"kind":"answer","case":"$c","seat":"$s","payload":{{"n":{NEAR}}}}},"expect":{{"states":{{"$c":"wait"}}}}}},{{"input":{{"kind":"world-event","event":{{"kind":"check","check":"test.value","args":{{"n":{NEAR}}},"ok":true}}}},"expect":{{"phases":{{"$c":"closed"}}}}}}]"#
        );
        let exact_trail = run_trail(&dir, "n2-ex", &scen_json("t5a/n2-ex", spec, "{}", &exact));
        telar()
            .args(["scenario", "replay", &exact_trail])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));
    }

    #[test]
    fn t5a_n3_replay_refuses_message_at_exhausted_bound() {
        let dir = scratch("t5a-n3").unwrap();
        let spec = r#"{"format":"telar.spec/1","name":"n3","governedBy":"policy","schemas":{"data":{"kind":"struct","fields":{}},"reply":{"kind":"struct","fields":{"note":{"schema":{"kind":"string"}}}},"message-data":{"kind":"struct","fields":{}}},"classes":{"policy":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}},"roles":{"actor":{"view":"all"}},"checks":{},"actions":{},"messages":{"ping":{"payload":"message-data","template":"ping","ack":{"kind":"none"}}},"root":"work","protocols":{"work":{"states":["open","wait","done"],"start":"open","final":["done"],"data":"data","steps":[{"name":"first","from":"open","to":"wait","needs":[{"kind":"message","messageKind":"ping","fromRoles":["actor"]}],"then":[],"bound":{"ref":"budget"}},{"name":"second","from":"wait","to":"done","needs":[{"kind":"message","messageKind":"ping","fromRoles":["actor"]}],"then":[],"bound":{"ref":"budget"}},{"name":"leave","from":"wait","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"reply"}],"then":[]}],"bounds":{"budget":{"max":1,"onLimit":"actor"}},"children":[]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;
        let steps = r#"[{"input":{"kind":"open","protocol":"work","as":"c"}},{"input":{"kind":"bind-seat","role":"actor","binding":"all","as":"s"}},{"input":{"kind":"message","case":"$c","seat":"$s","toRole":"actor","messageKind":"ping","payload":{}}},{"input":{"kind":"message","case":"$c","seat":"$s","toRole":"actor","messageKind":"ping","payload":{}},"expect":{"result":{"ok":false,"code":"BOUND_REACHED"},"debts":{"$c":{"actor":{"shape":"bound-resolution","reason":"bound-reached"}}}}}]"#;
        let trail = run_trail(&dir, "f7", &scen_json("t5a/n3", spec, "{}", steps));
        telar()
            .args(["scenario", "replay", &trail])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));

        let bad = dir.join("f7-refused-msg.sqlite");
        fs::copy(&trail, &bad).unwrap();
        let conn = Connection::open(&bad).unwrap();
        conn.execute_batch(
            "DROP TRIGGER facts_no_update;\
             UPDATE facts SET (kind, method, payload) = \
             (SELECT kind, method, payload FROM facts WHERE seq = 3) WHERE seq = 5;",
        )
        .unwrap();
        drop(conn);
        telar()
            .args(["scenario", "replay", bad.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("REPLAY_ERROR"));
    }

    const N4_SPEC: &str = r#"{"format":"telar.spec/1","name":"n4","governedBy":"policy","schemas":{"data":{"kind":"struct","fields":{"n":{"optional":true,"schema":{"kind":"number"}}}},"reply":{"kind":"struct","fields":{"n":{"schema":{"kind":"number"}}}}},"classes":{"policy":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}},"roles":{"actor":{"view":"all"}},"checks":{"test.value":{"input":"reply"}},"actions":{},"messages":{},"root":"work","protocols":{"work":{"states":["open","wait","done"],"start":"open","final":["done"],"data":"data","steps":[{"name":"capture","from":"open","to":"wait","needs":[{"kind":"answer","roles":["actor"],"shape":"reply"}],"then":[{"kind":"record-data","mode":"set","targetField":"n","fromAnswerField":"n"}]},{"name":"finish","from":"wait","to":"done","needs":[{"kind":"check","check":"test.value","args":{"n":{"$field":"n"}}}],"then":[]}],"children":[]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    #[test]
    fn n4_out_of_range_exponents_refused_at_field_path() {
        let dir = scratch("t5a-n4-bad").unwrap();
        let rev_a = "1e-1000000000000000000000000000000000000000";
        let rev_b = "1e-1000000000000000000000000000000000000001";
        let n4_steps = format!(
            r#"[{{"input":{{"kind":"open","protocol":"work","as":"c"}}}},{{"input":{{"kind":"bind-seat","role":"actor","binding":"all","as":"s"}}}},{{"input":{{"kind":"answer","case":"$c","seat":"$s","payload":{{"n":{rev_a}}}}},"expect":{{"states":{{"$c":"wait"}}}}}},{{"input":{{"kind":"world-event","event":{{"kind":"check","check":"test.value","args":{{"n":{rev_b}}},"ok":true}}}},"expect":{{"states":{{"$c":"wait"}}}}}}]"#
        );
        let p_a = write_text(
            &dir,
            "n4-a.scenario.json",
            &scen_json("t5a/n4-a", N4_SPEC, "{}", &n4_steps),
        );
        telar()
            .args(["check", "scenario", &p_a])
            .assert()
            .code(1)
            .stderr(contains("steps[2].input.payload.n"));
        telar()
            .args(["scenario", "run", &p_a])
            .assert()
            .code(1)
            .stderr(contains("steps[2].input.payload.n"));

        let b_only = format!(
            r#"[{{"input":{{"kind":"open","protocol":"work","as":"c"}}}},{{"input":{{"kind":"bind-seat","role":"actor","binding":"all","as":"s"}}}},{{"input":{{"kind":"answer","case":"$c","seat":"$s","payload":{{"n":0.1}}}},"expect":{{"states":{{"$c":"wait"}}}}}},{{"input":{{"kind":"world-event","event":{{"kind":"check","check":"test.value","args":{{"n":{rev_b}}},"ok":true}}}},"expect":{{"states":{{"$c":"wait"}}}}}}]"#
        );
        let p_b = write_text(
            &dir,
            "n4-b.scenario.json",
            &scen_json("t5a/n4-b", N4_SPEC, "{}", &b_only),
        );
        telar()
            .args(["check", "scenario", &p_b])
            .assert()
            .code(1)
            .stderr(contains("steps[3].input.event.args.n"));
    }

    #[test]
    fn n4_in_range_exponents_compare_exactly_and_replay() {
        let dir = scratch("t5a-n4-ok").unwrap();
        for (tag, ans, mismatched, matched) in [
            ("huge", "1e308", "0.1", "1e308"),
            ("tiny", "1e-320", "1e-321", "1e-320"),
            ("tenth", "0.1", "1e-320", "0.10"),
        ] {
            let steps = format!(
                r#"[{{"input":{{"kind":"open","protocol":"work","as":"c"}}}},{{"input":{{"kind":"bind-seat","role":"actor","binding":"all","as":"s"}}}},{{"input":{{"kind":"answer","case":"$c","seat":"$s","payload":{{"n":{ans}}}}},"expect":{{"states":{{"$c":"wait"}}}}}},{{"input":{{"kind":"world-event","event":{{"kind":"check","check":"test.value","args":{{"n":{mismatched}}},"ok":true}}}},"expect":{{"states":{{"$c":"wait"}}}}}},{{"input":{{"kind":"world-event","event":{{"kind":"check","check":"test.value","args":{{"n":{matched}}},"ok":true}}}},"expect":{{"phases":{{"$c":"closed"}}}}}}]"#
            );
            let trail = run_trail(
                &dir,
                &format!("n4-{tag}"),
                &scen_json(&format!("t5a/n4-{tag}"), N4_SPEC, "{}", &steps),
            );
            telar()
                .args(["scenario", "replay", &trail])
                .assert()
                .code(0)
                .stdout(contains("REPLAY_OK"));
        }
    }

    const SPEND_SPEC: &str = r#"{"format":"telar.spec/1","name":"spend-num","governedBy":"policy","schemas":{"data":{"kind":"struct","fields":{"budget":{"schema":{"kind":"number","exclusiveMin":0}},"approved":{"optional":true,"schema":{"kind":"number","exclusiveMin":0}}}},"open-data":{"kind":"struct","fields":{"budget":{"schema":{"kind":"number","exclusiveMin":0}}}},"reply":{"kind":"struct","fields":{"maxUsd":{"schema":{"kind":"number","exclusiveMin":0}}}}},"classes":{"policy":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}},"roles":{"actor":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"work","protocols":{"work":{"states":["open","done"],"start":"open","final":["done"],"data":"data","openData":"open-data","steps":[{"name":"approve","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"reply"}],"then":[{"kind":"record-data","mode":"set","targetField":"approved","fromAnswerField":"maxUsd"}]}],"children":[]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    #[test]
    fn f2_runtime_numbers_refuse_non_roundtrippable_at_field_path() {
        let dir = scratch("t5a-f2-bad").unwrap();
        for (tag, bad) in [
            ("underflow", "1e-324"),
            ("inexact", "0.30000000000000001"),
            ("overflow", "1e400"),
        ] {
            let steps = format!(
                r#"[{{"input":{{"kind":"open","protocol":"work","data":{{"budget":10}},"as":"c"}}}},{{"input":{{"kind":"bind-seat","role":"actor","binding":"all","as":"s"}}}},{{"input":{{"kind":"answer","case":"$c","seat":"$s","payload":{{"maxUsd":{bad}}}}},"expect":{{"phases":{{"$c":"closed"}}}}}}]"#
            );
            let p = write_text(
                &dir,
                &format!("bad-ans-{tag}.scenario.json"),
                &scen_json(&format!("t5a/f2-bad-{tag}"), SPEND_SPEC, "{}", &steps),
            );
            telar()
                .args(["scenario", "run", &p])
                .assert()
                .code(1)
                .stderr(contains("steps[2].input.payload.maxUsd"));
        }
        let bad_open =
            r#"[{"input":{"kind":"open","protocol":"work","data":{"budget":1e-324},"as":"c"}}]"#;
        let p_open = write_text(
            &dir,
            "bad-open.scenario.json",
            &scen_json("t5a/f2-bad-open", SPEND_SPEC, "{}", bad_open),
        );
        telar()
            .args(["scenario", "run", &p_open])
            .assert()
            .code(1)
            .stderr(contains("steps[0].input.data.budget"));
    }

    #[test]
    fn f2_runtime_numbers_accept_canonical_and_replay_unaffected() {
        let dir = scratch("t5a-f2-ok").unwrap();
        for (tag, ok) in [
            ("tenth", "0.1"),
            ("whole-float", "5000.0"),
            ("min-val", "5e-324"),
        ] {
            let steps = format!(
                r#"[{{"input":{{"kind":"open","protocol":"work","data":{{"budget":{ok}}},"as":"c"}}}},{{"input":{{"kind":"bind-seat","role":"actor","binding":"all","as":"s"}}}},{{"input":{{"kind":"answer","case":"$c","seat":"$s","payload":{{"maxUsd":{ok}}}}},"expect":{{"phases":{{"$c":"closed"}}}}}}]"#
            );
            let trail = run_trail(
                &dir,
                &format!("ok-{tag}"),
                &scen_json(&format!("t5a/f2-ok-{tag}"), SPEND_SPEC, "{}", &steps),
            );
            telar()
                .args(["scenario", "replay", &trail])
                .assert()
                .code(0)
                .stdout(contains("REPLAY_OK"));
        }
    }
}

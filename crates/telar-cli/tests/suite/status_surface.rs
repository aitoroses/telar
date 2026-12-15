#[cfg(test)]
mod tests {
    use crate::support::Home;
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::{BTreeMap, VecDeque};
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_cli::cli::{WatchEnv, WatchSource, watch_status_surface_with_source};
    use telar_core::case::Refusal;
    use telar_powers::process::ExitCode;

    const LABEL: &str = "acme/surface/label/1";
    const TERMINAL: &str = "telar.std/surface/terminal/1";

    const INSTALLATION_TS: &str = r#"import { answer, contract, defineClass, defineInstallation, defineRunner, defineSurface, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
const w = role("worker", { view: "all" });
const b = role("bot", { view: "all" });
const ops = defineClass("ops", { authorized: [w, b] });
const note = contract("note", { text: t.string({ nonEmpty: true }) });
const opts: StandardSchema<{}> = { "~standard": { version: 1, vendor: "acme", validate: () => ({ value: {} }) } };
const stub = defineRunner({ id: "NAME/runner/stub/1", options: opts,
  wake: ({ seat }) => ({ ref: "thread-" + seat.seat, state: "idle", holder: { runner: "stub", thread: "thread-" + seat.seat } }),
  poll: ({ ref }) => ({ ref, state: "idle" }),
  end: () => {} });
const talk = protocol("talk", { states: ["open", "done"], start: "open", final: ["done"], data: {},
  steps: [step("finish", { from: "open", to: "done", needs: [answer(w, note)] })] });
const job = protocol("job", { states: ["open", "done"], start: "open", final: ["done"], data: {},
  steps: [step("build", { from: "open", to: "done", needs: [answer(b, note)] })] });
const stand = protocol("stand", { states: ["open", "done"], start: "open", final: ["done"], standing: ["open"], data: {},
  steps: [step("close", { from: "open", to: "done", needs: [answer(b, note)] })] });
type Cfg = { readonly label: string; readonly mode?: string };
const cfg: StandardSchema<Cfg> = { "~standard": { version: 1, vendor: "acme", validate: (raw) => {
  const r = (raw ?? {}) as { label?: unknown; mode?: unknown };
  return typeof r.label === "string" && r.label.length > 0
    ? { value: { label: r.label, ...(typeof r.mode === "string" ? { mode: r.mode } : {}) } }
    : { issues: [{ message: "label must be a non-empty string", path: ["label"] }] };
} } };
type Row = { case: string; state: string; title: string; roles?: string[]; role?: string };
type Ask = { id: string; seat: string; role: string; question: string; askedAtMs: number; cases?: string[] };
type Doc = { yourTurn: Row[]; stuck: Row[]; instances: { name: string; inbox?: Ask[] }[] };
const label = defineSurface({ id: "NAME/surface/label/1", cfg,
  inbox: ({ cfg, status }) => {
    if (cfg.mode === "throw") throw new Error("label surface broke\u001b[2J");
    const doc = status as Doc;
    if (cfg.mode === "kind") return [{ kind: "mystery", roles: [] }] as never;
    if (cfg.mode === "null") return [{ kind: "yourTurn", roles: ["worker"] }, { kind: "yourTurn", roles: ["worker"], case: null }] as never;
    const name = cfg.mode === "foreign" ? "elsewhere" : doc.instances[0]?.name ?? "";
    const asks = (doc.instances[0]?.inbox ?? []).map((q) => ({ kind: "ask" as const, instance: name, id: q.id, seat: q.seat, roles: [q.role], question: cfg.label + " " + q.question, askedAtMs: q.askedAtMs, ...(q.cases ? { cases: q.cases } : {}) }));
    const row = (kind: "yourTurn" | "stuck") => (r: Row) => ({ kind, case: r.case, state: r.state, title: cfg.label + " " + r.title, roles: r.roles ?? (r.role ? [r.role] : []) });
    return [...asks.reverse(), ...doc.stuck.map(row("stuck")), ...doc.yourTurn.map(row("yourTurn"))];
  },
  attach: ({ resumeCmd }) => ({ mode: "inherited-tty", command: resumeCmd }) });
export const NAME = defineInstallation({ name: "NAME", runners: [stub], surfaces: [label],
  spec: ({ name }) => installation({ name, roles: [w, b], classes: [ops], root: talk, protocols: [talk, job, stand], messages: [], roster: { seating: {}, caps: {}, grants: {} } }),
});
export const { declare, call } = NAME;
"#;

    fn write_config(dir: &Path, name: &str, cfg: &Value) {
        let config = format!(
            "import {{ {name} as inst }} from \"./installation.ts\";\nexport default inst.config({{ name: \"{name}\", seating: {{ runner: \"{name}/runner/stub/1\", roles: {{ worker: {{ manual: true }} }} }}, surfaces: {{ \"{name}/surface/label/1\": {cfg} }}, initialCases: [{{ kind: \"open\", protocol: \"stand\", data: {{}} }}, {{ kind: \"open\", protocol: \"job\", data: {{}} }}, {{ kind: \"open\", protocol: \"talk\", data: {{}} }}] }} as never);\n"
        );
        fs::write(dir.join("telar.config.ts"), config).unwrap();
    }

    fn at(home: &Home, dir: &Path) -> Command {
        let mut cmd = home.telar();
        cmd.current_dir(dir);
        cmd
    }

    fn install(home: &Home, dir: &Path, name: &str) {
        fs::create_dir_all(dir).unwrap();
        let module = INSTALLATION_TS.replace("NAME", name);
        fs::write(dir.join("installation.ts"), module).unwrap();
        at(home, dir)
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        write_config(dir, name, &json!({ "label": "LBL" }));
        at(home, dir).arg("check").assert().success();
    }

    fn acme(tag: &str) -> Home {
        let home = Home::new(tag, "acme");
        let dir = home.config.clone();
        install(&home, &dir, "acme");
        home.telar().args(["host", "--once"]).assert().success();
        home.telar().args(["host", "--once"]).assert().success();
        home
    }

    fn seat_of(home: &Home, case: &str, role: &str) -> String {
        (1..=8)
            .map(|idx| format!("s-{idx:06}"))
            .find(|sid| {
                let out = home.seat(sid).args(["show", "--json"]).output().unwrap();
                let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
                doc["seat"]["role"] == role && doc["seat"]["binding"]["case"] == case
            })
            .unwrap_or_else(|| panic!("no {role} seat on {case}"))
    }

    fn ask(home: &Home, question: &str) -> String {
        let seat = seat_of(home, "c-000001", "bot");
        let out = home.seat(&seat).args(["ask", question]).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let id = text.trim().rsplit(' ').next().unwrap().to_owned();
        assert!(id.starts_with("f-"), "{text}");
        id
    }

    fn pay(home: &Home, case: &str, seat: &str) {
        fs::write(home.config.join("note.json"), r#"{"text":"done"}"#).unwrap();
        home.seat(seat)
            .args(["answer", case, "note.json"])
            .assert()
            .success();
    }

    fn surface(cmd: &mut Command, id: &str) -> (i32, String) {
        let out = cmd.args(["status", "--surface", id]).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        (out.status.code().unwrap_or(-1), text)
    }

    fn without_times(text: &str) -> String {
        text.lines()
            .map(|line| {
                line.split("  ")
                    .filter(|field| !field.starts_with("asked "))
                    .collect::<Vec<_>>()
                    .join("  ")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    type Files = BTreeMap<PathBuf, Vec<u8>>;

    fn files_under(root: &Path) -> Files {
        let mut found = Files::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            let paths = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path());
            let (subdirs, files): (Vec<_>, Vec<_>) = paths.partition(|p| p.is_dir());
            dirs.extend(subdirs);
            found.extend(files.into_iter().map(|p| {
                let bytes = fs::read(&p).unwrap();
                (p, bytes)
            }));
        }
        found
    }

    fn homes(home: &Home) -> Vec<Files> {
        ["xdg-config", "xdg-data", "xdg-state"]
            .iter()
            .map(|d| files_under(&home.root.join(d)))
            .collect()
    }

    #[test]
    fn surface_status_prints_one_instance_inbox_as_its_declared_surface_projects_it() {
        let home = acme("surface-snapshot");
        let beta = home.root.join("beta");
        install(&home, &beta, "beta");
        at(&home, &beta).args(["host", "--once"]).assert().success();
        let first = ask(&home, "Which branch?");
        let second = ask(&home, "Which branch?");
        let colliding = at(&home, &beta)
            .env("TELAR_SEAT", "beta/s-000001")
            .args(["ask", "Beta secret?"])
            .output()
            .unwrap();
        assert!(colliding.status.success(), "{colliding:?}");
        let before = homes(&home);
        let (code, text) = surface(&mut home.telar(), LABEL);
        assert_eq!(code, 0, "{text}");
        let want = format!(
            "acme inbox · {LABEL}\n  {second}  ask  bot  acme/s-000001  LBL Which branch?  cases c-000001\n  {first}  ask  bot  acme/s-000001  LBL Which branch?  cases c-000001\n  stuck  bot  c-000002  open  LBL job\n  yourTurn  worker  c-000003  open  LBL talk"
        );
        assert_eq!(without_times(&text), want);
        assert!(
            text.lines().nth(1).unwrap().contains("  asked 20"),
            "{text}"
        );
        assert!(!text.contains("Beta secret"), "{text}");
        let (code, outside) = surface(at(&home, &home.root).args(["-i", "acme"]), LABEL);
        assert_eq!((code, outside.as_str()), (0, text.as_str()));
        let (code, terminal) = surface(&mut home.telar(), TERMINAL);
        assert_eq!(code, 0, "{terminal}");
        let terminal_want = format!(
            "acme inbox · {TERMINAL}\n  yourTurn  worker  c-000003  open  talk  talk\n  stuck  bot  c-000002  open  job\n  {first}  ask  bot  acme/s-000001  Which branch?  cases c-000001\n  {second}  ask  bot  acme/s-000001  Which branch?  cases c-000001"
        );
        assert_eq!(without_times(&terminal), terminal_want);
        let (code, fleet) = surface(&mut at(&home, &home.root), LABEL);
        assert!(code == 1 && fleet.contains("(NO_INSTANCE)"), "{fleet}");
        assert_eq!(homes(&home), before, "status --surface writes nothing");
        let plain = home.telar().args(["status", "--json"]).output().unwrap();
        let doc: Value = serde_json::from_slice(&plain.stdout).unwrap();
        assert_eq!(doc["instances"][0]["inbox"].as_array().unwrap().len(), 2);
    }

    type Step<'a> = Box<dyn FnMut() -> Result<bool, Refusal> + 'a>;

    struct Scripted<'a>(VecDeque<Step<'a>>);

    impl WatchSource for Scripted<'_> {
        fn wait_change(&mut self) -> Result<bool, Refusal> {
            self.0.pop_front().map_or(Ok(false), |mut step| step())
        }
    }

    fn env(home: &Home) -> WatchEnv {
        WatchEnv {
            cwd: home.config.clone(),
            xdg_config: home.root.join("xdg-config"),
            xdg_data: home.root.join("xdg-data"),
            xdg_state: home.root.join("xdg-state"),
            seat: None,
        }
    }

    fn frames(out: &[u8]) -> Vec<String> {
        let text = String::from_utf8(out.to_vec()).unwrap();
        let mut frames: Vec<String> = Vec::new();
        for line in text.lines().take_while(|l| !l.starts_with("error: ")) {
            if line.starts_with("acme inbox · ") {
                frames.push(String::new());
            }
            if let Some(last) = frames.last_mut() {
                last.push_str(line);
                last.push('\n');
            }
        }
        frames
    }

    fn watch_steps<'a>(home: &'a Home, asked: &'a RefCell<Vec<String>>) -> Vec<Step<'a>> {
        let stand = seat_of(home, "c-000001", "bot");
        let job = seat_of(home, "c-000002", "bot");
        let talk = seat_of(home, "c-000003", "worker");
        let host = move || {
            home.telar().args(["host", "--once"]).assert().success();
            Ok(true)
        };
        vec![
            Box::new(move || {
                asked.borrow_mut().push(ask(home, "Same?"));
                asked.borrow_mut().push(ask(home, "Same?"));
                Ok(true)
            }),
            Box::new(host),
            Box::new(move || {
                let first = asked.borrow()[0].clone();
                let reply = ["reply", first.as_str(), "Yes."];
                home.telar().args(reply).assert().success();
                Ok(true)
            }),
            Box::new(move || {
                pay(home, "c-000001", &stand);
                host()
            }),
            Box::new(move || {
                pay(home, "c-000002", &job);
                pay(home, "c-000003", &talk);
                Ok(true)
            }),
            Box::new(host),
            Box::new(move || {
                write_config(&home.config, "acme", &json!({ "label": "" }));
                Ok(true)
            }),
        ]
    }

    #[test]
    fn surface_watch_redraws_only_when_the_projected_inbox_changes() {
        let home = acme("surface-watch");
        let asked = RefCell::new(Vec::new());
        let source = Scripted(VecDeque::from(watch_steps(&home, &asked)));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code =
            watch_status_surface_with_source((env(&home), LABEL), source, &mut out, &mut err)
                .unwrap();
        assert_eq!(code, ExitCode::from(1));
        let shown = frames(&out);
        let (first, second) = (asked.borrow()[0].clone(), asked.borrow()[1].clone());
        let rows = |frame: &str| {
            frame
                .lines()
                .skip(1)
                .map(|l| l.split("  ").nth(1).unwrap_or_default().to_owned())
                .collect::<Vec<_>>()
        };
        let got: Vec<Vec<String>> = shown.iter().map(|f| rows(f)).collect();
        let want = vec![
            vec!["stuck", "yourTurn"],
            vec![second.as_str(), first.as_str(), "stuck", "yourTurn"],
            vec![second.as_str(), "stuck", "yourTurn"],
            vec!["stuck", "yourTurn"],
            vec!["Inbox empty"],
        ];
        assert_eq!(got, want, "{shown:?}");
        let text = String::from_utf8(out).unwrap();
        let refusal = text.rsplit_once("  Inbox empty\n").unwrap().1;
        assert!(refusal.starts_with("error: ") && refusal.contains("(INVALID_SURFACE)"));
    }

    fn refused(cmd: &mut Command, code: &str) -> String {
        let out = cmd.output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(1), "{text}");
        assert!(text.starts_with("error: "), "{text}");
        assert!(text.contains(&format!("({code})")), "{code}: {text}");
        let false_frame = text
            .lines()
            .any(|l| l.trim_start() == "Inbox empty" || l.contains(" inbox · "));
        assert!(!false_frame && !text.contains('\u{1b}'), "{text:?}");
        text
    }

    fn with_cfg(home: &Home, cfg: &Value, code: &str) -> String {
        write_config(&home.config, "acme", cfg);
        refused(home.telar().args(["status", "--surface", LABEL]), code)
    }

    #[test]
    fn surface_status_refuses_bad_flags_a_seat_and_an_unknown_surface() {
        let home = acme("surface-refusals");
        for flags in [
            &["--json"][..],
            &["--all"],
            &["--all-cases"],
            &["--since", "1h"],
            &["--check"],
        ] {
            let out = home
                .telar()
                .args(["status", "--surface", LABEL])
                .args(flags)
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(2), "{flags:?}");
        }
        let mut seat = home.seat("s-000001");
        refused(
            seat.args(["-i", "acme", "status", "--surface", LABEL]),
            "STATUS_NEEDS_HOST",
        );
        let unknown = "acme/surface/none/1";
        let text = refused(
            home.telar().args(["status", "--surface", unknown]),
            "UNKNOWN_SURFACE",
        );
        assert!(text.contains(LABEL) && text.contains(TERMINAL), "{text}");
    }

    #[test]
    fn surface_status_refuses_a_broken_surface_config_or_instance() {
        let home = acme("surface-broken");
        with_cfg(&home, &json!({ "label": "" }), "INVALID_SURFACE");
        let text = with_cfg(
            &home,
            &json!({ "label": "x", "mode": "throw" }),
            "INSTALLATION_ERROR",
        );
        assert!(
            text.contains("label surface broke\\u{1b}[2J") && !text.contains('\u{1b}'),
            "{text}"
        );
        with_cfg(
            &home,
            &json!({ "label": "x", "mode": "kind" }),
            "INVALID_SURFACE",
        );
        ask(&home, "Foreign?");
        let text = with_cfg(
            &home,
            &json!({ "label": "x", "mode": "foreign" }),
            "INVALID_SURFACE",
        );
        assert!(text.contains("elsewhere"), "{text}");
        write_config(&home.config, "acme-renamed", &json!({ "label": "x" }));
        refused(
            home.telar().args(["status", "--surface", TERMINAL]),
            "INSTALLATION_ERROR",
        );
        write_config(&home.config, "acme", &json!({ "label": "x" }));
        let fresh = home.root.join("fresh");
        install(&home, &fresh, "fresh");
        refused(
            at(&home, &fresh).args(["status", "--surface", TERMINAL]),
            "NO_TRAIL",
        );
        fs::write(home.trail(), b"not a database").unwrap();
        refused(
            home.telar().args(["status", "--surface", TERMINAL]),
            "INSTANCE_ERROR",
        );
    }

    #[test]
    fn surface_status_refuses_a_stale_lock_null_fields_and_escapes_loader_failures() {
        let home = acme("surface-lock");
        with_cfg(
            &home,
            &json!({ "label": "x", "mode": "null" }),
            "INVALID_SURFACE",
        );
        write_config(&home.config, "acme", &json!({ "label": "x" }));
        let lock_path = home.config.join("telar.lock");
        let lock = fs::read_to_string(&lock_path).unwrap();
        let mut stale: Value = serde_json::from_str(&lock).unwrap();
        let mut extra = stale["imports"][0].clone();
        extra["source"] = json!("./removed.ts");
        stale["imports"].as_array_mut().unwrap().push(extra);
        let stale = format!("{}\n", serde_json::to_string_pretty(&stale).unwrap());
        fs::write(&lock_path, &stale).unwrap();
        refused(
            home.telar().args(["status", "--surface", LABEL]),
            "LOCK_STALE",
        );
        assert_eq!(fs::read_to_string(&lock_path).unwrap(), stale);
        fs::write(&lock_path, lock).unwrap();
        let config = home.config.join("telar.config.ts");
        let mut text = fs::read_to_string(&config).unwrap();
        text.push_str(r#"throw new Error("config failure\u001b[2J\nInbox empty");"#);
        fs::write(&config, text).unwrap();
        for watch in [&[][..], &["--watch"]] {
            let mut cmd = home.telar();
            cmd.args(["status", "--surface", LABEL]).args(watch);
            let shown = refused(&mut cmd, "INSTALLATION_ERROR");
            assert!(
                shown.contains("config failure\\u{1b}[2J\\nInbox empty"),
                "{shown}"
            );
        }
    }

    #[test]
    fn surface_status_guides_to_one_instance_and_reports_a_missing_trail_in_both_modes() {
        let home = acme("surface-missing");
        let unregistered = home.root.join("unregistered");
        fs::create_dir_all(&unregistered).unwrap();
        for name in ["installation.ts", "telar.config.ts", "telar.lock"] {
            fs::copy(home.config.join(name), unregistered.join(name)).unwrap();
        }
        let text = refused(
            at(&home, &unregistered).args(["status", "--surface", LABEL]),
            "NO_INSTANCE",
        );
        assert!(
            text.contains("-i <instance>") && !text.contains("--all"),
            "{text}"
        );
        let empty = Home::new("surface-none", "acme");
        fs::remove_dir_all(empty.root.join("xdg-config/telar")).unwrap();
        let text = refused(
            empty.telar().args(["status", "--surface", LABEL]),
            "NO_INSTANCE",
        );
        assert!(
            text.contains("telar init") && !text.contains("--all"),
            "{text}"
        );
        let share = home.root.join("xdg-data/telar/acme");
        fs::rename(&share, home.root.join("share-aside")).unwrap();
        for watch in [&[][..], &["--watch"]] {
            let mut cmd = home.telar();
            cmd.args(["status", "--surface", LABEL]).args(watch);
            let text = refused(&mut cmd, "NO_TRAIL");
            assert!(text.contains("has no trail"), "{watch:?}: {text}");
        }
    }

    #[test]
    fn surface_watch_escapes_a_refusal_from_waiting_and_keeps_its_code() {
        let home = acme("surface-wait");
        let step: Step<'_> = Box::new(|| {
            Err(Refusal::new(
                "TRAIL_ERROR",
                String::from("bad\npath\u{1b}[2J"),
                String::from("fix\u{1b}"),
                None,
            ))
        });
        let source = Scripted(VecDeque::from(vec![step]));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code =
            watch_status_surface_with_source((env(&home), LABEL), source, &mut out, &mut err)
                .unwrap();
        assert_eq!(code, ExitCode::from(1));
        assert_eq!(frames(&out).len(), 1);
        let text = String::from_utf8([out, err].concat()).unwrap();
        let error = text.lines().find(|l| l.starts_with("error: ")).unwrap();
        assert!(error.contains("bad\\npath\\u{1b}[2J"), "{text:?}");
        assert!(
            text.contains("(TRAIL_ERROR)") && text.contains("fix\\u{1b}"),
            "{text:?}"
        );
        assert!(!text.contains('\u{1b}'), "{text:?}");
    }

    #[test]
    fn surface_status_shows_terminal_controls_as_visible_escapes() {
        let home = acme("surface-controls");
        let id = ask(&home, "red \u{1b}[31m\rover\u{7}\u{9b}2J done");
        let (code, text) = surface(&mut home.telar(), TERMINAL);
        assert_eq!(code, 0, "{text}");
        let line = text.lines().find(|l| l.contains(&id)).unwrap();
        assert!(
            line.contains("red \\u{1b}[31m\\rover\\u{7}\\u{9b}2J done"),
            "{line}"
        );
        assert!(
            !text.chars().any(|c| c.is_control() && c != '\n'),
            "{text:?}"
        );
    }
}

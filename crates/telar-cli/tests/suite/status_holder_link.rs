#[cfg(test)]
mod tests {
    use crate::support::Home;
    use serde_json::Value;
    use std::collections::VecDeque;
    use std::fs;
    use std::path::PathBuf;
    use telar_cli::cli::{WatchEnv, WatchSource, watch_status_with_source};
    use telar_core::case::Refusal;
    use telar_powers::process::ExitCode;

    const INSTALLATION_TS: &str = r#"import { answer, contract, defineClass, defineInstallation, defineRunner, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
const owner = role("owner", { view: "all" });
const ops = defineClass("ops", { authorized: [owner] });
const note = contract("note", { text: t.string({ nonEmpty: true }) });
const opts: StandardSchema<{}> = { "~standard": { version: 1, vendor: "linkkit", validate: () => ({ value: {} }) } };
const stub = defineRunner({ id: "linkkit/runner/stub/1", options: opts,
  wake: ({ seat }) => ({ ref: "thread-" + seat.seat, state: "working", holder: { runner: "stub" } }),
  poll: ({ ref }) => ({ ref, state: "working" }),
  end: () => {} });
const talk = protocol("talk", { states: ["open", "done"], start: "open", final: ["done"], data: {},
  steps: [step("finish", { from: "open", to: "done", needs: [answer(owner, note)] })] });
export const linkkit = defineInstallation({ name: "linkkit", runners: [stub],
  spec: ({ name }) => installation({ name, roles: [owner], classes: [ops], root: talk, protocols: [talk], messages: [], roster: { seating: {}, caps: {}, grants: {} } }),
});
export const { declare, call } = linkkit;
"#;

    const FIRST: &str = "https://chat.example/holder/first";
    const SECOND: &str = "https://chat.example/holder/second";

    fn setup(tag: &str) -> (Home, String) {
        let home = Home::new(tag, "linkkit");
        fs::write(home.config.join("installation.ts"), INSTALLATION_TS).unwrap();
        home.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        let cfg = "import { linkkit as installation } from \"./installation.ts\";\nexport default installation.config({ name: \"linkkit\", seating: { runner: \"linkkit/runner/stub/1\", roles: { owner: { manual: true } } }, initialCases: [{ kind: \"open\", protocol: \"talk\", data: {} }] } as never);\n";
        fs::write(home.config.join("telar.config.ts"), cfg).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        let case = json(home.telar().args(["case", "c-000001", "--json"]));
        let seat = case["waitingOn"][0]["seat"].as_str().unwrap().to_owned();
        (home, seat)
    }

    fn json(cmd: &mut assert_cmd::Command) -> Value {
        serde_json::from_slice(&cmd.assert().success().get_output().stdout).unwrap()
    }

    fn state_file(home: &Home, seat: &str) -> PathBuf {
        let dir = home.state_dir().join("seats");
        fs::create_dir_all(&dir).unwrap();
        dir.join(format!("{seat}.json"))
    }

    fn set_holder_url(home: &Home, seat: &str, url: &str) {
        let body = format!("{{\"runtimeState\":{{\"url\":\"{url}\"}}}}\n");
        fs::write(state_file(home, seat), body).unwrap();
    }

    fn your_turn_row(home: &Home) -> Value {
        let doc = json(home.telar().args(["status", "--json"]));
        let mut row = doc["yourTurn"][0].clone();
        row.as_object_mut().unwrap().remove("ageMs");
        row
    }

    fn check_link_loss(tag: &str, change_state: impl FnOnce(PathBuf)) {
        let (home, seat) = setup(tag);
        let baseline = your_turn_row(&home);
        assert_eq!(baseline["case"], "c-000001", "{baseline}");
        assert!(baseline["link"].is_null(), "{baseline}");

        set_holder_url(&home, &seat, FIRST);
        let row = your_turn_row(&home);
        assert_eq!(row["case"], baseline["case"], "{row}");
        assert_eq!(row["link"], FIRST, "{row}");

        change_state(state_file(&home, &seat));
        assert_eq!(your_turn_row(&home), baseline);
    }

    #[test]
    fn removing_seat_state_restores_the_row_without_its_runtime_link() {
        check_link_loss("status-holder-removed", |path| {
            fs::remove_file(path).unwrap();
        });
    }

    #[test]
    fn corrupting_seat_state_restores_the_row_without_its_runtime_link() {
        check_link_loss("status-holder-invalid", |path| {
            fs::write(path, "{not json").unwrap();
        });
    }

    type Step = Box<dyn FnMut() -> Result<bool, Refusal>>;

    struct Steps(VecDeque<Step>);

    impl WatchSource for Steps {
        fn wait_change(&mut self) -> Result<bool, Refusal> {
            self.0.pop_front().map_or(Ok(false), |mut step| step())
        }
    }

    #[test]
    fn a_status_watch_shows_the_changed_runtime_holder_url_in_the_next_frame() {
        let (home, seat) = setup("status-holder-link-watch");
        set_holder_url(&home, &seat, FIRST);
        let (path, host_json) = (
            state_file(&home, &seat),
            home.root.join("xdg-config/telar/linkkit/host.json"),
        );
        let steps: [Step; 2] = [
            Box::new(move || {
                fs::write(
                    &path,
                    format!("{{\"runtimeState\":{{\"url\":\"{SECOND}\"}}}}\n"),
                )
                .unwrap();
                Ok(true)
            }),
            Box::new(move || {
                fs::write(&host_json, "{invalid").unwrap();
                Ok(true)
            }),
        ];
        let source = Steps(VecDeque::from(steps));
        let env = WatchEnv {
            cwd: home.config.clone(),
            xdg_config: home.root.join("xdg-config"),
            xdg_data: home.root.join("xdg-data"),
            xdg_state: home.root.join("xdg-state"),
            seat: None,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = watch_status_with_source(env, source, &mut out, &mut err).unwrap();
        assert_eq!(code, ExitCode::from(1));
        let frames: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(frames[0]["yourTurn"][0]["link"], FIRST, "{frames:?}");
        assert_eq!(frames[1]["yourTurn"][0]["link"], SECOND, "{frames:?}");
    }
}

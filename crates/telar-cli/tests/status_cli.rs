mod support;

#[cfg(test)]
mod tests {
    use super::support::Home;
    use assert_cmd::Command;
    use serde_json::Value;
    use std::fs::{self, OpenOptions};

    fn refusal_code(cmd: &mut Command) -> String {
        let output = cmd.assert().failure().get_output().clone();
        let refusal: Value = serde_json::from_slice(&output.stderr).unwrap();
        refusal["code"].as_str().unwrap().to_owned()
    }

    #[test]
    fn show_and_read_need_a_seat_and_point_to_status() {
        let home = Home::checkable("status-no-seat");
        home.telar().args(["host", "--once"]).assert().success();
        assert_eq!(refusal_code(home.telar().arg("show")), "NO_SEAT");
        assert_eq!(
            refusal_code(home.telar().args(["read", "f-000001"])),
            "NO_SEAT"
        );
    }

    #[test]
    fn status_is_the_host_view_and_a_seat_cannot_read_it() {
        let home = Home::checkable("status-host-view");
        home.telar()
            .args(["host", "--once"])
            .assert()
            .success()
            .stdout("");
        let out = home
            .telar()
            .arg("status")
            .assert()
            .success()
            .get_output()
            .clone();
        let view: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(view["view"], "host");
        assert_eq!(
            refusal_code(home.seat("s-000001").arg("status")),
            "STATUS_NEEDS_HOST"
        );
    }

    #[test]
    fn show_no_longer_runs_a_query() {
        let home = Home::checkable("status-show-query");
        let out = home.telar().args(["show", "cases"]).assert().failure();
        let stderr = String::from_utf8_lossy(&out.get_output().stderr).into_owned();
        assert!(stderr.contains("usage: telar show"), "{stderr}");
    }

    #[test]
    fn a_second_host_is_refused_while_another_holds_the_lock() {
        let home = Home::checkable("status-host-lock");
        home.telar().args(["host", "--once"]).assert().success();
        let held = OpenOptions::new()
            .write(true)
            .open(home.state_dir().join("host.lock"))
            .unwrap();
        held.try_lock().unwrap();
        assert_eq!(
            refusal_code(home.telar().args(["host", "--once"])),
            "HOST_RUNNING"
        );
        home.telar().arg("status").assert().success();
        held.unlock().unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        assert!(fs::metadata(home.state_dir().join("host.lock")).is_ok());
    }
}

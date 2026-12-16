#[cfg(test)]
mod tests {
    use crate::host_runners::tests::{TWO_CASES, World, init, write_agent};
    #[test]
    fn invalid_admission_fails_before_launch() {
        let w = World::new("host-invalid-admission");
        write_agent(&w);
        init(
            &w,
            &format!(r#"{TWO_CASES},turnHoldsSql:"SELECT '' AS caseId,'bad' AS reason""#),
            " as never",
        );
        let out = w.telar().args(["host", "--once"]).output().unwrap();
        assert!(!out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("TURN_ADMISSION"), "{stdout}");
        assert!(!w.log_text().contains("WAKE_NEW"));
    }
    #[test]
    fn holds_are_per_case_and_visible_without_consuming_the_work() {
        let w = World::new("host-case-admission");
        write_agent(&w);
        let sql = "SELECT id AS caseId,'pending approval' AS reason FROM cases WHERE id='c-000001'";
        init(
            &w,
            &format!(r#"{TWO_CASES},turnHoldsSql:"{sql}""#),
            " as never",
        );
        w.host_once();
        let log = w.log_text();
        assert!(log.contains("WAKE_NEW seat=s-000002"), "{log}");
        assert!(!log.contains("WAKE_NEW seat=s-000001"), "{log}");
        let status = w.telar().args(["status", "--json"]).output().unwrap();
        let text = String::from_utf8_lossy(&status.stdout);
        assert!(text.contains("pending approval"), "{text}");
    }
}

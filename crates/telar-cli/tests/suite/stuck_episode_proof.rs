#[cfg(test)]
mod tests {
    use crate::host_runners::tests::{World, init, write_agent};
    use std::fs;

    fn pass(w: &World) -> String {
        let out = w.telar().args(["host", "--once"]).assert().code(0);
        let o = out.get_output();
        format!(
            "{}\n{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    }

    fn notices(text: &str) -> usize {
        text.lines()
            .filter(|l| {
                let l = l.to_lowercase();
                l.contains("stuck") && l.contains("c-000001")
            })
            .count()
    }

    fn wakes(w: &World, kind: &str) -> usize {
        w.log_text().lines().filter(|l| l.starts_with(kind)).count()
    }

    fn idle_world(tag: &str) -> World {
        let w = World::new(tag);
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Stuck"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        w.telar().arg("check").assert().code(0);
        fs::write(&w.mode, "working").unwrap();
        w
    }

    #[test]
    fn an_idle_thread_that_leaves_its_debt_unpaid_is_stuck_at_once_with_one_notice() {
        let w = idle_world("proof-stuck-once");
        let boot = pass(&w);
        assert_eq!(wakes(&w, "WAKE_NEW"), 1, "{boot} {}", w.log_text());
        fs::write(&w.mode, "work").unwrap();
        let first = pass(&w);
        assert_eq!(notices(&first), 1, "{first}");
        assert!(first.contains("worker"), "{first}");
        assert_eq!(wakes(&w, "WAKE_RESUME"), 0, "{}", w.log_text());
        let mut later = String::new();
        for _ in 0..3 {
            later.push_str(&pass(&w));
        }
        assert_eq!(notices(&later), 0, "{later}");
        assert_eq!(wakes(&w, "WAKE_RESUME"), 0, "{}", w.log_text());
        assert_eq!(wakes(&w, "WAKE_NEW"), 1, "{}", w.log_text());
    }

    #[test]
    fn a_seat_that_fails_to_wake_is_stuck_at_once_with_one_notice_and_no_retry() {
        let w = idle_world("proof-stuck-wake-failed");
        fs::write(&w.fail, "wake-new:s-000001\n").unwrap();
        let first = pass(&w);
        assert_eq!(notices(&first), 1, "{first}");
        let mut later = String::new();
        for _ in 0..3 {
            later.push_str(&pass(&w));
        }
        assert_eq!(notices(&later), 0, "{later}");
        assert_eq!(wakes(&w, "WAKE_NEW"), 0, "{}", w.log_text());
    }
}

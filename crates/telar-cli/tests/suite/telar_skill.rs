#[cfg(test)]
mod tests {
    use crate::support::Home;
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::path::{Path, PathBuf};

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");
    const SKILL: &str = include_str!("../../../../skills/telar/SKILL.md");
    const SOURCES: [&str; 5] = [
        include_str!("../../src/cli/lib/draft.rs"),
        include_str!("../../src/cli/lib/show.rs"),
        include_str!("../../src/cli/lib/replay.rs"),
        include_str!("../../src/cli/lib/send.rs"),
        include_str!("../../src/cli/lib/wait_withdraw.rs"),
    ];
    const READING_1: &str = "c-000002";
    const READER_1: &str = "s-000002";
    const BRIEF_1: &str = "f-000004";

    fn base_home() -> Home {
        let home = Home::fixture("telar-skill");
        home.place(Path::new(&format!("{FIXTURES}/base.scenario.json")), &[]);
        home
    }

    fn host_show(home: &Home) -> Value {
        let out = home.telar().args(["status", "--json"]).assert().code(0);
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    }

    fn sh_blocks(markdown: &str) -> Vec<String> {
        let bodies = markdown
            .split("```sh\n")
            .skip(1)
            .filter_map(|rest| rest.split_once("```"));
        let unindent = |body: &str| {
            body.lines()
                .map(str::trim_start)
                .collect::<Vec<_>>()
                .join("\n")
        };
        bodies.map(|(body, _)| unindent(body)).collect()
    }

    #[test]
    fn every_command_in_the_telar_skill_runs_and_ends_the_readers_case() {
        let home = base_home();
        let bin = PathBuf::from(env!("CARGO_BIN_EXE_telar"));
        let path = format!("{}:/usr/bin:/bin", bin.parent().unwrap().display());
        let (host, seat) = SKILL.split_once("## Seat verbs").unwrap();
        let (host, seat) = (sh_blocks(host), sh_blocks(seat));
        assert_eq!((host.len(), seat.len()), (2, 5));
        let shell = |block: &str, seat: Option<&str>| {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-ec", block])
                .current_dir(&home.config)
                .env_clear()
                .env("PATH", &path)
                .env("XDG_CONFIG_HOME", home.root.join("xdg-config"))
                .env("XDG_DATA_HOME", home.root.join("xdg-data"))
                .env("XDG_STATE_HOME", home.root.join("xdg-state"))
                .env("XDG_CACHE_HOME", home.root.join("xdg-cache"))
                .env("CASE", READING_1)
                .env("MESSAGE", BRIEF_1);
            if let Some(seat) = seat {
                cmd.env("TELAR_SEAT", seat);
            }
            cmd
        };
        for block in &host {
            let out = shell(block, None).output().unwrap();
            assert!(out.status.success(), "{block}: {out:?}");
        }
        let seat_address = format!("fixture/{READER_1}");
        for block in &seat {
            let out = shell(block, Some(&seat_address)).output().unwrap();
            assert!(out.status.success(), "{block}: {out:?}");
        }
        let c2 = home
            .telar()
            .args(["case", READING_1, "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let c2_doc: Value = serde_json::from_slice(&c2).unwrap();
        assert_eq!(c2_doc["state"], json!("done"));
        assert!(c2_doc["status"].is_null());
        assert_eq!(host_show(&home)["format"], json!("telar.status/2"));
    }

    fn refusal_code(text: &str) -> Option<&str> {
        let (head, _) = text.split_once(": ")?;
        let upper = head.chars().all(|c| c.is_ascii_uppercase() || c == '_');
        (head.len() > 3 && upper).then_some(head)
    }

    #[test]
    fn the_telar_skill_lists_every_refusal_code_the_live_verbs_print() {
        let codes = SOURCES
            .iter()
            .flat_map(|src| src.split('"').filter_map(refusal_code));
        let missing: Vec<&str> = codes
            .filter(|c| !SKILL.contains(&format!("`{c}")))
            .collect();
        assert!(
            missing.is_empty(),
            "skills/telar/SKILL.md lacks {missing:?}"
        );
    }
}

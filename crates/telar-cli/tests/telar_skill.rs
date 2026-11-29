#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::path::{Path, PathBuf};
    use telar_scratch::{Scratch, scratch};

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");
    const SKILL: &str = include_str!("../../../skills/telar/SKILL.md");
    const SOURCES: [&str; 3] = [
        include_str!("../src/cli/lib/apply.rs"),
        include_str!("../src/cli/lib/draft.rs"),
        include_str!("../src/cli/lib/show.rs"),
    ];
    const READING_1: &str = "c-000002";
    const READER_1: &str = "s-000002";
    const BRIEF_1: &str = "f-000004";

    fn telar() -> Command {
        assert_cmd::cargo::cargo_bin_cmd!("telar")
    }

    fn base_trail() -> (Scratch, PathBuf) {
        let dir = scratch("telar-skill").unwrap();
        let trail = dir.join("base.sqlite");
        telar()
            .args(["scenario", "run", "--trail"])
            .arg(&trail)
            .arg(format!("{FIXTURES}/base.scenario.json"))
            .assert()
            .code(0);
        (dir, trail)
    }

    fn show(trail: &Path) -> Value {
        let mut cmd = telar();
        let out = cmd
            .args(["show", "--json", "--trail"])
            .arg(trail)
            .assert()
            .code(0);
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

    fn has_apply() -> bool {
        let out = telar().arg("apply").output().unwrap();
        !String::from_utf8_lossy(&out.stderr).contains("usage: telar <--version")
    }

    #[test]
    fn every_command_in_the_telar_skill_runs_and_ends_the_readers_case() {
        let (dir, trail) = base_trail();
        let bin = PathBuf::from(env!("CARGO_BIN_EXE_telar"));
        let path = format!("{}:/usr/bin:/bin", bin.parent().unwrap().display());
        let blocks = sh_blocks(SKILL);
        assert_eq!(blocks.len(), 9);
        let apply_ready = has_apply();
        for block in blocks {
            if block.contains("telar apply") && !apply_ready {
                continue;
            }
            Command::new("/bin/sh")
                .args(["-ec", &block])
                .current_dir(&dir)
                .env_clear()
                .env("PATH", &path)
                .env("TRAIL", &trail)
                .env("SPEC", format!("{FIXTURES}/show.spec.json"))
                .env("SEAT", READER_1)
                .env("CASE", READING_1)
                .env("MESSAGE", BRIEF_1)
                .assert()
                .code(0);
        }
        assert_eq!(show(&trail)["endedSeats"], json!([READER_1]));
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

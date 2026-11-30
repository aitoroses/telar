#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::Value;
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_core::protocol::{parse_exact_json, validate_json_schema};
    use telar_scratch::{Scratch, scratch};

    const README: &str = include_str!("../../../../README.md");
    const SHOW_SCHEMA: &str = include_str!("../../../../docs/design/telar.show.v1.schema.json");
    const FILE_MARKER_PREFIX: &str = "<!-- telar-walk:file ";
    const RUN_MARKER: &str = "<!-- telar-walk:run -->";
    const MODULE_MARKER_PREFIX: &str = "<!-- telar-walk:module ";
    const LEGACY_TOKENS: [&str; 10] = [
        "--plugin",
        "--exec",
        "--arg",
        "--trail",
        "--spec",
        "--installation",
        "--json",
        "telar apply",
        "telar draft",
        "telar scenario",
    ];

    enum WalkStep {
        WriteFile { path: String, content: String },
        Module { from: String, to: String },
        Run { command: String },
    }

    struct WalkEnv {
        _root: Scratch,
        bin_dir: PathBuf,
        home_dir: PathBuf,
        work_dir: PathBuf,
    }

    struct WalkOutput {
        env: WalkEnv,
        runs: Vec<(String, String)>,
    }

    impl WalkEnv {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let bin_dir = root.join("bin");
            let home_dir = root.join("home");
            let work_dir = root.join("team");
            fs::create_dir_all(&bin_dir).unwrap();
            fs::create_dir_all(&home_dir).unwrap();
            fs::create_dir_all(&work_dir).unwrap();
            let binary = PathBuf::from(env!("CARGO_BIN_EXE_telar"));
            let name = binary.file_name().unwrap();
            fs::copy(&binary, bin_dir.join(name)).unwrap();
            Self {
                _root: root,
                bin_dir,
                home_dir,
                work_dir,
            }
        }
    }

    fn read_fenced_block<'a>(lines: &mut impl Iterator<Item = &'a str>) -> Result<String, String> {
        let Some(open) = lines.next() else {
            return Err(String::from("walk marker is missing a fenced block"));
        };
        if !open.trim().starts_with("```") {
            return Err(format!("expected fenced block after marker, got {open:?}"));
        }
        let mut body = Vec::new();
        for line in lines {
            if line.trim() == "```" {
                let mut text = body.join("\n");
                text.push('\n');
                return Ok(text);
            }
            body.push(line);
        }
        Err(String::from("unclosed fenced block after walk marker"))
    }

    fn parse_walk(markdown: &str) -> Result<Vec<WalkStep>, String> {
        let mut steps = Vec::new();
        let mut lines = markdown.lines();
        while let Some(line) = lines.next() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix(FILE_MARKER_PREFIX) {
                let path = rest
                    .strip_suffix(" -->")
                    .ok_or_else(|| format!("malformed file marker: {trimmed}"))?
                    .trim()
                    .to_owned();
                let content = read_fenced_block(&mut lines)?;
                steps.push(WalkStep::WriteFile { path, content });
            } else if let Some(rest) = trimmed.strip_prefix(MODULE_MARKER_PREFIX) {
                let (from, to) = rest
                    .strip_suffix(" -->")
                    .and_then(|paths| paths.trim().split_once(' '))
                    .ok_or_else(|| format!("malformed module marker: {trimmed}"))?;
                read_fenced_block(&mut lines)?;
                steps.push(WalkStep::Module {
                    from: from.to_owned(),
                    to: to.to_owned(),
                });
            } else if trimmed == RUN_MARKER {
                let command = read_fenced_block(&mut lines)?.trim().to_owned();
                steps.push(WalkStep::Run { command });
            }
        }
        Ok(steps)
    }

    fn write_walk_file(work_dir: &Path, path: &str, content: &str) -> Result<(), String> {
        let target = work_dir.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        fs::write(&target, content).map_err(|err| err.to_string())
    }

    fn run_walk_command(env: &WalkEnv, command: &str) -> Result<String, String> {
        let out = Command::new("/bin/sh")
            .args(["-ec", command])
            .current_dir(&env.work_dir)
            .env_clear()
            .env("HOME", &env.home_dir)
            .env("PATH", &env.bin_dir)
            .output()
            .map_err(|err| err.to_string())?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if !out.status.success() {
            return Err(format!(
                "command `{command}` exited {:?}\nstdout: {stdout}\nstderr: {stderr}",
                out.status.code()
            ));
        }
        if command.starts_with("telar init ") {
            verify_init_outputs(&env.work_dir)?;
        }
        Ok(stdout)
    }

    fn verify_init_outputs(work_dir: &Path) -> Result<(), String> {
        for file in ["telar.config.ts", "telar.lock", "tsconfig.json"] {
            if !work_dir.join(file).is_file() {
                return Err(format!("telar init did not write {file}"));
            }
        }
        Ok(())
    }

    fn run_walk(markdown: &str, tag: &str) -> Result<WalkOutput, String> {
        let steps = parse_walk(markdown)?;
        if steps.is_empty() {
            return Err(String::from("README contains no telar-walk markers"));
        }
        let env = WalkEnv::new(tag);
        let mut runs = Vec::new();
        for step in steps {
            match step {
                WalkStep::WriteFile { path, content } => {
                    write_walk_file(&env.work_dir, &path, &content)?;
                }
                WalkStep::Module { from, to } => {
                    let source = fs::read_to_string(env.work_dir.join(&from))
                        .map_err(|err| format!("{from}: {err}"))?;
                    let stamp =
                        concat!("// telar-sdk @aitoroses/telar@", env!("CARGO_PKG_VERSION"));
                    write_walk_file(&env.work_dir, &to, &format!("{stamp}\n{source}"))?;
                }
                WalkStep::Run { command } => {
                    let stdout = run_walk_command(&env, &command)?;
                    runs.push((command, stdout));
                }
            }
        }
        Ok(WalkOutput { env, runs })
    }

    fn assert_host_view(raw: &str) {
        let schema = parse_exact_json(SHOW_SCHEMA).unwrap();
        let exact = parse_exact_json(raw).unwrap();
        let errors = validate_json_schema(&schema, &[], &exact);
        assert!(errors.is_empty(), "{raw} breaks telar.show/1: {errors:?}");
        let parsed: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed["view"], "host");
        assert_eq!(parsed["format"], "telar.show/1");
    }

    fn assert_relative_sdk_paths(work_dir: &Path, home_dir: &Path) {
        let text = fs::read_to_string(work_dir.join("tsconfig.json")).unwrap();
        assert!(
            !text.contains(home_dir.to_str().unwrap()),
            "tsconfig.json names the home: {text}"
        );
        let tsconfig: Value = serde_json::from_str(&text).unwrap();
        for specifier in ["telar/spec", "telar/std", "telar/scenario"] {
            let mapped = tsconfig["compilerOptions"]["paths"][specifier][0]
                .as_str()
                .unwrap();
            assert!(
                mapped.starts_with("./.telar/types/"),
                "{mapped} is not relative"
            );
            assert!(work_dir.join(mapped).is_file(), "missing SDK file {mapped}");
        }
    }

    #[test]
    fn readme_newcomer_walk_passes_outside_with_only_telar_on_path() {
        let output = run_walk(README, "readme-walk-pass").unwrap();
        let commands: Vec<&str> = output.runs.iter().map(|(cmd, _)| cmd.as_str()).collect();
        assert_eq!(
            commands,
            vec![
                "telar build installation.mjs installation.d.mts",
                "telar init ./demo.telar.json",
                "telar check",
                "telar host --once",
                "telar status",
            ]
        );
        assert!(output.env.work_dir.join("demo.telar.json").is_file());
        assert!(output.runs[1].1.contains("INITIALIZED telar.config.ts"));
        assert!(
            output.runs[2]
                .1
                .contains("CHECKED my-team (1 scenarios, replay ok, cases ")
        );
        assert_eq!(output.runs[3].1, "");
        assert_host_view(&output.runs[4].1);
        assert_relative_sdk_paths(&output.env.work_dir, &output.env.home_dir);
        assert!(
            output
                .env
                .home_dir
                .join(".local/share/telar/my-team/trail.sqlite")
                .is_file()
        );
        assert!(
            output
                .env
                .home_dir
                .join(".config/telar/my-team/host.json")
                .is_file()
        );
    }

    #[test]
    fn readme_walk_passes_with_a_hyphenated_installation_name_and_the_init_config() {
        let hyphenated = README
            .replace(r#"name: "demo","#, r#"name: "acme-desk","#)
            .replace("export const demo = ", "const demo = ")
            .replace(
                "export const { declare, call } = demo;",
                "export { demo as \"acme-desk\" };\nexport const { declare, call } = demo;",
            )
            .replace(
                "export declare const demo: {",
                "export { demo as \"acme-desk\" };\ndeclare const demo: {",
            )
            .replace("demo.telar.json", "acme-desk.telar.json")
            .replace("<!-- telar-walk:file telar.config.ts -->", "");
        assert_eq!(
            hyphenated
                .matches("export { demo as \"acme-desk\" };")
                .count(),
            2
        );
        assert_eq!(hyphenated.matches("./acme-desk.telar.json").count(), 3);
        let output = run_walk(&hyphenated, "readme-walk-hyphen").unwrap();
        assert_eq!(
            fs::read_to_string(output.env.work_dir.join("telar.config.ts")).unwrap(),
            "import { \"acme-desk\" as installation } from \"./acme-desk.telar.json\";\n\nexport default installation.config({ name: \"acme-desk\" });\n"
        );
        assert!(
            output.runs[2]
                .1
                .contains("CHECKED acme-desk (1 scenarios, replay ok, cases ")
        );
        assert_eq!(output.runs[3].1, "");
        assert_host_view(&output.runs[4].1);
        assert!(
            output
                .env
                .home_dir
                .join(".local/share/telar/acme-desk/trail.sqlite")
                .is_file()
        );
    }

    #[test]
    fn readme_walk_goes_red_when_readme_drifts() {
        let broken_spec = README.replace("start: \"open\"", "start: \"missing\"");
        assert_ne!(broken_spec, README);
        let err = run_walk(&broken_spec, "readme-walk-drift-spec")
            .err()
            .unwrap();
        assert!(err.contains("telar check"));

        let broken_cmd = README.replace("telar check\n```", "telar check-typo\n```");
        assert_ne!(broken_cmd, README);
        let err = run_walk(&broken_cmd, "readme-walk-drift-cmd")
            .err()
            .unwrap();
        assert!(err.contains("telar check-typo"));
    }

    fn parse_command_table_verbs(markdown: &str) -> Vec<String> {
        let mut verbs = Vec::new();
        let mut in_commands = false;
        for line in markdown.lines() {
            let trimmed = line.trim();
            if trimmed == "## Commands" {
                in_commands = true;
                continue;
            }
            if in_commands && trimmed.starts_with("## ") {
                break;
            }
            if !in_commands || !trimmed.starts_with('|') || trimmed.contains("(coming: ADR 0043)") {
                continue;
            }
            let Some(command_col) = trimmed.split('|').nth(2) else {
                continue;
            };
            collect_telar_verbs(command_col, &mut verbs);
        }
        verbs
    }

    fn collect_telar_verbs(cell: &str, out: &mut Vec<String>) {
        let mut rest = cell;
        while let Some((_, after_open)) = rest.split_once('`') {
            let Some((code, after_close)) = after_open.split_once('`') else {
                break;
            };
            if let Some(after_telar) = code.trim().strip_prefix("telar ")
                && let Some(verb) = after_telar.split_whitespace().next()
            {
                out.push(verb.to_owned());
            }
            rest = after_close;
        }
    }

    fn check_verbs_against_binary(verbs: &[String], tag: &str) -> Result<(), String> {
        let env = WalkEnv::new(tag);
        let telar_bin = env.bin_dir.join("telar");
        for verb in verbs {
            let out = Command::new(&telar_bin)
                .arg(verb)
                .current_dir(&env.work_dir)
                .env_clear()
                .env("HOME", &env.home_dir)
                .env("PATH", &env.bin_dir)
                .output()
                .map_err(|err| err.to_string())?;
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("usage: telar <verb>") {
                return Err(format!("binary rejected README verb `telar {verb}`"));
            }
        }
        Ok(())
    }

    #[test]
    fn readme_uses_only_adr_0043_verbs() {
        for forbidden in LEGACY_TOKENS {
            assert!(
                !README.contains(forbidden),
                "README.md mentions legacy CLI token `{forbidden}`"
            );
        }
    }

    #[test]
    fn the_verbs_adr_0043_deleted_are_refused() {
        let deleted: [&[&str]; 7] = [
            &["apply", "-"],
            &["draft"],
            &["check", "answer.json"],
            &["check", "scenario", "s.scenario.json"],
            &["scenario", "run", "s.scenario.json"],
            &["scenario", "replay", "trail.sqlite"],
            &["scenario", "explore", "s.scenario.json", "--depth", "1"],
        ];
        for args in deleted {
            let out = Command::new(env!("CARGO_BIN_EXE_telar"))
                .args(args)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{args:?}: {stderr}");
            assert!(stderr.contains("usage: telar"), "{args:?}: {stderr}");
        }
    }

    #[test]
    fn help_exits_zero_and_lists_only_the_adr_verbs() {
        let out = Command::new(env!("CARGO_BIN_EXE_telar"))
            .arg("--help")
            .output()
            .unwrap();
        assert!(out.status.success());
        let help = String::from_utf8(out.stdout).unwrap();
        let verbs: Vec<&str> = help
            .lines()
            .filter_map(|line| line.strip_prefix("  "))
            .filter_map(|line| line.split_whitespace().next())
            .collect();
        assert_eq!(
            verbs,
            vec![
                "init",
                "use",
                "context",
                "update",
                "check",
                "adopt",
                "host",
                "status",
                "query",
                "show",
                "read",
                "answer",
                "build",
                "test",
                "replay",
                "explore",
                "--version"
            ]
        );
    }

    #[test]
    fn readme_commands_table_only_lists_live_verbs() {
        let verbs = parse_command_table_verbs(README);
        assert_eq!(
            verbs,
            vec![
                "init", "use", "context", "update", "check", "build", "test", "explore", "host",
                "adopt", "replay", "status", "query", "show", "read", "answer"
            ]
        );
        check_verbs_against_binary(&verbs, "readme-verbs-live").unwrap();

        let with_unlanded = README.replace(
            "| Seat | `telar answer <case> [file]`",
            "| Operator | `telar phantom` | Unlanded verb |\n| Seat | `telar answer <case> [file]`",
        );
        assert_ne!(with_unlanded, README);
        let bad_verbs = parse_command_table_verbs(&with_unlanded);
        let err = check_verbs_against_binary(&bad_verbs, "readme-verbs-drift")
            .err()
            .unwrap();
        assert!(err.contains("telar phantom"));
    }
}

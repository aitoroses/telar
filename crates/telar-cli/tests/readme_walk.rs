#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::Value;
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_core::protocol::{parse_exact_json, validate_json_schema};
    use telar_scratch::{Scratch, scratch};

    const README: &str = include_str!("../../../README.md");
    const SHOW_SCHEMA: &str = include_str!("../../../docs/design/telar.show.v1.schema.json");
    const FILE_MARKER_PREFIX: &str = "<!-- telar-walk:file ";
    const RUN_MARKER: &str = "<!-- telar-walk:run -->";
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

    fn assert_cached_sdk_paths(work_dir: &Path, home_dir: &Path) {
        let text = fs::read_to_string(work_dir.join("tsconfig.json")).unwrap();
        let tsconfig: Value = serde_json::from_str(&text).unwrap();
        for specifier in ["telar/spec", "telar/std", "telar/scenario"] {
            let mapped = tsconfig["compilerOptions"]["paths"][specifier][0]
                .as_str()
                .unwrap();
            let path = Path::new(mapped);
            assert!(path.is_file(), "missing cached SDK file {mapped}");
            assert!(
                path.starts_with(home_dir),
                "{mapped} is outside empty home {}",
                home_dir.display()
            );
        }
    }

    #[test]
    fn readme_newcomer_walk_passes_outside_with_only_telar_on_path() {
        let output = run_walk(README, "readme-walk-pass").unwrap();
        let commands: Vec<&str> = output.runs.iter().map(|(cmd, _)| cmd.as_str()).collect();
        assert_eq!(
            commands,
            vec![
                "telar init ./installation.ts",
                "telar check",
                "telar host --once",
                "telar show",
            ]
        );
        assert!(output.runs[0].1.contains("INITIALIZED telar.config.ts"));
        assert!(
            output.runs[1]
                .1
                .contains("CHECKED my-team (1 scenarios, replay ok, cases ")
        );
        assert_host_view(&output.runs[2].1);
        assert_host_view(&output.runs[3].1);
        assert_cached_sdk_paths(&output.env.work_dir, &output.env.home_dir);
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

    #[test]
    fn readme_uses_only_adr_0043_verbs() {
        for forbidden in LEGACY_TOKENS {
            assert!(
                !README.contains(forbidden),
                "README.md mentions legacy CLI token `{forbidden}`"
            );
        }
    }
}

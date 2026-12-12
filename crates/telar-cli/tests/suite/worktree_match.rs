#[cfg(test)]
mod tests {
    use crate::host_runners::tests::World;
    use assert_cmd::Command;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    const ALIAS_INST_BODY: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "import { GIT_WORKSPACE_GRANT, gitWorkspace } from \"telar/std\";\n",
        "const worker = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [worker] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"mid\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"s1\", { from: \"open\", to: \"mid\", needs: [answer(worker, empty)] }), step(\"s2\", { from: \"mid\", to: \"done\", needs: [answer(worker, empty)] })] });\n",
        "const schema: StandardSchema<Record<string, never>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: () => ({ value: {} }) } };\n",
        "const aliasPowers = (powers: Parameters<typeof gitWorkspace>[0]): Parameters<typeof gitWorkspace>[0] => {\n",
        "  const realWs = powers.roots[\"workspaces\"] ?? \"\";\n",
        "  const remap = (cwd: string) => cwd === ALIAS_WS ? realWs : cwd.startsWith(ALIAS_WS + \"/\") ? realWs + cwd.slice(ALIAS_WS.length) : cwd;\n",
        "  const roots: Readonly<Record<string, string>> = { ...powers.roots, workspaces: ALIAS_WS };\n",
        "  return { ...powers, roots, process: (req) => powers.process({ ...req, ...(req.cwd !== undefined ? { cwd: remap(req.cwd) } : {}) }) };\n",
        "};\n",
        "const runner = defineRunner({\n",
        "  id: \"acme/runner/ws/1\",\n",
        "  options: schema,\n",
        "  wake({ seat }, powers) {\n",
        "    const p = aliasPowers(powers);\n",
        "    const ws = gitWorkspace(p, { repos: p.roots[\"repos\"] ?? \"\", workspaces: ALIAS_WS });\n",
        "    const prep = ws.prepare({ seat: seat.seat, branch: `seat/${seat.seat}`, repos: [{ id: \"app\", url: ORIGIN, base: \"main\" }] });\n",
        "    return { ref: `ref-${seat.seat}`, state: \"idle\", holder: { notes: prep.notes.join(\"|\") || \"clean\" } };\n",
        "  },\n",
        "  poll({ ref }) { return { ref, state: \"idle\" }; },\n",
        "  end({ seat }, powers) {\n",
        "    const p = aliasPowers(powers);\n",
        "    const ws = gitWorkspace(p, { repos: p.roots[\"repos\"] ?? \"\", workspaces: ALIAS_WS });\n",
        "    ws.remove({ seat: seat.seat, repos: [\"app\"] });\n",
        "  },\n",
        "});\n",
        "export const acme = defineInstallation({\n",
        "  name: \"acme\",\n",
        "  capabilities: [\"process\", \"files\"],\n",
        "  runners: [runner],\n",
        "  spec: () => installation({ name: \"acme\", roles: [worker], classes: [ops], protocols: [work], root: work, roster: { seating: {}, caps: {}, bindings: { worker: { by: \"case\" } }, grants: { acme: { roots: [{ root: \"repos\" }, { root: \"workspaces\" }], files: [{ root: \"workspaces\" }], process: [...GIT_WORKSPACE_GRANT] } } } }),\n",
        "});\n",
        "export const { declare, call } = acme;\n",
    );

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn init_origin_repo(dir: &Path) -> PathBuf {
        let origin = dir.join("origin-app");
        fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        fs::write(origin.join("README.md"), "hello\n").unwrap();
        git(&origin, &["add", "README.md"]);
        git(&origin, &["commit", "-q", "-m", "init"]);
        origin
    }

    fn write_alias_workspace_installation(w: &World, origin: &Path, alias_ws: &Path) {
        let header = format!(
            "const ORIGIN = {:?};\nconst ALIAS_WS = {:?};\n",
            origin.display().to_string(),
            alias_ws.display().to_string(),
        );
        fs::write(
            w.dir.join("installation.ts"),
            format!("{header}{ALIAS_INST_BODY}"),
        )
        .unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", initialCases: [{ kind: \"open\", protocol: \"work\", data: { title: \"Alias\" } }], seating: { runner: \"acme/runner/ws/1\" } } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn answer_empty(w: &World, seat: &str, case_id: &str) {
        let ans = w.dir.join("ans.json");
        fs::write(&ans, "{}").unwrap();
        w.telar()
            .env("TELAR_SEAT", seat)
            .args(["answer", case_id, ans.to_str().unwrap()])
            .assert()
            .code(0);
    }

    fn branch_exists(bare: &Path, branch: &str) -> bool {
        Command::new("git")
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .current_dir(bare)
            .output()
            .unwrap()
            .status
            .success()
    }

    #[test]
    fn resolved_paths_match_through_private_aliases() {
        let w = World::new("worktree-private-alias");
        let origin = init_origin_repo(&w.dir);
        let real_roots = w.xdg[2].join("telar/acme/roots");
        fs::create_dir_all(real_roots.join("workspaces")).unwrap();
        fs::create_dir_all(real_roots.join("repos")).unwrap();
        let alias_roots = w.dir.join("var-alias");
        symlink(&real_roots, &alias_roots).unwrap();
        write_alias_workspace_installation(&w, &origin, &alias_roots.join("workspaces"));

        w.host_once();
        let bare = real_roots.join("repos/app.git");
        let real_wt = real_roots.join("workspaces/s-000001/app");
        assert!(real_wt.is_dir());
        fs::write(real_wt.join("keep.txt"), "untracked\n").unwrap();
        git(
            &bare,
            &[
                "worktree",
                "lock",
                "--reason",
                "held",
                real_wt.to_str().unwrap(),
            ],
        );

        answer_empty(&w, "acme/s-000001", "c-000001");
        w.host_once();
        assert_eq!(
            fs::read_to_string(real_wt.join("keep.txt")).unwrap(),
            "untracked\n"
        );
        let entries: Vec<String> = fs::read_dir(real_roots.join("workspaces/s-000001"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["app"], "unexpected orphan move: {entries:?}");

        answer_empty(&w, "acme/s-000001", "c-000001");
        w.host_once();
        assert!(!real_roots.join("workspaces/s-000001").exists());
        let listed = git(&bare, &["worktree", "list", "--porcelain"]);
        assert_eq!(listed.matches("worktree ").count(), 1, "listed={listed}");
        assert!(
            !branch_exists(&bare, "seat/s-000001"),
            "assigned branch was not deleted"
        );
    }
}

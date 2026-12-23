use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

type Listing = (Vec<String>, Vec<String>);

#[expect(
    clippy::disallowed_methods,
    reason = "the tracked file list is git's; this tool has no powers layer"
)]
fn listed(root: &Path) -> io::Result<Listing> {
    let listing = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "-z",
            "-t",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()?;
    if !listing.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&listing.stderr).trim().to_owned(),
        ));
    }
    let text = String::from_utf8_lossy(&listing.stdout);
    let (mut tracked, mut fresh) = (Vec::new(), Vec::new());
    for entry in text.split('\0').filter(|entry| !entry.is_empty()) {
        match entry.split_once(' ') {
            Some(("?", name)) => fresh.push(name.to_owned()),
            Some((_, name)) => tracked.push(name.to_owned()),
            None => {}
        }
    }
    tracked.sort();
    fresh.sort();
    Ok((tracked, fresh))
}

fn new_test_modules(names: &[String], fresh: Vec<String>) -> Vec<String> {
    let suites: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    fresh
        .into_iter()
        .filter(|name| {
            Path::new(name).extension().is_some_and(|ext| ext == "rs")
                && !name.ends_with("/main.rs")
                && Path::new(name)
                    .ancestors()
                    .skip(1)
                    .any(|dir| suites.contains(dir.join("main.rs").to_string_lossy().as_ref()))
        })
        .collect()
}

#[expect(
    clippy::disallowed_methods,
    reason = "the workspace's packages are cargo's; this tool has no powers layer"
)]
fn metadata(root: &Path) -> io::Result<serde_json::Value> {
    let ran = Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
            "--manifest-path",
        ])
        .arg(root.join("Cargo.toml"))
        .output()?;
    if !ran.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&ran.stderr).trim().to_owned(),
        ));
    }
    serde_json::from_slice(&ran.stdout).map_err(io::Error::other)
}

fn dependencies(root: &Path, names: &[String], out: &mut impl Write) -> io::Result<usize> {
    if !names.iter().any(|name| name == "Cargo.toml") {
        writeln!(out, "crates: 0 dependency breaks: 0")?;
        return Ok(0);
    }
    let (crates, breaks) = telar_source_check::dependency_breaks(&metadata(root)?);
    for line in &breaks {
        writeln!(out, "{line}")?;
    }
    writeln!(out, "crates: {crates} dependency breaks: {}", breaks.len())?;
    Ok(breaks.len())
}

#[expect(
    clippy::disallowed_methods,
    reason = "reading the base revision's baseline is git's; this tool has no powers layer"
)]
fn base_baseline(root: &Path) -> Option<(String, String)> {
    let base_ref = env::var("FILE_SIZE_BASE")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            env::var("GITHUB_BASE_REF")
                .ok()
                .filter(|value| !value.is_empty())
                .map(|branch| format!("origin/{branch}"))
        })?;
    let spec = format!("{base_ref}:{}", telar_source_check::FILE_SIZE_BASELINE);
    let ran = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["show", &spec])
        .output()
        .ok()?;
    ran.status
        .success()
        .then(|| (base_ref, String::from_utf8_lossy(&ran.stdout).into_owned()))
}

fn file_sizes(root: &Path, names: &[String], out: &mut impl Write) -> io::Result<usize> {
    let mut counts = BTreeMap::new();
    for name in names {
        if !telar_source_check::is_checked_source(name) {
            continue;
        }
        let source = fs::read_to_string(root.join(name))?;
        counts.insert(name.clone(), telar_source_check::count_lines(&source));
    }
    let baseline_path = root.join(telar_source_check::FILE_SIZE_BASELINE);
    let baseline = if baseline_path.exists() {
        let raw = fs::read_to_string(&baseline_path)?;
        telar_source_check::parse_file_size_baseline(&raw).map_err(io::Error::other)?
    } else {
        BTreeMap::new()
    };
    let mut breaks = telar_source_check::file_size_breaks(&counts, &baseline);
    if let Some((label, raw_before)) = base_baseline(root) {
        let before =
            telar_source_check::parse_file_size_baseline(&raw_before).map_err(io::Error::other)?;
        breaks.extend(telar_source_check::file_size_ratchet_breaks(
            &before, &baseline, &label,
        ));
    }
    for line in &breaks {
        writeln!(out, "{line}")?;
    }
    writeln!(
        out,
        "file-size: {} files checked (limit {} lines, {} grandfathered, breaks: {})",
        counts.len(),
        telar_source_check::FILE_SIZE_LIMIT,
        baseline.len(),
        breaks.len()
    )?;
    Ok(breaks.len())
}

fn binaries(
    root: &Path,
    names: &[String],
    fresh: Vec<String>,
    out: &mut impl Write,
) -> io::Result<usize> {
    let seen: BTreeSet<String> = names
        .iter()
        .cloned()
        .chain(new_test_modules(names, fresh))
        .collect();
    let seen: Vec<String> = seen.into_iter().collect();
    let strays = telar_source_check::stray_test_binaries(&seen, |name| {
        fs::read_to_string(root.join(name)).unwrap_or_default()
    });
    for line in &strays {
        writeln!(out, "{line}")?;
    }
    writeln!(out, "stray test binaries: {}", strays.len())?;
    Ok(strays.len())
}

fn check(root: &Path, out: &mut impl Write) -> io::Result<usize> {
    let (names, fresh) = listed(root)?;
    let files: Vec<PathBuf> = names
        .iter()
        .map(|name| root.join(name))
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext == "rs" || ext == "sh")
        })
        .collect();
    let mut total = 0_usize;
    for file in &files {
        let source = fs::read_to_string(file)?;
        let comments = if file.extension().is_some_and(|ext| ext == "sh") {
            telar_source_check::shell_comments(&source)
        } else {
            telar_source_check::rust_comments(&source)
        };
        for comment in comments {
            writeln!(out, "{}:{}: comment", file.display(), comment.line)?;
            total = total.saturating_add(1);
        }
    }
    writeln!(out, "files: {} comments: {total}", files.len())?;
    let mut strays = 0_usize;
    for file in files
        .iter()
        .filter(|file| file.extension().is_some_and(|ext| ext == "rs"))
    {
        for (line, what) in telar_source_check::temp_dirs(&fs::read_to_string(file)?) {
            writeln!(
                out,
                "{}:{line}: {what}; a test takes its directory from telar_scratch::scratch, which removes it",
                file.display()
            )?;
            strays = strays.saturating_add(1);
        }
    }
    writeln!(out, "temp dirs: {strays}")?;
    Ok(total
        .saturating_add(strays)
        .saturating_add(binaries(root, &names, fresh, out)?)
        .saturating_add(dependencies(root, &names, out)?)
        .saturating_add(file_sizes(root, &names, out)?))
}

fn main() -> ExitCode {
    let root = env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let mut out = io::stdout().lock();
    match check(&root, &mut out) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::from(1),
        Err(error) => match writeln!(out, "error: {error}") {
            Ok(()) | Err(_) => ExitCode::from(2),
        },
    }
}

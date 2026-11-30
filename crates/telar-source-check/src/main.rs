use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[expect(
    clippy::disallowed_methods,
    reason = "the tracked file list is git's; this tool has no powers layer"
)]
fn tracked(root: &Path) -> io::Result<Vec<String>> {
    let listing = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output()?;
    if !listing.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&listing.stderr).trim().to_owned(),
        ));
    }
    let mut names: Vec<String> = String::from_utf8_lossy(&listing.stdout)
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    names.sort();
    Ok(names)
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

fn cycles(root: &Path, out: &mut impl Write) -> io::Result<()> {
    let mut sources = Vec::new();
    for name in tracked(root)?.into_iter().filter(|name| {
        name.starts_with("crates/")
            && Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
    }) {
        let source = fs::read_to_string(root.join(&name))?;
        sources.push((name, source));
    }
    for cycle in telar_source_check::import_cycles(&sources) {
        writeln!(out, "{}\t{cycle}", cycle.file)?;
    }
    Ok(())
}

fn binaries(root: &Path, names: &[String], out: &mut impl Write) -> io::Result<usize> {
    let strays = telar_source_check::stray_test_binaries(names, |name| {
        fs::read_to_string(root.join(name)).unwrap_or_default()
    });
    for line in &strays {
        writeln!(out, "{line}")?;
    }
    writeln!(out, "stray test binaries: {}", strays.len())?;
    Ok(strays.len())
}

fn check(root: &Path, out: &mut impl Write) -> io::Result<usize> {
    let names = tracked(root)?;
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
        .saturating_add(binaries(root, &names, out)?)
        .saturating_add(dependencies(root, &names, out)?))
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1).peekable();
    let only_cycles = args.next_if(|arg| arg == "--cycles").is_some();
    let root = args
        .next()
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let mut out = io::stdout().lock();
    let found = if only_cycles {
        cycles(&root, &mut out).map(|()| 0)
    } else {
        check(&root, &mut out)
    };
    match found {
        Ok(0) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::from(1),
        Err(error) => match writeln!(out, "error: {error}") {
            Ok(()) | Err(_) => ExitCode::from(2),
        },
    }
}

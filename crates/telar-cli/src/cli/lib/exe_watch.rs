use super::home::files_for_dir;
use super::host_runner::granted_process;
use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use telar_powers::files::{FileIdentity, FilesPower};

pub(super) struct ExeWatch {
    exe: String,
    name: String,
    files: FilesPower,
    argv: Vec<String>,
    seen: FileIdentity,
}

impl ExeWatch {
    pub(super) fn start(argv: &[String]) -> Option<Self> {
        let exe = env::current_exe().ok()?;
        let (dir, name) = split_file(&exe).ok()?;
        let files = files_for_dir(&dir).ok()?;
        let seen = files.file_identity(&name).ok()?;
        Some(Self {
            exe: exe.to_str()?.to_owned(),
            name,
            files,
            argv: argv.to_vec(),
            seen,
        })
    }

    pub(super) fn reexec_if_replaced(&mut self, err: &mut impl Write) -> io::Result<()> {
        let Ok(now) = self.files.file_identity(&self.name) else {
            return Ok(());
        };
        if now == self.seen {
            return Ok(());
        }
        self.seen = now;
        let failure = exec(&self.exe, &self.argv);
        writeln!(
            err,
            "HOST_REEXEC_FAILED: {} changed and could not be executed: {failure}",
            self.exe
        )
    }
}

fn exec(exe: &str, argv: &[String]) -> String {
    match granted_process(exe, argv) {
        Ok(power) => power.exec(exe, argv).to_string(),
        Err(message) => message,
    }
}

pub(super) fn split_file(path: &Path) -> Result<(PathBuf, String), String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid file path {}", path.display()))?;
    let dir = path
        .parent()
        .ok_or_else(|| format!("path has no parent directory: {}", path.display()))?;
    Ok((dir.to_path_buf(), name.to_owned()))
}

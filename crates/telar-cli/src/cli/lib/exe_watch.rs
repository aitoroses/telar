use super::home::files_for_dir;
use super::host_runner::granted_process;
use super::turn_pool::{NewTurns, unproven_groups};
use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use telar_powers::files::{FileIdentity, FilesPower};

pub(super) trait ExecGate {
    fn park(&mut self) -> bool;
    fn close_conversation(&mut self);
}

pub(super) struct ExeWatch {
    exe: String,
    name: String,
    files: FilesPower,
    argv: Vec<String>,
    seen: FileIdentity,
    reported: Option<FileIdentity>,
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
            reported: None,
        })
    }

    pub(super) fn reexec_if_replaced(
        &mut self,
        err: &mut impl Write,
        gate: &mut impl ExecGate,
    ) -> io::Result<NewTurns> {
        let Ok(now) = self.files.file_identity(&self.name) else {
            return Ok(NewTurns::Start);
        };
        if now == self.seen {
            return Ok(NewTurns::Start);
        }
        if gate.park() {
            return Ok(NewTurns::Hold);
        }
        let unproven = unproven_groups();
        if !unproven.is_empty() {
            if self.reported.replace(now) != Some(now) {
                let exe = &self.exe;
                writeln!(
                    err,
                    "HOST_REEXEC_HELD: {exe} changed; it runs once unproven adapter groups {unproven:?} are gone"
                )?;
            }
            return Ok(NewTurns::Hold);
        }
        self.seen = now;
        gate.close_conversation();
        let failure = exec(&self.exe, &self.argv);
        writeln!(
            err,
            "HOST_REEXEC_FAILED: {} changed and could not be executed: {failure}",
            self.exe
        )
        .map(|()| NewTurns::Start)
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

#[cfg(test)]
#[path = "exe_watch_test.rs"]
mod tests;

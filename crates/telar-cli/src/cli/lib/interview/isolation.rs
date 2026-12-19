use super::super::attach_transcript::Transcript;
use super::super::home::files_for_dir;
use std::path::Path;
use telar_core::protocol::sha256_bytes_hex;
use telar_powers::files::{FilesPower, fresh_nonce};

pub(super) const MAX_HISTORY: u64 = 64 * 1024 * 1024;
pub(super) const RUNNER: &str = "/usr/bin/systemd-run";
pub(super) const INVALID: &str = "expected one readable native transcript for this session";
pub(super) const STORAGE: &str = "cannot establish private interview storage";

pub(super) fn session_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

pub(super) fn safe_path(path: &str, user: &str) -> bool {
    Path::new(path).starts_with(user)
        && path != user
        && !path.split('/').any(|p| matches!(p, "." | ".."))
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
}

const CHECK: &str = r#"
test "$(findmnt -rn -M /home -o FSTYPE)" = tmpfs
test "$(findmnt -rn -M /mnt -o FSTYPE)" = tmpfs
test ! -w /home
test ! -e "$1"
if test -n "${CLAUDE_CONFIG_DIR:-}"; then
  test ! -w "$CLAUDE_CONFIG_DIR"
  test "$CLAUDE_CONFIG_DIR/projects" -ef "$2"
fi
test -w "$2"
test -z "${TELAR_SEAT:-}"
mountpoint -q "$2"
mountpoint -q /tmp
shift 2
exec "$@"
"#;

const PROPERTIES: &[&str] = &[
    "NoNewPrivileges=yes",
    "ProtectSystem=strict",
    "TemporaryFileSystem=/home:ro",
    "TemporaryFileSystem=/mnt:ro",
    "PrivateTmp=yes",
    "PrivateDevices=yes",
    "WorkingDirectory=/tmp",
    "UMask=0077",
    "RuntimeMaxSec=100s",
    "KillMode=control-group",
    "InaccessiblePaths=-/run/user -/media -/opt -/srv -/Users -/root",
    "RestrictSUIDSGID=yes",
    "CapabilityBoundingSet=",
    "ProtectProc=invisible",
];

fn service(id: &str) -> Vec<String> {
    let mut args = vec![format!("--unit=telar-interview-{id}")];
    args.extend(
        [
            "--user",
            "--expand-environment=no",
            "--pipe",
            "--quiet",
            "--wait",
            "--collect",
        ]
        .map(String::from),
    );
    args.extend(PROPERTIES.iter().map(|p| format!("--property={p}")));
    args
}

pub(super) struct Sandbox<'a> {
    pub id: &'a str,
    pub private: &'a str,
    pub destination: &'a str,
    pub read_only: Vec<String>,
    pub env: Vec<String>,
    pub command: Vec<String>,
}

impl Sandbox<'_> {
    pub(super) fn arguments(self) -> Vec<String> {
        let mut args = service(self.id);
        args.extend(
            self.read_only
                .into_iter()
                .map(|p| format!("--property=BindReadOnlyPaths={p}")),
        );
        args.push(format!(
            "--property=BindPaths={}:{}",
            self.private, self.destination
        ));
        args.extend(
            [
                "--",
                "/usr/bin/env",
                "-i",
                "HOME=/tmp",
                "TMPDIR=/tmp",
                "PATH=/usr/bin:/bin",
                "LANG=C.UTF-8",
            ]
            .map(String::from),
        );
        args.extend(self.env);
        args.extend(
            [
                "/bin/sh",
                "-ec",
                CHECK,
                "interview",
                self.private,
                self.destination,
            ]
            .map(String::from),
        );
        args.extend(self.command);
        args
    }
}

pub(super) fn history(root: &str, file: &str) -> Result<Vec<u8>, String> {
    let path = format!("{root}/{file}");
    if Path::new(file).extension().is_some_and(|ext| ext == "db") {
        for suffix in ["-wal", "-journal"] {
            if Transcript::locate(root, &format!("{path}{suffix}")).and_then(|t| t.present())
                != Some(false)
            {
                return Err("wait for a settled conversation database".into());
            }
        }
    }
    Transcript::locate(root, &path)
        .and_then(|t| t.read(MAX_HISTORY))
        .map(|data| data.bytes)
        .filter(|b| !b.is_empty())
        .ok_or_else(|| INVALID.into())
}

type StagedAnswer = (String, Vec<u8>);

pub(super) fn stage(
    store: &FilesPower,
    file: &str,
    before: &[u8],
    ask: impl FnOnce(&str) -> Result<String, String>,
) -> Result<StagedAnswer, String> {
    let nonce = sha256_bytes_hex(&fresh_nonce().map_err(|_error| STORAGE)?);
    let stage = store.ensure_subroot(&nonce).map_err(|_error| STORAGE)?;
    let result = (|| {
        let path = stage.to_str().ok_or(STORAGE)?;
        let files = files_for_dir(&stage)?;
        if let Some(parent) = Path::new(file)
            .parent()
            .and_then(Path::to_str)
            .filter(|p| !p.is_empty())
        {
            files.ensure_subroot(parent).map_err(|_error| STORAGE)?;
        }
        if !files
            .write_new_bytes(file, before)
            .map_err(|_error| STORAGE)?
        {
            return Err(STORAGE.into());
        }
        let answer = ask(path)?;
        let after = history(path, file)?;
        Ok((answer, after))
    })();
    store.remove_dir_all(&nonce).map_err(|_error| STORAGE)?;
    result
}

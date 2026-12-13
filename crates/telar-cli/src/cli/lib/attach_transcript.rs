use super::home::files_for_dir;
use core::str;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use telar_powers::files::{FileIdentity, FilesError, FilesPower};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Selector {
    root: String,
    root_env: String,
    #[serde(flatten)]
    pick: Pick,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Pick {
    Exact {
        relative: String,
    },
    Dated {
        dir: String,
        prefix: String,
        suffix: String,
    },
}

pub(super) struct Lookup {
    files: FilesPower,
    pick: Pick,
}

enum Found {
    Absent,
    One(String),
    Unproven,
}

pub(super) struct Mark {
    rel: String,
    id: FileIdentity,
    prefix: Vec<u8>,
    lines: usize,
}

pub(super) enum Boundary {
    Absent,
    File(Mark),
}

pub(super) enum TranscriptPlan {
    Path(Option<PathBuf>),
    Interval(String, Option<(Lookup, Boundary)>),
}

pub(super) struct AttachEnv<'a> {
    pub profile: Option<&'a Value>,
    pub command: &'a BTreeMap<String, String>,
}

type Exit<'a> = (Option<String>, Option<(&'a str, usize)>);

const STAMP: &str = "0000-00-00T00-00-00";

fn plain(rel: &str) -> bool {
    rel.split('/').all(|c| {
        !c.is_empty() && c != "." && c != ".." && !c.chars().any(|ch| ch.is_control() || ch == '\\')
    })
}

fn stamped(name: &str, prefix: &str, suffix: &str) -> bool {
    let mid = name
        .strip_prefix(prefix)
        .and_then(|r| r.strip_suffix(suffix));
    mid.is_some_and(|m| {
        m.len() == STAMP.len()
            && m.chars()
                .zip(STAMP.chars())
                .all(|(c, t)| if t == '0' { c.is_ascii_digit() } else { c == t })
    })
}

fn digits(names: Vec<String>, len: usize) -> impl Iterator<Item = String> {
    names
        .into_iter()
        .filter(move |n| n.len() == len && n.chars().all(|c| c.is_ascii_digit()))
}

fn lookup(sel: Selector, env: &AttachEnv<'_>) -> Option<Lookup> {
    let Selector {
        root,
        root_env,
        pick,
    } = sel;
    let in_profile = env.profile.and_then(|e| e.get(&root_env)?.as_str());
    let in_command = env.command.get(&root_env).map(String::as_str);
    let rooted = Path::new(&root).is_absolute() && plain(root.trim_start_matches('/'));
    let safe = match &pick {
        Pick::Exact { relative } => plain(relative),
        Pick::Dated {
            dir,
            prefix,
            suffix,
        } => plain(dir) && !suffix.is_empty() && !format!("{prefix}{suffix}").contains('/'),
    };
    let pinned = in_profile == Some(root.as_str()) && in_command == Some(root.as_str());
    let files = (rooted && safe && pinned).then(|| files_for_dir(Path::new(&root)).ok());
    Some(Lookup {
        files: files.flatten()?,
        pick,
    })
}

fn dated(files: &FilesPower, dir: &str, prefix: &str, suffix: &str) -> Result<Found, FilesError> {
    let mut found = Vec::new();
    for y in digits(files.list_subdirs(dir)?, 4) {
        let yd = format!("{dir}/{y}");
        for m in digits(files.list_subdirs(&yd)?, 2) {
            let md = format!("{yd}/{m}");
            for d in digits(files.list_subdirs(&md)?, 2) {
                let dd = format!("{md}/{d}");
                let names = files.list_files(&dd)?.into_iter();
                let hits = names.filter(|n| stamped(n, prefix, suffix));
                found.extend(hits.map(|n| format!("{dd}/{n}")));
            }
        }
    }
    Ok(match (found.pop(), found.is_empty()) {
        (None, _) => Found::Absent,
        (Some(one), true) => Found::One(one),
        (Some(_), false) => Found::Unproven,
    })
}

impl Lookup {
    fn find(&self) -> Found {
        let found = match &self.pick {
            Pick::Exact { relative } => self.files.probe_exists(relative).map(|hit| {
                if hit {
                    Found::One(relative.clone())
                } else {
                    Found::Absent
                }
            }),
            Pick::Dated {
                dir,
                prefix,
                suffix,
            } => dated(&self.files, dir, prefix, suffix),
        };
        found.unwrap_or(Found::Unproven)
    }

    fn boundary(&self) -> Option<Boundary> {
        let rel = match self.find() {
            Found::Absent => return Some(Boundary::Absent),
            Found::One(rel) => rel,
            Found::Unproven => return None,
        };
        let id = self.files.file_identity(&rel).ok()?;
        let prefix = self.files.read_bytes(&rel).ok()?;
        if prefix.last().is_some_and(|b| *b != b'\n') {
            return None;
        }
        let lines = str::from_utf8(&prefix).ok()?.lines().count();
        Some(Boundary::File(Mark {
            rel,
            id,
            prefix,
            lines,
        }))
    }

    fn verified(&self, before: &Boundary) -> Option<(String, usize)> {
        let Found::One(rel) = self.find() else {
            return None;
        };
        let bytes = self.files.read_bytes(&rel).ok()?;
        let lines = match before {
            Boundary::Absent => 0,
            Boundary::File(m) => {
                let id = self.files.file_identity(&rel).ok();
                let kept = m.rel == rel && id == Some(m.id) && bytes.starts_with(&m.prefix);
                kept.then_some(m.lines)?
            }
        };
        String::from_utf8(bytes).ok().map(|text| (text, lines))
    }
}

pub(super) fn physical_cwd(cwd: &str) -> Option<String> {
    let path = Path::new(cwd);
    let Some((dir, name)) = path.parent().zip(path.file_name()) else {
        return path.has_root().then(|| cwd.to_owned());
    };
    let real = files_for_dir(dir).ok()?.real_path(name.to_str()?).ok()?;
    real.to_str().map(ToOwned::to_owned)
}

impl TranscriptPlan {
    pub(super) fn before_launch(reply: &Value, cwd: Option<String>, env: &AttachEnv<'_>) -> Self {
        let Some(raw) = reply.get("selector") else {
            let path = reply.get("path").and_then(Value::as_str);
            return Self::Path(path.map(PathBuf::from));
        };
        let sel = serde_json::from_value::<Selector>(raw.clone()).ok();
        let state = sel.and_then(|s| lookup(s, env)).and_then(|l| {
            let b = l.boundary()?;
            Some((l, b))
        });
        Self::Interval(cwd.unwrap_or_default(), state)
    }

    pub(super) fn after_exit(&self) -> Result<Exit<'_>, String> {
        match self {
            Self::Path(path) => read_path(path.as_deref()).map(|text| (text, None)),
            Self::Interval(cwd, Some((l, before))) => {
                Ok(l.verified(before).map_or((None, None), |(text, lines)| {
                    (Some(text), Some((cwd.as_str(), lines)))
                }))
            }
            Self::Interval(_, None) => Ok((None, None)),
        }
    }
}

fn read_path(path: Option<&Path>) -> Result<Option<String>, String> {
    let Some((dir, name)) = path.and_then(|p| Some((p.parent()?, p.file_name()?.to_str()?))) else {
        return Ok(None);
    };
    match files_for_dir(dir)?.read_to_string(name) {
        Ok(raw) => Ok(Some(raw)),
        Err(FilesError::NotFound { .. }) => Ok(None),
        Err(err) => Err(format!("TRANSCRIPT_ERROR: {err}")),
    }
}

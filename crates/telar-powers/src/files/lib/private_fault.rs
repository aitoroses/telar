use super::FilesError;
use core::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DurablePoint {
    FileSync,
    Persist,
    DirSync,
}

struct ArmedFault {
    id: usize,
    point: DurablePoint,
    path: PathBuf,
}

thread_local! {
    static ARMED: RefCell<Vec<ArmedFault>> = const { RefCell::new(Vec::new()) };
    static NEXT_ID: RefCell<usize> = const { RefCell::new(0) };
}

fn normalize(path: &Path) -> PathBuf {
    let mut cur = path;
    let mut tail = Vec::new();
    while !cur.exists() {
        let Some(name) = cur.file_name() else {
            return path.to_path_buf();
        };
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            return path.to_path_buf();
        };
        cur = parent;
    }
    let mut base = fs::canonicalize(cur).unwrap_or_else(|_| cur.to_path_buf());
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    base
}

pub(in super::super) fn check_durable(point: DurablePoint, path: &Path) -> Result<(), FilesError> {
    let target = normalize(path);
    let blocked =
        ARMED.with_borrow(|armed| armed.iter().any(|f| f.point == point && f.path == target));
    if blocked {
        return Err(FilesError::Io {
            message: format!("injected durable fault at {point:?}"),
        });
    }
    Ok(())
}

#[derive(Debug)]
pub struct DurableFault {
    id: usize,
}

impl DurableFault {
    #[must_use]
    pub fn arm(point: DurablePoint, path: &Path) -> Self {
        let id = NEXT_ID.with_borrow_mut(|next| {
            let id = *next;
            *next = next.wrapping_add(1);
            id
        });
        let target = normalize(path);
        ARMED.with_borrow_mut(|armed| {
            armed.push(ArmedFault {
                id,
                point,
                path: target,
            });
        });
        Self { id }
    }
}

impl Drop for DurableFault {
    fn drop(&mut self) {
        ARMED.with_borrow_mut(|armed| armed.retain(|f| f.id != self.id));
    }
}

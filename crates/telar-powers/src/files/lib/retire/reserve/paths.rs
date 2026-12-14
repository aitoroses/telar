use super::super::census::{Ident, ancestry, open_dir};
use super::super::{Checked, MAX_KEY, MAX_RELATIVE, bounded, open_root, portable};
use super::state::{PathRow, State, fold};
use super::store::{Share, Txn, reach};
use super::{Outcome, Reserve};
use crate::files::RetireError::{Conflict, Deferred, Invalid, Rejected};
use std::ffi::OsStr;
use std::fs::File;
use std::path::Path;
use telar_core::protocol::sha256_bytes_hex;

type Picked<'s> = Vec<(usize, &'s str)>;

#[derive(Debug)]
struct Walk {
    root: Ident,
    mount: u64,
    above: Vec<Ident>,
    chain: Vec<Ident>,
}

pub(super) fn lexical(item: &Reserve) -> Checked<&str> {
    bounded(&item.key, MAX_KEY)?;
    bounded(&item.relative, MAX_RELATIVE)?;
    let root = item
        .out
        .root()
        .to_str()
        .ok_or(Invalid("a root is not text"))?;
    bounded(root, MAX_RELATIVE)?;
    let plain = |part: &str| !part.is_empty() && part != "." && part != "..";
    let normal = root
        .strip_prefix('/')
        .is_some_and(|rest| rest.split('/').all(plain));
    if !normal || !item.relative.split('/').all(portable) {
        return Err(Invalid("a path is not canonical"));
    }
    Ok(root)
}

fn walk(root: &str, relative: &str) -> Checked<Walk> {
    let (mut at, node) = open_root(Path::new(root))?;
    let above = ancestry(&at)?;
    let mut chain = Vec::new();
    for part in relative.split('/') {
        let Some((next, child)) = open_dir(&at, OsStr::new(part), node.mount)? else {
            break;
        };
        chain.push(child.ident);
        at = next;
    }
    let (root, mount) = (node.ident, node.mount);
    Ok(Walk {
        root,
        mount,
        above,
        chain,
    })
}

fn verify(row: &PathRow, expect: &[Ident]) -> Checked<Walk> {
    let seen = walk(&row.root, &row.relative)?;
    if (seen.root, seen.mount) != (row.root_id, row.mount) || !seen.chain.starts_with(expect) {
        return Err(Conflict("an enrolled path changed"));
    }
    Ok(seen)
}

fn lock_name(row: &PathRow) -> String {
    let (root, relative) = fold(&row.root, &row.relative);
    format!(
        "path-{}",
        sha256_bytes_hex(format!("{root}\0{relative}").as_bytes())
    )
}

pub(super) fn enroll(txn: &mut Txn, set: &[Reserve]) -> Checked<()> {
    let mut walks = Vec::new();
    for row in &txn.state.paths {
        walks.push(verify(row, &row.chain)?);
    }
    let mut rows = txn.state.paths.clone();
    for item in set {
        let root = lexical(item)?;
        let same = |row: &PathRow| row.root == root && row.relative == item.relative;
        if txn.state.paths.iter().any(same) {
            continue;
        }
        if rows.iter().any(same) {
            return Err(Invalid("a path repeats"));
        }
        let seen = walk(root, &item.relative)?;
        let (root, relative) = (root.to_owned(), item.relative.clone());
        let (root_id, mount, chain) = (seen.root, seen.mount, seen.chain.clone());
        let lock = Ident(0, 0);
        let generation = 0;
        rows.push(PathRow {
            root,
            relative,
            root_id,
            mount,
            lock,
            generation,
            chain,
        });
        walks.push(seen);
    }
    separate(&rows, &walks, &ancestry(&txn.dir)?)?;
    for row in rows.iter_mut().skip(txn.state.paths.len()) {
        row.lock = txn.lock_file(&lock_name(row))?;
        reach("lock-created")?;
    }
    txn.state.paths = rows;
    Ok(())
}

fn separate(rows: &[PathRow], walks: &[Walk], private: &[Ident]) -> Checked<()> {
    let state = private
        .first()
        .copied()
        .ok_or(Deferred("the state has no ancestry"))?;
    for (i, (a, seen)) in rows.iter().zip(walks).enumerate() {
        let parts = a.relative.split('/').count();
        let leaf = seen.chain.last().filter(|_| seen.chain.len() == parts);
        if seen.above.contains(&state)
            || seen.chain.contains(&state)
            || leaf.is_some_and(|leaf| private.contains(leaf))
        {
            return Err(Rejected("a path overlaps the reservation state"));
        }
        for (j, (b, other)) in rows.iter().zip(walks).enumerate() {
            let (fa, fb) = (fold(&a.root, &a.relative), fold(&b.root, &b.relative));
            let nested = fa.0 == fb.0 && (fa.1 == fb.1 || fb.1.starts_with(&format!("{}/", fa.1)));
            let same_tree = seen.root == other.root && a.root != b.root;
            let reaches = seen.root != other.root
                && (other.above.contains(&seen.root) || other.chain.contains(&seen.root));
            if i != j && (nested || same_tree || reaches) {
                return Err(Rejected("enrolled paths overlap or alias"));
            }
        }
    }
    Ok(())
}

pub(super) fn pick<'s>(state: &State, set: &'s [Reserve]) -> Checked<Picked<'s>> {
    let mut picked = Vec::new();
    for item in set {
        let root = lexical(item)?;
        let folded = fold(root, &item.relative);
        let exact = |row: &PathRow| row.root == root && row.relative == item.relative;
        let Some(index) = state.paths.iter().position(exact) else {
            let alias = state
                .paths
                .iter()
                .any(|row| fold(&row.root, &row.relative) == folded);
            return Err(Rejected(if alias {
                "the path aliases an enrolled path"
            } else {
                "the path is not enrolled"
            }));
        };
        picked.push((index, item.key.as_str()));
    }
    picked.sort_by_key(|(index, _)| {
        state
            .paths
            .get(*index)
            .map(|row| (&row.root, &row.relative))
    });
    if picked.chunk_by(|a, b| a.0 == b.0).any(|run| run.len() > 1) {
        return Err(Invalid("a path repeats"));
    }
    Ok(picked)
}

pub(super) fn admit(txn: &mut Txn, picked: &[usize], share: Share) -> Checked<Vec<File>> {
    let state = &txn.state;
    let touches = |path| state.row(path).is_ok_and(|at| picked.contains(&at));
    if state.pending.iter().flat_map(|p| &p.paths).any(touches) {
        return Err(Deferred("a reserved path has a pending handoff"));
    }
    if share == Share::Exclusive && state.uses.iter().any(|b| touches(&b.path)) {
        return Err(Deferred("a reserved path has outstanding uses"));
    }
    let held = hold(txn, picked, share)?;
    for at in picked {
        let row = txn
            .state
            .paths
            .get_mut(*at)
            .ok_or(Deferred("a row vanished"))?;
        row.chain = verify(row, &row.chain)?.chain;
    }
    Ok(held)
}

pub(super) fn hold(txn: &Txn, rows: &[usize], share: Share) -> Checked<Vec<File>> {
    let mut held = Vec::new();
    for at in rows {
        let row = txn.state.paths.get(*at).ok_or(Deferred("a row vanished"))?;
        held.push(txn.hold(&lock_name(row), row.lock, share)?);
    }
    Ok(held)
}

pub(super) fn settle(row: &mut PathRow, outcome: Outcome) -> Checked<()> {
    match outcome {
        Outcome::Aborted => drop(verify(row, &row.chain)?),
        Outcome::Transferred => {
            let parent = row.parent().len();
            drop(verify(row, row.parent())?);
            row.chain.truncate(parent);
            row.generation = row
                .generation
                .checked_add(1)
                .ok_or(Deferred("generation overflow"))?;
        }
    }
    Ok(())
}

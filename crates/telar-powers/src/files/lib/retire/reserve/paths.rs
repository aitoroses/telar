use super::super::super::remove::dir_names;
use super::super::census::{Ident, Node, ancestry, open_dir};
use super::super::{Checked, MAX_KEY, MAX_RELATIVE, bounded, open_root, portable};
use super::codec::Enc;
use super::state::{MAX_PATHS, PathRow, State, fold};
use super::store::{Share, Txn, reach, read_all};
use super::{Outcome, Reserve};
use crate::files::RetireError::{Conflict, Deferred, Invalid, Io, Rejected};
use crate::files::fresh_nonce;
use rustix::fs::FileType;
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::path::Path;
use telar_core::protocol::sha256_bytes_hex;

const LOCK: &str = "telar.reserve.lock/1";
const MAX_LOCK: u64 = 16_384;
const MAX_SCAN: usize = 65_536;

type Picked<'s> = Vec<(usize, &'s str)>;
type Locks = Checked<Vec<File>>;

#[derive(Debug)]
struct Walk {
    root: Ident,
    mount: u64,
    above: Vec<Ident>,
    chain: Vec<Ident>,
    leaf: Option<OwnedFd>,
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
    let (above, mut chain, mut full) = (ancestry(&at)?, Vec::new(), true);
    for part in relative.split('/') {
        let Some((next, child)) = open_dir(&at, OsStr::new(part), node.mount)? else {
            full = false;
            break;
        };
        chain.push(child.ident);
        at = next;
    }
    let (root, mount, leaf) = (node.ident, node.mount, full.then_some(at));
    Ok(Walk {
        root,
        mount,
        above,
        chain,
        leaf,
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

fn lock_record(nonce: &[u8], row: &PathRow, token: &[u8]) -> Vec<u8> {
    let (root, relative) = fold(&row.root, &row.relative);
    let mut enc = Enc::new(LOCK);
    enc.bytes(nonce)
        .text(&root)
        .text(&relative)
        .bytes(token)
        .seal()
}

fn lock_of(txn: &Txn, row: &mut PathRow, nonce: &[u8]) -> Checked<()> {
    let (file, lock) = txn.lock_file(&lock_name(row))?;
    if txn.state.paths.iter().any(|path| path.lock == lock) {
        return Err(Rejected("a path lock is already enrolled"));
    }
    row.token = fresh_nonce().map_err(|err| Io(err.to_string()))?.to_vec();
    file.set_len(0)?;
    reach("lock-emptied")?;
    file.write_all_at(&lock_record(nonce, row, &row.token), 0)?;
    reach("lock-written")?;
    file.sync_all()?;
    row.lock = lock;
    reach("lock-created")
}

pub(super) fn enroll(txn: &mut Txn, set: &[Reserve], nonce: &[u8]) -> Checked<()> {
    let live = live_rows(&txn.state, &[]);
    let unestablished = live
        .iter()
        .any(|&i| txn.state.paths.get(i).is_none_or(|r| !is_established(r)));
    let mut walks = Vec::new();
    let mut rows = txn.state.paths.clone();
    for (idx, row) in rows.iter_mut().enumerate() {
        let seen = verify(row, &row.chain)?;
        if !unestablished && !live.contains(&idx) {
            row.chain.clone_from(&seen.chain);
        }
        walks.push(seen);
    }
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
        let (lock, token, generation) = (Ident(0, 0), Vec::new(), 0);
        rows.push(PathRow {
            root,
            relative,
            root_id,
            mount,
            lock,
            token,
            generation,
            chain,
        });
        walks.push(seen);
    }
    if rows.len() > MAX_PATHS {
        return Err(Rejected("a reservation record exceeds its bounds"));
    }
    separate(&rows, &walks, &ancestry(&txn.dir)?)?;
    for row in rows.iter_mut().skip(txn.state.paths.len()) {
        lock_of(txn, row, nonce)?;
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

pub(super) fn admit(txn: &mut Txn, picked: &[usize], share: Share, nonce: &[u8]) -> Locks {
    let state = &txn.state;
    let touches = |path| state.row(path).is_ok_and(|at| picked.contains(&at));
    if state.pending.iter().flat_map(|p| &p.paths).any(touches) {
        return Err(Deferred("a reserved path has a pending handoff"));
    }
    if share == Share::Exclusive && state.uses.iter().any(|b| touches(&b.path)) {
        return Err(Deferred("a reserved path has outstanding uses"));
    }
    let held = hold(txn, picked, share, nonce)?;
    let mode = match share {
        Share::Shared => Check::Shared,
        Share::Exclusive => Check::Exclusive,
    };
    establish(&mut txn.state, picked, mode)?;
    Ok(held)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Check {
    Shared,
    Exclusive,
    Guard,
}

fn live_rows(state: &State, exclude: &[usize]) -> BTreeSet<usize> {
    let pending = state.pending.iter().flat_map(|p| &p.paths);
    state
        .uses
        .iter()
        .map(|b| &b.path)
        .chain(pending)
        .filter_map(|p| state.row(p).ok().filter(|at| !exclude.contains(at)))
        .collect()
}

fn is_established(row: &PathRow) -> bool {
    row.chain.len() == row.relative.split('/').count()
}

struct LiveLeaves {
    all: BTreeSet<Ident>,
    missing: BTreeSet<Ident>,
}

pub(super) fn establish(state: &mut State, rows: &[usize], check: Check) -> Checked<()> {
    let prior_live = live_rows(state, &[]);
    let (mut walks, mut target_leaves, mut restored) = (Vec::new(), BTreeSet::new(), Vec::new());
    for &at in rows {
        let row = state.paths.get_mut(at).ok_or(Deferred("a row vanished"))?;
        let keep_unknown = prior_live.contains(&at) && !is_established(row);
        let seen = verify(row, &row.chain)?;
        if keep_unknown {
            restored.push((at, row.chain.clone()));
        }
        row.chain.clone_from(&seen.chain);
        if seen.leaf.is_some() {
            target_leaves.extend(seen.chain.last().copied());
        }
        walks.push(seen);
    }
    state.check()?;
    for (at, prev) in restored {
        if let Some(row) = state.paths.get_mut(at) {
            row.chain = prev;
        }
    }
    if check == Check::Exclusive && walks.iter().any(|w| w.leaf.is_none()) {
        return Err(Deferred("a handoff path is not established"));
    }
    if check != Check::Guard {
        let live = check_live_rows(state, rows, check, &target_leaves)?;
        check_containment(walks, &live)?;
    }
    Ok(())
}

fn check_live_rows(
    state: &State,
    rows: &[usize],
    check: Check,
    target_leaves: &BTreeSet<Ident>,
) -> Checked<LiveLeaves> {
    let (mut all, mut missing) = (BTreeSet::new(), BTreeSet::new());
    let pending_rows: BTreeSet<usize> = state
        .pending
        .iter()
        .flat_map(|p| &p.paths)
        .filter_map(|p| state.row(p).ok())
        .collect();
    for other in live_rows(state, rows) {
        let row = state.paths.get(other).ok_or(Deferred("row vanished"))?;
        if !is_established(row) {
            if check == Check::Exclusive || pending_rows.contains(&other) {
                return Err(Deferred("an active reservation has an unestablished leaf"));
            }
            continue;
        }
        let leaf = row.chain.last().copied().ok_or(Deferred("row vanished"))?;
        all.insert(leaf);
        match verify(row, &row.chain) {
            Ok(seen) => {
                let crosses = seen
                    .above
                    .iter()
                    .chain(&seen.chain)
                    .any(|id| target_leaves.contains(id));
                if crosses {
                    return Err(Deferred("a requested path contains a reserved directory"));
                }
            }
            Err(_) => {
                missing.insert(leaf);
            }
        }
    }
    Ok(LiveLeaves { all, missing })
}

fn check_containment(walks: Vec<Walk>, live: &LiveLeaves) -> Checked<()> {
    for seen in walks {
        let crosses = seen
            .above
            .iter()
            .chain(&seen.chain)
            .any(|id| live.all.contains(id));
        if crosses {
            return Err(Deferred("a requested path lies under a reserved directory"));
        }
        if !live.missing.is_empty()
            && let Some(fd) = seen.leaf
        {
            forbid_inside(fd, seen.mount, &live.missing)?;
        }
    }
    Ok(())
}

fn forbid_inside(root: OwnedFd, mount: u64, missing: &BTreeSet<Ident>) -> Checked<()> {
    let vanished = "an entry vanished during verification";
    let (mut stack, mut seen) = (vec![root], BTreeSet::new());
    while let Some(dir) = stack.pop() {
        for name in dir_names(&dir).map_err(|err| match err {
            Errno::ACCESS | Errno::PERM => Rejected("an entry is inaccessible"),
            other => Io(other.to_string()),
        })? {
            let node = Node::at(&dir, &name)?.ok_or(Conflict(vanished))?;
            if FileType::from_raw_mode(node.mode) != FileType::Directory {
                continue;
            }
            if missing.contains(&node.ident) {
                return Err(Deferred("a requested tree contains a reserved directory"));
            }
            if !seen.insert(node.ident) || seen.len() > MAX_SCAN {
                return Err(Deferred("a requested tree cannot be verified"));
            }
            stack.push(open_dir(&dir, &name, mount)?.ok_or(Conflict(vanished))?.0);
        }
    }
    Ok(())
}

pub(super) fn hold(txn: &Txn, rows: &[usize], share: Share, nonce: &[u8]) -> Locks {
    let mut held = Vec::new();
    for at in rows {
        let row = txn.state.paths.get(*at).ok_or(Deferred("a row vanished"))?;
        let file = txn.hold(&lock_name(row), row.lock, share)?;
        if read_all(&file, MAX_LOCK)? != lock_record(nonce, row, &row.token) {
            return Err(Rejected("a path lock is malformed or replaced"));
        }
        held.push(file);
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

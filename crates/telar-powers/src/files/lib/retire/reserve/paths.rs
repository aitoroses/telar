use super::super::census::{Ident, ancestry, open_dir};
use super::super::{Checked, MAX_KEY, MAX_RELATIVE, bounded, open_root, portable};
use super::codec::{Dec, Enc};
use super::state::{MAX_PATHS, PathRow, State, TOKEN, fold};
use super::store::{Share, Txn, reach, read_all};
use super::{Outcome, Reserve};
use crate::files::RetireError::{Conflict, Deferred, Invalid, Io, Rejected};
use crate::files::fresh_nonce;
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use telar_core::protocol::sha256_bytes_hex;

const LOCK: &str = "telar.reserve.lock/1";
const MAX_LOCK: u64 = 16_384;

type Picked<'s> = Vec<(usize, &'s str)>;
type Locks = Checked<Vec<File>>;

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

fn lock_record(nonce: &[u8], row: &PathRow, token: &[u8]) -> Vec<u8> {
    let (root, relative) = fold(&row.root, &row.relative);
    let mut enc = Enc::new(LOCK);
    enc.bytes(nonce)
        .text(&root)
        .text(&relative)
        .bytes(token)
        .seal()
}

fn lock_token(raw: &[u8], nonce: &[u8], row: &PathRow) -> Checked<Vec<u8>> {
    let mut dec = Dec::open(raw, LOCK)?;
    let (root, relative) = fold(&row.root, &row.relative);
    let owner = (
        dec.bytes(TOKEN)?.to_vec(),
        dec.text(MAX_KEY)?,
        dec.text(MAX_KEY)?,
    );
    let token = dec.bytes(TOKEN)?.to_vec();
    dec.end()?;
    if owner != (nonce.to_vec(), root, relative) || token.len() != TOKEN {
        return Err(Rejected("a path lock belongs elsewhere"));
    }
    Ok(token)
}

fn lock_of(txn: &Txn, row: &mut PathRow, nonce: &[u8]) -> Checked<()> {
    let (file, lock) = txn.lock_file(&lock_name(row))?;
    let raw = read_all(&file, MAX_LOCK)?;
    row.token = if raw.is_empty() {
        let token = fresh_nonce().map_err(|err| Io(err.to_string()))?.to_vec();
        file.write_all_at(&lock_record(nonce, row, &token), 0)?;
        file.sync_all()?;
        token
    } else {
        lock_token(&raw, nonce, row)?
    };
    row.lock = lock;
    reach("lock-created")
}

pub(super) fn enroll(txn: &mut Txn, set: &[Reserve], nonce: &[u8]) -> Checked<()> {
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
    establish(&mut txn.state, picked)?;
    Ok(held)
}

pub(super) fn establish(state: &mut State, rows: &[usize]) -> Checked<()> {
    for at in rows {
        let row = state.paths.get_mut(*at).ok_or(Deferred("a row vanished"))?;
        row.chain = verify(row, &row.chain)?.chain;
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

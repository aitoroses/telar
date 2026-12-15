use super::super::super::remove::dir_names;
use super::super::census::{Ident, Node, open_dir};
use super::super::{Checked, FilesPower, MAX_INSTANCE, MAX_KEY, bounded, open_root};
use super::codec::{Dec, Enc};
use super::state::State;
use super::store::{
    CONTROL, DIR, MAX_CONTROL, MAX_SNAPSHOT, PERMS, SLOTS, Share, before_control_recheck, lock,
    make, open_private, reach, read_all, still, sync_file,
};
use super::{Anchor, Creation, Enrollment, Fresh};
use crate::files::RetireError::{Conflict, Deferred, Invalid, Io, Rejected};
use crate::files::fresh_nonce;
use rustix::fs::{FileType, Mode, fchmod, fsync, mkdirat};
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use telar_core::protocol::sha256_bytes_hex;

pub(super) const ANCHOR_V1: &str = "telar.reserve.anchor/1";
pub(super) const ANCHOR_V2: &str = "telar.reserve.anchor/2";
pub(super) const CREATION_V1: &str = "telar.reserve.creation/1";
const COMMITMENT_DOMAIN: &str = "telar.reserve.enrollment/2";
const CONTROL_V1: &str = "telar.reserve.control/1";
const CONTROL_PREPARED: &str = "telar.reserve.control/2:preparing";
const CONTROL_COMMITTED: &str = "telar.reserve.control/2:committed";
pub(super) const MAX_CREATION_BYTES: usize = 8192;
pub(super) const MAX_ANCHOR_BYTES: usize = 8192;
pub(super) const SEED_LEN: usize = 32;
pub(super) const NONCE_LEN: usize = 64;
const DIGEST_LEN: usize = 64;
const MAX_MAGIC: usize = 64;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RootBinding {
    pub(super) root: String,
    pub(super) ident: Ident,
    pub(super) mount: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ControlPhase {
    Prepared,
    Committed,
}

pub(super) struct ControlRecord {
    pub(super) raw: Vec<u8>,
    pub(super) phase: ControlPhase,
    pub(super) nonce: Vec<u8>,
    pub(super) active: usize,
    pub(super) revision: u64,
    pub(super) digest: String,
    pub(super) files: [Ident; 4],
    pub(super) root_id: Ident,
    pub(super) root_mount: u64,
}

pub(super) struct LockedStore {
    pub(super) base: OwnedFd,
    pub(super) root: RootBinding,
    pub(super) dir: OwnedFd,
    pub(super) dir_node: Node,
    pub(super) control: File,
    pub(super) control_node: Node,
    pub(super) slots: [File; 2],
    pub(super) slot_nodes: [Node; 2],
}

pub(super) fn canonical_root(root: &str) -> Checked<()> {
    bounded(root, MAX_KEY)?;
    let plain = |part: &str| !part.is_empty() && part != "." && part != "..";
    let normal = root
        .strip_prefix('/')
        .is_some_and(|rest| rest.split('/').all(plain));
    if !normal {
        return Err(Invalid("the state root is not canonical"));
    }
    Ok(())
}

pub(super) fn verify_state_root(state: &FilesPower) -> Checked<(OwnedFd, RootBinding)> {
    let root = state
        .root()
        .to_str()
        .ok_or(Invalid("the state root is not text"))?;
    canonical_root(root)?;
    let (base, node) = open_root(state.root())?;
    let binding = RootBinding {
        root: root.to_owned(),
        ident: node.ident,
        mount: node.mount,
    };
    Ok((base, binding))
}

pub(super) fn distinct_idents(root_id: Ident, files: &[Ident; 4]) -> Checked<()> {
    let mut seen = BTreeSet::new();
    seen.insert(root_id);
    for id in files {
        seen.insert(*id);
    }
    if seen.len() != 5 {
        return Err(Rejected("reservation objects share an identity"));
    }
    Ok(())
}

pub(super) fn derive_nonce(creation: &Creation, files: &[Ident; 4]) -> Vec<u8> {
    let mut enc = Enc::new(COMMITMENT_DOMAIN);
    enc.text(&creation.instance)
        .text(&creation.root)
        .ident(creation.root_id)
        .num(creation.root_mount)
        .bytes(&creation.seed);
    for id in files {
        enc.ident(*id);
    }
    sha256_bytes_hex(&enc.seal()).into_bytes()
}

pub(super) fn encode_control(
    phase: ControlPhase,
    anchor: &Anchor,
    active: usize,
    revision: u64,
    digest: &str,
) -> Vec<u8> {
    let magic = match phase {
        ControlPhase::Prepared => CONTROL_PREPARED,
        ControlPhase::Committed => CONTROL_COMMITTED,
    };
    let mut enc = Enc::new(magic);
    enc.bytes(&anchor.nonce)
        .len(active)
        .num(revision)
        .text(digest);
    for id in anchor.files {
        enc.ident(id);
    }
    enc.ident(anchor.root_id).num(anchor.root_mount).seal()
}

pub(super) fn decode_control(raw: Vec<u8>) -> Checked<ControlRecord> {
    let (magic, mut dec) = Dec::open_any(&raw, MAX_MAGIC)?;
    let phase = match magic.as_str() {
        CONTROL_PREPARED => ControlPhase::Prepared,
        CONTROL_COMMITTED => ControlPhase::Committed,
        CONTROL_V1 => {
            return Err(Rejected(
                "legacy v1 reservation state lacks physical root binding",
            ));
        }
        _ => return Err(Rejected("unsupported reservation control version")),
    };
    let nonce = dec.bytes(NONCE_LEN)?.to_vec();
    let (active, revision, digest) = (dec.count(1)?, dec.num()?, dec.text(DIGEST_LEN)?);
    let files = [dec.ident()?, dec.ident()?, dec.ident()?, dec.ident()?];
    let (root_id, root_mount) = (dec.ident()?, dec.num()?);
    dec.end()?;
    if nonce.len() != NONCE_LEN || digest.len() != DIGEST_LEN || revision == 0 {
        return Err(Rejected("a reservation record is malformed"));
    }
    distinct_idents(root_id, &files)?;
    Ok(ControlRecord {
        raw,
        phase,
        nonce,
        active,
        revision,
        digest,
        files,
        root_id,
        root_mount,
    })
}

pub(super) fn validate_active_snapshot(
    slots: &[File; 2],
    active: usize,
    revision: u64,
    digest: &str,
    anchor: &Anchor,
) -> Checked<State> {
    let slot = slots
        .get(active)
        .ok_or(Rejected("a reservation record is malformed"))?;
    let raw = read_all(slot, MAX_SNAPSHOT)?;
    if sha256_bytes_hex(&raw) != digest {
        return Err(Rejected("the active reservation snapshot is stale or torn"));
    }
    State::decode(&raw, anchor, revision)
}

impl LockedStore {
    pub(super) const fn files(&self) -> [Ident; 4] {
        [
            self.dir_node.ident,
            self.control_node.ident,
            self.slot_nodes[0].ident,
            self.slot_nodes[1].ident,
        ]
    }

    pub(super) fn recheck(&self, state: &FilesPower, expected_control: &[u8]) -> Checked<()> {
        let (_fresh_base, seen) = verify_state_root(state)?;
        if seen != self.root {
            return Err(Conflict("the physical state root changed"));
        }
        if Node::at(&self.base, OsStr::new(DIR))? != Some(self.dir_node)
            || Node::of(&self.dir)? != self.dir_node
        {
            return Err(Rejected("the reservation state was replaced"));
        }
        still(&self.dir, CONTROL, &self.control)?;
        still(&self.dir, SLOTS[0], &self.slots[0])?;
        still(&self.dir, SLOTS[1], &self.slots[1])?;
        before_control_recheck(&self.control);
        if read_all(&self.control, MAX_CONTROL)? != expected_control {
            return Err(Conflict("the control record changed under lock"));
        }
        Ok(())
    }

    pub(super) fn validate_committed(
        &self,
        anchor: &Anchor,
        rec: &ControlRecord,
    ) -> Checked<State> {
        if rec.nonce != anchor.nonce {
            return Err(Rejected(
                "the reservation state belongs to another enrollment",
            ));
        }
        if rec.files != anchor.files
            || rec.root_id != anchor.root_id
            || rec.root_mount != anchor.root_mount
        {
            return Err(Rejected("the reservation state does not match its binding"));
        }
        validate_active_snapshot(&self.slots, rec.active, rec.revision, &rec.digest, anchor)
    }

    fn sync_all(&self) -> Checked<()> {
        sync_file(&self.slots[0], "sync-slot-0")?;
        sync_file(&self.slots[1], "sync-slot-1")?;
        sync_file(&self.control, "sync-control")?;
        fsync(&self.dir)?;
        fsync(&self.base)?;
        Ok(())
    }

    fn publish_committed(&self, state: &FilesPower, anchor: &Anchor, digest: &str) -> Checked<()> {
        let committed = encode_control(ControlPhase::Committed, anchor, 0, 1, digest);
        self.control.write_all_at(&committed, 0)?;
        reach("committed-written")?;
        sync_file(&self.control, "committed-sync")?;
        reach("committed-synced")?;
        fsync(&self.dir)?;
        reach("committed-dir-synced")?;
        fsync(&self.base)?;
        reach("committed-parent-synced")?;
        self.recheck(state, &committed)
    }
}

pub(super) fn verify_creation_binding(
    creation: &Creation,
    expected_instance: &str,
    root: &RootBinding,
) -> Checked<()> {
    if creation.instance != expected_instance {
        return Err(Conflict(
            "the creation identity belongs to another instance",
        ));
    }
    if creation.root != root.root {
        return Err(Conflict("the state grant is not the creation's"));
    }
    if creation.root_id != root.ident || creation.root_mount != root.mount {
        return Err(Conflict("the physical state root changed"));
    }
    Ok(())
}

pub(super) fn verify_reopen_inputs(
    state: &FilesPower,
    expected_instance: &str,
    expected_creation: &Creation,
    anchor: &Anchor,
) -> Checked<()> {
    bounded(expected_instance, MAX_INSTANCE)?;
    let (_base, root) = verify_state_root(state)?;
    verify_creation_binding(expected_creation, expected_instance, &root)?;
    if anchor.instance != expected_instance {
        return Err(Conflict("the anchor belongs to another instance"));
    }
    if anchor.root != root.root {
        return Err(Conflict("the state grant is not the anchor's"));
    }
    if anchor.root_id != root.ident || anchor.root_mount != root.mount {
        return Err(Conflict("the physical state root changed"));
    }
    if derive_nonce(expected_creation, &anchor.files) != anchor.nonce {
        return Err(Conflict("the anchor does not match the creation identity"));
    }
    Ok(())
}

pub(super) fn prepare_fresh(state: &FilesPower, expected_instance: &str) -> Checked<Fresh> {
    bounded(expected_instance, MAX_INSTANCE)?;
    let (base, root) = verify_state_root(state)?;
    if Node::at(&base, OsStr::new(DIR))?.is_some() {
        return Err(Rejected("the reservation state already exists"));
    }
    let seed = fresh_nonce().map_err(|err| Io(err.to_string()))?.to_vec();
    let creation = Creation {
        instance: expected_instance.to_owned(),
        root: root.root,
        root_id: root.ident,
        root_mount: root.mount,
        seed,
    };
    Ok(Fresh { creation })
}

pub(super) fn enroll_store<F>(
    state: &FilesPower,
    expected_instance: &str,
    mode: Enrollment<'_, F>,
) -> Checked<Anchor>
where
    F: FnOnce(&[u8]) -> Checked<Vec<u8>>,
{
    bounded(expected_instance, MAX_INSTANCE)?;
    match mode {
        Enrollment::Start { fresh, confirm } => {
            start_enroll(state, expected_instance, fresh, confirm)
        }
        Enrollment::Resume(creation) => {
            let (base, root) = verify_state_root(state)?;
            verify_creation_binding(creation, expected_instance, &root)?;
            resume_existing(state, base, root, creation)
        }
    }
}

fn start_enroll<F>(
    state: &FilesPower,
    expected_instance: &str,
    fresh: Fresh,
    confirm: F,
) -> Checked<Anchor>
where
    F: FnOnce(&[u8]) -> Checked<Vec<u8>>,
{
    let Fresh { creation } = fresh;
    let (_base, root) = verify_state_root(state)?;
    verify_creation_binding(&creation, expected_instance, &root)?;
    let ticket = creation.to_bytes();
    let readback = confirm(&ticket)?;
    if readback != ticket {
        return Err(Conflict(
            "creation confirmation did not match the prepared ticket",
        ));
    }
    reach("creation-confirmed")?;
    let (base, root) = verify_state_root(state)?;
    verify_creation_binding(&creation, expected_instance, &root)?;
    match mkdirat(&base, DIR, Mode::RWXU) {
        Ok(()) => initialize_fresh(state, base, root, &creation),
        Err(Errno::EXIST) => resume_existing(state, base, root, &creation),
        Err(other) => Err(other.into()),
    }
}

fn initialize_fresh(
    state: &FilesPower,
    base: OwnedFd,
    root: RootBinding,
    creation: &Creation,
) -> Checked<Anchor> {
    reach("mkdir-created")?;
    let (dir, _) = open_dir(&base, OsStr::new(DIR), root.mount)?.ok_or(Deferred(DIR))?;
    fchmod(&dir, Mode::RWXU)?;
    reach("dir-chmod")?;
    let dir_node = Node::of(&dir)?.admit(root.mount, FileType::Directory)?;
    if dir_node.mode & PERMS != 0o700 || Node::at(&base, OsStr::new(DIR))? != Some(dir_node) {
        return Err(Rejected("the reservation state was replaced"));
    }
    let store = create_fresh_files(base, root, dir, dir_node)?;
    let nonce = derive_nonce(creation, &store.files());
    let anchor = Anchor::from_parts(creation, store.files(), nonce);
    let digest = write_prepared(state, &store, &anchor)?;
    store.publish_committed(state, &anchor, &digest)?;
    Ok(anchor)
}

fn create_fresh_files(
    base: OwnedFd,
    root: RootBinding,
    dir: OwnedFd,
    dir_node: Node,
) -> Checked<LockedStore> {
    let control = make_fresh(&dir, CONTROL)?;
    reach("control-created")?;
    lock(&control, Share::Exclusive)?;
    still(&dir, CONTROL, &control)?;
    let slot0 = make_fresh(&dir, SLOTS[0])?;
    reach("slot-0-created")?;
    let slot1 = make_fresh(&dir, SLOTS[1])?;
    reach("slot-1-created")?;
    let control_node = check_fresh_file(&dir, CONTROL, &control, root.mount)?;
    let slot0_node = check_fresh_file(&dir, SLOTS[0], &slot0, root.mount)?;
    let slot1_node = check_fresh_file(&dir, SLOTS[1], &slot1, root.mount)?;
    exact_initial_entries(&dir)?;
    let files = [
        dir_node.ident,
        control_node.ident,
        slot0_node.ident,
        slot1_node.ident,
    ];
    distinct_idents(root.ident, &files)?;
    Ok(LockedStore {
        base,
        root,
        dir,
        dir_node,
        control,
        control_node,
        slots: [slot0, slot1],
        slot_nodes: [slot0_node, slot1_node],
    })
}

fn make_fresh(dir: &OwnedFd, name: &str) -> Checked<File> {
    make(dir, name).map_err(|err| match err {
        Errno::EXIST => Rejected("a reservation file already exists"),
        other => other.into(),
    })
}

fn check_fresh_file(dir: &OwnedFd, name: &str, file: &File, mount: u64) -> Checked<Node> {
    let node = Node::of(file)?.admit(mount, FileType::RegularFile)?;
    if node.mode & PERMS != 0o600 || node.links != 1 || node.size != 0 {
        return Err(Rejected("a reservation file is not private"));
    }
    if Node::at(dir, OsStr::new(name))? != Some(node) {
        return Err(Rejected("a reservation file was replaced"));
    }
    Ok(node)
}

fn write_prepared(state: &FilesPower, store: &LockedStore, anchor: &Anchor) -> Checked<String> {
    let raw = State::default().encode(anchor, 1);
    store.slots[0].write_all_at(&raw, 0)?;
    reach("init-slot-written")?;
    sync_file(&store.slots[0], "init-slot-0-sync")?;
    reach("init-slot-synced")?;
    sync_file(&store.slots[1], "init-slot-1-sync")?;
    reach("init-slot-1-synced")?;
    if read_all(&store.slots[0], MAX_SNAPSHOT)? != raw
        || !read_all(&store.slots[1], MAX_SNAPSHOT)?.is_empty()
    {
        return Err(Io("the initial snapshot did not read back".to_owned()));
    }
    let digest = sha256_bytes_hex(&raw);
    let prepared = encode_control(ControlPhase::Prepared, anchor, 0, 1, &digest);
    store.control.write_all_at(&prepared, 0)?;
    reach("prepared-written")?;
    sync_file(&store.control, "prepared-sync")?;
    reach("prepared-synced")?;
    fsync(&store.dir)?;
    reach("prepared-dir-synced")?;
    fsync(&store.base)?;
    reach("prepared-parent-synced")?;
    verify_prepared_readback(state, store, &prepared, &raw)?;
    Ok(digest)
}

fn verify_prepared_readback(
    state: &FilesPower,
    store: &LockedStore,
    prepared: &[u8],
    init_raw: &[u8],
) -> Checked<()> {
    if read_all(&store.slots[0], MAX_SNAPSHOT)? != init_raw
        || !read_all(&store.slots[1], MAX_SNAPSHOT)?.is_empty()
    {
        return Err(Io(
            "the prepared reservation state did not read back".to_owned()
        ));
    }
    exact_initial_entries(&store.dir)?;
    store.recheck(state, prepared)
}

fn resume_existing(
    state: &FilesPower,
    base: OwnedFd,
    root: RootBinding,
    creation: &Creation,
) -> Checked<Anchor> {
    let Some((dir, dir_node)) = open_dir(&base, OsStr::new(DIR), root.mount)? else {
        return Err(Deferred("the reservation state was not created"));
    };
    if dir_node.mode & PERMS != 0o700 {
        return Err(Rejected("the reservation state is not private"));
    }
    if Node::at(&dir, OsStr::new(CONTROL))?.is_none() {
        check_unproved_entries(&dir, root.mount)?;
        return Err(Deferred(
            "the reservation creation is incomplete and unproved",
        ));
    }
    let (control, control_node) = open_private_node(&dir, CONTROL, root.mount)?;
    lock(&control, Share::Exclusive)?;
    still(&dir, CONTROL, &control)?;
    let raw = read_all(&control, MAX_CONTROL)?;
    if raw.is_empty() {
        check_unproved_entries(&dir, root.mount)?;
        return Err(Deferred(
            "the reservation creation is incomplete and unproved",
        ));
    }
    let rec = decode_control(raw)?;
    let (slot0, slot0_node) = open_private_node(&dir, SLOTS[0], root.mount)?;
    let (slot1, slot1_node) = open_private_node(&dir, SLOTS[1], root.mount)?;
    let store = LockedStore {
        base,
        root,
        dir,
        dir_node,
        control,
        control_node,
        slots: [slot0, slot1],
        slot_nodes: [slot0_node, slot1_node],
    };
    finish_existing(state, &store, creation, &rec)
}

fn finish_existing(
    state: &FilesPower,
    store: &LockedStore,
    creation: &Creation,
    rec: &ControlRecord,
) -> Checked<Anchor> {
    distinct_idents(store.root.ident, &store.files())?;
    if rec.files != store.files()
        || rec.root_id != store.root.ident
        || rec.root_mount != store.root.mount
    {
        return Err(Rejected("the reservation state does not match its binding"));
    }
    let expected_nonce = derive_nonce(creation, &store.files());
    if rec.nonce != expected_nonce {
        return Err(Conflict(
            "the reservation state belongs to another creation",
        ));
    }
    let anchor = Anchor::from_parts(creation, store.files(), expected_nonce);
    match rec.phase {
        ControlPhase::Prepared => complete_prepared(state, store, &anchor, rec)?,
        ControlPhase::Committed => recover_committed(state, store, &anchor, rec)?,
    }
    Ok(anchor)
}

fn complete_prepared(
    state: &FilesPower,
    store: &LockedStore,
    anchor: &Anchor,
    rec: &ControlRecord,
) -> Checked<()> {
    exact_initial_entries(&store.dir)?;
    if rec.active != 0 || rec.revision != 1 {
        return Err(Rejected(
            "prepared reservation control has invalid revision or slot",
        ));
    }
    if !read_all(&store.slots[1], MAX_SNAPSHOT)?.is_empty() {
        return Err(Rejected("prepared reservation inactive slot is not empty"));
    }
    let expected_init = State::default().encode(anchor, 1);
    let raw = read_all(&store.slots[0], MAX_SNAPSHOT)?;
    if raw != expected_init || sha256_bytes_hex(&raw) != rec.digest {
        return Err(Rejected(
            "prepared reservation initial snapshot is invalid or torn",
        ));
    }
    if State::decode(&raw, anchor, 1)? != State::default() {
        return Err(Rejected(
            "prepared reservation initial snapshot is invalid or torn",
        ));
    }
    store.sync_all()?;
    verify_prepared_readback(state, store, &rec.raw, &expected_init)?;
    store.publish_committed(state, anchor, &rec.digest)
}

fn recover_committed(
    state: &FilesPower,
    store: &LockedStore,
    anchor: &Anchor,
    rec: &ControlRecord,
) -> Checked<()> {
    let _state = store.validate_committed(anchor, rec)?;
    if rec.revision > 1 {
        let raw = State::default().encode(anchor, 1);
        let digest = sha256_bytes_hex(&raw);
        store.slots[0].set_len(0)?;
        store.slots[0].write_all_at(&raw, 0)?;
        store.publish_committed(state, anchor, &digest)?;
    }
    if let Some(slot) = store.slots.get(rec.active) {
        sync_file(slot, "recover-slot-sync")?;
    }
    sync_file(&store.control, "recover-control-sync")?;
    fsync(&store.dir)?;
    fsync(&store.base)?;
    store.recheck(state, &rec.raw)
}

fn open_private_node(dir: &OwnedFd, name: &str, mount: u64) -> Checked<(File, Node)> {
    let (file, _) = open_private(dir, name, mount)?;
    let node = Node::of(&file)?;
    Ok((file, node))
}

fn exact_initial_entries(dir: &OwnedFd) -> Checked<()> {
    let mut names = dir_names(dir)?;
    names.sort();
    let expected = [
        OsString::from(CONTROL),
        OsString::from(SLOTS[0]),
        OsString::from(SLOTS[1]),
    ];
    if names != expected {
        return Err(Rejected(
            "prepared reservation state has unexpected entries",
        ));
    }
    Ok(())
}

fn check_unproved_entries(dir: &OwnedFd, mount: u64) -> Checked<()> {
    let names = dir_names(dir)?;
    for name in names {
        let Some(text) = name.to_str() else {
            return Err(Rejected(
                "the reservation state contains unexpected entries",
            ));
        };
        if text != CONTROL && text != SLOTS[0] && text != SLOTS[1] {
            return Err(Rejected(
                "the reservation state contains unexpected entries",
            ));
        }
        drop(open_private(dir, text, mount)?);
    }
    Ok(())
}

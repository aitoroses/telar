use super::super::config::{
    HostConfig, ProfileConfig, RoleSeatingConfig, SeatingConfig, SeatingMode, SharedCacheConfig,
};
use super::super::disposable_caches::DisposableCache;
use super::super::files_bridge::world_roots_for;
use super::super::home::{InstallationHome, files_for_dir};
use super::super::turn_pool::TurnPool;
use super::writer::{ControlledSources, WriterBinding, WriterDomain, WriterPin};
use super::{ContinuityToken, DeferReason, DenyReason, ObservedConsumers, PolicyOutcome};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use telar_core::case::Engine;
use telar_core::protocol::{ExactJson, RosterSpec, is_valid_instance_name, sha256_bytes_hex};
use telar_core::world::ManualClock;
use telar_powers::files::{FileIdentity, FilesError, FilesPower, OpenExclusion};
use telar_std::host::{GRANTED_ROOTS_DIR, WorldRoots};
use telar_store::sqlite::SqliteTrailStore;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in super::super) struct InstallationProvenance {
    pub instance: String,
    pub state_root: PathBuf,
    pub state_ident: (u64, u64),
    pub share_root: PathBuf,
    pub share_ident: (u64, u64),
    pub config_root: PathBuf,
    pub config_ident: (u64, u64),
    pub checkout_root: PathBuf,
    pub checkout_ident: (u64, u64),
    pub trail_path: PathBuf,
    pub trail_ident: (u64, u64),
    pub trail_seq: u64,
    pub trail_digest: String,
    pub granted_root: PathBuf,
    pub granted_ident: Option<(u64, u64)>,
    pub generation: String,
}

#[derive(Clone)]
pub(in super::super) struct CheckedInstallation<'a> {
    home: &'a InstallationHome,
    config: &'a HostConfig,
    engine: &'a Engine<SqliteTrailStore, ManualClock>,
    pool: &'a TurnPool,
    writers: &'a dyn WriterDomain,
    roots: WorldRoots,
    provenance: InstallationProvenance,
    trail_provenance_protected: bool,
}

impl<'a> CheckedInstallation<'a> {
    pub(in super::super) fn new(
        home: &'a InstallationHome,
        config: &'a HostConfig,
        engine: &'a Engine<SqliteTrailStore, ManualClock>,
        pool: &'a TurnPool,
        writers: &'a dyn WriterDomain,
    ) -> Result<Self, PolicyOutcome> {
        let (roots, provenance) = validate_provenance(home, config, engine, pool, None)?;
        let trail_provenance_protected = engine.store().is_provenance_protected();
        Ok(Self {
            home,
            config,
            engine,
            pool,
            writers,
            roots,
            provenance,
            trail_provenance_protected,
        })
    }

    pub(in super::super) const fn home(&self) -> &'a InstallationHome {
        self.home
    }

    pub(in super::super) fn instance(&self) -> &str {
        &self.provenance.instance
    }

    pub(in super::super) const fn roster(&self) -> &RosterSpec {
        self.config.spec.roster()
    }

    pub(in super::super) const fn seating(&self) -> &SeatingConfig {
        &self.config.seating
    }

    pub(in super::super) const fn shared_caches(&self) -> &BTreeMap<String, SharedCacheConfig> {
        &self.config.shared_caches
    }

    pub(in super::super) fn declarations(&self) -> &[DisposableCache] {
        &self.config.disposable_caches
    }

    pub(in super::super) const fn roots(&self) -> &WorldRoots {
        &self.roots
    }

    pub(in super::super) const fn engine(&self) -> &'a Engine<SqliteTrailStore, ManualClock> {
        self.engine
    }

    pub(in super::super) const fn pool(&self) -> &'a TurnPool {
        self.pool
    }

    pub(in super::super) const fn provenance(&self) -> &InstallationProvenance {
        &self.provenance
    }

    pub(super) fn try_pin_writers(&self) -> Result<Box<dyn WriterPin + 'a>, PolicyOutcome> {
        if self.provenance.instance.is_empty() && !self.trail_provenance_protected {
            return Err(PolicyOutcome::Deferred(DeferReason::WriterUnavailable(
                String::from("installation trail was opened without replacement exclusion"),
            )));
        }
        let binding = self.writers.binding().map_err(PolicyOutcome::Deferred)?;
        if !binding_matches_provenance(&binding, &self.provenance) {
            return Err(PolicyOutcome::Deferred(DeferReason::WriterUnavailable(
                String::from("writer domain is not bound to checked installation sources"),
            )));
        }
        self.writers.try_pin().map_err(PolicyOutcome::Deferred)
    }

    pub(super) fn verify_controlled_sources(
        &self,
        live: &ControlledSources<'_>,
    ) -> Result<(), PolicyOutcome> {
        self.writers
            .verify_sources(live)
            .map_err(PolicyOutcome::Deferred)
    }

    pub(super) fn on_reservation_commit(&self, new_rev: u64) {
        self.writers.on_reservation_commit(new_rev);
    }

    pub(super) fn continuity_epoch(&self) -> Option<(String, u64)> {
        self.writers.continuity_epoch()
    }

    pub(super) fn note_identity_loss(&self, attempt: &str, gkey: &str) {
        self.writers.note_identity_loss(attempt, gkey);
    }

    pub(super) fn is_identity_lost(&self, attempt: &str, gkey: &str) -> bool {
        self.writers.is_identity_lost(attempt, gkey)
    }

    pub(super) fn continuity_token(&self) -> Option<ContinuityToken> {
        self.writers
            .continuity_epoch()
            .map(|(domain_id, identity_epoch)| ContinuityToken {
                domain_id,
                identity_epoch,
            })
    }

    pub(super) fn identity_epoch(&self) -> u64 {
        self.writers.continuity_epoch().map_or(0, |(_, ep)| ep)
    }

    pub(super) fn recheck_provenance(&self) -> Result<InstallationProvenance, PolicyOutcome> {
        self.recheck_provenance_with(None)
    }

    pub(super) fn recheck_provenance_under(
        &self,
        exclusion: &dyn OpenExclusion,
    ) -> Result<InstallationProvenance, PolicyOutcome> {
        self.recheck_provenance_with(Some(exclusion))
    }

    fn recheck_provenance_with(
        &self,
        exclusion: Option<&dyn OpenExclusion>,
    ) -> Result<InstallationProvenance, PolicyOutcome> {
        let (_, current) =
            validate_provenance(self.home, self.config, self.engine, self.pool, exclusion)?;
        if current.trail_seq != self.provenance.trail_seq {
            return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                format!(
                    "trail sequence moved from {} to {} under policy protection",
                    self.provenance.trail_seq, current.trail_seq
                ),
            )));
        }
        if current != self.provenance {
            return Err(mismatch(String::from(
                "installation provenance changed under policy protection",
            )));
        }
        Ok(current)
    }

    pub(super) fn recheck(&self) -> Result<(), PolicyOutcome> {
        self.recheck_provenance().map(drop)
    }

    pub(super) fn verify_observer(
        &self,
        consumers: &ObservedConsumers,
    ) -> Result<(), PolicyOutcome> {
        let Some(bound) = &consumers.provenance else {
            return Err(mismatch(String::from(
                "observer snapshot is missing checked installation provenance",
            )));
        };
        if bound != &self.provenance {
            return Err(mismatch(format!(
                "observer snapshot provenance for {:?} ({}) does not match checked installation {:?} ({})",
                bound.instance,
                bound.state_root.display(),
                self.provenance.instance,
                self.provenance.state_root.display(),
            )));
        }
        Ok(())
    }
}

fn validate_provenance(
    home: &InstallationHome,
    config: &HostConfig,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    pool: &TurnPool,
    exclusion: Option<&dyn OpenExclusion>,
) -> Result<(WorldRoots, InstallationProvenance), PolicyOutcome> {
    if !is_valid_instance_name(&home.name) || config.name != home.name {
        return Err(mismatch(format!(
            "config instance {:?} does not match home instance {:?}",
            config.name, home.name
        )));
    }
    let state_power = home.state_files().map_err(mismatch)?;
    let share_power = home.share_files().map_err(mismatch)?;
    let dirs = read_home_dirs(&state_power, &share_power, home, config)?;
    verify_host_meta(home, &dirs.3.0, dirs.3.1)?;
    let trail = verify_trail(&share_power, engine, config, exclusion)?;
    verify_pool_binding(
        pool,
        &home.name,
        [
            (dirs.0.0.as_path(), dirs.0.1),
            (dirs.1.0.as_path(), dirs.1.1),
            (dirs.2.0.as_path(), dirs.2.1),
        ],
    )?;
    let roots = world_roots_for(config, home);
    let granted = verify_granted_root(&state_power, &roots.granted)?;
    let subroots = verify_declared_subroots(&state_power, config)?;
    let provenance = build_provenance(&home.name, config, dirs, trail, (granted, &subroots));
    Ok((roots, provenance))
}

type HomeDirIdent = (PathBuf, FileIdentity);
type HomeDirs = (HomeDirIdent, HomeDirIdent, HomeDirIdent, HomeDirIdent);

fn read_home_dirs(
    state_power: &FilesPower,
    share_power: &FilesPower,
    home: &InstallationHome,
    config: &HostConfig,
) -> Result<HomeDirs, PolicyOutcome> {
    let config_power = files_for_dir(&home.config_dir).map_err(mismatch)?;
    let checkout_power = files_for_dir(&config.checkout_dir).map_err(mismatch)?;
    Ok((
        dir_identity(state_power, "state")?,
        dir_identity(share_power, "share")?,
        dir_identity(&config_power, "config")?,
        dir_identity(&checkout_power, "checkout")?,
    ))
}

fn build_provenance(
    instance: &str,
    config: &HostConfig,
    ((sr, si), (shr, shi), (cr, ci), (chr, chi)): HomeDirs,
    (trail_path, trail_id, trail_seq, trail_digest): TrailInfo,
    ((granted_root, granted_ident), subroots): (GrantedRootInfo, &[SubrootIdent]),
) -> InstallationProvenance {
    let generation = compute_generation(
        instance,
        config,
        ([si, shi, ci, chi, trail_id], trail_seq),
        (granted_ident, subroots),
    );
    InstallationProvenance {
        instance: instance.to_owned(),
        state_root: sr,
        state_ident: si.parts(),
        share_root: shr,
        share_ident: shi.parts(),
        config_root: cr,
        config_ident: ci.parts(),
        checkout_root: chr,
        checkout_ident: chi.parts(),
        trail_path,
        trail_ident: trail_id.parts(),
        trail_seq,
        trail_digest,
        granted_root,
        granted_ident,
        generation,
    }
}

fn binding_matches_provenance(b: &WriterBinding, p: &InstallationProvenance) -> bool {
    !b.domain_id.is_empty()
        && b.instance == p.instance
        && b.state_root == p.state_root
        && b.state_ident == p.state_ident
        && b.share_root == p.share_root
        && b.share_ident == p.share_ident
        && b.config_root == p.config_root
        && b.config_ident == p.config_ident
        && b.checkout_root == p.checkout_root
        && b.checkout_ident == p.checkout_ident
        && b.trail_path == p.trail_path
        && b.trail_ident == p.trail_ident
}

fn verify_pool_binding(
    pool: &TurnPool,
    instance: &str,
    roots: [(&Path, FileIdentity); 3],
) -> Result<(), PolicyOutcome> {
    if !pool.matches_home(instance, roots) {
        return Err(mismatch(format!(
            "turn pool is not bound to checked installation {instance:?} ({})",
            roots[0].0.display()
        )));
    }
    Ok(())
}

fn dir_identity(power: &FilesPower, label: &str) -> Result<(PathBuf, FileIdentity), PolicyOutcome> {
    let real = power
        .real_path("")
        .map_err(|e| mismatch(format!("{label} root unavailable: {e}")))?;
    let ident = power
        .file_identity("")
        .map_err(|e| mismatch(format!("{label} root identity unavailable: {e}")))?;
    Ok((real, ident))
}

fn verify_host_meta(
    home: &InstallationHome,
    checkout_root: &Path,
    checkout_id: FileIdentity,
) -> Result<(), PolicyOutcome> {
    let Some(meta) = home.read_host_meta().map_err(mismatch)? else {
        return Err(mismatch(format!(
            "host registration metadata missing for installation {:?}",
            home.name
        )));
    };
    if let Some(name) = &meta.name
        && name != &home.name
    {
        return Err(mismatch(format!(
            "host metadata instance {name:?} does not match {:?}",
            home.name
        )));
    }
    let meta_power = files_for_dir(&meta.config_dir).map_err(mismatch)?;
    let (meta_root, meta_id) = dir_identity(&meta_power, "registered checkout")?;
    if meta_root != checkout_root || meta_id != checkout_id {
        return Err(mismatch(format!(
            "host metadata checkout {} does not match loaded config checkout {}",
            meta_root.display(),
            checkout_root.display()
        )));
    }
    Ok(())
}

type TrailInfo = (PathBuf, FileIdentity, u64, String);

fn verify_trail(
    share_power: &FilesPower,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    config: &HostConfig,
    exclusion: Option<&dyn OpenExclusion>,
) -> Result<TrailInfo, PolicyOutcome> {
    let Some((opened_path, opened_id)) = engine.store().file_provenance() else {
        return Err(mismatch(String::from(
            "opened trail has no physical file provenance",
        )));
    };
    let expected_path = share_power
        .real_path("trail.sqlite")
        .map_err(|e| mismatch(format!("installation trail unavailable: {e}")))?;
    let expected_id = share_power
        .file_identity("trail.sqlite")
        .map_err(|e| mismatch(format!("installation trail identity unavailable: {e}")))?;
    if opened_path != expected_path || opened_id != expected_id {
        return Err(mismatch(format!(
            "opened trail {} does not match installation trail {}",
            opened_path.display(),
            expected_path.display()
        )));
    }
    if engine.cases_spec().name() != config.spec.cases().name()
        || engine.cases_spec().cases_hash() != config.spec.cases().cases_hash()
    {
        return Err(mismatch(String::from(
            "opened trail specification disagrees with loaded host config",
        )));
    }
    let (durable_seq, durable_digest) =
        read_live_durable_head(share_power, &expected_path, expected_id, exclusion)?;
    let (engine_seq, engine_digest) = engine
        .store()
        .durable_head_digest()
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e.to_string())))?;
    let applied_seq = engine.last_seq();
    if durable_seq != applied_seq {
        return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
            format!("trail engine seq {applied_seq} is behind durable head {durable_seq}"),
        )));
    }
    if engine_seq != applied_seq || engine_digest != durable_digest {
        return Err(mismatch(String::from(
            "opened trail durable facts disagree with live installation trail",
        )));
    }
    Ok((expected_path, expected_id, applied_seq, durable_digest))
}

fn read_live_durable_head(
    share_power: &FilesPower,
    expected_path: &Path,
    expected_id: FileIdentity,
    exclusion: Option<&dyn OpenExclusion>,
) -> Result<(u64, String), PolicyOutcome> {
    let opened = exclusion.map_or_else(
        || share_power.open_existing_sqlite("trail.sqlite"),
        |ex| share_power.open_existing_sqlite_under_exclusion("trail.sqlite", ex),
    );
    let live_db = opened.map_err(|e| match e {
        FilesError::SymlinkRejected { .. } | FilesError::PathEscape { .. } => {
            mismatch(format!("installation trail containment failed: {e}"))
        }
        other @ (FilesError::InvalidRoot { .. }
        | FilesError::NotFound { .. }
        | FilesError::Io { .. }
        | FilesError::Sqlite { .. }) => PolicyOutcome::Deferred(DeferReason::Io(other.to_string())),
    })?;
    if live_db.opened_file() != Some((expected_path, expected_id)) {
        return Err(mismatch(format!(
            "live trail handle does not match installation trail {}",
            expected_path.display()
        )));
    }
    let live_store = SqliteTrailStore::open_existing_granted(live_db)
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e.to_string())))?;
    live_store
        .durable_head_digest()
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e.to_string())))
}

type GrantedRootInfo = (PathBuf, Option<(u64, u64)>);
type SubrootIdent = (String, (u64, u64));

fn verify_granted_root(
    state_power: &FilesPower,
    granted: &Path,
) -> Result<GrantedRootInfo, PolicyOutcome> {
    match state_power.probe_exists(GRANTED_ROOTS_DIR) {
        Ok(false) => Ok((granted.to_path_buf(), None)),
        Ok(true) => {
            state_power
                .check_contained_prefix(GRANTED_ROOTS_DIR)
                .map_err(|e| {
                    mismatch(format!("granted roots directory failed containment: {e}"))
                })?;
            let real = state_power
                .real_path(GRANTED_ROOTS_DIR)
                .map_err(|e| mismatch(format!("granted roots path unavailable: {e}")))?;
            let ident = state_power
                .file_identity(GRANTED_ROOTS_DIR)
                .map_err(|e| mismatch(format!("granted roots identity unavailable: {e}")))?;
            let state_real = state_power
                .real_path("")
                .map_err(|e| mismatch(format!("state root unavailable: {e}")))?;
            if !real.starts_with(&state_real) {
                return Err(mismatch(format!(
                    "granted root {} escapes installation state root {}",
                    real.display(),
                    state_real.display()
                )));
            }
            Ok((real, Some(ident.parts())))
        }
        Err(FilesError::SymlinkRejected { path }) => {
            Err(mismatch(format!("granted root symlink rejected at {path}")))
        }
        Err(e) => Err(mismatch(format!("granted root probe failed: {e}"))),
    }
}

fn verify_declared_subroots(
    state_power: &FilesPower,
    config: &HostConfig,
) -> Result<Vec<SubrootIdent>, PolicyOutcome> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for decl in &config.disposable_caches {
        let root_name = decl.root();
        if root_name == "config" || !seen.insert(root_name.to_owned()) {
            continue;
        }
        let rel = format!("{GRANTED_ROOTS_DIR}/{root_name}");
        match state_power.probe_exists(&rel) {
            Ok(false) => {}
            Ok(true) => {
                state_power.check_contained_prefix(&rel).map_err(|e| {
                    mismatch(format!(
                        "granted subroot {root_name} containment failed: {e}"
                    ))
                })?;
                let ident = state_power.file_identity(&rel).map_err(|e| {
                    mismatch(format!(
                        "granted subroot {root_name} identity unavailable: {e}"
                    ))
                })?;
                out.push((root_name.to_owned(), ident.parts()));
            }
            Err(FilesError::SymlinkRejected { path }) => {
                return Err(mismatch(format!(
                    "granted subroot symlink rejected at {path}"
                )));
            }
            Err(e) => {
                return Err(mismatch(format!(
                    "granted subroot {root_name} probe failed: {e}"
                )));
            }
        }
    }
    Ok(out)
}

type RootIdents<'a> = (Option<(u64, u64)>, &'a [SubrootIdent]);

fn compute_generation(
    instance: &str,
    config: &HostConfig,
    (ids, trail_seq): ([FileIdentity; 5], u64),
    (granted_ident, subroot_idents): RootIdents<'_>,
) -> String {
    let mut buf = String::from("v2;");
    push_str_framed(&mut buf, instance);
    push_str_framed(&mut buf, config.spec.cases().name());
    push_str_framed(&mut buf, config.spec.version().spec_hash().as_str());
    for id in ids {
        let (dev, ino) = id.parts();
        push_pair(&mut buf, "id:", dev, ino);
    }
    buf.push_str("seq:");
    buf.push_str(&trail_seq.to_string());
    buf.push(';');
    if let Some((dev, ino)) = granted_ident {
        push_pair(&mut buf, "g1:", dev, ino);
    } else {
        buf.push_str("g0;");
    }
    push_len(&mut buf, "sr:", subroot_idents.len());
    for (name, (dev, ino)) in subroot_idents {
        push_str_framed(&mut buf, name);
        push_pair(&mut buf, "", *dev, *ino);
    }
    push_len(&mut buf, "dc:", config.disposable_caches.len());
    for decl in &config.disposable_caches {
        push_str_framed(&mut buf, &decl.key());
    }
    push_shared_caches(&mut buf, &config.shared_caches);
    push_seating(&mut buf, &config.seating);
    sha256_bytes_hex(buf.as_bytes())
}

fn push_shared_caches(buf: &mut String, shared_caches: &BTreeMap<String, SharedCacheConfig>) {
    push_len(buf, "sc:", shared_caches.len());
    for (name, cfg) in shared_caches {
        push_str_framed(buf, name);
        buf.push_str(&cfg.max_bytes.to_string());
        buf.push(';');
    }
}

fn push_seating(buf: &mut String, seating: &SeatingConfig) {
    push_opt(buf, "r:", seating.runner.as_deref());
    push_opt(buf, "os:", seating.on_stuck_role.as_deref());
    buf.push_str("wt:");
    buf.push_str(&seating.wake_timeout_ms.to_string());
    buf.push_str(";pt:");
    buf.push_str(&seating.poll_timeout_ms.to_string());
    buf.push(';');
    push_exact_map(buf, "so:", &seating.options);
    push_len(buf, "roles:", seating.roles.len());
    for (role, rc) in &seating.roles {
        push_role_seating(buf, role, rc);
    }
}

fn push_role_seating(buf: &mut String, role: &str, rc: &RoleSeatingConfig) {
    push_str_framed(buf, role);
    buf.push_str(match rc.mode {
        SeatingMode::Auto => "auto;",
        SeatingMode::Manual => "manual;",
    });
    push_opt(buf, "r:", rc.runner.as_deref());
    push_opt(buf, "m:", rc.machine.as_deref());
    push_opt(buf, "ph:", rc.profile_hook.as_deref());
    push_opt(buf, "rm:", rc.run_mode.as_deref());
    push_opt(buf, "sf:", rc.surface.as_deref());
    push_opt(buf, "os:", rc.on_stuck_role.as_deref());
    buf.push_str(if rc.profile_list { "pl:1;" } else { "pl:0;" });
    push_exact_map(buf, "ro:", &rc.options);
    push_len(buf, "profiles:", rc.profiles.len());
    for prof in &rc.profiles {
        push_profile(buf, prof);
    }
}

fn push_profile(buf: &mut String, prof: &ProfileConfig) {
    push_str_framed(buf, &prof.runtime);
    push_str_framed(buf, &prof.account);
    push_opt(buf, "g:", prof.group.as_deref());
    push_exact_map(buf, "c:", &prof.cfg);
}

fn push_str_framed(buf: &mut String, text: &str) {
    buf.push_str(&text.len().to_string());
    buf.push(':');
    buf.push_str(text);
    buf.push(';');
}

fn push_len(buf: &mut String, tag: &str, count: usize) {
    buf.push_str(tag);
    buf.push_str(&count.to_string());
    buf.push(':');
}

fn push_opt(buf: &mut String, prefix: &str, val: Option<&str>) {
    buf.push_str(prefix);
    if let Some(text) = val {
        buf.push_str("1:");
        push_str_framed(buf, text);
    } else {
        buf.push_str("0;");
    }
}

pub(super) fn push_exact_map(buf: &mut String, prefix: &str, map: &BTreeMap<String, ExactJson>) {
    push_len(buf, prefix, map.len());
    for (k, v) in map {
        push_str_framed(buf, k);
        push_exact_json(buf, v);
        buf.push(';');
    }
}

fn push_exact_json(buf: &mut String, val: &ExactJson) {
    match val {
        ExactJson::Null => buf.push_str("n;"),
        ExactJson::Bool(b) => buf.push_str(if *b { "t;" } else { "f;" }),
        ExactJson::Number(num) => {
            buf.push('d');
            push_str_framed(buf, num.as_str());
        }
        ExactJson::String(s) => {
            buf.push('s');
            push_str_framed(buf, s);
        }
        ExactJson::Array(items) => {
            push_len(buf, "a:", items.len());
            for item in items {
                push_exact_json(buf, item);
            }
        }
        ExactJson::Object(map) => {
            push_exact_map(buf, "o:", map);
        }
    }
}

fn push_pair(buf: &mut String, prefix: &str, dev: u64, ino: u64) {
    buf.push_str(prefix);
    buf.push_str(&dev.to_string());
    buf.push(':');
    buf.push_str(&ino.to_string());
    buf.push(';');
}

const fn mismatch(detail: String) -> PolicyOutcome {
    PolicyOutcome::Denied(DenyReason::StoreMismatch(detail))
}

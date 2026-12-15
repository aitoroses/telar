use super::super::config::{HostConfig, SeatingConfig, SharedCacheConfig};
use super::super::disposable_caches::DisposableCache;
use super::super::files_bridge::world_roots_for;
use super::super::home::{InstallationHome, files_for_dir};
use super::super::turn_pool::TurnPool;
use super::{DenyReason, ObservedConsumers, PolicyOutcome};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use telar_core::case::Engine;
use telar_core::protocol::{RosterSpec, is_valid_instance_name, sha256_bytes_hex};
use telar_core::world::ManualClock;
use telar_powers::files::{FileIdentity, FilesError, FilesPower};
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
    pub granted_root: PathBuf,
    pub granted_ident: Option<(u64, u64)>,
    pub generation: String,
}

pub(in super::super) struct CheckedInstallation<'a> {
    home: &'a InstallationHome,
    config: &'a HostConfig,
    engine: &'a Engine<SqliteTrailStore, ManualClock>,
    pool: &'a TurnPool,
    roots: WorldRoots,
    provenance: InstallationProvenance,
}

impl<'a> CheckedInstallation<'a> {
    pub(in super::super) fn new(
        home: &'a InstallationHome,
        config: &'a HostConfig,
        engine: &'a Engine<SqliteTrailStore, ManualClock>,
        pool: &'a TurnPool,
    ) -> Result<Self, PolicyOutcome> {
        let (roots, provenance) = validate_provenance(home, config, engine, pool)?;
        Ok(Self {
            home,
            config,
            engine,
            pool,
            roots,
            provenance,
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

    pub(super) fn recheck(&self) -> Result<(), PolicyOutcome> {
        let (_, current) = validate_provenance(self.home, self.config, self.engine, self.pool)?;
        if current != self.provenance {
            return Err(mismatch(String::from(
                "installation provenance changed under policy protection",
            )));
        }
        Ok(())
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
) -> Result<(WorldRoots, InstallationProvenance), PolicyOutcome> {
    if !is_valid_instance_name(&home.name) || config.name != home.name {
        return Err(mismatch(format!(
            "config instance {:?} does not match home instance {:?}",
            config.name, home.name
        )));
    }
    let state_power = home.state_files().map_err(mismatch)?;
    let share_power = home.share_files().map_err(mismatch)?;
    let config_power = files_for_dir(&home.config_dir).map_err(mismatch)?;
    let checkout_power = files_for_dir(&config.checkout_dir).map_err(mismatch)?;
    let (state_root, state_id) = dir_identity(&state_power, "state")?;
    let (share_root, share_id) = dir_identity(&share_power, "share")?;
    let (config_root, config_id) = dir_identity(&config_power, "config")?;
    let (checkout_root, checkout_id) = dir_identity(&checkout_power, "checkout")?;
    verify_host_meta(home, &checkout_root, checkout_id)?;
    let (trail_path, trail_id) = verify_trail(&share_power, engine, config)?;
    if !pool.matches_home(&home.name, &state_root, state_id) {
        return Err(mismatch(format!(
            "turn pool is not bound to checked installation {:?} ({})",
            home.name,
            state_root.display()
        )));
    }
    let roots = world_roots_for(config, home);
    let (granted_root, granted_ident) = verify_granted_root(&state_power, &roots.granted)?;
    let subroot_idents = verify_declared_subroots(&state_power, config)?;
    let generation = compute_generation(
        &home.name,
        config,
        [state_id, share_id, config_id, checkout_id, trail_id],
        granted_ident,
        &subroot_idents,
    );
    let provenance = InstallationProvenance {
        instance: home.name.clone(),
        state_root,
        state_ident: state_id.parts(),
        share_root,
        share_ident: share_id.parts(),
        config_root,
        config_ident: config_id.parts(),
        checkout_root,
        checkout_ident: checkout_id.parts(),
        trail_path,
        trail_ident: trail_id.parts(),
        granted_root,
        granted_ident,
        generation,
    };
    Ok((roots, provenance))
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

fn verify_trail(
    share_power: &FilesPower,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    config: &HostConfig,
) -> Result<(PathBuf, FileIdentity), PolicyOutcome> {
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
    Ok((expected_path, expected_id))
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
                if path.is_empty() {
                    return Err(mismatch(format!(
                        "granted subroot symlink rejected at {path}"
                    )));
                }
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

fn compute_generation(
    instance: &str,
    config: &HostConfig,
    ids: [FileIdentity; 5],
    granted_ident: Option<(u64, u64)>,
    subroot_idents: &[SubrootIdent],
) -> String {
    let mut buf = String::new();
    buf.push_str(instance);
    buf.push('|');
    buf.push_str(config.spec.cases().name());
    buf.push('|');
    buf.push_str(config.spec.version().spec_hash().as_str());
    for id in ids {
        let (dev, ino) = id.parts();
        push_pair(&mut buf, "|", dev, ino);
    }
    if let Some((dev, ino)) = granted_ident {
        push_pair(&mut buf, "|g:", dev, ino);
    }
    for (name, (dev, ino)) in subroot_idents {
        buf.push_str("|sr:");
        buf.push_str(name);
        push_pair(&mut buf, ":", *dev, *ino);
    }
    for decl in &config.disposable_caches {
        buf.push('|');
        buf.push_str(&decl.key());
    }
    sha256_bytes_hex(buf.as_bytes())
}

fn push_pair(buf: &mut String, prefix: &str, dev: u64, ino: u64) {
    buf.push_str(prefix);
    buf.push_str(&dev.to_string());
    buf.push(':');
    buf.push_str(&ino.to_string());
}

const fn mismatch(detail: String) -> PolicyOutcome {
    PolicyOutcome::Denied(DenyReason::StoreMismatch(detail))
}

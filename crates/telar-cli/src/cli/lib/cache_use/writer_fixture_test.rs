#[cfg(test)]
pub(super) mod writers {
    use super::super::super::home::{
        InstallationHome, SeatRunnerEntry, SeatRunnerRoute, files_for_dir,
    };
    use super::super::fixture_test::fixture::stage_ready_at;
    use super::super::{
        ControlledSources, DeferReason, ObservedConsumers, PolicyObserver, WriterBinding,
        WriterDomain, WriterPin, completions_digest, runner_map_digest,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
    use telar_core::case::Engine;
    use telar_core::protocol::sha256_bytes_hex;
    use telar_core::world::ManualClock;
    use telar_powers::files::{GrantedSqlite, OpenExclusion, fresh_nonce};
    use telar_store::sqlite::SqliteTrailStore;

    type HomeKey = ((u64, u64), (u64, u64));
    type DomainRegistry = LazyLock<Mutex<BTreeMap<HomeKey, String>>>;
    type ObserverMap = BTreeMap<u64, Arc<Mutex<ObservedConsumers>>>;
    type LostIdentities = BTreeSet<(String, String)>;
    type TrackedSnapshot = (String, String, String, Option<u64>);

    static ACTIVE_DOMAINS: DomainRegistry = LazyLock::new(|| Mutex::new(BTreeMap::new()));

    struct TrackedSources {
        runner_map_digest: String,
        completions_digest: String,
        trail_digest: String,
        reservation_rev: Option<u64>,
    }

    struct DomainRegistration {
        key: HomeKey,
        domain_id: String,
    }

    impl Drop for DomainRegistration {
        fn drop(&mut self) {
            if let Ok(mut reg) = ACTIVE_DOMAINS.lock()
                && reg
                    .get(&self.key)
                    .is_some_and(|owner| owner == &self.domain_id)
            {
                reg.remove(&self.key);
            }
        }
    }

    pub(in super::super) struct GateExclusion<'a> {
        _guard: MutexGuard<'a, ()>,
    }

    impl<'a> GateExclusion<'a> {
        pub(in super::super) const fn new(guard: MutexGuard<'a, ()>) -> Self {
            Self { _guard: guard }
        }
    }

    impl OpenExclusion for GateExclusion<'_> {}

    #[derive(Clone)]
    pub(in super::super) struct ControlledObserver {
        handle_id: u64,
        gate: Arc<Mutex<()>>,
        state: Arc<Mutex<ObservedConsumers>>,
    }

    impl ControlledObserver {
        pub(in super::super) fn set_revision(&self, rev: u64) -> Result<(), &'static str> {
            self.mutate(|obs| obs.revision = rev)
        }

        pub(in super::super) fn mutate(
            &self,
            f: impl FnOnce(&mut ObservedConsumers),
        ) -> Result<(), &'static str> {
            let _guard = self
                .gate
                .try_lock()
                .map_err(|_err| "writer domain is pinned")?;
            let mut state = self
                .state
                .lock()
                .map_err(|_err| "observer mutex poisoned")?;
            f(&mut state);
            drop(state);
            Ok(())
        }

        pub(in super::super) fn current(&self) -> ObservedConsumers {
            self.state.lock().unwrap().clone()
        }
    }

    impl PolicyObserver for ControlledObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            self.state
                .lock()
                .map(|s| s.clone())
                .map_err(|_err| DeferReason::Io(String::from("observer mutex poisoned")))
        }

        fn controlled_handle_id(&self) -> Option<u64> {
            Some(self.handle_id)
        }
    }

    #[derive(Clone)]
    pub(in super::super) struct FixtureWriters {
        binding: WriterBinding,
        _reg: Arc<DomainRegistration>,
        gate: Arc<Mutex<()>>,
        identity_epoch: Arc<AtomicU64>,
        tracked: Arc<Mutex<TrackedSources>>,
        observers: Arc<Mutex<ObserverMap>>,
        next_observer_id: Arc<AtomicU64>,
        lost_identities: Arc<Mutex<LostIdentities>>,
    }

    struct FixturePin<'a> {
        _guard: MutexGuard<'a, ()>,
    }

    impl OpenExclusion for FixturePin<'_> {}
    impl WriterPin for FixturePin<'_> {}

    impl WriterDomain for FixtureWriters {
        fn binding(&self) -> Result<WriterBinding, DeferReason> {
            if !self.is_registered_owner() {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "competing writer domain for installation home",
                )));
            }
            Ok(self.binding.clone())
        }

        fn try_pin(&self) -> Result<Box<dyn WriterPin + '_>, DeferReason> {
            if !self.is_registered_owner() {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "competing writer domain cannot pin installation",
                )));
            }
            let guard = self.gate.try_lock().map_err(|_err| {
                DeferReason::WriterContended(String::from("installation writer domain is busy"))
            })?;
            Ok(Box::new(FixturePin { _guard: guard }))
        }

        fn verify_sources(&self, live: &ControlledSources<'_>) -> Result<(), DeferReason> {
            if !self.is_registered_owner() {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "competing writer domain cannot verify installation sources",
                )));
            }
            self.verify_observer_handle(live.observer_handle_id, live.observer)?;
            let (exp_runners, exp_comp, exp_trail, exp_rev) = self.read_tracked()?;
            if live.runner_map_digest != exp_runners {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "untracked runner map write detected outside writer domain",
                )));
            }
            if live.completions_digest != exp_comp {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "untracked completion write detected outside writer domain",
                )));
            }
            if live.trail_digest != exp_trail {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "untracked trail write detected outside writer domain",
                )));
            }
            if let (Some(exp), Some(got)) = (exp_rev, live.reservation_rev)
                && exp != got
            {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "untracked reservation write detected outside writer domain",
                )));
            }
            Ok(())
        }

        fn on_reservation_commit(&self, new_rev: u64) {
            self.tracked.lock().unwrap().reservation_rev = Some(new_rev);
        }

        fn continuity_epoch(&self) -> Option<(String, u64)> {
            Some((
                self.binding.domain_id.clone(),
                self.identity_epoch.load(Ordering::SeqCst),
            ))
        }

        fn note_identity_loss(&self, attempt: &str, gkey: &str) {
            if let Ok(mut lost) = self.lost_identities.lock() {
                lost.insert((attempt.to_owned(), gkey.to_owned()));
            }
        }

        fn is_identity_lost(&self, attempt: &str, gkey: &str) -> bool {
            self.lost_identities.lock().map_or(true, |lost| {
                lost.contains(&(attempt.to_owned(), gkey.to_owned()))
            })
        }
    }

    #[derive(Clone, Copy)]
    enum OwnerMode {
        ClaimIfAbsent,
        Replace,
    }

    impl FixtureWriters {
        pub(in super::super) fn for_installation(
            home: &InstallationHome,
            checkout_dir: &Path,
            engine: &Engine<SqliteTrailStore, ManualClock>,
        ) -> Self {
            Self::build_for_installation(
                home,
                checkout_dir,
                engine,
                Arc::new(Mutex::new(())),
                OwnerMode::ClaimIfAbsent,
            )
        }

        pub(in super::super) fn for_installation_with_gate(
            home: &InstallationHome,
            checkout_dir: &Path,
            engine: &Engine<SqliteTrailStore, ManualClock>,
            gate: Arc<Mutex<()>>,
        ) -> Self {
            Self::build_for_installation(home, checkout_dir, engine, gate, OwnerMode::ClaimIfAbsent)
        }

        pub(in super::super) fn cold_reopen(
            home: &InstallationHome,
            checkout_dir: &Path,
            engine: &Engine<SqliteTrailStore, ManualClock>,
        ) -> Self {
            Self::build_for_installation(
                home,
                checkout_dir,
                engine,
                Arc::new(Mutex::new(())),
                OwnerMode::Replace,
            )
        }

        pub(in super::super) fn cold_reopen_with_gate(
            home: &InstallationHome,
            checkout_dir: &Path,
            engine: &Engine<SqliteTrailStore, ManualClock>,
            gate: Arc<Mutex<()>>,
        ) -> Self {
            Self::build_for_installation(home, checkout_dir, engine, gate, OwnerMode::Replace)
        }

        fn build_for_installation(
            home: &InstallationHome,
            checkout_dir: &Path,
            engine: &Engine<SqliteTrailStore, ManualClock>,
            gate: Arc<Mutex<()>>,
            mode: OwnerMode,
        ) -> Self {
            let nonce = fresh_nonce().unwrap();
            let _ = sha256_bytes_hex(&nonce);
            let domain_id = String::from("fw-1");
            let binding = capture_writer_binding(&domain_id, home, checkout_dir, engine);
            let key = (binding.state_ident, binding.share_ident);
            let mut reg = ACTIVE_DOMAINS.lock().unwrap();
            match mode {
                OwnerMode::Replace => {
                    reg.insert(key, domain_id.clone());
                }
                OwnerMode::ClaimIfAbsent => {
                    reg.entry(key).or_insert_with(|| domain_id.clone());
                }
            }
            drop(reg);
            let runners = home.read_seat_runners().unwrap();
            let r_digest = runner_map_digest(&runners);
            let c_digest = completions_digest(home).unwrap();
            let (_, t_digest) = engine.store().durable_head_digest().unwrap();
            Self {
                binding,
                _reg: Arc::new(DomainRegistration { key, domain_id }),
                gate,
                identity_epoch: Arc::new(AtomicU64::new(0)),
                tracked: Arc::new(Mutex::new(TrackedSources {
                    runner_map_digest: r_digest,
                    completions_digest: c_digest,
                    trail_digest: t_digest,
                    reservation_rev: None,
                })),
                observers: Arc::new(Mutex::new(BTreeMap::new())),
                next_observer_id: Arc::new(AtomicU64::new(1)),
                lost_identities: Arc::new(Mutex::new(BTreeSet::new())),
            }
        }

        fn is_registered_owner(&self) -> bool {
            let key = (self.binding.state_ident, self.binding.share_ident);
            ACTIVE_DOMAINS
                .lock()
                .unwrap()
                .get(&key)
                .is_some_and(|owner| owner == &self.binding.domain_id)
        }

        fn verify_observer_handle(
            &self,
            handle_id: Option<u64>,
            live: &ObservedConsumers,
        ) -> Result<(), DeferReason> {
            let Some(id) = handle_id else {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "observer is not a controlled handle of installation writer domain",
                )));
            };
            let reg_state = {
                let map = self
                    .observers
                    .lock()
                    .map_err(|_err| DeferReason::Io(String::from("observers mutex poisoned")))?;
                map.get(&id).cloned()
            };
            let Some(arc) = reg_state else {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "observer handle is not registered in installation writer domain",
                )));
            };
            let expected = arc
                .lock()
                .map_err(|_err| DeferReason::Io(String::from("observer mutex poisoned")))?;
            if *expected != *live {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "observer snapshot diverged from controlled writer handle",
                )));
            }
            drop(expected);
            Ok(())
        }

        fn read_tracked(&self) -> Result<TrackedSnapshot, DeferReason> {
            let tracked = self
                .tracked
                .lock()
                .map_err(|_err| DeferReason::Io(String::from("tracked mutex poisoned")))?;
            Ok((
                tracked.runner_map_digest.clone(),
                tracked.completions_digest.clone(),
                tracked.trail_digest.clone(),
                tracked.reservation_rev,
            ))
        }

        pub(in super::super) fn observer(&self, initial: ObservedConsumers) -> ControlledObserver {
            let handle_id = self.next_observer_id.fetch_add(1, Ordering::SeqCst);
            let state = Arc::new(Mutex::new(initial));
            self.observers
                .lock()
                .unwrap()
                .insert(handle_id, Arc::clone(&state));
            ControlledObserver {
                handle_id,
                gate: Arc::clone(&self.gate),
                state,
            }
        }

        pub(in super::super) fn open_trail_rw(
            &self,
            home: &InstallationHome,
        ) -> Result<GrantedSqlite, DeferReason> {
            let pin = self.try_pin()?;
            home.share_files()
                .map_err(DeferReason::Io)?
                .open_sqlite_under_exclusion("trail.sqlite", &*pin)
                .map_err(|e| DeferReason::Io(e.to_string()))
        }

        pub(in super::super) fn sync_trail(&self, engine: &Engine<SqliteTrailStore, ManualClock>) {
            let (_, t_digest) = engine.store().durable_head_digest().unwrap();
            self.tracked.lock().unwrap().trail_digest = t_digest;
        }

        pub(in super::super) fn sync_reservation_rev(&self, rev: u64) {
            self.tracked.lock().unwrap().reservation_rev = Some(rev);
        }

        pub(in super::super) fn sync_runners(&self, home: &InstallationHome) {
            let runners = home.read_seat_runners().unwrap();
            self.tracked.lock().unwrap().runner_map_digest = runner_map_digest(&runners);
        }

        pub(in super::super) fn sync_completions(&self, home: &InstallationHome) {
            let digest = completions_digest(home).unwrap();
            self.tracked.lock().unwrap().completions_digest = digest;
        }

        pub(in super::super) fn stage_ready_completion(
            &self,
            home: &InstallationHome,
            seat: &str,
        ) -> Result<(), &'static str> {
            self.mutate_completions(home, || stage_ready_at(home, seat))
        }

        pub(in super::super) fn remove_completion(
            &self,
            home: &InstallationHome,
            seat: &str,
        ) -> Result<(), &'static str> {
            self.mutate_completions(home, || {
                let path = home
                    .state_dir
                    .join("completions")
                    .join(format!("{seat}.json"));
                drop(fs::remove_file(path));
            })
        }

        fn mutate_completions(
            &self,
            home: &InstallationHome,
            f: impl FnOnce(),
        ) -> Result<(), &'static str> {
            let _guard = self
                .gate
                .try_lock()
                .map_err(|_err| "writer domain is pinned")?;
            f();
            let digest = completions_digest(home).map_err(|_err| "cannot digest completions")?;
            let mut tracked = self
                .tracked
                .lock()
                .map_err(|_err| "tracked mutex poisoned")?;
            tracked.completions_digest = digest;
            drop(tracked);
            Ok(())
        }

        pub(in super::super) fn write_seat_runner(
            &self,
            home: &InstallationHome,
            seat: &str,
            route: &SeatRunnerRoute,
        ) -> Result<(), &'static str> {
            self.mutate_runners(home, || home.write_seat_runner(seat, route).unwrap())
        }

        pub(in super::super) fn save_seat_runner(
            &self,
            home: &InstallationHome,
            seat: &str,
            entry: &SeatRunnerEntry,
        ) -> Result<(), &'static str> {
            self.mutate_runners(home, || home.save_seat_runner(seat, entry).unwrap())
        }

        pub(in super::super) fn add_pending_cleanup_route(
            &self,
            home: &InstallationHome,
            seat: &str,
            route: &SeatRunnerRoute,
        ) -> Result<(), &'static str> {
            self.mutate_runners(home, || {
                home.add_pending_cleanup_route(seat, route).unwrap();
            })
        }

        pub(in super::super) fn remove_seat_runner(
            &self,
            home: &InstallationHome,
            seat: &str,
        ) -> Result<(), &'static str> {
            self.mutate_runners(home, || home.remove_seat_runner(seat).unwrap())
        }

        fn mutate_runners(
            &self,
            home: &InstallationHome,
            f: impl FnOnce(),
        ) -> Result<(), &'static str> {
            let _guard = self
                .gate
                .try_lock()
                .map_err(|_err| "writer domain is pinned")?;
            f();
            let runners = home
                .read_seat_runners()
                .map_err(|_err| "cannot read seat runners")?;
            let digest = runner_map_digest(&runners);
            let mut tracked = self
                .tracked
                .lock()
                .map_err(|_err| "tracked mutex poisoned")?;
            tracked.runner_map_digest = digest;
            drop(tracked);
            Ok(())
        }

        pub(in super::super) fn try_write_identity<R>(
            &self,
            f: impl FnOnce() -> R,
        ) -> Result<R, &'static str> {
            let _guard = self
                .gate
                .try_lock()
                .map_err(|_err| "writer domain is pinned")?;
            let out = f();
            self.identity_epoch.fetch_add(1, Ordering::SeqCst);
            Ok(out)
        }

        pub(in super::super) fn hold_write_lock(&self) -> MutexGuard<'_, ()> {
            self.gate.try_lock().unwrap()
        }
    }

    fn capture_writer_binding(
        domain_id: &str,
        home: &InstallationHome,
        checkout_dir: &Path,
        engine: &Engine<SqliteTrailStore, ManualClock>,
    ) -> WriterBinding {
        let state_p = home.state_files().unwrap();
        let share_p = home.share_files().unwrap();
        let config_p = files_for_dir(&home.config_dir).unwrap();
        let checkout_p = files_for_dir(checkout_dir).unwrap();
        let (trail_path, trail_id) = engine.store().file_provenance().unwrap();
        WriterBinding {
            domain_id: domain_id.to_owned(),
            instance: home.name.clone(),
            state_root: state_p.real_path("").unwrap(),
            state_ident: state_p.file_identity("").unwrap().parts(),
            share_root: share_p.real_path("").unwrap(),
            share_ident: share_p.file_identity("").unwrap().parts(),
            config_root: config_p.real_path("").unwrap(),
            config_ident: config_p.file_identity("").unwrap().parts(),
            checkout_root: checkout_p.real_path("").unwrap(),
            checkout_ident: checkout_p.file_identity("").unwrap().parts(),
            trail_path: trail_path.to_path_buf(),
            trail_ident: trail_id.parts(),
        }
    }
}

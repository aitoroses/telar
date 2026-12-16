#[cfg(test)]
pub(super) mod fixture {
    use super::super::super::config::{HostConfig, parse_host_config_from_value};
    use super::super::super::disposable_caches::check_disposable_caches;
    use super::super::super::home::{
        InstallationHome, SeatRunnerEntry, SeatRunnerRoute, files_for_dir,
    };
    use super::super::super::seat_hold::SeatHoldFile;
    use super::super::super::seat_state::{read_seat_state_opt, write_seat_state};
    use super::super::super::turn_completion::{Charge, Effects, Launch, Ready, Staged};
    use super::super::super::turn_pool::TurnPool;
    use super::super::super::{default_evaluators, default_validators};
    use super::super::{
        BaselineStatus, CachePolicy, CheckedInstallation, Confinement, ControlledSources,
        DeferReason, EnrollOutcome, EnrollmentReceipt, ExitProof, HandoffRequest,
        ObservedConsumers, PolicyDecision, PolicyObserver, PolicyOutcome, RouteOutputSet,
        SharedUseRequest, StaticObserver, Subject, TargetSpec, WorkerOutput, WriterBinding,
        WriterDomain, WriterPin, runner_map_digest,
    };
    use core::fmt::Debug;
    use serde_json::{Map, Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
    use telar_core::case::Engine;
    use telar_core::protocol::{
        FieldName, FilesGrantMode, InstallationSpec, NonEmptyString, RoleName,
        StoredInstallationSpec,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Work, WorkOutcome};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::files::Observed;
    use telar_scratch::{Scratch, scratch};
    use telar_std::host::{RunnerState, SeatRunnerState, TurnPhase, TurnRecord};
    use telar_store::sqlite::SqliteTrailStore;

    pub(in super::super) const CACHEDIR_TAG_CONTENT: &str =
        "Signature: 8a477f597d28d172789f06886806bc55\n# synthetic test cache\n";

    type HomeKey = ((u64, u64), (u64, u64));
    type DomainRegistry = LazyLock<Mutex<BTreeMap<HomeKey, String>>>;

    static NEXT_DOMAIN_ID: AtomicU64 = AtomicU64::new(1);
    static ACTIVE_DOMAINS: DomainRegistry = LazyLock::new(|| Mutex::new(BTreeMap::new()));

    struct TrackedSources {
        runner_map_digest: String,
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

    #[derive(Clone)]
    pub(in super::super) struct FixtureWriters {
        binding: WriterBinding,
        _reg: Arc<DomainRegistration>,
        gate: Arc<Mutex<()>>,
        identity_epoch: Arc<AtomicU64>,
        tracked: Arc<Mutex<TrackedSources>>,
    }

    struct FixturePin<'a> {
        _guard: MutexGuard<'a, ()>,
    }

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
            if live.observer_domain_id != Some(self.binding.domain_id.as_str()) {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "observer is not bound to installation writer domain",
                )));
            }
            let (exp_runners, exp_trail, exp_rev) = {
                let tracked = self
                    .tracked
                    .lock()
                    .map_err(|_err| DeferReason::Io(String::from("tracked mutex poisoned")))?;
                (
                    tracked.runner_map_digest.clone(),
                    tracked.trail_digest.clone(),
                    tracked.reservation_rev,
                )
            };
            if live.runner_map_digest != exp_runners {
                return Err(DeferReason::WriterUnavailable(String::from(
                    "untracked runner map write detected outside writer domain",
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
            Self::build_for_installation(home, checkout_dir, engine, OwnerMode::ClaimIfAbsent)
        }

        pub(in super::super) fn cold_reopen(
            home: &InstallationHome,
            checkout_dir: &Path,
            engine: &Engine<SqliteTrailStore, ManualClock>,
        ) -> Self {
            Self::build_for_installation(home, checkout_dir, engine, OwnerMode::Replace)
        }

        fn build_for_installation(
            home: &InstallationHome,
            checkout_dir: &Path,
            engine: &Engine<SqliteTrailStore, ManualClock>,
            mode: OwnerMode,
        ) -> Self {
            let domain_id = format!("fw-{}", NEXT_DOMAIN_ID.fetch_add(1, Ordering::SeqCst));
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
            let (_, t_digest) = engine.store().durable_head_digest().unwrap();
            Self {
                binding,
                _reg: Arc::new(DomainRegistration { key, domain_id }),
                gate: Arc::new(Mutex::new(())),
                identity_epoch: Arc::new(AtomicU64::new(0)),
                tracked: Arc::new(Mutex::new(TrackedSources {
                    runner_map_digest: r_digest,
                    trail_digest: t_digest,
                    reservation_rev: None,
                })),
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

        pub(in super::super) fn domain_id(&self) -> &str {
            &self.binding.domain_id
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

    pub(in super::super) struct Fixture {
        pub _dir: Scratch,
        pub home: InstallationHome,
        pub checkout_dir: PathBuf,
        pub config: HostConfig,
        pub grants_json: Map<String, Value>,
        pub decl_entries: Vec<Value>,
        pub engine: Engine<SqliteTrailStore, ManualClock>,
        pub pool: TurnPool,
        pub writers: FixtureWriters,
        pub seat_seq: u64,
    }

    impl Fixture {
        pub(in super::super) fn new(tag: &str, decl_entries: &[Value]) -> Self {
            Self::named(tag, "demo", decl_entries)
        }

        pub(in super::super) fn named(tag: &str, instance: &str, decl_entries: &[Value]) -> Self {
            let dir = scratch(tag).unwrap();
            let checkout_dir = dir.join("checkout");
            let home = InstallationHome {
                name: instance.to_owned(),
                config_dir: dir.join("cfg"),
                share_dir: dir.join("share"),
                state_dir: dir.join("state"),
            };
            init_dirs(&home, &checkout_dir);
            drop(home.ensure_created(&checkout_dir).unwrap());
            let grants_json = default_grants_map();
            let spec = build_spec(instance, &grants_json);
            let config = build_host_config(instance, spec.clone(), &checkout_dir, decl_entries);
            let db = home
                .share_files()
                .unwrap()
                .open_sqlite("trail.sqlite")
                .unwrap();
            let store = SqliteTrailStore::open_granted(db).unwrap();
            let engine = Engine::new(
                spec,
                store,
                ManualClock::new(TimestampMs::new(1_797_069_600_000)),
                default_validators(),
                (Box::new(default_evaluators()), None),
            )
            .unwrap();
            let pool = TurnPool::for_home(&home).unwrap();
            let writers = FixtureWriters::for_installation(&home, &checkout_dir, &engine);
            Self {
                _dir: dir,
                home,
                checkout_dir,
                config,
                grants_json,
                decl_entries: decl_entries.to_vec(),
                engine,
                pool,
                writers,
                seat_seq: 0,
            }
        }

        pub(in super::super) fn try_policy(&self) -> Result<CachePolicy<'_>, PolicyOutcome> {
            CheckedInstallation::new(
                &self.home,
                &self.config,
                &self.engine,
                &self.pool,
                &self.writers,
            )
            .map(CachePolicy::new)
        }

        pub(in super::super) fn policy(&self) -> CachePolicy<'_> {
            self.try_policy().unwrap()
        }

        pub(in super::super) fn clean_consumers(&self) -> ObservedConsumers {
            ObservedConsumers {
                provenance: Some(self.policy().provenance().clone()),
                writer_domain_id: Some(self.writers.domain_id().to_owned()),
                baseline: Some(BaselineStatus::ProvenClean),
                process_confinement: Confinement::Unconfined,
                ..ObservedConsumers::default()
            }
        }

        pub(in super::super) fn observe_ready(&self) -> Observed {
            self.policy().observe_ready_store().unwrap()
        }

        pub(in super::super) fn granted_dir(&self) -> PathBuf {
            self.home.state_dir.join("roots")
        }

        pub(in super::super) fn create_tagged_dir(&self, root: &str, relative: &str) -> PathBuf {
            let dir = self.granted_dir().join(root).join(relative);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("CACHEDIR.TAG"), CACHEDIR_TAG_CONTENT).unwrap();
            fs::write(dir.join("payload.bin"), b"cache-data").unwrap();
            dir
        }

        pub(in super::super) fn root_str(&self, root: &str) -> String {
            self.granted_dir()
                .join(root)
                .canonicalize()
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned()
        }

        pub(in super::super) fn add_active_seat(&mut self) -> SeatId {
            self.seat_seq = self.seat_seq.saturating_add(1);
            let role = RoleName::new("worker").unwrap();
            let key = SeatKey::Field {
                field: FieldName::new("slot").unwrap(),
                value: NonEmptyString::new(format!("slot-{}", self.seat_seq)).unwrap(),
            };
            let sid = self.engine.bind_seat(role, key).unwrap().seat_id;
            self.writers.sync_trail(&self.engine);
            let state = SeatRunnerState {
                last_state: RunnerState::Idle,
                ..SeatRunnerState::default()
            };
            write_seat_state(&self.home, sid.as_str(), &state).unwrap();
            sid
        }

        pub(in super::super) fn end_seat(&mut self, sid: &SeatId) {
            self.engine.close_seat(sid).unwrap();
            self.writers.sync_trail(&self.engine);
        }

        pub(in super::super) fn record_settled_paid_turn(&mut self, sid: &SeatId, ordinal: u64) {
            let at = NonEmptyString::new("2026-12-15T12:00:00Z").unwrap();
            let work = Work {
                id: NonEmptyString::new(format!("{}:turn-{ordinal}", sid.as_str())).unwrap(),
                started_at: at.clone(),
                ended_at: at,
                evidence: None,
                cases: Vec::new(),
                outcome: Some(WorkOutcome::Done),
                profile: Some(NonEmptyString::new("worker@acct-a").unwrap()),
                session: None,
            };
            self.engine.record_work(sid, work).unwrap();
            self.writers.sync_trail(&self.engine);
            let mut state = read_seat_state_opt(&self.home, sid.as_str())
                .unwrap()
                .unwrap_or_default();
            state.completed_turns = state.completed_turns.max(ordinal);
            write_seat_state(&self.home, sid.as_str(), &state).unwrap();
        }

        pub(in super::super) fn enroll_clean(&self, targets: &[TargetSpec]) -> EnrollmentReceipt {
            let observer = StaticObserver(self.clean_consumers());
            let EnrollOutcome::Enrolled { receipt } = self.policy().enroll(targets, &[], &observer)
            else {
                panic!("expected Enrolled");
            };
            receipt
        }

        pub(in super::super) fn associate_clean(&self, req: &SharedUseRequest) -> String {
            let observer = StaticObserver(self.clean_consumers());
            let permit = expect_admitted(self.policy().try_shared_use(req, &observer));
            let grant = permit.grant().to_owned();
            drop(permit.associate().unwrap());
            grant
        }

        pub(in super::super) fn reopen_engine(&self) -> Engine<SqliteTrailStore, ManualClock> {
            open_rw_engine_at(&self.home)
        }

        pub(in super::super) fn set_worker_profiles(&mut self, profiles: &Value) {
            let raw = json!({
                "name": self.home.name,
                "seating": {
                    "roles": {
                        "worker": {
                            "profiles": profiles
                        }
                    }
                },
                "disposableCaches": self.decl_entries
            });
            self.config = parse_host_config_from_value(
                &raw,
                self.config.spec.clone(),
                self.checkout_dir.clone(),
            )
            .unwrap();
        }

        pub(in super::super) fn reopen_pool(&self) -> TurnPool {
            TurnPool::for_home(&self.home).unwrap()
        }

        pub(in super::super) fn set_declarations(&mut self, entries: &[Value]) {
            self.decl_entries = entries.to_vec();
            self.config.disposable_caches = check_disposable_caches(
                &json!({ "name": self.home.name, "disposableCaches": entries }),
                &self.config.spec.roster().grants,
            )
            .unwrap();
        }

        pub(in super::super) fn add_other_grantee_files(
            &mut self,
            grantee: &str,
            root: &str,
            mode: FilesGrantMode,
        ) {
            let mode_str = match mode {
                FilesGrantMode::Read => "read",
                FilesGrantMode::ReadWrite => "read-write",
            };
            self.grants_json.insert(
                grantee.to_owned(),
                json!({
                    "roots": [{ "root": root }],
                    "files": [{ "root": root, "mode": mode_str }]
                }),
            );
            self.rebuild_spec();
        }

        pub(in super::super) fn add_process_grant(&mut self, grantee: &str, executable: &str) {
            let entry = self
                .grants_json
                .entry(grantee.to_owned())
                .or_insert_with(|| json!({}));
            let obj = entry.as_object_mut().unwrap();
            let procs = obj
                .entry("process")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap();
            procs.push(json!({ "executable": executable, "args": [] }));
            self.rebuild_spec();
        }

        pub(in super::super) fn revoke_guild_cache_grant(&mut self) {
            self.grants_json.insert(
                String::from("guild"),
                json!({
                    "files": [{ "root": "config", "mode": "read" }]
                }),
            );
            self.decl_entries.clear();
            self.rebuild_spec();
        }

        pub(in super::super) fn rebuild_spec(&mut self) {
            let spec = build_spec(&self.home.name, &self.grants_json);
            self.config.spec = spec;
            self.config.disposable_caches = check_disposable_caches(
                &json!({ "name": self.home.name, "disposableCaches": self.decl_entries }),
                &self.config.spec.roster().grants,
            )
            .unwrap();
        }

        pub(in super::super) fn write_staged_ready(&self, seat: &str) {
            stage_ready_at(&self.home, seat);
        }

        pub(in super::super) fn write_staged_resolving(&self, seat: &str) {
            let launch = sample_launch(seat, sample_turn_record(seat));
            write_staged(&self.home, seat, &Staged::Resolving(Box::new(launch)));
        }

        pub(in super::super) fn write_hold_file(&self, seat: &str) {
            self.home
                .write_seat_hold(
                    seat,
                    &SeatHoldFile {
                        pid: 999_999,
                        force: false,
                        requested_at_ms: 1_000,
                        attached_at_ms: Some(1_000),
                        child_pid: None,
                    },
                )
                .unwrap();
        }
    }

    fn init_dirs(home: &InstallationHome, checkout_dir: &Path) {
        fs::create_dir_all(&home.config_dir).unwrap();
        fs::create_dir_all(&home.share_dir).unwrap();
        fs::create_dir_all(&home.state_dir).unwrap();
        fs::create_dir_all(checkout_dir).unwrap();
        fs::create_dir_all(home.state_dir.join("roots").join("cache")).unwrap();
    }

    fn default_grants_map() -> Map<String, Value> {
        let mut map = Map::new();
        map.insert(
            String::from("guild"),
            json!({
                "roots": [{ "root": "cache" }],
                "files": [
                    { "root": "config", "mode": "read" },
                    { "root": "cache", "mode": "read-write" }
                ]
            }),
        );
        map
    }

    fn build_spec(instance: &str, grants_map: &Map<String, Value>) -> InstallationSpec {
        let grants = Value::Object(grants_map.clone());
        let raw = format!(
            r#"{{
              "format":"telar.spec/1","name":{instance:?},
              "schemas":{{"empty":{{"kind":"struct","fields":{{}}}},"case-data":{{"kind":"struct","fields":{{"slot":{{"schema":{{"kind":"string","nonEmpty":true}}}}}}}}}},
              "classes":{{"ops":{{"authorizedRoles":["worker"],"requires":[],"admitsImpossible":false}}}},
              "roles":{{"worker":{{"view":"all"}}}},
              "checks":{{}},"actions":{{}},"messages":{{}},"root":"p",
              "protocols":{{"p":{{"states":["open","done"],"start":"open","final":["done"],"data":"case-data","children":[],"steps":[{{"name":"go","from":"open","to":"done","needs":[{{"kind":"answer","roles":["worker"],"shape":"empty"}}],"then":[]}}]}}}},
              "roster":{{"seating":{{}},"caps":{{}},"bindings":{{"worker":{{"by":"field","field":"slot"}}}},"grants":{grants}}}
            }}"#
        );
        StoredInstallationSpec::from_json_str(&raw)
            .unwrap()
            .admit()
            .unwrap()
    }

    fn build_host_config(
        instance: &str,
        spec: InstallationSpec,
        checkout_dir: &Path,
        decl_entries: &[Value],
    ) -> HostConfig {
        let raw = json!({
            "name": instance,
            "seating": {
                "roles": {
                    "worker": {
                        "profile": {
                            "runtime": "telar.std/runtime/acp/1",
                            "account": "acct-a"
                        }
                    }
                }
            },
            "disposableCaches": decl_entries
        });
        parse_host_config_from_value(&raw, spec, checkout_dir.to_path_buf()).unwrap()
    }

    fn write_staged(home: &InstallationHome, seat: &str, staged: &Staged) {
        let path = home.state_dir.join("completions");
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join(format!("{seat}.json")),
            serde_json::to_string(staged).unwrap(),
        )
        .unwrap();
    }

    fn sample_launch(seat: &str, woken: TurnRecord) -> Launch {
        Launch {
            instance: String::from("demo"),
            seat: seat.to_owned(),
            ordinal: 1,
            start_seq: 1,
            profile: String::from("telar.std/runtime/acp/1@acct-a"),
            session: Some(String::from("sess-1")),
            grant: None,
            prior: None,
            woken,
        }
    }

    fn sample_charge() -> Charge {
        Charge {
            id: String::from("sess-1:turn-1"),
            started_at: String::from("2026-12-15T00:00:00Z"),
            ended_at: String::from("2026-12-15T00:00:01Z"),
            evidence: None,
            cases: Vec::new(),
            outcome: String::from("done"),
            profile: String::from("telar.std/runtime/acp/1@acct-a"),
            session: Some(String::from("sess-1")),
        }
    }

    fn sample_turn_record(seat: &str) -> TurnRecord {
        TurnRecord {
            seat: seat.to_owned(),
            thread: String::from("sess-1"),
            digest: String::from("digest-1"),
            told_turn: String::from("turn:0"),
            phase: TurnPhase::Woken,
            cases: Vec::new(),
            debt_digests: Vec::new(),
            standing_only: false,
            standing_digests: Vec::new(),
            reason: None,
            notified_episode: None,
            started_at_ms: Some(1_000),
            prior: None,
            idle_retry: None,
        }
    }

    pub(in super::super) fn expect_admitted<T: Debug>(decision: PolicyDecision<T>) -> T {
        match decision {
            PolicyDecision::Admitted(v) => v,
            PolicyDecision::EmptyPass => panic!("expected Admitted, got EmptyPass"),
            PolicyDecision::Deferred(r) => panic!("expected Admitted, got Deferred({r:?})"),
            PolicyDecision::Denied(r) => panic!("expected Admitted, got Denied({r:?})"),
        }
    }

    pub(in super::super) fn stage_ready_at(home: &InstallationHome, seat: &str) {
        let woken = sample_turn_record(seat);
        let ready = Ready {
            launch: sample_launch(seat, woken.clone()),
            work: sample_charge(),
            served: Vec::new(),
            observed_ms: 2_000,
            holder: BTreeMap::new(),
            runtime: BTreeMap::new(),
            reply: None,
            effects: Effects::Settled {
                record: Box::new(woken),
            },
        };
        write_staged(home, seat, &Staged::Ready(Box::new(ready)));
    }

    pub(in super::super) fn decl_shared(path: &str) -> Value {
        json!({ "grantee": "guild", "root": "cache", "path": path, "owner": "shared" })
    }

    pub(in super::super) fn decl_ended(path: &str) -> Value {
        json!({ "grantee": "guild", "root": "cache", "path": path, "owner": "ended-seat" })
    }

    pub(in super::super) fn target(relative: &str) -> TargetSpec {
        TargetSpec {
            grantee: String::from("guild"),
            root: String::from("cache"),
            relative: relative.to_owned(),
            expected_generation: None,
        }
    }

    pub(in super::super) fn abs_output(label: &str, path: PathBuf) -> WorkerOutput {
        WorkerOutput {
            label: label.to_owned(),
            path,
            base: None,
        }
    }

    pub(in super::super) fn confined_route(
        cwd: PathBuf,
        outputs: Vec<WorkerOutput>,
    ) -> RouteOutputSet {
        RouteOutputSet::Complete {
            pinned_cwd: cwd,
            confinement: Confinement::ProvenConfined,
            outputs,
        }
    }

    pub(in super::super) type ProofPathGen = ((String, String), u64);

    pub(in super::super) fn proof_exited(
        attempt_id: &str,
        launch_id: &str,
        grant: &str,
        paths: Vec<ProofPathGen>,
    ) -> ExitProof {
        ExitProof::GroupAndDescriptorsExited {
            attempt_id: attempt_id.to_owned(),
            launch_id: launch_id.to_owned(),
            grant: grant.to_owned(),
            paths: paths.into_iter().collect(),
        }
    }

    pub(in super::super) fn proof_nospawn(
        attempt_id: &str,
        launch_id: &str,
        grant: &str,
        paths: Vec<ProofPathGen>,
    ) -> ExitProof {
        ExitProof::NoSpawnProven {
            attempt_id: attempt_id.to_owned(),
            launch_id: launch_id.to_owned(),
            grant: grant.to_owned(),
            paths: paths.into_iter().collect(),
        }
    }

    pub(in super::super) fn shared_req(
        targets: Vec<TargetSpec>,
        seat: &str,
        attempt: &str,
        launch: &str,
    ) -> SharedUseRequest {
        SharedUseRequest {
            targets,
            subject: Subject::Seat(seat.to_owned()),
            purpose: String::from("turn"),
            attempt_id: attempt.to_owned(),
            launch_id: launch.to_owned(),
            paid_ordinal: None,
            route: String::from("worker/acct-a"),
            worker_outputs: Vec::new(),
        }
    }

    pub(in super::super) fn shared_paid_req(
        targets: Vec<TargetSpec>,
        seat: &str,
        attempt: &str,
        launch: &str,
        paid_ordinal: u64,
    ) -> SharedUseRequest {
        SharedUseRequest {
            paid_ordinal: Some(paid_ordinal),
            ..shared_req(targets, seat, attempt, launch)
        }
    }

    pub(in super::super) fn handoff_req(targets: Vec<TargetSpec>, op: &str) -> HandoffRequest {
        HandoffRequest {
            targets,
            operation: op.to_owned(),
            worker_outputs: Vec::new(),
        }
    }

    pub(in super::super) fn open_rw_engine_at(
        home: &InstallationHome,
    ) -> Engine<SqliteTrailStore, ManualClock> {
        let db = home
            .share_files()
            .unwrap()
            .open_existing_sqlite_rw("trail.sqlite")
            .unwrap();
        let trail = SqliteTrailStore::open_granted(db).unwrap();
        Engine::open_existing(
            trail,
            ManualClock::new(TimestampMs::new(1_797_069_600_000)),
            default_validators(),
            (Box::new(default_evaluators()), |_| Ok(None)),
        )
        .unwrap()
    }

    pub(in super::super) fn open_snapshot_engine_at(
        home: &InstallationHome,
    ) -> Engine<SqliteTrailStore, ManualClock> {
        let db = home
            .share_files()
            .unwrap()
            .open_existing_sqlite_snapshot("trail.sqlite")
            .unwrap();
        let trail = SqliteTrailStore::open_existing_granted(db).unwrap();
        Engine::open_existing(
            trail,
            ManualClock::new(TimestampMs::new(1_797_069_600_000)),
            default_validators(),
            (Box::new(default_evaluators()), |_| Ok(None)),
        )
        .unwrap()
    }

    pub(in super::super) fn observe_count<F: Fn() -> ObservedConsumers>(f: F) -> FnObserver<F> {
        FnObserver(f)
    }

    pub(in super::super) struct FnObserver<F>(F);

    impl<F: Fn() -> ObservedConsumers> PolicyObserver for FnObserver<F> {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            Ok((self.0)())
        }
    }
}

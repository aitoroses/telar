#[cfg(test)]
pub(super) mod fixture {
    use super::super::super::config::{
        ProfileConfig, RoleSeatingConfig, SeatingConfig, SharedCacheConfig,
    };
    use super::super::super::disposable_caches::{DisposableCache, check_disposable_caches};
    use super::super::super::home::InstallationHome;
    use super::super::super::seat_hold::SeatHoldFile;
    use super::super::super::seat_state::write_seat_state;
    use super::super::super::turn_completion::{Charge, Effects, Launch, Ready, Staged};
    use super::super::super::turn_pool::TurnPool;
    use super::super::super::{default_evaluators, default_validators};
    use super::super::{
        BaselineStatus, CachePolicy, Confinement, DeferReason, EnrollOutcome, HandoffRequest,
        ObservedConsumers, PolicyAnchor, PolicyContext, PolicyDecision, PolicyObserver,
        PolicyOutcome, PolicyStore, SharedUseRequest, StaticObserver, Subject, TargetSpec,
    };
    use core::fmt::Debug;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use telar_core::case::Engine;
    use telar_core::protocol::{
        FieldName, FilesGrantDecl, FilesGrantMode, GranteeGrants, InstallationSpec, NonEmptyString,
        ProcessGrantDecl, RoleName, RosterSpec, StoredInstallationSpec,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch};
    use telar_std::host::{RunnerState, SeatRunnerState, TurnPhase, TurnRecord, WorldRoots};
    use telar_store::sqlite::SqliteTrailStore;

    pub(in super::super) const CACHEDIR_TAG_CONTENT: &str =
        "Signature: 8a477f597d28d172789f06886806bc55\n# synthetic test cache\n";

    pub(in super::super) struct Fixture {
        pub _dir: Scratch,
        pub home: InstallationHome,
        pub roots: WorldRoots,
        pub roster: RosterSpec,
        pub seating: SeatingConfig,
        pub shared_caches: BTreeMap<String, SharedCacheConfig>,
        pub declarations: Vec<DisposableCache>,
        pub engine: Engine<SqliteTrailStore, ManualClock>,
        pub pool: TurnPool,
        pub seat_seq: u64,
    }

    impl Fixture {
        pub(in super::super) fn new(tag: &str, decl_entries: &[Value]) -> Self {
            let dir = scratch(tag).unwrap();
            let home = InstallationHome {
                name: String::from("demo"),
                config_dir: dir.join("cfg"),
                share_dir: dir.join("share"),
                state_dir: dir.join("state"),
            };
            let roots = init_dirs(&home);
            let spec = default_spec();
            let roster = spec.roster().clone();
            let declarations = check_disposable_caches(
                &json!({ "name": "demo", "disposableCaches": decl_entries }),
                &roster.grants,
            )
            .unwrap();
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
            Self {
                _dir: dir,
                home,
                roots,
                roster,
                seating: default_seating(),
                shared_caches: BTreeMap::new(),
                declarations,
                engine,
                pool: TurnPool::default(),
                seat_seq: 0,
            }
        }

        pub(in super::super) fn try_policy<'a>(
            &'a self,
            store: Option<&'a PolicyStore>,
        ) -> Result<CachePolicy<'a>, PolicyOutcome> {
            CachePolicy::new(
                PolicyContext {
                    instance: "demo",
                    roster: &self.roster,
                    seating: &self.seating,
                    shared_caches: &self.shared_caches,
                    declarations: &self.declarations,
                    roots: &self.roots,
                    engine: &self.engine,
                    home: &self.home,
                    pool: &self.pool,
                },
                store,
            )
        }

        pub(in super::super) fn policy<'a>(
            &'a self,
            store: Option<&'a PolicyStore>,
        ) -> CachePolicy<'a> {
            self.try_policy(store).unwrap()
        }

        pub(in super::super) fn create_tagged_dir(&self, root: &str, relative: &str) -> PathBuf {
            let dir = self.roots.granted.join(root).join(relative);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("CACHEDIR.TAG"), CACHEDIR_TAG_CONTENT).unwrap();
            fs::write(dir.join("payload.bin"), b"cache-data").unwrap();
            dir
        }

        pub(in super::super) fn root_str(&self, root: &str) -> String {
            self.roots
                .granted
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
            let state = SeatRunnerState {
                last_state: RunnerState::Idle,
                ..SeatRunnerState::default()
            };
            write_seat_state(&self.home, sid.as_str(), &state).unwrap();
            sid
        }

        pub(in super::super) fn end_seat(&mut self, sid: &SeatId) {
            self.engine.close_seat(sid).unwrap();
        }

        pub(in super::super) fn enroll_clean(
            &self,
            targets: &[TargetSpec],
        ) -> (PolicyStore, PolicyAnchor) {
            let observer = StaticObserver(clean_consumers());
            let EnrollOutcome::Enrolled { store, anchor } =
                self.policy(None).enroll(targets, &[], &observer)
            else {
                panic!("expected Enrolled");
            };
            (store, anchor)
        }

        pub(in super::super) fn reopen_engine(&self) -> Engine<SqliteTrailStore, ManualClock> {
            let db = self
                .home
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

        pub(in super::super) fn add_other_grantee_files(
            &mut self,
            grantee: &str,
            root: &str,
            mode: FilesGrantMode,
        ) {
            self.roster.grants.insert(
                grantee.to_owned(),
                GranteeGrants {
                    files: vec![FilesGrantDecl {
                        root: root.to_owned(),
                        mode,
                    }],
                    ..GranteeGrants::default()
                },
            );
        }

        pub(in super::super) fn add_process_grant(&mut self, grantee: &str, executable: &str) {
            let entry = self.roster.grants.entry(grantee.to_owned()).or_default();
            entry.process.push(ProcessGrantDecl {
                executable: executable.to_owned(),
                args: Vec::new(),
                prefix: true,
            });
        }

        pub(in super::super) fn write_staged_ready(&self, seat: &str) {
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
            write_staged(&self.home, seat, &Staged::Ready(Box::new(ready)));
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

    fn init_dirs(home: &InstallationHome) -> WorldRoots {
        fs::create_dir_all(&home.config_dir).unwrap();
        fs::create_dir_all(&home.share_dir).unwrap();
        fs::create_dir_all(&home.state_dir).unwrap();
        let granted = home.state_dir.join("roots");
        fs::create_dir_all(granted.join("cache")).unwrap();
        WorldRoots {
            config: home.config_dir.clone(),
            granted,
            artifacts: home.share_dir.join("artifacts"),
        }
    }

    fn default_spec() -> InstallationSpec {
        let grants = json!({
            "guild": {
                "roots": [{ "root": "cache" }],
                "files": [
                    { "root": "config", "mode": "read" },
                    { "root": "cache", "mode": "read-write" }
                ]
            }
        });
        let raw = format!(
            r#"{{
              "format":"telar.spec/1","name":"demo",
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

    fn default_seating() -> SeatingConfig {
        let mut seating = SeatingConfig::default();
        seating.roles.insert(
            String::from("worker"),
            RoleSeatingConfig {
                profiles: vec![ProfileConfig {
                    runtime: String::from("telar.std/runtime/acp/1"),
                    account: String::from("acct-a"),
                    group: None,
                    cfg: BTreeMap::new(),
                }],
                ..RoleSeatingConfig::default()
            },
        );
        seating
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

    pub(in super::super) fn clean_consumers() -> ObservedConsumers {
        ObservedConsumers {
            baseline: Some(BaselineStatus::ProvenClean),
            process_confinement: Confinement::Unconfined,
            ..ObservedConsumers::default()
        }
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
            paid_ordinal: Some(1),
            route: String::from("worker/acct-a"),
            worker_outputs: Vec::new(),
        }
    }

    pub(in super::super) fn handoff_req(targets: Vec<TargetSpec>, op: &str) -> HandoffRequest {
        HandoffRequest {
            targets,
            operation: op.to_owned(),
            worker_outputs: Vec::new(),
        }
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

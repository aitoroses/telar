use super::capability::InstallationProvenance;
use super::physical::PhysicalWitness;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use telar_powers::files::Outcome;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum DenyReason {
    UnauthorizedGrant(String),
    UndeclaredPath(String),
    InvalidSeatSpelling(String),
    OverlappingFilesGrant {
        grantee: String,
        root: String,
    },
    OverlappingPluginAccess(String),
    UnconfinedProcessAccess {
        grantee: String,
        executable: String,
    },
    UnmediatedHostOverlap(String),
    UncoveredWorkerOutput(String),
    NonParticipatingPublisher(String),
    UnknownReach(String),
    UnknownBaseline(String),
    GenerationMismatch {
        path: String,
        expected: u64,
        actual: u64,
    },
    SeatUnderPathForbidden(String),
    OutOfOrderSeatLock(String),
    InvalidTarget(String),
    StoreMismatch(String),
    RetireRejected(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum DeferReason {
    MissingOwner(String),
    ActiveOwner(String),
    LostSeatState(String),
    SeatNotSettled { seat: String, detail: String },
    SeatHasLease(String),
    SeatHeld(String),
    SeatReserved(String),
    SeatPoolActive(String),
    SeatContended(String),
    PathContended(String),
    OutstandingUse { attempt: String, detail: String },
    PendingHandoff(String),
    SurvivingChild { launch_id: String, detail: String },
    RetainedDescriptor { holder: String, path: String },
    PendingStart(String),
    PriorObligationsRemain(usize),
    IncompleteRouteCoverage(String),
    AmbiguousBinding(String),
    EnrolledStateChanged(String),
    EnrollmentUnvalidated(String),
    MembershipChanged(String),
    StaleObservation(String),
    WriterUnavailable(String),
    WriterContended(String),
    RetireDeferred(String),
    Io(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum PolicyOutcome {
    Deferred(DeferReason),
    Denied(DenyReason),
}

#[derive(Debug)]
pub(in super::super) enum PolicyDecision<T> {
    EmptyPass,
    Admitted(T),
    Deferred(DeferReason),
    Denied(DenyReason),
}

impl<T> From<PolicyOutcome> for PolicyDecision<T> {
    fn from(outcome: PolicyOutcome) -> Self {
        match outcome {
            PolicyOutcome::Deferred(r) => Self::Deferred(r),
            PolicyOutcome::Denied(r) => Self::Denied(r),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct TargetSpec {
    pub grantee: String,
    pub root: String,
    pub relative: String,
    pub expected_generation: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "kebab-case")]
pub(in super::super) enum Subject {
    Seat(String),
    Publisher(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct WorkerOutput {
    pub label: String,
    pub path: PathBuf,
    pub base: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum RouteOutputSet {
    Unknown(String),
    Complete {
        pinned_cwd: PathBuf,
        confinement: Confinement,
        outputs: Vec<WorkerOutput>,
    },
}

#[derive(Debug, Clone)]
pub(in super::super) struct SharedUseRequest {
    pub targets: Vec<TargetSpec>,
    pub subject: Subject,
    pub purpose: String,
    pub attempt_id: String,
    pub launch_id: String,
    pub paid_ordinal: Option<u64>,
    pub route: String,
    pub worker_outputs: Vec<WorkerOutput>,
}

#[derive(Debug, Clone)]
pub(in super::super) struct HandoffRequest {
    pub targets: Vec<TargetSpec>,
    pub operation: String,
    pub worker_outputs: Vec<WorkerOutput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum HandoffAction {
    Abort,
    Transfer,
    LeavePending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum BaselineStatus {
    ProvenClean,
    Unknown(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in super::super) enum Confinement {
    #[default]
    Unconfined,
    ProvenConfined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Mediation {
    Mediated,
    Unmediated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum PublisherParticipation {
    Participates,
    CannotParticipate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in super::super) enum PublisherState {
    #[default]
    Active,
    Exited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum WeakExitSignal {
    ElapsedTime,
    ProcessListAbsent,
    PidFileMissing,
    ParentMissing,
    FlockAvailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum ExitProof {
    NoSpawnProven {
        attempt_id: String,
        launch_id: String,
        grant: String,
        paths: BTreeMap<(String, String), u64>,
    },
    GroupAndDescriptorsExited {
        attempt_id: String,
        launch_id: String,
        grant: String,
        paths: BTreeMap<(String, String), u64>,
    },
    UnverifiedSignal {
        attempt_id: String,
        launch_id: String,
        grant: String,
        signal: WeakExitSignal,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct PendingResolution {
    pub operation: String,
    pub grant: String,
    pub generations: BTreeMap<(String, String), u64>,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct PluginAccess {
    pub piece: String,
    pub grantee: String,
    pub root: String,
    pub mediated: Mediation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct PublisherEntry {
    pub id: String,
    pub participation: PublisherParticipation,
    pub state: PublisherState,
    pub reachable_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct PendingStart {
    pub subject: Subject,
    pub route: String,
    pub paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct TerminalHold {
    pub seat: String,
    pub surface: String,
    pub paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct RetainedDescriptor {
    pub holder: String,
    pub launch_id: Option<String>,
    pub path: PathBuf,
    pub witness: Option<PhysicalWitness>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum ChildRetainedObjects {
    Unknown,
    Proven(Vec<PhysicalWitness>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct SurvivingChild {
    pub launch_id: String,
    pub seat: Option<String>,
    pub prospective_outputs: Vec<PathBuf>,
    pub retained_objects: ChildRetainedObjects,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in super::super) struct ObservedConsumers {
    pub provenance: Option<InstallationProvenance>,
    pub revision: u64,
    pub baseline: Option<BaselineStatus>,
    pub process_confinement: Confinement,
    pub unknown_reach: Option<String>,
    pub plugin_accesses: Vec<PluginAccess>,
    pub publishers: Vec<PublisherEntry>,
    pub pending_starts: Vec<PendingStart>,
    pub terminal_holds: Vec<TerminalHold>,
    pub retained_descriptors: Vec<RetainedDescriptor>,
    pub surviving_children: Vec<SurvivingChild>,
    pub exit_proofs: Vec<ExitProof>,
    pub pending_resolutions: Vec<PendingResolution>,
    pub extra_route_seats: BTreeSet<String>,
    pub seat_routes: BTreeMap<String, RouteOutputSet>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in super::super) struct ContinuityToken {
    pub domain_id: String,
    pub identity_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in super::super) struct AttemptEvidence {
    pub format: String,
    pub installation_generation: String,
    pub enrollment_digest: String,
    pub attempt_id: String,
    pub grant: String,
    pub subject: Subject,
    pub purpose: String,
    pub launch_id: String,
    pub paid_ordinal: Option<u64>,
    pub route: String,
    pub keys: BTreeMap<String, String>,
    pub generations: BTreeMap<String, u64>,
    pub witnesses: BTreeMap<String, PhysicalWitness>,
    #[serde(default)]
    pub continuity: Option<ContinuityToken>,
}

pub(in super::super) trait PolicyObserver {
    fn snapshot(&self) -> Result<ObservedConsumers, DeferReason>;

    fn controlled_handle_id(&self) -> Option<u64> {
        None
    }
}

#[derive(Debug, Clone)]
pub(in super::super) struct StaticObserver(pub ObservedConsumers);

impl PolicyObserver for StaticObserver {
    fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
        Ok(self.0.clone())
    }
}

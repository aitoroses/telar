#[cfg(test)]
mod tests {
    include!("common/mod.rs");

    use std::collections::hash_map::DefaultHasher;
    use std::collections::{BTreeMap, BTreeSet, HashSet};
    use std::hash::{Hash, Hasher};
    use std::num::NonZeroUsize;
    use std::sync::OnceLock;
    use std::{panic, thread};
    use telar_core::case::{
        CasePhase, CaseSnapshot, DebtSubject::State, Engine, EngineError, OpenDebt,
        RoleAvailability, replay_from_store,
    };
    use telar_core::protocol::{
        BoundKey, CaseId, DataMap, ExactJson, InstallationSpec, NonEmptyString, ProtocolName,
        RoleName, StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::{SeatBinding, SeatId, SeatRecord};
    use telar_core::trail::{BoundResolutionKind, Fact};
    use telar_core::world::{
        GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendSubject, SendVerdict,
    };

    const SPEC: &str = include_str!("fixtures/guild-like.spec.json");
    const SHALLOW: usize = 3;
    const DEEP: usize = 6;
    const REACHED: &[&str] = &[
        "bound debt",
        "bound debt while closing",
        "cancelled parent of a child",
        "closed parent of a child",
        "owner away",
        "bound held",
        "held bound refused",
        "message delivered",
        "message withheld",
    ];

    type Eng = Engine<TestStore, ManualClock>;
    type Payload = &'static [(&'static str, &'static str)];

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Who {
        Cos,
        Owner,
        Lead,
    }

    #[derive(Debug, Clone, Copy)]
    enum Op {
        Answer(usize, Who, Payload),
        Cancel(usize),
        Owner(RoleAvailability),
    }

    const HOLD: Payload = &[("_tag", "Hold"), ("rationale", "wait")];
    const ABORT: Payload = &[("_tag", "Abort"), ("reason", "stop")];

    const ANSWERS: &[(Who, Payload)] = &[
        (Who::Cos, &[("_tag", "Note"), ("text", "n")]),
        (Who::Cos, &[("_tag", "Order"), ("project", "alpha")]),
        (Who::Cos, &[("_tag", "AskOps"), ("msg", "q")]),
        (Who::Cos, &[("_tag", "AskMoney"), ("msg", "q")]),
        (Who::Cos, &[("_tag", "DecideSpend"), ("outcome", "ok")]),
        (Who::Cos, &[("_tag", "ResolveDecision"), ("outcome", "ok")]),
        (Who::Cos, &[("_tag", "Close")]),
        (Who::Cos, &[("reason", "more")]),
        (Who::Cos, HOLD),
        (Who::Cos, ABORT),
        (Who::Owner, &[("_tag", "UserReply"), ("reply", "r")]),
        (Who::Owner, &[("_tag", "ResolveDecision"), ("outcome", "y")]),
        (Who::Owner, &[("_tag", "DecideSpend"), ("outcome", "ok")]),
        (Who::Lead, &[("_tag", "Escalate"), ("area", "alpha")]),
        (Who::Lead, &[("_tag", "OutcomeResult")]),
        (Who::Lead, HOLD),
        (Who::Lead, ABORT),
    ];

    struct World {
        eng: Eng,
        seats: [SeatId; 3],
    }

    impl World {
        fn seat(&self, who: Who) -> &SeatId {
            match who {
                Who::Cos => &self.seats[0],
                Who::Owner => &self.seats[1],
                Who::Lead => &self.seats[2],
            }
        }

        fn case(&self, index: usize) -> CaseId {
            self.eng.snapshots().keys().nth(index).cloned().unwrap()
        }
    }

    fn payload(pairs: Payload) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), ExactJson::String((*v).to_owned())))
            .collect()
    }

    fn role(name: &str) -> RoleName {
        RoleName::new(name).unwrap()
    }

    fn who_of(role: &RoleName) -> Option<Who> {
        match role.as_str() {
            "cos" => Some(Who::Cos),
            "owner" => Some(Who::Owner),
            "lead" => Some(Who::Lead),
            _ => None,
        }
    }

    struct DenyOddMessages;

    impl SendGate for DenyOddMessages {
        fn decide(&mut self, input: &SendInput) -> Result<SendVerdict, GateError> {
            let odd = matches!(&input.subject, SendSubject::Message { message, .. }
                if message.as_str().ends_with(['1', '3', '5', '7', '9']));
            if !odd {
                return Ok(SendVerdict::Allow);
            }
            let reason = NonEmptyString::new("odd message").map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?;
            Ok(SendVerdict::Deny { reason })
        }
    }

    fn start() -> World {
        static ADMITTED: OnceLock<InstallationSpec> = OnceLock::new();
        let spec = ADMITTED
            .get_or_init(|| {
                let hooked = SPEC.replacen('{', r#"{"hooks":{"send":"guild.send"},"#, 1);
                StoredInstallationSpec::from_json_str(&hooked)
                    .unwrap()
                    .admit()
                    .unwrap()
            })
            .clone();
        let clock = ManualClock::new(TimestampMs::new(100));
        let mut eng = Engine::new(
            spec,
            TestStore::default(),
            clock,
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), Some(Box::new(DenyOddMessages))),
        )
        .unwrap();
        let area = payload(&[("area", "alpha")]);
        eng.open_case(&ProtocolName::new("conv").unwrap(), area)
            .unwrap();
        let scope = SeatBinding::Scope {
            scope: NonEmptyString::new("alpha").unwrap(),
        };
        let bindings = [
            ("cos", SeatBinding::All),
            ("owner", SeatBinding::All),
            ("lead", scope),
        ];
        let seats = bindings.map(|(r, b)| eng.bind_seat(role(r), b).unwrap().seat_id);
        World { eng, seats }
    }

    fn apply(w: &mut World, op: Op) -> Result<Vec<Entry>, EngineError> {
        match op {
            Op::Answer(i, who, p) => {
                let case = w.case(i);
                let seat = w.seat(who).clone();
                w.eng
                    .admit_answer(&case, &seat, State, &payload(p))
                    .and_then(|admitted| w.eng.submit_answer(&seat, admitted))
            }
            Op::Cancel(i) => w.eng.cancel_case(&w.case(i), String::from("stop")),
            Op::Owner(a) => w.eng.set_role_availability(role("owner"), a, None),
        }
    }

    fn build(path: &[Op]) -> World {
        let mut w = start();
        for op in path {
            drop(apply(&mut w, *op));
        }
        w
    }

    fn ops(w: &World) -> Vec<Op> {
        let cases = w.eng.snapshots().len();
        let mut out = vec![
            Op::Owner(RoleAvailability::Away),
            Op::Owner(RoleAvailability::Available),
        ];
        for i in 0..cases {
            out.extend(ANSWERS.iter().map(|(who, p)| Op::Answer(i, *who, p)));
            out.push(Op::Cancel(i));
        }
        out
    }

    fn describe(w: &World, op: Op) -> String {
        match op {
            Op::Answer(i, who, p) => format!("{who:?} answers {p:?} on {}", w.case(i)),
            Op::Cancel(i) => format!("cancel {}", w.case(i)),
            Op::Owner(a) => format!("owner becomes {a:?}"),
        }
    }

    fn story(path: &[Op]) -> String {
        let mut w = start();
        let mut steps = vec![String::from(
            "open conv area=alpha; seat cos, owner, lead@alpha",
        )];
        for op in path {
            steps.push(describe(&w, *op));
            drop(apply(&mut w, *op));
        }
        steps.join("\n  then ")
    }

    fn violated(property: &str, detail: &str, path: &[Op]) -> ! {
        panic!("{property} violated: {detail}\n  {}", story(path))
    }

    fn key(eng: &Eng) -> u64 {
        let mut h = DefaultHasher::new();
        let debts: Vec<_> = eng.snapshots().keys().map(|c| eng.debts(c)).collect();
        let held = held(&eng.store().read_all().unwrap());
        let state = (
            eng.snapshots(),
            eng.seats(),
            eng.role_availability(),
            debts,
            held,
        );
        format!("{state:?}").hash(&mut h);
        h.finish()
    }

    fn check_replay(w: &World, path: &[Op]) {
        let fail = |d: &str| violated("live-replay agreement", d, path);
        let world = replay_from_store(w.eng.store(), w.eng.validators())
            .unwrap_or_else(|e| fail(&format!("replay refused the trail: {e}")));
        let eng = &w.eng;
        if world.cases() != &eng.snapshots() || world.seats() != eng.seats() {
            fail("cases or seats differ");
        }
        if world.role_availability() != eng.role_availability() {
            fail("role availability differs");
        }
        if world.awaited_checks() != eng.awaited_checks() {
            fail("awaited checks differ");
        }
        for c in eng.snapshots().keys() {
            if world.debts(c) != eng.debts(c).as_slice() {
                fail(&format!("debts of {c} differ"));
            }
        }
        for s in eng.seats().keys() {
            let same_view = world.seat_view(s) == eng.seat_view(s).as_ref();
            if world.seat_debts(s) != eng.seat_debts(s).as_slice() || !same_view {
                fail(&format!("seat {s} debts or view differ"));
            }
        }
    }

    const fn ended(phase: CasePhase) -> bool {
        matches!(phase, CasePhase::Closed | CasePhase::Cancelled)
    }

    fn descendants(eng: &Eng, root: &CaseId) -> Vec<CaseSnapshot> {
        let all = eng.snapshots();
        let mut ids = BTreeSet::from([root.clone()]);
        let mut out = Vec::new();
        for snap in all.values() {
            if snap.parent().is_some_and(|p| ids.contains(p)) {
                ids.insert(snap.id().clone());
                out.push(snap.clone());
            }
        }
        out
    }

    fn check_children(eng: &Eng, path: &[Op]) {
        for snap in eng.snapshots().values() {
            if snap.phase() == CasePhase::FinalPendingEffects {
                let d = format!("{} rests with effects pending", snap.id());
                violated("children end first", &d, path);
            }
            if !ended(snap.phase()) {
                continue;
            }
            if let Some(open) = descendants(eng, snap.id())
                .iter()
                .find(|c| !ended(c.phase()))
            {
                let d = format!("{} ended while {} is open", snap.id(), open.id());
                violated("children end first", &d, path);
            }
        }
    }

    type Called = Result<Vec<Entry>, EngineError>;

    struct Before {
        trail: Vec<StoredEntry>,
        cases: BTreeMap<CaseId, CaseSnapshot>,
        seats: BTreeMap<SeatId, SeatRecord>,
        available: BTreeMap<RoleName, bool>,
        debts: Vec<Vec<OpenDebt>>,
        bound_owner: Vec<(CaseId, Who)>,
        held: BTreeSet<(CaseId, BoundKey)>,
    }

    fn all_debts(eng: &Eng) -> Vec<Vec<OpenDebt>> {
        eng.snapshots().keys().map(|c| eng.debts(c)).collect()
    }

    fn facts(trail: &[StoredEntry]) -> Vec<Fact> {
        let checked = trail.iter().map(|e| e.clone().check().unwrap());
        checked.map(|e| e.fact().clone()).collect()
    }

    fn held(trail: &[StoredEntry]) -> BTreeSet<(CaseId, BoundKey)> {
        let mut out = BTreeSet::new();
        for fact in facts(trail) {
            if let Fact::BoundResolved {
                case_id,
                bound,
                resolution: BoundResolutionKind::Hold,
                ..
            } = fact
            {
                out.insert((case_id, bound));
            }
        }
        out
    }

    impl Before {
        fn of(eng: &Eng) -> Self {
            let bound_owner = eng
                .snapshots()
                .keys()
                .flat_map(|c| eng.debts(c).into_iter().map(move |d| (c.clone(), d)))
                .filter(|(_, d)| d.shape().is_bound_resolution())
                .filter_map(|(c, d)| who_of(d.role()).map(|w| (c, w)))
                .collect();
            let trail = eng.store().read_all().unwrap();
            Self {
                held: held(&trail),
                trail,
                cases: eng.snapshots(),
                seats: eng.seats().clone(),
                available: eng.role_availability().clone(),
                debts: all_debts(eng),
                bound_owner,
            }
        }
    }

    fn check_batch(before: &Before, after: &[StoredEntry], res: &Called, path: &[Op]) {
        let fail = |d: &str| violated("one batch per call", d, path);
        if after.get(..before.trail.len()) != Some(before.trail.as_slice()) {
            fail("an earlier trail entry changed or vanished");
        }
        let added = after.get(before.trail.len()..).unwrap_or_default();
        let batches: BTreeSet<_> = added.iter().map(|e| e.batch_id.as_str()).collect();
        let reused = |e: &StoredEntry| batches.contains(e.batch_id.as_str());
        if batches.len() > 1 || before.trail.iter().any(reused) {
            fail(&format!("appended entries span batches {batches:?}"));
        }
        let reported: Vec<_> = match res {
            Ok(entries) | Err(EngineError::BoundReached { entries, .. }) => entries.as_slice(),
            Err(_) => &[],
        }
        .iter()
        .map(Entry::to_stored)
        .collect();
        match (res.is_ok(), added == reported.as_slice()) {
            (true, false) => fail("accepted call reported other entries than it appended"),
            (false, false) => violated(
                "refusal changes nothing",
                "it appended other than its entries",
                path,
            ),
            (true, true) if added.is_empty() => fail("accepted call appended nothing"),
            (true | false, true) => {}
        }
    }

    fn check_refusal(before: &Before, w: &World, err: &EngineError, path: &[Op]) {
        if matches!(
            err.code(),
            "STORE_ERROR" | "REPLAY_ERROR" | "STEP_LOOP_LIMIT"
        ) {
            violated("engine consistency", &err.to_string(), path);
        }
        let eng = &w.eng;
        let changed = before.cases != eng.snapshots()
            || &before.seats != eng.seats()
            || &before.available != eng.role_availability()
            || before.debts != all_debts(eng);
        let appended =
            !matches!(err, EngineError::BoundReached { entries, .. } if !entries.is_empty());
        if changed && appended {
            violated("refusal changes nothing", &err.to_string(), path);
        }
    }

    fn owes_bound(eng: &Eng, case: &CaseId) -> bool {
        let debts = eng.debts(case);
        debts.iter().any(|d| d.shape().is_bound_resolution())
    }

    fn check_bound(before: &Before, w: &World, op: Op, res: &Called, path: &[Op]) {
        let Op::Answer(i, who, p) = op else { return };
        let case = w.case(i);
        if !before.bound_owner.contains(&(case.clone(), who)) || (p != HOLD && p != ABORT) {
            return;
        }
        if let Err(e) = res {
            violated("bound debt is payable", &format!("{e}"), path);
        }
        if p == HOLD && owes_bound(&w.eng, &case) {
            violated(
                "bound debt is payable",
                &format!("Hold left the debt on {case}"),
                path,
            );
        }
        let cancelled = |s: &CaseSnapshot| s.phase() == CasePhase::Cancelled;
        let tree_cancelled = w.eng.snapshot(&case).is_some_and(cancelled)
            && descendants(&w.eng, &case).iter().all(|s| ended(s.phase()));
        if p == ABORT && !tree_cancelled {
            let d = format!("abort left part of the {case} tree open");
            violated("bound debt is payable", &d, path);
        }
    }

    fn check_locks(before: &Before, after: &[StoredEntry], path: &[Op]) {
        let added = after.get(before.trail.len()..).unwrap_or_default();
        for fact in facts(added) {
            if let Fact::BoundLimitReached { case_id, bound, .. } = fact
                && before.held.contains(&(case_id.clone(), bound.clone()))
            {
                let d = format!("held bound {bound:?} on {case_id} reached its limit again");
                violated("bound debt is payable", &d, path);
            }
        }
    }

    fn check_call(before: &Before, w: &World, op: Op, res: &Called, path: &[Op]) {
        let after = w.eng.store().read_all().unwrap();
        check_batch(before, &after, res, path);
        check_bound(before, w, op, res, path);
        check_locks(before, &after, path);
        if let Err(e) = res {
            check_refusal(before, w, e, path);
        }
    }

    fn call_labels(before: &Before, op: Op, res: &Called) -> Vec<&'static str> {
        let Op::Answer(i, who, p) = op else {
            return Vec::new();
        };
        let held = before
            .held
            .iter()
            .any(|(c, _)| before.cases.keys().nth(i) == Some(c));
        let owed = before
            .bound_owner
            .iter()
            .any(|(c, w)| *w == who && before.cases.keys().nth(i) == Some(c));
        let refused = matches!(res, Err(EngineError::BoundReached { .. }));
        [
            (owed && p == HOLD && res.is_ok(), "bound held"),
            (held && refused, "held bound refused"),
        ]
        .into_iter()
        .filter_map(|(hit, label)| hit.then_some(label))
        .collect()
    }

    struct Search {
        seen: HashSet<u64>,
        reached: BTreeSet<&'static str>,
    }

    struct Found {
        key: Option<u64>,
        path: Vec<Op>,
        labels: Vec<&'static str>,
    }

    fn assert_reached(search: &Search, wanted: &[&str]) {
        let missing: Vec<_> = wanted
            .iter()
            .filter(|w| !search.reached.contains(*w))
            .collect();
        assert!(missing.is_empty(), "exploration never reached {missing:?}");
    }

    fn labels(snap: &CaseSnapshot, eng: &Eng) -> Vec<&'static str> {
        let all = eng.snapshots();
        let bound = eng
            .debts(snap.id())
            .iter()
            .any(|d| d.shape().is_bound_resolution());
        let closing = snap.state().as_str() == "closing";
        let parent = snap.parent().and_then(|p| all.get(p));
        let parent_is = |phase| parent.is_some_and(|p| p.phase() == phase);
        [
            (bound, "bound debt"),
            (bound && closing, "bound debt while closing"),
            (
                parent_is(CasePhase::Cancelled),
                "cancelled parent of a child",
            ),
            (parent_is(CasePhase::Closed), "closed parent of a child"),
        ]
        .into_iter()
        .filter_map(|(hit, label)| hit.then_some(label))
        .collect()
    }

    fn world_labels(eng: &Eng) -> Vec<&'static str> {
        let away = eng.role_availability().values().any(|available| !available);
        let trail = facts(&eng.store().read_all().unwrap());
        let delivered = trail.iter().any(|f| matches!(f, Fact::MessageDelivered(_)));
        let withheld = trail
            .iter()
            .any(|f| matches!(f, Fact::MessageWithheld { .. }));
        let cases = eng.snapshots().into_values().flat_map(|c| labels(&c, eng));
        cases
            .chain(away.then_some("owner away"))
            .chain(delivered.then_some("message delivered"))
            .chain(withheld.then_some("message withheld"))
            .collect()
    }

    fn expand(path: &[Op], seen: &HashSet<u64>) -> Vec<Found> {
        let mut w = build(path);
        let before = Before::of(&w.eng);
        let mut found = Vec::new();
        for op in ops(&w) {
            let res = apply(&mut w, op);
            let mut trail = path.to_vec();
            trail.push(op);
            check_call(&before, &w, op, &res, &trail);
            let labels = call_labels(&before, op, &res);
            if before.trail.len() == w.eng.store().read_all().unwrap().len() {
                found.push(Found {
                    key: None,
                    path: trail,
                    labels,
                });
                continue;
            }
            check_replay(&w, &trail);
            let key = key(&w.eng);
            let fresh = !seen.contains(&key);
            if fresh {
                check_children(&w.eng, &trail);
            }
            let labels = [labels, world_labels(&w.eng)].concat();
            let key = fresh.then_some(key);
            found.push(Found {
                key,
                path: trail,
                labels,
            });
            w = build(path);
        }
        found
    }

    fn expand_all(part: &[Vec<Op>], seen: &HashSet<u64>) -> Vec<Found> {
        part.iter().flat_map(|p| expand(p, seen)).collect()
    }

    fn expand_level(frontier: &[Vec<Op>], seen: &HashSet<u64>) -> Vec<Found> {
        let workers = thread::available_parallelism().map_or(1, NonZeroUsize::get);
        let chunk = frontier.len().div_ceil(workers).max(1);
        thread::scope(|scope| {
            let mut handles = Vec::new();
            for part in frontier.chunks(chunk) {
                handles.push(scope.spawn(move || expand_all(part, seen)));
            }
            let joined = handles.into_iter().map(thread::ScopedJoinHandle::join);
            joined
                .flat_map(|r| r.unwrap_or_else(|e| panic::resume_unwind(e)))
                .collect()
        })
    }

    fn advance(search: &mut Search, frontier: &[Vec<Op>]) -> Vec<Vec<Op>> {
        let mut next = Vec::new();
        for found in expand_level(frontier, &search.seen) {
            search.reached.extend(found.labels);
            if found.key.is_some_and(|k| search.seen.insert(k)) {
                next.push(found.path);
            }
        }
        next
    }

    fn explore(depth: usize) -> Search {
        let root = start();
        check_replay(&root, &[]);
        let mut search = Search {
            seen: HashSet::from([key(&root.eng)]),
            reached: BTreeSet::new(),
        };
        let mut frontier = vec![Vec::new()];
        for _ in 0..depth {
            frontier = advance(&mut search, &frontier);
        }
        search
    }

    #[test]
    fn every_call_sequence_keeps_the_engine_promises() {
        let search = explore(SHALLOW);
        assert_reached(
            &search,
            &[
                "bound debt",
                "cancelled parent of a child",
                "message delivered",
                "message withheld",
            ],
        );
    }

    #[test]
    #[ignore = "deep run in release: just formal"]
    fn every_deeper_call_sequence_keeps_the_engine_promises() {
        let search = explore(DEEP);
        assert_reached(&search, REACHED);
    }
}

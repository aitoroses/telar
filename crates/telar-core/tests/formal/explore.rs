#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::cell::{Cell, RefCell};
    use std::collections::hash_map::DefaultHasher;
    use std::collections::{BTreeMap, BTreeSet, HashSet};
    use std::hash::{Hash, Hasher};
    use std::iter::successors;
    use std::num::NonZeroUsize;
    use std::rc::Rc;
    use std::sync::{Mutex, OnceLock, PoisonError};
    use std::{env, panic, thread};
    use telar_core::case::ReadScope;
    use telar_core::case::{
        Admission, Candidate, CasePhase, CaseSnapshot, DebtSubject, DebtSubject::State, Engine,
        EngineError, MessageMove, OpenDebt, OpenReceipt, ReceiptKind, RoleAvailability,
        SendMessageRequest, replay_from_store,
    };
    use telar_core::protocol::RulesHash;
    use telar_core::protocol::{
        BoundKey, CaseId, DataMap, ExactJson, FactId, FieldName, InstallationSpec, MessageKindName,
        NeedSpec, NonEmptyString, ProtocolName, ProtocolSpec, RoleName, StoredInstallationSpec,
        ValidatorRegistry, validate_data_map,
    };
    use telar_core::seat::{SeatId, SeatKey, SeatRecord, ViewKind};
    use telar_core::trail::StoredRulesArtifact;
    use telar_core::trail::{
        BoundResolutionKind, Entry, Fact, MemoryTrailStore, MessageOrigin, MissActionKind,
        StoredEntry, TrailStore,
    };
    use telar_core::world::{
        GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendOrigin, SendSubject,
        SendVerdict, TimestampMs,
    };

    const SPEC: &str = include_str!("../fixtures/guild-like.spec.json");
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
        "shown debt paid",
        "hidden authorization refused",
        "hidden any authorization refused",
        "any authorization paid by its other branch",
        "hidden final step refused",
        "two-mover state waits on each role",
    ];
    const ACK_REACHED: &[&str] = &[
        "message delivered",
        "message withheld",
        "miss redelivered",
        "miss opened a case",
        "miss case under an ended case",
        "withheld then delivered",
        "receipt on a closed case",
        "receipt refused undelivered",
        "parent followed its child",
        "copied input re-staged",
        "direct message withheld",
        "late seat caught up",
        "withheld receipt reopened",
        "shown debt paid",
        "hidden receipt refused",
    ];
    const BLIND_REACHED: &[&str] = &[
        "blind case answered by its case seat",
        "blind case refused another seat",
        "listed send moved",
        "locked send refused",
        "conjoined variant refused",
        "other-role send keeps waiting",
        "rules adopted",
    ];
    const CASES_REACHED: &[&str] = &[
        "case waits on an open case",
        "case released after its cases ended",
        "case released after a cancel",
        "case held by an unknown case",
        "case held by a listed case still open",
        "step cancelled open children",
    ];
    const START: i64 = 100;
    const WITHIN: i64 = 10;
    const LATE: i64 = 110;
    const MISSES: usize = 2;

    type Eng = Engine<MemoryTrailStore, ManualClock>;
    type Payload = &'static [(&'static str, &'static str)];

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Who {
        Cos,
        Owner,
        Lead,
        Reader,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Receipt {
        Read,
        Ack,
        Stranger,
        Late,
    }

    #[derive(Debug, Clone, Copy)]
    enum Edge {
        Before,
        At,
        After,
    }

    impl Edge {
        const fn offset(self) -> i64 {
            match self {
                Self::Before => -1,
                Self::At => 0,
                Self::After => 1,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Profile {
        Base,
        Acks,
        Blind,
        Cases,
    }

    #[derive(Debug, Clone, Copy)]
    enum Op {
        Start(Profile),
        Answer(usize, Who, Payload),
        Cancel(usize),
        Owner(RoleAvailability),
        Receipt(usize, Receipt),
        Wait,
        Tick(Edge),
        Send,
        Bind,
        Rules(Who),
    }

    const HOLD: Payload = &[("_tag", "Hold"), ("rationale", "wait")];
    const ABORT: Payload = &[("_tag", "Abort"), ("reason", "stop")];
    const WAIVE: Payload = &[("_tag", "Waive")];
    const ABANDON: Payload = &[("_tag", "Abandon")];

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
        (Who::Owner, WAIVE),
        (Who::Owner, ABANDON),
        (Who::Lead, &[("_tag", "Escalate"), ("area", "alpha")]),
        (Who::Lead, &[("_tag", "OutcomeResult")]),
        (Who::Lead, HOLD),
        (Who::Lead, ABORT),
    ];

    const ACK_ANSWERS: &[(Who, Payload)] = &[
        (Who::Cos, &[("_tag", "AskOps"), ("msg", "q")]),
        (Who::Cos, &[("_tag", "AskMoney"), ("msg", "q")]),
        (Who::Cos, &[("_tag", "Close")]),
        (Who::Cos, &[("reason", "more")]),
        (Who::Owner, &[("_tag", "UserReply"), ("reply", "r")]),
    ];
    const BLIND_ANSWERS: &[(Who, Payload)] = &[
        (Who::Cos, &[("_tag", "AskOps"), ("msg", "q")]),
        (Who::Cos, &[("_tag", "Order"), ("project", "alpha")]),
        (Who::Owner, &[("_tag", "UserReply"), ("reply", "r")]),
        (Who::Reader, &[("_tag", "UserReply"), ("reply", "r")]),
        (Who::Owner, &[("_tag", "Close")]),
        (Who::Reader, &[("_tag", "Close")]),
        (Who::Lead, &[("_tag", "Escalate"), ("area", "alpha")]),
        (Who::Cos, HOLD),
        (Who::Cos, LEFT),
        (Who::Cos, RIGHT),
    ];
    const BLIND_OPS: [Op; 3] = [Op::Send, Op::Rules(Who::Cos), Op::Rules(Who::Lead)];
    const CASES_ANSWERS: &[(Who, Payload)] = &[
        (Who::Cos, &[("_tag", "Order"), ("project", "alpha")]),
        (Who::Owner, &[("_tag", "Withdraw")]),
        (Who::Lead, &[("_tag", "Follow"), ("ref", "c-000002")]),
        (Who::Lead, &[("_tag", "Follow"), ("ref", "c-000003")]),
        (Who::Lead, &[("_tag", "Follow"), ("ref", "c-000099")]),
        (Who::Lead, &[("_tag", "OutcomeResult")]),
    ];
    const LEFT: Payload = &[("_tag", "Left")];
    const RIGHT: Payload = &[("_tag", "Right")];
    type Placed = (usize, Who, Payload);
    const ACK_NESTING: &[Placed] = &[
        (0, Who::Cos, &[("_tag", "Order"), ("project", "alpha")]),
        (1, Who::Lead, &[("_tag", "Escalate"), ("area", "alpha")]),
        (2, Who::Cos, &[("_tag", "Order"), ("project", "alpha")]),
    ];

    type Hooked = Rc<RefCell<Vec<(FactId, Option<SendOrigin>)>>>;

    struct World {
        eng: Eng,
        seats: Vec<SeatId>,
        now: Rc<Cell<i64>>,
        hooked: Hooked,
        profile: Profile,
    }

    impl World {
        fn seat(&self, who: Who) -> &SeatId {
            match who {
                Who::Cos => &self.seats[0],
                Who::Owner => &self.seats[1],
                Who::Lead => &self.seats[2],
                Who::Reader => &self.seats[3],
            }
        }

        fn case(&self, index: usize) -> CaseId {
            self.eng.snapshots().keys().nth(index).cloned().unwrap()
        }

        fn ledger(&self) -> Vec<Msg> {
            self.ledger_of(&self.eng.store().read_all().unwrap())
        }

        fn ledger_of(&self, trail: &[StoredEntry]) -> Vec<Msg> {
            match self.profile {
                Profile::Base | Profile::Blind | Profile::Cases => Vec::new(),
                Profile::Acks => ledger(trail),
            }
        }

        fn set_clock(&mut self, at: i64) {
            self.now.set(at);
            self.eng.clock_mut().set(TimestampMs::new(at));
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

    fn brief() -> MessageKindName {
        MessageKindName::new("ask-brief").unwrap()
    }

    fn who_of(role: &RoleName) -> Option<Who> {
        match role.as_str() {
            "cos" => Some(Who::Cos),
            "owner" => Some(Who::Owner),
            "lead" => Some(Who::Lead),
            _ => None,
        }
    }

    struct SendPolicy(Rc<Cell<i64>>, Hooked, Profile, Rc<Cell<u64>>);

    impl SendGate for SendPolicy {
        fn decide(
            &mut self,
            input: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            let SendSubject::Message {
                message, origin, ..
            } = &input.subject
            else {
                return Ok(SendVerdict::Allow);
            };
            self.1.borrow_mut().push((message.clone(), origin.clone()));
            let odd = message.as_str().ends_with(['1', '3', '5', '7', '9']);
            let (early, late) = (
                self.0.get() <= LATE,
                input.seat.id == SeatId::from_counter(self.3.get()),
            );
            let held = if matches!(origin, Some(SendOrigin::Seat { .. })) {
                early || !late
            } else {
                odd && early && (late || self.2 == Profile::Base)
            };
            if !held {
                return Ok(SendVerdict::Allow);
            }
            let reason = NonEmptyString::new("odd message").map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?;
            Ok(SendVerdict::Deny { reason })
        }
    }

    fn ack_spec(spec: &mut Value) {
        let open = json!({"kind": "open", "protocol": "missed", "forRole": "cos",
            "dataMap": {"message": {"$message": "id"}}});
        let on_miss = json!([{"kind": "redeliver"}, open]);
        let ack =
            |kind: Value| json!({"payload": "brief-msg", "template": "Ask: {{msg}}", "ack": kind});
        let read = json!({"kind": "read", "within": WITHIN, "onMiss": on_miss});
        let answer = json!({"kind": "answer", "shape": "ack", "within": WITHIN, "onMiss": on_miss});
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let settle = json!({"name": "settle", "from": "open", "to": "done", "then": [],
            "needs": [{"kind": "answer", "roles": ["cos"], "shape": "reopen-ans"}]});
        spec["messages"] = json!({"ask-brief": ack(read), "ask-answer": ack(answer)});
        spec["schemas"]["missed-data"] = json!({"kind": "struct", "fields": {"message": text}});
        spec["protocols"]["missed"] = json!({"states": ["open", "done"], "start": "open",
            "final": ["done"], "data": "missed-data", "openData": "missed-data",
            "children": [], "steps": [settle]});
        let steps = spec["protocols"]["conv"]["steps"].as_array_mut().unwrap();
        let money = steps.iter_mut().find(|s| s["name"] == "ask-money").unwrap();
        money["then"][1]["messageKind"] = json!("ask-answer");
    }

    fn follow_spec(spec: &mut Value) {
        let seen = json!({"name": "see-closing", "from": "ordered", "to": "winding", "then": [],
            "needs": [{"kind": "children", "protocol": "conv", "condition": "state", "state": "closing", "allowEmpty": false}]});
        let finish = json!({"name": "wind-up", "from": "winding", "to": "closed", "then": [],
            "needs": [{"kind": "answer", "roles": ["lead"], "shape": "out-ans", "variants": ["OutcomeResult"]},
                {"kind": "children", "condition": "ended", "allowEmpty": true}]});
        let outcome = &mut spec["protocols"]["outcome"];
        outcome["states"] = json!(["ordered", "winding", "closed"]);
        outcome["steps"]
            .as_array_mut()
            .unwrap()
            .extend([seen, finish]);
    }

    fn cases_spec(spec: &mut Value) {
        let refs = json!({"kind": "array", "item": {"kind": "string", "nonEmpty": true, "brand": "CaseRef"}});
        spec["schemas"]["out-data"]["fields"]["after"] = json!({"schema": refs, "optional": true});
        spec["schemas"]["out-ans"]["variants"]["Follow"] = json!({"kind": "struct",
            "fields": {"ref": {"schema": {"kind": "string", "nonEmpty": true}}}});
        spec["schemas"]["talk-ans"]["variants"]["Withdraw"] =
            json!({"kind": "struct", "fields": {}});
        let withdraw = json!({"name": "withdraw", "from": "talking", "to": "closed",
            "needs": [{"kind": "answer", "roles": ["owner"], "shape": "talk-ans", "variants": ["Withdraw"]}],
            "then": [{"kind": "cancel-children", "reason": {"$literal": "withdrawn"}}]});
        spec["protocols"]["conv"]["steps"]
            .as_array_mut()
            .unwrap()
            .push(withdraw);
        let outcome = &mut spec["protocols"]["outcome"];
        outcome["engineManagedFields"]["after"] = json!({"allowFromParentEffect": false});
        outcome["states"] = json!(["ordered", "released", "closed"]);
        let lead = |tag: &str| json!({"kind": "answer", "roles": ["lead"], "shape": "out-ans", "variants": [tag]});
        let follow = json!({"name": "follow", "from": "ordered", "to": "ordered",
            "needs": [lead("Follow")],
            "bound": {"max": 2, "onLimit": "lead"},
            "then": [{"kind": "record-data", "mode": "append", "targetField": "after", "fromAnswerField": "ref"}]});
        let release = json!({"name": "release", "from": "ordered", "to": "released", "then": [],
            "needs": [{"kind": "cases-ended", "field": "after"}]});
        let finish = json!({"name": "finish", "from": "released", "to": "closed", "then": [],
            "needs": [lead("OutcomeResult")]});
        let steps = outcome["steps"].as_array_mut().unwrap();
        steps.retain(|step| step["name"] != "complete");
        steps.extend([follow, release, finish]);
    }

    fn parity_spec(spec: &mut Value) {
        let empty = json!({"kind": "struct", "fields": {}});
        let variants = &mut spec["schemas"]["talk-ans"]["variants"];
        variants["Waive"] = empty.clone();
        variants["Abandon"] = empty;
        let owner = |tag: &str| json!({"kind": "answer", "roles": ["owner"], "shape": "talk-ans", "variants": [tag]});
        let ended = json!({"kind": "children", "condition": "ended", "allowEmpty": false});
        let money = json!({"kind": "authorization", "class": "money"});
        let waive = json!({"name": "waive", "from": "talking", "to": "closing", "then": [],
            "needs": [owner("Waive"), {"kind": "any", "of": [money, ended]}]});
        let abandon = json!({"name": "abandon", "from": "talking", "to": "closed", "then": [],
            "needs": [owner("Abandon")]});
        let steps = spec["protocols"]["conv"]["steps"].as_array_mut().unwrap();
        steps.extend([waive, abandon]);
    }

    fn moves_spec(spec: &mut Value) {
        let empty = json!({"kind": "struct", "fields": {}});
        let variants = &mut spec["schemas"]["talk-ans"]["variants"];
        variants["Left"] = empty.clone();
        variants["Right"] = empty;
        let cos = |tag: &str| json!({"kind": "answer", "roles": ["cos"], "shape": "talk-ans", "variants": [tag]});
        let conjoined = json!({"name": "conjoined", "from": "talking", "to": "closing", "then": [],
            "needs": [cos("Left"), cos("Right")]});
        let nudge = json!({"name": "nudge", "from": "talking", "to": "talking", "then": [],
            "bound": {"ref": "exchanges"},
            "needs": [{"kind": "message", "messageKind": "ask-brief", "fromRoles": ["cos"]}]});
        let remind = json!({"name": "remind", "from": "waiting", "to": "waiting", "then": [],
            "bound": {"ref": "exchanges"},
            "needs": [{"kind": "message", "messageKind": "ask-brief", "fromRoles": ["cos"]}]});
        let steps = spec["protocols"]["conv"]["steps"].as_array_mut().unwrap();
        steps.extend([conjoined, nudge, remind]);
    }

    fn admitted(profile: Profile) -> InstallationSpec {
        static BASE: OnceLock<InstallationSpec> = OnceLock::new();
        static ACKS: OnceLock<InstallationSpec> = OnceLock::new();
        static BLIND: OnceLock<InstallationSpec> = OnceLock::new();
        static CASES: OnceLock<InstallationSpec> = OnceLock::new();
        let cell = match profile {
            Profile::Base => &BASE,
            Profile::Acks => &ACKS,
            Profile::Blind => &BLIND,
            Profile::Cases => &CASES,
        };
        cell.get_or_init(|| {
            let mut spec: Value = serde_json::from_str(SPEC).unwrap();
            spec["hooks"] = json!({"send": "guild.send"});
            if profile == Profile::Base {
                parity_spec(&mut spec);
            }
            if profile == Profile::Acks {
                ack_spec(&mut spec);
                follow_spec(&mut spec);
            }
            if profile == Profile::Cases {
                cases_spec(&mut spec);
            }
            if profile == Profile::Blind {
                spec["protocols"]["conv"]["roleViews"] = json!({"owner": {"view": "blind"}});
                spec["rules"] = json!({"tone": "plain"});
                spec["classes"]["stewards"] =
                    json!({"authorizedRoles": ["cos"], "requires": [], "admitsImpossible": false});
                moves_spec(&mut spec);
            }
            spec["roster"]["bindings"] = roster_bindings(profile);
            let stored = StoredInstallationSpec::from_json_str(&spec.to_string());
            stored.unwrap().admit().unwrap()
        })
        .clone()
    }

    fn roster_bindings(profile: Profile) -> Value {
        let owner = if profile == Profile::Blind {
            json!({"by": "field", "field": "area"})
        } else {
            json!({"by": "all"})
        };
        let lead = if profile == Profile::Acks {
            json!({"by": "ancestor", "protocol": "conv"})
        } else {
            json!({"by": "field", "field": "project"})
        };
        json!({"cos": {"by": "all"}, "owner": owner, "lead": lead})
    }

    fn terse() -> InstallationSpec {
        static TERSE: OnceLock<InstallationSpec> = OnceLock::new();
        TERSE
            .get_or_init(|| {
                let plain = admitted(Profile::Blind);
                let mut spec: Value =
                    serde_json::from_str(plain.cases().canonical_cases_json()).unwrap();
                spec["roster"] = json!({"seating": {}, "caps": {}, "grants": {}});
                spec["roster"]["bindings"] = roster_bindings(Profile::Blind);
                spec["rules"] = json!({"tone": "terse"});
                let stored = StoredInstallationSpec::from_json_str(&spec.to_string());
                stored.unwrap().admit().unwrap()
            })
            .clone()
    }

    fn start(profile: Profile) -> World {
        let spec = admitted(profile);
        let now = Rc::new(Cell::new(START));
        let clock = ManualClock::new(TimestampMs::new(START));
        let hooked = Hooked::default();
        let late = Rc::new(Cell::new(0));
        let gate = SendPolicy(
            Rc::clone(&now),
            Rc::clone(&hooked),
            profile,
            Rc::clone(&late),
        );
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::new(),
            clock,
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), Some(Box::new(gate))),
        )
        .unwrap();
        let area = payload(&[("area", "alpha")]);
        let root = eng.open_case(&ProtocolName::new("conv").unwrap(), area);
        let root = root.unwrap().case_id;
        let keys = seat_keys(&eng, profile, &root);
        let seats = keys.into_iter();
        let seats = seats.map(|(r, b)| eng.bind_seat(role(r), b).unwrap().seat_id);
        let seats: Vec<SeatId> = seats.collect();
        late.set(late_seat(seats.len()));
        World {
            eng,
            seats,
            now,
            hooked,
            profile,
        }
    }

    fn apply(w: &mut World, op: Op) -> Result<Vec<Entry>, EngineError> {
        let mark = w.hooked.borrow().len();
        let res = call(w, op);
        if res.is_err() {
            w.hooked.borrow_mut().truncate(mark);
        }
        res
    }

    fn call(w: &mut World, op: Op) -> Result<Vec<Entry>, EngineError> {
        match op {
            Op::Start(_) => Ok(Vec::new()),
            Op::Answer(i, who, p) => {
                let case = w.case(i);
                let seat = w.seat(who).clone();
                w.eng
                    .admit_answer(&case, &seat, State, &payload(p))
                    .and_then(|admitted| w.eng.submit_answer(&seat, admitted))
            }
            Op::Cancel(i) => w.eng.cancel_case(&w.case(i), String::from("stop")),
            Op::Owner(a) => w.eng.set_role_availability(role("owner"), a, None),
            Op::Receipt(j, kind) => receipt(w, &w.ledger()[j], kind),
            Op::Wait => {
                move_clock(w, Edge::After);
                Ok(Vec::new())
            }
            Op::Tick(edge) => {
                move_clock(w, edge);
                w.eng.advance_clock()
            }
            Op::Send => w.eng.send_message(SendMessageRequest {
                case_id: w.case(0),
                seat_id: w.seat(Who::Cos).clone(),
                to_role: role("owner"),
                message_kind: brief(),
                payload: payload(&[("msg", "direct")]),
            }),
            Op::Bind => {
                let bound = w.eng.bind_seat(role("owner"), SeatKey::All);
                bound.map(|seat| seat.entries)
            }
            Op::Rules(_who) => {
                let other = [admitted(Profile::Blind), terse()].into_iter();
                let next = other
                    .into_iter()
                    .find(|s| s.rules() != w.eng.rules())
                    .unwrap();
                w.eng.adopt_spec(next, None)
            }
        }
    }

    fn next_deadline(w: &World) -> Option<i64> {
        w.eng.next_deadline().map(TimestampMs::as_i64)
    }

    fn move_clock(w: &mut World, edge: Edge) {
        let due = next_deadline(w);
        w.set_clock(due.map_or_else(|| w.now.get(), |d| d.saturating_add(edge.offset())));
    }

    fn receipt_seat(w: &World, kind: Receipt) -> SeatId {
        match kind {
            Receipt::Stranger => w.seat(Who::Cos).clone(),
            Receipt::Late => SeatId::from_counter(late_seat(w.seats.len())),
            Receipt::Read | Receipt::Ack => w.seat(Who::Owner).clone(),
        }
    }

    fn receipt(w: &mut World, msg: &Msg, kind: Receipt) -> Result<Vec<Entry>, EngineError> {
        let seat = receipt_seat(w, kind);
        if kind == Receipt::Read {
            return w.eng.record_read(&msg.case, &seat, &msg.id);
        }
        let ack = payload(&[("_tag", "Understood")]);
        let subject = DebtSubject::Message(msg.id.clone());
        let admitted = w.eng.admit_answer(&msg.case, &seat, subject, &ack)?;
        w.eng.submit_answer(&seat, admitted)
    }

    fn build(path: &[Op]) -> World {
        let Some((Op::Start(profile), rest)) = path.split_first() else {
            panic!("a path starts with its profile");
        };
        let mut w = start(*profile);
        for op in rest {
            drop(apply(&mut w, *op));
        }
        w
    }

    fn ops(w: &World) -> Vec<Op> {
        let cases = w.eng.snapshots().len();
        let (answers, cancels, mut out) = match w.profile {
            Profile::Base => (
                ANSWERS,
                cases,
                vec![
                    Op::Owner(RoleAvailability::Away),
                    Op::Owner(RoleAvailability::Available),
                ],
            ),
            Profile::Acks => (ACK_ANSWERS, 1, ack_ops(w)),
            Profile::Blind => (BLIND_ANSWERS, 1, BLIND_OPS.to_vec()),
            Profile::Cases => (CASES_ANSWERS, cases, Vec::new()),
        };
        for i in 0..cases {
            out.extend(answers.iter().map(|(who, p)| Op::Answer(i, *who, p)));
            out.extend((i < cancels).then_some(Op::Cancel(i)));
        }
        if w.profile == Profile::Acks {
            let nested = ACK_NESTING.iter().filter(|(i, ..)| *i < cases);
            out.extend(nested.map(|(i, who, p)| Op::Answer(*i, *who, p)));
        }
        out
    }

    fn ack_ops(w: &World) -> Vec<Op> {
        let ledger = w.ledger();
        let sent = ledger.iter().any(|m| m.direct);
        let readable: BTreeSet<FactId> = (w.eng.open_receipts().into_iter())
            .filter(|r| r.kind() == ReceiptKind::Read)
            .map(|r| r.message().clone())
            .collect();
        let mut out = Vec::new();
        out.extend(ledger.is_empty().then_some(Op::Send));
        let unbound = w.eng.seats().len() == w.seats.len();
        out.extend((sent && unbound && ledger.len() > 1).then_some(Op::Bind));
        for (j, msg) in ledger.iter().enumerate() {
            match msg.ack {
                Ack::Read if readable.contains(&msg.id) => {
                    out.push(Op::Receipt(j, Receipt::Read));
                }
                Ack::Answer => {
                    out.extend([
                        Op::Receipt(j, Receipt::Ack),
                        Op::Receipt(j, Receipt::Stranger),
                    ]);
                    out.extend((!unbound).then_some(Op::Receipt(j, Receipt::Late)));
                }
                Ack::Read => {}
            }
        }
        let now = w.now.get();
        if let Some(due) = next_deadline(w) {
            let ahead = |e: Edge| due.saturating_add(e.offset()) > now;
            let early = [Edge::Before, Edge::At].into_iter().filter(|e| ahead(*e));
            out.extend(early.map(Op::Tick));
            out.push(Op::Tick(Edge::After));
            if ahead(Edge::After) {
                out.push(Op::Wait);
            }
        }
        out
    }

    fn describe(w: &World, op: Op) -> String {
        match op {
            Op::Start(profile) => format!("start the {profile:?} world"),
            Op::Answer(i, who, p) => format!("{who:?} answers {p:?} on {}", w.case(i)),
            Op::Cancel(i) => format!("cancel {}", w.case(i)),
            Op::Owner(a) => format!("owner becomes {a:?}"),
            Op::Receipt(j, kind) => format!("{kind:?} receipt for {}", w.ledger()[j].id),
            Op::Wait => String::from("the clock passes the next deadline"),
            Op::Tick(edge) => format!("the clock ticks {edge:?} the next deadline"),
            Op::Send => format!("cos sends ask-brief to owner on {}", w.case(0)),
            Op::Bind => String::from("a second owner seat binds"),
            Op::Rules(who) => format!("{who:?} adopts the other rules"),
        }
    }

    fn story(path: &[Op]) -> String {
        let mut w = build(&path[..1]);
        let seats = match w.profile {
            Profile::Acks => "owner, lead@conv:c-000001",
            Profile::Blind => {
                "owner@area=alpha, lead@project=alpha, owner@c-000001, lead@project=beta"
            }
            Profile::Base | Profile::Cases => "owner, lead@project=alpha, lead@project=beta",
        };
        let mut steps = vec![format!("open conv area=alpha; seat cos, {seats}")];
        for op in &path[1..] {
            steps.push(describe(&w, *op));
            drop(apply(&mut w, *op));
        }
        steps.join("\n  then ")
    }

    fn late_seat(starting: usize) -> u64 {
        u64::try_from(starting).unwrap().checked_add(1).unwrap()
    }

    fn seat_keys(eng: &Eng, profile: Profile, root: &CaseId) -> Vec<(&'static str, SeatKey)> {
        let blind = profile == Profile::Blind;
        let owner = if blind {
            eng.seat_key_for(&role("owner"), root).unwrap()
        } else {
            SeatKey::All
        };
        let keyed = if blind {
            field("area", "alpha")
        } else {
            owner.clone()
        };
        let mut keys = vec![("cos", SeatKey::All), ("owner", keyed)];
        if profile == Profile::Acks {
            let conv = ProtocolName::new("conv").unwrap();
            keys.push((
                "lead",
                SeatKey::Ancestor {
                    protocol: conv,
                    case_id: root.clone(),
                },
            ));
            return keys;
        }
        keys.push(("lead", field("project", "alpha")));
        keys.extend(blind.then_some(("owner", owner)));
        keys.push(("lead", field("project", "beta")));
        keys
    }

    fn field(name: &str, value: &str) -> SeatKey {
        SeatKey::Field {
            field: FieldName::new(name).unwrap(),
            value: NonEmptyString::new(value).unwrap(),
        }
    }

    fn violated(property: &str, detail: &str, path: &[Op]) -> ! {
        panic!("{property} violated: {detail}\n  {}", story(path))
    }

    fn key(w: &World) -> u64 {
        let mut h = DefaultHasher::new();
        let eng = &w.eng;
        let owed = |c: &CaseId| eng.debts(c).into_iter().filter(|d| *d.subject() == State);
        let debts: Vec<Vec<_>> = eng.snapshots().keys().map(|c| owed(c).collect()).collect();
        let trail = eng.store().read_all().unwrap();
        let msgs: Vec<_> = w
            .ledger_of(&trail)
            .iter()
            .map(|m| m.digest(w.now.get()))
            .collect();
        let state = (
            eng.snapshots(),
            eng.seats(),
            eng.role_availability(),
            debts,
            held(&trail),
            msgs,
            w.now.get().min(LATE.saturating_add(1)),
            eng.rules().hash(),
        );
        format!("{state:?}").hash(&mut h);
        h.finish()
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Ack {
        Read,
        Answer,
    }

    #[derive(Debug, Clone)]
    struct Msg {
        id: FactId,
        case: CaseId,
        to_role: RoleName,
        ack: Ack,
        direct: bool,
        at: i64,
        held: BTreeSet<SeatId>,
        hold: Hold,
        misses: Vec<(u32, i64)>,
        met: Option<usize>,
    }

    type Digest = (CaseId, Ack, BTreeSet<SeatId>, usize, Option<i64>);

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Hold {
        Owed,
        Withheld,
        Reopened(i64),
        Breached,
    }

    enum Event {
        Delivered(SeatId),
        Withheld,
        Missed(u32),
        Read,
        Acked,
    }

    impl Msg {
        fn recorded(
            id: &FactId,
            (case, to_role): (&CaseId, &RoleName),
            (kind, direct): (&str, bool),
            at: i64,
        ) -> Self {
            let ack = if kind == "ask-answer" {
                Ack::Answer
            } else {
                Ack::Read
            };
            Self {
                id: id.clone(),
                case: case.clone(),
                to_role: to_role.clone(),
                ack,
                direct,
                at,
                held: BTreeSet::new(),
                hold: Hold::Owed,
                misses: Vec::new(),
                met: None,
            }
        }

        fn base(&self) -> i64 {
            let miss = self.misses.last().map(|m| m.1);
            let opened = match self.hold {
                Hold::Reopened(at) => Some(at),
                Hold::Owed | Hold::Withheld | Hold::Breached => None,
            };
            miss.into_iter().chain(opened).max().unwrap_or(self.at)
        }

        fn deadline(&self) -> i64 {
            self.base().saturating_add(WITHIN)
        }

        fn open(&self) -> bool {
            self.met.is_none() && self.misses.len() < MISSES && self.hold != Hold::Withheld
        }

        fn due(&self, now: i64) -> bool {
            self.open() && self.deadline() < now
        }

        fn digest(&self, now: i64) -> Digest {
            if !self.open() {
                return (self.case.clone(), self.ack, BTreeSet::new(), 0, None);
            }
            let wait = Some(self.deadline().saturating_sub(now));
            let (case, held) = (self.case.clone(), self.held.clone());
            (case, self.ack, held, self.misses.len(), wait)
        }

        fn apply(&mut self, event: Event, at: i64) {
            let meets = |ack| ack == self.ack && self.open();
            match event {
                Event::Delivered(seat) => self.deliver(seat, at),
                Event::Withheld => self.withhold(),
                Event::Missed(attempt) => self.miss(attempt, at),
                Event::Read if meets(Ack::Read) => self.met = Some(self.misses.len()),
                Event::Acked if meets(Ack::Answer) => self.met = Some(self.misses.len()),
                Event::Read | Event::Acked => {}
            }
        }

        fn deliver(&mut self, seat: SeatId, at: i64) {
            if self.hold == Hold::Withheld {
                self.hold = Hold::Reopened(at);
            }
            self.held.insert(seat);
        }

        fn miss(&mut self, attempt: u32, at: i64) {
            if self.hold == Hold::Withheld {
                self.hold = Hold::Breached;
            }
            self.misses.push((attempt, at));
        }

        fn withhold(&mut self) {
            if self.held.is_empty() && self.open() {
                self.hold = Hold::Withheld;
            }
        }

        fn settled(&self, now: i64, owner: &SeatId) -> Self {
            let mut next = self.clone();
            while next.due(now) {
                let attempt = u32::try_from(next.misses.len().saturating_add(1)).unwrap();
                next.apply(Event::Missed(attempt), now);
                let allowed = attempt == 1 && !next.direct;
                next.held.extend(allowed.then(|| owner.clone()));
            }
            next
        }
    }

    fn event(fact: &Fact) -> Option<(&FactId, Event)> {
        if let Fact::MessageDelivered(d) = fact {
            return Some((d.message(), Event::Delivered(d.seat_id().clone())));
        }
        if let Fact::MessageWithheld { message, .. } = fact {
            return Some((message, Event::Withheld));
        }
        if let Fact::AckMissed {
            message, attempt, ..
        } = fact
        {
            return Some((message, Event::Missed(attempt.get())));
        }
        if let Fact::MessageRead { message, .. } = fact {
            return Some((message, Event::Read));
        }
        if let Fact::MessageAcked { message, .. } = fact {
            return Some((message, Event::Acked));
        }
        None
    }

    fn ledger(trail: &[StoredEntry]) -> Vec<Msg> {
        let mut out: Vec<Msg> = Vec::new();
        for entry in trail.iter().map(|e| e.clone().check().unwrap()) {
            let at = entry.at().as_i64();
            if let Fact::MessageRecorded {
                case_id,
                to_role,
                message_kind,
                ..
            } = entry.fact()
            {
                let direct = direct_message(entry.fact()).is_some();
                let kind = (message_kind.as_str(), direct);
                out.push(Msg::recorded(entry.id(), (case_id, to_role), kind, at));
            }
            let Some((id, event)) = event(entry.fact()) else {
                continue;
            };
            if let Some(msg) = out.iter_mut().find(|m| &m.id == id) {
                msg.apply(event, at);
            }
        }
        out
    }

    type Owed = (FactId, CaseId, RoleName, Ack, BTreeSet<SeatId>, Option<i64>);

    fn closed_seats(trail: &[StoredEntry]) -> BTreeSet<SeatId> {
        let facts = trail.iter().map(|e| e.clone().check().unwrap());
        let closed = facts.filter_map(|e| {
            let Fact::SeatClosed { seat_id } = e.fact() else {
                return None;
            };
            Some(seat_id.clone())
        });
        closed.collect()
    }

    fn trail_receipts(ledger: &[Msg], closed: &BTreeSet<SeatId>) -> Vec<Owed> {
        let owed = ledger
            .iter()
            .filter(|m| m.open() || m.hold == Hold::Withheld);
        let row = |m: &Msg| {
            let deadline = m.open().then(|| m.deadline());
            let (id, case, to) = (m.id.clone(), m.case.clone(), m.to_role.clone());
            let active = m.held.difference(closed).cloned().collect();
            (id, case, to, m.ack, active, deadline)
        };
        owed.map(row).collect()
    }

    fn receipts_fault(w: &World) -> Option<String> {
        let mut engine: Vec<Owed> = (w.eng.open_receipts().into_iter())
            .map(|r| {
                let ack = match r.kind() {
                    ReceiptKind::Read => Ack::Read,
                    ReceiptKind::Answer => Ack::Answer,
                };
                let (id, case) = (r.message().clone(), r.case_id().clone());
                let seats = r.delivered_seats().clone();
                let deadline = r.deadline_at().map(TimestampMs::as_i64);
                (id, case, r.to_role().clone(), ack, seats, deadline)
            })
            .collect();
        engine.sort_by(|a, b| a.0.cmp(&b.0));
        let entries = w.eng.store().read_all().unwrap();
        let trail = trail_receipts(&w.ledger_of(&entries), &closed_seats(&entries));
        let due = trail.iter().filter_map(|r| r.5).min();
        if engine != trail {
            return Some(format!("the engine owes {engine:?}, the trail {trail:?}"));
        }
        (next_deadline(w) != due)
            .then(|| format!("next deadline {:?}, the trail {due:?}", next_deadline(w)))
    }

    fn miss_fault(m: &Msg, now: i64) -> Option<&'static str> {
        if m.hold == Hold::Breached {
            return Some("a message withheld from every seat ran a miss");
        }
        let reopened = match m.hold {
            Hold::Reopened(at) => at,
            Hold::Owed | Hold::Withheld | Hold::Breached => m.at,
        };
        let mut base = m.at;
        for (n, (attempt, at)) in m.misses.iter().enumerate() {
            if usize::try_from(*attempt) != Ok(n.saturating_add(1)) {
                return Some("an attempt ran twice or out of order");
            }
            if reopened <= *at {
                base = base.max(reopened);
            }
            if *at <= base.saturating_add(WITHIN) {
                return Some("a miss ran before its deadline");
            }
            base = *at;
        }
        if m.misses.len() > MISSES || m.met.is_some_and(|k| m.misses.len() > k) {
            return Some("a miss ran that the policy or the ack forbids");
        }
        m.due(now).then_some("a due miss was skipped")
    }

    fn check_misses(ledger: &[Msg], now: i64, path: &[Op]) {
        for m in ledger {
            if let Some(fault) = miss_fault(m, now) {
                let d = format!("{fault}: {} {:?} at {now}", m.id, m.misses);
                violated("due misses", &d, path);
            }
        }
    }

    fn verdict(m: &Msg, kind: Receipt, owner: &SeatId, now: i64) -> Option<&'static str> {
        let after = m.settled(now, owner);
        let payable = |m: &Msg| m.ack == Ack::Answer && m.open();
        let ack = kind != Receipt::Read;
        if ack && !payable(m) {
            return Some("DEBT_NOT_OPEN");
        }
        if kind == Receipt::Stranger {
            return Some("WRONG_ROLE");
        }
        if ack && !payable(&after) {
            return Some("DEBT_NOT_OPEN");
        }
        (!after.held.contains(owner)).then_some("MESSAGE_NOT_DELIVERED")
    }

    fn check_receipt(before: &Before, w: &World, op: Op, res: &Called, path: &[Op]) {
        let Op::Receipt(j, kind) = op else { return };
        let msg = &before.ledger[j];
        let want = verdict(msg, kind, &receipt_seat(w, kind), before.now);
        let got = res.as_ref().err().map(EngineError::code);
        let what = match (want, got) {
            (None, None) => return,
            (Some(a), Some(b)) if a == b => return,
            (Some(_), None) => "a receipt the trail does not justify was accepted",
            (None, Some(_)) => "a receipt was refused though the trail justifies it",
            (Some(_), Some(_)) => "a receipt was refused with the wrong code",
        };
        let d = format!(
            "{what}: {kind:?} on {}, wanted {want:?}, got {got:?}",
            msg.id
        );
        violated("receipts", &d, path);
    }

    fn check_debts(ledger: &[Msg], eng: &Eng, path: &[Op]) {
        for case in eng.snapshots().keys() {
            let owed: BTreeSet<FactId> = eng
                .debts(case)
                .iter()
                .filter_map(|d| match d.subject() {
                    DebtSubject::Message(id) => Some(id.clone()),
                    State => None,
                })
                .collect();
            let payable = ledger
                .iter()
                .filter(|m| &m.case == case && m.ack == Ack::Answer);
            let open: BTreeSet<_> = payable.filter(|m| m.open()).map(|m| m.id.clone()).collect();
            if owed != open {
                let d = format!("{case} owes {owed:?}, the trail leaves {open:?} open");
                violated("ack debts", &d, path);
            }
        }
    }

    fn check_parent(eng: &Eng, path: &[Op]) {
        let all = eng.snapshots();
        let ordered = |s: &&CaseSnapshot| {
            s.protocol().as_str() == "outcome"
                && s.state().as_str() == "ordered"
                && s.phase() == CasePhase::Open
        };
        let closing =
            |c: &&CaseSnapshot| c.phase() == CasePhase::Open && c.state().as_str() == "closing";
        for snap in all.values().filter(ordered) {
            let kids: Vec<_> = all
                .values()
                .filter(|c| c.parent() == Some(snap.id()))
                .collect();
            if !kids.is_empty() && kids.iter().all(closing) {
                let d = format!("{} waits though all its children are closing", snap.id());
                violated("parent follows child", &d, path);
            }
        }
    }

    fn listed_in(snap: &CaseSnapshot, field: &str) -> Vec<Option<CaseId>> {
        let Some(ExactJson::Array(listed)) = snap.data().get(field) else {
            return Vec::new();
        };
        let id = |item: &ExactJson| item.as_str().and_then(|raw| CaseId::new(raw).ok());
        listed.iter().map(id).collect()
    }

    fn follow_fault(eng: &Eng, all: &WorldCases, snap: &CaseSnapshot) -> Option<String> {
        let ended_id = |id: &Option<CaseId>| {
            let case = id.as_ref().and_then(|id| all.get(id));
            case.is_some_and(|c| ended(c.phase()))
        };
        let listed = listed_in(snap, "after");
        let every = listed.iter().all(ended_id);
        let owes_bound = (eng.debts(snap.id()).iter()).any(|d| d.shape().is_bound_resolution());
        let waiting = snap.phase() == CasePhase::Open && snap.state().as_str() == "ordered";
        let moved_on = matches!(snap.state().as_str(), "released" | "closed");
        let id = snap.id();
        if waiting && !listed.is_empty() && every && !owes_bound {
            return Some(format!("{id} waits though every case it follows has ended"));
        }
        (moved_on && !every).then(|| format!("{id} moved on while a case it follows is not ended"))
    }

    fn check_follows(eng: &Eng, path: &[Op]) {
        let all = eng.snapshots();
        for snap in all.values().filter(|s| s.protocol().as_str() == "outcome") {
            if let Some(detail) = follow_fault(eng, &all, snap) {
                violated("a case follows its cases", &detail, path);
            }
        }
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
        let mut at: BTreeMap<(&str, CaseId), usize> = BTreeMap::new();
        let trail = facts(&eng.store().read_all().unwrap());
        for (i, fact) in trail.iter().enumerate() {
            let kind = if matches!(fact, Fact::CaseOpened { .. }) {
                "opened"
            } else if matches!(fact, Fact::CaseClosed { .. } | Fact::CaseCancelled { .. }) {
                "ended"
            } else {
                continue;
            };
            at.entry((kind, fact.case_id().unwrap().clone()))
                .or_insert(i);
        }
        let opened_before_end = |c: &CaseSnapshot, end: &CaseId| {
            at[&("opened", c.id().clone())] < at[&("ended", end.clone())]
        };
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
                .find(|c| !ended(c.phase()) && opened_before_end(c, snap.id()))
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
        seat_debts: BTreeMap<SeatId, Vec<OpenDebt>>,
        moves: Vec<MessageMove>,
        bound_owner: Vec<(CaseId, Who)>,
        held: BTreeSet<(CaseId, BoundKey)>,
        ledger: Vec<Msg>,
        now: i64,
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
        fn of(w: &World) -> Self {
            let eng = &w.eng;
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
                ledger: w.ledger_of(&trail),
                now: w.now.get(),
                trail,
                cases: eng.snapshots(),
                seats: eng.seats().clone(),
                available: eng.role_availability().clone(),
                debts: all_debts(eng),
                seat_debts: eng
                    .seats()
                    .keys()
                    .map(|s| (s.clone(), eng.seat_debts(s)))
                    .collect(),
                moves: (eng.snapshots().keys().next())
                    .map_or_else(Vec::new, |root| eng.message_moves(root)),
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

    const RESTAGED: [&str; 4] = [
        "clock-advanced",
        "message-read",
        "message-acked",
        "ack-missed",
    ];

    fn forged_replays(
        w: &World,
        after: &[StoredEntry],
        at: usize,
        edit: fn(&mut StoredEntry),
    ) -> bool {
        let mut entries = after.to_vec();
        edit(&mut entries[at]);
        replay_from_store(&forged_store(w, entries), w.eng.validators()).is_ok()
    }

    fn forged_store(w: &World, entries: Vec<StoredEntry>) -> MemoryTrailStore {
        let artifacts = w.eng.store().read_spec_artifacts().unwrap();
        let rules = w.eng.store().read_rules_artifacts().unwrap();
        MemoryTrailStore::from_parts(artifacts, entries).with_rules_artifacts(rules)
    }

    const RULES_PROP: &str = "current rules are the last rules-adopted";

    fn last_rules(trail: &[StoredEntry]) -> Option<RulesHash> {
        facts(trail).into_iter().rev().find_map(|fact| {
            if let Fact::RulesAdopted { rules, .. } = fact {
                Some(rules)
            } else {
                None
            }
        })
    }

    fn rules_forgeries_replay(w: &World, after: &[StoredEntry], hash: &RulesHash) -> bool {
        let stored = w.eng.store().read_rules_artifacts().unwrap();
        let ours = |r: &StoredRulesArtifact| r.rules_hash == hash.as_str();
        let dropped = stored.iter().filter(|r| !ours(r)).cloned().collect();
        let mut tampered = stored;
        for r in tampered.iter_mut().filter(|r| ours(r)) {
            r.canonical_json = String::from(r#"{"tone":"forged"}"#);
        }
        [dropped, tampered].into_iter().any(|rules| {
            let artifacts = w.eng.store().read_spec_artifacts().unwrap();
            let store = MemoryTrailStore::from_parts(artifacts, after.to_vec());
            replay_from_store(&store.with_rules_artifacts(rules), w.eng.validators()).is_ok()
        })
    }

    fn check_rules(before: &Before, w: &World, after: &[StoredEntry], path: &[Op]) {
        let fail = |d: &str| violated(RULES_PROP, d, path);
        let live = w.eng.rules();
        match last_rules(after) {
            Some(hash) if &hash == live.hash() => {}
            None if live.data().is_empty() => {}
            last => fail(&format!("the engine holds {} after {last:?}", live.hash())),
        }
        let added = after.get(before.trail.len()..).unwrap_or_default();
        if let Some(hash) = last_rules(added)
            && rules_forgeries_replay(w, after, &hash)
        {
            fail(&format!(
                "replay accepted {hash} with its artifact missing or tampered"
            ));
        }
    }

    const COPIED: [(&str, &str); 6] = [
        ("case-opened", "open"),
        ("seat-bound", "bind-seat"),
        ("seat-closed", "close-seat"),
        ("role-availability-changed", "role-availability"),
        ("extension-observed", "extension-observed"),
        ("bound-limit-reached", "bound-limit"),
    ];

    fn restaged(before: &Before, after: &[StoredEntry]) -> bool {
        (after.get(before.trail.len())).is_some_and(|e| RESTAGED.contains(&e.kind.as_str()))
    }

    fn copied_input(before: &Before, after: &[StoredEntry]) -> Option<usize> {
        let first = before.trail.len();
        let batch = after.get(first..).unwrap_or_default();
        let at = (batch.iter())
            .position(|e| COPIED.contains(&(e.kind.as_str(), e.provenance.method.as_str())));
        at.filter(|_| restaged(before, after))
            .map(|at| first.saturating_add(at))
    }

    fn check_restaged(before: &Before, w: &World, after: &[StoredEntry], path: &[Op]) {
        let first = before.trail.len();
        if !restaged(before, after) {
            return;
        }
        let fail = |d: &str| violated("re-staged batches compare every field", d, path);
        let last = after.len().saturating_sub(1);
        if forged_replays(w, after, last, |e| e.id = String::from("f-999999")) {
            fail("replay accepted a forged fact id");
        }
        let method = |e: &mut StoredEntry| e.provenance.method = String::from("forged");
        if forged_replays(w, after, first, method) {
            fail("replay accepted a forged provenance");
        }
        if let Some(input) = copied_input(before, after)
            && forged_replays(w, after, input, method)
        {
            fail("replay accepted a forged provenance on a copied host input");
        }
    }

    fn recorded_origin(fact: &Fact) -> Option<SendOrigin> {
        let Fact::MessageRecorded {
            origin, from_role, ..
        } = fact
        else {
            return None;
        };
        Some(match origin {
            MessageOrigin::StepEffect { step } => SendOrigin::Step { step: step.clone() },
            MessageOrigin::DirectSeat { from_seat } => SendOrigin::Seat {
                seat: from_seat.clone(),
                role: from_role.clone()?,
            },
        })
    }

    fn direct_message(fact: &Fact) -> Option<SendOrigin> {
        recorded_origin(fact).filter(|o| matches!(o, SendOrigin::Seat { .. }))
    }

    fn check_hook_origins(w: &World, after: &[StoredEntry], path: &[Op]) {
        let checked: Vec<_> = after.iter().map(|e| e.clone().check().unwrap()).collect();
        let recorded: BTreeMap<_, _> = checked
            .iter()
            .filter_map(|e| recorded_origin(e.fact()).map(|o| (e.id().clone(), o)))
            .collect();
        for (message, seen) in w.hooked.borrow().iter() {
            if seen.as_ref() != recorded.get(message) {
                let detail = format!("the hook saw {seen:?} for {message}");
                violated("hook origin", &detail, path);
            }
        }
    }

    fn blind_for(w: &World, case: &CaseId, role: &RoleName) -> bool {
        let spec = admitted(w.profile);
        let Some(snap) = w.eng.snapshot(case) else {
            return false;
        };
        let proto = &spec.cases().protocols()[snap.protocol()];
        let policy = proto
            .role_views
            .get(role)
            .or_else(|| spec.cases().roles().get(role));
        policy.is_some_and(|p| p.kind() == ViewKind::Blind)
    }

    fn check_blind(before: &Before, w: &World, after: &[StoredEntry], path: &[Op]) {
        let seats = w.eng.seats();
        let mut acts: Vec<(CaseId, SeatId)> = Vec::new();
        for fact in facts(&after[before.trail.len()..]) {
            if let Fact::AnswerRecorded {
                case_id, seat_id, ..
            } = fact
            {
                acts.push((case_id, seat_id));
            }
        }
        for seat in seats.keys() {
            let owed = w.eng.seat_debts(seat).into_iter();
            acts.extend(owed.map(|d| (d.case_id().clone(), seat.clone())));
        }
        for (case_id, seat_id) in acts {
            let seat = &seats[&seat_id];
            let bound = matches!(seat.binding(), SeatKey::Case { case_id: c } if *c == case_id);
            if blind_for(w, &case_id, seat.role()) && !bound {
                let d = format!("{seat_id} answers or owes on {case_id} without a case binding");
                violated("blind case binds its seats", &d, path);
            }
        }
    }

    fn key_admits(w: &World, key: &SeatKey, case_id: &CaseId) -> bool {
        let Some(snap) = w.eng.snapshot(case_id) else {
            return false;
        };
        match key {
            SeatKey::Case { case_id: c } => c == case_id,
            SeatKey::All => true,
            SeatKey::Field { field, value } => {
                snap.data().get(field.as_str()).and_then(ExactJson::as_str) == Some(value.as_str())
            }
            SeatKey::Ancestor {
                protocol,
                case_id: a,
            } => {
                let up = |s: &&CaseSnapshot| s.parent().and_then(|p| w.eng.snapshot(p));
                let nearest = successors(Some(snap), up).find(|s| s.protocol() == protocol);
                nearest.is_some_and(|s| s.id() == a)
            }
        }
    }

    fn keyed_mismatch(
        w: &World,
        (seat, shown): (&SeatRecord, &[OpenDebt]),
        case_id: &CaseId,
        owed: &[OpenDebt],
    ) -> bool {
        let admits = key_admits(w, seat.binding(), case_id) && !blind_for(w, case_id, seat.role());
        let mut owed = owed
            .iter()
            .filter(|d| *d.subject() == State && d.role() == seat.role());
        owed.any(|d| {
            let payable = admits && d.seat_label().is_none_or(|l| seat.holds(l));
            shown.contains(d) != payable
        })
    }

    fn check_keyed(w: &World, path: &[Op]) {
        let keyed: Vec<_> = w
            .eng
            .seats()
            .iter()
            .filter(|(_, seat)| {
                let keyed = matches!(
                    seat.binding(),
                    SeatKey::Field { .. } | SeatKey::Ancestor { .. }
                );
                keyed && seat.as_active().is_some()
            })
            .map(|(id, seat)| (id, seat, w.eng.seat_debts(id)))
            .collect();
        for case_id in w.eng.snapshots().keys() {
            let owed = w.eng.debts(case_id);
            let wrong = keyed
                .iter()
                .find(|(_, seat, shown)| keyed_mismatch(w, (seat, shown), case_id, &owed));
            if let Some((seat_id, _, _)) = wrong {
                let d = format!("{seat_id} owes against its key on {case_id}");
                violated("a keyed seat owes exactly under its key", &d, path);
            }
        }
    }

    const MARKERS: [&str; 4] = [
        "links_bounds",
        "tracks_delivery",
        "send_origin",
        "blind_case_bound",
    ];
    const BITS: [u8; 4] = [1, 2, 4, 8];
    const WRITERS: [u8; 5] = [0b0000, 0b0001, 0b0011, 0b0111, 0b1111];

    fn marker_bits(entry: &StoredEntry) -> u8 {
        let ExactJson::Object(payload) = &entry.payload else {
            return 0;
        };
        let on = |(name, _): &(&str, u8)| payload.get(*name) == Some(&ExactJson::Bool(true));
        let set = MARKERS.into_iter().zip(BITS).filter(on);
        set.fold(0, |bits, (_, bit)| bits | bit)
    }

    fn set_markers(entry: &mut StoredEntry, bits: u8) {
        let ExactJson::Object(payload) = &mut entry.payload else {
            return;
        };
        for (name, bit) in MARKERS.into_iter().zip(BITS) {
            payload.remove(name);
            if bits & bit != 0 {
                payload.insert(name.to_owned(), ExactJson::Bool(true));
            }
        }
    }

    fn written_mask(w: &World, entry: &StoredEntry) -> u8 {
        let ExactJson::Object(payload) = &entry.payload else {
            return 0;
        };
        let Some(ExactJson::String(name)) = payload.get("protocol") else {
            return 0;
        };
        let spec = admitted(w.profile);
        let proto = spec
            .cases()
            .protocols()
            .get(&ProtocolName::new(name).unwrap());
        if proto.is_some_and(ProtocolSpec::links_bounds) {
            0b1111
        } else {
            0b1110
        }
    }

    fn one_writer_wrote(opens: &[(u8, u8)]) -> bool {
        let wrote = |row: &u8| opens.iter().all(|(bits, mask)| row & mask == *bits);
        WRITERS.iter().any(wrote)
    }

    fn check_open_markers(before: &Before, w: &World, after: &[StoredEntry], path: &[Op]) {
        let opened = |i: &usize| after[*i].kind == "case-opened";
        let at: Vec<usize> = (before.trail.len()..after.len()).filter(opened).collect();
        let recorded: Vec<(u8, u8)> = at
            .iter()
            .map(|i| (marker_bits(&after[*i]), written_mask(w, &after[*i])))
            .collect();
        let unwritten = |&(n, bits): &(usize, u8)| {
            let mut forged = recorded.clone();
            forged[n].0 = bits;
            !one_writer_wrote(&forged)
        };
        let forgeries = (0..at.len()).flat_map(|n| (0..16).map(move |bits| (n, bits)));
        for (n, bits) in forgeries.filter(unwritten) {
            let mut entries = after.to_vec();
            set_markers(&mut entries[at[n]], bits);
            if replay_from_store(&forged_store(w, entries), w.eng.validators()).is_ok() {
                let d = format!("replay accepted markers {bits:04b} on entry {}", at[n]);
                violated("open markers name one writer", &d, path);
            }
        }
    }

    fn attempted<'a>(before: &'a Before, w: &World, op: Op) -> Option<(&'a OpenDebt, SeatId)> {
        let (seat, case, subject, tag) = match op {
            Op::Answer(i, who, p) => {
                let tag = p.iter().find(|(k, _)| *k == "_tag").map(|(_, v)| *v);
                (w.seat(who).clone(), before.cases.keys().nth(i)?, State, tag)
            }
            Op::Receipt(j, kind @ (Receipt::Ack | Receipt::Late)) => {
                let msg = before.ledger.get(j)?;
                let subject = DebtSubject::Message(msg.id.clone());
                (receipt_seat(w, kind), &msg.case, subject, None)
            }
            Op::Start(_)
            | Op::Cancel(_)
            | Op::Owner(_)
            | Op::Receipt(..)
            | Op::Wait
            | Op::Tick(_)
            | Op::Send
            | Op::Bind
            | Op::Rules(_) => return None,
        };
        let covers = |d: &OpenDebt| match (d.variants(), tag) {
            (Some(vs), Some(t)) => vs.iter().any(|v| v == t),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        };
        let shown = before.seat_debts.get(&seat)?.iter();
        let mut matching = shown.filter(|d| d.case_id() == case && d.subject() == &subject);
        matching.find(|d| covers(d)).map(|d| (d, seat))
    }

    fn check_payable(before: &Before, w: &World, op: Op, res: &Called, path: &[Op]) {
        if before.ledger.iter().any(|m| m.due(before.now)) {
            return;
        }
        let Some((debt, seat)) = attempted(before, w, op) else {
            return;
        };
        match res {
            Ok(_) | Err(EngineError::BoundReached { .. }) => {}
            Err(e) => {
                let (case, subject) = (debt.case_id(), debt.subject());
                let d = format!("{seat} was shown {subject:?} on {case} and was refused: {e}");
                violated("shown debts are payable", &d, path);
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Fit {
        Own,
        NoShape,
        Misfit,
    }

    type Judged = Option<(CaseId, Result<Admission, EngineError>, Fit)>;

    fn fit(w: &World, (case, seat): (&CaseId, &SeatId), p: Payload) -> Fit {
        let eng = &w.eng;
        let debts = eng.debts(case);
        if debts.iter().any(|d| d.shape().is_bound_resolution()) {
            return if p == HOLD || p == ABORT {
                Fit::Own
            } else {
                Fit::NoShape
            };
        }
        let (Some(snap), Some(rec)) = (eng.snapshot(case), eng.seats().get(seat)) else {
            return Fit::NoShape;
        };
        let spec = eng.cases_spec();
        let key = (snap.state().clone(), rec.role().clone());
        let proto = spec.protocols().get(snap.protocol());
        let Some(info) = proto.and_then(|p| p.role_answer_shapes.get(&key)) else {
            return Fit::NoShape;
        };
        let validators = ValidatorRegistry::new();
        let errs = validate_data_map(info.shape(), &payload(p), spec.schemas(), &validators);
        if errs.is_empty() {
            Fit::Own
        } else {
            Fit::Misfit
        }
    }

    fn judge(w: &World, op: Op) -> Judged {
        let (case, seat, candidate, fits) = match op {
            Op::Answer(i, who, p) => {
                let tag = p.iter().find(|(k, _)| *k == "_tag");
                let variant = tag.map(|(_, v)| (*v).to_owned());
                let (case, seat) = (w.case(i), w.seat(who).clone());
                let fits = fit(w, (&case, &seat), p);
                (case, seat, Candidate::Answer { variant }, fits)
            }
            Op::Send => {
                let kind = brief();
                let seat = w.seat(Who::Cos).clone();
                (w.case(0), seat, Candidate::Message { kind }, Fit::Own)
            }
            Op::Start(_)
            | Op::Cancel(_)
            | Op::Owner(_)
            | Op::Receipt(..)
            | Op::Wait
            | Op::Tick(_)
            | Op::Bind
            | Op::Rules(_) => return None,
        };
        let admission = w.eng.admission((&case, &seat), &candidate);
        Some((case, admission, fits))
    }

    fn listed(before: &Before, w: &World, op: Op) -> bool {
        match op {
            Op::Send => (before.moves.iter())
                .any(|m| m.seat_id() == w.seat(Who::Cos) && m.message_kind() == &brief()),
            Op::Start(_)
            | Op::Answer(..)
            | Op::Cancel(_)
            | Op::Owner(_)
            | Op::Receipt(..)
            | Op::Wait
            | Op::Tick(_)
            | Op::Bind
            | Op::Rules(_) => attempted(before, w, op).is_some(),
        }
    }

    fn moved(case: &CaseId, res: &Called) -> bool {
        let (Ok(entries) | Err(EngineError::BoundReached { entries, .. })) = res else {
            return false;
        };
        entries.iter().any(|e| {
            let fact = e.fact();
            let moving = matches!(
                fact,
                Fact::StepTaken { .. }
                    | Fact::BoundLimitReached { .. }
                    | Fact::BoundResolved { .. }
            );
            moving && fact.case_id() == Some(case)
        })
    }

    fn check_moves(
        before: &Before,
        w: &World,
        (op, judged): (Op, &Judged),
        res: &Called,
        path: &[Op],
    ) {
        if before.ledger.iter().any(|m| m.due(before.now)) {
            return;
        }
        let Some((case, admission, fits)) = judged else {
            return;
        };
        if *fits == Fit::Misfit {
            return;
        }
        let (shown, moves) = (listed(before, w, op), moved(case, res));
        let admits = admission.as_ref().is_ok_and(Admission::moves);
        let codes = (admission.as_ref().err(), res.as_ref().err());
        let code = |e: Option<&EngineError>| e.map(EngineError::code);
        let agree = *fits == Fit::NoShape
            || code(codes.0) == code(codes.1)
            || codes.0.is_none()
            || codes.1.is_none();
        if shown != moves || admits != moves || !agree {
            let d = format!("listed {shown}, admitted {admission:?}, called {res:?}");
            violated("listed moves are the moves submission takes", &d, path);
        }
    }

    const WAITING_PROP: &str = "waiting debt means no non-seat move can advance the case";

    fn moved_by_child(before: &Before, op: Op, case: &CaseId) -> bool {
        match op {
            Op::Answer(i, _, _) | Op::Cancel(i) => before.cases.values().nth(i).is_some_and(|c| {
                let listed =
                    (before.cases.get(case)).map_or_else(Vec::new, |s| listed_in(s, "after"));
                c.parent() == Some(case) || listed.contains(&Some(c.id().clone()))
            }),
            Op::Send
            | Op::Start(_)
            | Op::Owner(_)
            | Op::Receipt(..)
            | Op::Wait
            | Op::Tick(_)
            | Op::Bind
            | Op::Rules(_) => false,
        }
    }

    fn clock_missed_other(
        before: &Before,
        res: &Called,
        (case, role): (&CaseId, &RoleName),
    ) -> bool {
        let Ok(entries) = res else {
            return false;
        };
        entries.iter().any(|e| {
            let Fact::AckMissed {
                case_id, message, ..
            } = e.fact()
            else {
                return false;
            };
            case_id == case
                && before
                    .ledger
                    .iter()
                    .any(|m| &m.id == message && &m.to_role != role)
        })
    }

    fn check_waiting_move(before: &Before, op: Op, res: &Called, path: &[Op]) {
        if before.ledger.iter().any(|m| m.due(before.now)) {
            return;
        }
        for debt in before.debts.iter().flatten() {
            if *debt.subject() != State || !debt.is_waiting() {
                continue;
            }
            let target = (debt.case_id(), debt.role());
            if moved(target.0, res) && moved_by_child(before, op, target.0) {
                let d = format!("{} waited on {} but {op:?} moved it", target.0, target.1);
                violated(WAITING_PROP, &d, path);
            }
            if matches!(op, Op::Tick(_)) && clock_missed_other(before, res, target) {
                let d = format!(
                    "{} waited on {} but receipt clock fired",
                    target.0, target.1
                );
                violated(WAITING_PROP, &d, path);
            }
        }
    }

    fn step_waits_on_child(needs: &[NeedSpec], open_children: &[&CaseSnapshot]) -> bool {
        needs.iter().any(|need| match need {
            NeedSpec::Children { protocol, .. } => open_children
                .iter()
                .any(|c| protocol.as_ref().is_none_or(|p| c.protocol() == p)),
            NeedSpec::Any { of } => step_waits_on_child(of, open_children),
            NeedSpec::Check { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => false,
        })
    }

    fn step_waits_on_cases(needs: &[NeedSpec], snap: &CaseSnapshot, all: &WorldCases) -> bool {
        needs.iter().any(|need| match need {
            NeedSpec::CasesEnded { field } => {
                let open = |id: &Option<CaseId>| {
                    let case = id.as_ref().and_then(|id| all.get(id));
                    case.is_some_and(|c| !ended(c.phase()))
                };
                listed_in(snap, field.as_str()).iter().any(open)
            }
            NeedSpec::Parent(_) => {
                let parent = snap.parent().and_then(|id| all.get(id));
                parent.is_some_and(|c| !ended(c.phase()))
            }
            NeedSpec::Any { of } => step_waits_on_cases(of, snap, all),
            NeedSpec::Check { .. }
            | NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => false,
        })
    }

    type WorldCases = BTreeMap<CaseId, CaseSnapshot>;

    fn cases_block_waiting(eng: &Eng, all: &WorldCases, snap: &CaseSnapshot) -> bool {
        eng.cases_spec()
            .protocols()
            .get(snap.protocol())
            .is_some_and(|proto| {
                (proto.steps.iter())
                    .filter(|s| &s.from == snap.state())
                    .any(|s| step_waits_on_cases(&s.needs, snap, all))
            })
    }

    type WorldSnaps<'a> = (&'a BTreeMap<CaseId, CaseSnapshot>, &'a [OpenReceipt]);

    fn child_blocks_waiting(
        eng: &Eng,
        snaps: &BTreeMap<CaseId, CaseSnapshot>,
        snap: &CaseSnapshot,
    ) -> bool {
        let open_children: Vec<&CaseSnapshot> = snaps
            .values()
            .filter(|c| {
                c.parent() == Some(snap.id())
                    && matches!(c.phase(), CasePhase::Open | CasePhase::FinalPendingEffects)
            })
            .collect();
        !open_children.is_empty()
            && eng
                .cases_spec()
                .protocols()
                .get(snap.protocol())
                .is_some_and(|proto| {
                    proto
                        .steps
                        .iter()
                        .filter(|s| &s.from == snap.state())
                        .any(|s| {
                            (proto.is_final(&s.to) && !s.cancels_children())
                                || step_waits_on_child(&s.needs, &open_children)
                        })
                })
    }

    fn waiting_conflict(
        eng: &Eng,
        (snaps, receipts): WorldSnaps<'_>,
        snap: &CaseSnapshot,
        debt: &OpenDebt,
    ) -> Option<String> {
        let (case, role) = (snap.id(), debt.role());
        let clock_blocks = receipts
            .iter()
            .any(|r| r.case_id() == case && r.to_role() != role && r.deadline_at().is_some());
        if clock_blocks {
            return Some(format!(
                "{case} waited on {role} while another role had a receipt clock"
            ));
        }
        if debt.shape().is_bound_resolution() {
            return None;
        }
        if !eng.case_awaited_checks(case).is_empty() {
            return Some(format!("{case} waited on {role} while a check was awaited"));
        }
        if cases_block_waiting(eng, snaps, snap) {
            return Some(format!(
                "{case} waited on {role} while an open case it follows could end"
            ));
        }
        child_blocks_waiting(eng, snaps, snap)
            .then(|| format!("{case} waited on {role} while an open child could move it"))
    }

    fn same_debt_key(a: &OpenDebt, b: &OpenDebt) -> bool {
        (a.role(), a.shape(), a.subject()) == (b.role(), b.shape(), b.subject())
            && (a.reason(), a.seat_label()) == (b.reason(), b.seat_label())
    }

    fn check_seat_waiting_parity(
        eng: &Eng,
        by_case: &BTreeMap<CaseId, Vec<OpenDebt>>,
        path: &[Op],
    ) {
        let pairs = eng
            .seats()
            .keys()
            .flat_map(|seat| eng.seat_debts(seat).into_iter().map(move |sd| (seat, sd)));
        for (seat, sd) in pairs {
            let matched = by_case
                .get(sd.case_id())
                .and_then(|ds| ds.iter().find(|cd| same_debt_key(cd, &sd)));
            if matched.is_none_or(|cd| cd.is_waiting() != sd.is_waiting()) {
                let d = format!(
                    "{seat} waiting disagreed with case debts on {}",
                    sd.case_id()
                );
                violated(WAITING_PROP, &d, path);
            }
        }
    }

    fn check_case_waiting(
        eng: &Eng,
        world: WorldSnaps<'_>,
        (snap, debts): (&CaseSnapshot, &[OpenDebt]),
        path: &[Op],
    ) {
        let case = snap.id();
        for debt in debts {
            if *debt.subject() != State && !debt.is_waiting() {
                let d = format!("ack debt on {case} for {} was not waiting", debt.role());
                violated(WAITING_PROP, &d, path);
            }
            if *debt.subject() != State {
                continue;
            }
            let conflict = waiting_conflict(eng, world, snap, debt);
            if debt.is_waiting()
                && let Some(detail) = conflict
            {
                violated(WAITING_PROP, &detail, path);
            }
            if !debt.is_waiting() && conflict.is_none() {
                let d = format!(
                    "{case} did not wait on {} though no non-seat move could advance it",
                    debt.role()
                );
                violated(WAITING_PROP, &d, path);
            }
        }
    }

    fn check_waiting(eng: &Eng, path: &[Op]) {
        let snaps = eng.snapshots();
        let receipts = eng.open_receipts();
        let by_case: BTreeMap<CaseId, Vec<OpenDebt>> =
            snaps.keys().map(|c| (c.clone(), eng.debts(c))).collect();
        for (case, snap) in &snaps {
            if let Some(debts) = by_case.get(case) {
                check_case_waiting(eng, (&snaps, &receipts), (snap, debts), path);
            }
        }
        check_seat_waiting_parity(eng, &by_case, path);
    }

    fn other_role_sends(eng: &Eng, moves: &[MessageMove], role: &RoleName) -> bool {
        moves.iter().any(|m| {
            eng.seats()
                .get(m.seat_id())
                .is_some_and(|s| s.role() != role)
        })
    }

    fn two_mover_waits(eng: &Eng, cases: &[CaseSnapshot]) -> bool {
        cases.iter().any(|c| {
            let roles: BTreeSet<_> = eng
                .debts(c.id())
                .into_iter()
                .filter(|d| *d.subject() == State && d.is_waiting())
                .map(|d| d.role().clone())
                .collect();
            roles.len() >= 2
        })
    }

    fn send_keeps_waiting(eng: &Eng, cases: &[CaseSnapshot]) -> bool {
        cases.iter().any(|c| {
            let debts = eng.debts(c.id());
            let moves = eng.message_moves(c.id());
            debts.iter().any(|d| {
                *d.subject() == State && d.is_waiting() && other_role_sends(eng, &moves, d.role())
            })
        })
    }

    fn moves_labels(before: &Before, w: &World, op: Op, res: &Called) -> Vec<&'static str> {
        let shown = listed(before, w, op);
        let code = res.as_ref().err().map(EngineError::code);
        let locked =
            matches!(res, Err(EngineError::BoundReached { entries, .. }) if entries.is_empty());
        let answered = |payload| matches!(op, Op::Answer(_, _, p) if p == payload);
        [
            (
                shown && matches!(op, Op::Send) && res.is_ok(),
                "listed send moved",
            ),
            (
                !shown && matches!(op, Op::Send) && locked,
                "locked send refused",
            ),
            (
                !shown && (answered(LEFT) || answered(RIGHT)) && code == Some("UNSATISFIED_NEED"),
                "conjoined variant refused",
            ),
        ]
        .into_iter()
        .filter_map(|(hit, label)| hit.then_some(label))
        .collect()
    }

    fn check_call(before: &Before, w: &World, op: Op, res: &Called, path: &[Op]) {
        let after = w.eng.store().read_all().unwrap();
        if matches!(w.profile, Profile::Acks | Profile::Blind) {
            check_open_markers(before, w, &after, path);
        }
        check_blind(before, w, &after, path);
        check_keyed(w, path);
        check_hook_origins(w, &after, path);
        check_rules(before, w, &after, path);
        check_batch(before, &after, res, path);
        check_bound(before, w, op, res, path);
        check_locks(before, &after, path);
        check_receipt(before, w, op, res, path);
        check_payable(before, w, op, res, path);
        if after.len() != before.trail.len() {
            let ledger = w.ledger_of(&after);
            check_misses(&ledger, w.now.get(), path);
            check_debts(&ledger, &w.eng, path);
            if w.profile == Profile::Acks {
                check_parent(&w.eng, path);
                check_restaged(before, w, &after, path);
            }
            if w.profile == Profile::Cases {
                check_follows(&w.eng, path);
            }
        }
        if let Err(e) = res {
            check_refusal(before, w, e, path);
        }
    }

    fn receipt_labels(before: &Before, w: &World, op: Op, res: &Called) -> Vec<&'static str> {
        let Op::Receipt(j, _) = op else {
            return Vec::new();
        };
        let closed = w
            .eng
            .snapshot(&before.ledger[j].case)
            .is_some_and(|c| c.phase() == CasePhase::Closed);
        let refused = res.as_ref().err().map(EngineError::code) == Some("MESSAGE_NOT_DELIVERED");
        [
            (res.is_ok() && closed, "receipt on a closed case"),
            (refused, "receipt refused undelivered"),
        ]
        .into_iter()
        .filter_map(|(hit, label)| hit.then_some(label))
        .collect()
    }

    fn restaged_labels(before: &Before, w: &World) -> Vec<&'static str> {
        let after = w.eng.store().read_all().unwrap();
        let copied = copied_input(before, &after).is_some();
        copied
            .then_some("copied input re-staged")
            .into_iter()
            .collect()
    }

    fn payable_labels(before: &Before, w: &World, op: Op, res: &Called) -> Vec<&'static str> {
        let shown = attempted(before, w, op).is_some();
        let code = res.as_ref().err().map(EngineError::code);
        let answered = |payload| matches!(op, Op::Answer(_, _, p) if p == payload);
        [
            (shown && res.is_ok(), "shown debt paid"),
            (
                !shown && code == Some("UNAUTHORIZED_CLASS"),
                "hidden authorization refused",
            ),
            (
                !shown && answered(WAIVE) && code == Some("UNSATISFIED_NEED"),
                "hidden any authorization refused",
            ),
            (
                shown && answered(WAIVE) && res.is_ok(),
                "any authorization paid by its other branch",
            ),
            (
                !shown && answered(ABANDON) && code == Some("OPEN_CHILDREN_REMAIN"),
                "hidden final step refused",
            ),
            (
                !shown
                    && matches!(op, Op::Receipt(_, Receipt::Ack | Receipt::Late))
                    && code == Some("MESSAGE_NOT_DELIVERED"),
                "hidden receipt refused",
            ),
        ]
        .into_iter()
        .filter_map(|(hit, label)| hit.then_some(label))
        .collect()
    }

    fn rules_labels(op: Op, res: &Called) -> Vec<&'static str> {
        let adopted = matches!(op, Op::Rules(_)) && res.as_ref().is_ok_and(|e| !e.is_empty());
        adopted.then_some("rules adopted").into_iter().collect()
    }

    fn call_labels(before: &Before, op: Op, res: &Called) -> Vec<&'static str> {
        let Op::Answer(i, who, p) = op else {
            return rules_labels(op, res);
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
        let other = who == Who::Owner && matches!(res, Err(EngineError::SeatNotEligible { .. }));
        [
            (owed && p == HOLD && res.is_ok(), "bound held"),
            (held && refused, "held bound refused"),
            (
                who == Who::Reader && res.is_ok(),
                "blind case answered by its case seat",
            ),
            (other, "blind case refused another seat"),
        ]
        .into_iter()
        .filter_map(|(hit, label)| hit.then_some(label))
        .collect()
    }

    type Fault = (String, Vec<Op>);

    struct Search {
        seen: HashSet<u64>,
        reached: BTreeSet<&'static str>,
        receipts: Option<Fault>,
    }

    struct Found {
        key: Option<u64>,
        path: Vec<Op>,
        labels: Vec<&'static str>,
        receipts: Option<String>,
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
            (
                snap.protocol().as_str() == "missed" && parent.is_some_and(|p| ended(p.phase())),
                "miss case under an ended case",
            ),
        ]
        .into_iter()
        .filter_map(|(hit, label)| hit.then_some(label))
        .collect()
    }

    fn step_cancelled_child(all: &WorldCases, cases: &[CaseSnapshot]) -> bool {
        cases.iter().any(|c| {
            c.phase() == CasePhase::Cancelled
                && c.cancel_reason() == Some("withdrawn")
                && c.parent()
                    .and_then(|p| all.get(p))
                    .is_some_and(|p| p.phase() == CasePhase::Closed)
        })
    }

    fn follow_labels(eng: &Eng, cases: &[CaseSnapshot]) -> Vec<&'static str> {
        let all = eng.snapshots();
        let outcomes = || cases.iter().filter(|c| c.protocol().as_str() == "outcome");
        let phase_of = |id: &Option<CaseId>| {
            id.as_ref()
                .and_then(|i| all.get(i))
                .map(CaseSnapshot::phase)
        };
        let moved = |c: &&CaseSnapshot| matches!(c.state().as_str(), "released" | "closed");
        let listed = |c: &CaseSnapshot| listed_in(c, "after");
        let live =
            |c: &CaseSnapshot| c.phase() == CasePhase::Open && c.state().as_str() == "ordered";
        let waits = outcomes().any(|c| {
            live(c)
                && cases_block_waiting(eng, &all, c)
                && (eng.debts(c.id()).iter()).any(|d| *d.subject() == State && !d.is_waiting())
        });
        let cancelled = |c: &&CaseSnapshot| {
            listed(c)
                .iter()
                .any(|i| phase_of(i) == Some(CasePhase::Cancelled))
        };
        let held = |pred: fn(Option<CasePhase>) -> bool| {
            outcomes().any(|c| live(c) && listed(c).iter().any(|i| pred(phase_of(i))))
        };
        [
            (waits, "case waits on an open case"),
            (
                outcomes().filter(moved).any(|c| !listed(c).is_empty()),
                "case released after its cases ended",
            ),
            (
                outcomes().filter(moved).any(|c| cancelled(&c)),
                "case released after a cancel",
            ),
            (held(|p| p.is_none()), "case held by an unknown case"),
            (
                held(|p| p.is_some_and(|p| !ended(p))),
                "case held by a listed case still open",
            ),
            (
                step_cancelled_child(&all, cases),
                "step cancelled open children",
            ),
        ]
        .into_iter()
        .filter_map(|(hit, label)| hit.then_some(label))
        .collect()
    }

    fn redelivered(trail: &[Fact]) -> bool {
        let mut withheld = BTreeSet::new();
        for fact in trail {
            if let Fact::MessageWithheld {
                message, seat_id, ..
            } = fact
            {
                withheld.insert((message.clone(), seat_id.clone()));
            }
            if let Fact::MessageDelivered(d) = fact
                && withheld.contains(&(d.message().clone(), d.seat_id().clone()))
            {
                return true;
            }
        }
        false
    }

    fn origin_labels(trail: &[StoredEntry]) -> Vec<&'static str> {
        let checked: Vec<_> = trail.iter().map(|e| e.clone().check().unwrap()).collect();
        let direct = |m: &FactId| {
            (checked.iter()).any(|e| e.id() == m && direct_message(e.fact()).is_some())
        };
        let binds = |e: &Entry| {
            let batch = checked.iter().filter(|b| b.batch_id() == e.batch_id());
            batch
                .into_iter()
                .any(|b| matches!(b.fact(), Fact::SeatBound { .. }))
        };
        let mut out = Vec::new();
        for e in &checked {
            let withheld =
                matches!(e.fact(), Fact::MessageWithheld { message, .. } if direct(message));
            out.extend(withheld.then_some("direct message withheld"));
            let caught_up = matches!(e.fact(), Fact::MessageDelivered(_)) && binds(e);
            out.extend(caught_up.then_some("late seat caught up"));
        }
        let reopened = ledger(trail)
            .iter()
            .any(|m| matches!(m.hold, Hold::Reopened(_)));
        out.extend(reopened.then_some("withheld receipt reopened"));
        out
    }

    fn world_labels(eng: &Eng) -> Vec<&'static str> {
        let away = eng.role_availability().values().any(|available| !available);
        let entries = eng.store().read_all().unwrap();
        let trail = facts(&entries);
        let delivered = trail.iter().any(|f| matches!(f, Fact::MessageDelivered(_)));
        let withheld = trail
            .iter()
            .any(|f| matches!(f, Fact::MessageWithheld { .. }));
        let missed = |kind| {
            trail
                .iter()
                .any(|f| matches!(f, Fact::AckMissed { action, .. } if *action == kind))
        };
        let followed = |c: &CaseSnapshot| {
            c.protocol().as_str() == "outcome" && c.state().as_str() == "winding"
        };
        let cases: Vec<_> = eng.snapshots().into_values().collect();
        let two_mover = two_mover_waits(eng, &cases);
        let send_keeps = send_keeps_waiting(eng, &cases);
        let by_case: Vec<_> = cases.iter().flat_map(|c| labels(c, eng)).collect();
        let follows = follow_labels(eng, &cases);
        by_case
            .into_iter()
            .chain(follows)
            .chain(away.then_some("owner away"))
            .chain(delivered.then_some("message delivered"))
            .chain(withheld.then_some("message withheld"))
            .chain(missed(MissActionKind::Redeliver).then_some("miss redelivered"))
            .chain(missed(MissActionKind::Open).then_some("miss opened a case"))
            .chain(redelivered(&trail).then_some("withheld then delivered"))
            .chain(
                cases
                    .iter()
                    .any(followed)
                    .then_some("parent followed its child"),
            )
            .chain(two_mover.then_some("two-mover state waits on each role"))
            .chain(send_keeps.then_some("other-role send keeps waiting"))
            .chain(origin_labels(&entries))
            .collect()
    }

    fn check_appended(w: &World, path: &[Op]) -> Option<String> {
        check_replay(w, path);
        (w.profile == Profile::Acks)
            .then(|| receipts_fault(w))
            .flatten()
    }

    fn expand(path: &[Op], seen: &HashSet<u64>) -> Vec<Found> {
        let mut w = build(path);
        let before = Before::of(&w);
        let mut found = Vec::new();
        for op in ops(&w) {
            let judged = judge(&w, op);
            let res = apply(&mut w, op);
            let mut trail = path.to_vec();
            trail.push(op);
            let waited = matches!(op, Op::Wait);
            if !waited {
                check_call(&before, &w, op, &res, &trail);
                check_moves(&before, &w, (op, &judged), &res, &trail);
                check_waiting_move(&before, op, &res, &trail);
            }
            let labels = [
                call_labels(&before, op, &res),
                receipt_labels(&before, &w, op, &res),
                payable_labels(&before, &w, op, &res),
                moves_labels(&before, &w, op, &res),
                restaged_labels(&before, &w),
            ]
            .concat();
            let appended = before.trail.len() != w.eng.store().read_all().unwrap().len();
            if !appended && !waited {
                found.push(Found {
                    key: None,
                    path: trail,
                    labels,
                    receipts: None,
                });
                continue;
            }
            let receipts = appended.then(|| check_appended(&w, &trail)).flatten();
            let key = key(&w);
            let fresh = !seen.contains(&key);
            if fresh {
                check_children(&w.eng, &trail);
                check_waiting(&w.eng, &trail);
            }
            let labels = [labels, world_labels(&w.eng)].concat();
            let key = fresh.then_some(key);
            found.push(Found {
                key,
                path: trail,
                labels,
                receipts,
            });
            w = build(path);
        }
        found
    }

    fn expand_all(part: &[Vec<Op>], seen: &HashSet<u64>) -> Vec<Found> {
        part.iter().flat_map(|p| expand(p, seen)).collect()
    }

    static EXPLORE_LOCK: Mutex<()> = Mutex::new(());

    const WORKER_ENV_KEYS: [&str; 5] = [
        "TELAR_WORKERS",
        "TELAR_EXPLORE_WORKERS",
        "CARGO_BUILD_JOBS",
        "NEXTEST_TEST_THREADS",
        "RUST_TEST_THREADS",
    ];

    fn resolve_explore_workers(
        lookup: impl Fn(&str) -> Option<String>,
        parallelism: usize,
    ) -> usize {
        const DEFAULT_MAX_WORKERS: usize = 4;
        for key in WORKER_ENV_KEYS {
            if let Some(raw) = lookup(key)
                && let Ok(parsed) = raw.parse::<usize>()
                && parsed > 0
            {
                return parsed;
            }
        }
        parallelism.clamp(1, DEFAULT_MAX_WORKERS)
    }

    fn explore_workers() -> usize {
        #[expect(
            clippy::disallowed_methods,
            reason = "explore reads its worker budget from the environment"
        )]
        let lookup = |key: &str| env::var(key).ok();
        let parallelism = thread::available_parallelism().map_or(1, NonZeroUsize::get);
        resolve_explore_workers(lookup, parallelism)
    }

    fn expand_level(frontier: &[Vec<Op>], seen: &HashSet<u64>) -> Vec<Found> {
        let workers = explore_workers();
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
            if search.receipts.is_none() {
                search.receipts = found.receipts.map(|d| (d, found.path.clone()));
            }
            if found.key.is_some_and(|k| search.seen.insert(k)) {
                next.push(found.path);
            }
        }
        next
    }

    fn explore(profile: Profile, depth: usize) -> Search {
        let _guard = EXPLORE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let root = start(profile);
        let start = vec![Op::Start(profile)];
        check_replay(&root, &start);
        check_waiting(&root.eng, &start);
        let mut search = Search {
            seen: HashSet::from([key(&root)]),
            reached: BTreeSet::new(),
            receipts: None,
        };
        let mut frontier = vec![start];
        for _ in 0..depth {
            frontier = advance(&mut search, &frontier);
        }
        if let Some((detail, path)) = &search.receipts {
            violated("open receipts agree with the trail", detail, path);
        }
        search
    }

    #[test]
    fn every_call_sequence_keeps_the_engine_promises() {
        let search = explore(Profile::Base, SHALLOW);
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
        let search = explore(Profile::Base, DEEP);
        assert_reached(&search, REACHED);
    }

    #[test]
    fn every_ack_sequence_keeps_the_engine_promises() {
        let search = explore(Profile::Acks, SHALLOW);
        let wanted = ["miss redelivered", "miss opened a case", "message withheld"];
        assert_reached(&search, &wanted);
    }

    #[test]
    #[ignore = "deep run in release: just formal"]
    fn every_deeper_ack_sequence_keeps_the_engine_promises() {
        let search = explore(Profile::Acks, DEEP);
        assert_reached(&search, ACK_REACHED);
    }

    #[test]
    fn every_cases_sequence_keeps_the_engine_promises() {
        let search = explore(Profile::Cases, SHALLOW);
        assert_reached(&search, &["case waits on an open case"]);
    }

    #[test]
    #[ignore = "deep run in release: just formal"]
    fn every_deeper_cases_sequence_keeps_the_engine_promises() {
        assert_reached(&explore(Profile::Cases, DEEP), CASES_REACHED);
    }

    #[test]
    fn every_blind_sequence_keeps_the_engine_promises() {
        let shallow = BLIND_REACHED
            .iter()
            .filter(|l| **l != "locked send refused");
        assert_reached(
            &explore(Profile::Blind, SHALLOW),
            &shallow.copied().collect::<Vec<_>>(),
        );
    }

    #[test]
    #[ignore = "deep run in release: just formal"]
    fn every_deeper_blind_sequence_keeps_the_engine_promises() {
        assert_reached(&explore(Profile::Blind, DEEP), BLIND_REACHED);
    }

    fn pick_workers(env: &[(&str, &str)], cores: usize) -> usize {
        resolve_explore_workers(
            |key| {
                env.iter()
                    .find_map(|(k, v)| (*k == key).then(|| (*v).to_owned()))
            },
            cores,
        )
    }

    #[test]
    fn explore_worker_budget_honours_precedence_and_ignores_non_positive_values() {
        assert_eq!(pick_workers(&[], 18), 4);
        assert_eq!(pick_workers(&[], 2), 2);
        assert_eq!(pick_workers(&[], 0), 1);
        assert_eq!(
            pick_workers(
                &[("TELAR_WORKERS", "2"), ("TELAR_EXPLORE_WORKERS", "6")],
                18
            ),
            2
        );
        assert_eq!(
            pick_workers(
                &[("TELAR_EXPLORE_WORKERS", "6"), ("CARGO_BUILD_JOBS", "3")],
                18
            ),
            6
        );
        assert_eq!(
            pick_workers(
                &[("CARGO_BUILD_JOBS", "3"), ("NEXTEST_TEST_THREADS", "5")],
                18
            ),
            3
        );
        assert_eq!(
            pick_workers(
                &[
                    ("NEXTEST_TEST_THREADS", "num-cpus"),
                    ("RUST_TEST_THREADS", "3")
                ],
                18
            ),
            3
        );
        assert_eq!(
            pick_workers(
                &[("TELAR_WORKERS", "0"), ("NEXTEST_TEST_THREADS", "num-cpus")],
                18
            ),
            4
        );
    }
}

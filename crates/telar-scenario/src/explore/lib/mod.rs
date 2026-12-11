mod bank;
mod check;
mod report;
mod world;

use self::bank::Bank;
use self::check::replay_diff;
use self::report::{Found, ReplayCode};
use self::world::{Action, Eng, Seams, actions, apply, seatings, shown_debts, stranded};
pub use self::world::{
    ProjectedStranded, SpentSteps, StrandedSource, stranded_case, stranded_cases,
};
use crate::loader::LoadedScenario;
use crate::plugin::{PluginHost, PluginSet};
use crate::runner::SeedTrail;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::rc::Rc;
use telar_core::case::EngineError;
use telar_core::protocol::{ValidatorRegistry, sha256_hex};
use telar_core::trail::{MemoryTrailStore, StoredEntry, TrailStore};
use telar_core::world::{Clock, EvaluatorRegistry, TimestampMs};

pub use self::report::ExploreReport;

#[derive(Debug)]
pub struct ExploreOptions<'a> {
    pub depth: usize,
    pub max_states: usize,
    pub validators: fn() -> ValidatorRegistry,
    pub evaluators: fn() -> EvaluatorRegistry,
    pub plugins: Option<&'a PluginSet>,
}

struct Node {
    eng: Eng,
    refused: bool,
    key: String,
    now: TimestampMs,
    root: String,
    path: Vec<Value>,
    depth: usize,
    actions: Vec<Action>,
}

struct Root {
    trail: MemoryTrailStore,
    now: TimestampMs,
    batch: String,
}

type Refold = fn(&Seams, &Eng, &MemoryTrailStore, TimestampMs) -> Result<Eng, EngineError>;

struct World {
    root: String,
    path: Vec<Value>,
    depth: usize,
    found: Vec<Found>,
    replayed: Option<Eng>,
    refused: bool,
}

struct Search {
    seams: Seams,
    refold: Refold,
    last_root: Option<Eng>,
    root_chain: (String, usize),
    bank: Bank,
    report: ExploreReport,
    frontier: VecDeque<Node>,
    visited: BTreeSet<String>,
    depth: usize,
}

pub fn explore(
    scenario: &LoadedScenario,
    seed: &SeedTrail,
    options: &ExploreOptions<'_>,
) -> Result<ExploreReport, String> {
    search(scenario, seed, options, Seams::refold)
}

fn search(
    scenario: &LoadedScenario,
    seed: &SeedTrail,
    options: &ExploreOptions<'_>,
    refold: Refold,
) -> Result<ExploreReport, String> {
    let seams = Seams {
        validators: options.validators,
        evaluators: options.evaluators,
        host: Rc::new(RefCell::new(PluginHost::new(options.plugins))),
        known: vec![scenario.spec.cases().clone()],
    };
    let mut search = Search {
        seams,
        refold,
        last_root: None,
        root_chain: (String::new(), 0),
        bank: Bank::from_entries(scenario.spec.cases(), &seed.entries),
        report: ExploreReport::new(&scenario.id, options),
        frontier: VecDeque::new(),
        visited: BTreeSet::new(),
        depth: options.depth,
    };
    for root in roots(seed)? {
        if search.report.worlds >= options.max_states {
            search.report.budget_hit = true;
            break;
        }
        search.report.roots = search.report.roots.saturating_add(1);
        search.start(root);
    }
    search.run(options.max_states);
    let shutdown = search.seams.host.borrow_mut().shutdown();
    shutdown.map_err(|err| format!("plugin shutdown failed: {err}"))?;
    Ok(search.report)
}

fn roots(seed: &SeedTrail) -> Result<Vec<Root>, String> {
    let artifacts = seed.trail.read_spec_artifacts();
    let artifacts = artifacts.map_err(|err| err.to_string())?;
    let rules = seed.trail.read_rules_artifacts();
    let rules = rules.map_err(|err| err.to_string())?;
    let stored = seed.trail.read_all().map_err(|err| err.to_string())?;
    let mut roots = Vec::new();
    let mut prefix = Vec::with_capacity(stored.len());
    let mut entries = stored.into_iter().peekable();
    while let Some(entry) = entries.next() {
        let batch = entry.batch_id.clone();
        let at = TimestampMs::new(entry.at_ms);
        prefix.push(entry);
        let next = entries.peek();
        if next.is_some_and(|next| next.batch_id == batch) {
            continue;
        }
        let parts = MemoryTrailStore::from_parts(artifacts.clone(), prefix.clone());
        let trail = parts.with_rules_artifacts(rules.clone());
        let now = if next.is_some() { at } else { seed.now };
        roots.push(Root { trail, now, batch });
    }
    Ok(roots)
}

fn chain_key(key: &str, entries: &[StoredEntry]) -> String {
    let field = |value: Option<&str>| value.map_or_else(|| String::from("-"), |v| format!("+{v}"));
    let entry = |e: &StoredEntry| {
        let seq = e.seq.map(|seq| seq.to_string());
        let provenance = &e.provenance;
        [
            field(seq.as_deref()),
            e.batch_id.clone(),
            e.id.clone(),
            e.at_ms.to_string(),
            e.spec_version.clone(),
            field(e.case_id.as_deref()),
            provenance.source.clone(),
            field(provenance.r#ref.as_deref()),
            provenance.method.clone(),
            e.kind.clone(),
            e.payload.to_json_string(),
        ]
        .join("\0")
    };
    let fold = |key: String, e: &StoredEntry| sha256_hex(&format!("{key}\0{}", entry(e)));
    entries.iter().fold(key.to_owned(), fold)
}

fn world_key(chain: &str, now: TimestampMs) -> String {
    sha256_hex(&format!("{chain}\0{}", now.as_i64()))
}

impl World {
    fn replay(&mut self, code: ReplayCode, detail: String) {
        let found = Found::replay(code, detail, &self.root, &self.path);
        self.found.push(found);
    }

    const fn new(root: String, path: Vec<Value>, depth: usize) -> Self {
        Self {
            root,
            path,
            depth,
            found: Vec::new(),
            replayed: None,
            refused: false,
        }
    }
}

impl Search {
    fn start(&mut self, root: Root) {
        let entries = root.trail.entries();
        let (chain, seen) = &self.root_chain;
        let key = chain_key(chain, entries.get(*seen..).unwrap_or_default());
        self.root_chain = (key.clone(), entries.len());
        let world = World::new(root.batch, Vec::new(), 0);
        let chained = self.last_root.take().map(|prev| {
            let refolded = self.seams.refold(&prev, &root.trail, root.now);
            refolded.or_else(|_| self.seams.open(&root.trail, root.now))
        });
        let base = chained.unwrap_or_else(|| self.seams.open(&root.trail, root.now));
        match base.and_then(|base| Ok((self.seams.fork(&base, root.now)?, base))) {
            Ok((live, base)) => {
                self.settle(live, world, (&base, &key));
                self.last_root = Some(base);
            }
            Err(err) => self.refuse(world, &err),
        }
    }

    fn refuse(&mut self, mut world: World, err: &EngineError) {
        world.replay(ReplayCode::Refused, err.to_string());
        self.report.world(None, world.found, BTreeSet::new());
    }

    fn run(&mut self, max_states: usize) {
        while let Some(node) = self.frontier.pop_front() {
            if !self.expand(&node, max_states) {
                return;
            }
        }
    }

    fn expand(&mut self, node: &Node, max_states: usize) -> bool {
        for action in &node.actions {
            if self.report.worlds >= max_states {
                self.report.budget_hit = true;
                return false;
            }
            self.step(node, action);
        }
        true
    }

    fn step(&mut self, node: &Node, action: &Action) {
        self.report.edges = self.report.edges.saturating_add(1);
        let depth = node.depth.saturating_add(1);
        let mut world = World::new(node.root.clone(), node.path.clone(), depth);
        let reopened = node
            .refused
            .then(|| self.seams.open(node.eng.store(), node.now));
        let reopened = match reopened.transpose() {
            Ok(reopened) => reopened,
            Err(err) => return self.refuse(world, &err),
        };
        let base = reopened.as_ref().unwrap_or(&node.eng);
        match self.seams.fork(base, node.now) {
            Ok(mut live) => {
                if self.commit(&mut live, action, &mut world, base) {
                    self.settle(live, world, (base, &node.key));
                }
            }
            Err(err) => self.refuse(world, &err),
        }
    }

    fn commit(&mut self, live: &mut Eng, action: &Action, world: &mut World, base: &Eng) -> bool {
        let now = live.clock_mut().now_utc_ms();
        match apply(live, action) {
            Ok(()) => {}
            Err(EngineError::BoundReached { entries, .. }) if !entries.is_empty() => {}
            Err(err) => {
                self.report.exempt(err.code());
                return false;
            }
        }
        world.path.push(report::step(action, now));
        let now = live.clock_mut().now_utc_ms();
        let base = world.replayed.as_ref().unwrap_or(base);
        match (self.refold)(&self.seams, base, live.store(), now) {
            Ok(replayed) => {
                if let Some(detail) = replay_diff(live, &replayed) {
                    world.replay(ReplayCode::Mismatch, detail);
                }
                world.replayed = Some(replayed);
                world.refused = false;
            }
            Err(err) => {
                world.replay(ReplayCode::Refused, err.to_string());
                world.replayed = None;
                world.refused = true;
            }
        }
        true
    }

    fn settle(&mut self, mut live: Eng, mut world: World, (base, key): (&Eng, &str)) {
        for seat in seatings(&live) {
            self.commit(&mut live, &seat, &mut world, base);
        }
        let now = live.clock_mut().now_utc_ms();
        let known = base.store().entries().len();
        let fresh = live.store().entries().get(known..).unwrap_or_default();
        let chain = chain_key(key, fresh);
        let key = world_key(&chain, now);
        if !self.visited.insert(key.clone()) {
            self.report.found(Some(&key), world.found);
            return;
        }
        let replayed = world.replayed.take().unwrap_or(live);
        self.report.deepest = self.report.deepest.max(world.depth);
        let shown = shown_debts(&replayed);
        for case in stranded((&replayed, &shown), |_| false) {
            let found = Found::stranded(&case, &world.root, &world.path);
            world.found.push(found);
        }
        let (actions, gaps) = actions((&replayed, &shown), &self.bank, now);
        self.report.world(Some(&key), world.found, gaps);
        if world.depth < self.depth {
            self.frontier.push_back(Node {
                eng: replayed,
                refused: world.refused,
                key: chain,
                now,
                root: world.root,
                path: world.path,
                depth: world.depth,
                actions,
            });
        }
    }
}

#[cfg(test)]
mod tests;

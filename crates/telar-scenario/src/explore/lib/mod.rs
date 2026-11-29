mod bank;
mod check;
mod report;
mod world;

use self::bank::Bank;
use self::check::replay_diff;
use self::report::{Found, ReplayCode};
use self::world::{Action, Eng, Seams, actions, apply, seatings, stranded};
use crate::loader::LoadedScenario;
use crate::plugin::{PluginHost, PluginSet};
use crate::runner::SeedTrail;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::rc::Rc;
use telar_core::case::EngineError;
use telar_core::protocol::ValidatorRegistry;
use telar_core::trail::MemoryTrailStore;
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
    trail: MemoryTrailStore,
    now: TimestampMs,
    path: Vec<Value>,
    depth: usize,
    actions: Vec<Action>,
}

type Reopen = fn(&Seams, &MemoryTrailStore, TimestampMs) -> Result<Eng, EngineError>;

struct World {
    path: Vec<Value>,
    depth: usize,
    found: Vec<Found>,
    replayed: Option<Eng>,
}

struct Search {
    seams: Seams,
    reopen: Reopen,
    bank: Bank,
    report: ExploreReport,
    frontier: VecDeque<Node>,
    depth: usize,
}

pub fn explore(
    scenario: &LoadedScenario,
    seed: &SeedTrail,
    options: &ExploreOptions<'_>,
) -> Result<ExploreReport, String> {
    search(scenario, seed, options, Seams::open)
}

fn search(
    scenario: &LoadedScenario,
    seed: &SeedTrail,
    options: &ExploreOptions<'_>,
    reopen: Reopen,
) -> Result<ExploreReport, String> {
    let seams = Seams {
        validators: options.validators,
        evaluators: options.evaluators,
        host: Rc::new(RefCell::new(PluginHost::new(options.plugins))),
    };
    let mut search = Search {
        seams,
        reopen,
        bank: Bank::from_entries(scenario.spec.cases(), &seed.entries),
        report: ExploreReport::new(&scenario.id, options),
        frontier: VecDeque::new(),
        depth: options.depth,
    };
    let root = search
        .seams
        .open(&seed.trail, seed.now)
        .map_err(|err| err.to_string())?;
    search.settle(root, World::new(Vec::new(), 0));
    search.run(options.max_states);
    let shutdown = search.seams.host.borrow_mut().shutdown();
    shutdown.map_err(|err| format!("plugin shutdown failed: {err}"))?;
    Ok(search.report)
}

impl World {
    fn replay(&mut self, code: ReplayCode, detail: String) {
        self.found.push(Found::replay(code, detail, &self.path));
    }

    const fn new(path: Vec<Value>, depth: usize) -> Self {
        Self {
            path,
            depth,
            found: Vec::new(),
            replayed: None,
        }
    }
}

impl Search {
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
        let mut world = World::new(node.path.clone(), node.depth.saturating_add(1));
        match self.seams.open(&node.trail, node.now) {
            Ok(mut live) => {
                if self.commit(&mut live, action, &mut world) {
                    self.settle(live, world);
                }
            }
            Err(err) => {
                world.replay(ReplayCode::Refused, err.to_string());
                self.report.world(world.found, BTreeSet::new());
            }
        }
    }

    fn commit(&mut self, live: &mut Eng, action: &Action, world: &mut World) -> bool {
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
        match (self.reopen)(&self.seams, live.store(), now) {
            Ok(replayed) => {
                if let Some(detail) = replay_diff(live, &replayed) {
                    world.replay(ReplayCode::Mismatch, detail);
                }
                world.replayed = Some(replayed);
            }
            Err(err) => {
                world.replay(ReplayCode::Refused, err.to_string());
                world.replayed = None;
            }
        }
        true
    }

    fn settle(&mut self, mut live: Eng, mut world: World) {
        for seat in seatings(&live) {
            self.commit(&mut live, &seat, &mut world);
        }
        let now = live.clock_mut().now_utc_ms();
        let trail = live.store().clone();
        let replayed = world.replayed.take().unwrap_or(live);
        self.report.deepest = self.report.deepest.max(world.depth);
        for case in stranded(&replayed) {
            world.found.push(Found::stranded(&case, &world.path));
        }
        let (actions, gaps) = actions(&replayed, &self.bank, now);
        self.report.world(world.found, gaps);
        if world.depth < self.depth {
            self.frontier.push_back(Node {
                trail,
                now,
                path: world.path,
                depth: world.depth,
                actions,
            });
        }
    }
}

#[cfg(test)]
mod tests;

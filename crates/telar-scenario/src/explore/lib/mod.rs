mod bank;
mod check;
mod report;
mod world;

use self::bank::Bank;
use self::check::replay_diff;
use self::world::{Action, Eng, Seams, actions, apply, seatings, stranded};
use crate::loader::LoadedScenario;
use crate::plugin::{PluginHost, PluginSet};
use crate::runner::SeedTrail;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use telar_core::case::replay_from_store_with;
use telar_core::protocol::{CasesSpec, ValidatorRegistry};
use telar_core::trail::MemoryTrailStore;
use telar_core::world::{Clock, EvaluatorRegistry, TimestampMs};

pub use self::report::ExploreReport;
use self::report::Violation;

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

struct Search<'a> {
    seams: Seams,
    spec: &'a CasesSpec,
    bank: Bank,
    report: ExploreReport,
    frontier: VecDeque<Node>,
}

pub fn explore(
    scenario: &LoadedScenario,
    seed: &SeedTrail,
    options: &ExploreOptions<'_>,
) -> Result<ExploreReport, String> {
    let seams = Seams {
        validators: options.validators,
        evaluators: options.evaluators,
        host: Rc::new(RefCell::new(PluginHost::new(options.plugins))),
    };
    let mut evaluators = (options.evaluators)();
    let seeded = replay_from_store_with(&seed.trail, &(options.validators)(), &mut evaluators)
        .map_err(|err| format!("seed trail does not replay: {err}"))?;
    let spec = scenario.spec.cases();
    let bank = Bank::from_entries(spec, seeded.entries());
    let report = ExploreReport::new(&scenario.id, options);
    let mut search = Search {
        seams,
        spec,
        bank,
        report,
        frontier: VecDeque::new(),
    };
    let root = search
        .seams
        .open(&seed.trail, seed.now)
        .map_err(|err| err.to_string())?;
    search.settle(root, Vec::new(), 0);
    search.run(options);
    let shutdown = search.seams.host.borrow_mut().shutdown();
    shutdown.map_err(|err| format!("plugin shutdown failed: {err}"))?;
    Ok(search.report)
}

impl Search<'_> {
    fn run(&mut self, options: &ExploreOptions<'_>) {
        while let Some(node) = self.frontier.pop_front() {
            if node.depth < options.depth && !self.expand(&node, options.max_states) {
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
        let Ok(mut live) = self.seams.open(&node.trail, node.now) else {
            return;
        };
        self.report.edges = self.report.edges.saturating_add(1);
        if let Err(err) = apply(&mut live, action) {
            self.report.refused(err.code());
            return;
        }
        let mut path = node.path.clone();
        path.push(report::step(action, node.now));
        self.settle(live, path, node.depth.saturating_add(1));
    }

    fn settle(&mut self, mut live: Eng, mut path: Vec<Value>, depth: usize) {
        let now = live.clock_mut().now_utc_ms();
        for seat in seatings(&live, self.spec) {
            match apply(&mut live, &seat) {
                Ok(()) => path.push(report::step(&seat, now)),
                Err(err) => self.report.refused(err.code()),
            }
        }
        self.report.worlds = self.report.worlds.saturating_add(1);
        self.report.deepest = self.report.deepest.max(depth);
        let trail = live.store().clone();
        let replayed = match self.seams.open(&trail, now) {
            Ok(engine) => engine,
            Err(err) => {
                self.report
                    .violate(Violation::replay("REPLAY_REFUSED", &err.to_string(), &path));
                return;
            }
        };
        if let Some(detail) = replay_diff(&live, &replayed) {
            self.report
                .violate(Violation::replay("REPLAY_MISMATCH", &detail, &path));
        }
        for case in stranded(&replayed) {
            self.report.violate(Violation::stranded(&case, &path));
        }
        let (actions, gaps) = actions(&replayed, &self.bank, now);
        self.report.gaps.extend(gaps);
        self.frontier.push_back(Node {
            trail,
            now,
            path,
            depth,
            actions,
        });
    }
}

pub(super) type Counts = BTreeMap<String, usize>;

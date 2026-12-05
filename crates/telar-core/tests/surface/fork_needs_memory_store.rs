use telar_core::case::{Engine, EngineError};
use telar_core::protocol::ValidatorRegistry;
use telar_core::trail::TrailStore;
use telar_core::world::{Clock, NoEvaluators};

fn fork_any<S: TrailStore + Clone, C: Clock>(
    engine: &Engine<S, C>,
    clock: C,
) -> Result<Engine<S, C>, EngineError> {
    engine.fork(
        (Vec::new(), &[]),
        clock,
        ValidatorRegistry::new(),
        (Box::new(NoEvaluators), |_| Ok(None)),
    )
}

fn main() {}

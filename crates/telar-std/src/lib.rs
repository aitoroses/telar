pub mod brief;
pub mod judgment;
pub mod plan;
pub mod prose;
pub mod reading;
pub mod verdict;

pub use self::judgment::register_evaluators;

use telar_core::protocol::ValidatorRegistry;

pub fn register_validators(registry: &mut ValidatorRegistry) {
    prose::register_validators(registry);
    brief::register_validators(registry);
}

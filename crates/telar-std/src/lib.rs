pub mod action;
pub mod brief;
pub mod effects;
pub mod host;
pub mod judgment;
pub mod observe;
pub mod prose;

pub use self::judgment::register_evaluators;

use telar_core::protocol::ValidatorRegistry;

pub fn register_validators(registry: &mut ValidatorRegistry) {
    prose::register_validators(registry);
    brief::register_validators(registry);
}

pub mod action;
pub mod brief;
pub mod host;
pub mod iso_utc;
pub mod judgment;
pub mod observe;
pub mod prose;
pub mod work_ref;

pub use self::judgment::register_evaluators;

use telar_core::protocol::ValidatorRegistry;

pub fn register_validators(registry: &mut ValidatorRegistry) {
    prose::register_validators(registry);
    brief::register_validators(registry);
    iso_utc::register_validators(registry);
    work_ref::register_validators(registry);
}

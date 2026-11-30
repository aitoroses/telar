pub mod config;
pub mod plugin;

pub use self::config::{ModuleSource, eval_config_module};
pub use self::plugin::{
    DEFAULT_MAX_STACK_BYTES, DEFAULT_MEMORY_BYTES, JsError, JsPlugin, Limits, VerifiedModule,
};

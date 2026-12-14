pub mod clock;
pub mod files;
pub mod network;
pub mod process;

#[cfg(target_vendor = "apple")]
use std::sync::{Mutex, PoisonError};

#[cfg(target_vendor = "apple")]
static DESCRIPTORS: Mutex<()> = Mutex::new(());

fn fd_exclusive<T>(act: impl FnOnce() -> T) -> T {
    #[cfg(target_vendor = "apple")]
    let _held = DESCRIPTORS.lock().unwrap_or_else(PoisonError::into_inner);
    act()
}

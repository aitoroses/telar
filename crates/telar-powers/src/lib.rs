pub mod clock;
pub mod files;
pub mod network;
pub mod process;

#[cfg(test)]
#[path = "fd_exclusive_test.rs"]
mod fd_exclusive_test;

#[cfg(test)]
use std::sync::TryLockError;
#[cfg(any(target_vendor = "apple", test))]
use std::sync::{Mutex, MutexGuard, PoisonError};

#[cfg(any(target_vendor = "apple", test))]
static DESCRIPTORS: Mutex<()> = Mutex::new(());

fn fd_exclusive<T>(act: impl FnOnce() -> T) -> T {
    #[cfg(any(target_vendor = "apple", test))]
    let _held = hold();
    act()
}

#[cfg(all(target_vendor = "apple", not(test)))]
fn hold() -> MutexGuard<'static, ()> {
    DESCRIPTORS.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
fn hold() -> MutexGuard<'static, ()> {
    match DESCRIPTORS.try_lock() {
        Ok(held) => held,
        Err(TryLockError::Poisoned(held)) => held.into_inner(),
        Err(TryLockError::WouldBlock) => {
            fd_exclusive_test::contended();
            DESCRIPTORS.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }
}

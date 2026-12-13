use super::HeldLock;

impl Drop for HeldLock {
    fn drop(&mut self) {
        let _unlocked = self.0.unlock();
    }
}

#[cfg(test)]
#[path = "held_lock_test.rs"]
mod tests;

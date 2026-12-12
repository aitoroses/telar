use core::sync::atomic::{AtomicBool, Ordering};
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::flag;
use std::io;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct StopRequest {
    flag: Arc<AtomicBool>,
}

impl StopRequest {
    pub fn on_signals() -> io::Result<Self> {
        let flag = Arc::new(AtomicBool::new(false));
        for sig in [SIGINT, SIGTERM] {
            flag::register_conditional_shutdown(sig, 1, Arc::clone(&flag))?;
            flag::register(sig, Arc::clone(&flag))?;
        }
        Ok(Self { flag })
    }

    #[must_use]
    pub fn requested(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

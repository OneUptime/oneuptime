//! The clock that has running scripts ask their hosts whether they may go on.

use parking_lot::{Condvar, Mutex};
use std::sync::Arc;
use std::time::Duration;

/// How often a script that computes asks.
const TICK: Duration = Duration::from_millis(5);

#[derive(Debug, Default)]
struct Shared {
    scripts: Mutex<usize>,
    is_wanted: Condvar,
}

/// A thread that ticks while at least one script runs, and sleeps otherwise.
#[derive(Debug, Default)]
pub(crate) struct Ticker(Arc<Shared>);

/// As long as this lives, the ticker ticks.
#[derive(Debug)]
pub(crate) struct Ticking(Arc<Shared>);

impl Ticker {
    pub(crate) fn start(engine: wasmtime::Engine) -> std::io::Result<Self> {
        let ticker = Self::default();
        let shared = Arc::clone(&ticker.0);
        std::thread::Builder::new()
            .name("ou-js-ticker".to_string())
            .spawn(move || loop {
                let mut scripts = shared.scripts.lock();
                while *scripts == 0 {
                    shared.is_wanted.wait(&mut scripts);
                }
                drop(scripts);
                std::thread::sleep(TICK);
                engine.increment_epoch();
            })?;
        Ok(ticker)
    }

    pub(crate) fn tick(&self) -> Ticking {
        *self.0.scripts.lock() += 1;
        self.0.is_wanted.notify_one();
        Ticking(Arc::clone(&self.0))
    }
}

impl Drop for Ticking {
    fn drop(&mut self) {
        *self.0.scripts.lock() -= 1;
    }
}

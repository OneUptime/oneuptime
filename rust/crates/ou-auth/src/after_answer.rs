//! Work a route does once its answer has gone (Node's
//! `ProjectSsoSignInGate.inBackground`, and the sign-up acting on its address
//! after `Response.sendEntityResponse`): what that work costs - a token
//! written, an email sent - is then not in how long the answer took, so the
//! time cannot tell one address from another.

use parking_lot::Mutex;
use std::future::Future;
use std::sync::Arc;
use tokio::task::JoinHandle;

/// The work started after answers, until it is done.
#[derive(Debug, Default, Clone)]
pub struct AfterAnswer {
    running: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl AfterAnswer {
    /// Starts `work` on its own task. It reports its own failures, as Node's
    /// background work logs them: nothing can reach the answer any more.
    pub fn run(&self, work: impl Future<Output = ()> + Send + 'static) {
        let mut running = self.running.lock();
        running.retain(|handle| !handle.is_finished());
        running.push(ou_runtime::requests::spawn(work));
    }

    /// Waits until all the work started so far, and any it started, is done
    /// (`ProjectSsoSignInGate.waitForBackgroundWork`).
    pub async fn wait(&self) {
        loop {
            let started = std::mem::take(&mut *self.running.lock());
            if started.is_empty() {
                return;
            }
            for handle in started {
                let _ = handle.await;
            }
        }
    }
}

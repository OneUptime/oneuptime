//! What a script waits for: its timers and the answers to its requests.

use super::by_deadline;
use super::doors::{refusal, Given};
use super::requests::{prepared, Body, Prepared, Terms};
use crate::error::SandboxError;
use crate::host::HostRuntime;
use crate::http_bridge::HttpBridgeAnswer;
use ou_js_engine::{Answer, Refusal};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// How far requests go on each time a computing script is asked whether it may.
const TURNS: usize = 4;
/// Node's shortest timer.
const SHORTEST_SLEEP: Duration = Duration::from_millis(1);

#[derive(Debug)]
struct Sleep {
    id: i32,
    /// Its number among the script's timers, of which there are only so many.
    timer: u64,
    until: Instant,
}

/// A request that ended.
#[derive(Debug)]
struct Arrival {
    id: i32,
    at: Instant,
    result: Result<HttpBridgeAnswer, SandboxError>,
}

/// Whoever makes a request, and tells the script's thread how it ended: also when it ended in an
/// error of the server's own.
struct Sender {
    id: i32,
    arrive: UnboundedSender<Arrival>,
    has_told: bool,
}

impl Sender {
    fn tell(&mut self, result: Result<HttpBridgeAnswer, SandboxError>) {
        self.has_told = true;
        let (id, at) = (self.id, Instant::now());
        let _ = self.arrive.send(Arrival { id, at, result });
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        if !self.has_told {
            self.tell(Err(SandboxError::EngineStopped));
        }
    }
}

/// The calls of a script that take time.
#[derive(Debug)]
pub(super) struct Waiting {
    host: Arc<HostRuntime>,
    /// Where requests go on: on the script's own thread, because they wait there for memory that
    /// other scripts hold. Made when a script first waits.
    runtime: Option<Runtime>,
    sleeps: Vec<Sleep>,
    sent: HashMap<i32, Terms>,
    arrive: UnboundedSender<Arrival>,
    arrivals: UnboundedReceiver<Arrival>,
    arrived: VecDeque<Arrival>,
    bodies: HashMap<i32, Body>,
}

impl Waiting {
    pub(super) fn new(host: Arc<HostRuntime>) -> Self {
        let (arrive, arrivals) = unbounded_channel();
        Self {
            host,
            runtime: None,
            sleeps: Vec::new(),
            sent: HashMap::new(),
            arrive,
            arrivals,
            arrived: VecDeque::new(),
            bodies: HashMap::new(),
        }
    }

    fn runtime(&mut self) -> Result<&Runtime, SandboxError> {
        let runtime = match self.runtime.take() {
            Some(runtime) => runtime,
            None => {
                let mut runtime = tokio::runtime::Builder::new_current_thread();
                runtime.enable_time();
                // An I/O driver opens sockets as it starts, which not every process may
                // (`HttpBridge::opens_sockets`).
                if self.host.http_bridge.opens_sockets() {
                    runtime.enable_io();
                }
                runtime.build().map_err(super::not_started)?
            }
        };
        Ok(self.runtime.insert(runtime))
    }

    /// Wakes the call `id` after `delay`.
    pub(super) fn sleep(&mut self, id: i32, delay: Duration) -> Result<(), SandboxError> {
        let timer = self.host.timers.register(delay)?;
        let until = Instant::now() + delay.max(SHORTEST_SLEEP);
        self.sleeps.push(Sleep { id, timer, until });
        Ok(())
    }

    /// The script does not wait for the sleep `id` any more.
    pub(super) fn wake(&mut self, id: i32) {
        let timers = &self.host.timers;
        self.sleeps.retain(|sleep| {
            if sleep.id == id {
                timers.finish(sleep.timer);
            }
            sleep.id != id
        });
    }

    /// Sends a request on its way.
    pub(super) fn send(&mut self, given: Given<'_>) -> Result<(), SandboxError> {
        let id = given.id();
        let Prepared {
            request,
            timeout,
            timeout_message,
            in_flight,
            terms,
        } = prepared(given, &self.host)?;
        let host = Arc::clone(&self.host);
        let mut sender = Sender {
            id,
            arrive: self.arrive.clone(),
            has_told: false,
        };
        self.runtime()?.spawn(async move {
            let _in_flight = in_flight;
            let budget = Arc::clone(&host.http_budget);
            let asked = host.http_bridge.execute_within(request, budget.answers());
            let memory = &host.memory;
            let result = match timeout {
                Some(timeout) => {
                    let (sent_at, waited) = (Instant::now(), memory.waited());
                    let deadline = || sent_at + timeout + memory.waited().saturating_sub(waited);
                    by_deadline(deadline, asked)
                        .await
                        .unwrap_or(Err(SandboxError::HttpError(timeout_message)))
                }
                None => asked.await,
            };
            sender.tell(result);
        });
        self.sent.insert(id, terms);
        Ok(())
    }

    /// Has the requests go on while the script computes.
    pub(super) fn go_on(&self) {
        if let (Some(runtime), false) = (&self.runtime, self.sent.is_empty()) {
            runtime.block_on(async {
                for _ in 0..TURNS {
                    tokio::task::yield_now().await;
                }
            });
        }
    }

    /// Waits for the first of the calls that take time. Gives its number and its answer.
    pub(super) fn wait(&mut self) -> Result<(i32, Result<String, Refusal>), SandboxError> {
        self.host.begin_wait();
        loop {
            self.host.check_budget(0)?;
            while let Ok(arrival) = self.arrivals.try_recv() {
                self.arrived.push_back(arrival);
            }
            let first = self.first_sleep();
            let came_first = |sleep: Instant| match self.arrived.front() {
                Some(arrival) => sleep <= arrival.at,
                None => sleep <= Instant::now(),
            };
            if let Some((_, id)) = first.filter(|(until, _)| came_first(*until)) {
                self.wake(id);
                return Ok((id, Ok(String::new())));
            }
            if let Some(arrival) = self.arrived.pop_front() {
                return self.answered(arrival);
            }
            let deadline = self.host.deadline();
            let until = first.map_or(deadline, |(until, _)| until.min(deadline));
            self.runtime()?;
            let arrivals = &mut self.arrivals;
            let arrival = self.runtime.as_ref().map(|runtime| {
                runtime.block_on(async {
                    tokio::time::timeout_at(until.into(), arrivals.recv()).await
                })
            });
            if let Some(Ok(Some(arrival))) = arrival {
                self.arrived.push_back(arrival);
            }
        }
    }

    /// The sleep that ends first.
    fn first_sleep(&self) -> Option<(Instant, i32)> {
        self.sleeps
            .iter()
            .map(|sleep| (sleep.until, sleep.id))
            .min()
    }

    /// What the script is told of a request that ended.
    fn answered(
        &mut self,
        arrival: Arrival,
    ) -> Result<(i32, Result<String, Refusal>), SandboxError> {
        let Arrival { id, result, .. } = arrival;
        let answer = match (result, self.sent.remove(&id)) {
            (Ok(answer), Some(terms)) => {
                let (told, body) = terms.answer(id, answer, &self.host.http_budget);
                self.bodies.insert(id, body);
                Ok(told)
            }
            (Err(SandboxError::RuntimeError(words) | SandboxError::HttpError(words)), _) => {
                Err(refusal(&words))
            }
            (Err(error), _) => return Err(error),
            (Ok(_), None) => Err(Refusal::new("The request is not known.")),
        };
        Ok((id, answer))
    }

    /// The body of an answer, which the script reads once.
    pub(super) fn body(&mut self, id: i32) -> Result<Answer, SandboxError> {
        self.bodies
            .remove(&id)
            .map_or_else(|| Ok(Answer::nothing()), Body::read)
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        // A lookup of a name may still go on, and nobody waits for it.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

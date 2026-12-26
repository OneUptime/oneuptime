//! The script's event loop: the coroutines it runs as, the microtasks of its
//! promises, and the timers and requests that settle them.
//!
//! The script itself, each call of an `async` function and each body of an
//! async generator is a coroutine: it runs until an `await`, and goes on from
//! there when the promise it waits for has settled. Nothing else waits, so
//! code between two `await`s runs through, as in any JavaScript engine.

use super::*;
use std::pin::pin;

/// The coroutine that is the script itself.
const SCRIPT: u64 = 0;

/// Bytes charged for each level of statements, expressions and calls that
/// code keeps while it waits, beside its values and scopes, which are charged
/// themselves. A level takes about 1 KiB: a block 0.8 KiB, a call 2.3 KiB.
const WAITING_LEVEL_BYTES: usize = 1024;

/// Bytes charged for each level of the deepest stack a script has had, which its thread keeps: what
/// lies on the stack, and what the calls hold beside it.
const STACK_LEVEL_BYTES: usize = 3 * 1024;

/// What runs now, and how deep in the stack.
#[derive(Debug, Clone, Copy)]
pub(super) struct Position {
    /// The coroutine that runs.
    pub(super) coroutine: u64,
    /// What to add to a depth it counts to have how deep the stack is: a
    /// coroutine that goes on starts from the bottom of the stack, a
    /// generator from where it is asked for its next value.
    pub(super) lift: isize,
}

/// Where the event loop itself runs code from.
const BOTTOM: Position = Position {
    coroutine: SCRIPT,
    lift: 0,
};

/// What the script does next, before anything the host brings.
#[derive(Debug)]
pub(super) enum Microtask {
    /// The promise this reaction waited for settled so.
    React(PromiseReaction, Settled),
    /// `target` was resolved with the promise `source`, and settles as it.
    Follow {
        target: Arc<JsPromise>,
        source: Arc<JsPromise>,
    },
    /// `target` was resolved with an object that has a `then` of its own.
    CallThen {
        target: Arc<JsPromise>,
        object: JsValue,
        then: JsValue,
    },
}

/// A timer of the script that has not fired.
#[derive(Debug)]
pub(super) struct ScheduledTimer {
    pub(super) id: u64,
    pub(super) fire_at: Instant,
    pub(super) action: TimerAction,
}

/// What a timer does.
#[derive(Debug)]
pub(super) enum TimerAction {
    /// `setTimeout`: calls the function; `handle` is what it gave the script.
    Call {
        callback: JsValue,
        args: Vec<JsValue>,
        handle: JsValue,
    },
    /// `sleep`: fulfills the promise it gave.
    Wake(Arc<JsPromise>),
}

/// A request of the script that has no answer yet.
#[derive(Debug)]
pub(super) struct PendingRequest {
    pub(super) promise: Arc<JsPromise>,
    /// The answer, and since when it is there.
    pub(super) answer: Arc<Mutex<Option<RequestAnswer>>>,
    pub(super) abort: tokio::task::AbortHandle,
    pub(super) sanitized: SanitizedAxiosConfig,
    pub(super) response_config: JsValue,
}

/// See [`PendingRequest`].
#[derive(Debug)]
pub(super) struct RequestAnswer {
    pub(super) at: Instant,
    pub(super) result: Result<HttpBridgeAnswer, SandboxError>,
}

/// Tells the script when the task that sends its request ends. One that an
/// error in the engine's own code ended has given no answer, and the script
/// would wait out its time for it.
pub(super) struct Answering {
    pub(super) place: Arc<Mutex<Option<RequestAnswer>>>,
    pub(super) answered: Arc<tokio::sync::Notify>,
}

impl Drop for Answering {
    fn drop(&mut self) {
        self.place.lock().get_or_insert_with(|| RequestAnswer {
            at: Instant::now(),
            result: Err(SandboxError::EngineStopped),
        });
        self.answered.notify_one();
    }
}

/// What the host brings.
enum HostEvent {
    Timer(ScheduledTimer),
    Answer(Box<PendingRequest>, Result<HttpBridgeAnswer, SandboxError>),
}

impl Evaluator {
    /// Runs the script to its end, and gives what it returned.
    pub(super) async fn run_to_the_end(
        &self,
        stmts: &[Stmt],
        env: Arc<Mutex<EnvFrame>>,
    ) -> Result<JsValue, SandboxError> {
        let mut script = pin!(self.run_statements(stmts, env));
        let mut returned = None;
        let mut is_script_next = true;
        loop {
            if is_script_next && returned.is_none() {
                self.enter(BOTTOM);
                match poll_once(script.as_mut()).await {
                    Poll::Ready(Err(error)) if !is_catchable(&error) => return Err(error),
                    Poll::Ready(outcome) => {
                        returned = Some(outcome.map_err(|error| self.reported(error)));
                    }
                    Poll::Pending => {}
                }
            }
            is_script_next = match self.next_microtask() {
                Some(task) => {
                    self.host.check_budget(1)?;
                    self.run_microtask(task).await? == Some(SCRIPT)
                }
                None => {
                    self.end_first_turn()?;
                    if let Some(returned) = returned {
                        return returned;
                    }
                    self.wait_for_host().await?;
                    false
                }
            };
        }
    }

    fn next_microtask(&self) -> Option<Microtask> {
        self.microtasks.lock().pop_front()
    }

    /// The script waits for the host from here on. isolated-vm, in which
    /// `VMRunner` ran a script, fails one that has a rejected promise by then
    /// that nothing waits for, and does not look again later.
    fn end_first_turn(&self) -> Result<(), SandboxError> {
        if !self.is_first_turn.swap(false, Relaxed) {
            return Ok(());
        }
        let rejected = std::mem::take(&mut *self.rejected.lock());
        let unhandled = rejected
            .iter()
            .find_map(|promise| promise.unhandled_rejection());
        match unhandled {
            Some(Rejection {
                host_error: Some(error),
                ..
            }) => Err(error),
            Some(Rejection { reason, .. }) => {
                Err(SandboxError::RuntimeError(thrown_message(&reason)))
            }
            None => Ok(()),
        }
    }

    /// Waits until the host brings something, and hands it to the script.
    /// Waits out the run's time if nothing is on its way: the script waits
    /// for a promise that nothing settles.
    async fn wait_for_host(&self) -> Result<(), SandboxError> {
        self.host.begin_wait();
        loop {
            if self.host.remaining_duration().is_zero() {
                self.cancel_all_timers();
                return Err(self.host.overall_timeout());
            }
            if let Some(event) = self.next_event() {
                return self.bring(event).await;
            }
            let deadline = self.host.deadline();
            let until = self
                .next_timer_instant()
                .map_or(deadline, |at| at.min(deadline));
            // An answer that came since `next_event` looked has left a permit,
            // so this wait ends at once.
            let _ = tokio::time::timeout_at(
                tokio::time::Instant::from_std(until),
                self.answered.notified(),
            )
            .await;
        }
    }

    /// The timer or the answer that is due, whichever came first.
    fn next_event(&self) -> Option<HostEvent> {
        let answered = self
            .requests
            .lock()
            .iter()
            .enumerate()
            .filter_map(|(index, request)| {
                let at = request.answer.lock().as_ref().map(|answer| answer.at)?;
                Some((at, index))
            })
            .min();
        let mut timers = self.timers.lock();
        let now = Instant::now();
        let due = timers
            .iter()
            .enumerate()
            .filter(|(_, timer)| timer.fire_at <= now)
            .map(|(index, timer)| (timer.fire_at, index))
            .min();
        match (due, answered) {
            (Some((at, index)), answered) if answered.is_none_or(|(came, _)| at <= came) => {
                let timer = timers.remove(index);
                self.host.timers.finish(timer.id);
                Some(HostEvent::Timer(timer))
            }
            (_, Some((_, index))) => {
                let request = self.requests.lock().remove(index);
                let answer = request.answer.lock().take()?;
                Some(HostEvent::Answer(Box::new(request), answer.result))
            }
            _ => None,
        }
    }

    fn next_timer_instant(&self) -> Option<Instant> {
        self.timers.lock().iter().map(|timer| timer.fire_at).min()
    }

    async fn bring(&self, event: HostEvent) -> Result<(), SandboxError> {
        self.enter(BOTTOM);
        self.host.check_budget(1)?;
        match event {
            HostEvent::Timer(ScheduledTimer { action, .. }) => match action {
                TimerAction::Wake(promise) => {
                    self.settle(&promise, Ok(JsValue::Undefined));
                    Ok(())
                }
                TimerAction::Call { callback, args, .. } => {
                    let called = self
                        .call_value(
                            &callback,
                            JsValue::Undefined,
                            args,
                            1,
                            Callee::Callback(&callback),
                        )
                        .await;
                    match called {
                        // What a timer's function throws reaches nobody.
                        Err(error) if !is_catchable(&error) => Err(error),
                        _ => Ok(()),
                    }
                }
            },
            HostEvent::Answer(request, result) => {
                let PendingRequest {
                    promise,
                    sanitized,
                    response_config,
                    ..
                } = *request;
                let answered = self.finalize_http_response(result, &sanitized, response_config);
                self.settle_with(&promise, answered, 1).await
            }
        }
    }

    /// Runs what a promise's settling set off. Gives the coroutine that goes
    /// on if that is the script itself, which its caller runs.
    async fn run_microtask(&self, task: Microtask) -> Result<Option<u64>, SandboxError> {
        self.enter(BOTTOM);
        match task {
            Microtask::React(reaction, outcome) => {
                let PromiseReaction { kind, .. } = reaction;
                return self.run_reaction(kind, outcome).await;
            }
            Microtask::Follow { target, source } => self.react(
                &source,
                ReactionKind::Then {
                    on_fulfilled: None,
                    on_rejected: None,
                    target,
                },
            ),
            Microtask::CallThen {
                target,
                object,
                then,
            } => {
                let (resolver, resolve, reject) = resolving_functions(&target);
                let called = self
                    .call_value(
                        &then,
                        object,
                        vec![resolve, reject],
                        1,
                        Callee::Callback(&then),
                    )
                    .await;
                if let Err(error) = called {
                    let rejection = self.rejection(error)?;
                    if let Some(promise) = resolver.first_use() {
                        self.settle(promise, Err(rejection));
                    }
                }
            }
        }
        Ok(None)
    }

    async fn run_reaction(
        &self,
        kind: ReactionKind,
        outcome: Settled,
    ) -> Result<Option<u64>, SandboxError> {
        match kind {
            ReactionKind::Resume(waiter) => {
                waiter.give(outcome);
                if waiter.coroutine == SCRIPT {
                    return Ok(Some(SCRIPT));
                }
                let waited = self.coroutines.lock().remove(&waiter.coroutine);
                if let Some(coroutine) = waited {
                    let lift = 0isize.saturating_sub_unsigned(coroutine.depth);
                    self.run_coroutine(coroutine, lift).await?;
                }
            }
            ReactionKind::Then {
                on_fulfilled,
                on_rejected,
                target,
            } => {
                let (handler, argument) = match (outcome, on_fulfilled, on_rejected) {
                    (Ok(value), Some(handler), _) => (handler, value),
                    (Err(rejection), _, Some(handler)) => (handler, rejection.reason),
                    (outcome, _, _) => {
                        self.settle(&target, outcome);
                        return Ok(None);
                    }
                };
                let answered = self
                    .call_value(
                        &handler,
                        JsValue::Undefined,
                        vec![argument],
                        1,
                        Callee::Callback(&handler),
                    )
                    .await;
                self.settle_with(&target, answered, 1).await?;
            }
            ReactionKind::Finally { callback, target } => {
                let called = self
                    .call_value(
                        &callback,
                        JsValue::Undefined,
                        Vec::new(),
                        1,
                        Callee::Callback(&callback),
                    )
                    .await;
                match called {
                    Err(error) => self.settle(&target, Err(self.rejection(error)?)),
                    Ok(value) => {
                        let waited = self.promise_of(value, 1).await?;
                        let carried = JsPromise::pending();
                        self.react(
                            &waited,
                            ReactionKind::Carry {
                                outcome,
                                target: Arc::clone(&carried),
                            },
                        );
                        self.resolve(&target, JsValue::Promise(carried), 1).await?;
                    }
                }
            }
            ReactionKind::Carry {
                outcome: carried,
                target,
            } => self.settle(&target, outcome.and(carried)),
            ReactionKind::Item { combined, index } => self.gather(&combined, index, outcome),
        }
        Ok(None)
    }

    /// A coroutine that runs `code`, whose first line counts from `depth`.
    pub(super) fn coroutine(&self, code: Code, depth: usize) -> Coroutine {
        Coroutine {
            id: self.next_coroutine.fetch_add(1, Relaxed),
            code,
            depth,
            generator: None,
            charged: Charged::new(0),
        }
    }

    /// Runs a coroutine until it waits or ends, from where the stack is:
    /// `lift` as in [`Position`].
    pub(super) fn run_coroutine(
        &self,
        mut coroutine: Coroutine,
        lift: isize,
    ) -> Pin<Box<dyn Future<Output = Result<(), SandboxError>> + Send + '_>> {
        Box::pin(async move {
            let generator = coroutine.generator.clone();
            let body = generator.clone().map(GeneratorBody::Async);
            let position = Position {
                coroutine: coroutine.id,
                lift,
            };
            let run = self.step(position, body, &mut coroutine.code).await;
            match (run, generator) {
                (Poll::Pending, generator) => {
                    let bytes = self.waiting_bytes(coroutine.depth);
                    coroutine.charged.change(bytes);
                    self.park(coroutine, generator.as_ref());
                    Ok(())
                }
                (Poll::Ready(ended), None) => ended.map(drop),
                (Poll::Ready(ended), Some(generator)) => {
                    self.end_async_generator(&generator, ended).await
                }
            }
        })
    }

    /// Puts back a coroutine that waits: with its generator, if it waits to
    /// be asked for the next value, and with those that wait for a promise if
    /// not.
    fn park(&self, mut coroutine: Coroutine, generator: Option<&Arc<AsyncGenerator>>) {
        if let Some(generator) = generator {
            let mut state = generator.state.lock();
            if matches!(*state, AsyncGeneratorState::Yielding) {
                coroutine.generator = None;
                *state = AsyncGeneratorState::Yielded(coroutine);
                return;
            }
        }
        self.coroutines.lock().insert(coroutine.id, coroutine);
    }

    /// Runs `code` until it waits or ends.
    pub(super) async fn step(
        &self,
        position: Position,
        body: Option<GeneratorBody>,
        code: &mut Code,
    ) -> Poll<Result<JsValue, SandboxError>> {
        let before = self.enter(position);
        let is_body = body.is_some();
        self.generators.lock().extend(body);
        let polled = poll_once(code.as_mut()).await;
        if is_body {
            self.generators.lock().pop();
        }
        self.enter(before);
        polled
    }

    /// Bytes to charge for code that started `depth` levels deep and waits
    /// now.
    pub(super) fn waiting_bytes(&self, depth: usize) -> usize {
        self.waits_at
            .load(Relaxed)
            .saturating_sub(depth)
            .saturating_add(1)
            .saturating_mul(WAITING_LEVEL_BYTES)
    }

    /// Takes up `position`, and gives the one before.
    fn enter(&self, position: Position) -> Position {
        Position {
            coroutine: self.running.swap(position.coroutine, Relaxed),
            lift: self.lift.swap(position.lift, Relaxed),
        }
    }

    /// The lift of code that counts from `depth` and is run from `from`.
    pub(super) fn lift_for(&self, depth: usize, from: usize) -> isize {
        self.lift
            .load(Relaxed)
            .saturating_add_unsigned(from)
            .saturating_sub_unsigned(depth)
    }

    /// Fails if the stack is deeper than a script may go, `depth` levels into
    /// what runs now.
    pub(super) fn check_depth(&self, depth: usize) -> Result<(), SandboxError> {
        let depth = self.lift.load(Relaxed).saturating_add_unsigned(depth);
        if depth > MAX_RECURSION_DEPTH as isize {
            return Err(stack_exceeded());
        }
        if depth > self.deepest.load(Relaxed) {
            self.deepest.store(depth, Relaxed);
            let bytes = depth.unsigned_abs().saturating_mul(STACK_LEVEL_BYTES);
            self.stack.lock().change(bytes);
            self.host.memory.check()?;
        }
        Ok(())
    }

    /// Lets the coroutine that runs wait for `value`: the promise it is, or
    /// one that is resolved with it.
    pub(super) fn await_value<'a>(
        &'a self,
        value: JsValue,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            self.check_depth(depth)?;
            let promise = self.promise_of(value, depth + 1).await?;
            let waiter = Waiter::new(self.running.load(Relaxed));
            self.react(&promise, ReactionKind::Resume(Arc::clone(&waiter)));
            drop(promise);
            self.waits_at.store(depth, Relaxed);
            std::future::poll_fn(|_| waiter.take().map_or(Poll::Pending, Poll::Ready))
                .await
                .map_err(|rejection| self.thrown_by(rejection))
        })
    }

    /// Lets go of everything the run still holds.
    pub fn end(&self) {
        self.cancel_all_timers();
        for request in std::mem::take(&mut *self.requests.lock()) {
            request.abort.abort();
        }
        let microtasks = std::mem::take(&mut *self.microtasks.lock());
        drop(microtasks);
        let rejected = std::mem::take(&mut *self.rejected.lock());
        drop(rejected);
        let coroutines = std::mem::take(&mut *self.coroutines.lock());
        drop(coroutines);
        let scopes = std::mem::take(&mut *self.closure_scopes.lock());
        for scope in scopes.iter().filter_map(Weak::upgrade) {
            let bindings = std::mem::take(&mut scope.lock().vars);
            drop(bindings);
        }
    }

    /// Cancels every timer the script still has.
    pub fn cancel_all_timers(&self) {
        let timers = std::mem::take(&mut *self.timers.lock());
        drop(timers);
        self.host.timers.cancel_all();
    }
}

/// Runs `code` until it next waits or ends.
async fn poll_once<F: Future + ?Sized>(mut code: Pin<&mut F>) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(code.as_mut().poll(cx))).await
}

/// The `resolve` and `reject` functions of `promise`, and what the two share.
pub(super) fn resolving_functions(promise: &Arc<JsPromise>) -> (Arc<Resolver>, JsValue, JsValue) {
    let resolver = Resolver::new(Arc::clone(promise));
    let resolve = JsValue::Native(NativeHandle::PromiseResolve(Arc::clone(&resolver)));
    let reject = JsValue::Native(NativeHandle::PromiseReject(Arc::clone(&resolver)));
    (resolver, resolve, reject)
}

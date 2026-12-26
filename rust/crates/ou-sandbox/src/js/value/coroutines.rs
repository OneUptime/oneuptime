//! Promises, generators, and the code of a script that waits at an `await` or
//! a `yield`.

use super::{
    heap, Arc, Cursor, JsArrayData, JsValue, MapCell, Mutex, NativeHandle, SandboxError, SetCell,
    SharedCell, VecDeque,
};
use crate::js::heap::{Charged, Held};
use std::fmt;
use std::future::Future;
use std::mem::size_of;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};

/// Bytes a promise costs beside its value: the cell, and what counts and
/// finds it.
pub const PROMISE_BYTES: usize = heap::block_of::<JsPromise>() + heap::NOTED_BYTES;

/// Code of the script that runs until it waits, and goes on from there.
pub struct Code(Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send>>);

impl Code {
    /// Keeps `code` to be run piece by piece.
    pub fn new(code: impl Future<Output = Result<JsValue, SandboxError>> + Send + 'static) -> Self {
        Self(Box::pin(code))
    }

    /// The code, to run it on.
    pub fn as_mut(
        &mut self,
    ) -> Pin<&mut (dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'static)> {
        self.0.as_mut()
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Code")
    }
}

/// Code of the script that can wait at an `await`: a call of an `async`
/// function, or the body of an async generator.
#[derive(Debug)]
pub struct Coroutine {
    /// Who it is, to those that wait for it to go on.
    pub id: u64,
    /// What it runs.
    pub code: Code,
    /// The call depth its first line counts from.
    pub depth: usize,
    /// The async generator it is the body of, while it runs or waits at an
    /// `await`. Nothing has to hold on to the generator until then.
    pub generator: Option<Arc<AsyncGenerator>>,
    /// What it costs while it waits.
    pub charged: Charged,
}

impl Drop for Coroutine {
    fn drop(&mut self) {
        heap::let_go(Held::Code(std::mem::replace(
            &mut self.code,
            Code::new(std::future::ready(Ok(JsValue::Undefined))),
        )));
    }
}

/// Why a promise was rejected.
#[derive(Debug, Clone)]
pub struct Rejection {
    /// What `catch` gets.
    pub reason: JsValue,
    /// The host's own error, if the rejection is a request the host refused
    /// or failed.
    pub host_error: Option<SandboxError>,
}

impl Rejection {
    /// A rejection with `reason`, a value of the script.
    pub fn new(reason: JsValue) -> Self {
        Self {
            reason,
            host_error: None,
        }
    }
}

/// How a promise settled.
pub type Settled = Result<JsValue, Rejection>;

/// A JavaScript `Promise`.
#[derive(Debug)]
pub struct JsPromise {
    state: Mutex<PromiseState>,
    /// Whether anything ever waited for it.
    handled: AtomicBool,
}

#[derive(Debug)]
enum PromiseState {
    Pending(Vec<PromiseReaction>),
    Settled(Settled),
}

impl JsPromise {
    /// A promise that waits to be settled.
    pub fn pending() -> Arc<Self> {
        Self::with_state(PromiseState::Pending(Vec::new()))
    }

    /// A promise that has this value.
    pub fn fulfilled(value: JsValue) -> Arc<Self> {
        Self::with_state(PromiseState::Settled(Ok(value)))
    }

    fn with_state(state: PromiseState) -> Arc<Self> {
        heap::charge(PROMISE_BYTES);
        let promise = Arc::new(Self {
            state: Mutex::new(state),
            handled: AtomicBool::new(false),
        });
        heap::register_promise(&promise);
        promise
    }

    /// Settles the promise and hands out what waited for it; `None` if it was
    /// settled before, which it stays.
    pub fn settle(&self, outcome: Settled) -> Option<Vec<PromiseReaction>> {
        let mut state = self.state.lock();
        match &mut *state {
            PromiseState::Settled(_) => None,
            PromiseState::Pending(reactions) => {
                let waiting = std::mem::take(reactions);
                *state = PromiseState::Settled(outcome);
                Some(waiting)
            }
        }
    }

    /// Keeps `reaction` until the promise settles. If it has, hands the
    /// reaction back with how.
    pub fn react(&self, reaction: PromiseReaction) -> Option<(PromiseReaction, Settled)> {
        self.handled.store(true, Ordering::Relaxed);
        match &mut *self.state.lock() {
            PromiseState::Pending(reactions) => {
                reactions.push(reaction);
                None
            }
            PromiseState::Settled(outcome) => Some((reaction, outcome.clone())),
        }
    }

    /// Why it was rejected, if it was and nothing ever waited for it.
    pub fn unhandled_rejection(&self) -> Option<Rejection> {
        if self.handled.load(Ordering::Relaxed) {
            return None;
        }
        match &*self.state.lock() {
            PromiseState::Settled(Err(rejection)) => Some(rejection.clone()),
            _ => None,
        }
    }

    /// Lets go of everything the promise holds, at the end of a run.
    pub fn clear(&self) {
        let held = std::mem::replace(&mut *self.state.lock(), PromiseState::Pending(Vec::new()));
        drop(held);
    }
}

impl Drop for JsPromise {
    fn drop(&mut self) {
        heap::release(PROMISE_BYTES);
        match std::mem::replace(self.state.get_mut(), PromiseState::Pending(Vec::new())) {
            PromiseState::Pending(reactions) => {
                if !reactions.is_empty() {
                    heap::let_go(Held::Reactions(reactions));
                }
            }
            PromiseState::Settled(Ok(value) | Err(Rejection { reason: value, .. })) => {
                heap::let_go_of(value);
            }
        }
    }
}

/// What happens once a promise settles.
#[derive(Debug)]
pub struct PromiseReaction {
    /// What to do.
    pub kind: ReactionKind,
    _charged: Charged,
}

impl PromiseReaction {
    /// Does `kind` once a promise settles.
    pub fn new(kind: ReactionKind) -> Self {
        Self {
            kind,
            _charged: Charged::new(size_of::<Self>()),
        }
    }
}

/// See [`PromiseReaction`].
#[derive(Debug)]
pub enum ReactionKind {
    /// `.then(onFulfilled, onRejected)`, and with neither: `target` settles
    /// as the promise does.
    Then {
        on_fulfilled: Option<JsValue>,
        on_rejected: Option<JsValue>,
        target: Arc<JsPromise>,
    },
    /// `.finally(callback)`.
    Finally {
        callback: JsValue,
        target: Arc<JsPromise>,
    },
    /// What `.finally` does once its callback's own promise settled: settles
    /// `target` with `outcome`, or with that promise's rejection.
    Carry {
        outcome: Settled,
        target: Arc<JsPromise>,
    },
    /// One item of `Promise.all`, `allSettled` or `any`.
    Item {
        combined: Arc<Combined>,
        index: usize,
    },
    /// An `await`.
    Resume(Arc<Waiter>),
}

/// An `await`: who waits, and what for once it is there.
#[derive(Debug)]
pub struct Waiter {
    /// The coroutine that waits.
    pub coroutine: u64,
    outcome: Mutex<Option<Settled>>,
}

impl Waiter {
    /// `coroutine` waits.
    pub fn new(coroutine: u64) -> Arc<Self> {
        Arc::new(Self {
            coroutine,
            outcome: Mutex::new(None),
        })
    }

    /// Gives the coroutine what it waited for.
    pub fn give(&self, outcome: Settled) {
        *self.outcome.lock() = Some(outcome);
    }

    /// What the coroutine waited for, once.
    pub fn take(&self) -> Option<Settled> {
        self.outcome.lock().take()
    }
}

/// Which promises settle a combination of them, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombinedKind {
    /// `Promise.all`: every value, or the first rejection.
    All,
    /// `Promise.allSettled`: how each one settled.
    AllSettled,
    /// `Promise.any`: the first value, or every rejection.
    Any,
}

/// What `Promise.all`, `allSettled` or `any` has gathered so far.
#[derive(Debug)]
pub struct Combined {
    /// Which of the three.
    pub kind: CombinedKind,
    /// The promise it gave the script.
    pub target: Arc<JsPromise>,
    gathered: Mutex<(Vec<JsValue>, usize)>,
    _charged: Charged,
}

impl Combined {
    /// Gathers `count` items for `target`.
    pub fn new(kind: CombinedKind, target: Arc<JsPromise>, count: usize) -> Arc<Self> {
        Arc::new(Self {
            kind,
            target,
            gathered: Mutex::new((vec![JsValue::Undefined; count], count)),
            _charged: Charged::new(
                heap::block_of::<Self>()
                    .saturating_add(heap::allocated(count.saturating_mul(size_of::<JsValue>()))),
            ),
        })
    }

    /// Puts an item in its place. Gives them all once this was the last.
    pub fn put(&self, index: usize, value: JsValue) -> Option<Vec<JsValue>> {
        let mut gathered = self.gathered.lock();
        let (values, missing) = &mut *gathered;
        if let Some(place) = values.get_mut(index) {
            *place = value;
        }
        *missing = missing.saturating_sub(1);
        (*missing == 0).then(|| std::mem::take(values))
    }
}

/// The promise behind a pair of `resolve` and `reject` functions, of which
/// only the first call counts.
#[derive(Debug)]
pub struct Resolver {
    promise: Arc<JsPromise>,
    used: AtomicBool,
    _charged: Charged,
}

impl Resolver {
    /// A pair of functions for `promise`.
    pub fn new(promise: Arc<JsPromise>) -> Arc<Self> {
        Arc::new(Self {
            promise,
            used: AtomicBool::new(false),
            _charged: Charged::new(heap::block_of::<Self>()),
        })
    }

    /// The promise, for the first of the two functions that is called.
    pub fn first_use(&self) -> Option<&Arc<JsPromise>> {
        (!self.used.swap(true, Ordering::Relaxed)).then_some(&self.promise)
    }
}

/// What the caller of a generator hands to its body.
#[derive(Debug)]
pub enum Sent {
    /// `next(value)`
    Next(JsValue),
    /// `throw(reason)`
    Throw(JsValue),
    /// `return(value)`
    Return(JsValue),
}

/// What a generator's body and its caller hand each other.
#[derive(Debug, Default)]
pub struct Exchange {
    /// For the body: what to go on with from its `yield`.
    pub sent: Option<Sent>,
    /// For the caller: what the body yielded, if it does not wait for it with
    /// a promise.
    pub yielded: Option<JsValue>,
    /// What `return(value)` ends the body with, once its `finally` blocks ran.
    pub returning: Option<JsValue>,
}

/// Where a generator's body is.
#[derive(Debug)]
pub enum GeneratorState {
    /// Before its first line.
    New(Code),
    /// At a `yield`.
    Yielded(Code),
    /// Running, now.
    Running,
    /// Past its end.
    Done,
}

/// The object a call of a `function*` gives.
#[derive(Debug)]
pub struct Generator {
    /// Where the body is.
    pub state: Mutex<GeneratorState>,
    /// What the body and its caller hand each other.
    pub exchange: Arc<Mutex<Exchange>>,
    /// The call depth the body counts from.
    pub depth: usize,
    /// What the waiting body costs.
    pub charged: Mutex<Charged>,
}

impl Generator {
    /// A generator that has not begun to run `code`, whose first line counts
    /// from `depth`, and that costs `bytes`.
    pub fn new(code: Code, depth: usize, bytes: usize) -> Arc<Self> {
        let generator = Arc::new(Self {
            state: Mutex::new(GeneratorState::New(code)),
            exchange: Arc::new(Mutex::new(Exchange::default())),
            depth,
            charged: Mutex::new(Charged::new(bytes)),
        });
        heap::register_generator(&generator);
        generator
    }

    /// Lets go of everything the generator holds, at the end of a run.
    pub fn clear(&self) {
        let state = std::mem::replace(&mut *self.state.lock(), GeneratorState::Done);
        drop(state);
        let exchange = std::mem::take(&mut *self.exchange.lock());
        drop(exchange);
    }
}

impl Drop for Generator {
    fn drop(&mut self) {
        if let GeneratorState::New(code) | GeneratorState::Yielded(code) =
            std::mem::replace(self.state.get_mut(), GeneratorState::Done)
        {
            heap::let_go(Held::Code(code));
        }
    }
}

/// A call of an async generator's `next`, `throw` or `return` that has no
/// answer yet.
#[derive(Debug)]
pub struct Request {
    /// What it hands to the body, until the body has it.
    pub sent: Option<Sent>,
    /// The promise it gave the script.
    pub answer: Arc<JsPromise>,
    _charged: Charged,
}

impl Request {
    /// Hands `sent` to the body for `answer`.
    pub fn new(sent: Sent, answer: Arc<JsPromise>) -> Self {
        Self {
            sent: Some(sent),
            answer,
            _charged: Charged::new(size_of::<Self>()),
        }
    }
}

/// The object a call of an `async function*` gives.
#[derive(Debug)]
pub struct AsyncGenerator {
    /// Where the body is.
    pub state: Mutex<AsyncGeneratorState>,
    /// What the body and its caller hand each other.
    pub exchange: Mutex<Exchange>,
    /// The calls without an answer, the oldest first.
    pub requests: Mutex<VecDeque<Request>>,
}

/// See [`AsyncGenerator`].
#[derive(Debug)]
pub enum AsyncGeneratorState {
    /// Before its first line.
    New(Coroutine),
    /// At a `yield`, asked for nothing more.
    Yielded(Coroutine),
    /// Come to such a `yield` just now: its code still has to be put back.
    Yielding,
    /// Running, or waiting at an `await`.
    Running,
    /// Past its end.
    Done,
}

impl AsyncGenerator {
    /// A generator that has not begun to run `body`.
    pub fn new(body: Coroutine) -> Arc<Self> {
        let generator = Arc::new(Self {
            state: Mutex::new(AsyncGeneratorState::New(body)),
            exchange: Mutex::new(Exchange::default()),
            requests: Mutex::new(VecDeque::new()),
        });
        heap::register_async_generator(&generator);
        generator
    }

    /// Lets go of everything the generator holds, at the end of a run.
    pub fn clear(&self) {
        let state = std::mem::replace(&mut *self.state.lock(), AsyncGeneratorState::Done);
        drop(state);
        let requests = std::mem::take(&mut *self.requests.lock());
        drop(requests);
        let exchange = std::mem::take(&mut *self.exchange.lock());
        drop(exchange);
    }
}

/// Which part of an entry an iterator gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// `keys()`: an array's indexes.
    Keys,
    /// `values()`
    Values,
    /// `entries()`: a list of both.
    Entries,
}

/// What an iterator goes through.
#[derive(Debug)]
enum Source {
    /// Items that were there when it was made.
    Items(std::vec::IntoIter<JsValue>),
    /// An array, a map or a set, each read as it is when an item's turn comes.
    Array(SharedCell<JsArrayData>, usize, Part),
    Map(MapCell, Cursor, Part),
    Set(SetCell, Cursor, Part),
    /// It has given its last item.
    Done,
}

/// An iterator of a built-in value: what `map.entries()`, `[1][Symbol.iterator]()`
/// or `text.matchAll(…)` gives.
#[derive(Debug)]
pub struct ListIterator {
    /// `"Array Iterator"`, `"Map Iterator"` and the like.
    pub tag: &'static str,
    source: Source,
    /// What it costs, with the items that it holds itself.
    _charged: Charged,
}

impl ListIterator {
    /// Bytes it takes beside the items that it holds itself.
    const BYTES: usize = heap::block_of::<Mutex<Self>>();

    /// An iterator named `tag` over `items`.
    pub fn over(tag: &'static str, items: Vec<JsValue>) -> Self {
        let bytes = heap::allocated(items.capacity().saturating_mul(size_of::<JsValue>()));
        Self {
            tag,
            source: Source::Items(items.into_iter()),
            _charged: Charged::new(Self::BYTES.saturating_add(bytes)),
        }
    }

    /// An iterator over an array.
    pub fn over_array(cell: &SharedCell<JsArrayData>, part: Part) -> Self {
        Self {
            tag: "Array Iterator",
            source: Source::Array(cell.clone(), 0, part),
            _charged: Charged::new(Self::BYTES),
        }
    }

    /// An iterator over a `Map`.
    pub fn over_map(cell: &MapCell, part: Part) -> Self {
        Self {
            tag: "Map Iterator",
            source: Source::Map(Arc::clone(cell), Cursor::default(), part),
            _charged: Charged::new(Self::BYTES),
        }
    }

    /// An iterator over a `Set`.
    pub fn over_set(cell: &SetCell, part: Part) -> Self {
        Self {
            tag: "Set Iterator",
            source: Source::Set(Arc::clone(cell), Cursor::default(), part),
            _charged: Charged::new(Self::BYTES),
        }
    }

    /// This iterator as a value of the script.
    pub fn into_value(self) -> JsValue {
        JsValue::Native(NativeHandle::Iterator(Arc::new(Mutex::new(self))))
    }

    /// An entry's part, as the script gets it.
    fn part_of(part: Part, key: impl FnOnce() -> JsValue, value: JsValue) -> JsValue {
        match part {
            Part::Keys => key(),
            Part::Values => value,
            Part::Entries => JsValue::array(vec![key(), value]),
        }
    }
}

impl Drop for ListIterator {
    fn drop(&mut self) {
        if let Source::Items(items) = &mut self.source {
            heap::let_go_of_values(items.by_ref().collect());
        }
    }
}

impl Iterator for ListIterator {
    type Item = JsValue;

    fn next(&mut self) -> Option<JsValue> {
        let next = match &mut self.source {
            Source::Items(items) => items.next(),
            Source::Array(cell, index, part) => {
                let item = cell.lock().items.get(*index).cloned();
                let key = *index;
                *index += 1;
                item.map(|item| Self::part_of(*part, || JsValue::Number(key as f64), item))
            }
            Source::Map(cell, cursor, part) => {
                let entry = cell
                    .lock()
                    .next(cursor)
                    .map(|(key, value)| (key.clone(), value.clone()));
                entry.map(|(key, value)| Self::part_of(*part, || key, value))
            }
            Source::Set(cell, cursor, part) => {
                let value = cell.lock().next(cursor).map(|(value, ())| value.clone());
                value.map(|value| Self::part_of(*part, || value.clone(), value.clone()))
            }
            Source::Done => None,
        };
        if next.is_none() {
            // It is over for good, whatever is added from now on.
            self.source = Source::Done;
        }
        next
    }
}

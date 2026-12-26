//! Memory accounting and reference-shared heap cells for `ou-sandbox`.
//!
//! Strings and byte buffers are immutable values backed by [`Shared`]
//! (copy-on-write on in-place `+=`), so reading or aliasing a large string
//! shares its backing buffer without copying it.
//!
//! Arrays and objects have JavaScript reference semantics (#14165): aliasing a
//! variable or property shares the same [`SharedCell`], and mutating it through
//! one reference is immediately visible through every other reference.
//!
//! Object properties follow ECMAScript `[[OwnPropertyKeys]]` order (#13959):
//! canonical array-index keys (`0..=4_294_967_294`) ascending first, then
//! non-index string keys in insertion order.
//!
//! Every heap payload is [`Tracked`]: charged to the run's [`MemoryTracker`]
//! when allocated or grown, and released when dropped. All [`SharedCell`]s
//! created on the script's thread are weakly registered so that dropping
//! [`TrackerScope`] breaks any reference cycles (such as `a.push(a)` or
//! `o.self = o`) before releasing the tracker.

use crate::error::SandboxError;
use crate::host::MemoryTracker;
use crate::js::value::{
    AsyncGenerator, Code, EntryTable, Generator, JsClass, JsFunction, JsPromise, JsValue,
    LastNames, Name, Named, PromiseReaction,
};
use parking_lot::{Mutex, MutexGuard};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::mem::size_of;
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

/// Monotonic epoch bumped whenever an existing container cell receives a
/// nested container (`Array` or `Object`), invalidating cached nesting depths
/// across containers while keeping read-only / primitive-write paths O(1).
static NESTING_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Returns the current global container-nesting cache epoch.
pub fn nesting_epoch() -> u64 {
    NESTING_EPOCH.load(Ordering::Relaxed)
}

/// Invalidates cached container nesting depths after a structural mutation.
pub fn bump_nesting_epoch() {
    NESTING_EPOCH.fetch_add(1, Ordering::Relaxed);
}

#[derive(Debug)]
enum TrackedCell {
    Array(Weak<Mutex<Tracked<JsArrayData>>>),
    Object(Weak<Mutex<Tracked<JsObjectData>>>),
    Promise(Weak<JsPromise>),
    Generator(Weak<Generator>),
    AsyncGenerator(Weak<AsyncGenerator>),
    Map(Weak<Mutex<Tracked<EntryTable<JsValue>>>>),
    Set(Weak<Mutex<Tracked<EntryTable<()>>>>),
}

impl TrackedCell {
    fn is_alive(&self) -> bool {
        match self {
            Self::Array(w) => w.strong_count() > 0,
            Self::Object(w) => w.strong_count() > 0,
            Self::Promise(w) => w.strong_count() > 0,
            Self::Generator(w) => w.strong_count() > 0,
            Self::AsyncGenerator(w) => w.strong_count() > 0,
            Self::Map(w) => w.strong_count() > 0,
            Self::Set(w) => w.strong_count() > 0,
        }
    }

    fn clear_if_alive(&self) {
        match self {
            Self::Array(w) => {
                if let Some(arc) = w.upgrade() {
                    let mut guard = arc.lock();
                    let dropped = guard.edit(|data| {
                        let items = std::mem::take(&mut data.items);
                        let extra = data.extra.take();
                        (items, extra)
                    });
                    drop(guard);
                    drop(dropped);
                }
            }
            Self::Object(w) => {
                if let Some(arc) = w.upgrade() {
                    let mut guard = arc.lock();
                    let dropped = guard.edit(JsObjectData::clear_all);
                    drop(guard);
                    drop(dropped);
                }
            }
            Self::Promise(w) => {
                if let Some(promise) = w.upgrade() {
                    promise.clear();
                }
            }
            Self::Generator(w) => {
                if let Some(generator) = w.upgrade() {
                    generator.clear();
                }
            }
            Self::AsyncGenerator(w) => {
                if let Some(generator) = w.upgrade() {
                    generator.clear();
                }
            }
            Self::Map(w) => {
                if let Some(arc) = w.upgrade() {
                    let dropped = arc.lock().edit(EntryTable::clear);
                    drop(dropped);
                }
            }
            Self::Set(w) => {
                if let Some(arc) = w.upgrade() {
                    let dropped = arc.lock().edit(EntryTable::clear);
                    drop(dropped);
                }
            }
        }
    }
}

/// What [`let_go`] still has to drop.
#[derive(Default)]
struct LettingGo {
    waiting: Vec<Held>,
    is_under_way: bool,
}

impl LettingGo {
    /// What to drop next. Many values are dropped one by one, and what one of them held before the
    /// next: so what waits is as much as they are deep, not as many as there are.
    fn next(&mut self) -> Option<Held> {
        let next = match self.waiting.last_mut()? {
            Held::Values(values) => values.pop().map(Held::Value),
            Held::Entries(entries) => entries.pop().map(Held::Entry),
            Held::Object(object) => object.pop().map(Held::Value),
            Held::Reactions(reactions) => reactions.pop().map(Held::Reaction),
            Held::Value(_) | Held::Entry(_) | Held::Reaction(_) | Held::Code(_) => None,
        };
        next.or_else(|| self.waiting.pop())
    }
}

/// Weak pointers to what a run made. What it let go of takes its block of memory until the pointer
/// goes too, so they are looked through whenever there are a quarter more.
#[derive(Debug)]
pub struct Noted<T> {
    noted: Vec<T>,
    next_look: usize,
}

impl<T> Default for Noted<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Noted<T> {
    /// Nothing noted yet.
    pub const fn new() -> Self {
        Self {
            noted: Vec::new(),
            next_look: 0,
        }
    }

    /// Notes `cell`, and forgets those now and then that `is_held` says are gone.
    pub fn add(&mut self, cell: T, is_held: impl Fn(&T) -> bool) {
        if self.noted.len() >= self.next_look {
            self.noted.retain(is_held);
            self.next_look = self.noted.len() + self.noted.len() / 4 + 32;
        }
        self.noted.push(cell);
    }
}

impl<T> std::ops::Deref for Noted<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        &self.noted
    }
}

thread_local! {
    static TRACKER: RefCell<Option<Arc<MemoryTracker>>> = const { RefCell::new(None) };
    static CELLS: RefCell<Noted<TrackedCell>> = const { RefCell::new(Noted::new()) };
    static LAST_NAMES: RefCell<LastNames> = RefCell::default();
    static LETTING_GO: RefCell<LettingGo> =
        const { RefCell::new(LettingGo { waiting: Vec::new(), is_under_way: false }) };
}

fn register_cell(cell: TrackedCell) {
    // Only register when running inside an active tracked sandbox execution.
    let active = TRACKER.with(|slot| slot.borrow().is_some());
    if !active {
        return;
    }
    CELLS.with(|slot| slot.borrow_mut().add(cell, TrackedCell::is_alive));
}

/// Tracked shared backing storage for a JavaScript `ArrayBuffer` (and `TypedArray` / `DataView`).
pub type ArrayBufferCell = Arc<Mutex<Tracked<Vec<u8>>>>;

/// The entries of a `Map` or a `WeakMap`, registered for cycle-breaking at teardown.
///
/// A `WeakMap` keeps its keys as a `Map` does: a script cannot tell, and its
/// run ends long before that matters.
pub type MapCell = Arc<Mutex<Tracked<EntryTable<JsValue>>>>;

/// The values of a `Set` or a `WeakSet`, registered for cycle-breaking at teardown.
pub type SetCell = Arc<Mutex<Tracked<EntryTable<()>>>>;

/// Allocates a tracked `ArrayBuffer` backing cell whose bytes are charged to the active
/// [`MemoryTracker`] and released automatically when the last view drops.
pub fn new_array_buffer(bytes: Vec<u8>) -> ArrayBufferCell {
    Arc::new(Mutex::new(Tracked::new(bytes)))
}

/// Allocates an empty `Map` cell and registers it for reference-cycle teardown.
pub fn new_map_cell() -> MapCell {
    let arc = Arc::new(Mutex::new(Tracked::new(EntryTable::default())));
    register_cell(TrackedCell::Map(Arc::downgrade(&arc)));
    arc
}

/// Allocates an empty `Set` cell and registers it for reference-cycle teardown.
pub fn new_set_cell() -> SetCell {
    let arc = Arc::new(Mutex::new(Tracked::new(EntryTable::default())));
    register_cell(TrackedCell::Set(Arc::downgrade(&arc)));
    arc
}

/// Registers a promise on the current thread, so that a reference cycle
/// through what it holds is broken when the run ends.
pub fn register_promise(promise: &Arc<JsPromise>) {
    register_cell(TrackedCell::Promise(Arc::downgrade(promise)));
}

/// Registers a generator, as [`register_promise`] does a promise.
pub fn register_generator(generator: &Arc<Generator>) {
    register_cell(TrackedCell::Generator(Arc::downgrade(generator)));
}

/// Registers an async generator, as [`register_promise`] does a promise.
pub fn register_async_generator(generator: &Arc<AsyncGenerator>) {
    register_cell(TrackedCell::AsyncGenerator(Arc::downgrade(generator)));
}

/// What a cell held when the script let go of it.
#[derive(Debug)]
pub enum Held {
    /// A value.
    Value(JsValue),
    /// The items of an array or a set, the variables of a scope, or what an array has beside its
    /// items.
    Values(Vec<JsValue>),
    /// An entry of a map.
    Entry((JsValue, JsValue)),
    /// The entries of a map.
    Entries(Vec<(JsValue, JsValue)>),
    /// The properties of an object, and its prototype.
    Object(JsObjectData),
    /// What waited for a promise.
    Reactions(Vec<PromiseReaction>),
    /// One of that.
    Reaction(PromiseReaction),
    /// Code that waited.
    Code(Code),
}

/// Drops what a cell held. A script can chain cells as long as it likes (a
/// list's node holds the next one, a function's scope the function it wraps,
/// a promise what waits for it), and each would drop the next one inside of
/// its own drop, deeper than any stack is. So what is let go meanwhile waits
/// its turn.
pub fn let_go(held: Held) {
    let is_first = LETTING_GO.with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.waiting.push(held);
        !std::mem::replace(&mut slot.is_under_way, true)
    });
    if !is_first {
        return;
    }
    while let Some(next) = LETTING_GO.with(|slot| slot.borrow_mut().next()) {
        drop(next);
    }
    LETTING_GO.with(|slot| slot.borrow_mut().is_under_way = false);
}

/// [`let_go`] for a value, which most often holds no cell.
pub fn let_go_of(value: JsValue) {
    if value.may_hold_a_cell() {
        let_go(Held::Value(value));
    }
}

/// [`let_go`] for the items of an array or a set.
pub fn let_go_of_values(values: Vec<JsValue>) {
    if values.iter().any(JsValue::may_hold_a_cell) {
        let_go(Held::Values(values));
    }
}

/// Bytes a script holds outside of its values, given back when this is
/// dropped.
#[derive(Debug, Default)]
pub struct Charged(usize);

impl Charged {
    /// Charges `bytes` to this thread's tracker.
    pub fn new(bytes: usize) -> Self {
        charge(bytes);
        Self(bytes)
    }

    /// Charges `bytes` more.
    pub fn add(&mut self, bytes: usize) {
        charge(bytes);
        self.0 = self.0.saturating_add(bytes);
    }

    /// Charges `bytes` in place of what it charged before.
    pub fn change(&mut self, bytes: usize) {
        charge(bytes);
        release(self.0);
        self.0 = bytes;
    }
}

impl Clone for Charged {
    fn clone(&self) -> Self {
        Self::new(self.0)
    }
}

impl Drop for Charged {
    fn drop(&mut self) {
        release(self.0);
    }
}

/// Bytes an object entry costs at least besides its key's characters.
pub const OBJECT_ENTRY_BYTES: usize = size_of::<Option<(String, PropEntry)>>();

/// Bytes that a cell costs which is noted, so that the run ends its cycles: the notes have room
/// for up to twice as many as there are.
pub const NOTED_BYTES: usize = 2 * size_of::<TrackedCell>();

/// Bytes that an allocation of `bytes` takes, with what the allocator keeps beside it.
pub const fn allocated(bytes: usize) -> usize {
    match bytes {
        0 => 0,
        1..=24 => 32,
        _ => bytes.saturating_add(23) / 16 * 16,
    }
}

/// Bytes that a `T` takes in a block of memory that is shared.
pub const fn block_of<T>() -> usize {
    allocated(2 * size_of::<usize>() + size_of::<T>())
}

/// A shared value of one size, charged with its block of memory as long as that is there.
#[derive(Debug)]
pub struct Counted<T> {
    value: T,
    _charged: Charged,
}

impl<T> Counted<T> {
    /// Shares `value`.
    pub fn shared(value: T) -> Arc<Self> {
        let _charged = Charged::new(block_of::<Self>());
        Arc::new(Self { value, _charged })
    }
}

impl<T> Deref for Counted<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

/// Charges values made on this thread to a tracker while it is alive, and
/// breaks reference cycles among heap cells when dropped.
#[derive(Debug)]
#[must_use = "values are only charged while the scope is alive"]
pub struct TrackerScope {
    previous_tracker: Option<Arc<MemoryTracker>>,
    previous_cells: Noted<TrackedCell>,
    previous_names: LastNames,
}

/// Charges every value made, copied or dropped on this thread to `tracker`
/// until the returned scope is dropped.
pub fn track_on_this_thread(tracker: Arc<MemoryTracker>) -> TrackerScope {
    let previous_tracker = TRACKER.with(|slot| slot.borrow_mut().replace(tracker));
    let previous_cells = CELLS.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
    let previous_names = LAST_NAMES.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
    TrackerScope {
        previous_tracker,
        previous_cells,
        previous_names,
    }
}

/// The name `text` that the script of this thread used of late, if one runs.
pub fn last_name(text: &str) -> Option<Name> {
    let runs = TRACKER.with(|slot| slot.borrow().is_some());
    runs.then(|| LAST_NAMES.with(|slot| slot.borrow_mut().name(text)))
}

impl Drop for TrackerScope {
    fn drop(&mut self) {
        let drained = CELLS.with(|slot| {
            std::mem::replace(
                &mut *slot.borrow_mut(),
                std::mem::take(&mut self.previous_cells),
            )
        });
        // Break reference cycles while TRACKER is still installed so dropped
        // payloads release their bytes accurately.
        for cell in drained.noted {
            cell.clear_if_alive();
        }
        let previous = std::mem::take(&mut self.previous_names);
        drop(LAST_NAMES.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), previous)));
        let previous = self.previous_tracker.take();
        TRACKER.with(|slot| *slot.borrow_mut() = previous);
    }
}

/// Charges `bytes` to this thread's tracker, if it has one.
pub fn charge(bytes: usize) {
    TRACKER.with(|slot| {
        if let Some(tracker) = slot.borrow().as_ref() {
            tracker.record(bytes);
        }
    });
}

/// Notes on this thread's tracker that a step needed `bytes` more than the
/// run has room for ([`MemoryTracker::exceed`]): the error it fails with.
pub fn out_of_room(bytes: usize) -> SandboxError {
    TRACKER.with(|slot| match slot.borrow().as_ref() {
        Some(tracker) => {
            let error = tracker.out_of_room(bytes);
            tracker.exceed(bytes);
            error
        }
        None => SandboxError::MemoryLimitExceeded {
            limit_bytes: usize::MAX,
            attempted_bytes: bytes,
        },
    })
}

/// Bytes this thread's tracker has room for before its limit (`usize::MAX`
/// on a thread without one).
pub fn room() -> usize {
    TRACKER.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or(usize::MAX, |tracker| tracker.room())
    })
}

/// Fails unless the script of this thread has room for `bytes` more
/// ([`MemoryTracker::ensure_room`]).
pub fn ensure_room(bytes: usize) -> Result<(), SandboxError> {
    TRACKER.with(|slot| match slot.borrow().as_ref() {
        Some(tracker) => tracker.ensure_room(bytes),
        None => Ok(()),
    })
}

/// A text of fewer bytes is only counted once it is written.
const COUNTED_WHILE_WRITTEN: usize = 256 * 1024;

/// Whether the script of this thread may go on writing a text that comes to `bytes`: it is
/// counted as held only when it is done. Waits for the memory if other scripts hold it.
pub fn may_write(bytes: usize) -> bool {
    bytes < COUNTED_WHILE_WRITTEN
        || TRACKER.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_none_or(|tracker| tracker.may_hold(bytes))
        })
}

/// Releases `bytes` from this thread's tracker, if it has one.
pub fn release(bytes: usize) {
    if bytes > 0 {
        TRACKER.with(|slot| {
            if let Some(tracker) = slot.borrow().as_ref() {
                tracker.release(bytes);
            }
        });
    }
}

/// Heap bytes a payload owns directly. The values inside an array or object
/// own their payloads themselves, so only their slots count here.
pub trait Footprint {
    /// Bytes this payload owns directly.
    fn footprint(&self) -> usize;

    /// Hands the cells this payload holds to [`let_go`], when it is dropped.
    fn let_go_of_cells(&mut self) {}

    /// Whether its holder is behind a lock: what changes for all that share it.
    const IS_LOCKED: bool = true;
}

impl Footprint for String {
    const IS_LOCKED: bool = false;

    fn footprint(&self) -> usize {
        allocated(self.capacity())
    }
}

impl Footprint for Vec<u8> {
    fn footprint(&self) -> usize {
        allocated(self.capacity())
    }
}

impl Footprint for Vec<JsValue> {
    fn footprint(&self) -> usize {
        allocated(self.capacity().saturating_mul(size_of::<JsValue>()))
    }

    fn let_go_of_cells(&mut self) {
        let_go_of_values(std::mem::take(self));
    }
}

/// The entries of an object, copied so that it may change while they are gone through.
impl Footprint for Vec<(String, JsValue)> {
    fn footprint(&self) -> usize {
        let list = allocated(
            self.capacity()
                .saturating_mul(size_of::<(String, JsValue)>()),
        );
        self.iter().fold(list, |total, (name, _)| {
            total.saturating_add(allocated(name.capacity()))
        })
    }
}

/// The names of an object, copied for the same reason.
impl Footprint for Vec<String> {
    fn footprint(&self) -> usize {
        let list = allocated(self.capacity().saturating_mul(size_of::<String>()));
        self.iter().fold(list, |total, name| {
            total.saturating_add(allocated(name.capacity()))
        })
    }
}

impl Footprint for EntryTable<JsValue> {
    fn footprint(&self) -> usize {
        NOTED_BYTES.saturating_add(self.bytes())
    }

    fn let_go_of_cells(&mut self) {
        if self
            .iter()
            .any(|(key, value)| key.may_hold_a_cell() || value.may_hold_a_cell())
        {
            let_go(Held::Entries(self.clear()));
        }
    }
}

impl Footprint for EntryTable<()> {
    fn footprint(&self) -> usize {
        NOTED_BYTES.saturating_add(self.bytes())
    }

    fn let_go_of_cells(&mut self) {
        let_go_of_values(self.clear().into_iter().map(|(key, ())| key).collect());
    }
}

/// Backing storage for a JavaScript `Array` heap cell.
#[derive(Debug, Default)]
pub struct JsArrayData {
    /// Dense array elements.
    pub items: Vec<JsValue>,
    /// Optional non-index properties attached to RegExp match arrays (`index`, `input`, `groups`).
    pub extra: Option<Box<Named<JsValue>>>,
}

impl JsArrayData {
    /// Creates an array payload from `items`.
    pub fn new(items: Vec<JsValue>) -> Self {
        Self { items, extra: None }
    }

    /// Creates a match array payload carrying extra properties (`index`, `input`, `groups`).
    pub fn with_extra<const N: usize>(
        items: Vec<JsValue>,
        extra: [(&'static str, JsValue); N],
    ) -> Self {
        let mut named = Named::default();
        named.make_room(N);
        for (name, value) in extra {
            named.insert(name, value);
        }
        Self {
            items,
            extra: Some(Box::new(named)),
        }
    }

    /// Reads an extra non-index property stored on this array.
    pub fn get_extra(&self, key: &str) -> Option<&JsValue> {
        self.extra.as_ref().and_then(|map| map.get(key))
    }

    /// Sets an extra non-index property on this array.
    pub fn set_extra(&mut self, key: String, value: JsValue) {
        self.extra.get_or_insert_default().insert(&key, value);
    }

    /// Removes an extra non-index property from this array.
    pub fn remove_extra(&mut self, key: &str) -> bool {
        self.extra
            .as_mut()
            .is_some_and(|map| map.remove(key).is_some())
    }
}

impl Footprint for JsArrayData {
    fn footprint(&self) -> usize {
        self.items
            .footprint()
            .saturating_add(NOTED_BYTES)
            .saturating_add(bytes_of_box(self.extra.as_deref()))
    }

    fn let_go_of_cells(&mut self) {
        let_go_of_values(std::mem::take(&mut self.items));
        if let Some(extra) = self.extra.take() {
            let_go_of_values(extra.into_values().collect());
        }
    }
}

/// Bytes that names in a box of their own take.
fn bytes_of_box<V>(named: Option<&Named<V>>) -> usize {
    named.map_or(0, |named| {
        allocated(size_of::<Named<V>>()).saturating_add(named.bytes())
    })
}

/// Prototype link of a JavaScript object.
#[derive(Debug, Clone)]
pub enum ObjectProto {
    /// Standard `Object.prototype`.
    Object,
    /// `Object.create(null)` (no prototype).
    Null,
    /// Built-in Error prototype by name (`"Error"`, `"TypeError"`, `"AxiosError"`, etc.).
    Error(&'static str),
    /// Instance of a user-defined ES6 `class`.
    Class(Arc<JsClass>),
    /// Custom prototype object from `Object.create(proto)` / `Object.setPrototypeOf`.
    Custom(SharedCell<JsObjectData>),
}

/// Property entry stored on a [`JsObjectData`].
#[derive(Debug, Clone)]
pub struct PropEntry {
    /// Stored value.
    pub value: JsValue,
    /// Whether `Object.keys`, `for..in`, `JSON.stringify`, etc. list this property.
    pub enumerable: bool,
}

/// Getter / setter pair for an accessor property.
#[derive(Debug, Clone, Default)]
pub struct AccessorPair {
    /// Optional getter function.
    pub getter: Option<Arc<JsFunction>>,
    /// Optional setter function.
    pub setter: Option<Arc<JsFunction>>,
}

/// Parses a canonical ECMAScript array index (`"0"`..=`"4294967294"`).
pub fn parse_canonical_array_index(key: &str) -> Option<u32> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    let idx = key.parse::<u32>().ok()?;
    (idx < u32::MAX).then_some(idx)
}

/// Backing storage for a JavaScript object with ES2015 `[[OwnPropertyKeys]]`
/// order, enumerability, prototype chain, freeze bit, and optional accessors.
#[derive(Debug, Clone)]
pub struct JsObjectData {
    /// Canonical array-index properties (`0..2^32 - 1`) in ascending numeric order.
    index_props: BTreeMap<u32, PropEntry>,
    /// Non-index string properties in insertion order.
    string_props: Named<PropEntry>,
    /// Prototype link.
    pub proto: ObjectProto,
    /// Whether `Object.freeze` was applied.
    pub frozen: bool,
    /// Whether `Object.seal` was applied.
    pub sealed: bool,
    /// Whether new own properties may be added (`Object.preventExtensions`).
    pub extensible: bool,
    /// Optional accessor properties (`get` / `set`).
    pub accessors: Option<Box<Named<AccessorPair>>>,
}

impl Default for JsObjectData {
    fn default() -> Self {
        Self::new()
    }
}

impl JsObjectData {
    /// Creates an empty plain object inheriting from `Object.prototype`.
    pub fn new() -> Self {
        Self {
            index_props: BTreeMap::new(),
            string_props: Named::default(),
            proto: ObjectProto::Object,
            frozen: false,
            sealed: false,
            extensible: true,
            accessors: None,
        }
    }

    /// Returns whether new own properties can be added to this object.
    pub fn is_extensible(&self) -> bool {
        self.extensible && !self.sealed && !self.frozen
    }

    /// Returns whether this object is sealed (`Object.isSealed`).
    pub fn is_sealed(&self) -> bool {
        self.sealed || self.frozen
    }

    /// Marks this object sealed (`Object.seal`).
    pub fn seal(&mut self) {
        self.sealed = true;
        self.extensible = false;
    }

    /// Marks this object non-extensible (`Object.preventExtensions`).
    pub fn prevent_extensions(&mut self) {
        self.extensible = false;
    }

    /// Marks this object frozen (`Object.freeze`).
    pub fn freeze(&mut self) {
        self.frozen = true;
        self.sealed = true;
        self.extensible = false;
    }

    /// Returns the enumerability flag for own data property `key`.
    pub fn is_enumerable(&self, key: &str) -> Option<bool> {
        if let Some(idx) = parse_canonical_array_index(key) {
            return self.index_props.get(&idx).map(|e| e.enumerable);
        }
        self.string_props.get(key).map(|entry| entry.enumerable)
    }

    /// Creates an empty object with a specific prototype.
    pub fn with_proto(proto: ObjectProto) -> Self {
        Self {
            proto,
            ..Self::new()
        }
    }

    /// Creates a plain object from an ordered sequence of `(key, value)` pairs.
    pub fn from_entries<I>(entries: I) -> Self
    where
        I: IntoIterator<Item = (String, JsValue)>,
    {
        let entries = entries.into_iter();
        let mut obj = Self::with_room_for(entries.size_hint().0);
        for (k, v) in entries {
            obj.insert(k, v);
        }
        obj
    }

    /// Creates a plain object that takes `names` without growing.
    pub fn with_room_for(names: usize) -> Self {
        let mut obj = Self::new();
        obj.string_props.make_room(names);
        obj
    }

    /// Gives back the room that no property takes.
    pub fn fit(&mut self) {
        self.string_props.fit();
    }

    /// Number of own properties (enumerable and non-enumerable).
    pub fn len(&self) -> usize {
        self.index_props
            .len()
            .saturating_add(self.string_props.len())
    }

    /// Whether the object has no own properties.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Looks up an own property value by name.
    pub fn get(&self, key: &str) -> Option<&JsValue> {
        if let Some(idx) = parse_canonical_array_index(key) {
            return self.index_props.get(&idx).map(|e| &e.value);
        }
        self.string_props.get(key).map(|entry| &entry.value)
    }

    /// Looks up a mutable reference to an own property value by name.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut JsValue> {
        if let Some(idx) = parse_canonical_array_index(key) {
            return self.index_props.get_mut(&idx).map(|e| &mut e.value);
        }
        self.string_props.get_mut(key).map(|entry| &mut entry.value)
    }

    /// Whether the object owns property `key` (data or accessor).
    pub fn contains_key(&self, key: &str) -> bool {
        if let Some(idx) = parse_canonical_array_index(key) {
            if self.index_props.contains_key(&idx) {
                return true;
            }
        } else if self.string_props.contains(key) {
            return true;
        }
        self.accessors.as_ref().is_some_and(|acc| acc.contains(key))
    }

    /// Inserts or updates an enumerable own property. Returns `(previous_value, added_bytes)`.
    pub fn insert_with_delta(&mut self, key: String, value: JsValue) -> (Option<JsValue>, usize) {
        self.insert_entry_with_delta(key, value, true)
    }

    /// Inserts or updates an own property with explicit enumerability.
    /// Returns `(previous_value, added_bytes_if_new)`.
    pub fn insert_entry_with_delta(
        &mut self,
        key: String,
        value: JsValue,
        enumerable: bool,
    ) -> (Option<JsValue>, usize) {
        if let Some(idx) = parse_canonical_array_index(&key) {
            match self.index_props.get_mut(&idx) {
                Some(entry) => {
                    entry.enumerable = enumerable;
                    let prev = std::mem::replace(&mut entry.value, value);
                    return (Some(prev), 0);
                }
                None => {
                    let before = self.index_bytes();
                    self.index_props
                        .insert(idx, PropEntry { value, enumerable });
                    return (None, self.index_bytes().saturating_sub(before));
                }
            }
        }
        let before = self.string_props.bytes();
        let entry = PropEntry { value, enumerable };
        let replaced = self.string_props.insert(&key, entry);
        let added = self.string_props.bytes().saturating_sub(before);
        (replaced.map(|entry| entry.value), added)
    }

    /// Bytes the index properties take: they are held in blocks for eleven, which hold six and
    /// more.
    fn index_bytes(&self) -> usize {
        const BLOCK: usize = allocated(12 * (size_of::<u32>() + size_of::<PropEntry>()));
        self.index_props.len().div_ceil(6).saturating_mul(BLOCK)
    }

    /// Inserts or updates an enumerable own property.
    pub fn insert(&mut self, key: String, value: JsValue) -> Option<JsValue> {
        self.insert_with_delta(key, value).0
    }

    /// Inserts or updates a non-enumerable own property (used for `Error` fields).
    pub fn insert_non_enumerable(&mut self, key: String, value: JsValue) -> Option<JsValue> {
        self.insert_entry_with_delta(key, value, false).0
    }

    /// Removes an own property (`delete obj.k`). Returns `true` if a property existed.
    pub fn remove(&mut self, key: &str) -> bool {
        let mut removed = match parse_canonical_array_index(key) {
            Some(idx) => self.index_props.remove(&idx).is_some(),
            None => self.string_props.remove(key).is_some(),
        };
        if let Some(acc) = self.accessors.as_mut() {
            removed |= acc.remove(key).is_some();
        }
        removed
    }

    /// Takes the last of its values out of an object that is let go.
    fn pop(&mut self) -> Option<JsValue> {
        let entry = match self.string_props.pop() {
            Some(entry) => entry,
            None => self.index_props.pop_last()?.1,
        };
        Some(entry.value)
    }

    /// Clears every property, prototype, and accessor to break reference cycles.
    pub fn clear_all(&mut self) -> Vec<JsValue> {
        let mut dropped = Vec::with_capacity(self.len());
        for (_, entry) in std::mem::take(&mut self.index_props) {
            dropped.push(entry.value);
        }
        let named = std::mem::take(&mut self.string_props).into_values();
        dropped.extend(named.map(|entry| entry.value));
        self.proto = ObjectProto::Null;
        self.accessors = None;
        dropped
    }

    /// The own properties, enumerable or not, in ES2015 `[[OwnPropertyKeys]]` order.
    pub fn properties(&self) -> impl Iterator<Item = (Cow<'_, str>, &PropEntry)> + '_ {
        let by_index = self
            .index_props
            .iter()
            .map(|(index, entry)| (Cow::Owned(index.to_string()), entry));
        let named = self.string_props.iter();
        by_index.chain(named.map(|(key, entry)| (Cow::Borrowed(&**key), entry)))
    }

    /// Enumerable own `(key, value)` pairs in ES2015 `[[OwnPropertyKeys]]` order.
    pub fn enumerable_entries_cloned(&self) -> Vec<(String, JsValue)> {
        let mut out = Vec::with_capacity(self.len());
        for (idx, entry) in &self.index_props {
            if entry.enumerable {
                out.push((idx.to_string(), entry.value.clone()));
            }
        }
        for (k, entry) in self.string_props.iter() {
            if entry.enumerable {
                out.push((k.to_string(), entry.value.clone()));
            }
        }
        out
    }

    /// Enumerable own keys in ES2015 `[[OwnPropertyKeys]]` order.
    pub fn enumerable_keys_cloned(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.len());
        for (idx, entry) in &self.index_props {
            if entry.enumerable {
                out.push(idx.to_string());
            }
        }
        for (k, entry) in self.string_props.iter() {
            if entry.enumerable {
                out.push(k.to_string());
            }
        }
        out
    }

    /// All own property names (including non-enumerable) in ES2015 order.
    pub fn all_own_keys_cloned(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.len());
        for idx in self.index_props.keys() {
            out.push(idx.to_string());
        }
        out.extend(self.string_props.names().map(|name| name.to_string()));
        if let Some(acc) = &self.accessors {
            for k in acc.names() {
                if self.get(k).is_none() {
                    out.push(k.to_string());
                }
            }
        }
        out
    }

    /// All stored values (enumerable and non-enumerable) for nesting/GC walks.
    pub fn all_values_cloned(&self) -> Vec<JsValue> {
        let mut out = Vec::with_capacity(self.len());
        for entry in self.index_props.values() {
            out.push(entry.value.clone());
        }
        out.extend(self.string_props.values().map(|entry| entry.value.clone()));
        out
    }

    /// Extends enumerable properties from an iterator in order.
    pub fn extend_entries<I>(&mut self, entries: I)
    where
        I: IntoIterator<Item = (String, JsValue)>,
    {
        for (k, v) in entries {
            self.insert(k, v);
        }
    }

    /// Sets the getter or the setter of `key`, or both, and gives the bytes that adds.
    fn define_accessor(&mut self, key: String, accessor: AccessorPair) -> usize {
        let before = bytes_of_box(self.accessors.as_deref());
        let accessors = self.accessors.get_or_insert_default();
        match accessors.get_mut(&key) {
            Some(known) => {
                known.getter = accessor.getter.or(known.getter.take());
                known.setter = accessor.setter.or(known.setter.take());
            }
            None => {
                accessors.insert(&key, accessor);
            }
        }
        bytes_of_box(self.accessors.as_deref()).saturating_sub(before)
    }

    /// Returns an own getter for `key`, if defined.
    pub fn own_getter(&self, key: &str) -> Option<Arc<JsFunction>> {
        self.accessors
            .as_ref()
            .and_then(|acc| acc.get(key))
            .and_then(|pair| pair.getter.clone())
    }

    /// Returns an own setter for `key`, if defined.
    pub fn own_setter(&self, key: &str) -> Option<Arc<JsFunction>> {
        self.accessors
            .as_ref()
            .and_then(|acc| acc.get(key))
            .and_then(|pair| pair.setter.clone())
    }
}

impl Footprint for JsObjectData {
    fn footprint(&self) -> usize {
        NOTED_BYTES
            .saturating_add(self.index_bytes())
            .saturating_add(self.string_props.bytes())
            .saturating_add(bytes_of_box(self.accessors.as_deref()))
    }

    fn let_go_of_cells(&mut self) {
        let holds_a_cell = |entry: &PropEntry| entry.value.may_hold_a_cell();
        if self.accessors.is_some()
            || matches!(self.proto, ObjectProto::Class(_) | ObjectProto::Custom(_))
            || self.index_props.values().any(holds_a_cell)
            || self.string_props.values().any(holds_a_cell)
        {
            let_go(Held::Object(std::mem::take(self)));
        }
    }
}

/// The bits of [`Tracked::nesting`] that hold the depth. The ones above hold the epoch.
const DEPTH_BITS: u32 = 16;

/// A value's heap payload, charged to the run's memory while it is alive.
pub struct Tracked<T: Footprint> {
    value: T,
    charged: usize,
    /// Cached nesting depth, and the [`nesting_epoch`] it is valid in; 0 for none.
    nesting: AtomicU64,
}

impl<T: Footprint> Tracked<T> {
    /// Bytes the payload's holder takes besides what the payload owns: the
    /// allocation a [`Shared`] / [`SharedCell`] payload lives in.
    pub const HOLDER_BYTES: usize = match T::IS_LOCKED {
        true => block_of::<Mutex<Self>>(),
        false => block_of::<Self>(),
    };

    /// Takes `value` into account.
    pub fn new(value: T) -> Self {
        let charged = value.footprint().saturating_add(Self::HOLDER_BYTES);
        charge(charged);
        Self {
            value,
            charged,
            nesting: AtomicU64::new(0),
        }
    }

    /// Cached nesting depth if still valid in the current mutation epoch.
    pub fn known_nesting(&self) -> Option<usize> {
        let epoch = nesting_epoch() << DEPTH_BITS;
        let depth = self.nesting.load(Ordering::Relaxed) ^ epoch;
        (depth >> DEPTH_BITS == 0).then_some(depth as usize)
    }

    /// Records the computed nesting depth for the current mutation epoch.
    pub fn note_nesting(&self, depth: usize) {
        if depth >> DEPTH_BITS == 0 {
            let epoch = nesting_epoch() << DEPTH_BITS;
            self.nesting.store(epoch | depth as u64, Ordering::Relaxed);
        }
    }

    /// Changes the payload in place and accounts for what that changed.
    pub fn edit<R>(&mut self, change: impl FnOnce(&mut T) -> R) -> R {
        self.forget_nesting();
        let result = change(&mut self.value);
        let now = self.value.footprint().saturating_add(Self::HOLDER_BYTES);
        if now > self.charged {
            charge(now - self.charged);
        } else {
            release(self.charged - now);
        }
        self.charged = now;
        result
    }

    /// Clears this payload's cached nesting depth.
    pub fn forget_nesting(&mut self) {
        *self.nesting.get_mut() = 0;
    }

    /// Takes the payload out of the account, to change it and track it again.
    pub fn into_inner(mut self) -> T
    where
        T: Default,
    {
        std::mem::take(&mut self.value)
    }
}

impl<T: Footprint + Default> Default for Tracked<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T: Footprint> Drop for Tracked<T> {
    fn drop(&mut self) {
        release(self.charged);
        self.value.let_go_of_cells();
    }
}

impl<T: Footprint + Clone> Clone for Tracked<T> {
    fn clone(&self) -> Self {
        let copy = Self::new(self.value.clone());
        copy.nesting
            .store(self.nesting.load(Ordering::Relaxed), Ordering::Relaxed);
        copy
    }
}

impl<T: Footprint> Deref for Tracked<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T: Footprint + fmt::Debug> fmt::Debug for Tracked<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.value.fmt(f)
    }
}

fn is_container(value: &JsValue) -> bool {
    matches!(value, JsValue::Array(_) | JsValue::Object(_))
}

impl Tracked<Vec<u8>> {
    /// Mutable byte slice for fixed-size in-place updates (cannot reallocate or change footprint).
    pub fn slice_mut(&mut self) -> &mut [u8] {
        self.value.as_mut_slice()
    }
}

impl Tracked<JsObjectData> {
    fn charge_more(&mut self, bytes: usize) {
        if bytes > 0 {
            charge(bytes);
            self.charged = self.charged.saturating_add(bytes);
        }
    }

    /// Sets the getter or the setter of `key`, or both, charging only what that adds.
    pub fn define_accessor(&mut self, key: String, accessor: AccessorPair) {
        self.forget_nesting();
        let added = self.value.define_accessor(key, accessor);
        self.charge_more(added);
    }

    /// Mutable reference to an own property value (used for in-place string `+=`).
    pub fn entry_mut(&mut self, key: &str) -> Option<&mut JsValue> {
        let entry = self.value.get_mut(key);
        if entry.is_some() {
            *self.nesting.get_mut() = 0;
        }
        entry
    }

    /// Inserts or updates a property in O(1), charging only the new entry's bytes.
    pub fn insert(&mut self, key: String, value: JsValue) {
        self.insert_with_enumerable(key, value, true);
    }

    /// Inserts or updates a property with explicit enumerability in O(1).
    pub fn insert_with_enumerable(&mut self, key: String, value: JsValue, enumerable: bool) {
        let added_container = is_container(&value);
        let (prev, added_bytes) = self.value.insert_entry_with_delta(key, value, enumerable);
        self.charge_more(added_bytes);
        if added_container || prev.as_ref().is_some_and(is_container) {
            self.forget_nesting();
            bump_nesting_epoch();
        }
    }
}

/// An immutable/copy-on-write value payload (`String`, `Vec<u8>`), shared by
/// every copy until mutated in place via [`Shared::edit`].
pub struct Shared<T: Footprint + Clone>(Arc<Tracked<T>>);

impl<T: Footprint + Clone> Shared<T> {
    /// Takes `value` into account.
    pub fn new(value: T) -> Self {
        Self(Arc::new(Tracked::new(value)))
    }

    /// Changes the payload, which is this copy's own from then on, and
    /// accounts for what that changed.
    pub fn edit<R>(&mut self, change: impl FnOnce(&mut T) -> R) -> R {
        Arc::make_mut(&mut self.0).edit(change)
    }

    /// Whether `a` and `b` share one payload.
    pub fn ptr_eq(a: &Self, b: &Self) -> bool {
        Arc::ptr_eq(&a.0, &b.0)
    }

    /// The payload, out of the account: taken if this copy was its only
    /// holder, else copied.
    pub fn into_inner(self) -> T
    where
        T: Default,
    {
        match Arc::try_unwrap(self.0) {
            Ok(own) => own.into_inner(),
            Err(shared) => shared.value.clone(),
        }
    }
}

impl<T: Footprint + Clone> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: Footprint + Clone> Deref for Shared<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0.value
    }
}

impl<T: Footprint + Clone + fmt::Debug> fmt::Debug for Shared<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.value.fmt(f)
    }
}

/// A reference-shared, interior-mutable heap cell for JavaScript arrays and
/// objects (#14165). Cloning a [`SharedCell`] creates another reference to the
/// same underlying heap allocation.
pub struct SharedCell<T: Footprint>(Arc<Mutex<Tracked<T>>>);

impl<T: Footprint> SharedCell<T> {
    /// Locks the underlying tracked payload.
    pub fn lock(&self) -> MutexGuard<'_, Tracked<T>> {
        self.0.lock()
    }

    /// Unique heap identity address for cycle detection and `===` identity.
    pub fn addr(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    /// Whether two references point to the exact same heap object/array.
    pub fn ptr_eq(a: &Self, b: &Self) -> bool {
        Arc::ptr_eq(&a.0, &b.0)
    }

    /// Mutates the payload in place, updating tracked memory accounting.
    pub fn edit<R>(&self, change: impl FnOnce(&mut T) -> R) -> R {
        self.0.lock().edit(change)
    }
}

impl SharedCell<JsArrayData> {
    /// Allocates a tracked reference-shared array cell and registers it for
    /// cycle cleanup when the run ends.
    pub fn new_array(data: JsArrayData) -> Self {
        let arc = Arc::new(Mutex::new(Tracked::new(data)));
        register_cell(TrackedCell::Array(Arc::downgrade(&arc)));
        Self(arc)
    }

    /// Current element count.
    pub fn len(&self) -> usize {
        self.0.lock().items.len()
    }

    /// Whether the array is empty.
    pub fn is_empty(&self) -> bool {
        self.0.lock().items.is_empty()
    }

    /// What is at `place`: `undefined` past the end.
    pub fn item(&self, place: usize) -> JsValue {
        let item = self.0.lock().items.get(place).cloned();
        item.unwrap_or(JsValue::Undefined)
    }

    /// Its items with their places, as many as there are now. Each is read as its turn comes: the
    /// script may change the list meanwhile, and one that is gone by then is left out.
    pub fn walk(&self) -> impl DoubleEndedIterator<Item = (usize, JsValue)> {
        let list = self.clone();
        (0..self.len()).filter_map(move |place| {
            let item = list.0.lock().items.get(place).cloned()?;
            Some((place, item))
        })
    }

    /// Clones all elements into a fresh vector (does not hold the mutex while iterating).
    pub fn snapshot(&self) -> Vec<JsValue> {
        self.0.lock().items.clone()
    }

    /// Appends `items` in place, returning the new length.
    pub fn push_all(&self, items: Vec<JsValue>) -> usize {
        let has_container = items.iter().any(is_container);
        let len = self.0.lock().edit(|data| {
            data.items.extend(items);
            data.items.len()
        });
        if has_container {
            bump_nesting_epoch();
        }
        len
    }
}

impl SharedCell<JsObjectData> {
    /// Allocates a tracked reference-shared object cell and registers it for
    /// cycle cleanup when the run ends.
    pub fn new_object(data: JsObjectData) -> Self {
        let arc = Arc::new(Mutex::new(Tracked::new(data)));
        register_cell(TrackedCell::Object(Arc::downgrade(&arc)));
        Self(arc)
    }

    /// Looks up an own property value by name.
    pub fn get(&self, key: &str) -> Option<JsValue> {
        self.0.lock().get(key).cloned()
    }

    /// What `look` finds first on its way through this object and what it
    /// inherits from: other objects, as many as the script has linked, up to
    /// one whose prototype is none of the script's own objects.
    pub fn find_in_chain<T>(&self, mut look: impl FnMut(&JsObjectData) -> Option<T>) -> Option<T> {
        let mut inherited: Option<Self> = None;
        loop {
            let next = {
                let object = inherited.as_ref().unwrap_or(self).lock();
                if let Some(found) = look(&object) {
                    return Some(found);
                }
                match &object.proto {
                    ObjectProto::Custom(next) => next.clone(),
                    _ => return None,
                }
            };
            inherited = Some(next);
        }
    }

    /// Whether `other` is one of the objects this one inherits from.
    pub fn inherits_from(&self, other: &Self) -> bool {
        let found = self.find_in_chain(|object| match &object.proto {
            ObjectProto::Custom(next) => Self::ptr_eq(next, other).then_some(()),
            _ => None,
        });
        found.is_some()
    }

    /// Whether the object has own property `key`.
    pub fn contains_key(&self, key: &str) -> bool {
        self.0.lock().contains_key(key)
    }

    /// Inserts or updates an enumerable property in O(1).
    pub fn insert(&self, key: String, value: JsValue) {
        self.0.lock().insert(key, value);
    }

    /// Inserts or updates a non-enumerable property in O(1).
    pub fn insert_non_enumerable(&self, key: String, value: JsValue) {
        self.0.lock().insert_with_enumerable(key, value, false);
    }

    /// Number of own properties.
    pub fn len(&self) -> usize {
        self.0.lock().len()
    }

    /// Whether the object has no own properties.
    pub fn is_empty(&self) -> bool {
        self.0.lock().is_empty()
    }
}

impl<T: Footprint> Clone for SharedCell<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: Footprint + fmt::Debug> fmt::Debug for SharedCell<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.try_lock() {
            Some(guard) => guard.value.fmt(f),
            None => f.write_str("[Circular]"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::value::NativeHandle;

    #[test]
    fn a_tracked_payload_prints_as_its_value() {
        assert_eq!(format!("{:?}", Tracked::new(String::from("x"))), "\"x\"");
        assert_eq!(format!("{:?}", Shared::new(String::from("x"))), "\"x\"");
    }

    #[test]
    fn a_value_slot_takes_no_more_than_forty_bytes() {
        // Every array slot is this size: a variant that grows past it grows
        // every value a script holds.
        assert!(size_of::<JsValue>() <= 40, "{}", size_of::<JsValue>());
    }

    #[test]
    fn object_keys_follow_es2015_order() {
        let mut obj = JsObjectData::new();
        obj.insert("b".to_string(), JsValue::Number(1.0));
        obj.insert("10".to_string(), JsValue::Number(2.0));
        obj.insert("a".to_string(), JsValue::Number(3.0));
        obj.insert("2".to_string(), JsValue::Number(4.0));
        obj.insert("0".to_string(), JsValue::Number(5.0));
        // Updating an existing key preserves its position.
        obj.insert("b".to_string(), JsValue::Number(99.0));
        assert_eq!(obj.enumerable_keys_cloned(), vec!["0", "2", "10", "b", "a"]);
        // Deleting and re-inserting appends at the end.
        assert!(obj.remove("b"));
        obj.insert("b".to_string(), JsValue::Number(100.0));
        assert_eq!(obj.enumerable_keys_cloned(), vec!["0", "2", "10", "a", "b"]);
    }

    #[test]
    fn object_compaction_index_removal_shared_into_inner_and_cell_debug() {
        let mut obj = JsObjectData::new();
        obj.insert("0".to_string(), JsValue::Number(1.0));
        obj.insert("0".to_string(), JsValue::Number(2.0));
        for i in 0..40 {
            obj.insert(format!("k{i}"), JsValue::Number(i as f64));
        }
        for i in 0..30 {
            assert!(obj.remove(&format!("k{i}")));
        }
        assert!(obj.remove("0"));
        assert!(!obj.remove("0"));
        obj.insert("1".to_string(), JsValue::Number(7.0));
        assert!(obj.all_own_keys_cloned().contains(&"1".to_string()));
        assert_eq!(obj.enumerable_entries_cloned().len(), 11);
        let dropped = obj.clear_all();
        assert!(!dropped.is_empty());

        let unique = Shared::new(String::from("solo"));
        assert_eq!(unique.into_inner(), "solo");
        let shared1 = Shared::new(String::from("duo"));
        let shared2 = shared1.clone();
        assert_eq!(shared1.into_inner(), "duo");
        assert_eq!(shared2.as_str(), "duo");

        let arr = SharedCell::new_array(JsArrayData::new(Vec::new()));
        assert!(arr.is_empty());
        let cell = SharedCell::new_object(JsObjectData::new());
        assert!(cell.is_empty());
        assert_eq!(cell.len(), 0);
        assert!(format!("{cell:?}").contains("JsObjectData"));
        let _guard = cell.lock();
        assert_eq!(format!("{cell:?}"), "[Circular]");
    }

    #[test]
    fn tracker_scope_breaks_cyclic_map_set_and_weak_map_cells_and_releases_buffers() {
        let tracker = Arc::new(MemoryTracker::new(8 * 1024 * 1024));
        let (weak_map, weak_set, weak_wm, weak_buf) = {
            let _scope = track_on_this_thread(Arc::clone(&tracker));
            let buf = new_array_buffer(vec![0u8; 1024 * 1024]);
            let map = new_map_cell();
            let set = new_set_cell();
            let wm = new_map_cell();

            let map_val = JsValue::Native(NativeHandle::Map(Arc::clone(&map)));
            let set_val = JsValue::Native(NativeHandle::Set(Arc::clone(&set)));
            let wm_val = JsValue::Native(NativeHandle::WeakMap(Arc::clone(&wm)));
            let buf_val = JsValue::Native(NativeHandle::ArrayBuffer(Arc::clone(&buf)));

            map.lock().edit(|entries| {
                entries.insert(JsValue::string("self"), map_val.clone());
                entries.insert(JsValue::string("buf"), buf_val.clone());
            });
            set.lock().edit(|values| {
                values.insert(set_val.clone(), ());
                values.insert(map_val.clone(), ());
            });
            wm.lock().edit(|entries| {
                entries.insert(wm_val.clone(), wm_val.clone());
                entries.insert(map_val.clone(), buf_val);
            });

            assert!(tracker.current_bytes() >= 1024 * 1024);
            (
                Arc::downgrade(&map),
                Arc::downgrade(&set),
                Arc::downgrade(&wm),
                Arc::downgrade(&buf),
            )
        };

        assert_eq!(weak_map.strong_count(), 0, "cyclic Map cell leaked");
        assert_eq!(weak_set.strong_count(), 0, "cyclic Set cell leaked");
        assert_eq!(weak_wm.strong_count(), 0, "cyclic WeakMap cell leaked");
        assert_eq!(
            weak_buf.strong_count(),
            0,
            "ArrayBuffer inside cycle leaked"
        );
        assert_eq!(
            tracker.current_bytes(),
            0,
            "all tracked bytes must be released after cycle teardown"
        );
    }
}

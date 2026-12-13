//! Memory accounting for the heap that a script's values own.
//!
//! The interpreter has value semantics: reading a variable copies its value.
//! A copy shares its heap payload (a string, a byte buffer, an array's slots,
//! an object's entries) with the value it was copied from, as a [`Shared`]
//! payload, until one of them is changed: the changed one then gets a payload
//! of its own. So reading a value costs nothing, however large it is, and
//! `[s, s, s]` holds `s`'s characters once, as V8 holds them. Each payload is
//! [`Tracked`]: charged to the run's [`MemoryTracker`] when it is made or
//! copied, released when it is dropped. The run fails at its next step once
//! the live total passes its limit (see
//! [`crate::host::HostRuntime::check_budget`]).
//!
//! The tracker is the one installed on the current thread by
//! [`track_on_this_thread`]; each script runs on a thread of its own (see
//! [`crate::js::execute_js`]), so it sees exactly that script's values. A value
//! made on a thread without a tracker is not accounted.

use crate::host::MemoryTracker;
use crate::js::value::JsValue;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::mem::size_of;
use std::ops::Deref;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

thread_local! {
    static TRACKER: RefCell<Option<Arc<MemoryTracker>>> = const { RefCell::new(None) };
}

/// Bytes an object entry costs besides its key's characters: the key's
/// `String`, the value's slot and the B-tree's share of a node.
pub const OBJECT_ENTRY_BYTES: usize = size_of::<String>() + size_of::<JsValue>() + 16;

/// Bytes an environment binding costs besides its name's characters.
pub const BINDING_BYTES: usize = OBJECT_ENTRY_BYTES;

/// Charges values made on this thread to a tracker while it is alive.
#[derive(Debug)]
#[must_use = "values are only charged while the scope is alive"]
pub struct TrackerScope {
    previous: Option<Arc<MemoryTracker>>,
}

/// Charges every value made, copied or dropped on this thread to `tracker`
/// until the returned scope is dropped.
pub fn track_on_this_thread(tracker: Arc<MemoryTracker>) -> TrackerScope {
    let previous = TRACKER.with(|slot| slot.borrow_mut().replace(tracker));
    TrackerScope { previous }
}

impl Drop for TrackerScope {
    fn drop(&mut self) {
        let previous = self.previous.take();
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
}

impl Footprint for String {
    fn footprint(&self) -> usize {
        self.capacity()
    }
}

impl Footprint for Vec<u8> {
    fn footprint(&self) -> usize {
        self.capacity()
    }
}

impl Footprint for Vec<JsValue> {
    fn footprint(&self) -> usize {
        self.capacity().saturating_mul(size_of::<JsValue>())
    }
}

impl Footprint for BTreeMap<String, JsValue> {
    fn footprint(&self) -> usize {
        self.keys()
            .map(|key| OBJECT_ENTRY_BYTES.saturating_add(key.capacity()))
            .fold(0, usize::saturating_add)
    }
}

/// A nesting depth not known (see [`Shared::known_nesting`]).
const UNKNOWN_NESTING: usize = usize::MAX;

/// A value's heap payload, charged to the run's memory while it is alive.
pub struct Tracked<T: Footprint> {
    value: T,
    charged: usize,
    /// How deep arrays and objects nest in the payload, once it is known:
    /// [`UNKNOWN_NESTING`] until then, and again once the payload changes
    /// in a way that may change it.
    nesting: AtomicUsize,
}

impl<T: Footprint> Tracked<T> {
    /// Bytes the payload's holder takes besides what the payload owns: the
    /// allocation a [`Shared`] payload lives in (its two counts, and this).
    pub const HOLDER_BYTES: usize = 2 * size_of::<usize>() + size_of::<Self>();

    /// Takes `value` into account.
    pub fn new(value: T) -> Self {
        let charged = value.footprint().saturating_add(Self::HOLDER_BYTES);
        charge(charged);
        Self {
            value,
            charged,
            nesting: AtomicUsize::new(UNKNOWN_NESTING),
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

    fn forget_nesting(&mut self) {
        *self.nesting.get_mut() = UNKNOWN_NESTING;
    }

    /// Takes the payload out of the account, to change it and track it again.
    pub fn into_inner(mut self) -> T
    where
        T: Default,
    {
        std::mem::take(&mut self.value)
    }
}

impl<T: Footprint> Drop for Tracked<T> {
    fn drop(&mut self) {
        release(self.charged);
    }
}

impl<T: Footprint + Clone> Clone for Tracked<T> {
    fn clone(&self) -> Self {
        let copy = Self::new(self.value.clone());
        // The same values, nested as deep.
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

impl Tracked<BTreeMap<String, JsValue>> {
    /// The value at `key`, to change in place. The map's own footprint is
    /// its keys, which this does not change; the value tracks its own
    /// payload.
    fn entry_mut(&mut self, key: &str) -> Option<&mut JsValue> {
        let entry = self.value.get_mut(key);
        // The value may be changed, and with it how deep it nests.
        if entry.is_some() {
            *self.nesting.get_mut() = UNKNOWN_NESTING;
        }
        entry
    }

    /// Puts `value` at `key`, charging the entry it adds, if it adds one:
    /// an object is written one property at a time, and its footprint is
    /// not counted again for each. A new entry keeps the nesting known.
    fn insert(&mut self, key: String, value: JsValue) {
        let added = OBJECT_ENTRY_BYTES.saturating_add(key.capacity());
        let nesting = nested_with(*self.nesting.get_mut(), &value);
        match self.value.insert(key, value) {
            None => {
                charge(added);
                self.charged = self.charged.saturating_add(added);
                *self.nesting.get_mut() = nesting;
            }
            // The value it replaced may have been the deepest.
            Some(_) => self.forget_nesting(),
        }
    }
}

/// How deep a payload that nested `known` deep nests once `added` is in it
/// too, if that is known.
fn nested_with(known: usize, added: &JsValue) -> usize {
    match known {
        UNKNOWN_NESTING => UNKNOWN_NESTING,
        known => known.max(added.nesting().saturating_add(1)),
    }
}

/// A value's heap payload, shared by every copy of the value until one of
/// them is changed (see the module's documentation).
pub struct Shared<T: Footprint + Clone>(Arc<Tracked<T>>);

impl<T: Footprint + Clone> Shared<T> {
    /// Takes `value` into account.
    pub fn new(value: T) -> Self {
        Self(Arc::new(Tracked::new(value)))
    }

    /// How deep arrays and objects nest in this payload, if that is known.
    pub fn known_nesting(&self) -> Option<usize> {
        match self.0.nesting.load(Ordering::Relaxed) {
            UNKNOWN_NESTING => None,
            known => Some(known),
        }
    }

    /// Notes how deep arrays and objects nest in this payload, as found.
    pub fn note_nesting(&self, nesting: usize) {
        self.0.nesting.store(nesting, Ordering::Relaxed);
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

impl Shared<BTreeMap<String, JsValue>> {
    /// The value at `key`, to change in place, in this copy's own entries.
    pub fn entry_mut(&mut self, key: &str) -> Option<&mut JsValue> {
        Arc::make_mut(&mut self.0).entry_mut(key)
    }

    /// Puts `value` at `key` in this copy's own entries.
    pub fn insert(&mut self, key: String, value: JsValue) {
        Arc::make_mut(&mut self.0).insert(key, value);
    }
}

impl Shared<Vec<JsValue>> {
    /// The item at `index`, to change in place, in this copy's own items.
    /// How deep the items nest is no longer known: the item may change.
    pub fn item_mut(&mut self, index: usize) -> Option<&mut JsValue> {
        let own = Arc::make_mut(&mut self.0);
        own.forget_nesting();
        own.value.get_mut(index)
    }

    /// Appends `items`, as `push` does, to this copy's own items, and
    /// returns how many there are then. The nesting known stays known.
    pub fn push_all(&mut self, items: Vec<JsValue>) -> usize {
        let own = Arc::make_mut(&mut self.0);
        let nesting = items.iter().fold(*own.nesting.get_mut(), nested_with);
        let len = own.edit(|own| {
            own.extend(items);
            own.len()
        });
        *own.nesting.get_mut() = nesting;
        len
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

#[cfg(test)]
mod tests {
    use super::*;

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
}

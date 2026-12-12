//! Memory accounting for the heap that a script's values own.
//!
//! The interpreter has value semantics: reading a variable copies its value,
//! so what a script holds is the sum of every copy alive, not of what it
//! created. `[s, s, s]` holds three copies of `s`. Each heap payload of a value
//! (a string, a byte buffer, an array's slots, an object's entries) is
//! therefore a [`Tracked`] payload: charged to the run's [`MemoryTracker`]
//! when it is made or copied, released when it is dropped. The run fails at
//! its next step once the live total passes its limit (see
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
    if bytes > 0 {
        TRACKER.with(|slot| {
            if let Some(tracker) = slot.borrow().as_ref() {
                tracker.record(bytes);
            }
        });
    }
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

/// A value's heap payload, charged to the run's memory while it is alive.
pub struct Tracked<T: Footprint> {
    value: T,
    charged: usize,
}

impl<T: Footprint> Tracked<T> {
    /// Takes `value` into account.
    pub fn new(value: T) -> Self {
        let charged = value.footprint();
        charge(charged);
        Self { value, charged }
    }

    /// Changes the payload in place and accounts for what that changed.
    pub fn edit<R>(&mut self, change: impl FnOnce(&mut T) -> R) -> R {
        let result = change(&mut self.value);
        let now = self.value.footprint();
        if now > self.charged {
            charge(now - self.charged);
        } else {
            release(self.charged - now);
        }
        self.charged = now;
        result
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
        Self::new(self.value.clone())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tracked_payload_prints_as_its_value() {
        assert_eq!(format!("{:?}", Tracked::new(String::from("x"))), "\"x\"");
    }

    #[test]
    fn a_value_slot_takes_no_more_than_forty_bytes() {
        // Every array slot is this size: a variant that grows past it grows
        // every value a script holds.
        assert!(size_of::<JsValue>() <= 40, "{}", size_of::<JsValue>());
    }
}

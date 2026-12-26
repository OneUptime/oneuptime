//! The clock of the script that runs on this thread, for the steps that walk through values and
//! texts without its host at hand.
//!
//! What a step takes cannot be told from the values it works on: a list that holds one list many
//! times over is small, but its text takes as long as there are ways through it.

use crate::error::SandboxError;
use crate::host::HostRuntime;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

/// How many bytes are read or compared before the clock is looked at again: a fraction of a
/// millisecond.
const BYTES_PER_LOOK: usize = 128 * 1024;

/// What getting to one part of a value takes, in bytes read.
const BYTES_PER_PART: usize = 32;

thread_local! {
    static SCRIPT: RefCell<Option<Arc<HostRuntime>>> = const { RefCell::new(None) };
    static UNSEEN: Cell<usize> = const { Cell::new(0) };
}

/// Holds the steps of this thread to the time of a script while it is alive.
#[derive(Debug)]
#[must_use = "steps are only held to the script's time while the scope is alive"]
pub(super) struct ClockScope(());

/// Holds the steps of this thread to the time of the script of `host`.
pub(super) fn keep_on_this_thread(host: Arc<HostRuntime>) -> ClockScope {
    SCRIPT.with(|slot| *slot.borrow_mut() = Some(host));
    ClockScope(())
}

impl Drop for ClockScope {
    fn drop(&mut self) {
        SCRIPT.with(|slot| slot.borrow_mut().take());
    }
}

/// Counts so many parts of a value (items, properties) that a step gets to. Fails as [`read`]
/// does.
pub(super) fn walk(parts: usize) -> Result<(), SandboxError> {
    match parts.checked_sub(1) {
        Some(others) => read(others.saturating_mul(BYTES_PER_PART)),
        None => Ok(()),
    }
}

/// Counts a text of so many bytes that a step reads or compares. Fails once the script's time is
/// over; then its next step fails too, so a step that cannot fail itself may end with whatever it
/// has.
pub(super) fn read(bytes: usize) -> Result<(), SandboxError> {
    let unseen = UNSEEN
        .get()
        .saturating_add(bytes)
        .saturating_add(BYTES_PER_PART);
    if unseen < BYTES_PER_LOOK {
        UNSEEN.set(unseen);
        return Ok(());
    }
    let looked = SCRIPT.with(|slot| match slot.borrow().as_ref() {
        Some(host) => host.check_time(),
        None => Ok(()),
    });
    // Once it is over, whoever goes on is told so again at once.
    UNSEEN.set(if looked.is_ok() { 0 } else { BYTES_PER_LOOK });
    looked
}

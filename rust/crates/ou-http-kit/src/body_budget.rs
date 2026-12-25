//! What the answers to several requests may hold in memory together.

use std::sync::atomic::{AtomicUsize, Ordering};

/// How many bytes the bodies of several answers may still bring together (Node's
/// `HTTPResponseBodyBudget`). Each piece of a body is taken from it as it arrives, unpacked, and
/// none is given back.
#[derive(Debug)]
pub struct BodyBudget {
    left: AtomicUsize,
}

impl BodyBudget {
    /// A budget of `max_bytes`.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            left: AtomicUsize::new(max_bytes),
        }
    }

    /// What is left of it.
    pub fn left(&self) -> usize {
        self.left.load(Ordering::SeqCst)
    }

    /// Takes `bytes` if as many are left, and says whether they were.
    pub fn take(&self, bytes: usize) -> bool {
        self.left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(bytes)
            })
            .is_ok()
    }

    /// Takes `bytes`, or what is left.
    pub fn take_up_to(&self, bytes: usize) {
        self.left
            .update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.saturating_sub(bytes)
            });
    }
}

//! What the answers to several requests may hold in memory together.

use std::fmt::Debug;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Counts the memory that the bodies of answers take while they are read.
pub trait BodyMemory: Debug + Send + Sync {
    /// Whether `bytes` more of a body may be held. May wait until they may.
    fn hold(&self, bytes: usize) -> bool;
}

/// How many bytes the bodies of several answers may still bring together (Node's
/// `HTTPResponseBodyBudget`). Each piece of a body is taken from it as it arrives, unpacked, and
/// none is given back.
#[derive(Debug)]
pub struct BodyBudget {
    left: AtomicUsize,
    /// How many lines may still be read, if it is one of lines.
    lines_left: Option<AtomicUsize>,
    memory: Option<Arc<dyn BodyMemory>>,
}

impl BodyBudget {
    /// A budget of `max_bytes`.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            left: AtomicUsize::new(max_bytes),
            lines_left: None,
            memory: None,
        }
    }

    /// Has a body read no further than the end of its line `most_lines`. The rest of it is left
    /// unread, however long it is.
    pub(crate) fn of_lines(mut self, most_lines: usize) -> Self {
        self.lines_left = Some(AtomicUsize::new(most_lines));
        self
    }

    /// Whether the end of a body that is too long may be left unread.
    pub(crate) fn is_of_lines(&self) -> bool {
        self.lines_left.is_some()
    }

    /// Takes the lines that end in `piece`, and says where the last one that is wanted ends, if
    /// it does.
    pub(crate) fn end_of_lines(&self, piece: &[u8]) -> Option<usize> {
        let lines_left = self.lines_left.as_ref()?;
        let mut left = lines_left.load(Ordering::SeqCst);
        let last = piece.iter().position(|byte| {
            left = left.saturating_sub(usize::from(*byte == b'\n'));
            left == 0
        });
        lines_left.store(left, Ordering::SeqCst);
        last.map(|at| at + 1)
    }

    /// Has `memory` asked for each piece of a body too.
    pub fn held_in(mut self, memory: Arc<dyn BodyMemory>) -> Self {
        self.memory = Some(memory);
        self
    }

    /// What is left of it.
    pub fn left(&self) -> usize {
        self.left.load(Ordering::SeqCst)
    }

    /// Takes `bytes` if as many are left and may be held, and says whether that was so.
    pub fn take(&self, bytes: usize) -> bool {
        let is_left = self
            .left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(bytes)
            })
            .is_ok();
        is_left && self.memory.as_ref().is_none_or(|memory| memory.hold(bytes))
    }

    /// Takes `bytes`, or what is left.
    pub fn take_up_to(&self, bytes: usize) {
        self.left
            .update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.saturating_sub(bytes)
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Room for a hundred bytes.
    #[derive(Debug, Default)]
    struct Hundred(AtomicUsize);

    impl BodyMemory for Hundred {
        fn hold(&self, bytes: usize) -> bool {
            self.0.fetch_add(bytes, Ordering::SeqCst) + bytes <= 100
        }
    }

    #[test]
    fn a_piece_is_taken_only_if_it_may_be_held() {
        let budget = BodyBudget::new(1_000).held_in(Arc::new(Hundred::default()));
        assert!(budget.take(100));
        assert!(!budget.take(1));
        // More than is left is not asked for.
        let memory = Arc::new(Hundred::default());
        let budget = BodyBudget::new(10).held_in(Arc::clone(&memory) as Arc<dyn BodyMemory>);
        assert!(!budget.take(11));
        assert_eq!(memory.0.load(Ordering::SeqCst), 0);
        assert!(budget.take(10));
        assert_eq!(budget.left(), 0);
    }
}

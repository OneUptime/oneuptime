//! How much of the server's time the matches of an expression may take.
//!
//! What is counted are visits: a step of an expression that is looked at for one place in a text.
//! Where the server matches a pattern that somebody wrote, a text has so many visits, and one whose
//! matches take more is given up.

use crate::PatternError;

/// How many steps finding the matches of one text may visit: these, and so many more for each
/// byte of it. A pattern people write needs a few for each character.
const VISITS_PER_TEXT: usize = 4_000_000;
const VISITS_PER_BYTE: usize = 512;
/// What reading a text takes, where each byte is read about once: so many visits, and one more for
/// each so many bytes.
const VISITS_TO_READ: usize = 16;
const BYTES_PER_VISIT: usize = 8;
/// How many visits `regex-automata` may take, at most, before anything is looked at: nothing stops
/// it on its way through a text. This is about a quarter of a second, and what an expression of
/// some hundred steps takes at most for a text of some hundred kilobytes.
const VISITS_IN_ONE_GO: usize = 64_000_000;

/// What the matches that are looked for may still take.
pub(crate) struct Visits {
    left: usize,
    /// How many `regex-automata` may still take in one go.
    in_one_go: usize,
}

impl Visits {
    /// Those of the server's own expressions, which have no limit.
    pub(crate) fn of_the_server() -> Self {
        Self {
            left: usize::MAX,
            in_one_go: usize::MAX,
        }
    }

    /// Those that the matches of a pattern somebody wrote may take in `text`.
    pub(crate) fn of_text(text: &str) -> Self {
        Self {
            left: VISITS_PER_TEXT.saturating_add(text.len().saturating_mul(VISITS_PER_BYTE)),
            in_one_go: VISITS_IN_ONE_GO,
        }
    }

    /// Whether `regex-automata` may go through so many bytes with an expression of so many steps.
    pub(crate) fn in_one_go(&mut self, steps: usize, bytes: usize) -> bool {
        let most = steps.max(1).saturating_mul(bytes);
        let left = self.in_one_go.checked_sub(most);
        self.in_one_go = left.unwrap_or(self.in_one_go);
        left.is_some()
    }

    /// Takes those of reading so many bytes.
    pub(crate) fn spend_on_reading(&mut self, bytes: usize) -> Result<(), PatternError> {
        self.spend(VISITS_TO_READ + bytes / BYTES_PER_VISIT)
    }

    /// Takes so many of the visits that are left.
    pub(crate) fn spend(&mut self, visited: usize) -> Result<(), PatternError> {
        let left = self.left.checked_sub(visited);
        self.left = left.ok_or(PatternError::TooMuchWork)?;
        Ok(())
    }
}

//! How much of the server's time the matches of an expression may take.
//!
//! What is counted are visits: a step of an expression that is looked at for one place in a text.
//! A script may visit steps until its time is over, which is looked at again and again. Where the
//! server matches a pattern that somebody wrote, a text has so many visits, and one whose matches
//! take more is given up.

use crate::error::SandboxError;
use crate::host::HostRuntime;

/// How many steps finding the matches of one text may visit: these, and so many more for each
/// byte of it. A pattern people write needs a few for each character.
const VISITS_PER_TEXT: usize = 4_000_000;
const VISITS_PER_BYTE: usize = 512;
/// What reading a text takes, where each byte is read about once: so many visits, and one more for
/// each so many bytes.
const VISITS_TO_READ: usize = 16;
const BYTES_PER_VISIT: usize = 8;
/// How many steps are visited before the time of a script is looked at again.
const VISITS_PER_LOOK_AT_TIME: usize = 100_000;
/// How many visits `regex-automata` may take, at most, before anything is looked at: nothing stops
/// it on its way through a text. This is about a quarter of a second, and what an expression of
/// some hundred steps takes at most for a text of some hundred kilobytes.
const VISITS_IN_ONE_GO: usize = 64_000_000;

/// What the matches that are looked for may still take.
pub(super) struct Visits<'h> {
    left: usize,
    /// How many `regex-automata` may still take in one go.
    in_one_go: usize,
    /// The script whose time they take.
    host: Option<&'h HostRuntime>,
    /// How many there were since the script's time was looked at.
    unseen: usize,
}

impl<'h> Visits<'h> {
    /// Those of a script, of which only the time counts. Without one there is no limit: that is
    /// for the server's own expressions.
    pub(super) fn of_script(host: Option<&'h HostRuntime>) -> Self {
        Self {
            left: usize::MAX,
            in_one_go: host.map_or(usize::MAX, |_| VISITS_IN_ONE_GO),
            host,
            unseen: 0,
        }
    }

    /// Those that the matches of a pattern somebody wrote may take in `text`.
    pub(super) fn of_text(text: &str) -> Self {
        Self {
            left: VISITS_PER_TEXT.saturating_add(text.len().saturating_mul(VISITS_PER_BYTE)),
            in_one_go: VISITS_IN_ONE_GO,
            host: None,
            unseen: 0,
        }
    }

    /// Whether `regex-automata` may go through so many bytes with an expression of so many steps.
    pub(super) fn in_one_go(&mut self, steps: usize, bytes: usize) -> Result<bool, SandboxError> {
        let most = steps.max(1).saturating_mul(bytes);
        if let (Some(host), true) = (self.host, most > self.in_one_go) {
            host.check_budget(1)?;
            self.in_one_go = VISITS_IN_ONE_GO;
        }
        let left = self.in_one_go.checked_sub(most);
        self.in_one_go = left.unwrap_or(self.in_one_go);
        Ok(left.is_some())
    }

    /// Whether they are a script's.
    pub(super) fn are_of_a_script(&self) -> bool {
        self.host.is_some()
    }

    /// Takes those of reading so many bytes.
    pub(super) fn spend_on_reading(&mut self, bytes: usize) -> Result<(), SandboxError> {
        self.spend(VISITS_TO_READ + bytes / BYTES_PER_VISIT)
    }

    /// Takes so many of the visits that are left.
    pub(super) fn spend(&mut self, visited: usize) -> Result<(), SandboxError> {
        self.left = self.left.checked_sub(visited).ok_or_else(too_long)?;
        self.unseen += visited;
        if self.unseen >= VISITS_PER_LOOK_AT_TIME {
            self.unseen = 0;
            if let Some(host) = self.host {
                host.check_budget(1)?;
            }
        }
        Ok(())
    }
}

/// The matches of an expression take longer than they may.
pub(super) fn too_long() -> SandboxError {
    SandboxError::RuntimeError(
        "RangeError: Regular expression execution step limit exceeded".to_string(),
    )
}

//! How many files and connections this process may have open at once (#17245).
//!
//! To the system each connection is an open file. Docker and Kubernetes start a program with a
//! limit of 1,024 of them on most hosts, and let it raise that limit itself, up to one that is
//! hundreds of times higher. Node.js does so as it starts; a Rust program has to ask. One that
//! did not would accept nobody any more, its health check's connection included, as soon as a
//! thousand connections are open: each open dashboard tab holds one.

use std::sync::OnceLock;

/// With fewer than this, many people and agents at once can use them up.
const FEW: u64 = 65_536;

/// The most to ask for on a system that names no highest limit, as macOS does.
#[cfg(unix)]
const MOST_TO_ASK_FOR: u64 = 1 << 20;

/// What [`raise_limit`] found and made of it.
static LIMIT: OnceLock<OpenFilesLimit> = OnceLock::new();

/// How many files and connections a process may have open at once. `None` is no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenFilesLimit {
    /// What the process was started with.
    pub started_with: Option<u64>,
    /// What it has since [`raise_limit`].
    pub now: Option<u64>,
}

/// Raises this process's limit to the highest the system lets it have, before it opens
/// anything. Nothing on Windows, which has no such limit. The programs it starts have the
/// higher limit too, as those of a Node.js server do.
pub fn raise_limit() -> Option<OpenFilesLimit> {
    #[cfg(unix)]
    {
        Some(*LIMIT.get_or_init(raised))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Logs that this process may have only few files and connections open, if so. For a program
/// that called [`raise_limit`], once its logs are set up: [`crate::init_tracing_on`] and its
/// likes do it.
pub fn warn_if_few() {
    let Some(limit) = LIMIT.get() else {
        return;
    };
    if let Some(now) = limit.now.filter(|now| *now < FEW) {
        tracing::warn!(
            limit = now,
            started_with = limit.started_with,
            "this process may have only {now} files and connections open at once, and accepts \
             no more connections once they are used up. Raise the hard limit of open files \
             (nofile) it is started with"
        );
    }
}

/// Asks the system for the highest limit it gives this process.
#[cfg(unix)]
fn raised() -> OpenFilesLimit {
    use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};

    let limit = getrlimit(Resource::Nofile);
    let ask_for = |files: u64| {
        setrlimit(
            Resource::Nofile,
            Rlimit {
                current: Some(files),
                maximum: limit.maximum,
            },
        )
        .is_ok()
    };
    if let (Some(started_with), highest) = (limit.current, limit.maximum) {
        highest_given(started_with, highest, ask_for);
    }
    OpenFilesLimit {
        started_with: limit.current,
        now: getrlimit(Resource::Nofile).current,
    }
}

/// Asks for `highest`; where the system names none, for ever less than [`MOST_TO_ASK_FOR`]
/// until it agrees, and for nothing that is not more than `started_with`.
#[cfg(unix)]
fn highest_given(started_with: u64, highest: Option<u64>, ask_for: impl Fn(u64) -> bool) {
    let mut files = highest.unwrap_or(MOST_TO_ASK_FOR);
    while files > started_with && !ask_for(files) {
        files /= 2;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn asked(started_with: u64, highest: Option<u64>, most: u64) -> Vec<u64> {
        let asked = RefCell::new(Vec::new());
        highest_given(started_with, highest, |files| {
            asked.borrow_mut().push(files);
            files <= most
        });
        asked.into_inner()
    }

    #[test]
    fn the_highest_limit_is_asked_for_once() {
        assert_eq!(asked(1024, Some(524_288), 524_288), [524_288]);
        // It already has it.
        assert_eq!(asked(4096, Some(4096), 4096), Vec::<u64>::new());
    }

    /// macOS names no highest limit, and refuses more than one of its own.
    #[test]
    fn a_system_that_names_no_highest_limit_is_asked_for_ever_less() {
        assert_eq!(
            asked(256, None, 245_760),
            [1_048_576, 524_288, 262_144, 131_072]
        );
        // One that agrees to nothing leaves the process with what it had.
        assert_eq!(asked(1 << 19, None, 0), [1_048_576]);
    }
}

//! The daily update check (Node's `Workers/Jobs/InstanceUpdate`), and the
//! answer the server builds from it (`GET /global-config/update-status`).
//!
//! Once a day a self-hosted installation asks GitHub two public questions -
//! which OneUptime release is the newest of the channel it follows, and
//! which security advisories OneUptime published for OneUptime/oneuptime -
//! and keeps the answers on `GlobalConfig`. While a newer release is out it
//! also reads the releases above the version it runs, for the breaking
//! changes their notes list. Whether an update is out, or an advisory
//! affects the running version, is worked out here from what is stored
//! ([`advisory::build_update_status`]), so no browser ever calls GitHub and
//! nothing about the installation is sent. The owners are emailed once about
//! each advisory that affects the version ([`job`]).
//!
//! - [`version`]: versions and the ranges advisories write (Node's
//!   `VersionUtil` and `VersionRange`);
//! - [`advisory`]: advisories as kept, which affect a version, what to
//!   upgrade to, and the update status (`SecurityAdvisory`,
//!   `SecurityAdvisoryMatcher`, `UpdateStatus`);
//! - [`releases`]: the release channel, the releases above the running one
//!   and the breaking changes their notes list (`ReleaseChannel`,
//!   `NewerReleases`, `ReleaseNotes`, `UpdateCheckFailure`);
//! - [`github`]: the questions asked of GitHub (`GitHubUpdateCheck`);
//! - [`job`]: the job and the owners' email (`CheckForNewVersion`,
//!   `SecurityAdvisoryNotification`, `SecurityAdvisoryEmail`).

pub mod advisory;
pub mod github;
pub mod health;
pub mod job;
pub mod releases;
pub mod version;

pub use advisory::{build_update_status, StoredUpdateCheck, UpdateStatus, UpdateStatusInput};
pub use health::HealthUpdates;
pub use job::{check_for_updates, UpdateCheckSettings, UPDATE_CHECK_JOB_NAME};
pub use releases::ReleaseChannel;

use std::cmp::Ordering;

/// Sorts `items` in place, stably, by `compare`, as JavaScript's
/// `Array.prototype.sort` orders them, never panicking on a comparison that
/// is not a total order (two spellings of one pre-release number are
/// "after" each other in Node's comparison).
pub(crate) fn stable_sort_by<T>(items: &mut [T], mut compare: impl FnMut(&T, &T) -> Ordering) {
    for index in 1..items.len() {
        let mut at = index;
        while at > 0 && compare(&items[at - 1], &items[at]) == Ordering::Greater {
            items.swap(at - 1, at);
            at -= 1;
        }
    }
}

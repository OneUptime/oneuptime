//! What an on-call run's pages tell beyond their own rows: the feed entries of the incident,
//! alert or episode a run pages about, the channels each step's page went out by, and the run's
//! live chat message - Node's hooks of `OnCallDutyPolicyExecutionLogTimelineService` and
//! `UserOnCallLogTimelineService`, with the words of `OnCallFeedText` and the channels of
//! `OnCallPageChannel`.
//!
//! - [`channels`]: how a page reaches somebody, and how they answer it.
//! - [`text`]: the sentences of the feed.
//! - [`effects`]: what writing a step or a notification does, for the tables' hooks and for the
//!   paging engine's own statements alike.
//! - `own_entry`: keeps what became of a page's notifications behind the entry of the page.
//! - [`run_text`]: the sentences of a run's own start and ending.
//! - [`runs`]: what writing a run does - its start, or its wait, and how it ended.

pub mod channels;
pub mod effects;
pub(crate) mod own_entry;
pub mod run_text;
pub mod runs;
pub mod text;

pub use effects::{PagingFeed, PagingFeedDeps};
pub use runs::RunFeedNews;

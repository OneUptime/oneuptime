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

pub mod channels;
pub mod effects;
pub mod text;

pub use effects::{PagingFeed, PagingFeedDeps};

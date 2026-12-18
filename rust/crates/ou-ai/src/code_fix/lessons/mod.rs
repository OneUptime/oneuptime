//! What OneUptime remembers of a repository (Node's `CodeRepositoryLesson`,
//! `CodeRepositoryLessonExtractor`, `CodeRepositoryLessonStore` and the repository half of
//! `CodeAgentMemoryContextBuilder`, #13190, #13191):
//!
//! - [`model`]: a lesson - its source and category, sanitized and redacted, fingerprinted,
//!   confidence that decays with time, reinforcement, file patterns and ranking.
//! - [`extractor`]: the lessons a merged or closed pull request of OneUptime AI's teaches: the
//!   edits people pushed after its last commit, and their review comments.
//! - [`store`]: where they are kept, in the cache OneUptime's servers share.
//! - [`brief`]: what a coding agent is told of them (`memoryBrief`).

pub mod brief;
pub mod extractor;
pub mod model;
pub mod store;

#[cfg(test)]
mod tests;

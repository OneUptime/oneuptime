//! What OneUptime remembers of a repository (Node's `CodeRepositoryLesson`,
//! `CodeRepositoryLessonExtractor`, `CodeRepositoryLessonStore` and
//! `CodeAgentMemoryContextBuilder`, #13190, #13191):
//!
//! - [`model`]: a lesson - its source and category, sanitized and redacted, fingerprinted,
//!   confidence that decays with time, reinforcement, file patterns and ranking.
//! - [`extractor`]: the lessons a merged or closed pull request of OneUptime AI's teaches: the
//!   edits people pushed after its last commit, and their review comments.
//! - [`store`]: where they are kept, in the cache OneUptime's servers share.
//! - [`capture`]: the lessons of a pull request of OneUptime AI's once merged or closed, read
//!   from its host - failing closed on anything not every reader of the repository may see.
//! - [`brief`]: what a coding agent is told of them, of the repository's past fixes in
//!   production and of its services' team notes and recurring failures (`memoryBrief`), read as
//!   what every reader of the project may see.

pub mod brief;
pub mod capture;
pub mod extractor;
pub mod model;
pub mod store;

#[cfg(test)]
mod tests;

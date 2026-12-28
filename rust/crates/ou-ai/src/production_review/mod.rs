//! Production reviews of pull requests (Node's `Utils/CodeRepository/ProductionReview`): a pull
//! request's change read against what production does with its code, and said on the pull
//! request and on its page in Code.
//!
//! The parts: what a pull request changes, in the terms production can be asked about
//! ([`diff`]); how much a review reads ([`limits`]); what of production a review may read - the
//! services its repository serves, the ones a change
//! touches, and the RUM applications the repository is the front end of ([`scope`]); and what
//! production does with the repository's code, read once for all of its pull requests
//! ([`repository_profile`]), and what production says about the code a pull request changes
//! ([`findings`]); what a review task names and keeps ([`task_context`]), and the queue of the
//! reviews waiting to be done ([`queue`]); where a review reads its pull request and keeps its
//! comment ([`host`]); OneUptime AI's read of what to watch ([`ai`]); and the comment and check
//! run a review is said in ([`composer`]), with its Sensitive data section's shapes
//! ([`sensitive_report`]); how GitLab's, Forgejo's and Gitea's pull requests are found to review
//! ([`poller`]), a GitHub one reviewed on its own ([`github_trigger`]), and one asked for in
//! Code ([`ask`]); the review itself, done ([`runner`]), with what it reads of the data a change
//! touches - the watched tables it changes and the sensitive data it writes, with OneUptime AI's
//! read of it ([`runner::DataReads`], which `ou_domain_platform::production_review::data_reads`
//! implements); and a stored review as its reader may read it ([`read_filter`]).
//!
//! A review is asked for on the [`queue`]: by a GitHub pull request that opened or changed
//! (`crate::code_webhooks::github`, as [`github_trigger`] decides) and GitLab's, Forgejo's and
//! Gitea's (their webhooks, and the poll of `AIAgent:FindPullRequestsToReviewInProduction`), by
//! `@oneuptime production review` on any of them, and in Code (`review-pull-request` and
//! `review-again`). `AIAgent:ReviewPullRequestsInProduction` begins the reviews that are due,
//! which go on behind it; the server composes both jobs (`ou_app::production_reviews`).

pub mod ai;
pub mod ask;
mod at_work;
pub mod composer;
pub mod diff;
pub mod findings;
pub mod github_trigger;
pub mod host;
pub mod limits;
pub mod poller;
pub mod queue;
pub mod read_filter;
pub mod report;
pub mod repository_profile;
pub mod runner;
pub mod scope;
pub mod sensitive_report;
pub mod task_context;

#[cfg(test)]
mod test_fixtures;

//! Production reviews of pull requests (Node's `Utils/CodeRepository/ProductionReview`): a pull
//! request's change read against what production does with its code, and said on the pull
//! request and on its page in Code.
//!
//! Ported so far, ahead of the reviews themselves: what a pull request changes, in the terms
//! production can be asked about ([`diff`]); how much a review reads ([`limits`]); what of
//! production a review may read - the services its repository serves, the ones a change
//! touches, and the RUM applications the repository is the front end of ([`scope`]); and what
//! production does with the repository's code, read once for all of its pull requests
//! ([`repository_profile`]), and what production says about the code a pull request changes
//! ([`findings`]); what a review task names and keeps ([`task_context`]), and the queue of the
//! reviews waiting to be done ([`queue`]); where a review reads its pull request and keeps its
//! comment ([`host`]); OneUptime AI's read of what to watch ([`ai`]); and the comment and check
//! run a review is said in ([`composer`]), with its Sensitive data section's shapes
//! ([`sensitive_report`]). This server does not review a pull request yet:
//! `review-pull-request` and `review-again` answer that it does not, and the
//! `AIAgent:*PullRequestsInProduction` jobs are not run (#14464).

pub mod ai;
pub mod ask;
pub mod composer;
pub mod diff;
pub mod findings;
pub mod github_trigger;
pub mod host;
pub mod limits;
pub mod poller;
pub mod queue;
pub mod report;
pub mod repository_profile;
pub mod scope;
pub mod sensitive_report;
pub mod task_context;

#[cfg(test)]
mod test_fixtures;

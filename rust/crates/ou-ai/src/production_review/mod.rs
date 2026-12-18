//! Production reviews of pull requests (Node's `Utils/CodeRepository/ProductionReview`): a pull
//! request's change read against what production does with its code, and said on the pull
//! request and on its page in Code.
//!
//! Ported so far, ahead of the reviews themselves: what a pull request changes, in the terms
//! production can be asked about ([`diff`]), and how much a review reads ([`limits`]). This
//! server does not review a pull request yet: `review-pull-request`, `review-again` and the
//! `AIAgent:*PullRequestsInProduction` jobs say so (#14464).

pub mod diff;
pub mod limits;

//! Production reviews of pull requests (Node's `Utils/CodeRepository/ProductionReview`): a pull
//! request's change read against what production does with its code, and said on the pull
//! request and on its page in Code.
//!
//! Ported so far, ahead of the reviews themselves: what a pull request changes, in the terms
//! production can be asked about ([`diff`]); how much a review reads ([`limits`]); and what of
//! production a review may read - the services its repository serves, the ones a change
//! touches, and the RUM applications the repository is the front end of ([`scope`]). This
//! server does not review a pull request yet: `review-pull-request` and `review-again` answer
//! that it does not, and the `AIAgent:*PullRequestsInProduction` jobs are not run (#14464).

pub mod ask;
pub mod diff;
pub mod limits;
pub mod scope;

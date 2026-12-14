//! The types of Node's `Types/AI` that only code tasks read: whether a failure is worth trying
//! again ([`transient_ai_failure`]), and how a turn is tried again by itself
//! ([`code_task_retry`]).

pub mod code_task_retry;
pub mod transient_ai_failure;

pub use code_task_retry::{
    CodeTaskRetry, CodeTaskRetryFacts, CodeTaskRetryJson, CODE_TASK_MAX_ATTEMPTS,
    CODE_TASK_RETRY_DELAYS_IN_MINUTES,
};
pub use transient_ai_failure::{TransientAIFailure, TransientAIFailureKind, MAX_FAILURE_TEXT_READ};

//! What OneUptime AI is told about a project's exceptions, and how its answers are read (Node's
//! `Utils/AI/TelemetryAi`): the pure half of the AI buttons of an exception's page. The routes
//! read the exceptions as the person asking and call the project's provider through
//! [`crate::ProjectLlm`] (`ou-analytics-api`'s `telemetry_exception_ai`).
//!
//! - [`digest`]: what is new or came back among a project's exceptions in the last day
//!   (`ExceptionDigestPrompt`, `ExceptionAIDigest`).
//! - [`duplicate_check`]: whether an exception's similar exceptions are the same bug
//!   (`ExceptionDuplicateCheckPrompt`).
//! - [`explanation`]: what happened, why, and what to change, from the exception and what
//!   OneUptime holds about it (`ExceptionExplanationPrompt`, `ExceptionAIExplanation`).
//! - [`lanes`]: the telemetry products whose own AI section works on the problems found in them
//!   (`Types/AI/TelemetryAi`), which the Code routes' `/telemetry-ai/*` read.
//! - [`text`]: the exception's values as a prompt and a page may hold them
//!   (`ExceptionSanitizer.sanitizeExceptionMessage`, `boundedSimilarText`), and the JSON object
//!   in a model's answer (`extractJsonObject`).

pub mod digest;
pub mod duplicate_check;
pub mod explanation;
pub mod lanes;
pub mod text;

pub use duplicate_check::{
    build_exception_duplicate_check_prompt, parse_exception_duplicate_check_response,
    read_duplicate_verdicts, DuplicateCheckException, DuplicateVerdict, DuplicateVerdictKind,
    EXCEPTION_DUPLICATE_CHECK_FEATURE, EXCEPTION_DUPLICATE_CHECK_SYSTEM_PROMPT,
};
pub use text::{
    bounded_similar_text, bounded_text, extract_json_object, sanitize_exception_message,
    sanitize_stack_trace, similar_message_text, MAX_DUPLICATE_REASON_LENGTH,
    MAX_SIMILAR_EXCEPTIONS, MAX_SIMILAR_MESSAGE_LENGTH, MAX_SIMILAR_TYPE_LENGTH,
};

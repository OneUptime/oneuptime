//! Whether a merged AI fix did, in production, what it was opened for (Node's
//! `Utils/AI/CodeFix/FixProduction*`), one module per Node file:
//!
//! - [`check`]: what a merged fix is watched for, and how far it is (`Types/AI/FixProductionCheck`,
//!   `Types/AI/FixProductionStatus`).
//! - [`picker`]: which check a fix is watched with when it merges (`FixProductionCheckPicker`).
//! - [`verdict`]: the pure decisions, every threshold pinned by tests (`FixProductionVerdict`).
//! - [`performance_verdict`]: the Performance check's decisions (`PerformanceFixVerdict`).
//! - [`telemetry`]: what the checks read of a service's telemetry (`FixProductionTelemetry`).
//! - [`side_effect_guard`]: a fix that broke something else is not verified
//!   (`FixProductionSideEffectGuard`).
//! - [`verifier`]: the checks themselves, run by `AIAgent:VerifyFixesInProduction`
//!   (`FixProductionVerifier`).

pub mod check;
pub mod performance_verdict;
pub mod picker;
pub mod side_effect_guard;
pub mod telemetry;
pub mod verdict;
pub mod verifier;

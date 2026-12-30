//! Whether a merged AI fix did, in production, what it was opened for (Node's
//! `Utils/AI/CodeFix/FixProduction*`), one module per Node file:
//!
//! - [`check`]: what a merged fix is watched for, and how far it is (`Types/AI/FixProductionCheck`,
//!   `Types/AI/FixProductionStatus`).
//! - [`picker`]: which check a fix is watched with when it merges (`FixProductionCheckPicker`).
//! - [`verdict`]: the pure decisions, every threshold pinned by tests (`FixProductionVerdict`).
//! - [`performance_verdict`]: the Performance check's decisions (`PerformanceFixVerdict`).
//! - [`recurrence_verdict`]: the Recurrence check's decisions (`RecurrenceFixVerdict`).
//! - [`profile_verdict`]: the Profile check's decisions (`ProfileFixVerdict`).
//! - [`log_verdict`]: the LogPattern check's decisions (`LogFixVerdict`).
//! - [`metric_verdict`]: the MetricHealth check's decisions (`MetricFixVerdict`).
//! - [`cost_verdict`]: the CostOptimization check's decisions (`CostOptimizationFixVerdict`).
//! - [`rum_ux_verdict`]: the RumUx check's decisions (`RumUxFixVerdict`).
//! - [`llm_quality_verdict`]: the LlmQuality check's decisions (`LlmQualityFixVerdict`).
//! - [`telemetry_leak_verdict`]: the TelemetryLeak check's decisions (`TelemetryLeakFixVerdict`).
//! - [`store_configuration_verdict`]: the StoreConfiguration check's decisions
//!   (`StoreConfigurationFixVerdict`).
//! - [`data_security_target`]: the Data Security issues a code task or linked pull request fixes
//!   (`DataSecurityFixTarget`).
//! - [`follow_up`]: what follows a verdict, decided: the comment on the pull request and
//!   whether a second round starts on its own (`FixRegressionFollowUp`).
//! - [`feed`]: what a decided check says on an incident's or an alert's feed
//!   (`FixProductionFeed`).
//! - [`telemetry`]: what the checks read of a service's telemetry (`FixProductionTelemetry`).
//! - [`telemetry_verdict`]: the Telemetry check's decisions (`TelemetryFixVerdict`).
//! - [`side_effect_guard`]: a fix that broke something else is not verified
//!   (`FixProductionSideEffectGuard`).
//! - [`verifier`]: the checks themselves, run by `AIAgent:VerifyFixesInProduction`
//!   (`FixProductionVerifier`).

pub mod check;
pub mod cost_verdict;
pub mod data_security_target;
pub mod feed;
pub mod follow_up;
pub mod llm_quality_verdict;
pub mod log_verdict;
pub mod metric_verdict;
pub mod performance_verdict;
pub mod picker;
pub mod profile_verdict;
pub mod recurrence_verdict;
pub mod rum_ux_verdict;
pub mod side_effect_guard;
pub mod store_configuration_verdict;
pub mod telemetry;
pub mod telemetry_leak_verdict;
pub mod telemetry_verdict;
pub mod verdict;
pub mod verifier;

//! What a merged fix is watched for in production, and how far it is (Node's
//! `Types/AI/FixProductionCheck` and `Types/AI/FixProductionStatus`). Both are stored on
//! `AIAgentTaskPullRequest` (`productionCheck`, `productionStatus`): wire contracts, never
//! renamed.

use ou_code_host::task_type::CodeFixTaskType;

/// Whether a merged fix did, in production, what it was opened for (`FixProductionStatus`).
/// Merging is not fixing: a fix counts once a recorded deploy that contains its commit has run
/// long enough to show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixProductionStatus {
    /// Merged; no recorded deploy of the fix's service contains its commit yet.
    AwaitingDeploy,
    /// A deploy that contains the fix runs; OneUptime waits long enough to tell.
    Watching,
    /// Production shows the fix worked.
    Verified,
    /// Production shows it did not.
    Regressed,
    /// It cannot be told.
    Unverifiable,
}

impl FixProductionStatus {
    /// Every status, in Node's order.
    pub const ALL: [Self; 5] = [
        Self::AwaitingDeploy,
        Self::Watching,
        Self::Verified,
        Self::Regressed,
        Self::Unverifiable,
    ];

    /// Its value on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AwaitingDeploy => "AwaitingDeploy",
            Self::Watching => "Watching",
            Self::Verified => "Verified",
            Self::Regressed => "Regressed",
            Self::Unverifiable => "Unverifiable",
        }
    }

    /// A stored value as a status; anything this server does not know is none
    /// (`FixProductionStatusHelper.fromDatabaseValue`).
    pub fn from_database_value(value: Option<&str>) -> Option<Self> {
        let value = value?;
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == value)
    }

    /// A status no later check changes (`isFinal`).
    pub fn is_final(self) -> bool {
        matches!(self, Self::Verified | Self::Regressed | Self::Unverifiable)
    }
}

/// What production is watched for once a fix merges, by the recipe that opened it
/// (`FixProductionCheck`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixProductionCheck {
    /// An exception's fix, a failing operation's, or missing stack traces': the failure stops,
    /// or stack traces arrive, in the deployed fix.
    Exception,
    /// A slow operation gets faster.
    Performance,
    /// The monitor that raised an incident or an alert stops raising them.
    Recurrence,
    /// The spans, attributes and log fields a telemetry improvement adds arrive.
    Telemetry,
    /// A service's new version writes no more of a Data Security issue's data.
    TelemetryLeak,
    /// A store's configuration, read again, passes its Data Security issue's check.
    StoreConfiguration,
    /// A function's own-code share of its service's profile drops.
    Profile,
    /// An error or noisy log pattern subsides, or missing logging arrives.
    LogPattern,
    /// A metric problem is gone.
    MetricHealth,
    /// A frontend UX regression recovers.
    RumUx,
    /// A right-sizing saves without hurting reliability.
    CostOptimization,
    /// An AI app's LLM calls answer better, loop less or cost less.
    LlmQuality,
}

impl FixProductionCheck {
    /// Every check, in Node's order.
    pub const ALL: [Self; 12] = [
        Self::Exception,
        Self::Performance,
        Self::Recurrence,
        Self::Telemetry,
        Self::TelemetryLeak,
        Self::StoreConfiguration,
        Self::Profile,
        Self::LogPattern,
        Self::MetricHealth,
        Self::RumUx,
        Self::CostOptimization,
        Self::LlmQuality,
    ];

    /// Its value on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exception => "Exception",
            Self::Performance => "Performance",
            Self::Recurrence => "Recurrence",
            Self::Telemetry => "Telemetry",
            Self::TelemetryLeak => "TelemetryLeak",
            Self::StoreConfiguration => "StoreConfiguration",
            Self::Profile => "Profile",
            Self::LogPattern => "LogPattern",
            Self::MetricHealth => "MetricHealth",
            Self::RumUx => "RumUx",
            Self::CostOptimization => "CostOptimization",
            Self::LlmQuality => "LlmQuality",
        }
    }

    /// A check by its value on the wire, or none for one this server does not know.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|check| check.as_str() == value)
    }

    /// A stored value as a check (`FixProductionCheckHelper.fromDatabaseValue`): none is an
    /// exception's - the only kind watched before the column existed - and one this server does
    /// not know is none.
    pub fn from_database_value(value: Option<&str>) -> Option<Self> {
        match value.filter(|value| !value.is_empty()) {
            None => Some(Self::Exception),
            Some(value) => Self::parse(value),
        }
    }

    /// The check a merged fix of this recipe is watched with, or none (`forTaskType`). A
    /// request in Code is told apart by what its task names
    /// ([`super::picker::FixProductionCheckPicker`]).
    pub fn for_task_type(task_type: CodeFixTaskType) -> Option<Self> {
        match task_type {
            CodeFixTaskType::FixException => Some(Self::Exception),
            CodeFixTaskType::FixPerformance => Some(Self::Performance),
            CodeFixTaskType::FixFromIncident => Some(Self::Recurrence),
            CodeFixTaskType::ImproveInstrumentation
            | CodeFixTaskType::ImproveLogging
            | CodeFixTaskType::ImproveTracing => Some(Self::Telemetry),
            CodeFixTaskType::FixInfrastructureCode => Some(Self::StoreConfiguration),
            CodeFixTaskType::FixSensitiveDataInTelemetry => Some(Self::TelemetryLeak),
            CodeFixTaskType::FixRumUx => Some(Self::RumUx),
            CodeFixTaskType::FixCostOptimization => Some(Self::CostOptimization),
            CodeFixTaskType::FixLlmQuality => Some(Self::LlmQuality),
            CodeFixTaskType::WriteRegressionTest
            | CodeFixTaskType::ImproveExceptionHandling
            | CodeFixTaskType::GitHubIssueFix
            | CodeFixTaskType::GitHubPullRequestRevision
            | CodeFixTaskType::GitHubPullRequestReview
            | CodeFixTaskType::GitHubPullRequestProductionReview
            | CodeFixTaskType::CodeRequest => None,
        }
    }

    /// The check a merged pull request opened for an AI insight of this type is watched with,
    /// or none (`forInsightType`).
    pub fn for_insight_type(insight_type: &str) -> Option<Self> {
        match insight_type {
            "ProfileHotspot" => Some(Self::Profile),
            "TraceLatencyRegression" | "TraceSlowOperation" => Some(Self::Performance),
            "TraceFailingOperation"
            | "NewException"
            | "ExceptionSpike"
            | "ExceptionMissingStackTrace" => Some(Self::Exception),
            "TraceMissingTracing" => Some(Self::Telemetry),
            "LogErrorPattern" | "LogNoisyPattern" | "LogMissingLogging" | "ErrorLogSpike" => {
                Some(Self::LogPattern)
            }
            "MetricHighCardinality"
            | "MetricHistogramBuckets"
            | "MetricMissingMetrics"
            | "MetricMissingRequestMetrics"
            | "MetricDrift" => Some(Self::MetricHealth),
            "LlmBadAnswerSpike" | "LlmToolLoop" | "LlmCostRegression" => Some(Self::LlmQuality),
            "RumFrustrationSpike" | "RumWebVitalsRegression" | "ProductFunnelDrop" => {
                Some(Self::RumUx)
            }
            _ => None,
        }
    }

    /// A check of a Data Security fix: its issue is resolved by it (`isDataSecurityCheck`).
    pub fn is_data_security_check(self) -> bool {
        matches!(self, Self::TelemetryLeak | Self::StoreConfiguration)
    }

    /// Whether this server checks fixes of this kind in production
    /// ([`super::verifier::FixProductionVerifier`]): an exception's fix, a failing operation's
    /// and missing stack traces', a slow operation's, an incident's or an alert's root
    /// cause's, a slow function's in a profile, a telemetry improvement's, a log problem's, a
    /// metric problem's, a right-sizing's and a frontend UX problem's. The other checks are not
    /// ported yet: a fix of theirs is not watched when it merges, and one Node watched is left as
    /// it is, never decided here.
    pub fn is_checked_here(self) -> bool {
        matches!(
            self,
            Self::Exception
                | Self::Performance
                | Self::Recurrence
                | Self::Profile
                | Self::Telemetry
                | Self::LogPattern
                | Self::MetricHealth
                | Self::CostOptimization
                | Self::RumUx
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_and_check_reads_back_from_its_wire_value() {
        for status in FixProductionStatus::ALL {
            assert_eq!(
                FixProductionStatus::from_database_value(Some(status.as_str())),
                Some(status)
            );
        }
        assert_eq!(FixProductionStatus::from_database_value(Some("Done")), None);
        assert_eq!(FixProductionStatus::from_database_value(None), None);
        for check in FixProductionCheck::ALL {
            assert_eq!(
                FixProductionCheck::from_database_value(Some(check.as_str())),
                Some(check)
            );
        }
    }

    #[test]
    fn a_row_watched_before_checks_were_kept_is_an_exceptions_fix_and_a_newer_one_is_none() {
        assert_eq!(
            FixProductionCheck::from_database_value(None),
            Some(FixProductionCheck::Exception)
        );
        assert_eq!(
            FixProductionCheck::from_database_value(Some("")),
            Some(FixProductionCheck::Exception)
        );
        assert_eq!(
            FixProductionCheck::from_database_value(Some("SomethingNewer")),
            None
        );
    }

    #[test]
    fn only_the_final_statuses_are_final() {
        let finals: Vec<FixProductionStatus> = FixProductionStatus::ALL
            .into_iter()
            .filter(|status| status.is_final())
            .collect();
        assert_eq!(
            finals,
            [
                FixProductionStatus::Verified,
                FixProductionStatus::Regressed,
                FixProductionStatus::Unverifiable
            ]
        );
    }

    #[test]
    fn a_recipe_picks_its_check_and_one_production_cannot_show_picks_none() {
        let cases = [
            (
                CodeFixTaskType::FixException,
                Some(FixProductionCheck::Exception),
            ),
            (
                CodeFixTaskType::FixPerformance,
                Some(FixProductionCheck::Performance),
            ),
            (
                CodeFixTaskType::FixFromIncident,
                Some(FixProductionCheck::Recurrence),
            ),
            (
                CodeFixTaskType::ImproveInstrumentation,
                Some(FixProductionCheck::Telemetry),
            ),
            (
                CodeFixTaskType::ImproveLogging,
                Some(FixProductionCheck::Telemetry),
            ),
            (
                CodeFixTaskType::ImproveTracing,
                Some(FixProductionCheck::Telemetry),
            ),
            (
                CodeFixTaskType::FixInfrastructureCode,
                Some(FixProductionCheck::StoreConfiguration),
            ),
            (
                CodeFixTaskType::FixSensitiveDataInTelemetry,
                Some(FixProductionCheck::TelemetryLeak),
            ),
            (CodeFixTaskType::FixRumUx, Some(FixProductionCheck::RumUx)),
            (
                CodeFixTaskType::FixCostOptimization,
                Some(FixProductionCheck::CostOptimization),
            ),
            (
                CodeFixTaskType::FixLlmQuality,
                Some(FixProductionCheck::LlmQuality),
            ),
            (CodeFixTaskType::WriteRegressionTest, None),
            (CodeFixTaskType::ImproveExceptionHandling, None),
            (CodeFixTaskType::GitHubIssueFix, None),
            (CodeFixTaskType::GitHubPullRequestRevision, None),
            (CodeFixTaskType::GitHubPullRequestReview, None),
            (CodeFixTaskType::GitHubPullRequestProductionReview, None),
            (CodeFixTaskType::CodeRequest, None),
        ];
        for (task_type, check) in cases {
            assert_eq!(
                FixProductionCheck::for_task_type(task_type),
                check,
                "{task_type:?}"
            );
        }
    }

    #[test]
    fn an_insight_picks_the_check_that_watches_what_it_found() {
        let cases = [
            ("ProfileHotspot", Some(FixProductionCheck::Profile)),
            (
                "TraceLatencyRegression",
                Some(FixProductionCheck::Performance),
            ),
            ("TraceSlowOperation", Some(FixProductionCheck::Performance)),
            ("TraceFailingOperation", Some(FixProductionCheck::Exception)),
            ("NewException", Some(FixProductionCheck::Exception)),
            ("ExceptionSpike", Some(FixProductionCheck::Exception)),
            (
                "ExceptionMissingStackTrace",
                Some(FixProductionCheck::Exception),
            ),
            ("TraceMissingTracing", Some(FixProductionCheck::Telemetry)),
            ("LogErrorPattern", Some(FixProductionCheck::LogPattern)),
            ("LogNoisyPattern", Some(FixProductionCheck::LogPattern)),
            ("LogMissingLogging", Some(FixProductionCheck::LogPattern)),
            ("ErrorLogSpike", Some(FixProductionCheck::LogPattern)),
            (
                "MetricHighCardinality",
                Some(FixProductionCheck::MetricHealth),
            ),
            (
                "MetricHistogramBuckets",
                Some(FixProductionCheck::MetricHealth),
            ),
            (
                "MetricMissingMetrics",
                Some(FixProductionCheck::MetricHealth),
            ),
            (
                "MetricMissingRequestMetrics",
                Some(FixProductionCheck::MetricHealth),
            ),
            ("MetricDrift", Some(FixProductionCheck::MetricHealth)),
            ("LlmBadAnswerSpike", Some(FixProductionCheck::LlmQuality)),
            ("LlmToolLoop", Some(FixProductionCheck::LlmQuality)),
            ("LlmCostRegression", Some(FixProductionCheck::LlmQuality)),
            ("RumFrustrationSpike", Some(FixProductionCheck::RumUx)),
            ("RumWebVitalsRegression", Some(FixProductionCheck::RumUx)),
            ("ProductFunnelDrop", Some(FixProductionCheck::RumUx)),
            ("DeployRegression", None),
            ("DataDrift", None),
            ("", None),
        ];
        for (insight_type, check) in cases {
            assert_eq!(
                FixProductionCheck::for_insight_type(insight_type),
                check,
                "{insight_type}"
            );
        }
    }

    #[test]
    fn the_data_security_checks_are_the_leak_and_the_store_configuration() {
        let checks: Vec<FixProductionCheck> = FixProductionCheck::ALL
            .into_iter()
            .filter(|check| check.is_data_security_check())
            .collect();
        assert_eq!(
            checks,
            [
                FixProductionCheck::TelemetryLeak,
                FixProductionCheck::StoreConfiguration
            ]
        );
    }
}

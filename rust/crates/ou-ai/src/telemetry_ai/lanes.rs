//! The telemetry products whose own AI works on the problems OneUptime finds in them (Node's
//! `Types/AI/TelemetryAi`): each product's lane, the insights it works on, the switch that has
//! OneUptime look for them and the switch that has OneUptime AI open pull requests for them on
//! its own.

use serde::Serialize;

/// A telemetry product with an AI section of its own (`TelemetryAiLane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum TelemetryAiLane {
    /// The Profiler.
    Profile,
    /// Traces.
    Trace,
    /// Exceptions.
    Exception,
    /// Logs.
    Log,
    /// Metrics.
    Metric,
}

/// What a lane is (`TelemetryAiLaneDefinition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TelemetryAiLaneDefinition {
    /// The lane.
    pub lane: TelemetryAiLane,
    /// The insights it works on (`AIInsightType`).
    pub insight_types: &'static [&'static str],
    /// The project's column that has OneUptime look for them: on by default.
    pub insights_switch_column: &'static str,
    /// The project's column that has OneUptime AI open pull requests for them on its own: opt-in.
    pub fix_switch_column: &'static str,
    /// The Code recipes its pull requests are (`fixTaskTypes`): a request in Code when it says
    /// none.
    pub fix_task_types: &'static [&'static str],
    /// What its AI rules name it (`triggerEntityType`).
    pub trigger: &'static str,
    /// How often its detectors look, in minutes (`scanEveryMinutes`).
    pub scan_every_minutes: i64,
    /// Its insights whose pull request OneUptime AI opens on its own only once the
    /// investigation's verdict is in (`fixAfterVerdictInsightTypes`).
    pub fix_after_verdict_insight_types: &'static [&'static str],
    /// The verdicts, besides a fault of the code, such a pull request opens on: one that
    /// handles an expected error better (`handlingFixClassifications`).
    pub handling_fix_classifications: &'static [&'static str],
}

/// A request in Code (`CodeFixTaskType.CodeRequest`).
const CODE_REQUEST: &str = "CodeRequest";

/// Every lane, in the order Node lists them (`TELEMETRY_AI_LANES`).
pub const TELEMETRY_AI_LANES: [TelemetryAiLaneDefinition; 5] = [
    TelemetryAiLaneDefinition {
        lane: TelemetryAiLane::Profile,
        insight_types: &["ProfileHotspot"],
        insights_switch_column: "enableProfileInsights",
        fix_switch_column: "enableAutomaticProfileRemediation",
        fix_task_types: &[CODE_REQUEST],
        trigger: "Profile",
        scan_every_minutes: 60,
        fix_after_verdict_insight_types: &[],
        handling_fix_classifications: &[],
    },
    TelemetryAiLaneDefinition {
        lane: TelemetryAiLane::Trace,
        insight_types: &[
            "TraceSlowOperation",
            "TraceFailingOperation",
            "TraceMissingTracing",
        ],
        insights_switch_column: "enableTraceInsights",
        fix_switch_column: "enableAutomaticTraceRemediation",
        fix_task_types: &[CODE_REQUEST],
        trigger: "Trace",
        scan_every_minutes: 60,
        // A failing operation may fail on purpose (a refused sign-in): its fix waits for the
        // investigation to find the code at fault.
        fix_after_verdict_insight_types: &["TraceFailingOperation"],
        handling_fix_classifications: &[],
    },
    TelemetryAiLaneDefinition {
        lane: TelemetryAiLane::Exception,
        insight_types: &[
            "NewException",
            "ExceptionSpike",
            "ExceptionMissingStackTrace",
        ],
        insights_switch_column: "enableExceptionInsights",
        fix_switch_column: "enableAutomaticExceptionRemediation",
        fix_task_types: &["FixException", "ImproveExceptionHandling", CODE_REQUEST],
        trigger: "Exception",
        scan_every_minutes: 15,
        // A fault of the code is fixed, and an expected error handled better.
        fix_after_verdict_insight_types: &["NewException", "ExceptionSpike"],
        handling_fix_classifications: &["user-error", "expected-denial"],
    },
    TelemetryAiLaneDefinition {
        lane: TelemetryAiLane::Log,
        insight_types: &["LogErrorPattern", "LogMissingLogging", "LogNoisyPattern"],
        insights_switch_column: "enableLogInsights",
        fix_switch_column: "enableAutomaticLogRemediation",
        fix_task_types: &[CODE_REQUEST],
        trigger: "Log",
        scan_every_minutes: 60,
        // An error may be logged on purpose (a refused sign-in at Error).
        fix_after_verdict_insight_types: &["LogErrorPattern"],
        handling_fix_classifications: &[],
    },
    TelemetryAiLaneDefinition {
        lane: TelemetryAiLane::Metric,
        insight_types: &[
            "MetricHighCardinality",
            "MetricHistogramBuckets",
            "MetricMissingMetrics",
            "MetricMissingRequestMetrics",
        ],
        insights_switch_column: "enableMetricInsights",
        fix_switch_column: "enableAutomaticMetricRemediation",
        fix_task_types: &[CODE_REQUEST],
        trigger: "Metric",
        scan_every_minutes: 60,
        // Each is a fact about the code read straight off the data.
        fix_after_verdict_insight_types: &[],
        handling_fix_classifications: &[],
    },
];

/// The most pull requests OneUptime AI opens on its own in a day, for every lane together
/// (`TELEMETRY_AI_MAX_AUTOMATIC_FIXES_PER_DAY`).
pub const TELEMETRY_AI_MAX_AUTOMATIC_FIXES_PER_DAY: i64 = 5;

/// How many problems of a lane one statement reads (`TELEMETRY_AI_MAX_PROBLEMS_PER_SWEEP`). A look
/// goes on until none is left.
pub const TELEMETRY_AI_PROBLEMS_PER_PAGE: i64 = 50;

/// A problem is still being found while its detector found it on one of this many of its last
/// looks (`STILL_FOUND_TICKS`), those left out that let its service wait for a later one
/// ([`crate::insight_scan::turns::StillFound`]).
pub const STILL_FOUND_TICKS: i64 = 2;

/// The verdict of an investigation that lets a waiting fix open
/// (`TELEMETRY_AI_CODE_FAULT_CLASSIFICATION`).
pub const CODE_FAULT_CLASSIFICATION: &str = "code-fault";

/// Where a problem's automatic fix stands with the investigation's verdict
/// (`TelemetryAiFixVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixVerdict {
    /// Its fix waits for no verdict.
    NotNeeded,
    /// The verdict is not in yet.
    Pending,
    /// A fault of the code.
    CodeFault,
    /// Anything else: a person may still ask for the fix.
    NotCodeFault,
    /// An error the lane opens a fix that handles it better for.
    ExpectedError,
}

impl FixVerdict {
    /// Of an insight of `insight_type` whose triage completed or not, and concluded
    /// `classification` (`getTelemetryAiFixVerdict`).
    pub fn of(
        insight_type: &str,
        has_triage_completed: bool,
        classification: Option<&str>,
    ) -> Self {
        let Some(lane) = TelemetryAiLane::of_insight_type(insight_type) else {
            return Self::NotNeeded;
        };
        let definition = lane.definition();
        if !definition
            .fix_after_verdict_insight_types
            .contains(&insight_type)
        {
            return Self::NotNeeded;
        }
        if !has_triage_completed {
            return Self::Pending;
        }
        match classification {
            Some(CODE_FAULT_CLASSIFICATION) => Self::CodeFault,
            Some(classification)
                if definition
                    .handling_fix_classifications
                    .contains(&classification) =>
            {
                Self::ExpectedError
            }
            _ => Self::NotCodeFault,
        }
    }

    /// Whether it lets a waiting fix open on its own (`doesTelemetryAiFixVerdictOpenFix`).
    pub fn opens_fix(self) -> bool {
        matches!(
            self,
            Self::NotNeeded | Self::CodeFault | Self::ExpectedError
        )
    }
}

impl TelemetryAiLane {
    /// The lane `value` names, as the Dashboard sends it (`isTelemetryAiLane`): exactly one of
    /// the lanes' names.
    pub fn parse(value: &str) -> Option<Self> {
        TELEMETRY_AI_LANES
            .iter()
            .map(|definition| definition.lane)
            .find(|lane| lane.as_str() == value)
    }

    /// Its name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Profile => "Profile",
            Self::Trace => "Trace",
            Self::Exception => "Exception",
            Self::Log => "Log",
            Self::Metric => "Metric",
        }
    }

    /// What it is.
    pub fn definition(self) -> &'static TelemetryAiLaneDefinition {
        match self {
            Self::Profile => &TELEMETRY_AI_LANES[0],
            Self::Trace => &TELEMETRY_AI_LANES[1],
            Self::Exception => &TELEMETRY_AI_LANES[2],
            Self::Log => &TELEMETRY_AI_LANES[3],
            Self::Metric => &TELEMETRY_AI_LANES[4],
        }
    }

    /// The minutes after which a problem not found again is no longer found
    /// (`getStillFoundMinutes`).
    pub fn still_found_minutes(self) -> i64 {
        self.definition().scan_every_minutes * STILL_FOUND_TICKS
    }

    /// The lane that works on insights of `insight_type`, if one does
    /// (`getTelemetryAiLaneOfInsightType`).
    pub fn of_insight_type(insight_type: &str) -> Option<Self> {
        TELEMETRY_AI_LANES
            .iter()
            .find(|definition| definition.insight_types.contains(&insight_type))
            .map(|definition| definition.lane)
    }
}

/// The lanes' names, as a refusal lists them (`Object.values(TelemetryAiLane).join(", ")`).
pub fn lane_names() -> String {
    TELEMETRY_AI_LANES
        .iter()
        .map(|definition| definition.lane.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Every lane's Code recipes, each once, in the lanes' order (`getTelemetryAiFixTaskTypes`).
pub fn fix_task_types() -> Vec<&'static str> {
    let mut types: Vec<&'static str> = Vec::new();
    for definition in &TELEMETRY_AI_LANES {
        for task_type in definition.fix_task_types {
            if !types.contains(task_type) {
                types.push(task_type);
            }
        }
    }
    types
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lane_is_read_only_by_its_exact_name() {
        assert_eq!(
            TelemetryAiLane::parse("Trace"),
            Some(TelemetryAiLane::Trace)
        );
        assert_eq!(TelemetryAiLane::parse("trace"), None);
        assert_eq!(TelemetryAiLane::parse(""), None);
        assert_eq!(lane_names(), "Profile, Trace, Exception, Log, Metric");
        for definition in &TELEMETRY_AI_LANES {
            assert_eq!(definition.lane.definition(), definition);
            assert_eq!(
                TelemetryAiLane::parse(definition.lane.as_str()),
                Some(definition.lane)
            );
        }
    }

    #[test]
    fn each_insight_type_belongs_to_one_lane() {
        assert_eq!(
            TelemetryAiLane::of_insight_type("TraceFailingOperation"),
            Some(TelemetryAiLane::Trace)
        );
        assert_eq!(
            TelemetryAiLane::of_insight_type("ExceptionSpike"),
            Some(TelemetryAiLane::Exception)
        );
        assert_eq!(TelemetryAiLane::of_insight_type("DeployRegression"), None);
        let mut seen = std::collections::HashSet::new();
        for definition in &TELEMETRY_AI_LANES {
            for insight_type in definition.insight_types {
                assert!(seen.insert(*insight_type), "{insight_type} is in two lanes");
            }
        }
    }

    #[test]
    fn a_fix_that_waits_for_a_verdict_opens_on_a_fault_of_the_code_or_a_handling_fix() {
        // Kinds whose fix waits for no verdict, or no lane's at all.
        for insight_type in [
            "ProfileHotspot",
            "TraceSlowOperation",
            "MetricHighCardinality",
        ] {
            assert_eq!(
                FixVerdict::of(insight_type, false, None),
                FixVerdict::NotNeeded
            );
        }
        assert_eq!(
            FixVerdict::of("DeployRegression", true, Some("unknown")),
            FixVerdict::NotNeeded
        );
        assert_eq!(
            FixVerdict::of("TraceFailingOperation", false, None),
            FixVerdict::Pending
        );
        assert_eq!(
            FixVerdict::of("LogErrorPattern", true, Some("code-fault")),
            FixVerdict::CodeFault
        );
        // An expected error gets a handling fix of an exception, of nothing else.
        assert_eq!(
            FixVerdict::of("NewException", true, Some("expected-denial")),
            FixVerdict::ExpectedError
        );
        assert_eq!(
            FixVerdict::of("LogErrorPattern", true, Some("user-error")),
            FixVerdict::NotCodeFault
        );
        assert_eq!(
            FixVerdict::of("ExceptionSpike", true, None),
            FixVerdict::NotCodeFault
        );
        let opens: Vec<bool> = [
            FixVerdict::NotNeeded,
            FixVerdict::Pending,
            FixVerdict::CodeFault,
            FixVerdict::NotCodeFault,
            FixVerdict::ExpectedError,
        ]
        .into_iter()
        .map(FixVerdict::opens_fix)
        .collect();
        assert_eq!(opens, [true, false, true, false, true]);
        assert_eq!(TelemetryAiLane::Exception.still_found_minutes(), 30);
        assert_eq!(TelemetryAiLane::Log.still_found_minutes(), 120);
    }

    #[test]
    fn the_lanes_recipes_are_listed_once() {
        assert_eq!(
            fix_task_types(),
            vec!["CodeRequest", "FixException", "ImproveExceptionHandling"]
        );
    }
}

//! Which task recipe a code-fix run carries out (Node's `Types/AI/CodeFixTaskType`), and
//! what follows from it. The agent worker dispatches on these values, so they are a wire
//! contract: never renamed.
//!
//! A run whose `codeFixTaskType` is null is an exception fix: every code-fix run made
//! before the column existed was one.

use serde_json::Value;

/// A code-fix run's recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodeFixTaskType {
    /// Analyze an exception's stack trace and open a pull request that fixes the bug.
    FixException,
    /// Write a failing-then-passing regression test that reproduces the exception.
    WriteRegressionTest,
    /// Improve how the code handles and reports an exception, without changing behavior.
    ImproveExceptionHandling,
    /// Add the observability an inconclusive investigation was missing.
    ImproveInstrumentation,
    /// Fix a performance pattern found in a trace.
    FixPerformance,
    /// Improve a service's logging hygiene.
    ImproveLogging,
    /// Improve a service's tracing instrumentation.
    ImproveTracing,
    /// Fix the root cause a completed investigation identified.
    FixFromIncident,
    /// Work a GitHub issue and open a pull request that closes it.
    GitHubIssueFix,
    /// Revise an open pull request in place.
    GitHubPullRequestRevision,
    /// Review a pull request and post the review as a comment.
    GitHubPullRequestReview,
    /// Review a pull request against production, run by the server itself.
    GitHubPullRequestProductionReview,
    /// Do what a person asked, in their own words, in one repository.
    CodeRequest,
    /// Fix the cause of a group of Data Security issues in infrastructure code.
    FixInfrastructureCode,
    /// Stop a service's code writing sensitive data to its telemetry.
    FixSensitiveDataInTelemetry,
    /// Fix a frontend UX regression seen in RUM telemetry.
    FixRumUx,
    /// Right-size over-provisioned resources in infrastructure code.
    FixCostOptimization,
    /// Fix a regression of an AI app's LLM calls.
    FixLlmQuality,
}

/// What a queued run of a recipe must carry to be carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodeFixContextKind {
    /// The run's `triggeredByTelemetryExceptionId`.
    TelemetryException,
    /// The run's `triggeredByIncidentId` or `triggeredByAlertId`.
    IncidentOrAlertSubject,
    /// Evidence captured at trigger time into the run's `taskContext`.
    TaskContext,
}

impl CodeFixContextKind {
    /// Every context kind, in Node's order.
    pub const ALL: [Self; 3] = [
        Self::TelemetryException,
        Self::IncidentOrAlertSubject,
        Self::TaskContext,
    ];

    /// Its value on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TelemetryException => "TelemetryException",
            Self::IncidentOrAlertSubject => "IncidentOrAlertSubject",
            Self::TaskContext => "TaskContext",
        }
    }
}

impl CodeFixTaskType {
    /// Every recipe, in Node's order (`Object.values(CodeFixTaskType)`).
    pub const ALL: [Self; 18] = [
        Self::FixException,
        Self::WriteRegressionTest,
        Self::ImproveExceptionHandling,
        Self::ImproveInstrumentation,
        Self::FixPerformance,
        Self::ImproveLogging,
        Self::ImproveTracing,
        Self::FixFromIncident,
        Self::GitHubIssueFix,
        Self::GitHubPullRequestRevision,
        Self::GitHubPullRequestReview,
        Self::GitHubPullRequestProductionReview,
        Self::CodeRequest,
        Self::FixInfrastructureCode,
        Self::FixSensitiveDataInTelemetry,
        Self::FixRumUx,
        Self::FixCostOptimization,
        Self::FixLlmQuality,
    ];

    /// Its value on the wire and in the `codeFixTaskType` column.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FixException => "FixException",
            Self::WriteRegressionTest => "WriteRegressionTest",
            Self::ImproveExceptionHandling => "ImproveExceptionHandling",
            Self::ImproveInstrumentation => "ImproveInstrumentation",
            Self::FixPerformance => "FixPerformance",
            Self::ImproveLogging => "ImproveLogging",
            Self::ImproveTracing => "ImproveTracing",
            Self::FixFromIncident => "FixFromIncident",
            Self::GitHubIssueFix => "GitHubIssueFix",
            Self::GitHubPullRequestRevision => "GitHubPullRequestRevision",
            Self::GitHubPullRequestReview => "GitHubPullRequestReview",
            Self::GitHubPullRequestProductionReview => "GitHubPullRequestProductionReview",
            Self::CodeRequest => "CodeRequest",
            Self::FixInfrastructureCode => "FixInfrastructureCode",
            Self::FixSensitiveDataInTelemetry => "FixSensitiveDataInTelemetry",
            Self::FixRumUx => "FixRumUx",
            Self::FixCostOptimization => "FixCostOptimization",
            Self::FixLlmQuality => "FixLlmQuality",
        }
    }

    /// The recipe `value` names exactly, if any.
    fn from_known(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|task_type| task_type.as_str() == value)
    }

    /// Whether `value` names a recipe (`isValidTaskType`).
    pub fn is_valid_task_type(value: &str) -> bool {
        Self::from_known(value).is_some()
    }

    /// The recipe a stored value names: an exception fix for a null column, which rows
    /// made before it existed hold, or a value that names none (`fromDatabaseValue`).
    pub fn from_database_value(value: Option<&str>) -> Self {
        value
            .and_then(Self::from_known)
            .unwrap_or(Self::FixException)
    }

    /// The recipes a person may start from the exception page.
    pub fn user_triggerable_task_types() -> Vec<Self> {
        vec![
            Self::FixException,
            Self::WriteRegressionTest,
            Self::ImproveExceptionHandling,
        ]
    }

    /// Whether a person may start the recipe from the exception page.
    pub fn is_user_triggerable(self) -> bool {
        Self::user_triggerable_task_types().contains(&self)
    }

    /// Which context record a queued run of the recipe must carry to be carried out.
    /// Recipes not listed are exception-based, the safe default.
    pub fn context_kind(self) -> CodeFixContextKind {
        match self {
            Self::ImproveInstrumentation | Self::FixFromIncident => {
                CodeFixContextKind::IncidentOrAlertSubject
            }
            Self::FixPerformance
            | Self::ImproveLogging
            | Self::ImproveTracing
            | Self::GitHubIssueFix
            | Self::GitHubPullRequestRevision
            | Self::GitHubPullRequestReview
            | Self::GitHubPullRequestProductionReview
            | Self::CodeRequest
            | Self::FixInfrastructureCode
            | Self::FixSensitiveDataInTelemetry
            | Self::FixRumUx
            | Self::FixCostOptimization
            | Self::FixLlmQuality => CodeFixContextKind::TaskContext,
            Self::FixException | Self::WriteRegressionTest | Self::ImproveExceptionHandling => {
                CodeFixContextKind::TelemetryException
            }
        }
    }

    /// Whether the recipe is carried out against a telemetry exception.
    pub fn requires_telemetry_exception(self) -> bool {
        self.context_kind() == CodeFixContextKind::TelemetryException
    }

    /// The recipes started from a GitHub conversation rather than from OneUptime.
    pub fn github_task_types() -> Vec<Self> {
        vec![
            Self::GitHubIssueFix,
            Self::GitHubPullRequestRevision,
            Self::GitHubPullRequestReview,
        ]
    }

    /// Whether the recipe was started from a GitHub conversation.
    pub fn is_github_task_type(self) -> bool {
        Self::github_task_types().contains(&self)
    }

    /// Whether the recipe can open a new pull request: a revision pushes to one already
    /// open, and a review writes nothing.
    pub fn opens_new_pull_request(self) -> bool {
        !matches!(
            self,
            Self::GitHubPullRequestRevision
                | Self::GitHubPullRequestReview
                | Self::GitHubPullRequestProductionReview
        )
    }

    /// The recipes the OneUptime server carries out itself, never a Runner.
    pub fn server_run_task_types() -> Vec<Self> {
        vec![Self::GitHubPullRequestProductionReview]
    }

    /// Whether `value` names a recipe the server carries out itself.
    pub fn is_run_by_server(value: Option<&str>) -> bool {
        value
            .and_then(Self::from_known)
            .is_some_and(|task_type| Self::server_run_task_types().contains(&task_type))
    }

    /// Every recipe a Runner may be handed: all but those the server carries out.
    pub fn runner_task_types() -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|task_type| !Self::is_run_by_server(Some(task_type.as_str())))
            .collect()
    }

    /// Whether `value` names a production review of a pull request.
    pub fn is_production_review(value: Option<&str>) -> bool {
        value == Some(Self::GitHubPullRequestProductionReview.as_str())
    }

    /// Whether `value` names a request a person asked in Code.
    pub fn is_code_request(value: Option<&str>) -> bool {
        value == Some(Self::CodeRequest.as_str())
    }

    /// The recipes whose failed or stopped turn a person can ask again from Code.
    pub fn task_types_asked_again() -> Vec<Self> {
        vec![
            Self::CodeRequest,
            Self::FixException,
            Self::WriteRegressionTest,
            Self::ImproveExceptionHandling,
            Self::ImproveInstrumentation,
            Self::FixPerformance,
            Self::ImproveLogging,
            Self::ImproveTracing,
            Self::FixFromIncident,
            Self::FixInfrastructureCode,
            Self::FixSensitiveDataInTelemetry,
            Self::FixRumUx,
            Self::FixCostOptimization,
            Self::FixLlmQuality,
        ]
    }

    /// Whether a failed or stopped turn of the recipe `value` names can be asked again. A
    /// legacy null recipe is an exception fix.
    pub fn can_be_asked_again(value: Option<&str>) -> bool {
        Self::task_types_asked_again().contains(&Self::from_database_value(value))
    }

    /// Whether `value` names a fix OneUptime started that can be asked again: asked with
    /// its own context, never a request's words.
    pub fn is_fix_asked_again(value: Option<&str>) -> bool {
        Self::can_be_asked_again(value) && !Self::is_code_request(value)
    }

    /// The recipes a Runner that does not say which it can do is given: every recipe a
    /// Runner may be handed but the ones added since Runners said.
    pub fn task_types_for_runners_that_do_not_say() -> Vec<Self> {
        Self::runner_task_types()
            .into_iter()
            .filter(|task_type| {
                !matches!(
                    task_type,
                    Self::CodeRequest
                        | Self::FixInfrastructureCode
                        | Self::FixSensitiveDataInTelemetry
                        | Self::FixRumUx
                        | Self::FixCostOptimization
                        | Self::FixLlmQuality
                )
            })
            .collect()
    }

    /// The recipes a Runner said it can do, read from its request: unknown names, and
    /// the recipes the server carries out, are dropped; `None` when it said nothing that
    /// is a list.
    pub fn read_supported_task_types(value: Option<&Value>) -> Option<Vec<Self>> {
        let entries = value?.as_array()?;
        let mut supported: Vec<Self> = Vec::new();
        for task_type in entries
            .iter()
            .filter_map(Value::as_str)
            .filter(|entry| !Self::is_run_by_server(Some(entry)))
            .filter_map(Self::from_known)
        {
            if !supported.contains(&task_type) {
                supported.push(task_type);
            }
        }
        Some(supported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use CodeFixTaskType as T;

    #[test]
    fn every_recipe_keeps_its_wire_value() {
        let values: Vec<&str> = T::ALL.iter().map(|task_type| task_type.as_str()).collect();
        assert_eq!(
            values,
            vec![
                "FixException",
                "WriteRegressionTest",
                "ImproveExceptionHandling",
                "ImproveInstrumentation",
                "FixPerformance",
                "ImproveLogging",
                "ImproveTracing",
                "FixFromIncident",
                "GitHubIssueFix",
                "GitHubPullRequestRevision",
                "GitHubPullRequestReview",
                "GitHubPullRequestProductionReview",
                "CodeRequest",
                "FixInfrastructureCode",
                "FixSensitiveDataInTelemetry",
                "FixRumUx",
                "FixCostOptimization",
                "FixLlmQuality",
            ]
        );
        let kinds: Vec<&str> = CodeFixContextKind::ALL
            .iter()
            .map(|kind| kind.as_str())
            .collect();
        assert_eq!(
            kinds,
            vec![
                "TelemetryException",
                "IncidentOrAlertSubject",
                "TaskContext"
            ]
        );
    }

    #[test]
    fn a_stored_value_is_read_as_node_reads_it() {
        for task_type in T::ALL {
            assert!(T::is_valid_task_type(task_type.as_str()));
            assert_eq!(T::from_database_value(Some(task_type.as_str())), task_type);
        }
        for value in ["", "NotATaskType", "fixexception"] {
            assert!(!T::is_valid_task_type(value));
            assert_eq!(T::from_database_value(Some(value)), T::FixException);
        }
        assert_eq!(T::from_database_value(None), T::FixException);
    }

    #[test]
    fn only_exception_page_recipes_are_user_triggerable() {
        assert_eq!(
            T::user_triggerable_task_types(),
            vec![
                T::FixException,
                T::WriteRegressionTest,
                T::ImproveExceptionHandling
            ]
        );
        for task_type in T::ALL {
            assert_eq!(
                task_type.is_user_triggerable(),
                T::user_triggerable_task_types().contains(&task_type)
            );
            // Every user-triggerable recipe is exception-based.
            if task_type.is_user_triggerable() {
                assert!(task_type.requires_telemetry_exception());
            }
        }
    }

    #[test]
    fn each_recipe_carries_its_context_kind() {
        let expected = [
            (T::FixException, CodeFixContextKind::TelemetryException),
            (
                T::WriteRegressionTest,
                CodeFixContextKind::TelemetryException,
            ),
            (
                T::ImproveExceptionHandling,
                CodeFixContextKind::TelemetryException,
            ),
            (
                T::ImproveInstrumentation,
                CodeFixContextKind::IncidentOrAlertSubject,
            ),
            (
                T::FixFromIncident,
                CodeFixContextKind::IncidentOrAlertSubject,
            ),
            (T::FixPerformance, CodeFixContextKind::TaskContext),
            (T::ImproveLogging, CodeFixContextKind::TaskContext),
            (T::ImproveTracing, CodeFixContextKind::TaskContext),
            (T::GitHubIssueFix, CodeFixContextKind::TaskContext),
            (
                T::GitHubPullRequestRevision,
                CodeFixContextKind::TaskContext,
            ),
            (T::GitHubPullRequestReview, CodeFixContextKind::TaskContext),
            (
                T::GitHubPullRequestProductionReview,
                CodeFixContextKind::TaskContext,
            ),
            (T::CodeRequest, CodeFixContextKind::TaskContext),
            (T::FixInfrastructureCode, CodeFixContextKind::TaskContext),
            (
                T::FixSensitiveDataInTelemetry,
                CodeFixContextKind::TaskContext,
            ),
            (T::FixRumUx, CodeFixContextKind::TaskContext),
            (T::FixCostOptimization, CodeFixContextKind::TaskContext),
            (T::FixLlmQuality, CodeFixContextKind::TaskContext),
        ];
        for (task_type, kind) in expected {
            assert_eq!(task_type.context_kind(), kind, "{task_type:?}");
            assert_eq!(
                task_type.requires_telemetry_exception(),
                kind == CodeFixContextKind::TelemetryException
            );
        }
    }

    #[test]
    fn github_recipes_and_new_pull_requests() {
        assert_eq!(
            T::github_task_types(),
            vec![
                T::GitHubIssueFix,
                T::GitHubPullRequestRevision,
                T::GitHubPullRequestReview
            ]
        );
        assert!(T::GitHubIssueFix.is_github_task_type());
        assert!(!T::GitHubPullRequestProductionReview.is_github_task_type());
        let not_opening = [
            T::GitHubPullRequestRevision,
            T::GitHubPullRequestReview,
            T::GitHubPullRequestProductionReview,
        ];
        for task_type in T::ALL {
            assert_eq!(
                task_type.opens_new_pull_request(),
                !not_opening.contains(&task_type)
            );
        }
    }

    #[test]
    fn the_production_review_is_the_one_recipe_the_server_runs() {
        assert_eq!(
            T::server_run_task_types(),
            vec![T::GitHubPullRequestProductionReview]
        );
        for task_type in T::ALL {
            assert_eq!(
                T::is_run_by_server(Some(task_type.as_str())),
                task_type == T::GitHubPullRequestProductionReview
            );
            assert_eq!(
                T::is_production_review(Some(task_type.as_str())),
                task_type == T::GitHubPullRequestProductionReview
            );
            assert_eq!(
                T::is_code_request(Some(task_type.as_str())),
                task_type == T::CodeRequest
            );
        }
        assert!(!T::is_run_by_server(None));
        assert!(!T::is_run_by_server(Some("SomethingElse")));
        assert!(!T::is_production_review(None));
        assert!(!T::is_code_request(None));
        let runner: Vec<T> = T::ALL
            .into_iter()
            .filter(|task_type| *task_type != T::GitHubPullRequestProductionReview)
            .collect();
        assert_eq!(T::runner_task_types(), runner);
    }

    #[test]
    fn a_request_and_every_fix_oneuptime_starts_is_asked_again() {
        assert_eq!(
            T::task_types_asked_again(),
            vec![
                T::CodeRequest,
                T::FixException,
                T::WriteRegressionTest,
                T::ImproveExceptionHandling,
                T::ImproveInstrumentation,
                T::FixPerformance,
                T::ImproveLogging,
                T::ImproveTracing,
                T::FixFromIncident,
                T::FixInfrastructureCode,
                T::FixSensitiveDataInTelemetry,
                T::FixRumUx,
                T::FixCostOptimization,
                T::FixLlmQuality,
            ]
        );
        assert!(T::can_be_asked_again(None));
        assert!(T::is_fix_asked_again(None));
        assert!(T::can_be_asked_again(Some("CodeRequest")));
        assert!(!T::is_fix_asked_again(Some("CodeRequest")));
        assert!(T::is_fix_asked_again(Some("FixRumUx")));
        assert!(!T::can_be_asked_again(Some("GitHubIssueFix")));
        assert!(!T::is_fix_asked_again(Some(
            "GitHubPullRequestProductionReview"
        )));
    }

    #[test]
    fn a_runner_that_does_not_say_gets_the_recipes_every_runner_had() {
        let newer = [
            T::CodeRequest,
            T::FixInfrastructureCode,
            T::FixSensitiveDataInTelemetry,
            T::FixRumUx,
            T::FixCostOptimization,
            T::FixLlmQuality,
            T::GitHubPullRequestProductionReview,
        ];
        let expected: Vec<T> = T::ALL
            .into_iter()
            .filter(|task_type| !newer.contains(task_type))
            .collect();
        assert_eq!(T::task_types_for_runners_that_do_not_say(), expected);
    }

    #[test]
    fn a_runner_is_believed_only_for_recipes_it_may_take() {
        assert_eq!(
            T::read_supported_task_types(Some(&json!([
                "FixException",
                "NotATaskType",
                7,
                "GitHubPullRequestProductionReview",
                "FixException",
                "CodeRequest",
            ]))),
            Some(vec![T::FixException, T::CodeRequest])
        );
        assert_eq!(
            T::read_supported_task_types(Some(&json!([]))),
            Some(Vec::new())
        );
        assert_eq!(
            T::read_supported_task_types(Some(&json!("FixException"))),
            None
        );
        assert_eq!(T::read_supported_task_types(None), None);
    }
}

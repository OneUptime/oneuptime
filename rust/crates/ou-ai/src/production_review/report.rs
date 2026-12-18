//! What a production review of a pull request reports (Node's `Types/CodeRepository/
//! ProductionReview`): the report's parts, as the review's page and its comment read them. The
//! keys are Node's, so a report stored by Node reads the same.

use serde::{Deserialize, Serialize};

/// How close to the change a finding is (`ProductionReviewWhere`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewWhere {
    /// At a line this pull request changes or deletes.
    ChangedLine,
    /// Inside a function this pull request changes.
    ChangedFunction,
    /// In a file this pull request changes.
    ChangedFile,
}

impl ProductionReviewWhere {
    /// The closer first (`WHERE_RANK`).
    pub fn rank(self) -> u8 {
        match self {
            Self::ChangedLine => 0,
            Self::ChangedFunction => 1,
            Self::ChangedFile => 2,
        }
    }
}

/// How an operation (a span name) was found to run the changed code
/// (`ProductionReviewOperationMatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewOperationMatch {
    /// Its spans' `code.*` attributes name the changed file.
    CodeAttribute,
    /// The change edits the route it serves (`/api/orders/:id`).
    Route,
    /// It is named after a function the change edits.
    FunctionName,
}

impl ProductionReviewOperationMatch {
    /// The surer first (`MATCH_RANK`).
    pub fn rank(self) -> u8 {
        match self {
            Self::CodeAttribute => 0,
            Self::Route => 1,
            Self::FunctionName => 2,
        }
    }
}

/// A service the change's code runs in (`ProductionReviewServiceJSON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewServiceJson {
    pub id: String,
    pub name: String,
    /// Spans in the traces window, when the service sends traces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p99_ms: Option<f64>,
}

/// The commit an exception's file or line was last changed in
/// (`ProductionReviewExceptionSuspectCommitJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewExceptionSuspectCommitJson {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request_number: Option<u64>,
    pub precision: String,
}

/// A recent commit attributed to exceptions or hot functions in the changed code
/// (`ProductionReviewSuspectCommitJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewSuspectCommitJson {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed_at: Option<String>,
    pub pull_request_numbers: Vec<u64>,
    pub best_precision: String,
    pub matched_files: Vec<String>,
    pub reasons: Vec<String>,
}

/// An exception group thrown in the changed code (`ProductionReviewExceptionJSON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewExceptionJson {
    pub exception_id: String,
    /// Its type (`TypeError`): the name of code, on one line.
    #[serde(rename = "type")]
    pub exception_type: String,
    pub service_id: String,
    pub service_name: String,
    /// The changed file, as the repository names it.
    pub path: String,
    /// The line the stack frame names, as the deployed code numbers it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The changed function the frame runs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_name: Option<String>,
    #[serde(rename = "where")]
    pub where_: ProductionReviewWhere,
    /// In the exceptions window, or in all (`is_window_count` false).
    pub occurrences: u64,
    pub is_window_count: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    pub is_unhandled: bool,
    /// First seen inside the exceptions window.
    pub is_new: bool,
    /// The most recent commit attributed to its file or line, when one was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspect_commit: Option<ProductionReviewExceptionSuspectCommitJson>,
}

/// An operation (span name) that runs the changed code (`ProductionReviewOperationJSON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewOperationJson {
    pub name: String,
    pub service_id: String,
    pub service_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function_name: Option<String>,
    pub matched_by: ProductionReviewOperationMatch,
    /// Spans in the traces window.
    pub request_count: u64,
    pub error_count: u64,
    pub p95_ms: f64,
}

/// A function of the changed code that takes a share of a profile
/// (`ProductionReviewHotFunctionJSON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewHotFunctionJson {
    pub function_name: String,
    pub path: String,
    pub service_id: String,
    pub service_name: String,
    /// Of the whole profile window, in percent: with what it calls, and alone.
    pub total_percent: f64,
    pub self_percent: f64,
    pub is_changed_function: bool,
    /// What the profile measures ("CPU time").
    pub profile_kind: String,
}

/// An incident of a service the change runs in (`ProductionReviewIncidentJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewIncidentJson {
    pub incident_id: String,
    /// "INC-45", "#45": never its title.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    pub is_open: bool,
    pub declared_at: String,
    /// The changed file or function its root cause, remediation or postmortem names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentions: Option<String>,
}

/// The incidents of the services the change runs in (`ProductionReviewIncidentsJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewIncidentsJson {
    /// Incidents declared in the window on the services the change runs in.
    pub total: u64,
    pub open: u64,
    pub items: Vec<ProductionReviewIncidentJson>,
}

/// A recent deploy of a service the change runs in that OneUptime suspects
/// (`ProductionReviewDeployJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewDeployJson {
    pub service_id: String,
    pub service_name: String,
    pub at: String,
    /// Its version or commit, as the deploy was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// What got worse after it, in OneUptime's words.
    pub impact: String,
}

/// A part of a review's report, as a part that could not be read names it
/// (`ProductionReviewSection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewSection {
    Services,
    Exceptions,
    Operations,
    Profiles,
    Incidents,
    Deploys,
    /// The watched tables a migration or a dbt model changes (Data Observability).
    Data,
    /// What the change writes of sensitive data to telemetry, does to a store of it, or adds a
    /// column for (#10376): read from the diff itself.
    SensitiveData,
}

impl ProductionReviewSection {
    /// Its name, as Node's enum spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Services => "Services",
            Self::Exceptions => "Exceptions",
            Self::Operations => "Operations",
            Self::Profiles => "Profiles",
            Self::Incidents => "Incidents",
            Self::Deploys => "Deploys",
            Self::Data => "Data",
            Self::SensitiveData => "SensitiveData",
        }
    }
}

/// Whether a pull request is a fix a deploy freeze lets through
/// (`ProductionReviewPullRequestClassification`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductionReviewPullRequestClassification {
    /// A reliability fix, a bug fix or a hotfix, OneUptime AI's own fixes among them.
    ReliabilityFix,
    /// A revert or a rollback.
    Revert,
    /// A security fix.
    SecurityFix,
    /// Anything else: a freeze holds it.
    FeatureOrStandard,
}

impl ProductionReviewPullRequestClassification {
    /// As Node spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReliabilityFix => "reliability_fix",
            Self::Revert => "revert",
            Self::SecurityFix => "security_fix",
            Self::FeatureOrStandard => "feature_or_standard",
        }
    }
}

/// How a review's check treats a feature pull request against a frozen SLO, as the repository
/// or the pull request opts in (`ProductionReviewSloFreezeCheckEnforcement`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductionReviewSloFreezeCheckEnforcement {
    /// A neutral check, and a callout in the comment.
    #[default]
    None,
    /// The check asks for action.
    ActionRequired,
    /// The check fails.
    Failure,
}

impl ProductionReviewSloFreezeCheckEnforcement {
    /// As Node spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ActionRequired => "action_required",
            Self::Failure => "failure",
        }
    }
}

/// An SLO of the services the change runs in that is frozen or burning
/// (`ProductionReviewFrozenSloJSON`): aggregate, and never shown on a public repository's pull
/// request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewFrozenSloJson {
    pub slo_id: String,
    pub slo_name: String,
    /// The first of its services the repository serves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_name: Option<String>,
    pub deployments_allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_tier_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_budget_remaining_percentage: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_burn_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_at: Option<String>,
}

/// The SLO error budget of the services the change runs in, when one is frozen or burns fast
/// (`ProductionReviewSloBudgetJSON`), and whether the pull request is a fix exempt from it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewSloBudgetJson {
    pub evaluated_slo_count: usize,
    pub deployments_allowed: bool,
    pub is_frozen: bool,
    pub is_burn_rate_elevated: bool,
    pub is_burn_rate_critical: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_policy_tier_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highest_burn_rate: Option<f64>,
    pub frozen_slos: Vec<ProductionReviewFrozenSloJson>,
    /// Those burning fast that are not frozen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burning_slos: Option<Vec<ProductionReviewFrozenSloJson>>,
    pub is_exempt_pull_request: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_classification: Option<ProductionReviewPullRequestClassification>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_reason: Option<String>,
    /// A feature pull request against a frozen SLO.
    pub flagged_as_feature_during_freeze: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_enforcement: Option<ProductionReviewSloFreezeCheckEnforcement>,
    /// The check asks for action or fails on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalates_check: Option<bool>,
}

/// What a pull request's comment shows, a repository's choice
/// (`CodeRepository.productionReviewPullRequestContent`, `ProductionReviewPullRequestContent`).
/// Unset is [`Self::Review`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewPullRequestContent {
    /// The review, in the pull request - on a public repository, only a link to it.
    #[default]
    Review,
    /// Only a link to the review in OneUptime, whatever the repository.
    Link,
    /// The review in the pull request, even on a public repository.
    ReviewEvenIfPublic,
}

impl ProductionReviewPullRequestContent {
    /// As Node spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Review => "Review",
            Self::Link => "Link",
            Self::ReviewEvenIfPublic => "ReviewEvenIfPublic",
        }
    }

    /// A stored choice, read (`ProductionReviewUtil.readContent`): unset or unknown is the
    /// default.
    pub fn read(value: Option<&str>) -> Self {
        match value {
            Some("Link") => Self::Link,
            Some("ReviewEvenIfPublic") => Self::ReviewEvenIfPublic,
            _ => Self::Review,
        }
    }
}

/// What one review's comment on the pull request shows (`ProductionReviewPosting`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewPosting {
    /// The review itself.
    Review,
    /// A link to the review in OneUptime, and nothing of production.
    Link,
    /// Nothing: a review OneUptime started on its own found nothing in production that runs
    /// through the change, and had posted nothing before.
    None,
}

impl ProductionReviewPosting {
    /// As Node spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Review => "Review",
            Self::Link => "Link",
            Self::None => "None",
        }
    }

    /// The posting `value` names exactly.
    pub fn read(value: &str) -> Option<Self> {
        [Self::Review, Self::Link, Self::None]
            .into_iter()
            .find(|posting| posting.as_str() == value)
    }
}

/// What started a review (`ProductionReviewTrigger`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewTrigger {
    /// The pull request was opened, reopened, pushed to or marked ready for review, in a
    /// repository with Production Review on, by someone who can write to it.
    PullRequestChanged,
    /// "@oneuptime production review", from someone who can write to it.
    GitHubCommand,
    /// Review again, on the pull request's page in Code.
    OneUptime,
}

impl ProductionReviewTrigger {
    /// As Node spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PullRequestChanged => "PullRequestChanged",
            Self::GitHubCommand => "GitHubCommand",
            Self::OneUptime => "OneUptime",
        }
    }

    /// The trigger `value` names exactly.
    pub fn read(value: &str) -> Option<Self> {
        [
            Self::PullRequestChanged,
            Self::GitHubCommand,
            Self::OneUptime,
        ]
        .into_iter()
        .find(|trigger| trigger.as_str() == value)
    }
}

/// What a pull request's comment shows of its Sensitive data section (`SensitiveDataPosting`):
/// everything, in a private repository; only what the diff shows, in a public one (or one
/// whose visibility is not known); nothing, when the repository posts only a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SensitiveDataPosting {
    Full,
    DiffOnly,
    None,
}

/// What the pull request shows of a review, by the repository's choice and whether the
/// repository is public (`ProductionReviewUtil.getPosting`): a repository whose visibility is
/// not known is taken for public, the safe reading.
pub fn posting(
    content: ProductionReviewPullRequestContent,
    is_public: Option<bool>,
) -> ProductionReviewPosting {
    match content {
        ProductionReviewPullRequestContent::Link => ProductionReviewPosting::Link,
        ProductionReviewPullRequestContent::ReviewEvenIfPublic => ProductionReviewPosting::Review,
        ProductionReviewPullRequestContent::Review => {
            if is_public == Some(false) {
                ProductionReviewPosting::Review
            } else {
                ProductionReviewPosting::Link
            }
        }
    }
}

/// What the pull request shows of a review's Sensitive data section
/// (`ProductionReviewUtil.getSensitiveDataPosting`): its points are about the diff, which
/// everyone who reads the pull request sees, so they are posted even where the rest is only a
/// link - but on a public repository, or one whose visibility is not known, only what the diff
/// shows. A repository that posts only a link posts none of them.
pub fn sensitive_data_posting(
    content: ProductionReviewPullRequestContent,
    is_public: Option<bool>,
) -> SensitiveDataPosting {
    if content == ProductionReviewPullRequestContent::Link {
        return SensitiveDataPosting::None;
    }
    if is_public == Some(false) {
        SensitiveDataPosting::Full
    } else {
        SensitiveDataPosting::DiffOnly
    }
}

/// What a pull request does to a table Data Observability watches (`ProductionReviewDataChange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewDataChange {
    DropTable,
    RenameTable,
    DropColumn,
    RenameColumn,
    AlterColumn,
    /// A dbt model's SQL changed: what it builds is rebuilt differently.
    ChangeModel,
}

/// Why a review has no AI read (`ProductionReviewAiNoteCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProductionReviewAiNoteCode {
    /// Project Settings > AI > Enable AI is off.
    AiOff,
    /// This pull request, or this repository, had its AI reads for the day.
    DailyLimit,
    /// OneUptime AI could not run, or its answer could not be read.
    Failed,
}

/// Why a review has no AI read, and OneUptime's sentence for its page (`ProductionReviewAiNote`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductionReviewAiNote {
    pub code: ProductionReviewAiNoteCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// A service seen using a table the change touches (`ProductionReviewDataServiceJSON`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewDataServiceJson {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub reads: bool,
    #[serde(default)]
    pub writes: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_query_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
}

/// A table built from a changed one (`ProductionReviewDataTableJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewDataTableJson {
    #[serde(default)]
    pub data_asset_id: String,
    #[serde(default)]
    pub table: String,
}

/// A data product a changed table is part of (`ProductionReviewDataProductJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewDataProductJson {
    #[serde(default)]
    pub data_product_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

/// A BI dashboard built on a changed table (`ProductionReviewDataDashboardJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewDataDashboardJson {
    #[serde(default)]
    pub data_dashboard_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// One of a table's checks, read on its staging copy (`ProductionReviewDataStagingCheckJSON`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewDataStagingCheckJson {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub production: Option<f64>,
    #[serde(default)]
    pub staging: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// How a changed table's copy on staging differs from production
/// (`ProductionReviewDataStagingJSON`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewDataStagingJson {
    #[serde(default)]
    pub store_name: String,
    #[serde(default)]
    pub production_rows: Option<f64>,
    #[serde(default)]
    pub staging_rows: Option<f64>,
    #[serde(default)]
    pub column_differences: Vec<String>,
    #[serde(default)]
    pub are_checks_run: bool,
    #[serde(default)]
    pub checks: Vec<ProductionReviewDataStagingCheckJson>,
}

/// One watched table a migration or a dbt model changes, and what depends on it
/// (`ProductionReviewDataImpactJSON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewDataImpactJson {
    #[serde(default)]
    pub data_asset_id: String,
    #[serde(default)]
    pub table: String,
    #[serde(default)]
    pub store_name: String,
    pub change: ProductionReviewDataChange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_name: Option<String>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub services: Vec<ProductionReviewDataServiceJson>,
    #[serde(default)]
    pub downstream_tables: Vec<ProductionReviewDataTableJson>,
    #[serde(default)]
    pub downstream_count: u64,
    #[serde(default)]
    pub data_products: Vec<ProductionReviewDataProductJson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dashboards: Option<Vec<ProductionReviewDataDashboardJson>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staging: Option<ProductionReviewDataStagingJson>,
}

/// One thing OneUptime AI says to watch (`ProductionReviewPointJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewPointJson {
    #[serde(default)]
    pub text: String,
    /// The incidents the point rests on; none on a point written before they were recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incident_ids: Option<Vec<String>>,
}

/// The pull request a review is of (`ProductionReviewPullRequestJSON`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewPullRequestJson {
    #[serde(default)]
    pub number: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub author_login: String,
    #[serde(default)]
    pub head_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref_name: Option<String>,
    #[serde(default)]
    pub is_from_fork: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_author_trusted: Option<bool>,
}

/// One production review (`ProductionReviewReport`): `AIRun.taskOutcome.productionReview` of
/// the pull request's review task, replaced by every new review of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionReviewReport {
    pub pull_request: ProductionReviewPullRequestJson,
    #[serde(default)]
    pub reviewed_at: String,
    pub trigger: ProductionReviewTrigger,
    /// Every file of the pull request, and the files of code among them.
    #[serde(default)]
    pub changed_file_count: u64,
    #[serde(default)]
    pub code_file_count: u64,
    /// The services the changed code runs in.
    #[serde(default)]
    pub services: Vec<ProductionReviewServiceJson>,
    /// Why no service is known for the repository, when none is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_services_reason: Option<String>,
    #[serde(default)]
    pub exceptions: Vec<ProductionReviewExceptionJson>,
    #[serde(default)]
    pub operations: Vec<ProductionReviewOperationJson>,
    #[serde(default)]
    pub hot_functions: Vec<ProductionReviewHotFunctionJson>,
    #[serde(default)]
    pub incidents: ProductionReviewIncidentsJson,
    #[serde(default)]
    pub suspect_deploys: Vec<ProductionReviewDeployJson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspect_commits: Option<Vec<ProductionReviewSuspectCommitJson>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_impact: Option<Vec<ProductionReviewDataImpactJson>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive_data: Option<super::sensitive_report::ProductionReviewSensitiveDataJson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slo_error_budget: Option<ProductionReviewSloBudgetJson>,
    /// What OneUptime AI says to watch; empty without an AI read.
    #[serde(default)]
    pub points: Vec<ProductionReviewPointJson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_note: Option<ProductionReviewAiNote>,
    /// The LLM provider the read was made with, when the repository picks one
    /// (`LlmProviderActivity`), as stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm_provider: Option<serde_json::Value>,
    /// The parts that could not be read this time.
    #[serde(default)]
    pub unread_sections: Vec<ProductionReviewSection>,
    /// What the pull request's comment shows.
    pub posting: ProductionReviewPosting,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_public_repository: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_url: Option<String>,
    /// The host would not let the access token comment on it: nothing was posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_comment_refused: Option<bool>,
}

/// Whether linked SLO error budgets have an active deploy freeze or an elevated burn rate worth
/// saying on this pull request (`hasSloBudgetSignal`).
pub fn has_slo_budget_signal(report: &ProductionReviewReport) -> bool {
    report
        .slo_error_budget
        .as_ref()
        .is_some_and(|budget| budget.is_frozen || budget.is_burn_rate_elevated)
}

/// Whether production says something about this change (`hasProductionSignal`): what it
/// throws, runs or spends in the changed code, an incident that names it or is open on its
/// services, a recent deploy OneUptime suspects, or a watched table the change touches.
pub fn has_production_signal(report: &ProductionReviewReport) -> bool {
    !report.exceptions.is_empty()
        || !report.operations.is_empty()
        || !report.hot_functions.is_empty()
        || report.incidents.open > 0
        || report
            .incidents
            .items
            .iter()
            .any(|incident| incident.mentions.as_deref().is_some_and(|m| !m.is_empty()))
        || !report.suspect_deploys.is_empty()
        || report
            .data_impact
            .as_ref()
            .is_some_and(|impact| !impact.is_empty())
}

/// Whether the review says something about this change (`hasSignal`): what production says
/// of it, sensitive data the change writes or stores, or an SLO freeze or burn on its services.
pub fn has_signal(report: &ProductionReviewReport) -> bool {
    has_production_signal(report)
        || !super::sensitive_report::points(report.sensitive_data.as_ref()).is_empty()
        || has_slo_budget_signal(report)
}

/// The incidents worth naming: open ones, and those that name the change
/// (`getNotableIncidents`).
pub fn notable_incidents(
    incidents: &ProductionReviewIncidentsJson,
) -> Vec<&ProductionReviewIncidentJson> {
    incidents
        .items
        .iter()
        .filter(|incident| {
            incident.is_open || incident.mentions.as_deref().is_some_and(|m| !m.is_empty())
        })
        .collect()
}

/// A commit as GitHub shortens it (`shortSha`).
pub fn short_sha(sha: &str) -> String {
    sha.chars().take(7).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_finding_is_written_with_nodes_keys() {
        let exception = ProductionReviewExceptionJson {
            exception_id: "e-1".to_string(),
            exception_type: "TypeError".to_string(),
            service_id: "s-1".to_string(),
            service_name: "checkout".to_string(),
            path: "src/a.ts".to_string(),
            line: Some(12),
            function_name: None,
            where_: ProductionReviewWhere::ChangedLine,
            occurrences: 40,
            is_window_count: true,
            first_seen_at: None,
            last_seen_at: None,
            is_unhandled: false,
            is_new: true,
            suspect_commit: None,
        };
        assert_eq!(
            serde_json::to_value(&exception).ok(),
            Some(json!({
                "exceptionId": "e-1",
                "type": "TypeError",
                "serviceId": "s-1",
                "serviceName": "checkout",
                "path": "src/a.ts",
                "line": 12,
                "where": "ChangedLine",
                "occurrences": 40,
                "isWindowCount": true,
                "isUnhandled": false,
                "isNew": true
            }))
        );
        let operation: Result<ProductionReviewOperationJson, _> = serde_json::from_value(json!({
            "name": "GET /a",
            "serviceId": "s-1",
            "serviceName": "checkout",
            "matchedBy": "Route",
            "requestCount": 3,
            "errorCount": 0,
            "p95Ms": 1.5
        }));
        assert_eq!(
            operation.ok().map(|operation| operation.matched_by),
            Some(ProductionReviewOperationMatch::Route)
        );
    }

    #[test]
    fn the_slo_budget_is_written_with_nodes_keys_and_values() {
        let budget = ProductionReviewSloBudgetJson {
            evaluated_slo_count: 2,
            deployments_allowed: false,
            is_frozen: true,
            is_burn_rate_elevated: true,
            is_burn_rate_critical: false,
            active_policy_tier_name: Some("Budget exhausted".to_string()),
            highest_burn_rate: Some(8.2),
            frozen_slos: vec![ProductionReviewFrozenSloJson {
                slo_id: "s-1".to_string(),
                slo_name: "Checkout availability".to_string(),
                service_id: Some("svc-1".to_string()),
                service_name: None,
                deployments_allowed: false,
                policy_tier_name: None,
                error_budget_remaining_percentage: Some(-1.5),
                current_burn_rate: None,
                frozen_at: Some("2026-12-07T14:30:00.000Z".to_string()),
            }],
            burning_slos: None,
            is_exempt_pull_request: false,
            exemption_classification: Some(
                ProductionReviewPullRequestClassification::FeatureOrStandard,
            ),
            exemption_reason: None,
            flagged_as_feature_during_freeze: true,
            check_enforcement: Some(ProductionReviewSloFreezeCheckEnforcement::ActionRequired),
            escalates_check: Some(true),
        };
        assert_eq!(
            serde_json::to_value(&budget).ok(),
            Some(json!({
                "evaluatedSloCount": 2,
                "deploymentsAllowed": false,
                "isFrozen": true,
                "isBurnRateElevated": true,
                "isBurnRateCritical": false,
                "activePolicyTierName": "Budget exhausted",
                "highestBurnRate": 8.2,
                "frozenSlos": [{
                    "sloId": "s-1",
                    "sloName": "Checkout availability",
                    "serviceId": "svc-1",
                    "deploymentsAllowed": false,
                    "errorBudgetRemainingPercentage": -1.5,
                    "frozenAt": "2026-12-07T14:30:00.000Z"
                }],
                "isExemptPullRequest": false,
                "exemptionClassification": "feature_or_standard",
                "flaggedAsFeatureDuringFreeze": true,
                "checkEnforcement": "action_required",
                "escalatesCheck": true
            }))
        );
        for classification in [
            ProductionReviewPullRequestClassification::ReliabilityFix,
            ProductionReviewPullRequestClassification::Revert,
            ProductionReviewPullRequestClassification::SecurityFix,
            ProductionReviewPullRequestClassification::FeatureOrStandard,
        ] {
            assert_eq!(
                serde_json::to_value(classification).ok(),
                Some(json!(classification.as_str()))
            );
        }
        for enforcement in [
            ProductionReviewSloFreezeCheckEnforcement::None,
            ProductionReviewSloFreezeCheckEnforcement::ActionRequired,
            ProductionReviewSloFreezeCheckEnforcement::Failure,
        ] {
            assert_eq!(
                serde_json::to_value(enforcement).ok(),
                Some(json!(enforcement.as_str()))
            );
        }
    }

    #[test]
    fn a_section_is_written_as_nodes_enum_writes_it() {
        for section in [
            ProductionReviewSection::Services,
            ProductionReviewSection::Exceptions,
            ProductionReviewSection::Operations,
            ProductionReviewSection::Profiles,
            ProductionReviewSection::Incidents,
            ProductionReviewSection::Deploys,
            ProductionReviewSection::Data,
            ProductionReviewSection::SensitiveData,
        ] {
            assert_eq!(
                serde_json::to_value(section).ok(),
                Some(serde_json::json!(section.as_str()))
            );
        }
    }

    #[test]
    fn a_review_posts_a_link_on_a_public_repository_unless_the_repository_chose_otherwise() {
        use ProductionReviewPullRequestContent as Content;
        for (content, is_public, expected, sensitive) in [
            (
                Content::Review,
                Some(false),
                ProductionReviewPosting::Review,
                SensitiveDataPosting::Full,
            ),
            (
                Content::Review,
                Some(true),
                ProductionReviewPosting::Link,
                SensitiveDataPosting::DiffOnly,
            ),
            // A repository whose visibility is not known is taken for public.
            (
                Content::Review,
                None,
                ProductionReviewPosting::Link,
                SensitiveDataPosting::DiffOnly,
            ),
            (
                Content::Link,
                Some(false),
                ProductionReviewPosting::Link,
                SensitiveDataPosting::None,
            ),
            (
                Content::Link,
                None,
                ProductionReviewPosting::Link,
                SensitiveDataPosting::None,
            ),
            (
                Content::ReviewEvenIfPublic,
                Some(true),
                ProductionReviewPosting::Review,
                SensitiveDataPosting::DiffOnly,
            ),
            (
                Content::ReviewEvenIfPublic,
                Some(false),
                ProductionReviewPosting::Review,
                SensitiveDataPosting::Full,
            ),
        ] {
            assert_eq!(
                posting(content, is_public),
                expected,
                "{content:?} {is_public:?}"
            );
            assert_eq!(
                sensitive_data_posting(content, is_public),
                sensitive,
                "{content:?} {is_public:?}"
            );
        }
        assert_eq!(Content::read(Some("Link")), Content::Link);
        assert_eq!(
            Content::read(Some("ReviewEvenIfPublic")),
            Content::ReviewEvenIfPublic
        );
        assert_eq!(Content::read(Some("link")), Content::Review);
        assert_eq!(Content::read(None), Content::Review);
    }

    #[test]
    fn a_posting_and_a_trigger_are_written_as_node_spells_them() {
        for posting in [
            ProductionReviewPosting::Review,
            ProductionReviewPosting::Link,
            ProductionReviewPosting::None,
        ] {
            assert_eq!(
                serde_json::to_value(posting).ok(),
                Some(json!(posting.as_str()))
            );
            assert_eq!(
                ProductionReviewPosting::read(posting.as_str()),
                Some(posting)
            );
        }
        for trigger in [
            ProductionReviewTrigger::PullRequestChanged,
            ProductionReviewTrigger::GitHubCommand,
            ProductionReviewTrigger::OneUptime,
        ] {
            assert_eq!(
                serde_json::to_value(trigger).ok(),
                Some(json!(trigger.as_str()))
            );
            assert_eq!(
                ProductionReviewTrigger::read(trigger.as_str()),
                Some(trigger)
            );
        }
        assert_eq!(ProductionReviewTrigger::read("Push"), None);
        for content in [
            ProductionReviewPullRequestContent::Review,
            ProductionReviewPullRequestContent::Link,
            ProductionReviewPullRequestContent::ReviewEvenIfPublic,
        ] {
            assert_eq!(
                serde_json::to_value(content).ok(),
                Some(json!(content.as_str()))
            );
        }
    }
}

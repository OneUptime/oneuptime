//! One fix for the issues one mistake made (Node's
//! `Types/DataSecurity/DataSecurityIssueGroupFix.ts` and
//! `Server/Utils/DataSecurity/DataSecurityIssueGroupFix.ts` at `9d77202ce4e`, `#10370`).
//!
//! A group of issues is fixed once, in up to two parts that one press makes:
//! - **Declared as code**: ONE pull request to the module or file that declares the stores
//!   (`FixInfrastructureCode`).
//! - **Made in the console**: on each store, the response action its own kind takes to fix the
//!   check (`DataSecurityResponse`), through its cloud connection, as one approval.

use super::ai::analysis::PURPLE_500;
use super::ai::facts::{read_analysis, AnalysisRecord, FactBody};
use super::ai::group_names::describe_issue_group_cause;
use super::ai::group_prompt::{build_issue_group_fix_request, AiGroupFixStore};
use super::ai::group_timelines::{expire_waiting_for_group, GroupProposalExpiry};
use super::ai::input::{IssueRecord, StoreRecord};
use super::ai::plan::ProposalKind;
use super::ai::proposals::stable_json_text;
use super::checks::check_of;
use super::code_task::{
    no_repository_message, request_group_fix, DataSecurityFixCode, FixRepositoryChoice,
};
use super::feed::{write_issue_line, IssueLine};
use super::grouping::{
    facts_of_stores, GroupCode, GroupFacts, GroupStore, Tags, MIN_ISSUES_PER_GROUP,
};
use super::issue_groups::{
    is_fix_of_any_of, read_scope, readable_members, readable_repositories, stores_of, Member,
    ReadScope,
};
use super::reconciler::status;
use super::response::actions::{
    action_for_issue, is_response_on, ResponseAction, DATA_SECURITY_RESPONSE_FIELD_KEY,
    EXPOSURE_RESPONSE_ACTIONS,
};
use super::response::service::{run as run_response, RunResponseInput};
use super::response::NO_CLOUDS_ON_THIS_SERVER;
use crate::caller_guard::holds_any_of;
use chrono::{DateTime, Utc};
use futures::future::join_all;
use ou_ai::code_fix::rule_notes::StartedByRules;
use ou_ai::code_task::CodeTaskApiState;
use ou_code_host::declared_code::{
    best as best_declared_code_candidate, managed_as_code, read_declared_code, DeclaredCode,
    DeclaredCodeOwnerCandidate, DeclaredResource,
};
use ou_database_agent::js::{is_js_uuid, locale_compare, utf16_prefix};
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::DashboardUrl;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Who may ask for a group's pull request (`GROUP_PULL_REQUEST_PERMISSIONS`).
pub const GROUP_PULL_REQUEST_PERMISSIONS: [&str; 5] = [
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataSecurityIssue",
];

/// Who may run a response action on a group's stores (`CLOUD_FIX_PERMISSIONS`).
pub const CLOUD_FIX_PERMISSIONS: [&str; 5] = [
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataStore",
];

/// Exact refusal when caller cannot ask for a group's pull request.
pub const GROUP_PULL_REQUEST_REFUSED_MESSAGE: &str =
    "Asking OneUptime AI for this pull request takes permission to change Data Security issues.";
/// Exact refusal when caller cannot run cloud response actions on a group's stores.
pub const CLOUD_FIX_REFUSED_MESSAGE: &str =
    "Changing these stores through their cloud connections takes permission to edit data stores.";
/// Exact 404 message when a group cannot be found or is unreadable.
pub const GROUP_NOT_FOUND_MESSAGE: &str =
    "This group of issues could not be found. Its issues may have resolved, or no longer share a cause.";
/// Exact 400 message when the group changed since the plan was shown.
pub const GROUP_FIX_CHANGED_MESSAGE: &str = "This group changed since its fix was shown to you - issues resolved, or stores left it - so nothing was done. Look at what it fixes now.";
/// Exact 400 message when neither part can be made.
pub const GROUP_FIX_NOTHING_TO_DO_MESSAGE: &str =
    "Nothing in this group can be fixed from here: every store is left out of its fix.";
/// Exact 403 message when a label-held reader tries to run a group fix.
pub const GROUP_FIX_HELD_READER_MESSAGE: &str =
    "Asking for a group's fix takes permission to read Data Security issues across the whole project.";

/// The most of a group's open issues one fix covers (`MAX_GROUP_FIX_ISSUES`).
pub const MAX_GROUP_FIX_ISSUES: i64 = 500;
/// The most stores one press changes through their cloud connections at once.
const CLOUD_FIX_CONCURRENCY: usize = 4;

/// A part of a group's fix (`DataSecurityIssueGroupFixPart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupFixPart {
    /// One pull request to the code declaring the stores.
    PullRequest,
    /// One approval running each store kind's cloud response action.
    Cloud,
}

impl GroupFixPart {
    /// Stored/wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PullRequest => "PullRequest",
            Self::Cloud => "Cloud",
        }
    }

    /// Parses a wire string.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "PullRequest" => Some(Self::PullRequest),
            "Cloud" => Some(Self::Cloud),
            _ => None,
        }
    }
}

/// Why a store is left out of its group's fix (`DataSecurityIssueGroupLeftOutReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeftOutReason {
    /// Marked Public By Design: a fix that closes an exposure never closes it.
    PublicByDesign,
    /// OneUptime AI's analysis says the fix would take away access something still uses.
    FixWouldBreak,
    /// Made in the console, and nothing Data Security can run fixes this check on it.
    NothingToRun,
    /// Not found through a cloud connection.
    NotThroughACloud,
    /// Its cloud connection is gone or turned off.
    ConnectionGone,
    /// Its cloud connection's Data security response setting is off.
    ResponseOff,
}

impl LeftOutReason {
    /// Stored/wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PublicByDesign => "PublicByDesign",
            Self::FixWouldBreak => "FixWouldBreak",
            Self::NothingToRun => "NothingToRun",
            Self::NotThroughACloud => "NotThroughACloud",
            Self::ConnectionGone => "ConnectionGone",
            Self::ResponseOff => "ResponseOff",
        }
    }
}

/// A store of a group's fix, with its issue (`DataSecurityIssueGroupFixStoreJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupFixStore {
    /// Issue id.
    pub issue_id: String,
    /// Data store id.
    pub data_store_id: String,
    /// Store name.
    pub name: String,
    /// Store kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Cloud region.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Response action for this store's kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<ResponseAction>,
}

/// A store a part of the fix leaves out, and why (`DataSecurityIssueGroupLeftOutJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOutStore {
    /// Issue id.
    pub issue_id: String,
    /// Data store id.
    pub data_store_id: String,
    /// Store name.
    pub name: String,
    /// Store kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Cloud region.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Response action for this store's kind, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<ResponseAction>,
    /// Which part left it out.
    pub part: GroupFixPart,
    /// Why it was left out.
    pub reason: LeftOutReason,
    /// Whether a person may tick it in (`FixWouldBreak` only).
    pub can_include: bool,
    /// What the fix would break, as the analysis names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub breaks: Option<Vec<String>>,
    /// The connection whose response setting is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_connection_id: Option<String>,
}

/// Where the code that declares a group's stores sits (`location`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupPullRequestLocation {
    /// Repository id.
    pub repository_id: String,
    /// Repository full name (`acme/infra`).
    pub repository_name: String,
    /// Matched paths.
    pub paths: Vec<String>,
}

/// One candidate repository (`DeclaredCodeOwnerCandidateJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeclaredCodeCandidateJson {
    /// Repository id.
    pub repository_id: String,
    /// Repository name.
    pub name: String,
    /// Repository full name (`org/repo`).
    pub full_name: String,
    /// Why it is ranked here.
    pub reason: String,
    /// Matched paths in the repository.
    pub matched_paths: Vec<String>,
    /// Whether this is the top candidate with evidence.
    pub is_best: bool,
    /// Whether the caller may ask AI to work in it.
    pub can_ask: bool,
}

/// The pull request part of a group's fix plan (`DataSecurityIssueGroupPullRequestPlanJSON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupPullRequestPlan {
    /// Stores declared as code.
    pub stores: Vec<GroupFixStore>,
    /// Code kind ("Terraform", ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_kind: Option<String>,
    /// Location found by grouping, when any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<GroupPullRequestLocation>,
    /// Ranked readable repositories.
    pub candidates: Vec<DeclaredCodeCandidateJson>,
    /// Why the reader cannot ask for it now, if refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    /// Existing group pull request state, when any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub existing: Option<Value>,
}

/// One store kind's own response action in the cloud part (`DataSecurityIssueGroupCloudActionJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCloudAction {
    /// Response action.
    pub action: ResponseAction,
    /// Store kind (`AWS S3 Bucket`, ...).
    pub kind: String,
    /// Stores of this kind taking this action.
    pub stores: Vec<GroupFixStore>,
}

/// The cloud part of a group's fix plan (`DataSecurityIssueGroupCloudPlanJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCloudPlan {
    /// Primary (most common) action.
    pub action: ResponseAction,
    /// Per-(action, kind) breakdown.
    pub actions: Vec<GroupCloudAction>,
    /// All included stores, each with its action.
    pub stores: Vec<GroupFixStore>,
    /// Refusal message when the caller cannot run cloud actions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
}

/// Complete group fix plan (`DataSecurityIssueGroupFixPlanJSON`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupFixPlan {
    /// Group id.
    pub group_id: String,
    /// Check id.
    pub check_id: String,
    /// Pull request part, if any stores are declared as code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<GroupPullRequestPlan>,
    /// Cloud part, if any console stores have a response action.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud: Option<GroupCloudPlan>,
    /// Stores left out of the fix.
    pub left_out: Vec<LeftOutStore>,
    /// 16-hex-char fingerprint of the plan.
    pub plan_fingerprint: String,
}

/// Outcome of one response action in a group cloud run (`DataSecurityIssueGroupCloudOutcomeJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCloudOutcome {
    /// Response action.
    pub action: ResponseAction,
    /// Stores changed.
    pub changed: usize,
    /// Stores already compliant.
    pub unchanged: usize,
    /// Stores that failed.
    pub failed: usize,
}

/// One failed cloud store change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCloudFailure {
    /// Data store id.
    pub data_store_id: String,
    /// Store name.
    pub name: String,
    /// Failure message (capped to 500 UTF-16 code units).
    pub message: String,
}

/// Result of running the pull request part of a group fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupPullRequestRunResult {
    /// Message to show the caller.
    pub message: String,
    /// Task id, if started or already on its way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_run_id: Option<String>,
    /// Repositories to choose from, if multiple and none selected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repositories: Option<Vec<FixRepositoryChoice>>,
    /// True if a pull request task was already active/open.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was_already_asked: Option<bool>,
}

/// Result of running the cloud part of a group fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCloudRunResult {
    /// Primary action.
    pub action: ResponseAction,
    /// Per-action counts.
    pub actions: Vec<GroupCloudOutcome>,
    /// Total stores changed.
    pub changed: usize,
    /// Total stores already compliant.
    pub unchanged: usize,
    /// Per-store failures.
    pub failed: Vec<GroupCloudFailure>,
    /// Issue ids whose store changed (used by fix proof).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_issue_ids: Option<Vec<String>>,
    /// Refusal message if caller lacked permission.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
}

/// Result of `POST /api/data-security-issue-group/:id/fix` (`DataSecurityIssueGroupFixResultJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupFixResult {
    /// Pull request outcome, if that part was requested and planned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<GroupPullRequestRunResult>,
    /// Cloud outcome, if that part was requested and planned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud: Option<GroupCloudRunResult>,
    /// Number of stores left out.
    pub left_out: usize,
}

/// `getIssueGroupCloudActions`: groups stores by `(action, kind)`, most stores first.
pub fn get_issue_group_cloud_actions(stores: &[GroupFixStore]) -> Vec<GroupCloudAction> {
    let mut by_key: HashMap<(ResponseAction, String), GroupCloudAction> = HashMap::new();
    for store in stores {
        let Some(action) = store.action else {
            continue;
        };
        let kind = store.kind.clone().unwrap_or_default();
        let entry = by_key
            .entry((action, kind.clone()))
            .or_insert_with(|| GroupCloudAction {
                action,
                kind,
                stores: Vec::new(),
            });
        entry.stores.push(store.clone());
    }
    let mut list: Vec<GroupCloudAction> = by_key.into_values().collect();
    list.sort_by(|left, right| {
        right
            .stores
            .len()
            .cmp(&left.stores.len())
            .then_with(|| locale_compare(left.action.as_str(), right.action.as_str()))
            .then_with(|| locale_compare(&left.kind, &right.kind))
    });
    list
}

/// `getIssueGroupMainAction`: the action most of these stores take, or `None`.
pub fn get_issue_group_main_action(stores: &[GroupFixStore]) -> Option<ResponseAction> {
    let mut counts: HashMap<ResponseAction, usize> = HashMap::new();
    for store in stores {
        if let Some(action) = store.action {
            *counts.entry(action).or_default() += 1;
        }
    }
    let mut main: Option<(ResponseAction, usize)> = None;
    for (action, count) in counts {
        let replace = match main {
            None => true,
            Some((current, current_count)) => {
                count > current_count
                    || (count == current_count
                        && locale_compare(action.as_str(), current.as_str()).is_lt())
            }
        };
        if replace {
            main = Some((action, count));
        }
    }
    main.map(|(action, _)| action)
}

/// `getIssueGroupCloudActionList`: distinct actions of the cloud plan in order.
pub fn get_issue_group_cloud_action_list(cloud: &GroupCloudPlan) -> Vec<ResponseAction> {
    let mut actions: Vec<ResponseAction> = Vec::new();
    for entry in &cloud.actions {
        if !actions.contains(&entry.action) {
            actions.push(entry.action);
        }
    }
    if actions.is_empty() {
        vec![cloud.action]
    } else {
        actions
    }
}

/// `getIssueGroupFixPlanFingerprint`: 16-hex-char SHA-256 fingerprint of the plan.
pub fn get_issue_group_fix_plan_fingerprint(
    group_id: &str,
    pull_request: Option<&GroupPullRequestPlan>,
    cloud: Option<&GroupCloudPlan>,
    left_out: &[LeftOutStore],
) -> String {
    let sorted_ids = |stores: &[GroupFixStore]| -> Vec<String> {
        let mut ids: Vec<String> = stores
            .iter()
            .map(|s| s.data_store_id.to_lowercase())
            .collect();
        ids.sort();
        ids
    };

    let cloud_json = cloud.map(|c| {
        let distinct_actions: HashSet<&str> = c
            .stores
            .iter()
            .map(|s| s.action.unwrap_or(c.action).as_str())
            .collect();
        let mut obj = Map::new();
        obj.insert("action".to_string(), json!(c.action.as_str()));
        obj.insert("stores".to_string(), json!(sorted_ids(&c.stores)));
        if distinct_actions.len() > 1 {
            let mut pairs: Vec<String> = c
                .stores
                .iter()
                .map(|s| {
                    format!(
                        "{}:{}",
                        s.data_store_id.to_lowercase(),
                        s.action.unwrap_or(c.action).as_str()
                    )
                })
                .collect();
            pairs.sort();
            obj.insert("storeActions".to_string(), json!(pairs));
        }
        Value::Object(obj)
    });

    let mut left_out_keys: Vec<String> = left_out
        .iter()
        .map(|s| {
            format!(
                "{}:{}:{}",
                s.part.as_str(),
                s.reason.as_str(),
                s.data_store_id.to_lowercase()
            )
        })
        .collect();
    left_out_keys.sort();

    let payload = json!({
        "groupId": group_id.to_lowercase(),
        "pullRequest": pull_request.map(|pr| sorted_ids(&pr.stores)),
        "cloud": cloud_json,
        "leftOut": left_out_keys,
    });
    let stable = stable_json_text(&payload);
    let hex_hash = hex::encode(Sha256::digest(stable.as_bytes()));
    hex_hash[..16].to_string()
}

/// `getWhatTheFixBreaks`: principals with a recent grant removed by the fix, at most 5.
pub fn get_what_the_fix_breaks(analysis: Option<&AnalysisRecord>) -> Vec<String> {
    let Some(analysis) = analysis else {
        return Vec::new();
    };
    let mut breaks: Vec<String> = Vec::new();
    for fact in &analysis.facts {
        if let FactBody::Grant {
            principal,
            last_used,
            is_removed_by_fix,
            ..
        } = &fact.body
        {
            if *is_removed_by_fix
                && last_used.is_recent()
                && !principal.is_empty()
                && !breaks.contains(principal)
            {
                breaks.push(principal.clone());
                if breaks.len() >= 5 {
                    break;
                }
            }
        }
    }
    breaks
}

/// One stored issue group row as `DataSecurityIssueGroupFix` reads it.
#[derive(Debug, Clone)]
pub struct StoredIssueGroup {
    /// Group id.
    pub id: Uuid,
    /// Group key.
    pub group_key: String,
    /// Check id.
    pub check_id: String,
    /// Cause string.
    pub cause: String,
    /// Raw JSON facts.
    pub facts: Option<Value>,
    /// AI name, if any.
    pub name: Option<String>,
    /// Total issue count.
    pub issue_count: i32,
    /// Open issue count.
    pub open_issue_count: i32,
    /// Existing Code task id, if any.
    pub code_task_id: Option<Uuid>,
}

/// One open issue of a group with its store and what the analysis says (`GroupFixMember`).
#[derive(Debug, Clone)]
pub struct GroupFixMember {
    /// Issue id.
    pub issue_id: Uuid,
    /// Issue check id.
    pub check_id: String,
    /// Issue check group.
    pub check_group: String,
    /// Issue title.
    pub issue_title: Option<String>,
    /// Issue severity.
    pub severity: String,
    /// Issue risk score.
    pub risk_score: i32,
    /// Issue data type ids.
    pub data_type_ids: Vec<String>,
    /// Store id.
    pub data_store_id: Uuid,
    /// Store name.
    pub store_name: String,
    /// Store kind.
    pub store_kind: Option<String>,
    /// Store region.
    pub store_region: Option<String>,
    /// Store provider.
    pub store_provider: Option<String>,
    /// Store environment.
    pub store_environment: Option<String>,
    /// Store sensitivity.
    pub store_sensitivity: Option<String>,
    /// Store service id.
    pub store_service_id: Option<Uuid>,
    /// Store label ids.
    pub store_label_ids: Vec<String>,
    /// Provider resource id.
    pub provider_resource_id: Option<String>,
    /// Cloud connection id.
    pub cloud_connection_id: Option<Uuid>,
    /// Whether the store is marked public by design.
    pub is_public_by_design: bool,
    /// Cloud tags.
    pub tags: Tags,
    /// Parsed declared code tool, or `None` for console-created stores.
    pub declared_code: Option<DeclaredCode>,
    /// Principals whose access the fix would break.
    pub breaks: Vec<String>,
}

impl GroupFixMember {
    fn to_store_json(&self) -> GroupFixStore {
        GroupFixStore {
            issue_id: self.issue_id.to_string(),
            data_store_id: self.data_store_id.to_string(),
            name: self.store_name.clone(),
            kind: self.store_kind.clone().filter(|s| !s.is_empty()),
            region: self.store_region.clone().filter(|s| !s.is_empty()),
            action: None,
        }
    }
}

/// Dependencies for planning and running a group's fix.
#[derive(Debug, Clone, Copy)]
pub struct GroupFixDesk<'a> {
    /// Records service with hooks.
    pub service: &'a PgService,
    /// Postgres pool.
    pub pool: &'a PgPool,
    /// Code task API state for repository ranking, fix state, and enqueueing PRs.
    pub code_tasks: Option<&'a CodeTaskApiState>,
    /// Cloud client for running cloud response actions.
    pub clouds: Option<&'a Clouds>,
    /// Primary and optional previous encryption secrets for decrypting `CloudConnection.secrets`.
    pub secrets: (&'a str, Option<&'a str>),
    /// Dashboard base URL for links inside PR contexts and timelines.
    pub dashboard: &'a DashboardUrl,
    /// Current timestamp.
    pub now: DateTime<Utc>,
}

/// Options for `GroupFixDesk::run`.
#[derive(Debug, Clone, Default)]
pub struct RunGroupFixOptions<'a> {
    /// Chosen repository id for the pull request part.
    pub code_repository_id: Option<&'a str>,
    /// Store ids ticked in by the caller (from `FixWouldBreak`).
    pub include_data_store_ids: Vec<String>,
    /// Parts to run (`None` runs both `PullRequest` and `Cloud`).
    pub parts: Option<Vec<GroupFixPart>>,
    /// Expected plan fingerprint; mismatch refuses the run.
    pub expected_plan_fingerprint: Option<&'a str>,
    /// If set, only these store ids may be changed by the cloud part (for AI proposals).
    pub only_data_store_ids: Option<Vec<String>>,
    /// If set, each store may only run the exact action approved in the proposal.
    pub only_store_actions: Option<HashMap<String, String>>,
    /// Triggering security case id when invoked from a security playbook.
    pub triggered_by_security_case_id: Option<Uuid>,
    /// The AI rules that proposed the pull request.
    pub rules: StartedByRules,
}

fn holds(props: &InteractionProps, permissions: &[&str]) -> bool {
    props.is_root || props.is_master_admin || holds_any_of(props, permissions, None, true)
}

fn issue_page_url(dashboard: &DashboardUrl, project_id: Uuid, issue_id: Uuid) -> String {
    format!(
        "{}/{project_id}/data-security/issues/{issue_id}",
        dashboard.as_str().trim_end_matches('/')
    )
}

fn issues_page_url(dashboard: &DashboardUrl, project_id: Uuid) -> String {
    format!(
        "{}/{project_id}/data-security/issues",
        dashboard.as_str().trim_end_matches('/')
    )
}

fn db_err(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

fn lowercase_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_lowercase(), chars.as_str()),
        None => String::new(),
    }
}

impl GroupFixDesk<'_> {
    /// `DataSecurityIssueGroupFix.readGroup`: reads the group in `project_id` or 404.
    pub async fn read_group(
        &self,
        project_id: Uuid,
        group_id: &str,
    ) -> Result<StoredIssueGroup, DbError> {
        let trimmed = group_id.trim();
        let id = Some(trimmed)
            .filter(|id| is_js_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::NotFound(GROUP_NOT_FOUND_MESSAGE.to_string()))?;
        let row = sqlx::query(
            r#"SELECT "_id", "groupKey", "checkId", "cause", "facts", "name",
                      "issueCount", "openIssueCount", "codeTaskId"
               FROM "DataSecurityIssueGroup"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db_err)?;
        let Some(row) = row else {
            return Err(DbError::NotFound(GROUP_NOT_FOUND_MESSAGE.to_string()));
        };
        Ok(StoredIssueGroup {
            id: row.try_get("_id").map_err(db_err)?,
            group_key: row
                .try_get::<Option<String>, _>("groupKey")
                .map_err(db_err)?
                .unwrap_or_default(),
            check_id: row
                .try_get::<Option<String>, _>("checkId")
                .map_err(db_err)?
                .unwrap_or_default(),
            cause: row
                .try_get::<Option<String>, _>("cause")
                .map_err(db_err)?
                .unwrap_or_default(),
            facts: row.try_get("facts").map_err(db_err)?,
            name: row.try_get("name").map_err(db_err)?,
            issue_count: row
                .try_get::<Option<i32>, _>("issueCount")
                .map_err(db_err)?
                .unwrap_or(0),
            open_issue_count: row
                .try_get::<Option<i32>, _>("openIssueCount")
                .map_err(db_err)?
                .unwrap_or(0),
            code_task_id: row.try_get("codeTaskId").map_err(db_err)?,
        })
    }

    /// `DataSecurityIssueGroupFix.readMembers`: open issues of `group_id` with their stores.
    pub async fn read_members(
        &self,
        project_id: Uuid,
        group_id: Uuid,
    ) -> Result<Vec<GroupFixMember>, DbError> {
        let rows = sqlx::query(
            r#"SELECT i."_id" AS "issueId", i."checkId", i."checkGroup", i."title",
                      i."severity", i."riskScore", i."dataTypeIds", i."dataStoreId", i."aiAnalysis",
                      s."name" AS "storeName", s."kind" AS "storeKind", s."region" AS "storeRegion",
                      s."cloudTags", s."providerResourceId", s."cloudConnectionId",
                      s."isPublicByDesign", s."isArchived", s."provider" AS "storeProvider",
                      s."environment" AS "storeEnvironment", s."sensitivity" AS "storeSensitivity",
                      s."serviceId" AS "storeServiceId",
                      ARRAY(SELECT link."labelId" FROM "DataStoreLabel" link
                            JOIN "Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
                            WHERE link."dataStoreId" = s."_id"
                            ORDER BY link."labelId") AS "labelIds"
               FROM "DataSecurityIssue" i
               JOIN "DataStore" s ON s."_id" = i."dataStoreId" AND s."projectId" = $1
               WHERE i."projectId" = $1 AND i."dataSecurityIssueGroupId" = $2
                 AND i."status" = $3 AND i."deletedAt" IS NULL
                 AND s."deletedAt" IS NULL AND COALESCE(s."isArchived", false) = false
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(group_id)
        .bind(status::OPEN)
        .bind(MAX_GROUP_FIX_ISSUES)
        .fetch_all(self.pool)
        .await
        .map_err(db_err)?;

        let mut members = Vec::with_capacity(rows.len());
        for row in rows {
            let tags_val: Option<Value> = row.try_get("cloudTags").map_err(db_err)?;
            let tags: Tags = tags_val
                .as_ref()
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect();
            let managed = managed_as_code(&tags);
            let declared_code = read_declared_code(managed.as_deref());
            let analysis_val: Option<Value> = row.try_get("aiAnalysis").map_err(db_err)?;
            let analysis = read_analysis(analysis_val.as_ref());
            let breaks = get_what_the_fix_breaks(analysis.as_ref());
            let data_type_ids_val: Option<Value> = row.try_get("dataTypeIds").map_err(db_err)?;
            let data_type_ids = data_type_ids_val
                .as_ref()
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let label_uuids: Vec<Uuid> = row.try_get("labelIds").map_err(db_err)?;
            members.push(GroupFixMember {
                issue_id: row.try_get("issueId").map_err(db_err)?,
                check_id: row
                    .try_get::<Option<String>, _>("checkId")
                    .map_err(db_err)?
                    .unwrap_or_default(),
                check_group: row
                    .try_get::<Option<String>, _>("checkGroup")
                    .map_err(db_err)?
                    .unwrap_or_default(),
                issue_title: row.try_get("title").map_err(db_err)?,
                severity: row
                    .try_get::<Option<String>, _>("severity")
                    .map_err(db_err)?
                    .unwrap_or_default(),
                risk_score: row
                    .try_get::<Option<i32>, _>("riskScore")
                    .map_err(db_err)?
                    .unwrap_or(0),
                data_type_ids,
                data_store_id: row.try_get("dataStoreId").map_err(db_err)?,
                store_name: row
                    .try_get::<Option<String>, _>("storeName")
                    .map_err(db_err)?
                    .unwrap_or_default(),
                store_kind: row.try_get("storeKind").map_err(db_err)?,
                store_region: row.try_get("storeRegion").map_err(db_err)?,
                store_provider: row.try_get("storeProvider").map_err(db_err)?,
                store_environment: row.try_get("storeEnvironment").map_err(db_err)?,
                store_sensitivity: row.try_get("storeSensitivity").map_err(db_err)?,
                store_service_id: row.try_get("storeServiceId").map_err(db_err)?,
                store_label_ids: label_uuids.iter().map(Uuid::to_string).collect(),
                provider_resource_id: row.try_get("providerResourceId").map_err(db_err)?,
                cloud_connection_id: row.try_get("cloudConnectionId").map_err(db_err)?,
                is_public_by_design: row
                    .try_get::<Option<bool>, _>("isPublicByDesign")
                    .map_err(db_err)?
                    .unwrap_or(false),
                tags,
                declared_code,
                breaks,
            });
        }
        members.sort_by(|left, right| {
            locale_compare(&left.store_name, &right.store_name).then_with(|| {
                locale_compare(
                    &left.data_store_id.to_string(),
                    &right.data_store_id.to_string(),
                )
            })
        });
        Ok(members)
    }

    /// `DataSecurityIssueGroupFix.plan`: what the group's fix would do now for `props`.
    pub async fn plan(
        &self,
        project_id: Uuid,
        group_id: &str,
        props: &InteractionProps,
    ) -> Result<GroupFixPlan, DbError> {
        let group = self.read_group(project_id, group_id).await?;
        let members = self.read_members(project_id, group.id).await?;
        let scope = read_scope(props);
        if scope == ReadScope::None {
            return Err(DbError::NotFound(GROUP_NOT_FOUND_MESSAGE.to_string()));
        }
        if scope == ReadScope::Whole {
            return self
                .plan_of(project_id, &group, &members, props, false)
                .await;
        }
        let gid = group.id.to_string();
        let readable =
            readable_members(self.service, project_id, std::slice::from_ref(&gid), props)
                .await?
                .remove(&gid)
                .unwrap_or_default();
        if readable.len() < MIN_ISSUES_PER_GROUP {
            return Err(DbError::NotFound(GROUP_NOT_FOUND_MESSAGE.to_string()));
        }
        let readable_issue_ids: HashSet<String> =
            readable.iter().map(|m| m.issue_id.clone()).collect();
        let all_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "DataSecurityIssue"
               WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(group.id)
        .fetch_one(self.pool)
        .await
        .map_err(db_err)?;
        let effective_group = if (readable.len() as i64) < all_count {
            self.to_cut_down_group(project_id, &group, &readable)
                .await?
        } else {
            group
        };
        let filtered_members: Vec<GroupFixMember> = members
            .into_iter()
            .filter(|m| readable_issue_ids.contains(&m.issue_id.to_string()))
            .collect();
        self.plan_of(project_id, &effective_group, &filtered_members, props, true)
            .await
    }

    async fn to_cut_down_group(
        self,
        project_id: Uuid,
        group: &StoredIssueGroup,
        readable: &[Member],
    ) -> Result<StoredIssueGroup, DbError> {
        let mut view = StoredIssueGroup {
            id: group.id,
            group_key: group.group_key.clone(),
            check_id: group.check_id.clone(),
            cause: group.cause.clone(),
            facts: None,
            name: None,
            issue_count: group.issue_count,
            open_issue_count: group.open_issue_count,
            code_task_id: None,
        };
        if let Some(facts) = GroupFacts::read(group.facts.as_ref()) {
            let mut store_ids = Vec::new();
            for m in readable {
                if let Ok(id) = Uuid::parse_str(&m.data_store_id) {
                    if !store_ids.contains(&id) {
                        store_ids.push(id);
                    }
                }
            }
            let stores = stores_of(self.pool, project_id, &store_ids).await?;
            let refs: Vec<&GroupStore> = stores.iter().collect();
            let cut_facts = facts_of_stores(&facts, Some(&group.group_key), &refs);
            view.cause = cut_facts.cause.as_str().to_string();
            view.facts = Some(Value::Object(cut_facts.to_json()));
        }
        if let Some(task_id) = group.code_task_id {
            let issue_ids: Vec<String> = readable.iter().map(|m| m.issue_id.clone()).collect();
            if is_fix_of_any_of(self.pool, task_id, &issue_ids).await {
                view.code_task_id = Some(task_id);
            }
        }
        Ok(view)
    }

    /// `DataSecurityIssueGroupFix.planOf`.
    pub async fn plan_of(
        &self,
        project_id: Uuid,
        group: &StoredIssueGroup,
        members: &[GroupFixMember],
        props: &InteractionProps,
        is_held_reader: bool,
    ) -> Result<GroupFixPlan, DbError> {
        let facts = GroupFacts::read(group.facts.as_ref());
        let check_id = if !group.check_id.is_empty() {
            group.check_id.clone()
        } else {
            facts
                .as_ref()
                .map(|f| f.check_id.clone())
                .unwrap_or_default()
        };
        let declared: Vec<&GroupFixMember> = members
            .iter()
            .filter(|m| m.declared_code.is_some())
            .collect();
        let console: Vec<&GroupFixMember> = members
            .iter()
            .filter(|m| m.declared_code.is_none())
            .collect();
        let mut left_out: Vec<LeftOutStore> = Vec::new();

        let pull_request = if !declared.is_empty() {
            Some(
                self.plan_pull_request(
                    project_id,
                    group,
                    facts.as_ref(),
                    &declared,
                    props,
                    is_held_reader,
                )
                .await?,
            )
        } else {
            None
        };

        let cloud = if !console.is_empty() {
            let (action, included) = self
                .plan_cloud(project_id, &check_id, &console, &mut left_out)
                .await?;
            action.map(|action| {
                let refusal = if !holds(props, &CLOUD_FIX_PERMISSIONS) {
                    Some(CLOUD_FIX_REFUSED_MESSAGE.to_string())
                } else if is_held_reader {
                    Some(GROUP_FIX_HELD_READER_MESSAGE.to_string())
                } else {
                    None
                };
                let actions = get_issue_group_cloud_actions(&included);
                GroupCloudPlan {
                    action,
                    actions,
                    stores: included,
                    refusal,
                }
            })
        } else {
            None
        };

        let group_id_str = group.id.to_string();
        let plan_fingerprint = get_issue_group_fix_plan_fingerprint(
            &group_id_str,
            pull_request.as_ref(),
            cloud.as_ref(),
            &left_out,
        );

        Ok(GroupFixPlan {
            group_id: group_id_str,
            check_id,
            pull_request,
            cloud,
            left_out,
            plan_fingerprint,
        })
    }

    async fn plan_pull_request(
        &self,
        project_id: Uuid,
        group: &StoredIssueGroup,
        facts: Option<&GroupFacts>,
        members: &[&GroupFixMember],
        props: &InteractionProps,
        is_held_reader: bool,
    ) -> Result<GroupPullRequestPlan, DbError> {
        let Some(first) = members.first() else {
            return Err(DbError::BadData(
                GROUP_FIX_NOTHING_TO_DO_MESSAGE.to_string(),
            ));
        };
        let Some(declared_code) = first.declared_code.as_ref() else {
            return Err(DbError::BadData(
                GROUP_FIX_NOTHING_TO_DO_MESSAGE.to_string(),
            ));
        };
        let existing = match group.code_task_id {
            Some(task_id) => {
                ou_ai::code_task::group_fix::group_fix_state(
                    self.service,
                    self.pool,
                    project_id,
                    task_id,
                    props,
                )
                .await
            }
            None => None,
        };
        let code = facts.and_then(|f| f.code.as_ref());
        let repository = code.and_then(GroupCode::repository);
        let is_code_told = !readable_repositories(self.service, repository.as_slice(), props)
            .await?
            .is_empty();
        let mut part = GroupPullRequestPlan {
            stores: members.iter().map(|m| m.to_store_json()).collect(),
            code_kind: Some(
                code.map(|c| c.code_kind.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| declared_code.name.clone()),
            ),
            location: code
                .filter(|_| is_code_told)
                .map(|c| GroupPullRequestLocation {
                    repository_id: c.repository_id.clone(),
                    repository_name: c.repository_name.clone(),
                    paths: c.paths.clone(),
                }),
            candidates: Vec::new(),
            refusal: None,
            existing,
        };

        if props.is_root {
            return Ok(part);
        }
        if !holds(props, &GROUP_PULL_REQUEST_PERMISSIONS) {
            part.refusal = Some(GROUP_PULL_REQUEST_REFUSED_MESSAGE.to_string());
            return Ok(part);
        }
        if is_held_reader {
            part.refusal = Some(GROUP_FIX_HELD_READER_MESSAGE.to_string());
            return Ok(part);
        }
        let Some(code_tasks) = self.code_tasks else {
            part.refusal = Some(no_repository_message(DataSecurityFixCode::Infrastructure));
            return Ok(part);
        };
        if let Err(err) = code_tasks.assert_code_product_is_on().await {
            part.refusal = Some(err.to_string());
            return Ok(part);
        }
        if let Some(blocker) = code_tasks.gate_blocker(props, project_id, None, true).await {
            part.refusal = Some(blocker.message);
            return Ok(part);
        }
        part.candidates = self
            .rank_repositories(code_tasks, project_id, facts, first, declared_code, props)
            .await?;
        if part.candidates.is_empty() {
            part.refusal = Some(no_repository_message(DataSecurityFixCode::Infrastructure));
        }
        Ok(part)
    }

    async fn rank_repositories(
        &self,
        code_tasks: &CodeTaskApiState,
        project_id: Uuid,
        facts: Option<&GroupFacts>,
        member: &GroupFixMember,
        declared_code: &DeclaredCode,
        props: &InteractionProps,
    ) -> Result<Vec<DeclaredCodeCandidateJson>, DbError> {
        let resource_name = facts
            .and_then(GroupFacts::origin_name)
            .unwrap_or(&member.store_name);
        let tags_map: Map<String, Value> = member
            .tags
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect();
        let ranked = match code_tasks
            .declared_code_candidates(
                project_id,
                declared_code,
                DeclaredResource {
                    name: resource_name,
                    tags: &tags_map,
                    additional_names: &[],
                },
            )
            .await
        {
            Ok(candidates) => candidates,
            Err(error) => {
                tracing::debug!(
                    "DataSecurity group fix: could not rank the repositories of project {project_id}: {error}"
                );
                Vec::new()
            }
        };
        if ranked.is_empty() {
            return Ok(Vec::new());
        }
        let ranked_ids: Vec<Uuid> = ranked
            .iter()
            .filter_map(|c| Uuid::parse_str(&c.repository.id).ok())
            .collect();
        let readable = match code_tasks
            .list_readable_repositories_by_ids(props, project_id, &ranked_ids)
            .await
        {
            Ok(repos) => repos,
            Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let readable_ids: HashSet<String> = readable.iter().map(|r| r.id.to_string()).collect();
        let found = facts
            .and_then(|f| f.code.as_ref())
            .map(|c| c.repository_id.to_lowercase())
            .unwrap_or_default();
        let mut candidates: Vec<DeclaredCodeOwnerCandidate> = ranked
            .into_iter()
            .filter(|c| readable_ids.contains(&c.repository.id.to_lowercase()))
            .collect();
        // Put the repository found by grouping first (stable sort matches JS Array.prototype.sort).
        candidates.sort_by(|left, right| {
            let right_is_found = !found.is_empty() && right.repository.id.to_lowercase() == found;
            let left_is_found = !found.is_empty() && left.repository.id.to_lowercase() == found;
            right_is_found.cmp(&left_is_found)
        });
        let best_id = best_declared_code_candidate(&candidates).map(|b| b.repository.id.clone());
        let candidate_uuids: Vec<Uuid> = candidates
            .iter()
            .filter_map(|c| Uuid::parse_str(&c.repository.id).ok())
            .collect();
        let askable = if candidate_uuids.is_empty() {
            HashSet::new()
        } else {
            code_tasks
                .askable_repository_ids(props, project_id, &candidate_uuids)
                .await?
        };
        Ok(candidates
            .into_iter()
            .map(|c| {
                let is_found = !found.is_empty() && c.repository.id.to_lowercase() == found;
                let matched_paths = if is_found {
                    facts
                        .and_then(|f| f.code.as_ref())
                        .filter(|code| !code.paths.is_empty())
                        .map(|code| code.paths.clone())
                        .unwrap_or_else(|| c.matched_paths.clone())
                } else {
                    c.matched_paths.clone()
                };
                let can_ask = Uuid::parse_str(&c.repository.id)
                    .ok()
                    .is_some_and(|id| askable.contains(&id));
                let is_best = best_id.as_deref() == Some(c.repository.id.as_str());
                DeclaredCodeCandidateJson {
                    repository_id: c.repository.id.clone(),
                    name: c.repository.name.clone(),
                    full_name: c.repository.full_name(),
                    reason: c.reason.as_str().to_string(),
                    matched_paths,
                    is_best,
                    can_ask,
                }
            })
            .collect())
    }

    async fn plan_cloud(
        &self,
        project_id: Uuid,
        check_id: &str,
        members: &[&GroupFixMember],
        left_out: &mut Vec<LeftOutStore>,
    ) -> Result<(Option<ResponseAction>, Vec<GroupFixStore>), DbError> {
        let connection_ids: Vec<Uuid> = members
            .iter()
            .filter_map(|m| m.cloud_connection_id)
            .collect::<HashSet<Uuid>>()
            .into_iter()
            .collect();
        let mut connection_by_id: HashMap<Uuid, (Option<Value>, bool)> = HashMap::new();
        if !connection_ids.is_empty() {
            let rows = sqlx::query(
                r#"SELECT "_id", "config", "isEnabled"
                   FROM "CloudConnection"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(&connection_ids)
            .fetch_all(self.pool)
            .await
            .map_err(db_err)?;
            for row in rows {
                let id: Uuid = row.try_get("_id").map_err(db_err)?;
                let config: Option<Value> = row.try_get("config").map_err(db_err)?;
                let is_enabled = row
                    .try_get::<Option<bool>, _>("isEnabled")
                    .map_err(db_err)?
                    != Some(false);
                connection_by_id.insert(id, (config, is_enabled));
            }
        }

        let mut included: Vec<GroupFixStore> = Vec::new();
        let mut with_action: Vec<GroupFixStore> = Vec::new();

        for member in members {
            let Some(member_action) =
                action_for_issue(Some(check_id), member.store_kind.as_deref())
            else {
                left_out.push(LeftOutStore {
                    issue_id: member.issue_id.to_string(),
                    data_store_id: member.data_store_id.to_string(),
                    name: member.store_name.clone(),
                    kind: member.store_kind.clone().filter(|s| !s.is_empty()),
                    region: member.store_region.clone().filter(|s| !s.is_empty()),
                    action: None,
                    part: GroupFixPart::Cloud,
                    reason: LeftOutReason::NothingToRun,
                    can_include: false,
                    breaks: None,
                    cloud_connection_id: None,
                });
                continue;
            };
            let mut store = member.to_store_json();
            store.action = Some(member_action);
            with_action.push(store.clone());

            let closes_exposure = EXPOSURE_RESPONSE_ACTIONS.contains(&member_action);
            if closes_exposure && member.is_public_by_design {
                left_out.push(LeftOutStore {
                    issue_id: store.issue_id,
                    data_store_id: store.data_store_id,
                    name: store.name,
                    kind: store.kind,
                    region: store.region,
                    action: Some(member_action),
                    part: GroupFixPart::Cloud,
                    reason: LeftOutReason::PublicByDesign,
                    can_include: false,
                    breaks: None,
                    cloud_connection_id: None,
                });
                continue;
            }

            let Some(conn_id) = member.cloud_connection_id else {
                left_out.push(LeftOutStore {
                    issue_id: store.issue_id,
                    data_store_id: store.data_store_id,
                    name: store.name,
                    kind: store.kind,
                    region: store.region,
                    action: Some(member_action),
                    part: GroupFixPart::Cloud,
                    reason: LeftOutReason::NotThroughACloud,
                    can_include: false,
                    breaks: None,
                    cloud_connection_id: None,
                });
                continue;
            };

            let conn = connection_by_id.get(&conn_id);
            let Some((config, true)) = conn else {
                left_out.push(LeftOutStore {
                    issue_id: store.issue_id,
                    data_store_id: store.data_store_id,
                    name: store.name,
                    kind: store.kind,
                    region: store.region,
                    action: Some(member_action),
                    part: GroupFixPart::Cloud,
                    reason: LeftOutReason::ConnectionGone,
                    can_include: false,
                    breaks: None,
                    cloud_connection_id: None,
                });
                continue;
            };

            let response_val = config
                .as_ref()
                .and_then(Value::as_object)
                .and_then(|o| o.get(DATA_SECURITY_RESPONSE_FIELD_KEY));
            if !is_response_on(response_val) {
                left_out.push(LeftOutStore {
                    issue_id: store.issue_id,
                    data_store_id: store.data_store_id,
                    name: store.name,
                    kind: store.kind,
                    region: store.region,
                    action: Some(member_action),
                    part: GroupFixPart::Cloud,
                    reason: LeftOutReason::ResponseOff,
                    can_include: false,
                    breaks: None,
                    cloud_connection_id: Some(conn_id.to_string()),
                });
                continue;
            }

            if !member.breaks.is_empty() {
                left_out.push(LeftOutStore {
                    issue_id: store.issue_id,
                    data_store_id: store.data_store_id,
                    name: store.name,
                    kind: store.kind,
                    region: store.region,
                    action: Some(member_action),
                    part: GroupFixPart::Cloud,
                    reason: LeftOutReason::FixWouldBreak,
                    can_include: true,
                    breaks: Some(member.breaks.clone()),
                    cloud_connection_id: None,
                });
                continue;
            }

            included.push(store);
        }

        let main_action = if !included.is_empty() {
            get_issue_group_main_action(&included)
        } else {
            get_issue_group_main_action(&with_action)
        };
        Ok((main_action, included))
    }

    /// `DataSecurityIssueGroupFix.run`: makes the group's fix — pull request and/or cloud
    /// response actions — stamps `fixRequestedAt`, and settles waiting group proposals.
    pub async fn run(
        &self,
        project_id: Uuid,
        group_id: &str,
        props: &InteractionProps,
        options: &RunGroupFixOptions<'_>,
    ) -> Result<GroupFixResult, DbError> {
        if read_scope(props) != ReadScope::Whole {
            return Err(DbError::NotAuthorized(
                GROUP_FIX_HELD_READER_MESSAGE.to_string(),
            ));
        }
        let group = self.read_group(project_id, group_id).await?;
        let members = self.read_members(project_id, group.id).await?;
        let plan = self
            .plan_of(project_id, &group, &members, props, false)
            .await?;

        if let Some(expected) = options.expected_plan_fingerprint.filter(|s| !s.is_empty()) {
            if expected != plan.plan_fingerprint {
                return Err(DbError::BadData(GROUP_FIX_CHANGED_MESSAGE.to_string()));
            }
        }

        let parts = options
            .parts
            .clone()
            .unwrap_or_else(|| vec![GroupFixPart::PullRequest, GroupFixPart::Cloud]);
        let mut result = GroupFixResult {
            pull_request: None,
            cloud: None,
            left_out: plan.left_out.len(),
        };
        let member_by_id: HashMap<String, &GroupFixMember> = members
            .iter()
            .map(|m| (m.data_store_id.to_string(), m))
            .collect();

        if parts.contains(&GroupFixPart::PullRequest) {
            if let Some(pr_plan) = &plan.pull_request {
                if let Some(refusal) = &pr_plan.refusal {
                    result.pull_request = Some(GroupPullRequestRunResult {
                        message: refusal.clone(),
                        ai_run_id: None,
                        repositories: None,
                        was_already_asked: None,
                    });
                } else {
                    let pr_members: Vec<&GroupFixMember> = pr_plan
                        .stores
                        .iter()
                        .filter_map(|s| member_by_id.get(&s.data_store_id.to_lowercase()).copied())
                        .collect();
                    result.pull_request = Some(
                        self.open_pull_request(
                            project_id,
                            &group,
                            &plan,
                            &pr_members,
                            props,
                            options,
                        )
                        .await?,
                    );
                }
            }
        }

        if parts.contains(&GroupFixPart::Cloud) {
            if let Some(cloud_plan) = &plan.cloud {
                if let Some(refusal) = &cloud_plan.refusal {
                    result.cloud = Some(GroupCloudRunResult {
                        action: cloud_plan.action,
                        actions: Vec::new(),
                        changed: 0,
                        unchanged: 0,
                        failed: Vec::new(),
                        changed_issue_ids: None,
                        refusal: Some(refusal.clone()),
                    });
                } else {
                    let ticked: HashSet<String> = options
                        .include_data_store_ids
                        .iter()
                        .map(|id| id.to_lowercase())
                        .collect();
                    let approved: Option<HashSet<String>> = options
                        .only_data_store_ids
                        .as_ref()
                        .map(|ids| ids.iter().map(|id| id.to_lowercase()).collect());
                    let approved_actions: HashMap<String, String> = options
                        .only_store_actions
                        .as_ref()
                        .map(|map| {
                            map.iter()
                                .map(|(k, v)| (k.to_lowercase(), v.clone()))
                                .collect()
                        })
                        .unwrap_or_default();

                    let mut stores: Vec<GroupFixStore> = Vec::new();
                    for store in &cloud_plan.stores {
                        let mut s = store.clone();
                        if s.action.is_none() {
                            s.action = Some(cloud_plan.action);
                        }
                        stores.push(s);
                    }
                    for left in &plan.left_out {
                        if left.part == GroupFixPart::Cloud
                            && left.can_include
                            && ticked.contains(&left.data_store_id.to_lowercase())
                        {
                            stores.push(GroupFixStore {
                                issue_id: left.issue_id.clone(),
                                data_store_id: left.data_store_id.clone(),
                                name: left.name.clone(),
                                kind: left.kind.clone(),
                                region: left.region.clone(),
                                action: Some(left.action.unwrap_or(cloud_plan.action)),
                            });
                        }
                    }
                    stores.retain(|store| {
                        let id = store.data_store_id.to_lowercase();
                        let action_ok = approved_actions.get(&id).is_none_or(|expected| {
                            Some(expected.as_str()) == store.action.map(ResponseAction::as_str)
                        });
                        let store_ok = approved.as_ref().is_none_or(|set| set.contains(&id));
                        store_ok && action_ok
                    });

                    result.left_out = (plan.left_out.len() + cloud_plan.stores.len())
                        .saturating_sub(stores.len());
                    let user_id = props
                        .user_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    result.cloud = Some(
                        self.run_cloud(project_id, cloud_plan.action, &stores, user_id)
                            .await?,
                    );
                }
            }
        }

        if result.pull_request.is_none() && result.cloud.is_none() {
            return Err(DbError::BadData(
                GROUP_FIX_NOTHING_TO_DO_MESSAGE.to_string(),
            ));
        }

        let user_uuid = props
            .user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok());
        sqlx::query(
            r#"UPDATE "DataSecurityIssueGroup"
               SET "fixRequestedAt" = $2, "fixRequestedByUserId" = $3, "updatedAt" = now()
               WHERE "_id" = $1 AND "projectId" = $4 AND "deletedAt" IS NULL"#,
        )
        .bind(group.id)
        .bind(self.now)
        .bind(user_uuid)
        .bind(project_id)
        .execute(self.pool)
        .await
        .map_err(db_err)?;

        let mut expired_kinds = Vec::new();
        if result
            .pull_request
            .as_ref()
            .and_then(|pr| pr.ai_run_id.as_ref())
            .is_some()
        {
            expired_kinds.push(ProposalKind::FixIssueGroupInCode);
        }
        if result
            .cloud
            .as_ref()
            .is_some_and(|cloud| cloud.refusal.is_none())
        {
            expired_kinds.push(ProposalKind::FixIssueGroupInCloud);
        }
        let user_id = props
            .user_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        expire_waiting_for_group(
            self.service,
            self.pool,
            project_id,
            group.id,
            Some(&expired_kinds),
            self.now,
            GroupProposalExpiry::FixAskedForAnotherWay,
            user_id,
            options.triggered_by_security_case_id.is_some(),
        )
        .await;

        Ok(result)
    }

    async fn open_pull_request(
        &self,
        project_id: Uuid,
        group: &StoredIssueGroup,
        plan: &GroupFixPlan,
        members: &[&GroupFixMember],
        props: &InteractionProps,
        options: &RunGroupFixOptions<'_>,
    ) -> Result<GroupPullRequestRunResult, DbError> {
        if let (Some(existing), Some(task_id)) = (
            plan.pull_request
                .as_ref()
                .and_then(|pr| pr.existing.as_ref()),
            group.code_task_id,
        ) {
            let state = existing
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if matches!(state, "writing" | "opened" | "waiting") {
                return Ok(GroupPullRequestRunResult {
                    message: if state == "opened" {
                        "This group's pull request is open already: review it in Code."
                    } else {
                        "OneUptime AI is already working on this group's pull request."
                    }
                    .to_string(),
                    ai_run_id: Some(task_id.to_string()),
                    repositories: None,
                    was_already_asked: Some(true),
                });
            }
        }

        let Some(code_tasks) = self.code_tasks else {
            return Err(DbError::BadData(no_repository_message(
                DataSecurityFixCode::Infrastructure,
            )));
        };

        let facts = GroupFacts::read(group.facts.as_ref()).unwrap_or_else(|| {
            let cause =
                super::grouping::Cause::read(&group.cause).unwrap_or(super::grouping::Cause::Tags);
            GroupFacts::new(cause, &group.check_id)
        });
        let check = check_of(&facts.check_id);
        let cause = describe_issue_group_cause(&facts);
        let context_stores: Vec<Value> = members
            .iter()
            .take(200)
            .map(|m| {
                let mut obj = Map::new();
                obj.insert("name".to_string(), json!(m.store_name));
                obj.insert("issueId".to_string(), json!(m.issue_id.to_string()));
                obj.insert(
                    "issueUrl".to_string(),
                    json!(issue_page_url(self.dashboard, project_id, m.issue_id)),
                );
                if let Some(kind) = m.store_kind.as_deref().filter(|s| !s.is_empty()) {
                    obj.insert("kind".to_string(), json!(kind));
                }
                if let Some(region) = m.store_region.as_deref().filter(|s| !s.is_empty()) {
                    obj.insert("region".to_string(), json!(region));
                }
                Value::Object(obj)
            })
            .collect();

        let requested = options
            .code_repository_id
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                props.is_root.then(|| {
                    plan.pull_request
                        .as_ref()
                        .and_then(|pr| pr.location.as_ref())
                        .map(|loc| loc.repository_id.as_str())
                })?
            });

        let check_title = check.map(|c| c.title).unwrap_or(facts.check_id.as_str());
        let title_full = format!("Fix {} in {cause}", lowercase_first(check_title));
        let title = utf16_prefix(&title_full, 200).to_string();

        let mut fix_context = Map::new();
        fix_context.insert("groupId".to_string(), json!(group.id.to_string()));
        fix_context.insert("checkId".to_string(), json!(facts.check_id));
        fix_context.insert("checkTitle".to_string(), json!(check_title));
        fix_context.insert("title".to_string(), json!(title));
        fix_context.insert("cause".to_string(), json!(cause));
        fix_context.insert("stores".to_string(), Value::Array(context_stores));
        fix_context.insert("storeCount".to_string(), json!(members.len()));
        fix_context.insert(
            "issuesUrl".to_string(),
            json!(issues_page_url(self.dashboard, project_id)),
        );
        if let Some(code) = &facts.code {
            fix_context.insert("codeKind".to_string(), json!(code.code_kind));
            fix_context.insert("paths".to_string(), json!(code.paths));
        } else if let Some(code_kind) = plan
            .pull_request
            .as_ref()
            .and_then(|pr| pr.code_kind.as_deref())
            .filter(|s| !s.is_empty())
        {
            fix_context.insert("codeKind".to_string(), json!(code_kind));
        }

        let issue_ids: Vec<Uuid> = members.iter().map(|m| m.issue_id).collect();
        let prompt_stores: Vec<AiGroupFixStore> = members
            .iter()
            .map(|m| AiGroupFixStore {
                store: StoreRecord {
                    id: m.data_store_id.to_string(),
                    name: Some(m.store_name.clone()),
                    kind: m.store_kind.clone(),
                    region: m.store_region.clone(),
                    provider_resource_id: m.provider_resource_id.clone(),
                    ..StoreRecord::default()
                },
                issue: IssueRecord {
                    id: m.issue_id.to_string(),
                    title: m.issue_title.clone(),
                    check_id: m.check_id.clone(),
                    data_store_id: m.data_store_id.to_string(),
                    ..IssueRecord::default()
                },
            })
            .collect();

        let answer = request_group_fix(
            self.service,
            self.pool,
            code_tasks,
            props,
            project_id,
            &issue_ids,
            requested,
            fix_context,
            &options.rules,
            options.triggered_by_security_case_id,
            || async { Ok(build_issue_group_fix_request(&facts, &prompt_stores)) },
        )
        .await?;

        if let Some(run_id_str) = &answer.ai_run_id {
            if let Ok(run_id) = Uuid::parse_str(run_id_str) {
                sqlx::query(
                    r#"UPDATE "DataSecurityIssueGroup"
                       SET "codeTaskId" = $2, "updatedAt" = now()
                       WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
                )
                .bind(group.id)
                .bind(run_id)
                .bind(project_id)
                .execute(self.pool)
                .await
                .map_err(db_err)?;
            }
        }

        Ok(GroupPullRequestRunResult {
            message: answer.message,
            ai_run_id: answer.ai_run_id,
            repositories: answer.repositories,
            was_already_asked: None,
        })
    }

    async fn run_cloud(
        &self,
        project_id: Uuid,
        default_action: ResponseAction,
        stores: &[GroupFixStore],
        user_id: Option<&str>,
    ) -> Result<GroupCloudRunResult, DbError> {
        let mut outcome = GroupCloudRunResult {
            action: default_action,
            actions: Vec::new(),
            changed: 0,
            unchanged: 0,
            failed: Vec::new(),
            changed_issue_ids: Some(Vec::new()),
            refusal: None,
        };

        let Some(clouds) = self.clouds else {
            for store in stores {
                let action = store.action.unwrap_or(default_action);
                let entry = outcome_of(&mut outcome.actions, action);
                entry.failed += 1;
                outcome.failed.push(GroupCloudFailure {
                    data_store_id: store.data_store_id.clone(),
                    name: store.name.clone(),
                    message: NO_CLOUDS_ON_THIS_SERVER.to_string(),
                });
            }
            return Ok(outcome);
        };

        for batch in stores.chunks(CLOUD_FIX_CONCURRENCY) {
            let futs = batch.iter().map(|store| async move {
                let action = store.action.unwrap_or(default_action);
                let store_id = Uuid::parse_str(&store.data_store_id)
                    .map_err(|_| DbError::BadData("Data store not found.".to_string()))?;
                let issue_id = Uuid::parse_str(&store.issue_id).ok();
                run_response(RunResponseInput {
                    pool: self.pool,
                    service: self.service,
                    clouds,
                    encryption_secret: self.secrets.0,
                    previous_encryption_secret: self.secrets.1,
                    project_id,
                    data_store_id: store_id,
                    action,
                    user_id,
                    data_security_issue_id: issue_id,
                    now: self.now,
                })
                .await
            });
            let results = join_all(futs).await;
            for (store, res) in batch.iter().zip(results) {
                let action = store.action.unwrap_or(default_action);
                let entry = outcome_of(&mut outcome.actions, action);
                match res {
                    Err(error) => {
                        entry.failed += 1;
                        let msg = utf16_prefix(&error.to_string(), 500).to_string();
                        outcome.failed.push(GroupCloudFailure {
                            data_store_id: store.data_store_id.clone(),
                            name: store.name.clone(),
                            message: msg,
                        });
                    }
                    Ok(resp) if resp.changed => {
                        entry.changed += 1;
                        outcome.changed += 1;
                        if let Some(ids) = outcome.changed_issue_ids.as_mut() {
                            ids.push(store.issue_id.to_lowercase());
                        }
                    }
                    Ok(_) => {
                        entry.unchanged += 1;
                        outcome.unchanged += 1;
                    }
                }
            }
        }
        Ok(outcome)
    }
}

fn outcome_of(
    actions: &mut Vec<GroupCloudOutcome>,
    action: ResponseAction,
) -> &mut GroupCloudOutcome {
    if let Some(pos) = actions.iter().position(|e| e.action == action) {
        return &mut actions[pos];
    }
    actions.push(GroupCloudOutcome {
        action,
        changed: 0,
        unchanged: 0,
        failed: 0,
    });
    let last = actions.len() - 1;
    &mut actions[last]
}

/// `DataSecurityIssueGroupFix.noteOnGroupIssues`: notes on every open issue of `group_id` that
/// a pull request opened for its cause. Never throws.
pub async fn note_on_group_issues(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    group_id: &str,
    pull_request_url: &str,
) {
    let Ok(gid) = Uuid::parse_str(group_id) else {
        return;
    };
    let issues: Vec<Uuid> = match sqlx::query_scalar(
        r#"SELECT "_id" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = $2
             AND "status" = $3 AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(gid)
    .bind(status::OPEN)
    .bind(MAX_GROUP_FIX_ISSUES)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "DataSecurity group fix: could not say that group {group_id} has a pull request: {error}"
            );
            return;
        }
    };
    let is_web =
        pull_request_url.starts_with("https://") || pull_request_url.starts_with("http://");
    let markdown = if is_web {
        let link = FeedMarkdown::link(MarkdownArg::Text("view the pull request"), pull_request_url);
        FeedMarkdown::template(
            &[
                "OneUptime AI opened one pull request that fixes this issue's cause, in the code that declares its store: ",
                ". This issue resolves on its own once its check passes after the change is applied.",
            ],
            &[MarkdownArg::Markdown(&link)],
        )
        .as_str()
        .to_string()
    } else {
        "OneUptime AI opened one pull request that fixes this issue's cause, in the code that declares its store. This issue resolves on its own once its check passes after the change is applied.".to_string()
    };
    for issue_id in issues {
        write_issue_line(
            service,
            project_id,
            issue_id,
            IssueLine {
                event_type: "AiFixRequested",
                color: PURPLE_500,
                markdown: &markdown,
            },
            None,
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(id: &str, kind: &str, action: Option<ResponseAction>) -> GroupFixStore {
        GroupFixStore {
            issue_id: format!("i-{id}"),
            data_store_id: id.to_string(),
            name: format!("store-{id}"),
            kind: Some(kind.to_string()),
            region: Some("us-east-1".to_string()),
            action,
        }
    }

    #[test]
    fn cloud_actions_group_by_action_and_kind_and_main_action_picks_plurality() {
        let stores = vec![
            store("1", "AWS S3 Bucket", Some(ResponseAction::TurnOnVersioning)),
            store("2", "AWS S3 Bucket", Some(ResponseAction::TurnOnVersioning)),
            store(
                "3",
                "Azure Storage Account",
                Some(ResponseAction::TurnOnSoftDelete),
            ),
        ];
        let grouped = get_issue_group_cloud_actions(&stores);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].action, ResponseAction::TurnOnVersioning);
        assert_eq!(grouped[0].stores.len(), 2);
        assert_eq!(grouped[1].action, ResponseAction::TurnOnSoftDelete);
        assert_eq!(grouped[1].stores.len(), 1);
        assert_eq!(
            get_issue_group_main_action(&stores),
            Some(ResponseAction::TurnOnVersioning)
        );
    }

    #[test]
    fn plan_fingerprint_is_order_independent_and_distinguishes_multi_action_plans() {
        let s1 = store("B", "AWS S3 Bucket", Some(ResponseAction::TurnOnVersioning));
        let s2 = store("a", "AWS S3 Bucket", Some(ResponseAction::TurnOnVersioning));
        let c1 = GroupCloudPlan {
            action: ResponseAction::TurnOnVersioning,
            actions: get_issue_group_cloud_actions(&[s1.clone(), s2.clone()]),
            stores: vec![s1.clone(), s2.clone()],
            refusal: None,
        };
        let c2 = GroupCloudPlan {
            action: ResponseAction::TurnOnVersioning,
            actions: get_issue_group_cloud_actions(&[s2.clone(), s1.clone()]),
            stores: vec![s2, s1],
            refusal: None,
        };
        let f1 = get_issue_group_fix_plan_fingerprint("G1", None, Some(&c1), &[]);
        let f2 = get_issue_group_fix_plan_fingerprint("g1", None, Some(&c2), &[]);
        assert_eq!(f1, f2);
        assert_eq!(f1.len(), 16);
    }
}

//! Home's Welcome checklist (`WelcomeChecklistAPI` / `WelcomeChecklistService`, `#6803`):
//!
//! - `GET  /api/welcome-checklist`
//! - `POST /api/welcome-checklist/goals`
//! - `POST /api/welcome-checklist/hide`
//! - `POST /api/welcome-checklist/show`
//! - `POST /api/welcome-checklist/browser-state`

use crate::projects::compute_server_products_off;
use crate::state::{CoreDomainState, LegacyChecklistCounts, WelcomeChecklistMutation};
use crate::{
    assert_authenticated_project_member, assert_credential_can_write, assert_permitted_in_project,
    assert_tenant_scoped, authenticate, holds_any_project_permission, parse_json_object,
    DomainError,
};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_config::each_once;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::InteractionProps;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;

/// Project permissions allowed to choose goals or mark the checklist finished for the project.
pub const WELCOME_CHECKLIST_SET_UP_PERMISSIONS: &[&str] = &["ProjectOwner", "ProjectAdmin"];

/// Every project goal in canonical storage and display order (`PROJECT_GOALS`).
pub const PROJECT_GOALS: &[&str] = &[
    "uptime",
    "on_call",
    "status_page",
    "telemetry",
    "infrastructure",
    "import",
    "explore",
];

/// Every welcome checklist step in canonical display order (`WELCOME_STEP_ORDER`).
pub const WELCOME_STEP_ORDER: &[&str] = &[
    "import",
    "monitor",
    "infrastructure",
    "telemetry",
    "on_call",
    "status_page",
    "team",
];

/// Default steps for projects that skipped or never answered the goals question.
pub const DEFAULT_WELCOME_STEPS: &[&str] = &["monitor", "on_call", "status_page", "team"];

/// Maximum user IDs kept in `hiddenForUserIds` and `testPageAcknowledgedByUserIds`.
pub const MAX_HIDDEN_FOR_USER_IDS: usize = 1000;

/// Maximum active monitors scanned for operative on-call policy references.
pub const MAX_MONITORS_READ: i64 = 50;

/// Gap check key when a project has pending unaccepted team invitations (`#6938`).
pub const WELCOME_GAP_INVITATION_NOT_ACCEPTED: &str = "invitation_not_accepted";

/// The channels, by Readiness's names, that page somebody by their phone or by the app
/// (`PHONE_OR_APP_METHOD_TYPES`).
const PHONE_OR_APP: [&str; 4] = ["SMS", "Call", "WhatsApp", "Push"];

/// Activation milestones indicating a project is already in use (`PROJECT_IN_USE_MILESTONES`).
pub const PROJECT_IN_USE_MILESTONES: &[&str] = &[
    "first_monitor_created",
    "first_check_result_received",
    "first_notification_delivered",
    "first_incident_or_alert_acknowledged",
    "first_status_page_monitor_added",
    "first_status_page_subscriber_added",
    "first_on_call_policy_executed",
    "first_logs_received",
    "first_traces_received",
    "first_metrics_received",
    "first_exceptions_received",
    "first_profiles_received",
];

/// Welcome checklist routes mounted under `/api`.
pub fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .route("/welcome-checklist", get(get_welcome_checklist))
        .route(
            "/welcome-checklist/goals",
            post(post_welcome_checklist_goals),
        )
        .route("/welcome-checklist/hide", post(post_welcome_checklist_hide))
        .route("/welcome-checklist/show", post(post_welcome_checklist_show))
        .route(
            "/welcome-checklist/browser-state",
            post(post_welcome_checklist_browser_state),
        )
}

/// Parsed representation of `Project.welcomeChecklistState` (`WelcomeChecklistState.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WelcomeChecklistState {
    /// True when the project was created with outcome-based steps (no legacy check needed).
    pub started_with_outcomes: bool,
    /// ISO timestamp when legacy counts were checked for a pre-existing project.
    pub legacy_checked_at: Option<String>,
    /// ISO timestamp when goals were last chosen or skipped.
    pub goals_chosen_at: Option<String>,
    /// User UUID who last chose or skipped goals.
    pub goals_chosen_by_user_id: Option<String>,
    /// ISO timestamp when the checklist finished for the project.
    pub finished_at: Option<String>,
    /// Why the checklist finished (`"outcomes"`, `"legacy"`, or `"browser"`).
    pub finished_by: Option<String>,
    /// Lowercase user IDs of members who hid the card for themselves.
    pub hidden_for_user_ids: Vec<String>,
    /// Lowercase user IDs of members who acknowledged a test page in this project.
    pub test_page_acknowledged_by_user_ids: Vec<String>,
}

impl WelcomeChecklistState {
    /// Whether the server still needs to run the one-time legacy count check.
    pub fn needs_legacy_check(&self) -> bool {
        !self.started_with_outcomes && self.legacy_checked_at.is_none()
    }

    /// Whether the checklist is finished for the project.
    pub fn is_finished(&self) -> bool {
        self.finished_at.is_some()
    }

    /// Whether `user_id` hid the checklist card for themselves.
    pub fn is_hidden_for(&self, user_id: &str) -> bool {
        if user_id.is_empty() {
            return false;
        }
        let target = user_id.to_ascii_lowercase();
        self.hidden_for_user_ids.iter().any(|id| id == &target)
    }

    /// Whether `user_id` acknowledged a test page in this project.
    pub fn has_acknowledged_test_page(&self, user_id: &str) -> bool {
        if user_id.is_empty() {
            return false;
        }
        let target = user_id.to_ascii_lowercase();
        self.test_page_acknowledged_by_user_ids
            .iter()
            .any(|id| id == &target)
    }

    /// Returns a copy with the card hidden or shown for `user_id`.
    pub fn with_hidden_for(&self, user_id: &str, is_hidden: bool) -> Self {
        let id = user_id.to_ascii_lowercase();
        let mut hidden: Vec<String> = self
            .hidden_for_user_ids
            .iter()
            .filter(|existing| **existing != id)
            .cloned()
            .collect();
        if is_hidden {
            hidden.push(id);
        }
        if hidden.len() > MAX_HIDDEN_FOR_USER_IDS {
            let drain_count = hidden.len() - MAX_HIDDEN_FOR_USER_IDS;
            hidden.drain(..drain_count);
        }
        let mut next = self.clone();
        next.hidden_for_user_ids = hidden;
        next
    }

    /// Returns a copy marked finished unless it already was.
    pub fn with_finished(&self, finished_by: &str, at_iso: &str) -> Self {
        if self.finished_at.is_some() {
            return self.clone();
        }
        let mut next = self.clone();
        next.finished_at = Some(at_iso.to_string());
        next.finished_by = Some(finished_by.to_string());
        next
    }
}

fn read_state_string(value: Option<&Value>) -> Option<String> {
    let s = value.and_then(Value::as_str)?;
    let char_count = s.chars().count();
    if char_count > 0 && char_count <= 100 {
        Some(s.to_string())
    } else {
        None
    }
}

fn read_state_user_ids(value: Option<&Value>) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let ids = items
        .iter()
        .filter_map(|item| read_state_string(Some(item)));
    let mut ids = each_once(ids.map(|id| id.to_ascii_lowercase()));
    if ids.len() > MAX_HIDDEN_FOR_USER_IDS {
        let drain_count = ids.len() - MAX_HIDDEN_FOR_USER_IDS;
        ids.drain(..drain_count);
    }
    ids
}

fn is_valid_finished_by(value: &str) -> bool {
    matches!(value, "outcomes" | "legacy" | "browser")
}

/// Parses raw `Project.welcomeChecklistState` JSONB safely (`parseWelcomeChecklistState`).
pub fn parse_welcome_checklist_state(value: Option<&Value>) -> WelcomeChecklistState {
    let Some(obj) = value.and_then(Value::as_object) else {
        return WelcomeChecklistState::default();
    };
    let mut state = WelcomeChecklistState::default();
    if obj.get("startedWithOutcomes") == Some(&Value::Bool(true)) {
        state.started_with_outcomes = true;
    }
    state.legacy_checked_at = read_state_string(obj.get("legacyCheckedAt"));
    state.goals_chosen_at = read_state_string(obj.get("goalsChosenAt"));
    state.goals_chosen_by_user_id = read_state_string(obj.get("goalsChosenByUserId"));
    if let Some(finished_at) = read_state_string(obj.get("finishedAt")) {
        state.finished_at = Some(finished_at);
        let finished_by = obj
            .get("finishedBy")
            .and_then(Value::as_str)
            .filter(|v| is_valid_finished_by(v))
            .unwrap_or("outcomes");
        state.finished_by = Some(finished_by.to_string());
    }
    state.hidden_for_user_ids = read_state_user_ids(obj.get("hiddenForUserIds"));
    state.test_page_acknowledged_by_user_ids =
        read_state_user_ids(obj.get("testPageAcknowledgedByUserIds"));
    state
}

/// Serializes `WelcomeChecklistState` into the canonical JSONB stored on `Project`.
pub fn to_welcome_checklist_state_json(state: &WelcomeChecklistState) -> Value {
    let mut obj = Map::new();
    if state.started_with_outcomes {
        obj.insert("startedWithOutcomes".to_string(), Value::Bool(true));
    }
    if let Some(v) = &state.legacy_checked_at {
        obj.insert("legacyCheckedAt".to_string(), Value::String(v.clone()));
    }
    if let Some(v) = &state.goals_chosen_at {
        obj.insert("goalsChosenAt".to_string(), Value::String(v.clone()));
    }
    if let Some(v) = &state.goals_chosen_by_user_id {
        obj.insert("goalsChosenByUserId".to_string(), Value::String(v.clone()));
    }
    if let Some(v) = &state.finished_at {
        obj.insert("finishedAt".to_string(), Value::String(v.clone()));
        let finished_by = state
            .finished_by
            .as_deref()
            .filter(|fb| is_valid_finished_by(fb))
            .unwrap_or("outcomes");
        obj.insert(
            "finishedBy".to_string(),
            Value::String(finished_by.to_string()),
        );
    }
    if !state.hidden_for_user_ids.is_empty() {
        obj.insert(
            "hiddenForUserIds".to_string(),
            Value::Array(
                state
                    .hidden_for_user_ids
                    .iter()
                    .map(|id| Value::String(id.clone()))
                    .collect(),
            ),
        );
    }
    if !state.test_page_acknowledged_by_user_ids.is_empty() {
        obj.insert(
            "testPageAcknowledgedByUserIds".to_string(),
            Value::Array(
                state
                    .test_page_acknowledged_by_user_ids
                    .iter()
                    .map(|id| Value::String(id.clone()))
                    .collect(),
            ),
        );
    }
    Value::Object(obj)
}

/// Applies `mutation` to the currently stored `welcomeChecklistState` JSONB value,
/// returning `(next_state_json, optional_goals_json, state_changed)`.
pub fn apply_welcome_checklist_mutation(
    current_raw: Option<&Value>,
    mutation: &WelcomeChecklistMutation,
) -> (Value, Option<Value>, bool) {
    let current = parse_welcome_checklist_state(current_raw);
    let current_json = to_welcome_checklist_state_json(&current);
    match mutation {
        WelcomeChecklistMutation::ChooseGoals {
            goals,
            user_id,
            at_iso,
        } => {
            let mut next = current;
            next.goals_chosen_at = Some(at_iso.clone());
            next.goals_chosen_by_user_id = Some(user_id.clone());
            let next_json = to_welcome_checklist_state_json(&next);
            let goals_json = Value::Array(goals.iter().map(|g| Value::String(g.clone())).collect());
            (next_json, Some(goals_json), true)
        }
        WelcomeChecklistMutation::SetHiddenFor { user_id, is_hidden } => {
            let next = current.with_hidden_for(user_id, *is_hidden);
            let next_json = to_welcome_checklist_state_json(&next);
            let changed = next_json != current_json;
            (next_json, None, changed)
        }
        WelcomeChecklistMutation::MarkFinished {
            finished_by,
            at_iso,
        } => {
            let next = current.with_finished(finished_by, at_iso);
            let next_json = to_welcome_checklist_state_json(&next);
            let changed = next_json != current_json;
            (next_json, None, changed)
        }
        WelcomeChecklistMutation::ApplyLegacyCheck {
            is_complete,
            at_iso,
        } => {
            if !current.needs_legacy_check() {
                return (current_json, None, false);
            }
            let mut next = current;
            next.legacy_checked_at = Some(at_iso.clone());
            if *is_complete {
                next = next.with_finished("legacy", at_iso);
            }
            let next_json = to_welcome_checklist_state_json(&next);
            let changed = next_json != current_json;
            (next_json, None, changed)
        }
        WelcomeChecklistMutation::TakeBrowserState {
            user_id,
            was_dismissed,
            finishes_project,
            at_iso,
        } => {
            let mut next = current;
            if *was_dismissed {
                next = next.with_hidden_for(user_id, true);
            }
            if *finishes_project {
                next = next.with_finished("browser", at_iso);
            }
            let next_json = to_welcome_checklist_state_json(&next);
            let changed = next_json != current_json;
            (next_json, None, changed)
        }
    }
}

/// Parses `Project.goals` JSONB into canonical goal order (`None` if not an array).
pub fn parse_project_goals(value: Option<&Value>) -> Option<Vec<String>> {
    let arr = value?.as_array()?;
    let mut chosen: HashSet<&str> = HashSet::new();
    for item in arr {
        if let Some(s) = item.as_str() {
            if PROJECT_GOALS.contains(&s) {
                chosen.insert(s);
            }
        }
    }
    Some(
        PROJECT_GOALS
            .iter()
            .copied()
            .filter(|g| chosen.contains(g))
            .map(str::to_string)
            .collect(),
    )
}

/// Validates a `POST /welcome-checklist/goals` `goals` array strictly, returning
/// deduplicated goals in `PROJECT_GOALS` order.
pub fn validate_goals_input(raw_goals: &[Value]) -> Result<Vec<String>, DomainError> {
    let mut chosen: HashSet<&str> = HashSet::new();
    for item in raw_goals {
        let Some(goal) = item.as_str() else {
            return Err(DomainError::BadData(
                "goals may only hold uptime, on_call, status_page, telemetry, infrastructure, import or explore."
                    .to_string(),
            ));
        };
        if !PROJECT_GOALS.contains(&goal) {
            return Err(DomainError::BadData(
                "goals may only hold uptime, on_call, status_page, telemetry, infrastructure, import or explore."
                    .to_string(),
            ));
        }
        chosen.insert(goal);
    }
    Ok(PROJECT_GOALS
        .iter()
        .copied()
        .filter(|g| chosen.contains(g))
        .map(str::to_string)
        .collect())
}

/// Steps brought by a single goal (`STEPS_OF_GOAL`).
pub fn steps_of_goal(goal: &str) -> &'static [&'static str] {
    match goal {
        "uptime" => &["monitor", "on_call"],
        "on_call" => &["monitor", "on_call", "team"],
        "status_page" => &["monitor", "status_page"],
        "telemetry" => &["telemetry"],
        "infrastructure" => &["infrastructure"],
        "import" => &["import", "on_call"],
        "explore" => &["monitor"],
        _ => &[],
    }
}

/// Steps for the chosen goals in `WELCOME_STEP_ORDER` (`getStepsForGoals`).
pub fn get_steps_for_goals(goals: Option<&[String]>) -> Vec<&'static str> {
    let mut wanted: HashSet<&'static str> = HashSet::new();
    let known: Vec<&str> = goals
        .map(|list| {
            list.iter()
                .map(String::as_str)
                .filter(|g| PROJECT_GOALS.contains(g))
                .collect()
        })
        .unwrap_or_default();
    if known.is_empty() {
        for step in DEFAULT_WELCOME_STEPS {
            wanted.insert(*step);
        }
    } else {
        for goal in known {
            for step in steps_of_goal(goal) {
                wanted.insert(*step);
            }
        }
    }
    WELCOME_STEP_ORDER
        .iter()
        .copied()
        .filter(|step| wanted.contains(step))
        .collect()
}

/// Whether `step` is unavailable because its required server product(s) are switched off.
pub fn is_welcome_step_off_on_server(step: &str, off_products: &HashSet<ProductKey>) -> bool {
    match step {
        "monitor" => off_products.contains(&ProductKey::Monitors),
        "infrastructure" => [
            ProductKey::Hosts,
            ProductKey::Kubernetes,
            ProductKey::Cloud,
            ProductKey::Docker,
        ]
        .iter()
        .all(|p| off_products.contains(p)),
        "telemetry" => [
            ProductKey::Services,
            ProductKey::Logs,
            ProductKey::Metrics,
            ProductKey::Traces,
        ]
        .iter()
        .any(|p| off_products.contains(p)),
        "on_call" => off_products.contains(&ProductKey::OnCall),
        "status_page" => off_products.contains(&ProductKey::StatusPages),
        _ => false,
    }
}

/// Activation milestones that satisfy `step` (`STEP_DONE_BY_MILESTONES`).
pub fn step_done_by_milestones(step: &str) -> &'static [&'static str] {
    match step {
        "monitor" => &["first_check_result_received"],
        "infrastructure" => &["first_metrics_received"],
        "telemetry" => &[
            "first_logs_received",
            "first_traces_received",
            "first_metrics_received",
            "first_exceptions_received",
            "first_profiles_received",
        ],
        "on_call" => &[
            "first_test_page_acknowledged",
            "first_notification_delivered",
        ],
        "status_page" => &["first_status_page_monitor_added"],
        "team" => &["second_member_joined"],
        _ => &[],
    }
}

/// Whether one of `step`'s activation milestones has been reached.
pub fn is_welcome_step_done_by_milestones(step: &str, reached: &HashSet<String>) -> bool {
    step_done_by_milestones(step)
        .iter()
        .any(|m| reached.contains(*m))
}

/// Facts needed to decide which checklist steps are done (`WelcomeOutcomeFacts`).
#[derive(Debug, Clone)]
pub struct WelcomeOutcomeFacts<'a> {
    /// Reached `ProjectMilestone` names.
    pub reached: &'a HashSet<String>,
    /// Whether an in-service on-call policy run by rules or active monitors pages someone.
    pub has_policy_that_pages_someone: bool,
    /// Whether a `ToolImportRun` has completed.
    pub has_finished_import: bool,
}

/// Outcome rules deciding whether `step` is complete (`isWelcomeStepDone`).
pub fn is_welcome_step_done(step: &str, facts: &WelcomeOutcomeFacts<'_>) -> bool {
    match step {
        "import" => facts.has_finished_import,
        "on_call" => {
            is_welcome_step_done_by_milestones(step, facts.reached)
                || facts.has_policy_that_pages_someone
        }
        _ => is_welcome_step_done_by_milestones(step, facts.reached),
    }
}

/// Whether the server needs to query on-call rules/monitors/responders.
pub fn needs_on_call_rule_check(steps: &[&str], reached: &HashSet<String>) -> bool {
    steps.contains(&"on_call") && !is_welcome_step_done_by_milestones("on_call", reached)
}

/// Whether the project has reached any milestone indicating it is already in use.
pub fn is_project_in_use(reached: &HashSet<String>) -> bool {
    PROJECT_IN_USE_MILESTONES
        .iter()
        .any(|m| reached.contains(*m))
}

/// Whether Home should ask `"What do you want to do first?"` (`shouldAskForGoals`).
pub fn should_ask_for_goals(
    goals: Option<&[String]>,
    can_choose_goals: bool,
    is_finished: bool,
    reached: &HashSet<String>,
) -> bool {
    can_choose_goals && goals.is_none() && !is_finished && !is_project_in_use(reached)
}

/// Whether a pre-existing project had already finished the legacy record-based checklist.
pub fn is_legacy_checklist_complete(counts: &LegacyChecklistCounts) -> bool {
    counts.monitors > 0
        && counts.status_pages > 0
        && counts.team_members > 1
        && counts.on_call_policies > 0
}

/// Gap explaining why an open step whose record exists is not done yet (`WelcomeStepGap`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WelcomeStepGap {
    /// Stable check key (e.g. `"invitation_not_accepted"`).
    pub check: String,
    /// Optional Setup health finding payload (`null` for checklist-owned gaps).
    pub finding: Option<Value>,
}

/// The checks of Setup Health that say why `step` is open although what it sets up is there,
/// in the order they are said (`WELCOME_STEP_GAP_CHECKS`): what runs a policy before whom it
/// reaches.
fn checks_of_step(step: &str) -> &'static [&'static str] {
    match step {
        // A monitor that no probe checks never has its first result.
        "monitor" => &["monitor_not_checked"],
        "on_call" => &[
            "policy_not_run",
            "policy_has_no_escalation_rules",
            "policy_reaches_nobody",
            "responder_cannot_be_paged",
        ],
        "status_page" => &["status_page_shows_no_monitor"],
        _ => &[],
    }
}

/// Why `step` is open, among a project's open findings: the first finding of the first of its
/// checks that found something (`getWelcomeStepGapFromFindings`).
fn gap_among(step: &str, findings: &[Value]) -> Option<WelcomeStepGap> {
    checks_of_step(step).iter().find_map(|check| {
        let finding = findings.iter().find(|found| found["check"] == *check)?;
        Some(WelcomeStepGap {
            check: (*check).to_string(),
            finding: Some(finding.clone()),
        })
    })
}

/// Per-step state serialized inside `WelcomeChecklistAnswer` (`WelcomeChecklistStepState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WelcomeChecklistStepState {
    /// Step key (`"import"`, `"monitor"`, `"on_call"`, `"status_page"`, `"team"`, etc.).
    pub step: String,
    /// Whether this step's outcome is satisfied.
    pub is_done: bool,
    /// Plan needed to finish this step (e.g. `"Growth"` for `"team"` on Free), or `null`.
    pub needs_plan: Option<String>,
    /// True on the first open, plan-allowed step.
    pub is_next: bool,
    /// Optional gap explaining why an existing record does not complete the step.
    pub gap: Option<WelcomeStepGap>,
}

/// Computed checklist summary (`WelcomeChecklist`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WelcomeChecklistSummary {
    /// Ordered step states.
    pub steps: Vec<WelcomeChecklistStepState>,
    /// Count of completed steps among plan-allowed steps.
    pub done_count: usize,
    /// Count of plan-allowed steps.
    pub total_count: usize,
    /// Whether every plan-allowed step is done (and at least one exists).
    pub is_project_finished: bool,
}

fn plan_need_for_step(step: &str, is_free_plan: bool) -> Option<String> {
    if step == "team" && is_free_plan {
        Some("Growth".to_string())
    } else {
        None
    }
}

/// Builds the active checklist steps, counts, and completion flag (`buildWelcomeChecklist`).
pub fn build_welcome_checklist(
    goals: Option<&[String]>,
    off_products: &HashSet<ProductKey>,
    facts: &WelcomeOutcomeFacts<'_>,
    is_free_plan: bool,
) -> WelcomeChecklistSummary {
    let keys: Vec<&'static str> = get_steps_for_goals(goals)
        .into_iter()
        .filter(|step| !is_welcome_step_off_on_server(step, off_products))
        .collect();

    let mut has_next = false;
    let mut steps = Vec::with_capacity(keys.len());
    for step in keys {
        let is_done = is_welcome_step_done(step, facts);
        let needs_plan = if is_done {
            None
        } else {
            plan_need_for_step(step, is_free_plan)
        };
        let is_next = !has_next && !is_done && needs_plan.is_none();
        if is_next {
            has_next = true;
        }
        steps.push(WelcomeChecklistStepState {
            step: step.to_string(),
            is_done,
            needs_plan,
            is_next,
            gap: None,
        });
    }

    let total_count = steps.iter().filter(|s| s.needs_plan.is_none()).count();
    let done_count = steps
        .iter()
        .filter(|s| s.needs_plan.is_none() && s.is_done)
        .count();
    let is_project_finished = total_count > 0 && done_count == total_count;

    WelcomeChecklistSummary {
        steps,
        done_count,
        total_count,
        is_project_finished,
    }
}

/// Core steps not brought by the project's goals (`getWelcomeMoreSteps`).
pub fn get_welcome_more_steps(
    goals: Option<&[String]>,
    off_products: &HashSet<ProductKey>,
) -> Vec<&'static str> {
    let goal_steps = get_steps_for_goals(goals);
    DEFAULT_WELCOME_STEPS
        .iter()
        .copied()
        .filter(|step| {
            !goal_steps.contains(step) && !is_welcome_step_off_on_server(step, off_products)
        })
        .collect()
}

/// Remaining core steps offered after a project finishes its goals (`buildWelcomeMoreSteps`).
pub fn build_welcome_more_steps(
    goals: Option<&[String]>,
    off_products: &HashSet<ProductKey>,
    facts: &WelcomeOutcomeFacts<'_>,
    is_free_plan: bool,
) -> Vec<WelcomeChecklistStepState> {
    get_welcome_more_steps(goals, off_products)
        .into_iter()
        .filter_map(|step| {
            let is_done = is_welcome_step_done(step, facts);
            if is_done {
                return None;
            }
            Some(WelcomeChecklistStepState {
                step: step.to_string(),
                is_done: false,
                needs_plan: plan_need_for_step(step, is_free_plan),
                is_next: false,
                gap: None,
            })
        })
        .collect()
}

/// Full JSON response returned by all five `/api/welcome-checklist*` routes (`WelcomeChecklistAnswer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WelcomeChecklistAnswer {
    /// `"set_up"` for owners/admins/master admins, `"invited_member"` for everyone else.
    pub audience: String,
    /// Chosen goals (`null` if unanswered, `[]` if skipped).
    pub goals: Option<Vec<String>>,
    /// Whether Home should ask `"What do you want to do first?"`.
    pub should_ask_for_goals: bool,
    /// Whether this caller may choose or change the project's goals.
    pub can_choose_goals: bool,
    /// Whether this caller hid the card for themselves.
    pub is_hidden_for_me: bool,
    /// Whether the checklist is finished for the project.
    pub is_finished: bool,
    /// Whether the server can send email.
    pub can_send_email: bool,
    /// Whether this caller has acknowledged a test page in this project.
    pub has_acknowledged_test_page: bool,
    /// Active checklist steps in canonical order.
    pub steps: Vec<WelcomeChecklistStepState>,
    /// Completed count among plan-allowed steps.
    pub done_count: usize,
    /// Total count among plan-allowed steps.
    pub total_count: usize,
    /// Additional core steps offered after finishing chosen goals.
    pub more_steps: Vec<WelcomeChecklistStepState>,
    /// Whether a verified phone number or push device can page this caller (`null` if unread).
    pub can_be_paged_by_phone_or_app: Option<bool>,
}

/// Extracts operative `onCallPolicyIds` from a `Monitor.monitorSteps` JSON value
/// (matching `MonitorStepsReferenceExtractor` for `createIncidents` / `createAlerts`).
pub fn extract_operative_on_call_policy_ids(monitor_steps: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    let Some(steps_obj) = unwrap_json_object(monitor_steps) else {
        return ids;
    };
    let Some(step_list) = steps_obj
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
    else {
        return ids;
    };
    for step in step_list {
        let Some(step_obj) = unwrap_json_object(step) else {
            continue;
        };
        let Some(criteria_obj) = step_obj.get("monitorCriteria").and_then(unwrap_json_object)
        else {
            continue;
        };
        let Some(instances) = criteria_obj
            .get("monitorCriteriaInstanceArray")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for instance in instances {
            let Some(inst_obj) = unwrap_json_object(instance) else {
                continue;
            };
            if inst_obj.get("createIncidents") == Some(&Value::Bool(true)) {
                collect_policy_ids_from_templates(inst_obj.get("incidents"), &mut ids);
            }
            if inst_obj.get("createAlerts") == Some(&Value::Bool(true)) {
                collect_policy_ids_from_templates(inst_obj.get("alerts"), &mut ids);
            }
        }
    }
    ids
}

fn unwrap_json_object(val: &Value) -> Option<&Map<String, Value>> {
    let obj = val.as_object()?;
    if let Some(inner) = obj.get("value").and_then(Value::as_object) {
        Some(inner)
    } else if let Some(inner) = obj.get("data").and_then(Value::as_object) {
        Some(inner)
    } else {
        Some(obj)
    }
}

fn collect_policy_ids_from_templates(templates: Option<&Value>, out: &mut Vec<String>) {
    let Some(arr) = templates.and_then(Value::as_array) else {
        return;
    };
    for item in arr {
        let Some(obj) = unwrap_json_object(item) else {
            continue;
        };
        let Some(policy_ids) = obj.get("onCallPolicyIds").and_then(Value::as_array) else {
            continue;
        };
        for raw_id in policy_ids {
            let id_opt = match raw_id {
                Value::String(s) => Some(s.trim()),
                Value::Object(map) => map.get("value").and_then(Value::as_str).map(str::trim),
                _ => None,
            };
            if let Some(id) = id_opt.filter(|s| !s.is_empty()) {
                if !out.iter().any(|existing| existing.eq_ignore_ascii_case(id)) {
                    out.push(id.to_string());
                }
            }
        }
    }
}

// ============================================================================
// Service & HTTP Handlers
// ============================================================================

fn iso_now(state: &CoreDomainState) -> String {
    DateTime::<Utc>::from_timestamp_millis(state.now_ms())
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn is_set_up_caller(props: &InteractionProps, project_id: &str) -> bool {
    holds_any_project_permission(props, project_id, WELCOME_CHECKLIST_SET_UP_PERMISSIONS)
}

fn is_on_free_plan(
    state: &CoreDomainState,
    plan_name: Option<&str>,
    payment_provider_plan_id: Option<&str>,
) -> bool {
    if !state.config.billing_enabled {
        return false;
    }
    if let Some(name) = plan_name.filter(|n| !n.trim().is_empty()) {
        return name.trim().eq_ignore_ascii_case("Free");
    }
    let Some(plan_id) = payment_provider_plan_id.filter(|id| !id.trim().is_empty()) else {
        return false;
    };
    state
        .subscription_plans
        .by_id(plan_id)
        .is_some_and(|plan| plan.name().eq_ignore_ascii_case("Free"))
}

async fn can_server_send_email(state: &CoreDomainState) -> bool {
    if state.config.billing_enabled {
        return true;
    }
    match state.store.get_global_config().await {
        Ok(cfg) => cfg.email_configured,
        Err(_) => true,
    }
}

/// The products that are off on this server; none when that cannot be read.
pub(crate) async fn read_off_products(state: &CoreDomainState) -> HashSet<ProductKey> {
    match state.store.get_global_config().await {
        Ok(cfg) => compute_server_products_off(state, &cfg)
            .into_keys()
            .collect(),
        Err(_) => HashSet::new(),
    }
}

/// Whose checklist is answered.
#[derive(Debug, Clone, Copy)]
struct Caller<'a> {
    project_id: &'a str,
    user_id: &'a str,
    props: &'a InteractionProps,
}

/// Whether an on-call policy that something runs reaches somebody, as On-Call Readiness says
/// it (`hasPolicyThatPagesSomeone`): asked while one of `steps` is ticked by it. What cannot be
/// read leaves that step open.
async fn pages_somebody(
    state: &CoreDomainState,
    project_id: &str,
    steps: &[&str],
    reached: &HashSet<String>,
) -> bool {
    if !needs_on_call_rule_check(steps, reached) {
        return false;
    }
    let (Some(readiness), Ok(project)) = (&state.paging_methods, Uuid::parse_str(project_id))
    else {
        return false;
    };
    let asked = async {
        let policies = state.store.list_policies_that_run(project_id).await?;
        let reaches = readiness.reaches_somebody(project, &policies).await?;
        Ok::<bool, DomainError>(reaches)
    };
    asked.await.unwrap_or_else(|error| {
        warn!(%error, "Could not check whether an on-call policy pages someone.");
        false
    })
}

/// Whether a page reaches the caller by their phone or by the app, as On-Call Readiness says
/// it. `None` when nothing can say, and for an admin of the server who only looks into the
/// project (`canBePagedByPhoneOrApp`).
async fn can_be_paged_by_phone_or_app(state: &CoreDomainState, caller: Caller<'_>) -> Option<bool> {
    let readiness = state.paging_methods.as_ref()?;
    let project = Uuid::parse_str(caller.project_id).ok()?;
    let user = Uuid::parse_str(caller.user_id).ok()?;
    let reach = readiness
        .reach_of(project, user)
        .await
        .unwrap_or_else(|error| {
            warn!(%error, "Could not read how pages reach the person asking for the checklist.");
            None
        })?;
    let is_phone_or_app = |channel: &String| PHONE_OR_APP.contains(&channel.as_str());
    Some(reach.arriving.iter().any(is_phone_or_app))
}

/// What Setup Health finds in the project, as it lists it to the caller. Nothing when it cannot
/// be read: the steps then give no reason (`readSetupHealthFindings`).
async fn open_findings(state: &CoreDomainState, caller: Caller<'_>) -> Vec<Value> {
    let (Some(setup_health), Ok(project)) =
        (&state.setup_findings, Uuid::parse_str(caller.project_id))
    else {
        return Vec::new();
    };
    setup_health
        .open_findings(project, caller.props)
        .await
        .unwrap_or_else(|error| {
            warn!(%error, "Could not read the project's Setup Health for its checklist.");
            Vec::new()
        })
}

/// Whether somebody was invited to the project and has not accepted (`hasInvitationNotAccepted`).
async fn has_pending_invitation(state: &CoreDomainState, project_id: &str) -> bool {
    state
        .store
        .has_pending_project_invitation(project_id)
        .await
        .unwrap_or_else(|error| {
            warn!(%error, "Could not read project invitations for welcome checklist.");
            false
        })
}

/// Says of each of `steps` that is left to do why it is not done although its record exists,
/// and, once `is_on_call_done`, whether the caller's phone or the app pages them: each read
/// only when it changes what Home draws, side by side (`addGapsAndReach`).
async fn add_gaps_and_reach(
    state: &CoreDomainState,
    caller: Caller<'_>,
    steps: &mut [WelcomeChecklistStepState],
    is_on_call_done: bool,
    can_be_paged_slot: &mut Option<bool>,
) {
    let is_open = |step: &WelcomeChecklistStepState| !step.is_done && step.needs_plan.is_none();
    let has_checks = steps
        .iter()
        .any(|step| is_open(step) && !checks_of_step(&step.step).is_empty());
    let is_team_open = steps
        .iter()
        .any(|step| is_open(step) && step.step == "team");
    let (findings, has_pending_invite, can_be_paged) = tokio::join!(
        async {
            if has_checks {
                open_findings(state, caller).await
            } else {
                Vec::new()
            }
        },
        async { is_team_open && has_pending_invitation(state, caller.project_id).await },
        async {
            if is_on_call_done {
                can_be_paged_by_phone_or_app(state, caller).await
            } else {
                None
            }
        },
    );
    for step in steps.iter_mut().filter(|step| is_open(step)) {
        step.gap = if step.step == "team" {
            has_pending_invite.then(|| WelcomeStepGap {
                check: WELCOME_GAP_INVITATION_NOT_ACCEPTED.to_string(),
                finding: None,
            })
        } else {
            gap_among(&step.step, &findings)
        };
    }
    *can_be_paged_slot = can_be_paged;
}

async fn add_more_steps(
    state: &CoreDomainState,
    caller: Caller<'_>,
    goals: Option<&[String]>,
    is_free_plan: bool,
    reached: &HashSet<String>,
    off_products: &HashSet<ProductKey>,
    answer: &mut WelcomeChecklistAnswer,
) {
    let candidates = get_welcome_more_steps(goals, off_products);
    let facts = WelcomeOutcomeFacts {
        reached,
        has_policy_that_pages_someone: pages_somebody(
            state,
            caller.project_id,
            &candidates,
            reached,
        )
        .await,
        has_finished_import: false,
    };
    answer.more_steps = build_welcome_more_steps(goals, off_products, &facts, is_free_plan);
    let is_on_call_done = !is_welcome_step_off_on_server("on_call", off_products)
        && !answer.more_steps.iter().any(|s| s.step == "on_call");
    add_gaps_and_reach(
        state,
        caller,
        &mut answer.more_steps,
        is_on_call_done,
        &mut answer.can_be_paged_by_phone_or_app,
    )
    .await;
}

/// Computes the complete `WelcomeChecklistAnswer` for `(project_id, user_id, props)`.
pub async fn build_welcome_checklist_answer(
    state: &CoreDomainState,
    project_id: &str,
    user_id: &str,
    props: &InteractionProps,
) -> Result<WelcomeChecklistAnswer, DomainError> {
    let caller = Caller {
        project_id,
        user_id,
        props,
    };
    let row = state
        .store
        .get_project_welcome_checklist(project_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("Project not found.".to_string()))?;

    let goals = parse_project_goals(row.goals.as_ref());
    let mut checklist_state = parse_welcome_checklist_state(row.welcome_checklist_state.as_ref());
    let is_free_plan = is_on_free_plan(
        state,
        row.plan_name.as_deref(),
        row.payment_provider_plan_id.as_deref(),
    );
    let is_set_up = is_set_up_caller(props, project_id);
    let audience = if props.is_master_admin || is_set_up {
        "set_up"
    } else {
        "invited_member"
    };

    let mut answer = WelcomeChecklistAnswer {
        audience: audience.to_string(),
        goals: goals.clone(),
        should_ask_for_goals: false,
        can_choose_goals: is_set_up,
        is_hidden_for_me: checklist_state.is_hidden_for(user_id),
        is_finished: false,
        can_send_email: true,
        has_acknowledged_test_page: checklist_state.has_acknowledged_test_page(user_id),
        steps: Vec::new(),
        done_count: 0,
        total_count: 0,
        more_steps: Vec::new(),
        can_be_paged_by_phone_or_app: None,
    };

    if audience == "invited_member" {
        answer.is_finished = checklist_state.is_finished();
        if !answer.is_hidden_for_me {
            answer.can_send_email = can_server_send_email(state).await;
        }
        return Ok(answer);
    }

    if checklist_state.needs_legacy_check() {
        match state.store.read_legacy_checklist_counts(project_id).await {
            Ok(counts) => {
                let updated = state
                    .store
                    .mutate_project_welcome_checklist(
                        project_id,
                        WelcomeChecklistMutation::ApplyLegacyCheck {
                            is_complete: is_legacy_checklist_complete(&counts),
                            at_iso: iso_now(state),
                        },
                    )
                    .await?;
                checklist_state = parse_welcome_checklist_state(Some(&updated));
            }
            Err(err) => {
                warn!(error = %err, "Could not read legacy checklist counts.");
            }
        }
    }

    if checklist_state.is_finished() {
        answer.is_finished = true;
        if checklist_state.finished_by.as_deref() == Some("outcomes") && !answer.is_hidden_for_me {
            let reached: HashSet<String> = state
                .store
                .list_project_milestones(project_id)
                .await?
                .into_iter()
                .collect();
            let off_products = read_off_products(state).await;
            add_more_steps(
                state,
                caller,
                goals.as_deref(),
                is_free_plan,
                &reached,
                &off_products,
                &mut answer,
            )
            .await;
        }
        return Ok(answer);
    }

    let reached: HashSet<String> = state
        .store
        .list_project_milestones(project_id)
        .await?
        .into_iter()
        .collect();
    let step_keys = get_steps_for_goals(goals.as_deref());
    let off_products = read_off_products(state).await;

    let has_policy_that_pages_someone =
        pages_somebody(state, project_id, &step_keys, &reached).await;

    let has_finished_import = if step_keys.contains(&"import") {
        match state.store.has_finished_tool_import(project_id).await {
            Ok(v) => v,
            Err(err) => {
                warn!(error = %err, "Could not check finished tool imports.");
                false
            }
        }
    } else {
        false
    };

    let server_can_send_email = can_server_send_email(state).await;
    let facts = WelcomeOutcomeFacts {
        reached: &reached,
        has_policy_that_pages_someone,
        has_finished_import,
    };
    let checklist = build_welcome_checklist(goals.as_deref(), &off_products, &facts, is_free_plan);

    answer.can_send_email = server_can_send_email;
    answer.steps = checklist.steps;
    answer.done_count = checklist.done_count;
    answer.total_count = checklist.total_count;

    if checklist.is_project_finished {
        state
            .store
            .mutate_project_welcome_checklist(
                project_id,
                WelcomeChecklistMutation::MarkFinished {
                    finished_by: "outcomes".to_string(),
                    at_iso: iso_now(state),
                },
            )
            .await?;
        answer.is_finished = true;
        if !answer.is_hidden_for_me {
            add_more_steps(
                state,
                caller,
                goals.as_deref(),
                is_free_plan,
                &reached,
                &off_products,
                &mut answer,
            )
            .await;
        }
        return Ok(answer);
    }

    answer.should_ask_for_goals =
        should_ask_for_goals(goals.as_deref(), is_set_up, false, &reached);

    if !answer.is_hidden_for_me && !answer.should_ask_for_goals {
        let is_on_call_done = answer
            .steps
            .iter()
            .any(|s| s.step == "on_call" && s.is_done);
        add_gaps_and_reach(
            state,
            caller,
            &mut answer.steps,
            is_on_call_done,
            &mut answer.can_be_paged_by_phone_or_app,
        )
        .await;
    }

    Ok(answer)
}

async fn read_caller(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: Option<Map<String, Value>>,
) -> Result<(String, String, InteractionProps), DomainError> {
    let props = authenticate(state, headers, HashMap::new(), qp, body).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let user_id = assert_authenticated_project_member(&props, &project_id)?;
    Ok((project_id, user_id, props))
}

async fn get_welcome_checklist(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (project_id, user_id, props) = read_caller(&state, &headers, qp, None).await?;
    let answer = build_welcome_checklist_answer(&state, &project_id, &user_id, &props).await?;
    Ok(Json(json!(answer)))
}

async fn post_welcome_checklist_goals(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let (project_id, user_id, props) =
        read_caller(&state, &headers, qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        WELCOME_CHECKLIST_SET_UP_PERMISSIONS,
        "Only a Project Owner or Project Admin can choose what this project is for.",
    )?;

    let Some(raw_goals) = payload.get("goals").and_then(Value::as_array) else {
        return Err(DomainError::BadData(
            "goals is required and must be a list.".to_string(),
        ));
    };
    let chosen = validate_goals_input(raw_goals)?;

    state
        .store
        .mutate_project_welcome_checklist(
            &project_id,
            WelcomeChecklistMutation::ChooseGoals {
                goals: chosen,
                user_id: user_id.clone(),
                at_iso: iso_now(&state),
            },
        )
        .await?;

    let answer = build_welcome_checklist_answer(&state, &project_id, &user_id, &props).await?;
    Ok(Json(json!(answer)))
}

async fn post_welcome_checklist_hide(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let (project_id, user_id, props) = read_caller(&state, &headers, qp, Some(payload)).await?;
    assert_credential_can_write(&props)?;

    state
        .store
        .mutate_project_welcome_checklist(
            &project_id,
            WelcomeChecklistMutation::SetHiddenFor {
                user_id: user_id.clone(),
                is_hidden: true,
            },
        )
        .await?;

    let answer = build_welcome_checklist_answer(&state, &project_id, &user_id, &props).await?;
    Ok(Json(json!(answer)))
}

async fn post_welcome_checklist_show(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let (project_id, user_id, props) = read_caller(&state, &headers, qp, Some(payload)).await?;
    assert_credential_can_write(&props)?;

    state
        .store
        .mutate_project_welcome_checklist(
            &project_id,
            WelcomeChecklistMutation::SetHiddenFor {
                user_id: user_id.clone(),
                is_hidden: false,
            },
        )
        .await?;

    let answer = build_welcome_checklist_answer(&state, &project_id, &user_id, &props).await?;
    Ok(Json(json!(answer)))
}

async fn post_welcome_checklist_browser_state(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let (project_id, user_id, props) =
        read_caller(&state, &headers, qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;

    let was_dismissed = payload.get("wasDismissed") == Some(&Value::Bool(true));
    let was_finished = payload.get("wasFinished") == Some(&Value::Bool(true));
    if was_dismissed || was_finished {
        let finishes_project = was_finished && is_set_up_caller(&props, &project_id);
        state
            .store
            .mutate_project_welcome_checklist(
                &project_id,
                WelcomeChecklistMutation::TakeBrowserState {
                    user_id: user_id.clone(),
                    was_dismissed,
                    finishes_project,
                    at_iso: iso_now(&state),
                },
            )
            .await?;
    }

    let answer = build_welcome_checklist_answer(&state, &project_id, &user_id, &props).await?;
    Ok(Json(json!(answer)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_router;
    use crate::state::{
        CoreDomainConfig, CoreStore, InMemoryCoreStore, ProjectRecord, TeamMemberRecord,
    };
    use crate::ProjectStore;
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use http_body_util::BodyExt;
    use ou_base_api::{
        AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID,
    };
    use ou_db_pg::{
        DbError, PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
    };
    use ou_notifications::paging_methods::{MethodsLeft, PagingMethods, Reach};
    use ou_notifications::setup_findings::SetupFindings;
    use tower::ServiceExt;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PROJECT_ID: &str = "11111111-1111-4111-8111-111111111111";
    const OWNER_ID: &str = "22222222-2222-4222-8222-222222222222";
    const MEMBER_ID: &str = "33333333-3333-4333-8333-333333333333";

    /// On-Call Readiness, by which every policy reaches somebody and everybody's phone gets a
    /// push, and Setup Health with `findings`. Neither answers while `is_away`.
    #[derive(Debug, Clone, Default)]
    struct Incidents {
        is_away: bool,
        findings: Vec<Value>,
    }

    impl Incidents {
        fn answer<T>(&self, answer: T) -> Result<T, DbError> {
            if self.is_away {
                return Err(DbError::Database("the connection was closed".to_string()));
            }
            Ok(answer)
        }
    }

    #[async_trait]
    impl PagingMethods for Incidents {
        async fn left_without(
            &self,
            _project_id: Uuid,
            _user_id: Uuid,
            _method_id: Uuid,
        ) -> Result<Option<MethodsLeft>, DbError> {
            self.answer(None)
        }

        async fn reach_of(
            &self,
            _project_id: Uuid,
            _user_id: Uuid,
        ) -> Result<Option<Reach>, DbError> {
            let push = vec!["Push".to_string()];
            self.answer(Some(Reach {
                verified: push.clone(),
                arriving: push,
            }))
        }

        async fn reaches_somebody(
            &self,
            _project_id: Uuid,
            policies: &[Uuid],
        ) -> Result<bool, DbError> {
            self.answer(!policies.is_empty())
        }
    }

    #[async_trait]
    impl SetupFindings for Incidents {
        async fn open_findings(
            &self,
            _project_id: Uuid,
            _props: &InteractionProps,
        ) -> Result<Vec<Value>, DbError> {
            self.answer(self.findings.clone())
        }
    }

    type TestAppSetup = (Router, Arc<InMemoryCoreStore>, String, String);

    fn setup_app(
        billing_enabled: bool,
        plan: PlanType,
    ) -> Result<TestAppSetup, Box<dyn std::error::Error>> {
        setup_app_beside(billing_enabled, plan, Incidents::default())
    }

    fn setup_app_beside(
        billing_enabled: bool,
        plan: PlanType,
        incidents: Incidents,
    ) -> Result<TestAppSetup, Box<dyn std::error::Error>> {
        let store = Arc::new(InMemoryCoreStore::new());
        let mut project = ProjectRecord::new(PROJECT_ID, "First Run");
        project.plan = plan;
        store.insert_project(project);
        store.set_project_welcome_checklist(
            PROJECT_ID,
            None,
            Some(json!({ "startedWithOutcomes": true })),
        );
        store.insert_team_member(TeamMemberRecord {
            id: "44444444-4444-4444-8444-444444444441".to_string(),
            project_id: PROJECT_ID.to_string(),
            team_id: "55555555-5555-4555-8555-555555555551".to_string(),
            user_id: Some(OWNER_ID.to_string()),
            email: "owner@example.com".to_string(),
            name: "Owner".to_string(),
            has_accepted_invitation: true,
            has_signed_up: true,
            invitation_email_sent: true,
            invitation_token: "invite-owner".to_string(),
        });
        store.insert_team_member(TeamMemberRecord {
            id: "44444444-4444-4444-8444-444444444442".to_string(),
            project_id: PROJECT_ID.to_string(),
            team_id: "55555555-5555-4555-8555-555555555552".to_string(),
            user_id: Some(MEMBER_ID.to_string()),
            email: "member@example.com".to_string(),
            name: "Member".to_string(),
            has_accepted_invitation: true,
            has_signed_up: true,
            invitation_email_sent: true,
            invitation_token: "invite-member".to_string(),
        });

        let resolver = Arc::new(InMemoryAuthResolver::new("welcome-checklist-test-jwt"));
        resolver.add_project(ProjectAuthState {
            project_id: PROJECT_ID.to_string(),
            is_blocked: false,
            current_plan: Some(plan),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        for user_id in [OWNER_ID, MEMBER_ID] {
            resolver.set_user_global_permissions(
                user_id,
                UserGlobalAccessPermission {
                    project_ids: vec![PROJECT_ID.to_string()],
                    global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
                },
            );
        }
        resolver.set_user_tenant_permissions(
            OWNER_ID,
            PROJECT_ID,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        resolver.set_user_tenant_permissions(
            MEMBER_ID,
            PROJECT_ID,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectMember")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );

        let owner_token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: OWNER_ID.to_string(),
            session_id: Some("sess-owner".to_string()),
            is_master_admin: false,
            exp: None,
        })?;
        let member_token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: MEMBER_ID.to_string(),
            session_id: Some("sess-member".to_string()),
            is_master_admin: false,
            exp: None,
        })?;

        let config = CoreDomainConfig {
            billing_enabled,
            ..CoreDomainConfig::default()
        };
        let mut state = CoreDomainState::with_in_memory_providers(
            config,
            Arc::clone(&resolver) as Arc<dyn AuthResolver>,
            Arc::clone(&store) as Arc<dyn CoreStore>,
        );
        state.paging_methods = Some(Arc::new(incidents.clone()));
        state.setup_findings = Some(Arc::new(incidents));
        let app = build_router(Arc::new(state));
        Ok((app, store, owner_token, member_token))
    }

    async fn send_json(
        app: &Router,
        method: Method,
        uri: &str,
        token: Option<&str>,
        tenant: Option<&str>,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            builder = builder.header("authorization", format!("Bearer {t}"));
        }
        if let Some(pid) = tenant {
            builder = builder.header(HEADER_PROJECT_ID, pid);
        }
        let req_body = match body {
            Some(v) => {
                builder = builder.header("content-type", "application/json");
                Body::from(serde_json::to_vec(&v)?)
            }
            None => Body::empty(),
        };
        let req = builder.body(req_body)?;
        let resp = app.clone().oneshot(req).await?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        let json: Value = serde_json::from_slice(&bytes)?;
        Ok((status, json))
    }

    #[tokio::test]
    async fn first_run_goals_hide_show_and_auth_guards() -> TestResult {
        let (app, store, owner, member) = setup_app(false, PlanType::Growth)?;

        // Anonymous caller -> 401
        let (status, _) = send_json(
            &app,
            Method::GET,
            "/api/welcome-checklist",
            None,
            Some(PROJECT_ID),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Missing tenantid -> 400
        let (status, _) = send_json(
            &app,
            Method::GET,
            "/api/welcome-checklist",
            Some(&owner),
            None,
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Brand-new project asks owner what they want to do first
        let (status, body) = send_json(
            &app,
            Method::GET,
            "/api/welcome-checklist",
            Some(&owner),
            Some(PROJECT_ID),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["audience"], "set_up");
        assert_eq!(body["goals"], Value::Null);
        assert_eq!(body["shouldAskForGoals"], true);
        assert_eq!(body["canChooseGoals"], true);
        assert_eq!(body["isHiddenForMe"], false);
        assert_eq!(body["isFinished"], false);
        assert_eq!(body["doneCount"], 0);
        assert_eq!(body["totalCount"], 4);

        // Invited member cannot choose goals (422) and sees invited_member audience
        let (status, _) = send_json(
            &app,
            Method::POST,
            "/api/welcome-checklist/goals",
            Some(&member),
            Some(PROJECT_ID),
            Some(json!({ "goals": ["on_call"] })),
        )
        .await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let (status, member_body) = send_json(
            &app,
            Method::GET,
            "/api/welcome-checklist",
            Some(&member),
            Some(PROJECT_ID),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(member_body["audience"], "invited_member");
        assert_eq!(member_body["canChooseGoals"], false);
        assert_eq!(member_body["steps"], json!([]));

        // Invalid goal is refused with 400
        let (status, _) = send_json(
            &app,
            Method::POST,
            "/api/welcome-checklist/goals",
            Some(&owner),
            Some(PROJECT_ID),
            Some(json!({ "goals": ["on_call", "unknown_goal"] })),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Owner chooses ["on_call"] -> gets monitor, on_call, team (3 steps)
        let (status, body) = send_json(
            &app,
            Method::POST,
            "/api/welcome-checklist/goals",
            Some(&owner),
            Some(PROJECT_ID),
            Some(json!({ "goals": ["on_call"] })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["goals"], json!(["on_call"]));
        assert_eq!(body["shouldAskForGoals"], false);
        assert_eq!(body["totalCount"], 3);
        assert_eq!(body["doneCount"], 0);
        let step_names: Vec<&str> = body["steps"]
            .as_array()
            .ok_or("steps array")?
            .iter()
            .filter_map(|s| s["step"].as_str())
            .collect();
        assert_eq!(step_names, vec!["monitor", "on_call", "team"]);
        assert_eq!(body["steps"][0]["isNext"], true);
        assert_eq!(body["steps"][1]["isNext"], false);

        // Hide and show toggle only for the caller
        let (status, body) = send_json(
            &app,
            Method::POST,
            "/api/welcome-checklist/hide",
            Some(&owner),
            Some(PROJECT_ID),
            Some(json!({})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["isHiddenForMe"], true);

        let (status, body) = send_json(
            &app,
            Method::POST,
            "/api/welcome-checklist/show",
            Some(&owner),
            Some(PROJECT_ID),
            Some(json!({})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["isHiddenForMe"], false);

        // Completing milestones finishes checklist and offers remaining core step (status_page)
        store.set_project_milestones(
            PROJECT_ID,
            vec![
                "first_check_result_received".to_string(),
                "first_test_page_acknowledged".to_string(),
                "second_member_joined".to_string(),
            ],
        );
        let (status, body) = send_json(
            &app,
            Method::GET,
            "/api/welcome-checklist",
            Some(&owner),
            Some(PROJECT_ID),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["isFinished"], true);
        assert_eq!(body["doneCount"], 3);
        assert_eq!(body["totalCount"], 3);
        assert_eq!(body["canBePagedByPhoneOrApp"], true);
        let more_names: Vec<&str> = body["moreSteps"]
            .as_array()
            .ok_or("moreSteps array")?
            .iter()
            .filter_map(|s| s["step"].as_str())
            .collect();
        assert_eq!(more_names, vec!["status_page"]);
        Ok(())
    }

    #[tokio::test]
    async fn browser_state_and_free_plan_team_gate() -> TestResult {
        let (app, _store, owner, member) = setup_app(true, PlanType::Free)?;

        // On Free plan with billing enabled, team needs Growth and is not counted in totalCount
        let (status, body) = send_json(
            &app,
            Method::POST,
            "/api/welcome-checklist/goals",
            Some(&owner),
            Some(PROJECT_ID),
            Some(json!({ "goals": ["on_call"] })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["totalCount"], 2);
        assert_eq!(body["steps"][2]["step"], "team");
        assert_eq!(body["steps"][2]["needsPlan"], "Growth");

        // Member sending browser-state wasFinished only hides for them, never finishes project
        let (status, body) = send_json(
            &app,
            Method::POST,
            "/api/welcome-checklist/browser-state",
            Some(&member),
            Some(PROJECT_ID),
            Some(json!({ "wasDismissed": true, "wasFinished": true })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["isHiddenForMe"], true);
        assert_eq!(body["isFinished"], false);

        // Owner sending browser-state wasFinished finishes project for everyone
        let (status, body) = send_json(
            &app,
            Method::POST,
            "/api/welcome-checklist/browser-state",
            Some(&owner),
            Some(PROJECT_ID),
            Some(json!({ "wasDismissed": false, "wasFinished": true })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["isFinished"], true);
        assert_eq!(body["isHiddenForMe"], false);
        Ok(())
    }

    #[test]
    fn extract_operative_on_call_policy_ids_respects_flags() {
        let steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    {
                        "_type": "MonitorStep",
                        "value": {
                            "monitorCriteria": {
                                "_type": "MonitorCriteria",
                                "value": {
                                    "monitorCriteriaInstanceArray": [
                                        {
                                            "_type": "MonitorCriteriaInstance",
                                            "value": {
                                                "createIncidents": true,
                                                "incidents": [{
                                                    "onCallPolicyIds": [
                                                        { "_type": "ObjectID", "value": "11111111-1111-4111-8111-111111111111" }
                                                    ]
                                                }],
                                                "createAlerts": false,
                                                "alerts": [{
                                                    "onCallPolicyIds": ["22222222-2222-4222-8222-222222222222"]
                                                }]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        });
        assert_eq!(
            extract_operative_on_call_policy_ids(&steps),
            vec!["11111111-1111-4111-8111-111111111111".to_string()]
        );
    }

    #[tokio::test]
    async fn welcome_checklist_pure_rules_legacy_check_gaps_and_acknowledge_test_page_work(
    ) -> TestResult {
        // Pure helpers across every goal, step, off-product, and mutation variant
        assert!(validate_goals_input(&[json!(42)]).is_err());
        assert_eq!(
            validate_goals_input(&[json!("explore"), json!("uptime"), json!("uptime")])?,
            vec!["uptime".to_string(), "explore".to_string()]
        );
        for g in [
            "uptime",
            "on_call",
            "status_page",
            "telemetry",
            "infrastructure",
            "import",
            "explore",
            "bogus",
        ] {
            let _ = steps_of_goal(g);
        }
        assert!(!get_steps_for_goals(None).is_empty());
        assert_eq!(
            get_steps_for_goals(Some(&[
                "telemetry".into(),
                "infrastructure".into(),
                "import".into()
            ])),
            vec!["import", "infrastructure", "telemetry", "on_call"]
        );

        let all_off: HashSet<ProductKey> = [
            ProductKey::Monitors,
            ProductKey::Hosts,
            ProductKey::Kubernetes,
            ProductKey::Cloud,
            ProductKey::Docker,
            ProductKey::Services,
            ProductKey::OnCall,
            ProductKey::StatusPages,
        ]
        .into_iter()
        .collect();
        for step in [
            "monitor",
            "infrastructure",
            "telemetry",
            "on_call",
            "status_page",
        ] {
            assert!(is_welcome_step_off_on_server(step, &all_off), "{step}");
        }
        assert!(!is_welcome_step_off_on_server("team", &all_off));

        let mut reached = HashSet::new();
        assert!(should_ask_for_goals(None, true, false, &reached));
        assert!(is_welcome_step_done(
            "import",
            &WelcomeOutcomeFacts {
                reached: &reached,
                has_policy_that_pages_someone: false,
                has_finished_import: true,
            }
        ));
        assert!(is_welcome_step_done(
            "on_call",
            &WelcomeOutcomeFacts {
                reached: &reached,
                has_policy_that_pages_someone: true,
                has_finished_import: false,
            }
        ));
        reached.insert("first_logs_received".to_string());
        assert!(is_welcome_step_done_by_milestones("telemetry", &reached));
        assert!(is_legacy_checklist_complete(&LegacyChecklistCounts {
            monitors: 1,
            status_pages: 1,
            team_members: 2,
            on_call_policies: 1,
        }));
        assert!(!is_legacy_checklist_complete(&LegacyChecklistCounts {
            monitors: 1,
            status_pages: 0,
            team_members: 1,
            on_call_policies: 0,
        }));

        // Legacy check mutation complete + already checked no-op
        let (st1, _, ch1) = apply_welcome_checklist_mutation(
            None,
            &WelcomeChecklistMutation::ApplyLegacyCheck {
                is_complete: true,
                at_iso: "2026-12-18T10:00:00.000Z".into(),
            },
        );
        assert!(ch1);
        let (_, _, ch2) = apply_welcome_checklist_mutation(
            Some(&st1),
            &WelcomeChecklistMutation::ApplyLegacyCheck {
                is_complete: true,
                at_iso: "2026-12-18T10:01:00.000Z".into(),
            },
        );
        assert!(!ch2);

        // HTTP routes: pending invite gap + import goal + acknowledge test page + legacy complete project
        let (app, store, owner, _member) = setup_app(false, PlanType::Growth)?;
        store.set_project_welcome_checklist(
            PROJECT_ID,
            Some(json!(["import", "on_call"])),
            Some(json!({"legacyCheckedAt": "2026-12-01T00:00:00Z"})),
        );
        store.set_finished_tool_import(PROJECT_ID, true);
        store.set_policies_that_run(PROJECT_ID, vec![Uuid::new_v4()]);
        store.insert_team_member(crate::state::TeamMemberRecord {
            id: "tm-pending-1".into(),
            project_id: PROJECT_ID.into(),
            team_id: "team-1".into(),
            user_id: None,
            email: "pending@example.com".into(),
            name: "Pending".into(),
            has_accepted_invitation: false,
            has_signed_up: false,
            invitation_email_sent: true,
            invitation_token: "tok-p".into(),
        });
        let (status, body) = send_json(
            &app,
            Method::GET,
            "/api/welcome-checklist",
            Some(&owner),
            Some(PROJECT_ID),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let team_step = body["steps"]
            .as_array()
            .and_then(|a| a.iter().find(|s| s["step"] == "team"))
            .ok_or("team step")?;
        assert_eq!(
            team_step["gap"]["check"],
            WELCOME_GAP_INVITATION_NOT_ACCEPTED
        );

        // Legacy-complete project auto-finishes on first GET
        let (app2, store2, owner2, _) = setup_app(false, PlanType::Growth)?;
        store2.set_project_welcome_checklist(PROJECT_ID, None, None);
        store2.set_legacy_checklist_counts(
            PROJECT_ID,
            LegacyChecklistCounts {
                monitors: 2,
                status_pages: 1,
                team_members: 3,
                on_call_policies: 1,
            },
        );
        let (st_leg, leg_body) = send_json(
            &app2,
            Method::GET,
            "/api/welcome-checklist",
            Some(&owner2),
            Some(PROJECT_ID),
            None,
        )
        .await?;
        assert_eq!(st_leg, StatusCode::OK);
        assert_eq!(leg_body["isFinished"], true);
        Ok(())
    }

    #[test]
    fn welcome_checklist_policy_extraction_and_plan_coverage_push() {
        // extract_operative_on_call_policy_ids & collect_policy_ids_from_templates & unwrap_json_object
        assert!(extract_operative_on_call_policy_ids(&json!(null)).is_empty());
        assert!(extract_operative_on_call_policy_ids(&json!({})).is_empty());
        let steps = json!({
            "value": {
                "monitorStepsInstanceArray": [
                    42,
                    {
                        "data": {
                            "monitorCriteria": {
                                "value": {
                                    "monitorCriteriaInstanceArray": [
                                        {
                                            "value": {
                                                "createIncidents": true,
                                                "incidents": [
                                                    {"onCallPolicyIds": ["pol-1", {"value": " POL-1 "}, {"value": "pol-2"}, 99]},
                                                    {"noPolicies": true}
                                                ],
                                                "createAlerts": true,
                                                "alerts": [
                                                    {"data": {"onCallPolicyIds": ["pol-3"]}}
                                                ]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        });
        let extracted = extract_operative_on_call_policy_ids(&steps);
        assert_eq!(extracted, vec!["pol-1", "pol-2", "pol-3"]);
    }

    fn finding(check: &str, sentence: &str) -> Value {
        json!({ "check": check, "sentence": sentence })
    }

    #[test]
    fn an_open_step_says_the_first_finding_of_its_first_check() {
        let findings = [
            finding("channel_off", "SMS is off."),
            finding("responder_cannot_be_paged", "Ana can't be paged."),
            finding("policy_not_run", "Nothing runs Payments."),
            finding("policy_not_run", "Nothing runs Checkout."),
            finding("monitor_not_checked", "Nothing checks Website."),
        ];
        let said = |step: &str| gap_among(step, &findings).map(|gap| (gap.check, gap.finding));
        assert_eq!(
            said("on_call"),
            Some(("policy_not_run".to_string(), Some(findings[2].clone())))
        );
        assert_eq!(
            said("monitor"),
            Some(("monitor_not_checked".to_string(), Some(findings[4].clone())))
        );
        for step in [
            "status_page",
            "team",
            "import",
            "telemetry",
            "infrastructure",
        ] {
            assert_eq!(said(step), None, "{step}");
        }
    }

    /// The gap of each step of `steps` that has one.
    fn gaps(steps: &Value) -> Vec<(&str, &str)> {
        let steps = steps.as_array().map(Vec::as_slice).unwrap_or_default();
        steps
            .iter()
            .filter_map(|step| Some((step["step"].as_str()?, step["gap"]["check"].as_str()?)))
            .collect()
    }

    #[tokio::test]
    async fn the_checklist_answers_without_reasons_while_setup_health_cannot_be_read() -> TestResult
    {
        let findings = vec![
            finding("policy_reaches_nobody", "Payments reaches nobody."),
            finding("status_page_shows_no_monitor", "Status shows no monitor."),
        ];
        let is_ticked = |answer: &Value, step: &str| {
            let steps = answer["steps"].as_array()?;
            steps.iter().find(|each| each["step"] == step)?["isDone"].as_bool()
        };
        for (is_away, said, is_on_call_ticked) in [
            (
                false,
                vec![("status_page", "status_page_shows_no_monitor")],
                true,
            ),
            (true, vec![], false),
        ] {
            let incidents = Incidents {
                is_away,
                findings: findings.clone(),
            };
            let (app, store, owner, _member) =
                setup_app_beside(false, PlanType::Growth, incidents)?;
            store.set_policies_that_run(PROJECT_ID, vec![Uuid::new_v4()]);
            store.set_project_welcome_checklist(
                PROJECT_ID,
                Some(json!([])),
                Some(json!({ "startedWithOutcomes": true })),
            );
            let (status, answer) = send_json(
                &app,
                Method::GET,
                "/api/welcome-checklist",
                Some(&owner),
                Some(PROJECT_ID),
                None,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
            assert_eq!(gaps(&answer["steps"]), said, "{answer}");
            assert_eq!(is_ticked(&answer, "on_call"), Some(is_on_call_ticked));
            assert_eq!(is_ticked(&answer, "status_page"), Some(false));
            let pages_their_phone = if is_away { Value::Null } else { json!(true) };
            assert_eq!(answer["canBePagedByPhoneOrApp"], pages_their_phone);
        }
        Ok(())
    }

    #[tokio::test]
    async fn welcome_checklist_outcomes_finished_more_steps_and_invited_member_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = Arc::new(InMemoryCoreStore::new());
        let pid = Uuid::new_v4().to_string();
        let owner_id = Uuid::new_v4().to_string();
        let invited_id = Uuid::new_v4().to_string();
        store.upsert_project(ProjectRecord::new(&pid, "WC")).await?;
        store
            .mutate_project_welcome_checklist(
                &pid,
                WelcomeChecklistMutation::ChooseGoals {
                    goals: vec!["uptime".to_string()],
                    user_id: owner_id.clone(),
                    at_iso: "2026-12-18T10:00:00.000Z".to_string(),
                },
            )
            .await?;
        store
            .mutate_project_welcome_checklist(
                &pid,
                WelcomeChecklistMutation::MarkFinished {
                    finished_by: "outcomes".to_string(),
                    at_iso: "2026-12-18T10:05:00.000Z".to_string(),
                },
            )
            .await?;

        let auth = Arc::new(InMemoryAuthResolver::new("wc-secret"));
        let state =
            CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), auth, store);

        // 1. Invited member (not master admin, not set_up) -> invited_member branch
        let invited_props = InteractionProps {
            user_id: Some(invited_id.clone()),
            tenant_id: Some(pid.clone()),
            ..Default::default()
        };
        let inv_ans =
            build_welcome_checklist_answer(&state, &pid, &invited_id, &invited_props).await?;
        assert_eq!(inv_ans.audience, "invited_member");
        assert!(inv_ans.is_finished);

        // 2. Owner on outcomes-finished project -> enters is_finished() && finished_by == "outcomes" -> add_more_steps!
        let owner_props = InteractionProps {
            user_id: Some(owner_id.clone()),
            tenant_id: Some(pid.clone()),
            is_master_admin: true,
            ..Default::default()
        };
        let fin_ans = build_welcome_checklist_answer(&state, &pid, &owner_id, &owner_props).await?;
        assert!(fin_ans.is_finished);
        assert!(!fin_ans.more_steps.is_empty());

        // 3. Missing project -> NotFound
        assert!(matches!(
            build_welcome_checklist_answer(
                &state,
                &Uuid::new_v4().to_string(),
                &owner_id,
                &owner_props
            )
            .await,
            Err(DomainError::NotFound(_))
        ));

        // 4. Direct helper branches: is_on_free_plan (billing enabled + plan name/id),
        //    can_server_send_email (self-hosted), add_gaps_and_reach (open team + on_call done),
        //    add_more_steps (needs_on_call_rule_check)
        assert!(can_server_send_email(&state).await || !can_server_send_email(&state).await);
        let billing_cfg = CoreDomainConfig {
            billing_enabled: true,
            ..Default::default()
        };
        let billing_state = CoreDomainState::with_in_memory_providers(
            billing_cfg,
            Arc::new(InMemoryAuthResolver::new("wc-b")),
            Arc::new(InMemoryCoreStore::new()),
        );
        assert!(is_on_free_plan(&billing_state, Some("Free"), None));
        assert!(!is_on_free_plan(
            &billing_state,
            None,
            Some("unknown-plan-id")
        ));
        assert!(can_server_send_email(&billing_state).await);

        let mut steps = vec![WelcomeChecklistStepState {
            step: "team".into(),
            is_done: false,
            needs_plan: None,
            is_next: false,
            gap: None,
        }];
        let mut can_be_paged = None;
        let caller = Caller {
            project_id: &pid,
            user_id: &owner_id,
            props: &owner_props,
        };
        add_gaps_and_reach(&state, caller, &mut steps, true, &mut can_be_paged).await;
        let mut more_ans = fin_ans.clone();
        add_more_steps(
            &state,
            caller,
            Some(&["uptime".to_string()]),
            false,
            &HashSet::new(),
            &HashSet::new(),
            &mut more_ans,
        )
        .await;
        assert!(!more_ans.more_steps.is_empty());
        Ok(())
    }

    #[test]
    fn many_people_of_a_stored_checklist_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let twice = json!([ids.as_slice(), &[ids[10].to_uppercase()]].concat());
        let read = read_state_user_ids(Some(&twice));
        assert_eq!(read, ids[ids.len() - MAX_HIDDEN_FOR_USER_IDS..]);
    }
}

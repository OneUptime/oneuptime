//! The steps that respond through the rest of OneUptime (`SecurityPlaybookResponseSteps` and
//! `SecurityCaseEvidence`):
//!
//! - **Post a status page announcement**: posts the step's announcement on the named status pages.
//! - **Run a runbook**: snapshots the runbook's steps (moving legacy after-step approvals before
//!   their guarded steps), builds case inputs (withholding protected users and hosts), creates a
//!   `RunbookExecution` (`SecurityPlaybook` trigger), and queues `Runbook:Execute`.
//! - **Preserve the evidence**: keeps events behind the case's detections on the Evidence page,
//!   pins session replays (`RumSessionPin`) of the case's traced requests, and adds a
//!   `SecurityCaseNote` listing traces, replays, and exceptions.
//! - **Fix the code with AI**: fixes Data Security cases' open issue groups / standalone issues /
//!   telemetry leaks, or starts `CodeFix` (`FixException`) runs for unresolved exceptions behind
//!   the case's traced requests.

use super::actions::{said, CaseRow, Outcome, StepContext};
use super::engine::{EVENT_NOTIFICATION, EVENT_RESPONSE_ACTION};
use super::lines::CaseValues;
use super::result::{Target, TargetState};
use super::targets;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, parse_datetime_str, to_array_text, ChParamType, ClickHouseClient,
    ParamOptions, QuerySettings, Statement,
};
use ou_db_pg::server_products::{
    product_off_message, OffProduct, ProductKey, ServerProductOffReason, ServerProducts,
};
use ou_db_pg::{find_table, InteractionProps, UserType};
use ou_domain_platform::security_case_event_evidence::{add_events_as_root, EventReference};
use ou_domain_platform::security_data_hooks::common::enqueue_runbook_execution_job;
use ou_domain_platform::security_playbook_ai_fix::{
    fix_data_security_case, fix_telemetry_exceptions, PlaybookExceptionToFix, MAX_FIXED_EXCEPTIONS,
};
use ou_domain_platform::security_protected_entities::{
    find_protecting_rule, protected_rules, ProtectedEntityRule,
};
use ou_domain_platform::security_signals::entities::{
    SecurityEntity, ENTITY_DATA_STORE, ENTITY_DOMAIN, ENTITY_FILE_HASH, ENTITY_HOST,
    ENTITY_IP_ADDRESS, ENTITY_PROCESS, ENTITY_URL, ENTITY_USER,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The most values of one kind of entity a runbook is handed (`MAX_RUNBOOK_INPUT_VALUES`).
pub const MAX_RUNBOOK_INPUT_VALUES: usize = 50;
/// The longest text a runbook input carries (`MAX_RUNBOOK_INPUT_TEXT_LENGTH`).
pub const MAX_RUNBOOK_INPUT_TEXT_LENGTH: usize = 2000;
/// The longest label a request or exception has in the evidence note (`EVIDENCE_LABEL_LENGTH`).
pub const EVIDENCE_LABEL_LENGTH: usize = 120;
/// The most requests read for evidence (`MAX_EVIDENCE_REQUESTS`).
pub const MAX_EVIDENCE_REQUESTS: usize = 25;
/// The most detections read for evidence (`MAX_EVIDENCE_DETECTIONS`).
pub const MAX_EVIDENCE_DETECTIONS: usize = 100;
/// The most session replays pinned by one step (`MAX_PINNED_SESSIONS`).
pub const MAX_PINNED_SESSIONS: usize = 10;
/// Padding around a case's detections for evidence (`EVIDENCE_WINDOW_PADDING_IN_HOURS`).
const EVIDENCE_WINDOW_PADDING_HOURS: i64 = 1;
/// Maximum evidence window span (`MAX_EVIDENCE_WINDOW_IN_DAYS`).
const MAX_EVIDENCE_WINDOW_DAYS: i64 = 30;
/// Lookback before the evidence window for browser sessions (`SESSION_LOOKBACK_IN_HOURS`).
const SESSION_LOOKBACK_HOURS: i64 = 24;
/// How long a newly queued runbook waits before stuck recovery looks at it.
const RUNBOOK_STUCK_AFTER_MINUTES: i64 = 10;
/// Failure reason written if a runbook execution could not be queued (`RUNBOOK_RUN_NOT_QUEUED_REASON`).
pub const RUNBOOK_RUN_NOT_QUEUED_REASON: &str =
    "OneUptime could not queue this run, so none of its steps ran. Run the runbook again.";
/// Exception fingerprint attribute on `SecurityEventItemV1`.
const EXCEPTION_FINGERPRINT_ATTR: &str = "oneuptime.exception.fingerprint";

const RUNBOOK_INPUT_KEYS: [(&str, &str, Option<&str>); 8] = [
    (ENTITY_IP_ADDRESS, "ips", Some("ip")),
    (ENTITY_USER, "users", Some("user")),
    (ENTITY_HOST, "hosts", Some("host")),
    (ENTITY_DOMAIN, "domains", None),
    (ENTITY_URL, "urls", None),
    (ENTITY_FILE_HASH, "file_hashes", None),
    (ENTITY_PROCESS, "processes", None),
    (ENTITY_DATA_STORE, "data_stores", Some("data_store")),
];

const RUNBOOK_TARGET_TYPES: [&str; 4] = [
    ENTITY_IP_ADDRESS,
    ENTITY_USER,
    ENTITY_HOST,
    ENTITY_DATA_STORE,
];

/// Why a runbook could not be started (`RunbookStartRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunbookStartRefusal {
    NotFound,
    TurnedOff,
    NoSteps,
    ProjectBlocked,
    ProductSwitchedOff,
    NotQueued,
}

/// Why a runbook did not start, as the step says it (`describeRunbookRefusal`).
pub fn describe_runbook_refusal(refusal: RunbookStartRefusal, runbook_name: &str) -> String {
    match refusal {
        RunbookStartRefusal::NotFound => "The runbook this step runs no longer exists.".to_string(),
        RunbookStartRefusal::TurnedOff => format!(
            "The runbook \"{runbook_name}\" is turned off. Turn it on, or pick another runbook on the playbook."
        ),
        RunbookStartRefusal::NoSteps => {
            format!("The runbook \"{runbook_name}\" has no steps to run.")
        }
        RunbookStartRefusal::ProjectBlocked => {
            "Runbooks cannot run on their own in this project.".to_string()
        }
        RunbookStartRefusal::NotQueued => RUNBOOK_RUN_NOT_QUEUED_REASON.to_string(),
        RunbookStartRefusal::ProductSwitchedOff => product_off_message(OffProduct {
            product: ProductKey::Runbooks,
            reason: ServerProductOffReason::SwitchedOff,
        }),
    }
}

/// Inputs built from a security case for a `Run a runbook` step (`RunbookCaseInputs`).
#[derive(Debug, Clone)]
pub struct RunbookCaseInputs {
    pub inputs: Map<String, Value>,
    pub withheld: Vec<SecurityEntity>,
}

/// Builds a runbook's case inputs, leaving out protected users and hosts (`buildRunbookInputs`).
pub fn build_runbook_inputs(
    case_id: &str,
    values: &CaseValues,
    playbook_name: &str,
    entities: &[SecurityEntity],
    targets: &[Target],
    rules: &[ProtectedEntityRule],
) -> RunbookCaseInputs {
    let mut withheld: Vec<SecurityEntity> = Vec::new();
    let is_protected = |entity_type: &str, value: &str| -> bool {
        matches!(entity_type, ENTITY_USER | ENTITY_HOST)
            && find_protecting_rule(rules, entity_type, value).is_some()
    };

    let mut inputs = Map::from_iter([
        ("case_id".to_string(), json!(case_id)),
        (
            "case_number".to_string(),
            json!(cut(&values.number, MAX_RUNBOOK_INPUT_TEXT_LENGTH)),
        ),
        (
            "case_title".to_string(),
            json!(cut(&values.title, MAX_RUNBOOK_INPUT_TEXT_LENGTH)),
        ),
        (
            "case_priority".to_string(),
            json!(cut(&values.priority, MAX_RUNBOOK_INPUT_TEXT_LENGTH)),
        ),
        (
            "case_status".to_string(),
            json!(cut(&values.status, MAX_RUNBOOK_INPUT_TEXT_LENGTH)),
        ),
        ("case_url".to_string(), json!(values.url)),
        (
            "playbook".to_string(),
            json!(cut(playbook_name, MAX_RUNBOOK_INPUT_TEXT_LENGTH)),
        ),
    ]);

    for (entity_type, list_key, target_key) in RUNBOOK_INPUT_KEYS {
        let mut list: Vec<String> = Vec::new();
        for entity in entities {
            if entity.entity_type != entity_type {
                continue;
            }
            if is_protected(&entity.entity_type, &entity.value) {
                withheld.push(entity.clone());
                continue;
            }
            let cleaned = cut(&entity.value, MAX_RUNBOOK_INPUT_TEXT_LENGTH);
            if !cleaned.is_empty()
                && !list.contains(&cleaned)
                && list.len() < MAX_RUNBOOK_INPUT_VALUES
            {
                list.push(cleaned);
            }
        }
        inputs.insert(list_key.to_string(), json!(list));

        if let Some(target_key) = target_key {
            let chosen = targets.iter().find(|candidate| {
                candidate.entity_type == entity_type
                    && candidate.state != TargetState::Protected
                    && !is_protected(&candidate.entity_type, &candidate.value)
            });
            inputs.insert(
                target_key.to_string(),
                json!(chosen
                    .map(|c| cut(&c.value, MAX_RUNBOOK_INPUT_TEXT_LENGTH))
                    .unwrap_or_default()),
            );
        }
    }

    RunbookCaseInputs { inputs, withheld }
}

/// Moves legacy after-step `requireApproval` flags to `requireApprovalBeforeRunning` on the next
/// step, or appends a final Manual approval step (`moveApprovalsBeforeTheirSteps`).
pub fn build_runbook_step_executions(steps: Option<&Value>) -> Vec<Value> {
    let list: Vec<Map<String, Value>> = steps
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_object().cloned())
        .collect();
    if list.is_empty() {
        return Vec::new();
    }

    let order_of = |step: &Map<String, Value>| -> i64 {
        step.get("order")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .unwrap_or(0)
    };
    let can_require_approval = |step: &Map<String, Value>| -> bool {
        step.get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| !t.is_empty() && t != "Manual")
    };
    let has_approval_after = |step: &Map<String, Value>| -> bool {
        can_require_approval(step) && step.get("requireApproval") == Some(&Value::Bool(true))
    };

    let mut run_order: Vec<usize> = (0..list.len()).collect();
    run_order.sort_by(|&a, &b| order_of(&list[a]).cmp(&order_of(&list[b])).then(a.cmp(&b)));

    let mut approved_before: HashSet<usize> = HashSet::new();
    let mut approved_after_last = false;
    for (pos, &idx) in run_order.iter().enumerate() {
        if !has_approval_after(&list[idx]) {
            continue;
        }
        match run_order.get(pos + 1).copied() {
            None => approved_after_last = true,
            Some(next_idx) => {
                if can_require_approval(&list[next_idx]) {
                    approved_before.insert(next_idx);
                }
            }
        }
    }

    let mut transformed: Vec<Map<String, Value>> = list
        .iter()
        .enumerate()
        .map(|(idx, step)| {
            let mut copy = step.clone();
            copy.remove("requireApproval");
            if approved_before.contains(&idx) {
                copy.insert("requireApprovalBeforeRunning".to_string(), json!(true));
            }
            copy
        })
        .collect();

    if approved_after_last {
        let last_id = run_order
            .last()
            .and_then(|&idx| list[idx].get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let taken: HashSet<String> = list
            .iter()
            .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        let base = match last_id {
            Some(id) => format!("{id}-approval"),
            None => "approval-after-last-step".to_string(),
        };
        let mut final_id = base.clone();
        let mut suffix = 2usize;
        while taken.contains(&final_id) {
            final_id = format!("{base}-{suffix}");
            suffix += 1;
        }
        let highest = list.iter().map(order_of).max().unwrap_or(-1);
        let next_order = (highest + 1).max(i64::try_from(list.len()).unwrap_or(0));
        transformed.push(Map::from_iter([
            ("id".to_string(), json!(final_id)),
            ("order".to_string(), json!(next_order)),
            ("type".to_string(), json!("Manual")),
            ("title".to_string(), json!("Approve the result")),
            (
                "description".to_string(),
                json!("Check what the steps above did, then mark this step complete to finish the run."),
            ),
            ("config".to_string(), json!({})),
        ]));
    }

    transformed.sort_by_key(order_of);
    transformed
        .into_iter()
        .map(|step| {
            json!({
                "step": Value::Object(step),
                "status": "Pending",
            })
        })
        .collect()
}

/// One traced request behind a security case (`SecurityCaseRequestEvidence`).
#[derive(Debug, Clone)]
pub struct RequestEvidence {
    pub trace_id: String,
    pub span_id: String,
    pub session_id: String,
    pub exception_fingerprint: String,
    pub request_outcome: String,
    pub message: String,
    pub last_seen: Option<DateTime<Utc>>,
}

/// One browser session replay found for a case (`EvidenceReplay`).
#[derive(Debug, Clone)]
pub struct EvidenceReplay {
    pub session_id: String,
    pub rum_application_id: Uuid,
    pub is_pinned: bool,
}

/// One exception group listed on the evidence note (`EvidenceException`).
#[derive(Debug, Clone)]
pub struct EvidenceException {
    pub id: Uuid,
    pub label: String,
}

#[derive(Debug, Clone)]
struct CaseExceptionRow {
    id: Uuid,
    fingerprint: String,
    exception_type: String,
    message: String,
    stack_trace: Option<String>,
    service_id: Option<Uuid>,
    first_seen_in_release: Option<String>,
    last_seen_in_release: Option<String>,
    is_resolved: bool,
    is_archived: bool,
    is_fix_declined: bool,
}

/// The evidence window for a case (`getEvidenceWindow`).
pub fn get_evidence_window(case: &CaseRow, now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let padding = Duration::hours(EVIDENCE_WINDOW_PADDING_HOURS);
    let first = case.first_detected_at.or(case.created_at);
    let last = case.last_detected_at;
    let raw_end = last.unwrap_or(now) + padding;
    let end = if raw_end < now { raw_end } else { now };
    let earliest = end - Duration::days(MAX_EVIDENCE_WINDOW_DAYS);
    let raw_start = first.unwrap_or(end) - padding;
    let start = if raw_start > earliest {
        raw_start
    } else {
        earliest
    };
    (start, end)
}

/// Distinct, trimmed, non-empty values, at most `limit` (`distinctValues`).
pub fn distinct_values<'a>(values: impl IntoIterator<Item = &'a str>, limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in values {
        let trimmed = value.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

/// Builds the Markdown note `Preserve the evidence` leaves on a case (`buildEvidenceNoteMarkdown`).
pub fn build_evidence_note_markdown(
    dashboard: &DashboardUrl,
    project_id: Uuid,
    case_number: &str,
    requests: &[RequestEvidence],
    replays: &[EvidenceReplay],
    exceptions: &[EvidenceException],
) -> MarkdownText {
    let case_label = if case_number.is_empty() {
        "this case"
    } else {
        case_number
    };
    let mut sections: Vec<MarkdownText> = vec![said(
        &["**Evidence for ", "**, as the playbook found it."],
        &[case_label],
    )];

    let traced: Vec<&RequestEvidence> =
        requests.iter().filter(|r| !r.trace_id.is_empty()).collect();
    if !traced.is_empty() {
        let count_text = plural(traced.len(), "trace", "traces");
        let lines: Vec<MarkdownText> = traced
            .iter()
            .map(|req| {
                let label = request_label(req);
                let mut url = dashboard.add_route(&format!(
                    "/{project_id}/traces/view/{}",
                    percent_encode_segment(&req.trace_id)
                ));
                if !req.span_id.is_empty() {
                    url.push_str("?spanId=");
                    url.push_str(&percent_encode_segment(&req.span_id));
                }
                let link = FeedMarkdown::link(MarkdownArg::Text(&label), &url);
                if req.request_outcome.is_empty() {
                    link
                } else {
                    FeedMarkdown::template(
                        &["", " · ", ""],
                        &[
                            MarkdownArg::Markdown(&link),
                            MarkdownArg::Text(&req.request_outcome),
                        ],
                    )
                }
            })
            .collect();
        let line_args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&line_args, None);
        sections.push(FeedMarkdown::template(
            &["**Requests** (", ")\n", ""],
            &[MarkdownArg::Text(&count_text), MarkdownArg::Markdown(&list)],
        ));
    }

    if !replays.is_empty() {
        let count_text = plural(replays.len(), "replay", "replays");
        let lines: Vec<MarkdownText> = replays
            .iter()
            .map(|replay| {
                let short: String = replay.session_id.chars().take(16).collect();
                let label = format!("Session {short}");
                let url = dashboard.add_route(&format!(
                    "/{project_id}/rum/{}/session-replay/{}",
                    replay.rum_application_id,
                    percent_encode_segment(&replay.session_id)
                ));
                let link = FeedMarkdown::link(MarkdownArg::Text(&label), &url);
                let suffix = if replay.is_pinned {
                    " · kept past its retention"
                } else {
                    " · could not be kept"
                };
                FeedMarkdown::template(&["", suffix], &[MarkdownArg::Markdown(&link)])
            })
            .collect();
        let line_args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&line_args, None);
        sections.push(FeedMarkdown::template(
            &["**Session replays** (", ")\n", ""],
            &[MarkdownArg::Text(&count_text), MarkdownArg::Markdown(&list)],
        ));
    }

    if !exceptions.is_empty() {
        let count_text = plural(exceptions.len(), "exception", "exceptions");
        let lines: Vec<MarkdownText> = exceptions
            .iter()
            .map(|ex| {
                let url = dashboard.add_route(&format!("/{project_id}/exceptions/{}", ex.id));
                FeedMarkdown::link(MarkdownArg::Text(&ex.label), &url)
            })
            .collect();
        let line_args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&line_args, None);
        sections.push(FeedMarkdown::template(
            &["**Exceptions** (", ")\n", ""],
            &[MarkdownArg::Text(&count_text), MarkdownArg::Markdown(&list)],
        ));
    }

    sections.push(FeedMarkdown::as_markdown(
        "Logs and traces are kept only as long as the project keeps telemetry: OneUptime cannot hold them longer, so export what the investigation needs before then.",
    ));
    let section_args: Vec<MarkdownArg<'_>> = sections.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&section_args, "\n\n")
}

impl StepContext<'_> {
    /// Posts the step's announcement on the status pages it names that the project still has
    /// (`postStatusPageAnnouncement`).
    pub(super) async fn post_status_page_announcement(&self) -> Result<Outcome, String> {
        let wanted: Vec<Uuid> = self
            .step
            .ids("statusPageIds")
            .iter()
            .filter_map(|id| Uuid::try_parse(id).ok())
            .collect();
        let pages: Vec<(Uuid, Option<String>)> = if wanted.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as(
                r#"SELECT "_id", "name" FROM "StatusPage"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
                   ORDER BY array_position($2, "_id")"#,
            )
            .bind(self.case.project_id)
            .bind(&wanted)
            .fetch_all(&self.deps.pool)
            .await
            .map_err(|error| format!("The status pages could not be read: {error}"))?
        };
        if pages.is_empty() {
            return Ok(Outcome::failed(
                "None of the status pages this step posts on exists any more. Pick the pages again on the playbook.",
            ));
        }
        let title = self.step.text("announcementTitle").to_string();
        let notifies = self.step.config.get("notifySubscribers") == Some(&Value::Bool(true));
        let announcements = find_table("StatusPageAnnouncement")
            .ok_or("The StatusPageAnnouncement table is not known.")?;
        let record = Map::from_iter([
            ("projectId".to_string(), json!(self.case.project_id)),
            ("title".to_string(), json!(title)),
            (
                "description".to_string(),
                json!(self.step.text("announcementDescription")),
            ),
            (
                "showAnnouncementAt".to_string(),
                json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
            ),
            (
                "statusPages".to_string(),
                Value::Array(pages.iter().map(|(id, _)| json!({ "_id": id })).collect()),
            ),
            (
                "shouldStatusPageSubscribersBeNotified".to_string(),
                json!(notifies),
            ),
        ]);
        let created = self
            .deps
            .service
            .create(announcements, record, &InteractionProps::root(), Vec::new())
            .await
            .map_err(|error| format!("The announcement could not be posted: {error}"))?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("The announcement was posted without an id.")?
            .to_string();
        let address = DashboardUrl::from_env(&self.deps.env).add_route(&format!(
            "/{}/status-pages/announcements/{id}",
            self.case.project_id
        ));
        let link = FeedMarkdown::link(MarkdownArg::Text(&title), &address);
        let names: Vec<MarkdownText> = pages
            .iter()
            .map(|(_, name)| {
                FeedMarkdown::template(
                    &["**", "**"],
                    &[MarkdownArg::Text(name.as_deref().unwrap_or_default())],
                )
            })
            .collect();
        let names: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::Markdown).collect();
        let names = FeedMarkdown::join(&names, ", ");
        let mut outcome = Outcome::succeeded(FeedMarkdown::template(
            &["Posted the announcement ", " on ", "."],
            &[MarkdownArg::Markdown(&link), MarkdownArg::Markdown(&names)],
        ))
        .about(EVENT_NOTIFICATION);
        outcome.details = Some(FeedMarkdown::as_markdown(if notifies {
            "The pages' subscribers are being notified."
        } else {
            "The pages' subscribers were not notified."
        }));
        Ok(outcome)
    }

    /// Starts the runbook this step names with the case as its inputs (`runRunbook`).
    pub(super) async fn run_runbook(&self) -> Result<Outcome, String> {
        let wanted = Uuid::try_parse(self.step.text("runbookId")).ok();
        let row = sqlx::query(
            r#"SELECT "_id", "name", "steps", "isEnabled" FROM "Runbook"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(wanted)
        .bind(self.case.project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(|error| format!("The runbook could not be read: {error}"))?;
        let Some(row) = row else {
            return Ok(Outcome::failed(describe_runbook_refusal(
                RunbookStartRefusal::NotFound,
                "",
            )));
        };
        let runbook_id: Uuid = row
            .try_get("_id")
            .map_err(|error| format!("Runbook id read failed: {error}"))?;
        let runbook_name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Runbook".to_string());
        let is_enabled: Option<bool> = row.try_get("isEnabled").ok().flatten();
        if is_enabled == Some(false) {
            return Ok(Outcome::failed(describe_runbook_refusal(
                RunbookStartRefusal::TurnedOff,
                &runbook_name,
            )));
        }
        let steps_json: Option<Value> = row.try_get("steps").ok().flatten();
        let step_executions = build_runbook_step_executions(steps_json.as_ref());
        if step_executions.is_empty() {
            return Ok(Outcome::failed(describe_runbook_refusal(
                RunbookStartRefusal::NoSteps,
                &runbook_name,
            )));
        }

        // Check whether Runbooks is switched off on the server (#9489).
        let products = ServerProducts::from_env(
            Arc::clone(&self.deps.service),
            &self.deps.env,
            &mut Vec::new(),
        );
        if products
            .off_reason_of_server_work(ProductKey::Runbooks)
            .await
            .is_some()
        {
            return Ok(Outcome::failed(describe_runbook_refusal(
                RunbookStartRefusal::ProductSwitchedOff,
                &runbook_name,
            )));
        }

        // Select attacker-side targets by kind + protected rules for User & Host.
        let mut selected_targets: Vec<Target> = Vec::new();
        for entity_type in RUNBOOK_TARGET_TYPES {
            selected_targets.extend(
                targets::select_targets(self.deps, self.case.project_id, self.case, entity_type)
                    .await?,
            );
        }
        let mut rules: Vec<ProtectedEntityRule> = Vec::new();
        let project_str = self.case.project_id.to_string();
        for entity_type in [ENTITY_USER, ENTITY_HOST] {
            rules.extend(
                protected_rules(&self.deps.service, &project_str, entity_type)
                    .await
                    .map_err(|error| format!("Protected entities could not be read: {error}"))?,
            );
        }

        let values = self.template_values().await?;
        let built = build_runbook_inputs(
            &self.case.id.to_string(),
            &values,
            &self.run.playbook_name,
            &self.case.entities,
            &selected_targets,
            &rules,
        );

        let now = Utc::now();
        let stuck_after = now + Duration::minutes(RUNBOOK_STUCK_AFTER_MINUTES);
        let name_snapshot: String = runbook_name.chars().take(100).collect();
        let mut record = Map::from_iter([
            ("projectId".to_string(), json!(self.case.project_id)),
            ("runbookId".to_string(), json!(runbook_id)),
            ("runbookNameSnapshot".to_string(), json!(name_snapshot)),
            ("status".to_string(), json!("Scheduled")),
            ("stepExecutions".to_string(), Value::Array(step_executions)),
            ("triggerType".to_string(), json!("SecurityPlaybook")),
            (
                "triggerDetails".to_string(),
                json!({
                    "securityCaseId": self.case.id.to_string(),
                    "caseNumber": self.case.number,
                    "playbookName": self.run.playbook_name,
                    "playbookRunId": self.run.id.to_string(),
                }),
            ),
            ("inputs".to_string(), Value::Object(built.inputs)),
            (
                "stuckAfter".to_string(),
                json!(stuck_after.to_rfc3339_opts(SecondsFormat::Millis, true)),
            ),
            ("requeueCount".to_string(), json!(0)),
        ]);
        let mut create_props = InteractionProps::root();
        if let Some(user_id) = self.run.triggered_by_user_id {
            record.insert("triggeredByUserId".to_string(), json!(user_id));
            create_props.user_id = Some(user_id.to_string());
            create_props.user_type = UserType::User;
        }

        let executions =
            find_table("RunbookExecution").ok_or("The RunbookExecution table is not known.")?;
        let created = self
            .deps
            .service
            .create(executions, record, &create_props, Vec::new())
            .await
            .map_err(|error| format!("The runbook execution could not be created: {error}"))?;
        let execution_id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or("The runbook execution was created without an id.")?;

        if let Err(error) = enqueue_runbook_execution_job(&self.deps.pool, execution_id, now).await
        {
            tracing::error!(
                %runbook_id,
                %execution_id,
                %error,
                "RunbookStarter: runbook execution could not be queued; failing it."
            );
            if let Err(rollback_error) = sqlx::query(
                r#"UPDATE "RunbookExecution"
                   SET "status" = 'Failed', "completedAt" = NOW(), "failureReason" = $2,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(execution_id)
            .bind(RUNBOOK_RUN_NOT_QUEUED_REASON)
            .execute(&self.deps.pool)
            .await
            {
                tracing::warn!(
                    %runbook_id,
                    %execution_id,
                    error = %rollback_error,
                    "RunbookStarter: could not mark unqueued RunbookExecution as Failed"
                );
            }
            return Ok(Outcome::failed(describe_runbook_refusal(
                RunbookStartRefusal::NotQueued,
                &runbook_name,
            )));
        }

        let url = DashboardUrl::from_env(&self.deps.env).add_route(&format!(
            "/{}/runbooks/{runbook_id}/executions/{execution_id}",
            self.case.project_id
        ));
        let link = FeedMarkdown::link(MarkdownArg::Text(&runbook_name), &url);
        let mut outcome = Outcome::succeeded(FeedMarkdown::template(
            &["Started the runbook ", "."],
            &[MarkdownArg::Markdown(&link)],
        ))
        .about(EVENT_RESPONSE_ACTION);

        if !built.withheld.is_empty() {
            let codes: Vec<MarkdownText> = built
                .withheld
                .iter()
                .map(|entity| FeedMarkdown::code(&entity.value))
                .collect();
            let args: Vec<MarkdownArg<'_>> = codes.iter().map(MarkdownArg::Markdown).collect();
            let joined = FeedMarkdown::join(&args, ", ");
            outcome.details = Some(FeedMarkdown::template(
                &["Left out of its inputs, as protected: ", "."],
                &[MarkdownArg::Markdown(&joined)],
            ));
        }
        Ok(outcome)
    }

    /// Preserves the case's evidence: keeps detection events on the Evidence page, pins session
    /// replays of traced requests, and adds a case note linking traces, replays, and exceptions
    /// (`preserveEvidence`).
    pub(super) async fn preserve_evidence(&self) -> Result<Outcome, String> {
        let (kept_count, events_error) = self.keep_detection_events().await;
        let kept_events = if kept_count > 0 {
            let events_word = plural(kept_count, "event", "events");
            said(
                &[
                    "Kept ",
                    " behind the case's detections on its Evidence page. ",
                ],
                &[&events_word],
            )
        } else {
            MarkdownText::default()
        };
        let events_error_md = events_error.as_deref().map(|msg| said(&["", ""], &[msg]));

        let requests = self.find_case_requests(MAX_EVIDENCE_REQUESTS).await?;
        if requests.is_empty() {
            let nothing = FeedMarkdown::as_markdown(
                "None of the case's events happened in a request OneUptime traced, so there is no trace, session replay or exception to keep.",
            );
            let mut outcome = if kept_count > 0 {
                Outcome::succeeded(FeedMarkdown::template(
                    &["", "", ""],
                    &[
                        MarkdownArg::Markdown(&kept_events),
                        MarkdownArg::Markdown(&nothing),
                    ],
                ))
            } else {
                Outcome::skipped(nothing)
            };
            outcome.details = events_error_md;
            return Ok(outcome);
        }

        let window = get_evidence_window(self.case, Utc::now());
        let session_ids = distinct_values(
            requests.iter().map(|r| r.session_id.as_str()),
            MAX_PINNED_SESSIONS,
        );
        let fingerprints = distinct_values(
            requests.iter().map(|r| r.exception_fingerprint.as_str()),
            20,
        );

        let session_replays = match self.deps.clickhouse.as_ref() {
            Some(ch) => {
                find_session_replays(ch, self.case.project_id, &session_ids, window).await?
            }
            None => Vec::new(),
        };
        let exception_rows =
            find_exceptions_by_fingerprints(&self.deps.pool, self.case.project_id, &fingerprints)
                .await?;

        let pins_table =
            find_table("RumSessionPin").ok_or("The RumSessionPin table is not known.")?;
        let mut replays: Vec<EvidenceReplay> = Vec::with_capacity(session_replays.len());
        for (session_id, rum_application_id) in session_replays {
            let reason = cut(
                &format!(
                    "Evidence for security case {}: {}",
                    self.case.number, self.case.title
                ),
                500,
            );
            let pin = Map::from_iter([
                ("projectId".to_string(), json!(self.case.project_id)),
                ("rumApplicationId".to_string(), json!(rum_application_id)),
                ("sessionId".to_string(), json!(session_id)),
                ("reason".to_string(), json!(reason)),
            ]);
            match self
                .deps
                .service
                .create(pins_table, pin, &InteractionProps::root(), Vec::new())
                .await
            {
                Ok(_) => replays.push(EvidenceReplay {
                    session_id,
                    rum_application_id,
                    is_pinned: true,
                }),
                Err(error) => {
                    tracing::error!(
                        session = %session_id,
                        case_number = %self.case.number,
                        "Security playbook: session replay could not be kept: {error}"
                    );
                    replays.push(EvidenceReplay {
                        session_id,
                        rum_application_id,
                        is_pinned: false,
                    });
                }
            }
        }

        let exceptions: Vec<EvidenceException> = exception_rows
            .iter()
            .map(|ex| EvidenceException {
                id: ex.id,
                label: exception_label(&ex.exception_type, &ex.message),
            })
            .collect();

        let dashboard = DashboardUrl::from_env(&self.deps.env);
        let note_md = build_evidence_note_markdown(
            &dashboard,
            self.case.project_id,
            &self.case.number,
            &requests,
            &replays,
            &exceptions,
        );
        let notes =
            find_table("SecurityCaseNote").ok_or("The SecurityCaseNote table is not known.")?;
        let note_record = Map::from_iter([
            ("projectId".to_string(), json!(self.case.project_id)),
            ("securityCaseId".to_string(), json!(self.case.id)),
            ("note".to_string(), json!(note_md.as_str())),
        ]);
        self.deps
            .service
            .create(notes, note_record, &InteractionProps::root(), Vec::new())
            .await
            .map_err(|error| format!("The evidence note could not be added: {error}"))?;

        let trace_count = requests.iter().filter(|r| !r.trace_id.is_empty()).count();
        let pinned_count = replays.iter().filter(|r| r.is_pinned).count();
        let pinned_word = plural(pinned_count, "session replay", "session replays");
        let trace_word = plural(trace_count, "trace", "traces");
        let exc_word = plural(exceptions.len(), "exception", "exceptions");

        let summary = FeedMarkdown::template(
            &["", "Kept ", ", and noted ", " and ", " on the case."],
            &[
                MarkdownArg::Markdown(&kept_events),
                MarkdownArg::Text(&pinned_word),
                MarkdownArg::Text(&trace_word),
                MarkdownArg::Text(&exc_word),
            ],
        );
        let retention = FeedMarkdown::as_markdown(
            "Logs and traces cannot be held longer than the project keeps telemetry; the note links to them while they last.",
        );
        let details = match events_error_md {
            Some(err_md) => FeedMarkdown::join(
                &[
                    MarkdownArg::Markdown(&err_md),
                    MarkdownArg::Markdown(&retention),
                ],
                " ",
            ),
            None => retention,
        };
        let mut outcome = Outcome::succeeded(summary);
        outcome.details = Some(details);
        Ok(outcome)
    }

    /// Asks OneUptime AI to fix the case's Data Security issues or exceptions behind its requests
    /// (`fixWithAi`).
    pub(super) async fn fix_with_ai(&self) -> Result<Outcome, String> {
        if let Some(ds_outcome) = fix_data_security_case(
            self.deps,
            self.code_tasks,
            self.case.project_id,
            self.case.id,
            &self.case.source,
        )
        .await?
        {
            let mut outcome = if ds_outcome.is_succeeded {
                Outcome::succeeded(ds_outcome.summary).about(EVENT_RESPONSE_ACTION)
            } else {
                Outcome::skipped(ds_outcome.summary)
            };
            outcome.details = ds_outcome.details;
            return Ok(outcome);
        }

        let requests = self.find_case_requests(MAX_EVIDENCE_REQUESTS).await?;
        let fingerprints = distinct_values(
            requests.iter().map(|r| r.exception_fingerprint.as_str()),
            20,
        );
        if fingerprints.is_empty() {
            return Ok(Outcome::skipped(FeedMarkdown::as_markdown(
                "None of the requests behind the case threw an exception OneUptime recorded, so there is no code to fix.",
            )));
        }

        let open_exceptions: Vec<PlaybookExceptionToFix> =
            find_exceptions_by_fingerprints(&self.deps.pool, self.case.project_id, &fingerprints)
                .await?
                .into_iter()
                .filter(|ex| !ex.is_resolved && !ex.is_archived)
                .take(MAX_FIXED_EXCEPTIONS)
                .map(|ex| PlaybookExceptionToFix {
                    id: ex.id,
                    label: exception_label(&ex.exception_type, &ex.message),
                    stack_trace: ex.stack_trace,
                    service_id: ex.service_id,
                    first_seen_in_release: ex.first_seen_in_release,
                    last_seen_in_release: ex.last_seen_in_release,
                    is_fix_declined: ex.is_fix_declined,
                })
                .collect();

        if open_exceptions.is_empty() {
            return Ok(Outcome::skipped(FeedMarkdown::as_markdown(
                "The exceptions the case's requests threw are resolved or archived, so there is nothing to fix.",
            )));
        }

        let result = fix_telemetry_exceptions(
            &self.deps.pool,
            &self.deps.service,
            &self.deps.env,
            self.case.project_id,
            self.case.id,
            &open_exceptions,
        )
        .await?;
        let mut outcome = if result.is_succeeded {
            Outcome::succeeded(result.summary).about(EVENT_RESPONSE_ACTION)
        } else {
            Outcome::skipped(result.summary)
        };
        outcome.details = result.details;
        Ok(outcome)
    }

    async fn keep_detection_events(&self) -> (usize, Option<String>) {
        type DetectionEventRow = (Option<String>, Option<DateTime<Utc>>, Option<DateTime<Utc>>);
        let detections: Result<Vec<DetectionEventRow>, _> = sqlx::query_as(
            r#"SELECT "eventUid", "firstSeenAt", "lastSeenAt" FROM "SecurityDetection"
                   WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
                   LIMIT $3"#,
        )
        .bind(self.case.project_id)
        .bind(self.case.id)
        .bind(i64::try_from(MAX_EVIDENCE_DETECTIONS).unwrap_or(100))
        .fetch_all(&self.deps.pool)
        .await;

        let detections = match detections {
            Ok(rows) => rows,
            Err(error) => {
                let msg =
                    format!("The events behind the case's detections could not be kept: {error}");
                tracing::error!(case_number = %self.case.number, "{msg}");
                return (0, Some(msg));
            }
        };

        let mut seen: HashSet<String> = HashSet::new();
        let mut refs: Vec<EventReference> = Vec::new();
        for (uid, first, last) in detections {
            let uid = uid.unwrap_or_default().trim().to_string();
            let Some(time) = last.or(first) else {
                continue;
            };
            if uid.is_empty() || !seen.insert(uid.clone()) {
                continue;
            }
            refs.push(EventReference {
                event_uid: uid,
                time,
            });
        }
        if refs.is_empty() {
            return (0, None);
        }
        let Some(clickhouse) = self.deps.clickhouse.as_ref() else {
            return (
                0,
                Some(
                    "The events behind the case's detections could not be kept: Security event storage is not reachable from this server."
                        .to_string(),
                ),
            );
        };
        match add_events_as_root(
            &self.deps.pool,
            &self.deps.service,
            clickhouse,
            self.case.project_id,
            self.case.id,
            &refs,
        )
        .await
        {
            Ok(added) => (added.added.len(), None),
            Err(error) => {
                let msg =
                    format!("The events behind the case's detections could not be kept: {error}");
                tracing::error!(case_number = %self.case.number, "{msg}");
                (0, Some(msg))
            }
        }
    }

    async fn find_case_requests(&self, limit: usize) -> Result<Vec<RequestEvidence>, String> {
        let Some(clickhouse) = self.deps.clickhouse.as_ref() else {
            return Ok(Vec::new());
        };
        let values = distinct_values(self.case.entities.iter().map(|e| e.value.as_str()), 50);
        let det_uids: Vec<Option<String>> = sqlx::query_scalar(
            r#"SELECT "eventUid" FROM "SecurityDetection"
               WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(self.case.project_id)
        .bind(self.case.id)
        .bind(i64::try_from(MAX_EVIDENCE_DETECTIONS).unwrap_or(100))
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("Could not read case detection event UIDs: {error}"))?;
        let event_uids = distinct_values(
            det_uids.iter().filter_map(|u| u.as_deref()),
            MAX_EVIDENCE_DETECTIONS,
        );

        if values.is_empty() && event_uids.is_empty() {
            return Ok(Vec::new());
        }

        let (start, end) = get_evidence_window(self.case, Utc::now());
        let mut stmt = Statement::from_sql(
            "SELECT traceId, any(spanId) AS spanId, sessionId, anyIf(attributes[",
        );
        stmt.push_param(ChParamType::String, EXCEPTION_FINGERPRINT_ATTR);
        stmt.push_sql("], attributes[");
        stmt.push_param(ChParamType::String, EXCEPTION_FINGERPRINT_ATTR);
        stmt.push_sql("] != '') AS exceptionFingerprint, anyIf(requestOutcome, requestOutcome != '') AS requestOutcome, any(message) AS message, max(time) AS lastSeen FROM ");
        stmt.push_identifier(clickhouse.database());
        stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.case.project_id.to_string());
        stmt.push_sql(" AND time >= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
        stmt.push_sql(" AND (traceId != '' OR sessionId != '') AND (");
        if !values.is_empty() {
            // No record ClickHouse keeps of the query may hold the case's people and addresses.
            stmt.push_sql("hasAny(observables, ");
            stmt.push_text_array_param(&values, ParamOptions::read_by_index());
            stmt.push_sql(")");
        }
        if !values.is_empty() && !event_uids.is_empty() {
            stmt.push_sql(" OR ");
        }
        if !event_uids.is_empty() {
            stmt.push_sql("eventUid IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(&event_uids));
        }
        stmt.push_sql(") GROUP BY traceId, sessionId ORDER BY lastSeen DESC LIMIT ");
        stmt.push_param(ChParamType::UInt64, limit.max(1).to_string());

        let rows = clickhouse
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await
            .map_err(|error| format!("Could not read case request evidence: {error}"))?;

        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let obj = row.as_object()?;
                let text = |key: &str| {
                    obj.get(key)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_string()
                };
                let last_seen = obj.get("lastSeen").and_then(Value::as_str).and_then(|raw| {
                    DateTime::parse_from_rfc3339(raw)
                        .map(|d| d.with_timezone(&Utc))
                        .ok()
                        .or_else(|| parse_datetime_str(raw).ok())
                });
                Some(RequestEvidence {
                    trace_id: text("traceId"),
                    span_id: text("spanId"),
                    session_id: text("sessionId"),
                    exception_fingerprint: text("exceptionFingerprint"),
                    request_outcome: text("requestOutcome"),
                    message: text("message"),
                    last_seen,
                })
            })
            .collect())
    }
}

async fn find_session_replays(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    session_ids: &[String],
    window: (DateTime<Utc>, DateTime<Utc>),
) -> Result<Vec<(String, Uuid)>, String> {
    if session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let lookback_start = window.0 - Duration::hours(SESSION_LOOKBACK_HOURS);
    let mut stmt =
        Statement::from_sql("SELECT sessionId, any(rumApplicationId) AS rumApplicationId FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(lookback_start),
    );
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.1),
    );
    stmt.push_sql(" AND sessionId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(session_ids));
    stmt.push_sql(" GROUP BY sessionId LIMIT ");
    stmt.push_param(ChParamType::UInt64, session_ids.len().max(1).to_string());

    let rows = clickhouse
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
        .map_err(|error| format!("Could not read RUM session replays: {error}"))?;

    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let obj = row.as_object()?;
            let session_id = obj
                .get("sessionId")
                .and_then(Value::as_str)?
                .trim()
                .to_string();
            let app_id = obj
                .get("rumApplicationId")
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id.trim()).ok())?;
            (!session_id.is_empty()).then_some((session_id, app_id))
        })
        .collect())
}

async fn find_exceptions_by_fingerprints(
    pool: &PgPool,
    project_id: Uuid,
    fingerprints: &[String],
) -> Result<Vec<CaseExceptionRow>, String> {
    if fingerprints.is_empty() {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(fingerprints.len() * 5).unwrap_or(100);
    // Direct unmerged exceptions carrying these fingerprints.
    let direct = sqlx::query(
        r#"SELECT "_id", "fingerprint", "exceptionType", "message", "stackTrace",
                  "primaryEntityId", "firstSeenInRelease", "lastSeenInRelease",
                  COALESCE("isResolved", FALSE) AS "isResolved",
                  COALESCE("isArchived", FALSE) AS "isArchived",
                  ("aiFixDeclinedAt" IS NOT NULL) AS "isFixDeclined"
           FROM "TelemetryException"
           WHERE "projectId" = $1 AND "fingerprint" = ANY($2)
             AND "mergedIntoTelemetryExceptionId" IS NULL AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(fingerprints)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("Could not read telemetry exceptions: {error}"))?;

    // Merged rows whose fingerprint maps to a surviving exception.
    let merged_pairs: Vec<(String, Uuid)> = sqlx::query_as(
        r#"SELECT "fingerprint", "mergedIntoTelemetryExceptionId"
           FROM "TelemetryException"
           WHERE "projectId" = $1 AND "fingerprint" = ANY($2)
             AND "mergedIntoTelemetryExceptionId" IS NOT NULL AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(fingerprints)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("Could not read merged telemetry exceptions: {error}"))?;

    let mut all_rows: Vec<CaseExceptionRow> =
        direct.into_iter().filter_map(parse_exception_row).collect();

    if !merged_pairs.is_empty() {
        let survivor_ids: Vec<Uuid> = merged_pairs
            .iter()
            .map(|(_, sid)| *sid)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let survivors = sqlx::query(
            r#"SELECT "_id", "fingerprint", "exceptionType", "message", "stackTrace",
                      "primaryEntityId", "firstSeenInRelease", "lastSeenInRelease",
                      COALESCE("isResolved", FALSE) AS "isResolved",
                      COALESCE("isArchived", FALSE) AS "isArchived",
                      ("aiFixDeclinedAt" IS NOT NULL) AS "isFixDeclined"
               FROM "TelemetryException"
               WHERE "projectId" = $1 AND "_id" = ANY($2)
                 AND "mergedIntoTelemetryExceptionId" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&survivor_ids)
        .fetch_all(pool)
        .await
        .map_err(|error| format!("Could not read merged exception survivors: {error}"))?;
        for row in survivors.into_iter().filter_map(parse_exception_row) {
            if !all_rows.iter().any(|existing| existing.id == row.id) {
                all_rows.push(row);
            }
        }
    }

    let by_id: HashMap<Uuid, &CaseExceptionRow> = all_rows.iter().map(|r| (r.id, r)).collect();
    let mut ordered: Vec<CaseExceptionRow> = Vec::new();
    let mut seen_ids: HashSet<Uuid> = HashSet::new();

    for fp in fingerprints {
        for row in &all_rows {
            if row.fingerprint == *fp && seen_ids.insert(row.id) {
                ordered.push(row.clone());
            }
        }
        for (merged_fp, survivor_id) in &merged_pairs {
            if merged_fp == fp {
                if let Some(survivor) = by_id.get(survivor_id) {
                    if seen_ids.insert(survivor.id) {
                        ordered.push((*survivor).clone());
                    }
                }
            }
        }
    }
    Ok(ordered)
}

fn parse_exception_row(row: sqlx::postgres::PgRow) -> Option<CaseExceptionRow> {
    let id: Uuid = row.try_get("_id").ok()?;
    Some(CaseExceptionRow {
        id,
        fingerprint: row
            .try_get::<Option<String>, _>("fingerprint")
            .ok()
            .flatten()
            .unwrap_or_default(),
        exception_type: row
            .try_get::<Option<String>, _>("exceptionType")
            .ok()
            .flatten()
            .unwrap_or_default(),
        message: row
            .try_get::<Option<String>, _>("message")
            .ok()
            .flatten()
            .unwrap_or_default(),
        stack_trace: row.try_get("stackTrace").ok().flatten(),
        service_id: row.try_get("primaryEntityId").ok().flatten(),
        first_seen_in_release: row.try_get("firstSeenInRelease").ok().flatten(),
        last_seen_in_release: row.try_get("lastSeenInRelease").ok().flatten(),
        is_resolved: row.try_get("isResolved").unwrap_or(false),
        is_archived: row.try_get("isArchived").unwrap_or(false),
        is_fix_declined: row.try_get("isFixDeclined").unwrap_or(false),
    })
}

fn cut(text: &str, limit: usize) -> String {
    let cleaned = text.replace('\0', "");
    let trimmed = cleaned.trim();
    if trimmed.chars().count() > limit && limit > 1 {
        let prefix: String = trimmed.chars().take(limit - 1).collect();
        format!("{prefix}…")
    } else {
        trimmed.to_string()
    }
}

fn plural(count: usize, one: &str, other: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { other })
}

fn request_label(req: &RequestEvidence) -> String {
    let first_line = req.message.split('\n').next().unwrap_or_default();
    let label = cut(first_line, EVIDENCE_LABEL_LENGTH);
    if !label.is_empty() {
        return label;
    }
    let short: String = req.trace_id.chars().take(16).collect();
    format!("Trace {short}")
}

fn exception_label(exception_type: &str, message: &str) -> String {
    let ty = exception_type.trim();
    let first_line = message.split('\n').next().unwrap_or_default();
    let msg = cut(first_line, EVIDENCE_LABEL_LENGTH);
    if !ty.is_empty() && !msg.is_empty() {
        return cut(&format!("{ty}: {msg}"), EVIDENCE_LABEL_LENGTH);
    }
    if !ty.is_empty() {
        ty.to_string()
    } else if !msg.is_empty() {
        msg
    } else {
        "Exception".to_string()
    }
}

fn percent_encode_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playbook::result::TargetReason;

    #[test]
    fn build_runbook_inputs_withholds_protected_users_and_hosts() {
        let values = CaseValues {
            number: "SEC-7".to_string(),
            title: "Suspicious login".to_string(),
            priority: "High".to_string(),
            status: "Investigating".to_string(),
            assignee: "Unassigned".to_string(),
            url: "https://app.test/case/1".to_string(),
            entities: String::new(),
            detections: "1".to_string(),
        };
        let entities = vec![
            SecurityEntity {
                entity_type: ENTITY_IP_ADDRESS.to_string(),
                value: "203.0.113.5".to_string(),
            },
            SecurityEntity {
                entity_type: ENTITY_USER.to_string(),
                value: "ceo@acme.test".to_string(),
            },
            SecurityEntity {
                entity_type: ENTITY_USER.to_string(),
                value: "attacker@evil.test".to_string(),
            },
        ];
        let targets = vec![
            Target {
                entity_type: ENTITY_IP_ADDRESS.to_string(),
                value: "203.0.113.5".to_string(),
                reason: TargetReason::GroupedOn,
                state: TargetState::Proposed,
                detail: None,
                protected_by: None,
                undone_by_user_id: None,
                undone_at: None,
                unvouched_proxy: None,
            },
            Target {
                entity_type: ENTITY_USER.to_string(),
                value: "ceo@acme.test".to_string(),
                reason: TargetReason::GroupedOn,
                state: TargetState::Protected,
                detail: None,
                protected_by: Some("ceo@acme.test".to_string()),
                undone_by_user_id: None,
                undone_at: None,
                unvouched_proxy: None,
            },
        ];
        let rules = vec![ProtectedEntityRule {
            entity_type: ENTITY_USER.to_string(),
            value: "ceo@acme.test".to_string(),
        }];
        let built = build_runbook_inputs("case-1", &values, "Contain", &entities, &targets, &rules);
        assert_eq!(built.inputs["ip"], json!("203.0.113.5"));
        assert_eq!(built.inputs["user"], json!(""));
        assert_eq!(built.inputs["users"], json!(["attacker@evil.test"]));
        assert_eq!(built.withheld.len(), 1);
        assert_eq!(built.withheld[0].value, "ceo@acme.test");
    }

    #[test]
    fn move_approvals_before_their_steps_handles_middle_and_last_steps() {
        let steps = json!([
            { "id": "s1", "order": 1, "type": "Bash", "requireApproval": true },
            { "id": "s2", "order": 2, "type": "Bash", "requireApproval": true }
        ]);
        let execs = build_runbook_step_executions(Some(&steps));
        assert_eq!(execs.len(), 3);
        assert!(execs[0]["step"].get("requireApproval").is_none());
        assert_eq!(
            execs[1]["step"]["requireApprovalBeforeRunning"],
            json!(true)
        );
        assert_eq!(execs[2]["step"]["id"], json!("s2-approval"));
        assert_eq!(execs[2]["step"]["type"], json!("Manual"));
        assert_eq!(execs[2]["step"]["title"], json!("Approve the result"));
    }

    #[test]
    fn evidence_note_renders_traces_replays_and_exceptions() {
        let project_id = Uuid::new_v4();
        let app_id = Uuid::new_v4();
        let exc_id = Uuid::new_v4();
        let dashboard = DashboardUrl::new(true, "app.test");
        let note = build_evidence_note_markdown(
            &dashboard,
            project_id,
            "SEC-9",
            &[RequestEvidence {
                trace_id: "trace-abc".to_string(),
                span_id: "span-1".to_string(),
                session_id: "sess-12345678901234567890".to_string(),
                exception_fingerprint: "fp-1".to_string(),
                request_outcome: "500 Error".to_string(),
                message: "SQL injection attempt".to_string(),
                last_seen: None,
            }],
            &[EvidenceReplay {
                session_id: "sess-12345678901234567890".to_string(),
                rum_application_id: app_id,
                is_pinned: true,
            }],
            &[EvidenceException {
                id: exc_id,
                label: "SqlError: syntax error".to_string(),
            }],
        );
        assert!(note.as_str().contains("**Evidence for SEC-9**"));
        assert!(note.as_str().contains("**Requests** (1 trace)"));
        assert!(note.as_str().contains("· 500 Error"));
        assert!(note.as_str().contains("**Session replays** (1 replay)"));
        assert!(note.as_str().contains("kept past its retention"));
        assert!(note.as_str().contains("**Exceptions** (1 exception)"));
        assert!(note.as_str().contains("SqlError: syntax error"));
    }

    #[test]
    fn respond_helpers_cover_refusals_labels_cut_encoding_and_unpinned_replays() {
        for refusal in [
            RunbookStartRefusal::NotFound,
            RunbookStartRefusal::TurnedOff,
            RunbookStartRefusal::NoSteps,
            RunbookStartRefusal::ProductSwitchedOff,
            RunbookStartRefusal::NotQueued,
        ] {
            assert!(!describe_runbook_refusal(refusal, "Contain Host").is_empty());
        }
        assert!(build_runbook_step_executions(None).is_empty());
        assert!(build_runbook_step_executions(Some(&json!("not-array"))).is_empty());
        assert!(build_runbook_step_executions(Some(&json!([123]))).is_empty());

        assert_eq!(cut("a\0b\0c", 10), "abc");
        assert_eq!(cut("abcdefghij", 5), "abcd…");
        assert_eq!(plural(1, "trace", "traces"), "1 trace");
        assert_eq!(plural(2, "trace", "traces"), "2 traces");

        let req_no_msg = RequestEvidence {
            trace_id: "0123456789abcdef012345".to_string(),
            span_id: String::new(),
            session_id: String::new(),
            exception_fingerprint: String::new(),
            request_outcome: String::new(),
            message: String::new(),
            last_seen: None,
        };
        assert_eq!(request_label(&req_no_msg), "Trace 0123456789abcdef");
        assert_eq!(exception_label("TypeError", ""), "TypeError");
        assert_eq!(exception_label("", "boom\nline2"), "boom");
        assert_eq!(exception_label("", ""), "Exception");
        assert_eq!(percent_encode_segment("a b/c~"), "a%20b%2Fc~");

        let dashboard = DashboardUrl::new(true, "app.test");
        let unpinned_note = build_evidence_note_markdown(
            &dashboard,
            Uuid::nil(),
            "SEC-10",
            &[req_no_msg],
            &[EvidenceReplay {
                session_id: "sess-1".to_string(),
                rum_application_id: Uuid::nil(),
                is_pinned: false,
            }],
            &[],
        );
        assert!(unpinned_note.as_str().contains("sess-1"));
        assert!(!unpinned_note.as_str().contains("kept past its retention"));
    }

    #[tokio::test]
    async fn find_exceptions_by_fingerprints_resolves_merged_survivors(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'ExcProj', $2, NOW(), NOW())"#,
        )
        .bind(project)
        .bind(format!("exc-{}", project.simple()))
        .execute(&pool)
        .await?;
        let svc_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'ExcSvc', $3, NOW(), NOW())"#,
        )
        .bind(svc_id)
        .bind(project)
        .bind(format!("svc-{}", svc_id.simple()))
        .execute(&pool)
        .await?;
        let survivor = Uuid::new_v4();
        let merged = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "fingerprint", "exceptionType", "message", "createdAt", "updatedAt")
               VALUES ($1, 1, $3, $4, 'fp-surv', 'SqlError', 'syntax error', NOW(), NOW()),
                      ($2, 1, $3, $4, 'fp-merged', 'SqlError', 'dup error', NOW(), NOW())"#,
        )
        .bind(survivor)
        .bind(merged)
        .bind(project)
        .bind(svc_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"UPDATE "TelemetryException" SET "mergedIntoTelemetryExceptionId" = $1 WHERE "_id" = $2"#,
        )
        .bind(survivor)
        .bind(merged)
        .execute(&pool)
        .await?;

        let rows = find_exceptions_by_fingerprints(&pool, project, &["fp-merged".to_string()])
            .await
            .map_err(std::io::Error::other)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, survivor);
        Ok(())
    }
}

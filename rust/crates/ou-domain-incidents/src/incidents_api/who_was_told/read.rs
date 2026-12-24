//! Who was told about an incident or an alert, read as the person who asks
//! (`WhoWasToldService`): each row with their permissions, their labels and the project's plan.
//! What they may not read is counted, and never named.

use super::{find_table, DbError, DomainError, InteractionProps, PgService};
use crate::hooks::moment_of;
use crate::paging_feed::channels::{sort_channels, OnCallPageChannel};
use crate::paging_feed::text::{STEP_ACKNOWLEDGED, STEP_ERROR, STEP_SKIPPED};
use chrono::SecondsFormat;
use ou_db_pg::PgRow;
use ou_schema_ir::PgTableDescriptor;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// The most rows of one kind that one answer lists: the latest.
const ROWS_PER_KIND: u16 = 500;
/// The most steps of the runs it lists.
const STEPS: u16 = 2 * ROWS_PER_KIND;

/// Reads a project's rows as the person who asks for them.
pub(super) struct Reader<'a> {
    service: Arc<PgService>,
    project_id: &'a str,
    caller: InteractionProps,
}

/// What the reader may read of one kind of row.
#[derive(Debug)]
pub(super) struct Readable<T> {
    /// The latest of those they may read, the latest first.
    pub(super) rows: Vec<T>,
    /// How many there are that they may not read.
    pub(super) hidden: u64,
    /// Whether there are more than one answer lists.
    pub(super) is_truncated: bool,
}

/// One on-call run about the record.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Run {
    pub(super) id: String,
    /// None for a direct page, which runs no policy.
    #[serde(skip_serializing_if = "Option::is_none")]
    policy_id: Option<String>,
    policy_name: String,
    is_direct_page: bool,
    status: String,
    status_message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_notification_event_type: Option<String>,
    pub(super) started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    acknowledged_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    acknowledged_by_name: Option<String>,
}

/// One step of a run: a person whom a level paged, or a target of it that reached nobody.
#[derive(Debug)]
pub(super) struct Step {
    id: String,
    pub(super) run_id: String,
    /// The person, by id.
    pub(super) user_id: Option<String>,
    pub(super) user_name: Option<String>,
    status: String,
    status_message: String,
    pub(super) created_at: String,
    is_acknowledged: bool,
    pub(super) acknowledged_at: Option<String>,
    /// The channels its page went out by.
    channels: Vec<&'static str>,
    why: Why,
    covering_for_name: Option<String>,
}

/// The level of a step, and why it was about this person or target.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Why {
    #[serde(skip_serializing_if = "Option::is_none")]
    level_order: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    level_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    schedule_name: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    is_next_in_rotation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_notification_event_type: Option<String>,
}

/// A step that paged a person, as the answer lists it with them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Page {
    id: String,
    run_id: String,
    policy_name: String,
    is_direct_page: bool,
    status: &'static str,
    status_message: String,
    channels: Vec<&'static str>,
    paged_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    acknowledged_at: Option<String>,
    #[serde(flatten)]
    why: Why,
    #[serde(skip_serializing_if = "Option::is_none")]
    covering_for_name: Option<String>,
}

/// A target of a level that reached nobody.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Target {
    id: String,
    run_id: String,
    policy_name: String,
    is_direct_page: bool,
    status_message: String,
    pub(super) at: String,
    #[serde(flatten)]
    why: Why,
}

impl<T> Default for Readable<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            hidden: 0,
            is_truncated: false,
        }
    }
}

impl<'a> Reader<'a> {
    pub(super) fn new(
        service: Arc<PgService>,
        props: &InteractionProps,
        project_id: &'a str,
    ) -> Self {
        Self {
            service,
            project_id,
            caller: InteractionProps {
                tenant_id: Some(project_id.to_string()),
                is_multi_tenant_request: false,
                ..props.clone()
            },
        }
    }

    /// The on-call runs whose `about` names the record. A run is read through its policy: one of
    /// a policy they may not read is only counted.
    pub(super) async fn runs(
        &self,
        about: &str,
        record_id: &str,
    ) -> Result<Readable<Run>, DomainError> {
        let select = json!({
            "_id": true, "status": true, "statusMessage": true, "createdAt": true,
            "userNotificationEventType": true, "acknowledgedAt": true,
            "acknowledgedByUser": { "name": true, "email": true },
            "onCallDutyPolicyId": true, "onCallDutyPolicy": { "_id": true, "name": true },
        });
        let query = self.query_of(about, json!(record_id));
        self.read("OnCallDutyPolicyExecutionLog", &query, select, run_of)
            .await
    }

    /// The steps of `runs`, which they may read, the latest first.
    pub(super) async fn steps(&self, runs: &[Run]) -> Result<Vec<Step>, DomainError> {
        if runs.is_empty() {
            return Ok(Vec::new());
        }
        // A level by its name of today: its place is the step's own, as no order of a level is
        // read through a step.
        let select = json!({
            "_id": true, "onCallDutyPolicyExecutionLogId": true, "status": true,
            "statusMessage": true, "createdAt": true, "userNotificationEventType": true,
            "isAcknowledged": true, "acknowledgedAt": true,
            "alertSentToUserId": true, "alertSentToUser": { "name": true, "email": true },
            "escalationRuleOrder": true, "escalationRuleName": true,
            "onCallDutyPolicyEscalationRule": { "name": true },
            "userBelongsToTeam": { "name": true }, "onCallDutySchedule": { "name": true },
            "isNextInRotation": true, "overridedByUser": { "name": true, "email": true },
            "notificationChannels": true,
        });
        let ids: Vec<&str> = runs.iter().map(|run| run.id.as_str()).collect();
        let query = self.query_of(
            "onCallDutyPolicyExecutionLogId",
            json!({ "_type": "Includes", "value": ids }),
        );
        let table = table("OnCallDutyPolicyExecutionLogTimeline")?;
        match self.find(table, &query, &object(select), STEPS).await {
            Ok(steps) => Ok(steps.iter().map(step_of).collect()),
            // The runs say what they may read of them.
            Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(Vec::new()),
            Err(error) => Err(error.into()),
        }
    }

    /// The rows of the project whose `column` is `value`.
    fn query_of(&self, column: &str, value: Value) -> Map<String, Value> {
        Map::from_iter([
            ("projectId".to_string(), json!(self.project_id)),
            (column.to_string(), value),
        ])
    }

    /// The rows of `table_name` that `query` names and they may read, each as `row_of` makes it
    /// of its `select`, and how many others there are. Rows that the project's plan does not
    /// include are neither shown nor counted.
    async fn read<T>(
        &self,
        table_name: &str,
        query: &Map<String, Value>,
        select: Value,
        row_of: fn(&PgRow) -> T,
    ) -> Result<Readable<T>, DomainError> {
        let table = table(table_name)?;
        // Counted first: a row written in the meantime is not one they may not read.
        let every = self.count(table, query, &InteractionProps::root()).await?;
        let select = object(select);
        let (rows, readable) = match self.find(table, query, &select, ROWS_PER_KIND).await {
            Ok(rows) if rows.len() < usize::from(ROWS_PER_KIND) => {
                let readable = rows.len() as u64;
                (rows, readable)
            }
            Ok(rows) => (rows, self.count(table, query, &self.caller).await?),
            Err(DbError::NotAuthorized(_)) => (Vec::new(), 0),
            Err(DbError::PaymentRequired(_)) => return Ok(Readable::default()),
            Err(error) => return Err(error.into()),
        };
        Ok(Readable {
            rows: rows.iter().map(row_of).collect(),
            hidden: every.saturating_sub(readable),
            is_truncated: rows.len() >= usize::from(ROWS_PER_KIND),
        })
    }

    /// The latest `limit` rows that they may read of those `query` names.
    async fn find(
        &self,
        table: &'static PgTableDescriptor,
        query: &Map<String, Value>,
        select: &Map<String, Value>,
        limit: u16,
    ) -> Result<Vec<PgRow>, DbError> {
        let latest_first = Map::from_iter([("createdAt".to_string(), json!("DESC"))]);
        let found = self
            .service
            .find_by(
                table,
                query.clone(),
                Some(select),
                Some(&latest_first),
                0,
                limit.into(),
                &self.caller,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// How many of the rows that `query` names whoever has `props` may read.
    async fn count(
        &self,
        table: &'static PgTableDescriptor,
        query: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let counted = self
            .service
            .count_by(table, query.clone(), None, props, false)
            .await?;
        Ok(counted.count)
    }
}

impl Step {
    /// The person's page, of `run`.
    pub(super) fn page(&self, run: Option<&Run>) -> Page {
        Page {
            id: self.id.clone(),
            run_id: self.run_id.clone(),
            policy_name: policy_name_of(run),
            is_direct_page: run.is_some_and(|run| run.is_direct_page),
            status: self.outcome(),
            status_message: self.status_message.clone(),
            channels: self.channels.clone(),
            paged_at: self.created_at.clone(),
            acknowledged_at: self.acknowledged_at.clone(),
            why: self.why.clone(),
            covering_for_name: self.covering_for_name.clone(),
        }
    }

    /// The target it reached nobody of, of `run`.
    pub(super) fn target(&self, run: Option<&Run>) -> Target {
        Target {
            id: self.id.clone(),
            run_id: self.run_id.clone(),
            policy_name: policy_name_of(run),
            is_direct_page: run.is_some_and(|run| run.is_direct_page),
            status_message: self.status_message.clone(),
            at: self.created_at.clone(),
            why: self.why.clone(),
        }
    }

    /// Whether its page is on its way, with nothing out by it yet.
    pub(super) fn is_under_way(&self) -> bool {
        matches!(self.status.as_str(), "Started" | "Executing") && self.channels.is_empty()
    }

    /// What became of it (`getWhoWasToldStepStatus`).
    fn outcome(&self) -> &'static str {
        if self.is_acknowledged {
            return "Acknowledged";
        }
        match self.status.as_str() {
            STEP_ACKNOWLEDGED => "Acknowledged",
            STEP_SKIPPED => "Skipped",
            STEP_ERROR => "Failed",
            _ => "Paged",
        }
    }
}

fn policy_name_of(run: Option<&Run>) -> String {
    run.map(|run| run.policy_name.clone()).unwrap_or_default()
}

fn run_of(row: &PgRow) -> Run {
    let policy_id = text(row, "onCallDutyPolicyId");
    let policy = row.get("onCallDutyPolicy").and_then(Value::as_object);
    let acknowledged_at = moment(row, "acknowledgedAt");
    Run {
        id: text(row, "_id").unwrap_or_default(),
        policy_name: policy
            .and_then(|policy| text(policy, "name"))
            .unwrap_or_default(),
        is_direct_page: policy_id.is_none() && policy.is_none(),
        policy_id,
        status: text(row, "status").unwrap_or_default(),
        status_message: text(row, "statusMessage").unwrap_or_default(),
        user_notification_event_type: text(row, "userNotificationEventType"),
        started_at: moment(row, "createdAt").unwrap_or_default(),
        acknowledged_by_name: acknowledged_at
            .as_ref()
            .and_then(|_| person(row, "acknowledgedByUser")),
        acknowledged_at,
    }
}

fn step_of(row: &PgRow) -> Step {
    let named = |relation: &str| {
        let related = row.get(relation).and_then(Value::as_object)?;
        text(related, "name")
    };
    let channels: Vec<OnCallPageChannel> = row
        .get("notificationChannels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|channel| OnCallPageChannel::from_value(channel.as_str()?))
        .collect();
    Step {
        id: text(row, "_id").unwrap_or_default(),
        run_id: text(row, "onCallDutyPolicyExecutionLogId").unwrap_or_default(),
        user_id: text(row, "alertSentToUserId"),
        user_name: person(row, "alertSentToUser"),
        status: text(row, "status").unwrap_or_default(),
        status_message: text(row, "statusMessage").unwrap_or_default(),
        created_at: moment(row, "createdAt").unwrap_or_default(),
        is_acknowledged: flag(row, "isAcknowledged"),
        acknowledged_at: moment(row, "acknowledgedAt"),
        channels: sort_channels(&channels)
            .into_iter()
            .map(OnCallPageChannel::as_str)
            .collect(),
        why: Why {
            level_order: row
                .get("escalationRuleOrder")
                .and_then(Value::as_i64)
                .filter(|order| *order != 0),
            level_name: named("onCallDutyPolicyEscalationRule")
                .or_else(|| text(row, "escalationRuleName")),
            team_name: named("userBelongsToTeam"),
            schedule_name: named("onCallDutySchedule"),
            is_next_in_rotation: flag(row, "isNextInRotation"),
            user_notification_event_type: text(row, "userNotificationEventType"),
        },
        covering_for_name: person(row, "overridedByUser"),
    }
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DomainError> {
    find_table(name).ok_or_else(|| DomainError::Internal(format!("{name} is not in the schema")))
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        _ => Map::new(),
    }
}

/// A row's text in `column`, or a typed value's, when it has some.
fn text(row: &Map<String, Value>, column: &str) -> Option<String> {
    let value = row.get(column)?;
    value
        .as_str()
        .or_else(|| value.get("value").and_then(Value::as_str))
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn flag(row: &PgRow, column: &str) -> bool {
    row.get(column).and_then(Value::as_bool).unwrap_or_default()
}

/// A moment, as Node writes a `Date`.
fn moment(row: &PgRow, column: &str) -> Option<String> {
    let at = row.get(column).and_then(moment_of)?;
    Some(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// The person a row names, by their name or else their email address.
fn person(row: &PgRow, relation: &str) -> Option<String> {
    let person = row.get(relation).and_then(Value::as_object)?;
    let said = |column| {
        let text = text(person, column)?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_string())
    };
    said("name").or_else(|| said("email"))
}

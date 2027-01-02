//! Who was told about an incident or an alert, read as the person who asks
//! (`WhoWasToldService`): each row with their permissions, their labels and the project's plan.
//! What they may not read is counted, and never named.

use super::log_status::LogKind;
use super::{find_table, DbError, DomainError, InteractionProps, PgService};
use crate::hooks::moment_of;
use crate::paging_feed::channels::{sort_channels, OnCallPageChannel};
use chrono::SecondsFormat;
use ou_db_pg::PgRow;
use ou_schema_ir::PgTableDescriptor;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use url::Url;

/// The most rows of one kind that one answer lists: the latest.
const ROWS_PER_KIND: u16 = 500;
/// The most steps of the runs it lists.
const STEPS: u16 = 2 * ROWS_PER_KIND;

/// The logs of what went to status page subscribers, with the statuses of what did not arrive.
const SUBSCRIBER_LOGS: [(LogKind, &[&str]); 2] = [
    (LogKind::Email, &["Error", "Bounced"]),
    (
        LogKind::Sms,
        &["Error", "Failed", "Undelivered", "Low Balance"],
    ),
];

/// Reads a project's rows as the person who asks for them.
pub(super) struct Reader<'a> {
    service: Arc<PgService>,
    project_id: &'a str,
    caller: InteractionProps,
}

/// What the reader may read of one kind of row.
#[derive(Debug)]
pub(super) struct Readable<T> {
    /// The latest of those they may read, in order of time.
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
    pub(super) policy_id: Option<String>,
    pub(super) policy_name: String,
    pub(super) is_direct_page: bool,
    pub(super) status: String,
    pub(super) status_message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) user_notification_event_type: Option<String>,
    pub(super) started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) acknowledged_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) acknowledged_by_name: Option<String>,
}

/// One step of a run: a person whom a level paged, or a target of it that reached nobody.
#[derive(Debug, Clone)]
pub(super) struct Step {
    pub(super) id: String,
    pub(super) run_id: String,
    /// The person, by id.
    pub(super) user_id: Option<String>,
    pub(super) user_name: Option<String>,
    pub(super) status: String,
    pub(super) status_message: String,
    pub(super) created_at: String,
    pub(super) is_acknowledged: bool,
    pub(super) acknowledged_at: Option<String>,
    /// The channels its page went out by.
    pub(super) channels: Vec<&'static str>,
    pub(super) why: Why,
    pub(super) covering_for_name: Option<String>,
}

/// The level of a step, and why it was about this person or target.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Why {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) level_order: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) level_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) team_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) schedule_name: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) is_next_in_rotation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) user_notification_event_type: Option<String>,
}

/// One notification about the record, as its log has it.
#[derive(Debug, Clone)]
pub(super) struct Log {
    pub(super) id: String,
    pub(super) kind: LogKind,
    /// In the log's own words.
    pub(super) status: String,
    pub(super) status_message: Option<String>,
    pub(super) error_code: Option<String>,
    pub(super) created_at: String,
    /// The person it went to, by id.
    pub(super) user_id: Option<String>,
    pub(super) user_name: Option<String>,
    /// Whether an on-call page sent it.
    pub(super) is_on_call_page: bool,
    /// Where it went: an address, a number, a device, or a webhook's host.
    pub(super) address: Option<String>,
    pub(super) workspace_type: Option<String>,
    pub(super) channel_id: Option<String>,
    pub(super) channel_name: Option<String>,
    pub(super) thread_id: Option<String>,
}

/// An incident's status page subscribers: counted, never listed.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Subscribers {
    /// Whether they were told of the incident when it was created, and why not.
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status_message: Option<String>,
    /// The emails and SMS to them about the incident, its public notes and its states.
    sent_count: u64,
    failed_count: u64,
    /// Whether the reader may read the logs that are counted.
    are_counts_readable: bool,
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

impl<T> Readable<T> {
    fn map<U>(self, row_of: impl Fn(&T) -> U) -> Readable<U> {
        Readable {
            rows: self.rows.iter().map(row_of).collect(),
            hidden: self.hidden,
            is_truncated: self.is_truncated,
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
        let runs = self.read("OnCallDutyPolicyExecutionLog", &query, select);
        Ok(runs.await?.map(run_of))
    }

    /// The steps of `runs`, which they may read, in order of time.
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
        let query = self.query_of("onCallDutyPolicyExecutionLogId", one_of(&ids));
        let table = table("OnCallDutyPolicyExecutionLogTimeline")?;
        match self.find(table, &query, &object(select), STEPS).await {
            Ok(steps) => Ok(steps.iter().map(step_of).collect()),
            // The runs say what they may read of them.
            Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(Vec::new()),
            Err(error) => Err(error.into()),
        }
    }

    /// The notifications whose `about` names the record, of all eight logs. Those to status page
    /// subscribers are counted apart ([`Self::subscribers`]).
    pub(super) async fn logs(
        &self,
        about: &str,
        record_id: &str,
    ) -> Result<Readable<Log>, DomainError> {
        let mut logs = Readable::default();
        for kind in LogKind::ALL {
            let mut query = self.query_of(about, json!(record_id));
            query.insert("statusPageId".to_string(), json!({ "_type": "IsNull" }));
            if kind == LogKind::Workspace {
                // No channel that was made, person who was invited or button that was pressed.
                query.insert("actionType".to_string(), json!("SendMessage"));
            }
            let read = self.read(table_of(kind), &query, select_of(kind)).await?;
            let read = read.map(|row| log_of(kind, row));
            // One that was held, and was not needed any more, told nobody anything.
            let told = read.rows.into_iter().filter(|log| log.status != "Skipped");
            logs.rows.extend(told);
            logs.hidden += read.hidden;
            logs.is_truncated |= read.is_truncated;
        }
        Ok(logs)
    }

    /// What became of telling the status page subscribers of the incident.
    pub(super) async fn subscribers(&self, incident_id: &str) -> Result<Subscribers, DomainError> {
        let (told, why) = (
            "subscriberNotificationStatusOnIncidentCreated",
            "subscriberNotificationStatusMessage",
        );
        let select = object(json!({ "_id": true, told: true, why: true }));
        let query = self.query_of("_id", json!(incident_id));
        let incident = self.find(table("Incident")?, &query, &select, 1).await?;
        let incident = incident.first();
        let counted = match self.count_subscriber_sends(incident_id).await {
            Ok(counted) => Some(counted),
            Err(DomainError::NotAuthorized(_) | DomainError::PaymentRequired(_)) => None,
            Err(error) => return Err(error),
        };
        let (sent_count, failed_count) = counted.unwrap_or_default();
        Ok(Subscribers {
            status: incident.and_then(|incident| text(incident, told)),
            status_message: incident.and_then(|incident| text(incident, why)),
            sent_count,
            failed_count,
            are_counts_readable: counted.is_some(),
        })
    }

    /// How many messages about the incident went out to status page subscribers, and how many
    /// did not arrive.
    async fn count_subscriber_sends(&self, incident_id: &str) -> Result<(u64, u64), DomainError> {
        let (mut sent, mut failed) = (0, 0);
        for (kind, failures) in SUBSCRIBER_LOGS {
            let table = table(table_of(kind))?;
            let mut query = self.query_of("incidentId", json!(incident_id));
            query.insert("statusPageId".to_string(), json!({ "_type": "NotNull" }));
            let every = self.count(table, &query, &self.caller).await?;
            query.insert("status".to_string(), one_of(failures));
            let not_arrived = self.count(table, &query, &self.caller).await?;
            sent += every.saturating_sub(not_arrived);
            failed += not_arrived;
        }
        Ok((sent, failed))
    }

    /// The rows of the project whose `column` is `value`.
    fn query_of(&self, column: &str, value: Value) -> Map<String, Value> {
        Map::from_iter([
            ("projectId".to_string(), json!(self.project_id)),
            (column.to_string(), value),
        ])
    }

    /// The rows of `table_name` that `query` names and they may read, with `select` of each, and
    /// how many others there are. Rows that the project's plan does not include are neither
    /// shown nor counted.
    async fn read(
        &self,
        table_name: &str,
        query: &Map<String, Value>,
        select: Value,
    ) -> Result<Readable<PgRow>, DomainError> {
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
            hidden: every.saturating_sub(readable),
            is_truncated: rows.len() >= usize::from(ROWS_PER_KIND),
            rows,
        })
    }

    /// The latest `limit` rows that they may read of those `query` names, in order of time.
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
        let mut rows = found.rows;
        rows.reverse();
        Ok(rows)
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

/// The table that keeps the log.
fn table_of(kind: LogKind) -> &'static str {
    match kind {
        LogKind::Email => "EmailLog",
        LogKind::Sms => "SmsLog",
        LogKind::Call => "CallLog",
        LogKind::Push => "PushNotificationLog",
        LogKind::WhatsApp => "WhatsAppLog",
        LogKind::Telegram => "TelegramLog",
        LogKind::Webhook => "WebhookLog",
        LogKind::Workspace => "WorkspaceNotificationLog",
    }
}

/// The columns that say where it went, and which only this log has.
fn own_columns_of(kind: LogKind) -> &'static [&'static str] {
    match kind {
        LogKind::Email => &["toEmail", "userOnCallLogTimelineId"],
        LogKind::Sms => &["toNumber", "userOnCallLogTimelineId", "errorCode"],
        LogKind::Call | LogKind::WhatsApp => &["toNumber", "userOnCallLogTimelineId"],
        LogKind::Push => &["deviceName"],
        LogKind::Telegram => &["toChatId"],
        LogKind::Webhook => &["webhookUrl"],
        LogKind::Workspace => &["workspaceType", "channelId", "channelName", "threadId"],
    }
}

fn select_of(kind: LogKind) -> Value {
    let mut select = object(json!({
        "_id": true, "status": true, "statusMessage": true, "createdAt": true,
        "userId": true, "user": { "name": true, "email": true },
        "onCallDutyPolicyId": true, "onCallDutyPolicyEscalationRuleId": true,
        "onCallDutyPolicyScheduleId": true,
    }));
    let own = own_columns_of(kind).iter();
    select.extend(own.map(|column| ((*column).to_string(), json!(true))));
    Value::Object(select)
}

fn log_of(kind: LogKind, row: &PgRow) -> Log {
    let address = match kind {
        LogKind::Email => text(row, "toEmail"),
        LogKind::Sms | LogKind::Call | LogKind::WhatsApp => text(row, "toNumber"),
        LogKind::Push => text(row, "deviceName"),
        LogKind::Telegram => text(row, "toChatId"),
        LogKind::Webhook => text(row, "webhookUrl").map(|url| host_of(&url)),
        LogKind::Workspace => None,
    };
    let of_a_page = [
        "onCallDutyPolicyId",
        "onCallDutyPolicyEscalationRuleId",
        "onCallDutyPolicyScheduleId",
        "userOnCallLogTimelineId",
    ];
    Log {
        id: text(row, "_id").unwrap_or_default(),
        kind,
        status: text(row, "status").unwrap_or_default(),
        status_message: text(row, "statusMessage"),
        error_code: text(row, "errorCode"),
        created_at: moment(row, "createdAt").unwrap_or_default(),
        user_id: text(row, "userId"),
        user_name: person(row, "user"),
        is_on_call_page: of_a_page.iter().any(|column| text(row, column).is_some()),
        address,
        workspace_type: text(row, "workspaceType"),
        channel_id: text(row, "channelId"),
        channel_name: text(row, "channelName"),
        thread_id: text(row, "threadId"),
    }
}

/// The host of a webhook's address, and no more of it: its path and its query can hold a key.
pub(super) fn host_of(address: &str) -> String {
    let address = address.trim();
    let url = Url::parse(address).ok();
    let host = url.as_ref().and_then(|url| {
        let host = url.host_str()?;
        Some(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        })
    });
    host.unwrap_or_else(|| {
        let rest = address
            .split_once("://")
            .map_or(address, |(_scheme, rest)| rest);
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        host.to_string()
    })
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DomainError> {
    find_table(name).ok_or_else(|| DomainError::Internal(format!("{name} is not in the schema")))
}

fn one_of(values: &[&str]) -> Value {
    json!({ "_type": "Includes", "value": values })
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
    let text = value
        .as_str()
        .or_else(|| value.get("value").and_then(Value::as_str))?
        .trim();
    (!text.is_empty()).then(|| text.to_string())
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
    text(person, "name").or_else(|| text(person, "email"))
}

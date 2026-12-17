//! Who created a new cloud resource, as its account's change log says (Node's
//! `Types/Cloud/CloudResourceCreator` and `CloudTagCreators`).
//!
//! The cloud connection keeps every change its account's activity log records - CloudTrail,
//! the Azure Activity Log, Google Cloud's Admin Activity log - as a change event
//! (`ChangeEventV1`, source `cloud`), with the operation and who made it. A new resource's
//! creator is the caller of the first create call that names it, by the row it was tied to,
//! by its first resource or by any resource it names:
//!
//! - AWS: an action that starts with Create, Run, Allocate or Launch, never one that tags;
//! - Azure: a write, never a write of tags - the earliest is taken;
//! - Google Cloud: a method that inserts or creates.
//!
//! A person is told only when the caller is one of the project's members, matched by the
//! email address the caller carries - never by a name, which anyone can give a role session.
//! A service account's address is no person's.

use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, parse_datetime_str, ChParamType, ClickHouseClient, ClickHouseError,
    ParamOptions, QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_model_hooks::js;
use ou_notifications::email_address::is_valid_email_address;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// The change events one read returns at most (`CLOUD_TAG_CREATOR_CALLS_READ`).
pub const CREATOR_CALLS_READ: u32 = 2000;

/// The table the change events are kept in.
const CHANGE_TABLE: &str = "ChangeEventV1";

/// The attributes a cloud change event carries (`ChangeEventAttribute`).
const SOURCE: &str = "oneuptime.change.source";
const STATUS: &str = "oneuptime.change.status";
const RESOURCE_ROW_ID: &str = "oneuptime.resource.id";
const CLOUD_PROVIDER: &str = "cloud.provider";
const CLOUD_RESOURCE_ID: &str = "cloud.resource_id";
const CLOUD_RESOURCE_IDS: &str = "oneuptime.cloud.resource_ids";
const CLOUD_OPERATION: &str = "oneuptime.cloud.operation";
const CLOUD_ACTOR: &str = "oneuptime.cloud.actor";

/// `ChangeEventSource.Cloud`.
const CLOUD_SOURCE: &str = "cloud";

/// `ChangeEventStatus.Failed`.
const FAILED: &str = "failed";

/// The domains of machine identities: never a person's address.
const MACHINE_DOMAINS: [&str; 3] = [
    "gserviceaccount.com",
    "cloudservices.gserviceaccount.com",
    "developer.gserviceaccount.com",
];

/// `isCloudCreateOperation`: whether an operation, as the change log names it, creates a
/// resource.
pub fn is_create_operation(provider: &str, operation: &str) -> bool {
    let op = js::trim(operation);
    if op.is_empty() {
        return false;
    }
    match provider.to_lowercase().as_str() {
        "aws" => {
            let action = if op.contains(':') {
                op.rsplit(':').next().unwrap_or_default()
            } else {
                op
            };
            let lowered = action.to_lowercase();
            ["create", "run", "allocate", "launch"]
                .iter()
                .any(|word| lowered.starts_with(word))
                && !lowered.ends_with("tags")
        }
        "azure" => {
            let lowered = op.to_lowercase();
            lowered.ends_with("/write") && !lowered.ends_with("microsoft.resources/tags/write")
        }
        "gcp" => {
            let method = op.rsplit('.').next().unwrap_or_default().to_lowercase();
            method.starts_with("insert") || method.starts_with("create")
        }
        _ => false,
    }
}

fn is_local_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '%' | '+' | '-')
}

fn is_domain_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '.' | '-')
}

/// Where an address that starts at `start` ends, as
/// `/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/` matches one there.
fn address_end(characters: &[char], start: usize) -> Option<usize> {
    let mut at = start;
    while characters.get(at).copied().is_some_and(is_local_character) {
        at += 1;
    }
    if at == start || characters.get(at) != Some(&'@') {
        return None;
    }
    let domain_start = at + 1;
    let mut domain_end = domain_start;
    while characters
        .get(domain_end)
        .copied()
        .is_some_and(is_domain_character)
    {
        domain_end += 1;
    }
    // The longest domain before a dot and two letters, then every letter after it.
    let letter = |index: usize| characters.get(index).is_some_and(char::is_ascii_alphabetic);
    let dot = (domain_start + 1..domain_end)
        .rev()
        .find(|dot| characters.get(*dot) == Some(&'.') && letter(dot + 1) && letter(dot + 2))?;
    let mut end = dot + 1;
    while end < domain_end && letter(end) {
        end += 1;
    }
    Some(end)
}

/// `getCloudActorEmail`: the email address a caller carries, in lower case - the last one in
/// it ("AWSReservedSSO_Admin_0abc/alice@example.com" is alice@example.com) - never a service
/// account's.
pub fn actor_email(actor: &str) -> Option<String> {
    let characters: Vec<char> = actor.chars().collect();
    let mut last: Option<(usize, usize)> = None;
    let mut start = 0;
    while start < characters.len() {
        match address_end(&characters, start) {
            Some(end) => {
                last = Some((start, end));
                start = end;
            }
            None => start += 1,
        }
    }
    let (start, end) = last?;
    let email: String = characters.get(start..end)?.iter().collect();
    let lowered = email.to_lowercase();
    let domain = lowered.split('@').nth(1).unwrap_or_default();
    let is_machine = MACHINE_DOMAINS
        .iter()
        .any(|machine| domain == *machine || domain.ends_with(&format!(".{machine}")));
    (!is_machine).then_some(lowered)
}

/// A change as the watcher reads it from the change events (`CloudCreateCall`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateCall {
    /// When it was made.
    pub time: DateTime<Utc>,
    /// The cloud.
    pub provider: String,
    /// The operation, as the change log names it.
    pub operation: String,
    /// Who made it.
    pub actor: String,
    /// The resources it names, in lower case.
    pub resource_ids: Vec<String>,
    /// The Cloud Resource it was tied to when written, when it was.
    pub resource_row_id: Option<String>,
    /// Whether it failed.
    pub failed: bool,
}

/// `findCloudCreateCall`: the call that created a resource - the earliest create call that
/// names it, by its row or by any of its ids, and did not fail.
pub fn find_create_call<'a>(
    calls: &'a [CreateCall],
    resource_row_id: &str,
    resource_ids: &[String],
) -> Option<&'a CreateCall> {
    let ids: Vec<String> = resource_ids
        .iter()
        .map(|id| js::trim(id).to_lowercase())
        .filter(|id| !id.is_empty())
        .collect();
    let mut found: Option<&CreateCall> = None;
    for call in calls {
        if call.failed || !is_create_operation(&call.provider, &call.operation) {
            continue;
        }
        let names = call.resource_row_id.as_deref() == Some(resource_row_id)
            || call
                .resource_ids
                .iter()
                .any(|id| ids.contains(&js::trim(id).to_lowercase()));
        if names && found.is_none_or(|earliest| call.time < earliest.time) {
            found = Some(call);
        }
    }
    found
}

/// `getCloudResourceLogIds`: the names a cloud's log may give a resource, in lower case - its
/// id whole; on AWS its ARN's last segment too ("i-0abc", "my-bucket"); on Google Cloud its
/// full name without its service. Azure's log names a resource by its whole ARM id only.
pub fn log_ids(provider: &str, provider_resource_id: &str) -> Vec<String> {
    let id = js::trim(provider_resource_id).to_lowercase();
    if id.is_empty() {
        return Vec::new();
    }
    let mut ids = vec![id.clone()];
    match provider.to_lowercase().as_str() {
        "aws" => {
            if let Some(cut) = id.rfind(['/', ':']) {
                let tail = &id[cut + 1..];
                if !tail.is_empty() {
                    ids.push(tail.to_string());
                }
            }
        }
        "gcp" => {
            if let Some(rest) = id.strip_prefix("//") {
                if let Some(service_end) = rest.find('/') {
                    ids.push(rest[service_end + 1..].to_string());
                }
            }
        }
        _ => {}
    }
    let mut unique: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    unique
}

fn attribute(statement: &mut Statement, key: &str) {
    statement.push_sql("attributes[");
    statement.push_text_param(key, ParamOptions::plain());
    statement.push_sql("]");
}

/// `buildCallsStatement`: the cloud change events of `[start, end]` that name any of these
/// resources, oldest first.
pub fn calls_statement(
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    resource_row_ids: &[String],
    log_ids: &[String],
) -> Statement {
    let mut statement = Statement::from_sql("SELECT time");
    for (key, alias) in [
        (CLOUD_PROVIDER, "provider"),
        (CLOUD_OPERATION, "operation"),
        (CLOUD_ACTOR, "actor"),
        (CLOUD_RESOURCE_IDS, "resourceIds"),
        (CLOUD_RESOURCE_ID, "resourceId"),
        (RESOURCE_ROW_ID, "resourceRowId"),
        (STATUS, "status"),
    ] {
        statement.push_sql(", ");
        attribute(&mut statement, key);
        statement.push_sql(&format!(" AS {alias}"));
    }
    statement.push_sql(" FROM ");
    statement.push_identifier(CHANGE_TABLE);
    statement.push_sql(" WHERE projectId = ");
    statement.push_text_param(&project_id.to_string(), ParamOptions::plain());
    statement.push_sql(" AND time >= ");
    statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    statement.push_sql(" AND time <= ");
    statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    statement.push_sql(" AND ");
    attribute(&mut statement, SOURCE);
    statement.push_sql(" = ");
    statement.push_text_param(CLOUD_SOURCE, ParamOptions::plain());
    statement.push_sql(" AND (has(");
    statement.push_text_array_param(resource_row_ids, ParamOptions::plain());
    statement.push_sql(", ");
    attribute(&mut statement, RESOURCE_ROW_ID);
    statement.push_sql(") OR has(");
    statement.push_text_array_param(log_ids, ParamOptions::plain());
    statement.push_sql(", lower(");
    attribute(&mut statement, CLOUD_RESOURCE_ID);
    statement.push_sql(")) OR hasAny(splitByChar('\\n', ");
    attribute(&mut statement, CLOUD_RESOURCE_IDS);
    statement.push_sql("), ");
    statement.push_text_array_param(log_ids, ParamOptions::plain());
    statement.push_sql(&format!(")) ORDER BY time ASC LIMIT {CREATOR_CALLS_READ}"));
    statement
}

fn text(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// `readCalls`: the rows of the read as calls; a row with no time it can read is left out.
pub fn read_calls(rows: &[Value]) -> Vec<CreateCall> {
    let mut calls = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(time) = parse_datetime_str(&text(row, "time")) else {
            continue;
        };
        let resource_ids_text = text(row, "resourceIds");
        let resource_id = text(row, "resourceId");
        let mut ids: Vec<String> = Vec::new();
        for id in resource_ids_text
            .split('\n')
            .chain(std::iter::once(resource_id.as_str()))
        {
            let id = js::trim(id).to_lowercase();
            if !id.is_empty() && !ids.contains(&id) {
                ids.push(id);
            }
        }
        let row_id = text(row, "resourceRowId");
        calls.push(CreateCall {
            time,
            provider: text(row, "provider"),
            operation: text(row, "operation"),
            actor: text(row, "actor"),
            resource_ids: ids,
            resource_row_id: (!row_id.is_empty()).then_some(row_id),
            failed: text(row, "status") == FAILED,
        });
    }
    calls
}

/// `readCreateCalls`: the create calls the change log holds of these resources; none to look
/// for reads nothing.
pub async fn read_create_calls(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    resource_row_ids: &[String],
    log_ids: &[String],
) -> Result<Vec<CreateCall>, ClickHouseError> {
    if resource_row_ids.is_empty() && log_ids.is_empty() {
        return Ok(Vec::new());
    }
    let settings = QuerySettings {
        max_execution_time_secs: Some(30),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = clickhouse
        .query_statement_json_values(
            &calls_statement(project_id, start, end, resource_row_ids, log_ids),
            &settings,
        )
        .await?;
    Ok(read_calls(&rows))
}

/// `findMember`: the member of the project a caller is - the user whose email address the
/// caller carries, when they are on one of the project's teams; `None` for anyone else (a
/// role, a service account, a stranger).
pub async fn find_member(
    pool: &PgPool,
    project_id: Uuid,
    actor: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let Some(email) = actor_email(actor).filter(|email| is_valid_email_address(email)) else {
        return Ok(None);
    };
    let user: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "User"
           WHERE LOWER("email") = LOWER($1) AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT 1"#,
    )
    .bind(&email)
    .fetch_optional(pool)
    .await?;
    let Some(user) = user else {
        return Ok(None);
    };
    let member: Option<i32> = sqlx::query_scalar(
        r#"SELECT 1 FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = $2 AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user)
    .fetch_optional(pool)
    .await?;
    Ok(member.map(|_| user))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|time| time.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_create_is_told_from_a_tag_by_each_clouds_words() {
        assert!(is_create_operation("aws", "ec2:RunInstances"));
        assert!(is_create_operation("AWS", "rds:CreateDBInstance"));
        assert!(is_create_operation("aws", "AllocateAddress"));
        assert!(!is_create_operation("aws", "ec2:CreateTags"));
        assert!(!is_create_operation(
            "aws",
            "autoscaling:CreateOrUpdateTags"
        ));
        assert!(!is_create_operation("aws", "ec2:TerminateInstances"));
        assert!(is_create_operation(
            "azure",
            "Microsoft.Compute/virtualMachines/write"
        ));
        assert!(!is_create_operation(
            "azure",
            "Microsoft.Resources/tags/write"
        ));
        assert!(is_create_operation("gcp", "v1.compute.instances.insert"));
        assert!(is_create_operation(
            "gcp",
            "google.container.v1.ClusterManager.CreateCluster"
        ));
        assert!(!is_create_operation("gcp", "v1.compute.instances.delete"));
        assert!(!is_create_operation("openstack", "create"));
        assert!(!is_create_operation("aws", "  "));
    }

    #[test]
    fn a_person_is_known_by_the_last_address_they_carry_never_a_machines() {
        assert_eq!(
            actor_email("AWSReservedSSO_Admin_0abc/Alice@Example.com").as_deref(),
            Some("alice@example.com")
        );
        assert_eq!(
            actor_email("bob@old.example.org then carol@new.example.io").as_deref(),
            Some("carol@new.example.io")
        );
        assert_eq!(
            actor_email("deployer@my-project.iam.gserviceaccount.com"),
            None
        );
        assert_eq!(actor_email("arn:aws:iam::123:role/deploy"), None);
        assert_eq!(actor_email("x@localhost"), None);
        assert_eq!(actor_email("a@b.c.dev.x").as_deref(), Some("a@b.c.dev"));
    }

    #[test]
    fn the_earliest_create_that_names_a_resource_made_it() {
        let ids = log_ids("aws", "arn:aws:ec2:us-east-1:123:instance/i-0ABC");
        assert_eq!(
            ids,
            vec![
                "arn:aws:ec2:us-east-1:123:instance/i-0abc".to_string(),
                "i-0abc".to_string()
            ]
        );
        assert_eq!(
            log_ids(
                "gcp",
                "//compute.googleapis.com/projects/p/zones/z/instances/web-1"
            ),
            vec![
                "//compute.googleapis.com/projects/p/zones/z/instances/web-1".to_string(),
                "projects/p/zones/z/instances/web-1".to_string()
            ]
        );
        assert_eq!(log_ids("azure", "/subscriptions/S/x").len(), 1);
        let calls = read_calls(&[
            json!({"time": "2026-11-24 10:05:00.000000000", "provider": "aws", "operation": "ec2:CreateTags", "actor": "tagger@example.com", "resourceIds": "i-0abc", "resourceId": "", "resourceRowId": "", "status": ""}),
            json!({"time": "2026-11-24 10:01:00.000000000", "provider": "aws", "operation": "ec2:RunInstances", "actor": "failed@example.com", "resourceIds": "i-0abc", "resourceId": "", "resourceRowId": "", "status": "failed"}),
            json!({"time": "2026-11-24 10:02:00.000000000", "provider": "aws", "operation": "ec2:RunInstances", "actor": "alice@example.com", "resourceIds": "i-0zzz\nI-0ABC", "resourceId": "", "resourceRowId": "", "status": "succeeded"}),
            json!({"time": "2026-11-24 10:03:00.000000000", "provider": "aws", "operation": "ec2:RunInstances", "actor": "late@example.com", "resourceIds": "", "resourceId": "", "resourceRowId": "row-1", "status": ""}),
            json!({"time": "not a time", "provider": "aws", "operation": "ec2:RunInstances"}),
        ]);
        assert_eq!(calls.len(), 4);
        let found = find_create_call(&calls, "row-1", &ids);
        assert_eq!(
            found.map(|call| call.actor.as_str()),
            Some("alice@example.com")
        );
        assert_eq!(
            found.map(|call| call.time),
            Some(at("2026-11-24T10:02:00Z"))
        );
        assert!(find_create_call(&calls, "row-2", &["i-9".to_string()]).is_none());
    }

    #[test]
    fn the_read_names_the_resources_by_row_and_by_every_name() {
        let statement = calls_statement(
            Uuid::nil(),
            at("2026-11-24T07:00:00Z"),
            at("2026-11-24T10:00:00Z"),
            &["row-1".to_string()],
            &["i-0abc".to_string()],
        );
        assert!(
            statement.sql.starts_with("SELECT time, attributes["),
            "{}",
            statement.sql
        );
        assert!(
            statement.sql.contains(" AS status FROM "),
            "{}",
            statement.sql
        );
        assert!(
            statement.sql.contains("splitByChar('\\n', "),
            "{}",
            statement.sql
        );
        assert!(
            statement.sql.ends_with(" ORDER BY time ASC LIMIT 2000"),
            "{}",
            statement.sql
        );
        assert!(statement.params.values().any(|value| value == "cloud"));
    }
}

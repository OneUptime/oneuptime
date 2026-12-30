//! What changed in an AWS connection's accounts (`AwsChanges.ts`, `AwsCloudConnector.readChanges`):
//! CloudTrail's written calls in each Region the account is read in, and AWS Health's events
//! about it every quarter hour.
//!
//! - **CloudTrail.** `LookupEvents` of the calls that are not read-only, from where the last
//!   read stopped (the change window), five pages of fifty a Region at most, newest first.
//!   What AWS does on its own (signing in, KMS, network interfaces of managed services, tags)
//!   is left out. A snapshot shared with another account says it grants access; a DynamoDB
//!   table's encryption, deletion protection, replicas or stream changed says it changes the
//!   table's posture, and a bucket's versioning or access logging says whether it was turned
//!   off. A call on a database's snapshot names the snapshot, and the database where the record
//!   does.
//! - **AWS Health.** `DescribeEvents` of the issues, scheduled changes and investigations
//!   updated since the last read, each with its latest description. An account without a
//!   Business or Enterprise support plan has no Health API: it is asked again a day later.
//!
//! An organization's accounts are each read through their own role, the least recently read
//! first; one whose role cannot be assumed is passed over.

use super::aws_inventory::active_regions;
use super::aws_read::{configured_regions, settings_for_account};
use super::change_window::{
    change_place, health_window_start, is_health_paused, is_older_than, keep_new_changes,
    mark_health_read, pause_health, window_start, LogOrder, LookBack,
};
use super::changes::{describe_aws_health_event_type, ChangeKind, CloudChange, TouchedResource};
use super::oneuptime_aws_sessions::{
    could_be_oneuptime_aws_session, read_aws_caller_session_of_record,
};
use crate::cloud_costs::aws::{
    is_organization, organization_accounts, send_json, sts_region, JsonCall,
};
use crate::cloud_costs::records::{order_least_recently_read, ReadBudget, ReadError};
use crate::cloud_savings::aws::{caller_identity, error_code, sign_in, AwsKeys};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const PROVIDER_TITLE: &str = "AWS";
const CLOUDTRAIL_TARGET: &str =
    "com.amazonaws.cloudtrail.v20131101.CloudTrail_20131101.LookupEvents";
const HEALTH_EVENTS_TARGET: &str = "AWSHealth_20160804.DescribeEvents";
const HEALTH_DETAILS_TARGET: &str = "AWSHealth_20160804.DescribeEventDetails";
/// The most pages of CloudTrail one Region is read for, each read (`AWS_CHANGE_MAX_PAGES`).
pub const AWS_CHANGE_MAX_PAGES: usize = 5;
const HEALTH_MAX_PAGES: usize = 3;
/// How many Regions of an account are read at once (`CHANGE_REGION_CONCURRENCY`).
const CHANGE_REGION_CONCURRENCY: usize = 4;
/// How often AWS Health is read (`HEALTH_INTERVAL_MS`).
pub const HEALTH_INTERVAL_MINUTES: i64 = 15;
/// How long an account without the Health API is left before it is asked again.
pub const HEALTH_PAUSE_HOURS: i64 = 24;

/// What AWS does on its own, never a change anyone made (`NOISY_SOURCES`).
const NOISY_SOURCES: [&str; 7] = [
    "sts.amazonaws.com",
    "signin.amazonaws.com",
    "sso.amazonaws.com",
    "kms.amazonaws.com",
    "notifications.amazonaws.com",
    "health.amazonaws.com",
    "cloudshell.amazonaws.com",
];

/// Calls services make for themselves, and OneUptime's own reads (`NOISY_OPERATIONS`).
const NOISY_OPERATIONS: [&str; 16] = [
    "ecs:SubmitTaskStateChange",
    "ecs:SubmitContainerStateChange",
    "ecs:SubmitAttachmentStateChanges",
    "ecs:RegisterContainerInstance",
    "ssm:UpdateInstanceInformation",
    "ssm:UpdateInstanceAssociationStatus",
    "logs:CreateLogStream",
    "logs:CreateLogGroup",
    "logs:PutRetentionPolicy",
    "ec2:CreateNetworkInterface",
    "ec2:DeleteNetworkInterface",
    "ec2:AttachNetworkInterface",
    "ec2:DetachNetworkInterface",
    "ec2:CreateTags",
    "ec2:DeleteTags",
    "cloudtrail:LookupEvents",
];

/// The calls that share an RDS snapshot (`AWS_SNAPSHOT_SHARING_EVENTS`).
pub const AWS_SNAPSHOT_SHARING_EVENTS: [&str; 2] = [
    "ModifyDBSnapshotAttribute",
    "ModifyDBClusterSnapshotAttribute",
];
/// The RDS calls that make, copy, share or export a snapshot.
const AWS_SNAPSHOT_EVENTS: [&str; 7] = [
    "CreateDBSnapshot",
    "CreateDBClusterSnapshot",
    "CopyDBSnapshot",
    "CopyDBClusterSnapshot",
    "ModifyDBSnapshotAttribute",
    "ModifyDBClusterSnapshotAttribute",
    "StartExportTask",
];
/// Where the record of such a call names the snapshots and the database they are of, in what was
/// asked or in what AWS answered, and the type of what is named there.
const AWS_SNAPSHOT_NAMES: [(&str, Option<&str>); 9] = [
    ("dBSnapshotIdentifier", Some("AWS::RDS::DBSnapshot")),
    (
        "dBClusterSnapshotIdentifier",
        Some("AWS::RDS::DBClusterSnapshot"),
    ),
    ("sourceDBSnapshotIdentifier", Some("AWS::RDS::DBSnapshot")),
    (
        "sourceDBClusterSnapshotIdentifier",
        Some("AWS::RDS::DBClusterSnapshot"),
    ),
    ("targetDBSnapshotIdentifier", Some("AWS::RDS::DBSnapshot")),
    (
        "targetDBClusterSnapshotIdentifier",
        Some("AWS::RDS::DBClusterSnapshot"),
    ),
    // What is exported: the ARN of a snapshot, or of a cluster.
    ("sourceArn", None),
    ("dBInstanceIdentifier", Some("AWS::RDS::DBInstance")),
    ("dBClusterIdentifier", Some("AWS::RDS::DBCluster")),
];
/// The DynamoDB call whose parameters may change a table's posture.
pub const AWS_TABLE_UPDATE_EVENT: &str = "UpdateTable";
/// What an `UpdateTable` changes of a table's posture (`AWS_TABLE_POSTURE_PARAMETERS`).
pub const AWS_TABLE_POSTURE_PARAMETERS: [&str; 4] = [
    "SSESpecification",
    "DeletionProtectionEnabled",
    "ReplicaUpdates",
    "StreamSpecification",
];

/// `readText`: a string, trimmed; anything else "".
fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| ou_model_hooks::js::trim(text).to_string())
        .unwrap_or_default()
}

fn read_object(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn read_array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// `awsOperationOf`: "ec2.amazonaws.com" and "RunInstances" are "ec2:RunInstances".
pub fn aws_operation_of(event_source: &str, event_name: &str) -> String {
    let service = event_source
        .split('.')
        .next()
        .filter(|service| !service.is_empty())
        .unwrap_or(event_source);
    format!("{service}:{event_name}")
}

/// `isAwsChangeNoise`: what AWS does on its own, or a call services make for themselves.
pub fn is_aws_change_noise(event_source: &str, event_name: &str) -> bool {
    NOISY_SOURCES.contains(&event_source.to_lowercase().as_str())
        || NOISY_OPERATIONS.contains(&aws_operation_of(event_source, event_name).as_str())
}

/// `parseTrailEvent`: the record CloudTrail keeps of the call, `{}` when it is none.
pub fn parse_trail_event(value: Option<&Value>) -> Map<String, Value> {
    let Some(text) = value.and_then(Value::as_str) else {
        return Map::new();
    };
    if !ou_model_hooks::js::trim(text).starts_with('{') {
        return Map::new();
    }
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|parsed| parsed.as_object().cloned())
        .unwrap_or_default()
}

/// A request parameter, whatever the case of its name (`parameterOf`).
fn parameter_of<'a>(parameters: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    let wanted = name.to_lowercase();
    parameters
        .iter()
        .find(|(candidate, _)| candidate.to_lowercase() == wanted)
        .map(|(_, value)| value)
}

/// How many values a parameter names (`countValues`): `None` when it is absent.
fn count_values(value: Option<&Value>) -> Option<usize> {
    let value = value.filter(|value| !value.is_null())?;
    let values: Vec<&Value> = match value {
        Value::Array(values) => values.iter().collect(),
        other => vec![other],
    };
    Some(
        values
            .iter()
            .filter(|item| {
                item.as_str()
                    .is_some_and(|text| !ou_model_hooks::js::trim(text).is_empty())
            })
            .count(),
    )
}

/// Whether a call shared an RDS snapshot with another account or with everyone
/// (`readSnapshotSharingGrant`): true when it added someone, false when it only took someone
/// off, `None` when it is no such call or says nothing.
pub fn read_snapshot_sharing_grant(
    event_source: &str,
    event_name: &str,
    trail: &Map<String, Value>,
) -> Option<bool> {
    if event_source.to_lowercase() != "rds.amazonaws.com"
        || !AWS_SNAPSHOT_SHARING_EVENTS.contains(&event_name)
    {
        return None;
    }
    let parameters = read_object(trail.get("requestParameters"));
    let attribute_name = read_text(parameter_of(&parameters, "attributeName"));
    if !attribute_name.is_empty() && attribute_name.to_lowercase() != "restore" {
        return None;
    }
    let added = count_values(parameter_of(&parameters, "valuesToAdd"));
    let removed = count_values(parameter_of(&parameters, "valuesToRemove"));
    if added.unwrap_or(0) > 0 {
        return Some(true);
    }
    (removed.unwrap_or(0) > 0).then_some(false)
}

/// Whether a DynamoDB `UpdateTable` changed the table's posture (`readTableUpdatePosture`):
/// its encryption, deletion protection, replicas or stream. `None` when it is no such call or
/// its parameters were not recorded.
pub fn read_table_update_posture(
    event_source: &str,
    event_name: &str,
    trail: &Map<String, Value>,
) -> Option<bool> {
    if event_source.to_lowercase() != "dynamodb.amazonaws.com"
        || event_name != AWS_TABLE_UPDATE_EVENT
    {
        return None;
    }
    let parameters = read_object(trail.get("requestParameters"));
    if parameters.is_empty() {
        return None;
    }
    Some(
        AWS_TABLE_POSTURE_PARAMETERS
            .iter()
            .any(|name| parameter_of(&parameters, name).is_some_and(|value| !value.is_null())),
    )
}

/// Whether a bucket's versioning or access logging was turned off by a call that turns it on or
/// off. `None` when it is no such call or its parameters were not recorded.
fn read_bucket_protection_change(
    event_source: &str,
    event_name: &str,
    trail: &Map<String, Value>,
) -> Option<bool> {
    if event_source.to_lowercase() != "s3.amazonaws.com" {
        return None;
    }
    let parameters = read_object(trail.get("requestParameters"));
    match event_name {
        "PutBucketVersioning" => {
            let versioning = read_object(parameter_of(&parameters, "VersioningConfiguration"));
            match read_text(parameter_of(&versioning, "Status")).as_str() {
                "Suspended" => Some(true),
                "Enabled" => Some(false),
                _ => None,
            }
        }
        // Turned off, the call names no place the logs go to.
        "PutBucketLogging" if !parameters.is_empty() => {
            let logging = read_object(parameter_of(&parameters, "BucketLoggingStatus"));
            Some(parameter_of(&logging, "LoggingEnabled").is_none())
        }
        _ => None,
    }
}

/// What a call touched: what CloudTrail lists of it, and for a call on a database's snapshot
/// what the record itself names. The list may leave out the database, or be empty, and then
/// nobody could tell whose data was shared.
fn read_touched_resources(
    event: &Value,
    event_source: &str,
    event_name: &str,
    trail: &Map<String, Value>,
) -> Vec<TouchedResource> {
    let mut resources: Vec<TouchedResource> = read_array(event.get("Resources"))
        .iter()
        .map(|resource| TouchedResource {
            id: read_text(resource.get("ResourceName")),
            resource_type: Some(read_text(resource.get("ResourceType")))
                .filter(|resource_type| !resource_type.is_empty()),
        })
        .filter(|resource| !resource.id.is_empty())
        .collect();
    if event_source.to_lowercase() != "rds.amazonaws.com"
        || !AWS_SNAPSHOT_EVENTS.contains(&event_name)
    {
        return resources;
    }
    let asked = read_object(trail.get("requestParameters"));
    let answered = read_object(trail.get("responseElements"));
    for (name, resource_type) in AWS_SNAPSHOT_NAMES {
        for said in [&asked, &answered] {
            let id = read_text(parameter_of(said, name));
            let named = id.to_lowercase();
            // An ARN in the list names it already.
            let is_listed = resources.iter().any(|resource| {
                let listed = resource.id.to_lowercase();
                listed == named || listed.ends_with(&format!(":{named}"))
            });
            if !named.is_empty() && !is_listed {
                resources.push(TouchedResource {
                    id,
                    resource_type: resource_type.map(str::to_string),
                });
            }
        }
    }
    resources
}

/// A time AWS gives in seconds since 1970, or as text (`new Date(...)`).
fn aws_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    match value {
        Some(Value::Number(number)) => {
            let millis = (number.as_f64()? * 1000.0).trunc();
            if !millis.is_finite() {
                return None;
            }
            #[allow(clippy::cast_possible_truncation)]
            DateTime::from_timestamp_millis(millis as i64)
        }
        other => {
            let text = read_text(other);
            DateTime::parse_from_rfc3339(&text)
                .ok()
                .map(|time| time.with_timezone(&Utc))
        }
    }
}

/// One CloudTrail event as a change (`readAwsTrailEvent`); none for noise or a record without
/// its id, its call or its time.
pub fn read_aws_trail_event(event: &Value, account_id: &str, region: &str) -> Option<CloudChange> {
    let event_id = read_text(event.get("EventId"));
    let event_name = read_text(event.get("EventName"));
    let event_source = read_text(event.get("EventSource"));
    let time = aws_time(event.get("EventTime"));
    let time = match time {
        Some(time) if !event_id.is_empty() && !event_name.is_empty() => time,
        _ => return None,
    };
    if is_aws_change_noise(&event_source, &event_name) {
        return None;
    }
    let trail = parse_trail_event(event.get("CloudTrailEvent"));
    let session = read_aws_caller_session_of_record(&trail);
    let actor_identity = Some(read_text(
        trail.get("userIdentity").and_then(|id| id.get("arn")),
    ))
    .filter(|arn| !arn.is_empty());
    let actor_session = could_be_oneuptime_aws_session(&session).then_some(session);
    let grants_access = read_snapshot_sharing_grant(&event_source, &event_name, &trail);
    let changes_posture = read_table_update_posture(&event_source, &event_name, &trail);
    let removes_protection = read_bucket_protection_change(&event_source, &event_name, &trail);
    let trail_region = read_text(trail.get("awsRegion"));
    Some(CloudChange {
        kind: ChangeKind::Change,
        provider: "aws".to_string(),
        account_id: account_id.to_string(),
        region: if trail_region.is_empty() {
            region.to_string()
        } else {
            trail_region
        },
        time,
        event_id,
        operation: aws_operation_of(&event_source, &event_name),
        actor: read_text(event.get("Username")),
        actor_identity,
        actor_session,
        grants_access,
        changes_posture,
        removes_protection,
        resources: read_touched_resources(event, &event_source, &event_name, &trail),
        failed: !read_text(trail.get("errorCode")).is_empty(),
        title: None,
        description: None,
    })
}

/// One raw audit record collected from a cloud account's change read (`CloudAuditRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct CloudAuditRecord {
    /// The AWS account, Azure subscription, or Google Cloud project the record belongs to.
    pub account_id: String,
    /// The raw audit record as the cloud returned it (CloudTrail event, Activity Log event,
    /// or Google Cloud `LogEntry`).
    pub record: Value,
}

/// What a Region's CloudTrail recorded between `start` and `end` (`lookupAwsChanges`).
#[derive(Debug)]
pub struct TrailListing {
    pub changes: Vec<CloudChange>,
    /// Every page was read: nothing older was left out.
    pub complete: bool,
    /// Raw CloudTrail records collected when `keep_audit_records` was requested.
    pub audit_records: Vec<CloudAuditRecord>,
}

/// `lookupAwsChanges`: the written calls of the window, newest first, five pages at most.
#[allow(clippy::too_many_arguments)]
pub async fn lookup_aws_changes(
    clouds: &Clouds,
    keys: &AwsKeys,
    account_id: &str,
    region: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    budget: &ReadBudget,
    keep_audit_records: bool,
) -> Result<TrailListing, ReadError> {
    let mut changes = Vec::new();
    let mut audit_records = Vec::new();
    let mut token = String::new();
    let step = format!("activity request in {region}");
    for _ in 0..AWS_CHANGE_MAX_PAGES {
        let mut body = json!({
            "LookupAttributes": [{ "AttributeKey": "ReadOnly", "AttributeValue": "false" }],
            "StartTime": start.timestamp_millis().div_euclid(1000),
            "EndTime": (end.timestamp_millis() + 999).div_euclid(1000),
            "MaxResults": 50,
        });
        if !token.is_empty() {
            body["NextToken"] = Value::from(token.clone());
        }
        let call = JsonCall {
            service: "cloudtrail",
            region,
            target: CLOUDTRAIL_TARGET,
            step: &step,
            json_version: "1.1",
            provider_title: PROVIDER_TITLE,
        };
        let answer = send_json(clouds, keys, call, &body, budget).await?;
        for event in read_array(answer.get("Events")) {
            if let Some(change) = read_aws_trail_event(event, account_id, region) {
                changes.push(change);
            }
            if keep_audit_records {
                let record = parse_trail_event(event.get("CloudTrailEvent"));
                if !read_text(record.get("eventID")).is_empty() {
                    audit_records.push(CloudAuditRecord {
                        account_id: account_id.to_string(),
                        record: Value::Object(record),
                    });
                }
            }
        }
        let next = read_text(answer.get("NextToken"));
        if next.is_empty() || next == token {
            return Ok(TrailListing {
                changes,
                complete: true,
                audit_records,
            });
        }
        token = next;
    }
    Ok(TrailListing {
        changes,
        complete: false,
        audit_records,
    })
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// AWS Health's events about the account updated since `start` (`readAwsHealthEvents`); `None`
/// when the account has no Health API (no Business or Enterprise support plan).
pub async fn read_aws_health_events(
    clouds: &Clouds,
    keys: &AwsKeys,
    account_id: &str,
    region: &str,
    start: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<Option<Vec<CloudChange>>, ReadError> {
    let health_region = if region.is_empty() {
        "us-east-1"
    } else {
        region
    };
    let mut events: Vec<Value> = Vec::new();
    let mut token = String::new();
    for _ in 0..HEALTH_MAX_PAGES {
        let mut body = json!({
            "filter": {
                "lastUpdatedTimes": [{ "from": start.timestamp_millis().div_euclid(1000) }],
                "eventTypeCategories": ["issue", "scheduledChange", "investigation"],
            },
            "maxResults": 100,
        });
        if !token.is_empty() {
            body["nextToken"] = Value::from(token.clone());
        }
        let call = JsonCall {
            service: "health",
            region: health_region,
            target: HEALTH_EVENTS_TARGET,
            step: "health events request",
            json_version: "1.1",
            provider_title: PROVIDER_TITLE,
        };
        let answer = match send_json(clouds, keys, call, &body, budget).await {
            Ok(answer) => answer,
            Err(ReadError::Cloud(error))
                if error_code(&error.body) == "SubscriptionRequiredException" =>
            {
                return Ok(None)
            }
            Err(error) => return Err(error),
        };
        events.extend(read_array(answer.get("events")).iter().cloned());
        let next = read_text(answer.get("nextToken"));
        if next.is_empty() || next == token {
            break;
        }
        token = next;
    }

    // Each event's latest description, ten at a time; one that cannot be read is told without it.
    let mut descriptions: HashMap<String, String> = HashMap::new();
    for chunk in events.chunks(10) {
        let arns: Vec<String> = chunk
            .iter()
            .map(|event| read_text(event.get("arn")))
            .filter(|arn| !arn.is_empty())
            .collect();
        if arns.is_empty() || budget.is_spent() {
            continue;
        }
        let call = JsonCall {
            service: "health",
            region: health_region,
            target: HEALTH_DETAILS_TARGET,
            step: "health event details request",
            json_version: "1.1",
            provider_title: PROVIDER_TITLE,
        };
        match send_json(clouds, keys, call, &json!({ "eventArns": arns }), budget).await {
            Ok(answer) => {
                for detail in read_array(answer.get("successfulSet")) {
                    let arn = read_text(detail.get("event").and_then(|event| event.get("arn")));
                    let description = read_text(
                        detail
                            .get("eventDescription")
                            .and_then(|description| description.get("latestDescription")),
                    );
                    if !arn.is_empty() && !description.is_empty() {
                        descriptions.insert(arn, description);
                    }
                }
            }
            Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
                return Err(ReadError::Cloud(error))
            }
            Err(_) => {}
        }
    }

    Ok(Some(
        events
            .iter()
            .filter_map(|event| {
                let arn = read_text(event.get("arn"));
                let status = read_text(event.get("statusCode"));
                let time = aws_time(event.get("lastUpdatedTime"))?;
                if arn.is_empty() {
                    return None;
                }
                let code = read_text(event.get("eventTypeCode"));
                let event_region = read_text(event.get("region"));
                Some(CloudChange {
                    kind: ChangeKind::Health,
                    provider: "aws".to_string(),
                    account_id: account_id.to_string(),
                    region: if event_region == "global" {
                        String::new()
                    } else {
                        event_region
                    },
                    time,
                    event_id: format!("{arn}|{status}|{}", iso(time)),
                    operation: code.clone(),
                    actor: String::new(),
                    actor_identity: None,
                    actor_session: None,
                    grants_access: None,
                    changes_posture: None,
                    removes_protection: None,
                    resources: Vec::new(),
                    failed: false,
                    title: Some(format!(
                        "AWS Health: {}{}",
                        describe_aws_health_event_type(&code),
                        if status.is_empty() {
                            String::new()
                        } else {
                            format!(" ({status})")
                        }
                    )),
                    description: descriptions.get(&arn).cloned(),
                })
            })
            .collect(),
    ))
}

/// What one read found of the accounts' changes (`CloudChangesResult`).
#[derive(Debug, Default)]
pub struct ChangesResult {
    pub changes: Vec<CloudChange>,
    pub warnings: Vec<String>,
    /// Every account and Region was read to its end.
    pub complete: bool,
    /// Raw audit records collected when `keep_audit_records` was requested.
    pub audit_records: Vec<CloudAuditRecord>,
}

fn account_state<'a>(
    state: &'a Map<String, Value>,
    account_id: &str,
) -> Option<&'a Map<String, Value>> {
    state
        .get("accountStates")
        .and_then(|states| states.get(account_id))
        .and_then(Value::as_object)
}

fn changes_read_at(state: &Map<String, Value>, account_id: &str) -> Option<DateTime<Utc>> {
    account_state(state, account_id)
        .and_then(|account| account.get("changesReadAt"))
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|time| time.with_timezone(&Utc))
}

/// `markChangesRead`: an organization's account read now, so the others go first next time.
fn mark_changes_read(state: &mut Map<String, Value>, account_id: &str, now: DateTime<Utc>) {
    if account_id.is_empty() {
        return;
    }
    if let Some(account) = state
        .get_mut("accountStates")
        .and_then(|states| states.get_mut(account_id))
        .and_then(Value::as_object_mut)
    {
        account.insert("changesReadAt".to_string(), Value::from(iso(now)));
    }
}

/// An account whose changes are read (`getChangeAccounts`).
struct ChangeAccount {
    account_id: String,
    name: String,
    settings: ConnectionSettings,
    regions: Vec<String>,
}

/// `regions` and the home Region, each once.
fn with_home_region(regions: Vec<String>, home_region: &str) -> Vec<String> {
    let mut each: Vec<String> = Vec::new();
    for region in regions
        .into_iter()
        .chain(std::iter::once(home_region.to_string()))
    {
        if !region.is_empty() && !each.contains(&region) {
            each.push(region);
        }
    }
    each
}

/// `getChangeAccounts`: the connection's own account, or an organization's accounts the least
/// recently read first, each in the Regions it is read in and the partition's home Region.
fn change_accounts(
    settings: &ConnectionSettings,
    state: &Map<String, Value>,
) -> Vec<ChangeAccount> {
    let configured = configured_regions(settings);
    let home_region = sts_region(settings).to_string();
    let regions_of = |account_state: &Map<String, Value>| -> Vec<String> {
        let active = if configured.is_empty() {
            active_regions(account_state)
        } else {
            configured.clone()
        };
        with_home_region(active, &home_region)
    };
    if !is_organization(settings) {
        let account_id = state
            .get("accounts")
            .and_then(Value::as_array)
            .and_then(|accounts| accounts.first())
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        return vec![ChangeAccount {
            account_id,
            name: String::new(),
            settings: settings.clone(),
            regions: regions_of(state),
        }];
    }
    let empty = Map::new();
    order_least_recently_read(organization_accounts(state), |(id, _)| {
        changes_read_at(state, id)
    })
    .into_iter()
    .map(|(id, name)| ChangeAccount {
        settings: settings_for_account(settings, &id),
        regions: regions_of(account_state(state, &id).unwrap_or(&empty)),
        account_id: id,
        name,
    })
    .collect()
}

/// `AwsCloudConnector.readChanges`: each account's CloudTrail in its Regions, and AWS Health
/// when it is due. Only a credential refused in the connection's own account fails the read.
pub async fn read_changes(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
    keep_audit_records: bool,
) -> Result<ChangesResult, CloudError> {
    let audit = keep_audit_records;
    read_accounts(clouds, settings, state, now, budget, audit, None).await
}

/// What changed in the accounts that `look_back` names, in the Regions it names and the home
/// Region. AWS Health is not asked.
pub(super) async fn look_back(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    budget: &ReadBudget,
    look_back: &LookBack,
) -> Result<ChangesResult, CloudError> {
    let (until, look_back) = (look_back.until, Some(look_back));
    read_accounts(clouds, settings, state, until, budget, false, look_back).await
}

async fn read_accounts(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
    keep_audit_records: bool,
    look_back: Option<&LookBack>,
) -> Result<ChangesResult, CloudError> {
    let mut result = ChangesResult {
        complete: true,
        ..ChangesResult::default()
    };
    let organization = is_organization(settings);
    let home_region = sts_region(settings);
    let mut refused_trail = false;
    let mut busy_places: Vec<String> = Vec::new();
    let health_due =
        look_back.is_none() && is_older_than(state, "healthReadAt", HEALTH_INTERVAL_MINUTES, now);
    let since = look_back.map(|look_back| look_back.since);

    for mut account in change_accounts(settings, state) {
        if let Some(look_back) = look_back {
            let Some(place) = look_back.place(&account.account_id) else {
                continue;
            };
            if !place.regions.is_empty() {
                account.regions = with_home_region(place.regions.clone(), home_region);
            }
        }
        if budget.is_spent() {
            result.complete = false;
            break;
        }
        let signed_in = match sign_in(clouds, &account.settings, home_region, "").await {
            Ok(call) => call,
            Err(_) if organization => {
                // A member whose role cannot be assumed is passed over, its turn taken.
                mark_changes_read(state, &account.account_id, now);
                continue;
            }
            Err(error) => return Err(error),
        };
        let keys = signed_in.keys();
        let mut account_id = account.account_id.clone();
        if account_id.is_empty() {
            account_id = match caller_identity(clouds, keys, home_region).await {
                Ok(identity) => identity.account,
                Err(_) if organization => {
                    mark_changes_read(state, &account.account_id, now);
                    continue;
                }
                Err(error) => return Err(error),
            };
        }

        let starts: Vec<DateTime<Utc>> = account
            .regions
            .iter()
            .map(|region| window_start(state, &change_place(&account_id, region), now, since))
            .collect();
        let outcomes: Vec<Result<TrailListing, ReadError>> = stream::iter(
            account
                .regions
                .iter()
                .zip(starts)
                .map(|(region, start)| {
                    lookup_aws_changes(
                        clouds,
                        keys,
                        &account_id,
                        region,
                        start,
                        now,
                        budget,
                        keep_audit_records,
                    )
                })
                .collect::<Vec<_>>(),
        )
        .buffered(CHANGE_REGION_CONCURRENCY)
        .collect()
        .await;
        for (region, outcome) in account.regions.iter().zip(outcomes) {
            match outcome {
                Ok(listing) => {
                    result.audit_records.extend(listing.audit_records);
                    result.changes.extend(keep_new_changes(
                        state,
                        &change_place(&account_id, region),
                        listing.changes,
                        now,
                        listing.complete,
                        look_back.is_some(),
                        LogOrder::NewestFirst,
                    ));
                    if !listing.complete {
                        busy_places.push(if account.name.is_empty() {
                            region.clone()
                        } else {
                            format!("{}, {region}", account.name)
                        });
                    }
                }
                Err(ReadError::BudgetSpent) => result.complete = false,
                Err(ReadError::Cloud(error)) => {
                    result.complete = false;
                    match error.kind {
                        FailureKind::Authentication => {
                            // A Region not opted in refuses every key; the home Region does not.
                            if region == home_region && !organization {
                                return Err(error);
                            }
                        }
                        FailureKind::Permission => refused_trail = true,
                        _ => result.warnings.push(format!(
                            "Could not read what changed in {}, {region}: {}",
                            if account.name.is_empty() {
                                account_id.as_str()
                            } else {
                                account.name.as_str()
                            },
                            error.message
                        )),
                    }
                }
            }
        }

        if health_due && !budget.is_spent() && !is_health_paused(state, &account_id, now) {
            let start = health_window_start(state, &account_id, now);
            match read_aws_health_events(clouds, keys, &account_id, home_region, start, budget)
                .await
            {
                Ok(None) => pause_health(
                    state,
                    &account_id,
                    now,
                    ChronoDuration::hours(HEALTH_PAUSE_HOURS),
                ),
                Ok(Some(health)) => {
                    result.changes.extend(keep_new_changes(
                        state,
                        &change_place(&account_id, "health"),
                        health,
                        now,
                        true,
                        false,
                        // Read whole: its cursor moves to now whatever the order.
                        LogOrder::NewestFirst,
                    ));
                    mark_health_read(state, &account_id, now);
                }
                Err(ReadError::Cloud(error))
                    if error.kind == FailureKind::Authentication && !organization =>
                {
                    return Err(error)
                }
                Err(ReadError::Cloud(error)) if error.kind == FailureKind::Permission => {
                    pause_health(
                        state,
                        &account_id,
                        now,
                        ChronoDuration::hours(HEALTH_PAUSE_HOURS),
                    );
                }
                Err(_) => {}
            }
        }
        mark_changes_read(state, &account_id, now);
    }

    if health_due {
        state.insert("healthReadAt".to_string(), Value::from(iso(now)));
    }
    if !busy_places.is_empty() {
        result.warnings.push(format!(
            "More changed in {} than one read takes: the newest changes are kept, and some older ones were left out.",
            busy_places.iter().take(5).cloned().collect::<Vec<_>>().join("; ")
        ));
    }
    if refused_trail {
        result.warnings.push(
            "The role may not read CloudTrail (cloudtrail:LookupEvents). Run the setup command again to allow it."
                .to_string(),
        );
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::super::changes::json::or_null;
    use super::*;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::any;
    use axum::Router;
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_trail_event_becomes_the_change_node_made_of_it() -> TestResult {
        let node: Value = serde_json::from_str(super::super::changes::tests_fixture())?;
        let trails = node["trails"].as_array().ok_or("no trails")?;
        assert_eq!(trails.len(), 15);
        for case in trails {
            let read = read_aws_trail_event(&case[0], "123456789012", "eu-west-1");
            assert_eq!(or_null(read), case[1], "{}", case[0]);
        }
        Ok(())
    }

    /// The call that turns a bucket's versioning or access logging on also turns it off.
    #[test]
    fn a_bucket_s_protection_says_which_way_it_went() {
        let removed = |event_name: &str, parameters: Value| {
            let event = json!({
                "EventId": "e-1", "EventName": event_name, "EventSource": "s3.amazonaws.com",
                "EventTime": 1_796_083_200, "Username": "alice",
                "CloudTrailEvent": json!({ "requestParameters": parameters }).to_string(),
            });
            read_aws_trail_event(&event, "111122223333", "us-east-1")
                .and_then(|change| change.removes_protection)
        };
        let versioning = |status: &str| {
            json!({ "bucketName": "example-store",
                    "VersioningConfiguration": { "Status": status, "xmlns": "http://s3.amazonaws.com/doc/2006-03-01/" } })
        };
        assert_eq!(
            removed("PutBucketVersioning", versioning("Suspended")),
            Some(true)
        );
        assert_eq!(
            removed("PutBucketVersioning", versioning("Enabled")),
            Some(false)
        );
        // Nothing recorded is nothing said.
        assert_eq!(removed("PutBucketVersioning", Value::Null), None);
        assert_eq!(removed("PutBucketLogging", Value::Null), None);
        let logging =
            |status: Value| json!({ "bucketName": "example-store", "BucketLoggingStatus": status });
        assert_eq!(
            removed(
                "PutBucketLogging",
                logging(json!({ "xmlns": "http://doc.s3.amazonaws.com/2006-03-01" }))
            ),
            Some(true)
        );
        assert_eq!(
            removed(
                "PutBucketLogging",
                logging(
                    json!({ "LoggingEnabled": { "TargetBucket": "example-logs", "TargetPrefix": "" } })
                )
            ),
            Some(false)
        );
        assert_eq!(removed("PutBucketPolicy", versioning("Suspended")), None);
    }

    fn named(event_name: &str, listed: Value, asked: Value, answered: Value) -> Vec<String> {
        let event = json!({
            "EventId": "e-1", "EventName": event_name, "EventSource": "rds.amazonaws.com",
            "EventTime": 1_796_083_200, "Username": "alice", "Resources": listed,
            "CloudTrailEvent": json!({ "requestParameters": asked, "responseElements": answered }).to_string(),
        });
        read_aws_trail_event(&event, "111122223333", "us-east-1")
            .map(|change| change.resources)
            .unwrap_or_default()
            .into_iter()
            .map(|named| format!("{} {}", named.resource_type.unwrap_or_default(), named.id))
            .collect()
    }

    /// CloudTrail's list does not always say whose snapshot was shared, copied or exported: the
    /// record does.
    #[test]
    fn a_call_on_a_snapshot_names_the_snapshot_and_its_database() {
        assert_eq!(
            named(
                "CreateDBSnapshot",
                json!([]),
                json!({ "dBSnapshotIdentifier": "orders-copy", "dBInstanceIdentifier": "orders" }),
                json!({ "dBSnapshotIdentifier": "orders-copy", "dBInstanceIdentifier": "orders" }),
            ),
            [
                "AWS::RDS::DBSnapshot orders-copy",
                "AWS::RDS::DBInstance orders"
            ]
        );
        // What was asked names no database here, what AWS answered does.
        assert_eq!(
            named(
                "CopyDBSnapshot",
                json!([]),
                json!({ "sourceDBSnapshotIdentifier": "rds:orders-2026-12-24-03-10",
                        "targetDBSnapshotIdentifier": "orders-copy" }),
                json!({ "dBSnapshotIdentifier": "orders-copy", "dBInstanceIdentifier": "orders" }),
            ),
            [
                "AWS::RDS::DBSnapshot orders-copy",
                "AWS::RDS::DBSnapshot rds:orders-2026-12-24-03-10",
                "AWS::RDS::DBInstance orders"
            ]
        );
        assert_eq!(
            named(
                "ModifyDBClusterSnapshotAttribute",
                json!([{ "ResourceType": "AWS::RDS::DBClusterSnapshot",
                         "ResourceName": "arn:aws:rds:us-east-1:111122223333:cluster-snapshot:ledger-nightly" }]),
                json!({ "dBClusterSnapshotIdentifier": "ledger-nightly", "attributeName": "restore",
                        "valuesToAdd": ["444455556666"] }),
                Value::Null,
            ),
            ["AWS::RDS::DBClusterSnapshot arn:aws:rds:us-east-1:111122223333:cluster-snapshot:ledger-nightly"]
        );
        assert_eq!(
            named(
                "StartExportTask",
                json!([{ "ResourceType": "AWS::S3::Bucket", "ResourceName": "example-exports" }]),
                json!({ "exportTaskIdentifier": "e", "s3BucketName": "example-exports",
                        "sourceArn": "arn:aws:rds:us-east-1:111122223333:snapshot:orders-copy" }),
                Value::Null,
            ),
            [
                "AWS::S3::Bucket example-exports",
                " arn:aws:rds:us-east-1:111122223333:snapshot:orders-copy"
            ]
        );
        // Every other call keeps CloudTrail's own list.
        assert_eq!(
            named(
                "RestoreDBInstanceFromDBSnapshot",
                json!([]),
                json!({ "dBSnapshotIdentifier": "orders-copy", "dBInstanceIdentifier": "restored" }),
                Value::Null,
            ),
            [""; 0]
        );
    }

    #[test]
    fn trail_event_extracts_actor_identity_and_candidate_session() -> TestResult {
        let own_arn = "arn:aws:sts::123456789012:assumed-role/OneUptimeReadOnly/OneUptime-conn1";
        let role_arn = "arn:aws:iam::123456789012:role/OneUptimeReadOnly";
        let event = json!({
            "EventId": "e-own",
            "EventName": "ModifyDBSnapshotAttribute",
            "EventSource": "rds.amazonaws.com",
            "EventTime": 1797588389.0,
            "Username": "OneUptime-conn1",
            "Resources": [],
            "CloudTrailEvent": json!({
                "awsRegion": "us-east-1",
                "userIdentity": {
                    "type": "AssumedRole",
                    "arn": own_arn,
                    "accountId": "123456789012",
                    "principalId": "AROAX:OneUptime-conn1",
                    "accessKeyId": "ASIA2ONEUPTIMEKEY001",
                    "sessionContext": {
                        "sessionIssuer": { "arn": role_arn }
                    }
                }
            }).to_string()
        });
        let change =
            read_aws_trail_event(&event, "123456789012", "us-east-1").ok_or("expected change")?;
        assert_eq!(change.actor_identity.as_deref(), Some(own_arn));
        let session = change.actor_session.ok_or("expected candidate session")?;
        assert_eq!(session.access_key_id, "ASIA2ONEUPTIMEKEY001");
        assert_eq!(session.issuer_arn, role_arn);

        // An IAM user keeps actor_identity but never actor_session.
        let user_event = json!({
            "EventId": "e-user",
            "EventName": "RunInstances",
            "EventSource": "ec2.amazonaws.com",
            "EventTime": 1797588389.0,
            "Username": "alice",
            "Resources": [],
            "CloudTrailEvent": json!({
                "awsRegion": "us-east-1",
                "userIdentity": {
                    "type": "IAMUser",
                    "arn": "arn:aws:iam::123456789012:user/alice",
                    "accessKeyId": "AKIAALICE"
                }
            }).to_string()
        });
        let user_change = read_aws_trail_event(&user_event, "123456789012", "us-east-1")
            .ok_or("expected user change")?;
        assert_eq!(
            user_change.actor_identity.as_deref(),
            Some("arn:aws:iam::123456789012:user/alice")
        );
        assert!(user_change.actor_session.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn aws_read_changes_covers_cloudtrail_health_pagination_org_and_errors() -> TestResult {
        let paged = Arc::new(AtomicBool::new(false));
        let paged_srv = Arc::clone(&paged);
        let health_mode = Arc::new(AtomicU8::new(0));
        let health_srv = Arc::clone(&health_mode);
        let trail_err = Arc::new(AtomicU8::new(0));
        let trail_srv = Arc::clone(&trail_err);

        let app = Router::new()
            .route(
                "/aws/sts/{region}/",
                any(|| async {
                    (
                        StatusCode::OK,
                        "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account><Arn>arn:aws:iam::111122223333:user/u</Arn><UserId>AIDA</UserId></GetCallerIdentityResult></GetCallerIdentityResponse>",
                    )
                }),
            )
            .route(
                "/aws/{service}/{region}/",
                any(move |headers: HeaderMap, body: String| {
                    let paged_srv = Arc::clone(&paged_srv);
                    let health_srv = Arc::clone(&health_srv);
                    let trail_srv = Arc::clone(&trail_srv);
                    async move {
                        let target = headers
                            .get("x-amz-target")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default();
                        if target.contains("LookupEvents") {
                            let te = trail_srv.load(Ordering::SeqCst);
                            if te == 1 {
                                return (
                                    StatusCode::FORBIDDEN,
                                    json!({"__type": "AccessDeniedException", "message": "denied"}).to_string(),
                                );
                            }
                            if !body.contains("NextToken")
                                && !paged_srv.swap(true, Ordering::SeqCst)
                            {
                                return (
                                    StatusCode::OK,
                                    json!({
                                        "Events": [{
                                            "EventId": "ct-1",
                                            "EventName": "RunInstances",
                                            "EventSource": "ec2.amazonaws.com",
                                            "EventTime": 1797588389.0,
                                            "Username": "alice",
                                            "Resources": [],
                                            "CloudTrailEvent": json!({
                                                "eventID": "ct-1",
                                                "awsRegion": "us-east-1"
                                            }).to_string()
                                        }],
                                        "NextToken": "tok-2"
                                    })
                                    .to_string(),
                                );
                            }
                            return (StatusCode::OK, json!({ "Events": [] }).to_string());
                        }
                        if target.contains("DescribeEvents") {
                            if health_srv.load(Ordering::SeqCst) == 1 {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    json!({"__type": "SubscriptionRequiredException", "message": "sub req"}).to_string(),
                                );
                            }
                            return (
                                StatusCode::OK,
                                json!({
                                    "events": [{
                                        "arn": "arn:aws:health:us-east-1::event/EC2/AWS_EC2_OPERATIONAL_ISSUE/1",
                                        "eventTypeCode": "AWS_EC2_OPERATIONAL_ISSUE",
                                        "statusCode": "open",
                                        "region": "global",
                                        "lastUpdatedTime": 1797588389.0
                                    }]
                                })
                                .to_string(),
                            );
                        }
                        if target.contains("DescribeEventDetails") {
                            return (
                                StatusCode::OK,
                                json!({
                                    "successfulSet": [{
                                        "event": { "arn": "arn:aws:health:us-east-1::event/EC2/AWS_EC2_OPERATIONAL_ISSUE/1" },
                                        "eventDescription": { "latestDescription": "Investigating elevated errors." }
                                    }]
                                })
                                .to_string(),
                            );
                        }
                        (StatusCode::OK, json!({}).to_string())
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let keys = AwsKeys {
            access_key_id: "AKIA1234567890123456".into(),
            secret_access_key: "secret".into(),
            session_token: None,
        };
        let clouds = Clouds::local(&base, keys.clone())?;
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:05:00Z")?.with_timezone(&Utc);
        let budget = ReadBudget::new(100, Duration::from_secs(10));

        // 1. Single account with caller_identity fallback + paginated CloudTrail + AWS Health + details
        let single_settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "aws".into(),
            config: Map::from_iter([
                ("authMethod".into(), json!("aws-access-key")),
                ("regions".into(), json!("us-east-1")),
            ]),
            secrets: Map::from_iter([
                ("accessKeyId".into(), json!("AKIA1234567890123456")),
                ("secretAccessKey".into(), json!("secret")),
            ]),
        };
        let mut state = Map::new();
        let r1 = read_changes(&clouds, &single_settings, &mut state, now, &budget, true)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(r1.complete);
        assert_eq!(r1.audit_records.len(), 1);
        assert!(r1.changes.iter().any(|c| c.kind == ChangeKind::Health));

        // 2. SubscriptionRequiredException returns Ok(None) for health events
        health_mode.store(1, Ordering::SeqCst);
        let no_health = read_aws_health_events(&clouds, &keys, "111122223333", "", now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(no_health.is_none());

        // 3. Trail AccessDenied records refused warning
        trail_err.store(1, Ordering::SeqCst);
        let r2 = read_changes(&clouds, &single_settings, &mut state, now, &budget, false)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!r2.complete);
        assert!(!r2.warnings.is_empty());

        // 4. Organization helper + mark_changes_read + zero budget stops immediately
        let org_settings = ConnectionSettings {
            config: Map::from_iter([
                ("scope".into(), json!("organization")),
                (
                    "roleArn".into(),
                    json!("arn:aws:iam::111122223333:role/Read"),
                ),
            ]),
            ..single_settings.clone()
        };
        let mut org_state = Map::from_iter([
            (
                "organizationAccounts".into(),
                json!([{"id": "111122223333", "name": "Prod"}]),
            ),
            ("accountStates".into(), json!({"111122223333": {}})),
        ]);
        mark_changes_read(&mut org_state, "111122223333", now);
        assert!(changes_read_at(&org_state, "111122223333").is_some());
        let zero = ReadBudget::new(0, Duration::from_secs(10));
        let r_zero = read_changes(&clouds, &org_settings, &mut org_state, now, &zero, false)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!r_zero.complete);

        srv.abort();
        Ok(())
    }
}

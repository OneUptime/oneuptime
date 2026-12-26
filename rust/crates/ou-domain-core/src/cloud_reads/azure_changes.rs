//! What changed in an Azure connection's subscriptions (`AzureChanges.ts`,
//! `AzureCloudConnector.readActivity`): one Activity Log read a subscription, three kinds of
//! event in it.
//!
//! - **Administrative**: a write or a delete someone made, once it ended (succeeded or failed).
//!   Reads, key listings and validations are left out.
//! - **ServiceHealth**: an outage, a maintenance or an advisory Azure published.
//! - **ResourceHealth**: a resource's health changed, and whether Azure or someone caused it.

use super::aws_changes::{ChangesResult, CloudAuditRecord};
use super::azure_inventory::is_budget_spent;
use super::azure_inventory::Arm;
use super::change_window::{change_place, keep_new_changes, window_start, LogOrder, LookBack};
use super::changes::{ChangeKind, CloudChange, TouchedResource};
use crate::cloud_costs::records::ReadBudget;
use crate::cloud_savings::azure::explain_expired_secret;
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use serde_json::{Map, Value};

/// `AZURE_ACTIVITY_LOG_API_VERSION`.
pub const AZURE_ACTIVITY_LOG_API_VERSION: &str = "2015-04-01";
/// What is read of each event: never its claims or its request (`ACTIVITY_LOG_FIELDS`).
pub(super) const ACTIVITY_LOG_FIELDS: &str = "eventDataId,eventTimestamp,operationName,status,caller,resourceId,category,level,properties,resourceType,httpRequest,correlationId,subscriptionId";
/// Subscriptions read at once (`CONCURRENCY`).
const CONCURRENCY: usize = 8;
/// The most subscriptions a read reads (`AZURE_MAX_SUBSCRIPTIONS`).
const AZURE_MAX_SUBSCRIPTIONS: usize = 50;

const ENDED_STATUSES: [&str; 2] = ["succeeded", "failed"];
const NOISY_OPERATION_SUFFIXES: [&str; 3] = ["/read", "/listkeys/action", "/validate/action"];

/// Who caused a resource's health to change (`AZURE_RESOURCE_HEALTH_CAUSE_SENTENCES`).
const PLATFORM_CAUSE: &str = "Azure caused it.";
const USER_CAUSE: &str = "Someone with access caused it.";

fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| ou_model_hooks::js::trim(text).to_string())
        .unwrap_or_default()
}

/// `valueOf`: a `{ value }` field's value, or the field itself.
fn value_of(field: Option<&Value>) -> String {
    match field {
        Some(Value::Object(field)) => read_text(field.get("value")),
        other => read_text(other),
    }
}

/// `localizedOf`: a `{ localizedValue, value }` field in words.
fn localized_of(field: Option<&Value>) -> String {
    match field {
        Some(Value::Object(field)) => Some(read_text(field.get("localizedValue")))
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| read_text(field.get("value"))),
        other => read_text(other),
    }
}

fn property_of(event: &Value, key: &str) -> String {
    read_text(
        event
            .get("properties")
            .and_then(|properties| properties.get(key)),
    )
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// `asOneSentence`: the text without its closing dots and spaces, ended as a sentence.
fn as_one_sentence(text: &str) -> String {
    let sentence = ou_model_hooks::js::trim(text.trim_end_matches(['.', ' ']));
    if sentence.is_empty() {
        return String::new();
    }
    if sentence.ends_with(['.', '!', '?']) {
        sentence.to_string()
    } else {
        format!("{sentence}.")
    }
}

/// One Activity Log event as a change (`readAzureActivityEvent`); none for a read, an event
/// that has not ended, or another category.
pub fn read_azure_activity_event(event: &Value, subscription_id: &str) -> Option<CloudChange> {
    let event_id = read_text(event.get("eventDataId"));
    let time = parse_time(&read_text(event.get("eventTimestamp")))?;
    if event_id.is_empty() {
        return None;
    }
    let category = value_of(event.get("category")).to_lowercase();
    let resource_id = read_text(event.get("resourceId"));
    let base = |kind: ChangeKind, operation: String, actor: String, failed: bool| CloudChange {
        kind,
        provider: "azure".to_string(),
        account_id: subscription_id.to_string(),
        region: String::new(),
        time,
        event_id: event_id.clone(),
        operation,
        actor,
        actor_identity: None,
        actor_session: None,
        grants_access: None,
        changes_posture: None,
        removes_protection: None,
        resources: if resource_id.is_empty() {
            Vec::new()
        } else {
            vec![TouchedResource {
                id: resource_id.clone(),
                resource_type: None,
            }]
        },
        failed,
        title: None,
        description: None,
    };
    match category.as_str() {
        "administrative" => {
            let status = value_of(event.get("status")).to_lowercase();
            let operation = value_of(event.get("operationName"));
            let lowered = operation.to_lowercase();
            if operation.is_empty()
                || !ENDED_STATUSES.contains(&status.as_str())
                || NOISY_OPERATION_SUFFIXES
                    .iter()
                    .any(|suffix| lowered.ends_with(suffix))
            {
                return None;
            }
            Some(base(
                ChangeKind::Change,
                operation,
                read_text(event.get("caller")),
                status == "failed",
            ))
        }
        "servicehealth" => {
            let title = [
                property_of(event, "title"),
                property_of(event, "defaultLanguageTitle"),
                localized_of(event.get("operationName")),
            ]
            .into_iter()
            .find(|title| !title.is_empty())
            .unwrap_or_default();
            let incident_type = property_of(event, "incidentType");
            let stage = property_of(event, "stage");
            let tracking_id = property_of(event, "trackingId");
            let mut change = base(
                ChangeKind::Health,
                if incident_type.is_empty() {
                    "ServiceHealth".to_string()
                } else {
                    format!("ServiceHealth {incident_type}")
                },
                String::new(),
                false,
            );
            change.resources = Vec::new();
            change.title = Some(format!(
                "Azure Service Health: {}{}",
                if title.is_empty() {
                    "an event"
                } else {
                    title.as_str()
                },
                if stage.is_empty() {
                    String::new()
                } else {
                    format!(" ({stage})")
                }
            ));
            let parts: Vec<String> = [
                if incident_type.is_empty() {
                    "Published by Azure".to_string()
                } else {
                    format!("{incident_type} published by Azure")
                },
                if tracking_id.is_empty() {
                    String::new()
                } else {
                    format!("tracking id {tracking_id}")
                },
                if stage.is_empty() {
                    String::new()
                } else {
                    format!("stage {stage}")
                },
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
            change.description = Some(format!("{}.", parts.join(", ")));
            Some(change)
        }
        "resourcehealth" => {
            let current = property_of(event, "currentHealthStatus");
            let previous = property_of(event, "previousHealthStatus");
            let cause = property_of(event, "cause");
            let title = property_of(event, "title");
            let parts: Vec<String> = [
                as_one_sentence(&title),
                match cause.as_str() {
                    "PlatformInitiated" => PLATFORM_CAUSE.to_string(),
                    "UserInitiated" => USER_CAUSE.to_string(),
                    _ => String::new(),
                },
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
            let mut change = base(
                ChangeKind::Health,
                format!(
                    "ResourceHealth {}",
                    if current.is_empty() {
                        "changed"
                    } else {
                        current.as_str()
                    }
                ),
                String::new(),
                false,
            );
            change.title = Some(format!(
                "Azure Resource Health: {}",
                if current.is_empty() {
                    if title.is_empty() {
                        "changed".to_string()
                    } else {
                        title.clone()
                    }
                } else if previous.is_empty() {
                    current.clone()
                } else {
                    format!("{previous} → {current}")
                }
            ));
            change.description = (!parts.is_empty()).then(|| parts.join(" "));
            Some(change)
        }
        _ => None,
    }
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `AzureCloudConnector.readChanges`: each subscription's Activity Log since where the last read
/// stopped, eight at a time. A refused credential fails the read; a subscription the app may not
/// read is one warning for them all.
pub async fn read_changes(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
    keep_audit_records: bool,
) -> Result<ChangesResult, CloudError> {
    let audit = keep_audit_records;
    read_activity(clouds, settings, state, now, budget, audit, None)
        .await
        .map_err(explain_expired_secret)
}

/// What changed in the subscriptions that `look_back` names.
pub(super) async fn look_back(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    budget: &ReadBudget,
    look_back: &LookBack,
) -> Result<ChangesResult, CloudError> {
    let (until, look_back) = (look_back.until, Some(look_back));
    read_activity(clouds, settings, state, until, budget, false, look_back)
        .await
        .map_err(explain_expired_secret)
}

async fn read_activity(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
    keep_audit_records: bool,
    look_back: Option<&LookBack>,
) -> Result<ChangesResult, CloudError> {
    let arm = Arm::signed_in(clouds, settings, budget).await?;
    let mut result = ChangesResult {
        complete: true,
        ..ChangesResult::default()
    };
    let known: Vec<String> = state
        .get("accounts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let subscription_ids: Vec<String> = if known.is_empty() {
        arm.subscriptions(settings).await?
    } else {
        known
    };
    let is_read = |id: &String| look_back.is_none_or(|look_back| look_back.place(id).is_some());
    let subscription_ids: Vec<String> = subscription_ids
        .into_iter()
        .filter(is_read)
        .take(AZURE_MAX_SUBSCRIPTIONS)
        .collect();
    let since = look_back.map(|look_back| look_back.since);
    let end = iso(now);
    let starts: Vec<String> = subscription_ids
        .iter()
        .map(|id| iso(window_start(state, &change_place(id, ""), now, since)))
        .collect();
    let outcomes: Vec<Result<(Vec<Value>, bool), CloudError>> = stream::iter(
        subscription_ids
            .iter()
            .zip(starts.iter())
            .map(|(id, start)| arm.list_activity_log(id, start, &end))
            .collect::<Vec<_>>(),
    )
    .buffered(CONCURRENCY)
    .collect()
    .await;
    let mut refused = false;
    let mut busy: Vec<&str> = Vec::new();
    for (subscription_id, outcome) in subscription_ids.iter().zip(outcomes) {
        match outcome {
            Ok((events, complete)) => {
                if keep_audit_records {
                    result
                        .audit_records
                        .extend(events.iter().map(|event| CloudAuditRecord {
                            account_id: subscription_id.clone(),
                            record: event.clone(),
                        }));
                }
                let changes: Vec<CloudChange> = events
                    .iter()
                    .filter_map(|event| read_azure_activity_event(event, subscription_id))
                    .collect();
                result.changes.extend(keep_new_changes(
                    state,
                    &change_place(subscription_id, ""),
                    changes,
                    now,
                    complete,
                    look_back.is_some(),
                    LogOrder::NewestFirst,
                ));
                if !complete {
                    busy.push(subscription_id);
                }
            }
            Err(error) => {
                result.complete = false;
                if is_budget_spent(&error) {
                    continue;
                }
                match error.kind {
                    FailureKind::Authentication => return Err(error),
                    FailureKind::Permission => refused = true,
                    _ => result.warnings.push(format!(
                        "Could not read what changed in subscription {subscription_id}: {}",
                        error.message
                    )),
                }
            }
        }
    }
    if !busy.is_empty() {
        result.warnings.push(format!(
            "More changed in subscription {} than one read takes: the newest changes are kept, and some older ones were left out.",
            busy.iter().take(5).copied().collect::<Vec<_>>().join(", ")
        ));
    }
    if refused {
        result.warnings.push(
            "The app may not read a subscription's Activity Log. Give it the Monitoring Reader role on it."
                .to_string(),
        );
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::super::changes::json::or_null;
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_activity_log_event_becomes_the_change_node_made_of_it() -> TestResult {
        let node: Value = serde_json::from_str(super::super::changes::tests_fixture())?;
        let activities = node["activities"].as_array().ok_or("no activities")?;
        assert_eq!(activities.len(), 12);
        for case in activities {
            let read = read_azure_activity_event(&case[0], "s");
            assert_eq!(or_null(read), case[1], "{}", case[0]);
        }
        Ok(())
    }
}

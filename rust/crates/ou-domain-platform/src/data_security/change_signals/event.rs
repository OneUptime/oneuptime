//! One change to a sensitive store, as the security event it is stored as: the cloud's API call,
//! by whom, on which store, how sensitive that is, and the safeguard it took off when it took one
//! (`buildDataStoreChangeEvent`, and the words of `Types/SecurityEvent/DataSecuritySignal.ts`,
//! which the rule library's Data Security rules read). Pure.

use crate::data_security::exposure::changes::{attribute, PostureChange, StoreForChange};
use crate::data_security::kinds::data_store_entity_value;
use crate::data_security::posture::{Fact, Posture};
use crate::data_security::risk::Sensitivity;
use crate::security_case_context::{cut_text, iso};
use chrono::{DateTime, Utc};
use ou_domain_core::cloud_reads::oneuptime_aws_sessions::{
    ONEUPTIME_ACTOR_ATTRIBUTE, ONEUPTIME_ACTOR_VALUE,
};
use ou_security::log_parsers::format::SECURITY_LOG_SOURCE_ATTRIBUTE;
use ou_security::log_parsers::helpers::build_observables;
use ou_security::log_parsers::ocsf::{ocsf_category_for_class_uid, ocsf_class_name, OcsfSeverity};
use ou_security::normalized_event::{NormalizedEvent, StoredTimeRange};
use ou_security::telemetry_signals::{
    SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE, SECURITY_TELEMETRY_VENDOR_NAME,
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// The product of Data Security's events; their vendor is OneUptime.
pub(super) const PRODUCT_NAME: &str = "Data Security";
/// What `oneuptime.signal` says of a change to a sensitive store.
const STORE_CHANGE_SIGNAL: &str = "data-security.store-change";
/// What `oneuptime.source` says of every event of Data Security.
const SIGNAL_SOURCE: &str = "data-security";
/// OCSF API Activity: a call to the cloud's API, as the activity log records it.
const API_ACTIVITY_CLASS_UID: i32 = 6003;

/// What an event says of the store, beside the change's own attributes
/// (`DATA_STORE_SIGNAL_ATTRIBUTES`).
mod signal_attribute {
    /// "data-store:" and the store's key: what rules group on.
    pub(super) const ENTITY: &str = "oneuptime.data_store.entity";
    /// Its id.
    pub(super) const ID: &str = "oneuptime.data_store.id";
    /// Its name.
    pub(super) const NAME: &str = "oneuptime.data_store.name";
    /// Its kind.
    pub(super) const KIND: &str = "oneuptime.data_store.kind";
    /// How sensitive it is.
    pub(super) const SENSITIVITY: &str = "oneuptime.data_store.sensitivity";
    /// How exposed it was when it was last read.
    pub(super) const EXPOSURE: &str = "oneuptime.data_store.exposure";
    /// The safeguard the change took off.
    pub(super) const PROTECTION_REMOVED: &str = "oneuptime.data_store.protection_removed";
    /// When the change happened, as the activity log says.
    pub(super) const CHANGED_AT: &str = "oneuptime.change.time";
    /// The response of Data Security that made OneUptime's own change.
    pub(super) const RESPONSE_ACTION: &str = "oneuptime.data_store.response_action";
    /// Its line on the store's timeline.
    pub(super) const RESPONSE_FEED_ITEM_ID: &str = "oneuptime.data_store.response_feed_item_id";
}

/// The most characters an event keeps of its message, of an id or an entity, of a name, and of a
/// provider or a Region.
const MESSAGE: usize = 1000;
const TEXT: usize = 2000;
const NAME: usize = 300;
const PLACE: usize = 100;

/// What opens a bucket: its policy, its ACL, its public access block, as CloudTrail names them
/// (`DATA_STORE_PUBLIC_ACCESS_OPERATIONS`).
const PUBLIC_ACCESS_OPERATIONS: [&str; 3] = [
    "s3:PutBucketPolicy",
    "s3:PutBucketAcl",
    "s3:DeleteBucketPublicAccessBlock",
];
/// What hands a copy of a database to another account (`DATA_STORE_SNAPSHOT_SHARING_OPERATIONS`).
const SNAPSHOT_SHARING_OPERATIONS: [&str; 3] = [
    "rds:ModifyDBSnapshotAttribute",
    "rds:ModifyDBClusterSnapshotAttribute",
    "rds:CopyDBSnapshot",
];
/// What writes a database out, whole, to a bucket (`DATA_STORE_EXPORT_OPERATIONS`).
const EXPORT_OPERATIONS: [&str; 1] = ["rds:StartExportTask"];

/// A safeguard a change can take off a store (`DataStoreProtection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Protection {
    Encryption,
    Versioning,
    AccessLogging,
}

impl Protection {
    /// The one an operation can take off (`DATA_STORE_PROTECTION_OPERATIONS`).
    fn of_operation(operation: &str) -> Option<Self> {
        match operation {
            "s3:DeleteBucketEncryption" => Some(Self::Encryption),
            "s3:PutBucketVersioning" => Some(Self::Versioning),
            "s3:PutBucketLogging" => Some(Self::AccessLogging),
            _ => None,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Encryption => "encryption",
            Self::Versioning => "versioning",
            Self::AccessLogging => "access-logging",
        }
    }
}

/// A store of the project, as a change is matched to it and written about.
#[derive(Debug, Clone, Default)]
pub(super) struct SignalStore {
    /// Where it is.
    pub(super) place: StoreForChange,
    /// Its name.
    pub(super) name: String,
    /// The key its entity is named by.
    pub(super) store_key: String,
    /// How sensitive it is: a person's word, else the scans'.
    pub(super) sensitivity: Sensitivity,
    /// How exposed it is.
    pub(super) exposure: String,
    /// The Region it is in.
    pub(super) region: String,
    /// Its configuration, as far as a change is judged by it.
    pub(super) posture: Posture,
    /// When that was read, unless the configuration says.
    pub(super) configuration_read_at: Option<DateTime<Utc>>,
    /// The cloud connection that reads it.
    pub(super) cloud_connection_id: Option<Uuid>,
}

/// The response on a store's timeline that made a change OneUptime made itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResponseLink {
    /// The action.
    pub(super) action: &'static str,
    /// Its line on the timeline.
    pub(super) feed_item_id: Uuid,
}

/// Whether a change only took accounts off who may restore a snapshot, as Data Security's own
/// Revoke sharing does, and so shared nothing (`isOnlyRemovingSnapshotAccess`).
pub(super) fn is_only_removing_snapshot_access(change: &PostureChange) -> bool {
    change.grants_access == Some(false)
        && SNAPSHOT_SHARING_OPERATIONS.contains(&change.operation.as_str())
}

/// The safeguard a change took off the store, if it took one (`getRemovedProtection`).
///
/// Removing a bucket's encryption always does. One call turns versioning or access logging on
/// and off: the activity log says which way. A change recorded without that is judged by the
/// store's configuration, a switch such a call can only have moved one way: read after the change
/// it says where the change left it, read before it where from. A call that failed took nothing.
fn removed_protection(change: &PostureChange, store: &SignalStore) -> Option<Protection> {
    let protection = Protection::of_operation(&change.operation).filter(|_| !change.failed)?;
    let fact = match protection {
        Protection::Encryption => return Some(protection),
        Protection::Versioning => "versioning",
        Protection::AccessLogging => "accessLogging",
    };
    let is_removed = match (change.removes_protection, store.posture.fact(fact)) {
        (Some(is_removed), _) => is_removed,
        (None, Fact::Is(is_on)) => {
            let read_at = store
                .posture
                .text("readAt")
                .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
                .map(|at| at.with_timezone(&Utc))
                .or(store.configuration_read_at);
            let is_read_after = read_at.is_some_and(|at| at.timestamp_millis() > change.time);
            is_on != is_read_after
        }
        (None, _) => false,
    };
    is_removed.then_some(protection)
}

/// The MITRE ATT&CK tactic and technique a change stands for (`getDataStoreChangeAttack`): opening
/// a bucket is Data from Cloud Storage, handing out a copy Transfer Data to Cloud Account; taking
/// encryption off Weaken Encryption, versioning Inhibit System Recovery, access logging Disable or
/// Modify Tools.
fn attack_of(operation: &str, removed: Option<Protection>) -> Option<(&'static str, &'static str)> {
    if PUBLIC_ACCESS_OPERATIONS.contains(&operation) {
        return Some(("TA0009", "T1530"));
    }
    if SNAPSHOT_SHARING_OPERATIONS.contains(&operation) || EXPORT_OPERATIONS.contains(&operation) {
        return Some(("TA0010", "T1537"));
    }
    Some(match removed? {
        Protection::Encryption => ("TA0112", "T1600"),
        Protection::Versioning => ("TA0040", "T1490"),
        Protection::AccessLogging => ("TA0112", "T1685"),
    })
}

/// What the call did, as OCSF API Activity names it (`activityOf`).
fn activity_of(operation: &str) -> &'static str {
    let verb = operation
        .split_once(':')
        .map_or(operation, |(_, name)| name);
    if verb.starts_with("Create") || verb.starts_with("Copy") {
        "Create"
    } else if verb.starts_with("Delete") {
        "Delete"
    } else {
        "Update"
    }
}

/// When a change happened.
fn time_of(change: &PostureChange) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(change.time).unwrap_or_default()
}

/// The change's identity: the cloud's own id of it, or what it was when it has none
/// (`getDataStoreChangeEventUid`).
fn event_uid(change: &PostureChange) -> String {
    let of_account = format!("{}|{}", change.provider, change.account_id);
    let identity = if change.event_id.is_empty() {
        format!(
            "{of_account}|{}|{}|{}|{}",
            iso(time_of(change)),
            change.operation,
            change.provider_resource_id,
            change.actor
        )
    } else {
        format!("{of_account}|{}", change.event_id)
    };
    let digest = Sha256::digest(identity.to_lowercase().as_bytes());
    format!("data-store-change:{}", hex::encode(digest))
}

/// The event's one line: who ran what on which store.
fn message_of(
    change: &PostureChange,
    store: &SignalStore,
    store_name: &str,
    removed: Option<Protection>,
    response: Option<&ResponseLink>,
) -> String {
    let own = match (change.made_by_one_uptime, response) {
        (false, _) => String::new(),
        (true, None) => "OneUptime's own change: ".to_string(),
        (true, Some(response)) => format!(
            "OneUptime's own change ({}, on the store's timeline): ",
            response.action
        ),
    };
    let actor = match cut_text(&change.actor, NAME) {
        actor if actor.is_empty() => "Someone".to_string(),
        actor => actor,
    };
    let ran = if change.failed { "tried to run" } else { "ran" };
    let kind = match store.place.kind.as_str() {
        "" => String::new(),
        kind => format!("{kind} "),
    };
    let taken = removed.map_or_else(String::new, |protection| {
        format!(
            ", and took its {} off",
            protection.as_str().replace('-', " ")
        )
    });
    let message = format!(
        "{own}{actor} {ran} {} on {store_name}, {kind}holding {} data{taken}.",
        change.operation,
        store.sensitivity.as_str()
    );
    cut_text(&message, MESSAGE)
}

/// The event `change` of `store` is stored as, stamped `now`: a rule reads events by their time,
/// two minutes behind the clock, and would have passed a change that arrived later than that.
pub(super) fn store_change_event(
    change: &PostureChange,
    store: &SignalStore,
    response: Option<&ResponseLink>,
    now: DateTime<Utc>,
) -> NormalizedEvent {
    let response = response.filter(|_| change.made_by_one_uptime);
    let removed = removed_protection(change, store);
    let attack = attack_of(&change.operation, removed);
    let changed_at = time_of(change);
    let (category_uid, category_name) = ocsf_category_for_class_uid(API_ACTIVITY_CLASS_UID);
    let entity = cut_text(&data_store_entity_value(&store.store_key), TEXT);
    let store_name = [&store.name, &store.store_key]
        .into_iter()
        .map(|name| cut_text(name, NAME))
        .find(|name| !name.is_empty())
        .unwrap_or_default();
    let store_provider_id = store
        .place
        .provider_resource_id
        .as_deref()
        .unwrap_or_default();
    let severity = if store.sensitivity == Sensitivity::Restricted {
        OcsfSeverity::High
    } else {
        OcsfSeverity::Medium
    };
    let actor = cut_text(&change.actor, NAME);
    let region = if change.region.is_empty() {
        &store.region
    } else {
        &change.region
    };

    let changed_at_words = iso(changed_at);
    let status = if change.failed { "failed" } else { "succeeded" };
    let own_actor = if change.made_by_one_uptime {
        ONEUPTIME_ACTOR_VALUE
    } else {
        ""
    };
    let response_action = response.map_or("", |response| response.action);
    let response_line = response.map_or_else(String::new, |line| line.feed_item_id.to_string());
    let said: [(&str, &str, usize); 21] = [
        (SECURITY_LOG_SOURCE_ATTRIBUTE, SIGNAL_SOURCE, NAME),
        (
            SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE,
            STORE_CHANGE_SIGNAL,
            NAME,
        ),
        (signal_attribute::ENTITY, &entity, TEXT),
        (signal_attribute::ID, &store.place.id, NAME),
        (signal_attribute::NAME, &store_name, NAME),
        (signal_attribute::KIND, &store.place.kind, NAME),
        (
            signal_attribute::SENSITIVITY,
            store.sensitivity.as_str(),
            NAME,
        ),
        (signal_attribute::EXPOSURE, &store.exposure, NAME),
        (
            signal_attribute::PROTECTION_REMOVED,
            removed.map_or("", Protection::as_str),
            NAME,
        ),
        (signal_attribute::CHANGED_AT, &changed_at_words, NAME),
        (attribute::CLOUD_OPERATION, &change.operation, NAME),
        (attribute::STATUS, status, NAME),
        (attribute::CLOUD_ACTOR, &actor, NAME),
        (attribute::CLOUD_PROVIDER, &change.provider, PLACE),
        (attribute::CLOUD_ACCOUNT_ID, &change.account_id, NAME),
        (attribute::CLOUD_REGION, region, PLACE),
        (
            attribute::CLOUD_RESOURCE_ID,
            &change.provider_resource_id,
            TEXT,
        ),
        (attribute::CLOUD_EVENT_ID, &change.event_id, NAME),
        (ONEUPTIME_ACTOR_ATTRIBUTE, own_actor, NAME),
        (signal_attribute::RESPONSE_ACTION, response_action, NAME),
        (
            signal_attribute::RESPONSE_FEED_ITEM_ID,
            &response_line,
            NAME,
        ),
    ];
    // Nothing said is no attribute.
    let attributes: Map<String, Value> = said
        .into_iter()
        .map(|(key, value, limit)| (key.to_string(), cut_text(value, limit)))
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| (key, Value::String(value)))
        .collect();
    let target_resource = [
        store_provider_id,
        change.provider_resource_id.as_str(),
        store_name.as_str(),
    ]
    .into_iter()
    .map(|id| cut_text(id, TEXT))
    .find(|id| !id.is_empty())
    .unwrap_or_default();

    NormalizedEvent {
        time: now,
        // A run that wrote this change before stamped it with when it did.
        stored_time_range: StoredTimeRange::Between {
            start_time: changed_at,
            end_time: now,
        },
        event_uid: event_uid(change),
        category_uid,
        category_name: category_name.to_string(),
        class_uid: API_ACTIVITY_CLASS_UID,
        class_name: ocsf_class_name(API_ACTIVITY_CLASS_UID)
            .unwrap_or_default()
            .to_string(),
        activity_name: activity_of(&change.operation).to_string(),
        severity_id: severity.id(),
        severity_name: severity.as_str().to_string(),
        status_name: if change.failed { "Failure" } else { "Success" }.to_string(),
        message: message_of(change, store, &store_name, removed, response),
        vendor_name: SECURITY_TELEMETRY_VENDOR_NAME.to_string(),
        product_name: PRODUCT_NAME.to_string(),
        mitre_tactics: attack
            .map(|(tactic, _)| tactic.to_string())
            .into_iter()
            .collect(),
        mitre_techniques: attack
            .map(|(_, technique)| technique.to_string())
            .into_iter()
            .collect(),
        principal_user: actor.clone(),
        target_resource,
        observables: build_observables(&[
            actor,
            entity,
            cut_text(&change.provider_resource_id, TEXT),
        ]),
        attributes,
        ..NormalizedEvent::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::cloud::runner::POSTURE_CHANGING_OPERATIONS;
    use crate::security_event_rows::{build_security_event_row, TelemetryServiceMetadata};
    use crate::security_rule_library::all_library_rules;
    use crate::security_signals::entities::{entities_from_observables, ENTITY_DATA_STORE};
    use ou_security::sigma::screen::{screen_row, ScreenVerdict};
    use ou_security::sigma::{parse_rule, SigmaRule};
    use serde_json::json;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    const ACCOUNT: &str = "111122223333";
    const BEFORE: &str = "2026-10-27T11:39:00.000Z";
    const CHANGED_AT: &str = "2026-10-27T11:40:00.000Z";
    const AFTER: &str = "2026-10-27T11:41:00.000Z";
    const NOW: &str = "2026-10-27T12:00:00.000Z";
    const STORE_KEY: &str = "cloud:aws:AWS S3 Bucket:arn:aws:s3:::cards";

    fn at(text: &str) -> TestResult<DateTime<Utc>> {
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    fn change(operation: &str) -> TestResult<PostureChange> {
        Ok(PostureChange {
            time: at(CHANGED_AT)?.timestamp_millis(),
            operation: operation.to_string(),
            actor: "alice".to_string(),
            provider: "aws".to_string(),
            account_id: ACCOUNT.to_string(),
            region: "us-east-1".to_string(),
            provider_resource_id: "cards".to_string(),
            event_id: "8b7e0f52-1111-4a5b-9c3d-0e6f1a2b3c4d".to_string(),
            ..PostureChange::default()
        })
    }

    fn store(posture: &Value) -> SignalStore {
        SignalStore {
            place: StoreForChange {
                id: "55555555-5555-4555-8555-555555555555".to_string(),
                kind: "AWS S3 Bucket".to_string(),
                provider_resource_id: Some("arn:aws:s3:::cards".to_string()),
                cloud_account_number: Some(ACCOUNT.to_string()),
                ..StoreForChange::default()
            },
            name: "cards".to_string(),
            store_key: STORE_KEY.to_string(),
            sensitivity: Sensitivity::Restricted,
            exposure: "Private".to_string(),
            region: "us-east-1".to_string(),
            posture: Posture::of(Some(posture)),
            ..SignalStore::default()
        }
    }

    #[test]
    fn removing_a_bucket_s_encryption_takes_it_off_unless_the_call_failed() -> TestResult {
        let removal = change("s3:DeleteBucketEncryption")?;
        assert_eq!(
            removed_protection(&removal, &store(&json!({}))),
            Some(Protection::Encryption)
        );
        let refused = PostureChange {
            failed: true,
            ..removal
        };
        assert_eq!(removed_protection(&refused, &store(&json!({}))), None);
        // A call that takes nothing off, whatever the bucket lacks.
        let unversioned = store(&json!({ "readAt": AFTER, "versioning": false }));
        assert_eq!(
            removed_protection(&change("s3:PutBucketPolicy")?, &unversioned),
            None
        );
        Ok(())
    }

    /// One call turns versioning or access logging on and off.
    #[test]
    fn a_switch_went_the_way_the_log_says_or_else_the_configuration() -> TestResult {
        let removed = |operation: &str, said: Option<bool>, posture: &Value| -> TestResult<_> {
            let change = PostureChange {
                removes_protection: said,
                ..change(operation)?
            };
            Ok(removed_protection(&change, &store(posture)))
        };
        let (versioning, logging) = ("s3:PutBucketVersioning", "s3:PutBucketLogging");
        let (was_on, was_off) = (
            json!({ "readAt": BEFORE, "versioning": true, "accessLogging": true }),
            json!({ "readAt": BEFORE, "versioning": false, "accessLogging": false }),
        );
        assert_eq!(
            removed(versioning, Some(true), &json!({}))?,
            Some(Protection::Versioning)
        );
        assert_eq!(
            removed(logging, Some(true), &was_off)?,
            Some(Protection::AccessLogging)
        );
        // Versioning that was on already, and is turned on again: the configuration alone would
        // say that it was turned off.
        assert_eq!(removed(versioning, Some(false), &was_on)?, None);
        assert_eq!(removed(logging, Some(false), &was_on)?, None);

        // The log says nothing: read before the change the configuration says where the switch
        // was, read after it where it is.
        let (is_on, is_off) = (
            json!({ "readAt": AFTER, "versioning": true, "accessLogging": true }),
            json!({ "readAt": AFTER, "versioning": false, "accessLogging": false }),
        );
        for (posture, is_removed) in [
            (&was_on, true),
            (&was_off, false),
            (&is_on, false),
            (&is_off, true),
        ] {
            assert_eq!(
                removed(versioning, None, posture)?,
                is_removed.then_some(Protection::Versioning),
                "{posture}"
            );
            assert_eq!(
                removed(logging, None, posture)?,
                is_removed.then_some(Protection::AccessLogging),
                "{posture}"
            );
        }
        // One that could not be read says nothing, nor does one that was never read.
        for posture in [json!({ "readAt": AFTER, "versioning": null }), json!({})] {
            assert_eq!(removed(versioning, None, &posture)?, None, "{posture}");
        }
        // When the configuration was read is the store's to say, where the configuration does not.
        let read_later = SignalStore {
            configuration_read_at: Some(at(AFTER)?),
            ..store(&json!({ "versioning": false }))
        };
        assert_eq!(
            removed_protection(&change(versioning)?, &read_later),
            Some(Protection::Versioning)
        );
        Ok(())
    }

    #[test]
    fn a_change_is_told_as_the_call_of_the_cloud_s_api_on_the_store() -> TestResult {
        let (now, changed_at) = (at(NOW)?, at(CHANGED_AT)?);
        let event = store_change_event(
            &change("s3:PutBucketPolicy")?,
            &store(&json!({})),
            None,
            now,
        );
        assert_eq!(
            event.message,
            "alice ran s3:PutBucketPolicy on cards, AWS S3 Bucket holding Restricted data."
        );
        assert_eq!(
            [
                event.category_name.as_str(),
                &event.class_name,
                &event.activity_name,
                &event.severity_name,
                &event.status_name,
                &event.vendor_name,
                &event.product_name,
                &event.principal_user,
                &event.target_resource,
            ],
            [
                "Application Activity",
                "API Activity",
                "Update",
                "High",
                "Success",
                "OneUptime",
                "Data Security",
                "alice",
                "arn:aws:s3:::cards",
            ]
        );
        assert_eq!(event.class_uid, 6003);
        assert_eq!(event.mitre_tactics, ["TA0009"]);
        assert_eq!(event.mitre_techniques, ["T1530"]);
        // A rule reads events by their time: this one's is when it was written, and a copy that an
        // earlier run wrote has any time since the change.
        assert_eq!(event.time, now);
        assert_eq!(
            event.stored_time_range,
            StoredTimeRange::Between {
                start_time: changed_at,
                end_time: now,
            }
        );
        assert_eq!(
            Value::Object(event.attributes),
            json!({
                "oneuptime.source": "data-security",
                "oneuptime.signal": "data-security.store-change",
                "oneuptime.data_store.entity": format!("data-store:{STORE_KEY}"),
                "oneuptime.data_store.id": "55555555-5555-4555-8555-555555555555",
                "oneuptime.data_store.name": "cards",
                "oneuptime.data_store.kind": "AWS S3 Bucket",
                "oneuptime.data_store.sensitivity": "Restricted",
                "oneuptime.data_store.exposure": "Private",
                "oneuptime.change.time": CHANGED_AT,
                "oneuptime.change.status": "succeeded",
                "oneuptime.cloud.operation": "s3:PutBucketPolicy",
                "oneuptime.cloud.actor": "alice",
                "oneuptime.cloud.event_id": "8b7e0f52-1111-4a5b-9c3d-0e6f1a2b3c4d",
                "cloud.provider": "aws",
                "cloud.account.id": ACCOUNT,
                "cloud.region": "us-east-1",
                "cloud.resource_id": "cards",
            })
        );
        assert!(entities_from_observables(&event.observables)
            .iter()
            .any(|entity| entity.entity_type == ENTITY_DATA_STORE
                && entity.value == format!("data-store:{STORE_KEY}")));
        Ok(())
    }

    #[test]
    fn a_refused_call_says_so_and_a_confidential_store_s_change_is_less_severe() -> TestResult {
        let refused = PostureChange {
            failed: true,
            actor: String::new(),
            ..change("s3:PutBucketPolicy")?
        };
        let orders = SignalStore {
            name: "orders".to_string(),
            sensitivity: Sensitivity::Confidential,
            ..store(&json!({}))
        };
        let event = store_change_event(&refused, &orders, None, at(NOW)?);
        assert_eq!(event.severity_name, "Medium");
        assert_eq!(event.status_name, "Failure");
        assert_eq!(event.attributes["oneuptime.change.status"], "failed");
        assert_eq!(
            event.message,
            "Someone tried to run s3:PutBucketPolicy on orders, AWS S3 Bucket holding Confidential data."
        );
        Ok(())
    }

    #[test]
    fn a_protection_that_was_taken_off_is_named() -> TestResult {
        let turned_off = PostureChange {
            removes_protection: Some(true),
            ..change("s3:PutBucketLogging")?
        };
        let event = store_change_event(&turned_off, &store(&json!({})), None, at(NOW)?);
        assert_eq!(
            event.attributes["oneuptime.data_store.protection_removed"],
            "access-logging"
        );
        assert_eq!(
            event.message,
            "alice ran s3:PutBucketLogging on cards, AWS S3 Bucket holding Restricted data, and took its access logging off."
        );
        Ok(())
    }

    /// The ids are Node's own (`getDataStoreChangeEventUid`), worked out apart from this code.
    #[test]
    fn a_change_is_known_by_the_log_s_id_of_it_or_else_by_what_it_was() -> TestResult {
        let told = change("s3:PutBucketPolicy")?;
        assert_eq!(
            event_uid(&told),
            "data-store-change:951547dfc81972f9ca11d26c49bed56d945405cd572b3ba3572eb0b9b7200306"
        );
        let by_another = PostureChange {
            actor: "bob".to_string(),
            ..told.clone()
        };
        assert_eq!(event_uid(&by_another), event_uid(&told));

        let without_id = PostureChange {
            event_id: String::new(),
            ..told
        };
        assert_eq!(
            event_uid(&without_id),
            "data-store-change:a614cd73938fd01daa37b9e1df5d044bc0df5c8bf8001e9d5042061b472ea18a"
        );
        let by_another = PostureChange {
            actor: "bob".to_string(),
            ..without_id.clone()
        };
        assert_ne!(event_uid(&by_another), event_uid(&without_id));
        Ok(())
    }

    #[test]
    fn a_change_oneuptime_made_itself_says_so_and_names_its_response() -> TestResult {
        let own = PostureChange {
            made_by_one_uptime: true,
            actor: "OneUptime-session".to_string(),
            ..change("s3:PutBucketPublicAccessBlock")?
        };
        let response = ResponseLink {
            action: "Block public access",
            feed_item_id: Uuid::from_u128(7),
        };
        let (cards, now) = (store(&json!({})), at(NOW)?);
        let event = store_change_event(&own, &cards, Some(&response), now);
        assert_eq!(
            event.message,
            "OneUptime's own change (Block public access, on the store's timeline): OneUptime-session ran s3:PutBucketPublicAccessBlock on cards, AWS S3 Bucket holding Restricted data."
        );
        assert_eq!(event.attributes["oneuptime.actor"], "oneuptime");
        assert_eq!(
            event.attributes["oneuptime.data_store.response_action"],
            "Block public access"
        );
        assert_eq!(
            event.attributes["oneuptime.data_store.response_feed_item_id"],
            "00000000-0000-0000-0000-000000000007"
        );

        let event = store_change_event(&own, &cards, None, now);
        assert!(event
            .message
            .starts_with("OneUptime's own change: OneUptime-session ran "));
        assert_eq!(event.attributes["oneuptime.actor"], "oneuptime");

        // A person's change is never said to be a response of OneUptime's.
        let a_person_s = PostureChange {
            made_by_one_uptime: false,
            ..own
        };
        let event = store_change_event(&a_person_s, &cards, Some(&response), now);
        for key in [
            "oneuptime.actor",
            "oneuptime.data_store.response_action",
            "oneuptime.data_store.response_feed_item_id",
        ] {
            assert_eq!(event.attributes.get(key), None, "{key}");
        }
        assert!(event.message.starts_with("OneUptime-session ran "));
        Ok(())
    }

    #[test]
    fn only_a_snapshot_s_change_that_took_accounts_off_alone_shared_nothing() -> TestResult {
        for (operation, grants_access, shared_nothing) in [
            ("rds:ModifyDBSnapshotAttribute", Some(false), true),
            ("rds:ModifyDBClusterSnapshotAttribute", Some(false), true),
            ("rds:ModifyDBSnapshotAttribute", Some(true), false),
            ("rds:ModifyDBSnapshotAttribute", None, false),
            ("s3:PutBucketPolicy", Some(false), false),
        ] {
            let told = PostureChange {
                grants_access,
                ..change(operation)?
            };
            assert_eq!(
                is_only_removing_snapshot_access(&told),
                shared_nothing,
                "{operation} {grants_access:?}"
            );
        }
        Ok(())
    }

    /// The rules of the library that look for a change to a sensitive store and find `event`.
    fn rules_that_find(event: &NormalizedEvent) -> TestResult<Vec<SigmaRule>> {
        let service = TelemetryServiceMetadata {
            service_id: Uuid::nil(),
            entity_type: "OpenTelemetry",
            retention_days: 15,
        };
        let row = build_security_event_row(event, Uuid::nil(), &service, event.time);
        let mut found = Vec::new();
        for entry in all_library_rules() {
            if entry.sigma_rule_yaml.contains(STORE_CHANGE_SIGNAL) {
                let rule = parse_rule(&entry.sigma_rule_yaml)?;
                if screen_row(&rule, &row) == ScreenVerdict::Yes {
                    found.push(rule);
                }
            }
        }
        Ok(found)
    }

    #[test]
    fn each_rule_of_the_library_finds_the_changes_it_is_about_and_no_other() -> TestResult {
        let (cards, now) = (store(&json!({})), at(NOW)?);
        for operation in POSTURE_CHANGING_OPERATIONS {
            let title = match *operation {
                "s3:PutBucketPolicy" | "s3:PutBucketAcl" | "s3:DeleteBucketPublicAccessBlock" => {
                    Some("A sensitive bucket was made public")
                }
                "rds:ModifyDBSnapshotAttribute"
                | "rds:ModifyDBClusterSnapshotAttribute"
                | "rds:CopyDBSnapshot" => Some("A snapshot of a sensitive database was shared"),
                "s3:DeleteBucketEncryption" | "s3:PutBucketVersioning" | "s3:PutBucketLogging" => {
                    Some("Protection was removed from a sensitive store")
                }
                "rds:StartExportTask" => Some("A sensitive database was exported"),
                _ => None,
            };
            let told = PostureChange {
                removes_protection: Some(true),
                ..change(operation)?
            };
            let event = store_change_event(&told, &cards, None, now);
            let rules = rules_that_find(&event)?;
            let titles: Vec<&str> = rules.iter().map(|rule| rule.title.as_str()).collect();
            assert_eq!(titles, title.into_iter().collect::<Vec<_>>(), "{operation}");
            for rule in &rules {
                assert!(
                    !event.mitre_techniques.is_empty()
                        && event
                            .mitre_techniques
                            .iter()
                            .all(|technique| rule.mitre_techniques.contains(technique)),
                    "{operation}: {:?}",
                    event.mitre_techniques
                );
            }
            // What the cloud refused opened nothing.
            let refused = PostureChange {
                failed: true,
                ..told
            };
            let event = store_change_event(&refused, &cards, None, now);
            assert!(rules_that_find(&event)?.is_empty(), "{operation}");
        }
        for operation in ["s3:PutBucketVersioning", "s3:PutBucketLogging"] {
            let turned_on = PostureChange {
                removes_protection: Some(false),
                ..change(operation)?
            };
            let event = store_change_event(&turned_on, &cards, None, now);
            assert!(rules_that_find(&event)?.is_empty(), "{operation}");
        }
        Ok(())
    }
}

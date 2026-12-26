//! What moved who can reach a store, as the exposure's window reads it: the cloud's changes, by
//! the store they changed, and Data Security's own responses on the store's timeline
//! (`readPostureChange` and `DataStoreChangeMatcher` of Node's
//! `Server/Utils/DataSecurity/DataSecurityChangeSignals.ts`, the matching of
//! `Types/Cloud/CloudResourceIndex.ts`, and `readResponseActionOfStoreFeed` of
//! `Server/Utils/DataSecurity/DataSecurityResponseFeed.ts`, at `9d77202ce4e`). Pure.

use super::snapshots::{is_about_a_snapshot, is_rds_store, SnapshotIndex};
use super::window::{exposure_change_direction, StoreChange};
use crate::data_security::posture::{Posture, SNAPSHOT_IDS_FACT};
use ou_database_agent::js::js_trim;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// The change event attributes a change is read from (`ChangeEventAttribute`).
pub mod attribute {
    /// Where the change came from.
    pub const SOURCE: &str = "oneuptime.change.source";
    /// Whether it succeeded.
    pub const STATUS: &str = "oneuptime.change.status";
    /// The kind of OneUptime resource it changed.
    pub const RESOURCE_TYPE: &str = "oneuptime.resource.type";
    /// That resource's id.
    pub const RESOURCE_ID: &str = "oneuptime.resource.id";
    /// The cloud.
    pub const CLOUD_PROVIDER: &str = "cloud.provider";
    /// Its account.
    pub const CLOUD_ACCOUNT_ID: &str = "cloud.account.id";
    /// Its region.
    pub const CLOUD_REGION: &str = "cloud.region";
    /// What it changed, as the cloud names it.
    pub const CLOUD_RESOURCE_ID: &str = "cloud.resource_id";
    /// Everything it names, one a line.
    pub const CLOUD_RESOURCE_IDS: &str = "oneuptime.cloud.resource_ids";
    /// The operation, as the cloud's log names it.
    pub const CLOUD_OPERATION: &str = "oneuptime.cloud.operation";
    /// Who made it.
    pub const CLOUD_ACTOR: &str = "oneuptime.cloud.actor";
    /// The log's id for it.
    pub const CLOUD_EVENT_ID: &str = "oneuptime.cloud.event_id";
    /// For a change of who may restore a snapshot: whether it named accounts to add.
    pub const CLOUD_GRANTS_ACCESS: &str = "oneuptime.cloud.grants_access";
    /// For a change of a table: whether it changed how the table is protected.
    pub const CLOUD_CHANGES_POSTURE: &str = "oneuptime.cloud.changes_posture";
    /// For a change of a bucket's versioning or access logging: whether it turned it off.
    pub const CLOUD_REMOVES_PROTECTION: &str = "oneuptime.cloud.removes_protection";
    /// Who in OneUptime made it.
    pub const MADE_BY: &str = "oneuptime.change.made_by";
}

/// `ChangeEventSource.Cloud`: a change the cloud's activity log recorded.
pub const CLOUD_SOURCE: &str = "cloud";

/// `CHANGE_MADE_BY_CLOUD_CONNECTION`: made in the session OneUptime signs in to a project's cloud
/// connection with.
pub const CHANGE_MADE_BY_CLOUD_CONNECTION: &str = "oneuptime-cloud-connection";

/// One change of a store's posture, as the change events table holds it (`PostureChange`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostureChange {
    /// When, in milliseconds.
    pub time: i64,
    /// The operation.
    pub operation: String,
    /// Who made it.
    pub actor: String,
    /// The cloud.
    pub provider: String,
    /// Its account.
    pub account_id: String,
    /// Its region.
    pub region: String,
    /// What it changed, as the cloud names it.
    pub provider_resource_id: String,
    /// Everything it names, as the cloud does: for a snapshot, the database too when the log says.
    pub resource_ids: Vec<String>,
    /// The Cloud Resource it changed, when the connection holds it.
    pub cloud_resource_id: String,
    /// The log's id for it.
    pub event_id: String,
    /// It failed.
    pub failed: bool,
    /// For a change of who may restore a snapshot: whether it named accounts to add, or only
    /// accounts to remove; none when the log did not say.
    pub grants_access: Option<bool>,
    /// For a change of a bucket's versioning or access logging: whether it turned it off, or on;
    /// none when the log did not say.
    pub removes_protection: Option<bool>,
    /// OneUptime made it, in the session it signs in to a connection's role with.
    pub made_by_one_uptime: bool,
}

/// `readText`: an attribute, trimmed; "" for one that is no text.
fn read_text<'a>(attributes: Option<&'a serde_json::Map<String, Value>>, key: &str) -> &'a str {
    attributes
        .and_then(|attributes| attributes.get(key))
        .and_then(Value::as_str)
        .map_or("", js_trim)
}

/// An attribute that says yes or no; none for one that does neither.
fn read_yes_or_no(attributes: Option<&serde_json::Map<String, Value>>, key: &str) -> Option<bool> {
    match read_text(attributes, key) {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// `Number(value)` of a row's time, in milliseconds; none for one that is no number.
fn time_in_ms(value: Option<&Value>) -> Option<i64> {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64()?,
        Some(Value::String(text)) => {
            let text = js_trim(text);
            if text.is_empty() {
                0.0
            } else {
                text.parse::<f64>().ok()?
            }
        }
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        _ => return None,
    };
    // `new Date(ms)` keeps whole milliseconds.
    #[allow(clippy::cast_possible_truncation)]
    number.is_finite().then(|| number.trunc() as i64)
}

/// `readPostureChange`: one row of the change events as a change, or none for a row that does not
/// read as one.
pub fn read_posture_change(row: &Value) -> Option<PostureChange> {
    let attributes = row.get("attributes").and_then(Value::as_object);
    let time = time_in_ms(row.get("timeInMs"));
    let operation = read_text(attributes, attribute::CLOUD_OPERATION);
    let time = time.filter(|_| !operation.is_empty())?;
    Some(PostureChange {
        time,
        operation: operation.to_string(),
        actor: read_text(attributes, attribute::CLOUD_ACTOR).to_string(),
        provider: read_text(attributes, attribute::CLOUD_PROVIDER).to_string(),
        account_id: read_text(attributes, attribute::CLOUD_ACCOUNT_ID).to_string(),
        region: read_text(attributes, attribute::CLOUD_REGION).to_string(),
        provider_resource_id: read_text(attributes, attribute::CLOUD_RESOURCE_ID).to_string(),
        resource_ids: read_text(attributes, attribute::CLOUD_RESOURCE_IDS)
            .lines()
            .map(|id| js_trim(id).to_string())
            .filter(|id| !id.is_empty())
            .collect(),
        cloud_resource_id: if read_text(attributes, attribute::RESOURCE_TYPE) == "CloudResource" {
            read_text(attributes, attribute::RESOURCE_ID).to_string()
        } else {
            String::new()
        },
        event_id: read_text(attributes, attribute::CLOUD_EVENT_ID).to_string(),
        failed: read_text(attributes, attribute::STATUS) == "failed",
        grants_access: read_yes_or_no(attributes, attribute::CLOUD_GRANTS_ACCESS),
        removes_protection: read_yes_or_no(attributes, attribute::CLOUD_REMOVES_PROTECTION),
        made_by_one_uptime: read_text(attributes, attribute::MADE_BY)
            == CHANGE_MADE_BY_CLOUD_CONNECTION,
    })
}

/// The last segment of an ARN, an ARM id or a resource name: its own name or id (`lastSegment`).
fn last_segment(value: &str) -> &str {
    let cut = value.rfind('/').max(value.rfind(':'));
    match cut {
        Some(cut) if cut + 1 < value.len() => &value[cut + 1..],
        _ => value,
    }
}

/// The Cloud Resources of one account by every name a change may give them (`CloudResourceIndex`):
/// the provider id whole, its last segment with its type, its last segment alone, and - for
/// Google Cloud, whose audit log names a resource without its service - the full name without its
/// service. A short name two resources answer to is never guessed.
#[derive(Debug, Clone, Default)]
struct ResourceIndex {
    by_key: HashMap<String, String>,
    ambiguous: HashSet<String>,
}

/// A resource as the index knows it (`CloudIndexedResource`): its row id, its provider id and its
/// type.
type IndexedResource = (String, String, String);

impl ResourceIndex {
    /// The index of `rows`.
    fn new(rows: &[IndexedResource]) -> Self {
        let mut index = Self::default();
        for (row_id, provider_resource_id, kind) in rows {
            let id = js_trim(provider_resource_id).to_lowercase();
            if id.is_empty() {
                continue;
            }
            let segment = last_segment(&id).to_string();
            index.add(id.clone(), row_id);
            index.add(format!("{}|{segment}", kind.to_lowercase()), row_id);
            index.add(format!("|{segment}"), row_id);
            if let Some(rest) = id.strip_prefix("//") {
                if let Some(service_end) = rest.find('/') {
                    index.add(rest[service_end + 1..].to_string(), row_id);
                }
            }
        }
        index
    }

    fn add(&mut self, key: String, row_id: &str) {
        match self.by_key.get(&key) {
            Some(existing) if existing != row_id => {
                self.ambiguous.insert(key);
            }
            _ => {
                self.by_key.insert(key, row_id.to_string());
            }
        }
    }

    /// `find`: the row a change's resource names - by its id whole, else by its last segment.
    fn find(&self, resource_id: &str) -> Option<&str> {
        let id = js_trim(resource_id).to_lowercase();
        if id.is_empty() {
            return None;
        }
        let segment = last_segment(&id).to_string();
        [id.clone(), format!("|{segment}")]
            .into_iter()
            .filter(|key| !self.ambiguous.contains(key))
            .find_map(|key| self.by_key.get(&key))
            .map(String::as_str)
    }
}

/// A store, as a change is matched to it (`DataStoreForSignal`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreForChange {
    /// Its id.
    pub id: String,
    /// Its kind.
    pub kind: String,
    /// The Cloud Resource it is.
    pub cloud_resource_id: Option<String>,
    /// What it is at the provider.
    pub provider_resource_id: Option<String>,
    /// The cloud account it is in.
    pub cloud_account_number: Option<String>,
    /// A database's own snapshots, as its posture lists them.
    pub snapshot_ids: Vec<String>,
}

/// The snapshots a database's posture lists. One read before all of them were listed names the
/// ones that are shared.
pub fn snapshot_ids_of_posture(posture: &Posture) -> Vec<String> {
    posture
        .list(SNAPSHOT_IDS_FACT)
        .or_else(|| posture.list("sharedSnapshotIds"))
        .unwrap_or_default()
}

/// Which store a change is about (`DataStoreChangeMatcher`): by the Cloud Resource it changed,
/// else by what it changed at the provider within its account - whole, or by its last segment, as
/// the change recorder finds the Cloud Resource itself (CloudTrail names a bucket by its name, the
/// store by its ARN). A change of a database's snapshot is about the database.
#[derive(Debug, Clone, Default)]
pub struct StoreChangeMatcher {
    stores: StoreIndex,
    /// The stores of RDS alone: a database may have the name of a bucket.
    rds_stores: StoreIndex,
    snapshots: SnapshotIndex,
}

impl StoreChangeMatcher {
    /// A matcher of `stores`.
    pub fn new<'a>(stores: impl IntoIterator<Item = &'a StoreForChange>) -> Self {
        let stores: Vec<&StoreForChange> = stores.into_iter().collect();
        let rds_stores: Vec<&StoreForChange> = stores
            .iter()
            .copied()
            .filter(|store| is_rds_store(store))
            .collect();
        Self {
            snapshots: SnapshotIndex::new(&rds_stores),
            rds_stores: StoreIndex::new(&rds_stores),
            stores: StoreIndex::new(&stores),
        }
    }

    /// Learns from the changes that made a snapshot whose it is.
    pub fn learn_snapshots(&mut self, changes: &[PostureChange]) {
        self.snapshots.learn(changes);
    }

    /// `match`: the id of the store `change` is about, if one is.
    pub fn store_of(&self, change: &PostureChange) -> Option<&str> {
        if is_about_a_snapshot(&change.operation) {
            self.snapshots.store_of(change)
        } else if change.operation.starts_with("rds:") {
            self.rds_stores.store_of(change)
        } else {
            self.stores.store_of(change)
        }
    }
}

/// Stores by their Cloud Resource and by their names at the provider.
#[derive(Debug, Clone, Default)]
struct StoreIndex {
    by_cloud_resource: HashMap<String, String>,
    by_account: HashMap<String, ResourceIndex>,
}

impl StoreIndex {
    fn new(stores: &[&StoreForChange]) -> Self {
        let mut index = Self::default();
        let mut rows_by_account: Vec<(String, Vec<IndexedResource>)> = Vec::new();
        for store in stores.iter().filter(|store| !store.id.is_empty()) {
            if let Some(cloud_resource_id) =
                store.cloud_resource_id.as_ref().filter(|id| !id.is_empty())
            {
                index
                    .by_cloud_resource
                    .entry(cloud_resource_id.clone())
                    .or_insert_with(|| store.id.clone());
            }
            let provider_resource_id =
                js_trim(store.provider_resource_id.as_deref().unwrap_or_default());
            if provider_resource_id.is_empty() {
                continue;
            }
            let account =
                js_trim(store.cloud_account_number.as_deref().unwrap_or_default()).to_lowercase();
            let row = (
                store.id.clone(),
                provider_resource_id.to_string(),
                store.kind.clone(),
            );
            match rows_by_account
                .iter_mut()
                .find(|(known, _)| *known == account)
            {
                Some((_, rows)) => rows.push(row),
                None => rows_by_account.push((account, vec![row])),
            }
        }
        for (account, rows) in rows_by_account {
            index.by_account.insert(account, ResourceIndex::new(&rows));
        }
        index
    }

    fn store_of(&self, change: &PostureChange) -> Option<&str> {
        if !change.cloud_resource_id.is_empty() {
            if let Some(store_id) = self.by_cloud_resource.get(&change.cloud_resource_id) {
                return Some(store_id);
            }
        }
        if change.provider_resource_id.is_empty() {
            return None;
        }
        self.by_account
            .get(&js_trim(&change.account_id).to_lowercase())?
            .find(&change.provider_resource_id)
    }
}

/// The changes of `rows` that moved who can reach the store `matcher` matches, as the window reads
/// them (`readStoreChanges`): a row that reads as no change, of another store, or that moves no
/// access is left out.
pub fn store_changes(rows: &[Value], matcher: &StoreChangeMatcher) -> Vec<StoreChange> {
    rows.iter()
        .filter_map(read_posture_change)
        .filter(|change| matcher.store_of(change).is_some())
        .filter_map(|change| {
            let direction = exposure_change_direction(&change.operation, change.grants_access)?;
            Some(StoreChange {
                time: Some(change.time),
                operation: change.operation,
                direction,
                failed: change.failed,
                made_by_one_uptime: change.made_by_one_uptime,
            })
        })
        .collect()
}

/// `ALL_DATA_SECURITY_RESPONSE_ACTIONS`, as their lines name them.
pub const RESPONSE_ACTIONS: [&str; 8] = [
    "Block public access",
    "Revoke sharing",
    "Turn on versioning",
    "Turn on soft delete",
    "Turn off object ACLs",
    "Turn on uniform access",
    "Require secure transfer",
    "Turn on point-in-time recovery",
];

/// `EXPOSURE_RESPONSE_ACTIONS`: the actions that close an exposure - the internet, or accounts
/// outside - rather than harden a store.
pub const EXPOSURE_RESPONSE_ACTIONS: [&str; 2] = ["Block public access", "Revoke sharing"];

/// The words after the action's name on the line of an action that changed the store.
const CHANGED_WORDS: &str = ", through the store's cloud connection:";
/// ...and of one that found nothing to change.
const UNCHANGED_WORDS: &str = " changed nothing:";

/// `getResponseActionStoreFeedMarkdown`: the line Data Security's response writes on the store's
/// timeline for an action - "**<action>**, through the store's cloud connection: <summary> The
/// store is being checked again." when it changed the store, "**<action>** changed nothing:
/// <summary>" when it found nothing to change.
pub fn response_action_store_feed_markdown(
    action: &str,
    changed: bool,
    summary: &str,
) -> MarkdownText {
    let literals: [&str; 3] = if changed {
        [
            "**",
            "**, through the store's cloud connection: ",
            " The store is being checked again.",
        ]
    } else {
        ["**", "** changed nothing: ", ""]
    };
    FeedMarkdown::template(
        &literals,
        &[MarkdownArg::Text(action), MarkdownArg::Text(summary)],
    )
}

/// `readResponseActionOfStoreFeed`: the action a line of the store's timeline records, and
/// whether it changed the store; none for any other line. The line is read as it is written: cut
/// after its fixed words, the action's name rendered the one way.
pub fn read_response_action_of_store_feed(markdown: &str) -> Option<(&'static str, bool)> {
    for action in RESPONSE_ACTIONS {
        for changed in [true, false] {
            let rendered = response_action_store_feed_markdown(action, changed, "");
            let rendered = rendered.as_str();
            let words = if changed {
                CHANGED_WORDS
            } else {
                UNCHANGED_WORDS
            };
            let Some(end) = rendered.find(words) else {
                continue;
            };
            if rendered
                .get(..end + words.len())
                .is_some_and(|prefix| markdown.starts_with(prefix))
            {
                return Some((action, changed));
            }
        }
    }
    None
}

/// Whether a line of the store's timeline is a response that closed its exposure: an action that
/// closes one, and changed the store. None for a line that is no response.
pub fn closes_exposure(markdown: &str) -> Option<bool> {
    read_response_action_of_store_feed(markdown)
        .map(|(action, changed)| changed && EXPOSURE_RESPONSE_ACTIONS.contains(&action))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::exposure::window::ChangeDirection;
    use serde_json::json;

    fn row(time: Value, attributes: Value) -> Value {
        json!({ "timeInMs": time, "attributes": attributes })
    }

    #[test]
    fn a_row_reads_as_a_change_when_it_names_its_operation_and_time() {
        let change = read_posture_change(&row(
            json!("1796083200000"),
            json!({
                "oneuptime.cloud.operation": " PutBucketPolicy ",
                "cloud.account.id": "000000000000",
                "cloud.resource_id": "arn:aws:s3:::example-store",
                "oneuptime.cloud.resource_ids": "arn:aws:s3:::example-store\nexample-store",
                "oneuptime.resource.type": "CloudResource",
                "oneuptime.resource.id": "r1",
                "oneuptime.change.status": "failed",
                "oneuptime.cloud.grants_access": "false",
                "oneuptime.cloud.removes_protection": "true",
                "oneuptime.change.made_by": "oneuptime-cloud-connection",
            }),
        ));
        assert_eq!(
            change,
            Some(PostureChange {
                time: 1_796_083_200_000,
                operation: "PutBucketPolicy".to_string(),
                account_id: "000000000000".to_string(),
                provider_resource_id: "arn:aws:s3:::example-store".to_string(),
                resource_ids: vec![
                    "arn:aws:s3:::example-store".to_string(),
                    "example-store".to_string()
                ],
                cloud_resource_id: "r1".to_string(),
                failed: true,
                grants_access: Some(false),
                removes_protection: Some(true),
                made_by_one_uptime: true,
                ..PostureChange::default()
            })
        );
        assert_eq!(read_posture_change(&row(json!(1), json!({}))), None);
        assert_eq!(
            read_posture_change(&row(
                json!("soon"),
                json!({ "oneuptime.cloud.operation": "PutBucketPolicy" })
            )),
            None
        );
        assert_eq!(
            read_posture_change(
                &json!({ "attributes": { "oneuptime.cloud.operation": "PutBucketPolicy" } })
            ),
            None
        );
        // Another resource type's id is no Cloud Resource.
        let other = read_posture_change(&row(
            json!(5),
            json!({ "oneuptime.cloud.operation": "PutBucketPolicy", "oneuptime.resource.type": "Monitor",
                    "oneuptime.resource.id": "m1" }),
        ));
        assert_eq!(
            other.map(|change| change.cloud_resource_id),
            Some(String::new())
        );
    }

    fn store() -> StoreForChange {
        StoreForChange {
            id: "s1".to_string(),
            kind: "AWS S3 Bucket".to_string(),
            cloud_resource_id: Some("r1".to_string()),
            provider_resource_id: Some("arn:aws:s3:::example-store".to_string()),
            cloud_account_number: Some(" 000000000000 ".to_string()),
            snapshot_ids: Vec::new(),
        }
    }

    fn change(account: &str, resource: &str, cloud_resource: &str) -> PostureChange {
        PostureChange {
            time: 1,
            operation: "PutBucketPolicy".to_string(),
            account_id: account.to_string(),
            provider_resource_id: resource.to_string(),
            cloud_resource_id: cloud_resource.to_string(),
            ..PostureChange::default()
        }
    }

    #[test]
    fn a_change_is_matched_by_its_cloud_resource_else_by_its_name_in_its_account() {
        let other = StoreForChange {
            id: "s2".to_string(),
            kind: "AWS S3 Bucket".to_string(),
            cloud_resource_id: None,
            provider_resource_id: Some("arn:aws:s3:::example-logs".to_string()),
            cloud_account_number: Some("111111111111".to_string()),
            ..store()
        };
        let matcher = StoreChangeMatcher::new(&[store(), other]);
        assert_eq!(matcher.store_of(&change("", "", "r1")), Some("s1"));
        // CloudTrail names a bucket by its name, the store by its ARN.
        assert_eq!(
            matcher.store_of(&change("000000000000", "example-store", "")),
            Some("s1")
        );
        assert_eq!(
            matcher.store_of(&change("000000000000", "ARN:AWS:S3:::EXAMPLE-STORE", "")),
            Some("s1")
        );
        assert_eq!(
            matcher.store_of(&change("111111111111", "example-store", "")),
            None
        );
        assert_eq!(
            matcher.store_of(&change("111111111111", "example-logs", "")),
            Some("s2")
        );
        assert_eq!(matcher.store_of(&change("000000000000", "", "")), None);
    }

    #[test]
    fn a_short_name_two_resources_answer_to_is_never_guessed() {
        let twin = StoreForChange {
            id: "s3".to_string(),
            provider_resource_id: Some("arn:aws:s3:::other/example-store".to_string()),
            cloud_resource_id: None,
            ..store()
        };
        let matcher = StoreChangeMatcher::new(&[store(), twin]);
        assert_eq!(
            matcher.store_of(&change("000000000000", "example-store", "")),
            None
        );
        assert_eq!(
            matcher.store_of(&change("000000000000", "arn:aws:s3:::example-store", "")),
            Some("s1")
        );
        // Google Cloud's audit log names a resource without its service.
        let gcp = StoreForChange {
            id: "g1".to_string(),
            kind: "GCP Storage Bucket".to_string(),
            cloud_resource_id: None,
            provider_resource_id: Some(
                "//storage.googleapis.com/projects/p/buckets/example-store".to_string(),
            ),
            cloud_account_number: Some("p".to_string()),
            ..store()
        };
        let matcher = StoreChangeMatcher::new(&[gcp]);
        assert_eq!(
            matcher.store_of(&change("p", "projects/p/buckets/example-store", "")),
            Some("g1")
        );
    }

    #[test]
    fn only_changes_of_the_store_that_move_its_access_are_the_window_s() {
        let matcher = StoreChangeMatcher::new(&[store()]);
        let on_store = |time: i64, operation: &str, resource: &str| {
            row(
                json!(time),
                json!({ "oneuptime.cloud.operation": operation, "oneuptime.resource.type": "CloudResource",
                        "oneuptime.resource.id": resource }),
            )
        };
        let rows = vec![
            on_store(10, "s3:DeleteBucketPublicAccessBlock", "r1"),
            on_store(20, "s3:DeleteBucketPublicAccessBlock", "r9"),
            on_store(30, "s3:GetObject", "r1"),
            on_store(40, "s3:PutBucketPublicAccessBlock", "r1"),
        ];
        let changes: Vec<(Option<i64>, ChangeDirection)> = store_changes(&rows, &matcher)
            .into_iter()
            .map(|change| (change.time, change.direction))
            .collect();
        assert_eq!(
            changes,
            vec![
                (Some(10), ChangeDirection::Opens),
                (Some(40), ChangeDirection::Closes)
            ]
        );
    }

    #[test]
    fn a_response_line_reads_back_as_the_action_it_records_for_every_action() {
        for action in RESPONSE_ACTIONS {
            for changed in [true, false] {
                let line =
                    response_action_store_feed_markdown(action, changed, "Stopped sharing it.");
                assert_eq!(
                    read_response_action_of_store_feed(line.as_str()),
                    Some((action, changed)),
                    "{}",
                    line.as_str()
                );
            }
        }
        assert_eq!(
            response_action_store_feed_markdown("Block public access", true, "Turned on all four settings.")
                .as_str(),
            "**Block public access**, through the store's cloud connection: Turned on all four settings. The store is being checked again."
        );
        assert_eq!(
            read_response_action_of_store_feed("**Environment**: Production"),
            None
        );
        assert_eq!(read_response_action_of_store_feed(""), None);
    }

    #[test]
    fn only_a_block_or_a_revoke_that_changed_the_store_closes_its_exposure() {
        let line = |action: &str, changed: bool| {
            response_action_store_feed_markdown(action, changed, "Done.").into_string()
        };
        assert_eq!(
            closes_exposure(&line("Block public access", true)),
            Some(true)
        );
        assert_eq!(closes_exposure(&line("Revoke sharing", true)), Some(true));
        assert_eq!(
            closes_exposure(&line("Block public access", false)),
            Some(false)
        );
        assert_eq!(
            closes_exposure(&line("Turn on versioning", true)),
            Some(false)
        );
        assert_eq!(closes_exposure("A note."), None);
    }
}

//! Whose snapshot a change of the cloud's log is about. The log names only the snapshot when one
//! is shared, copied or exported, and the snapshots of a living database are no stores of their
//! own: the database's posture lists the ones made by hand, the log's record of the making names
//! the database, and an automated one has the database's name in its own. Pure.

use super::changes::{PostureChange, StoreForChange};
use ou_database_agent::js::js_trim;
use std::collections::HashMap;

/// The types of an RDS ARN that this reads (DocumentDB's clusters have the same ones).
const DATABASE: &str = "db";
const CLUSTER: &str = "cluster";
const DATABASE_SNAPSHOT: &str = "snapshot";
const CLUSTER_SNAPSHOT: &str = "cluster-snapshot";

/// The operations that make a snapshot: what they name says whose it is.
pub(crate) const SNAPSHOT_MAKING_OPERATIONS: [&str; 4] = [
    "rds:CreateDBSnapshot",
    "rds:CreateDBClusterSnapshot",
    "rds:CopyDBSnapshot",
    "rds:CopyDBClusterSnapshot",
];

/// The operations that share or export a snapshot; an export may name a cluster itself too.
const SNAPSHOT_GIVING_OPERATIONS: [&str; 3] = [
    "rds:ModifyDBSnapshotAttribute",
    "rds:ModifyDBClusterSnapshotAttribute",
    "rds:StartExportTask",
];

/// Whether an operation is about a snapshot, and so for [`SnapshotIndex`] to match.
pub(crate) fn is_about_a_snapshot(operation: &str) -> bool {
    SNAPSHOT_MAKING_OPERATIONS.contains(&operation)
        || SNAPSHOT_GIVING_OPERATIONS.contains(&operation)
}

/// What an RDS ARN names: `arn:aws:rds:<region>:<account>:<type>:<name>`. In lower case.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RdsName {
    account: String,
    region: String,
    resource_type: String,
    name: String,
}

impl RdsName {
    fn read(value: &str) -> Option<Self> {
        let value = js_trim(value).to_lowercase();
        // An automated snapshot's own name has a colon too.
        let parts: Vec<&str> = value.splitn(7, ':').collect();
        match parts.as_slice() {
            ["arn", _, "rds", region, account, resource_type, name] if !name.is_empty() => {
                Some(Self {
                    account: (*account).to_string(),
                    region: (*region).to_string(),
                    resource_type: (*resource_type).to_string(),
                    name: (*name).to_string(),
                })
            }
            _ => None,
        }
    }

    /// Something else in the same account and Region.
    fn beside(&self, resource_type: &str, name: &str) -> Self {
        Self {
            resource_type: resource_type.to_string(),
            name: name.to_string(),
            ..self.clone()
        }
    }

    fn is_snapshot(&self) -> bool {
        [DATABASE_SNAPSHOT, CLUSTER_SNAPSHOT].contains(&self.resource_type.as_str())
    }

    /// The database an automated snapshot is of: `rds:orders-2026-12-24-03-10` is one of `orders`.
    fn database_of_automated_snapshot(&self) -> Option<Self> {
        let database_type = match self.resource_type.as_str() {
            DATABASE_SNAPSHOT => DATABASE,
            CLUSTER_SNAPSHOT => CLUSTER,
            _ => return None,
        };
        let name = self.name.strip_prefix("rds:")?;
        let (database, made_at) = name.split_at_checked(name.len().checked_sub(17)?)?;
        let is_time = made_at.char_indices().all(|(at, character)| match at {
            0 | 5 | 8 | 11 | 14 => character == '-',
            _ => character.is_ascii_digit(),
        });
        is_time.then(|| self.beside(database_type, database))
    }
}

/// Whether a store is a database or a snapshot of RDS or DocumentDB: only these are what a call
/// of RDS is about, never the bucket an export goes to.
pub(super) fn is_rds_store(store: &StoreForChange) -> bool {
    store
        .provider_resource_id
        .as_deref()
        .and_then(RdsName::read)
        .is_some()
}

/// The snapshots and the databases a change names, each in the order of the log.
#[derive(Debug, Default)]
struct Named {
    snapshots: Vec<RdsName>,
    databases: Vec<RdsName>,
}

impl Named {
    fn read(change: &PostureChange) -> Self {
        // What a name without an ARN may be, by the operation. An export names its source by ARN;
        // its other names are the bucket, the role and the key.
        let bare_types = match change.operation.as_str() {
            "rds:CreateDBSnapshot" | "rds:CopyDBSnapshot" | "rds:ModifyDBSnapshotAttribute" => {
                Some((DATABASE_SNAPSHOT, DATABASE))
            }
            "rds:CreateDBClusterSnapshot"
            | "rds:CopyDBClusterSnapshot"
            | "rds:ModifyDBClusterSnapshotAttribute" => Some((CLUSTER_SNAPSHOT, CLUSTER)),
            _ => None,
        };
        let ids: Vec<&str> = change
            .resource_ids
            .iter()
            .map(String::as_str)
            .chain([change.provider_resource_id.as_str()])
            .collect();
        let arns: Vec<RdsName> = ids.iter().filter_map(|id| RdsName::read(id)).collect();
        let here = RdsName {
            account: js_trim(&change.account_id).to_lowercase(),
            region: js_trim(&change.region).to_lowercase(),
            resource_type: String::new(),
            name: String::new(),
        };
        // A snapshot copied from another account or Region is of a database there, whatever
        // database has the same name here.
        let place_of_database = arns
            .iter()
            .find(|arn| arn.account != here.account || arn.region != here.region)
            .unwrap_or(&here);

        let mut named = Self::default();
        for id in ids {
            let id = js_trim(id).to_lowercase();
            if let Some(arn) = RdsName::read(&id) {
                if arn.is_snapshot() {
                    named.snapshots.push(arn);
                } else {
                    named.databases.push(arn);
                }
            } else if let Some((snapshot, database)) =
                bare_types.filter(|_| !id.is_empty() && !id.starts_with("arn:"))
            {
                named.snapshots.push(here.beside(snapshot, &id));
                named
                    .databases
                    .push(place_of_database.beside(database, &id));
            }
        }
        named
    }
}

/// The databases of a project and the snapshots known to be theirs.
#[derive(Debug, Clone, Default)]
pub(super) struct SnapshotIndex {
    /// The stores that answer to a name: the database or snapshot that is one, and each database
    /// whose posture lists the snapshot.
    stores: HashMap<RdsName, Vec<String>>,
    /// The snapshots the log saw being made: when, and of which store. Oldest first.
    made: HashMap<RdsName, Vec<(i64, String)>>,
}

impl SnapshotIndex {
    pub(super) fn new(stores: &[&StoreForChange]) -> Self {
        let mut index = Self::default();
        for store in stores.iter().filter(|store| !store.id.is_empty()) {
            let Some(own) = store
                .provider_resource_id
                .as_deref()
                .and_then(RdsName::read)
            else {
                continue;
            };
            let snapshot_type = match own.resource_type.as_str() {
                DATABASE => Some(DATABASE_SNAPSHOT),
                CLUSTER => Some(CLUSTER_SNAPSHOT),
                _ => None,
            };
            let listed = snapshot_type.into_iter().flat_map(|snapshot_type| {
                store
                    .snapshot_ids
                    .iter()
                    .map(|id| own.beside(snapshot_type, &js_trim(id).to_lowercase()))
                    .collect::<Vec<_>>()
            });
            for name in listed.chain([own.clone()]) {
                let answering = index.stores.entry(name).or_default();
                if !answering.contains(&store.id) {
                    answering.push(store.id.clone());
                }
            }
        }
        index
    }

    /// Learns whose the snapshots are that `changes` made, however short they lived.
    pub(super) fn learn(&mut self, changes: &[PostureChange]) {
        let mut making: Vec<&PostureChange> = changes
            .iter()
            .filter(|change| {
                !change.failed && SNAPSHOT_MAKING_OPERATIONS.contains(&change.operation.as_str())
            })
            .collect();
        making.sort_by_key(|change| change.time);
        for change in making {
            let named = Named::read(change);
            // A copy may name no database that is known, but a snapshot that is.
            let Some((database, store_id)) = self.only_database(&named).or_else(|| {
                let store_id = self.store_of_snapshots(&named, change.time)?;
                Some(("", store_id))
            }) else {
                continue;
            };
            let store_id = store_id.to_string();
            for snapshot in &named.snapshots {
                if snapshot.name != database {
                    self.made
                        .entry(snapshot.clone())
                        .or_default()
                        .push((change.time, store_id.clone()));
                }
            }
        }
    }

    /// The store whose snapshot `change` made, shared, copied or exported, or the database it
    /// exported, if one is known.
    pub(super) fn store_of(&self, change: &PostureChange) -> Option<&str> {
        let named = Named::read(change);
        self.store_of_snapshots(&named, change.time)
            .or_else(|| self.only_database(&named).map(|(_, store_id)| store_id))
    }

    /// The name and the store of the one database that is named; none when two known ones are.
    fn only_database<'a, 'n>(&'a self, named: &'n Named) -> Option<(&'n str, &'a str)> {
        let mut known = named
            .databases
            .iter()
            .filter_map(|name| Some((name.name.as_str(), self.only_store(name)?)));
        let first = known.next()?;
        known
            .all(|(_, store_id)| store_id == first.1)
            .then_some(first)
    }

    fn store_of_snapshots(&self, named: &Named, at: i64) -> Option<&str> {
        named.snapshots.iter().find_map(|name| {
            // A name may be given again once its snapshot is deleted: the last making counts.
            let made = self.made.get(name).and_then(|made| {
                made.iter()
                    .rev()
                    .find(|(made_at, _)| *made_at <= at)
                    .map(|(_, store_id)| store_id.as_str())
            });
            made.or_else(|| self.only_store(name))
                .or_else(|| self.only_store(&name.database_of_automated_snapshot()?))
        })
    }

    /// The store that answers to a name; none when two do.
    fn only_store(&self, name: &RdsName) -> Option<&str> {
        match self.stores.get(name).map(Vec::as_slice) {
            Some([store_id]) => Some(store_id),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::changes::StoreChangeMatcher;
    use super::*;

    const ACCOUNT: &str = "111122223333";

    fn arn(what: &str) -> String {
        format!("arn:aws:rds:us-east-1:{ACCOUNT}:{what}")
    }

    fn store(id: &str, provider_resource_id: &str, snapshot_ids: &[&str]) -> StoreForChange {
        StoreForChange {
            id: id.to_string(),
            provider_resource_id: Some(provider_resource_id.to_string()),
            cloud_account_number: Some(ACCOUNT.to_string()),
            snapshot_ids: snapshot_ids.iter().map(|id| (*id).to_string()).collect(),
            ..StoreForChange::default()
        }
    }

    fn change(time: i64, operation: &str, names: &[&str]) -> PostureChange {
        PostureChange {
            time,
            operation: format!("rds:{operation}"),
            account_id: ACCOUNT.to_string(),
            region: "us-east-1".to_string(),
            provider_resource_id: names.first().map(ToString::to_string).unwrap_or_default(),
            resource_ids: names.iter().map(ToString::to_string).collect(),
            ..PostureChange::default()
        }
    }

    fn matcher() -> StoreChangeMatcher {
        StoreChangeMatcher::new(&[
            store("orders", &arn("db:orders"), &["orders-by-hand"]),
            store("users", &arn("db:users"), &[]),
            store("ledger", &arn("cluster:ledger"), &["ledger-by-hand"]),
            // Its database is gone.
            store("old", &arn("snapshot:old-orders"), &[]),
            // Where an export goes.
            store("exports", "arn:aws:s3:::example-exports", &[]),
        ])
    }

    #[test]
    fn a_shared_snapshot_is_one_of_the_database_whose_posture_lists_it() {
        let matcher = matcher();
        let shared = |operation: &str, name: &str| {
            matcher
                .store_of(&change(5, operation, &[name]))
                .map(str::to_string)
        };
        assert_eq!(
            shared("ModifyDBSnapshotAttribute", "orders-by-hand").as_deref(),
            Some("orders")
        );
        assert_eq!(
            shared("ModifyDBSnapshotAttribute", &arn("snapshot:Orders-By-Hand")).as_deref(),
            Some("orders")
        );
        assert_eq!(
            shared("ModifyDBClusterSnapshotAttribute", "ledger-by-hand").as_deref(),
            Some("ledger")
        );
        // A snapshot whose database is gone is a store of its own.
        assert_eq!(
            shared("ModifyDBSnapshotAttribute", "old-orders").as_deref(),
            Some("old")
        );
        // A cluster's snapshot is not a database's of the same name.
        assert_eq!(shared("ModifyDBSnapshotAttribute", "ledger-by-hand"), None);
        assert_eq!(shared("ModifyDBSnapshotAttribute", "somebody-s"), None);
    }

    #[test]
    fn an_export_is_of_the_database_and_never_of_the_bucket_it_goes_to() {
        let matcher = matcher();
        let exported = |source: &str| {
            matcher
                .store_of(&change(5, "StartExportTask", &["example-exports", source]))
                .map(str::to_string)
        };
        assert_eq!(
            exported(&arn("snapshot:orders-by-hand")).as_deref(),
            Some("orders")
        );
        // An automated snapshot has its database's name in its own.
        assert_eq!(
            exported(&arn("snapshot:rds:users-2026-12-24-03-10")).as_deref(),
            Some("users")
        );
        assert_eq!(
            exported(&arn("cluster-snapshot:rds:ledger-2026-12-24-03-10")).as_deref(),
            Some("ledger")
        );
        assert_eq!(exported(&arn("cluster:ledger")).as_deref(), Some("ledger"));
        assert_eq!(
            exported(&arn("snapshot:rds:users-2026-12-24")).as_deref(),
            None
        );
        assert_eq!(exported(&arn("snapshot:somebody-s")).as_deref(), None);
    }

    #[test]
    fn a_snapshot_made_since_the_last_read_is_known_from_the_log() {
        let mut matcher = matcher();
        let failed = PostureChange {
            failed: true,
            ..change(25, "CreateDBSnapshot", &["nightly", "users"])
        };
        matcher.learn_snapshots(&[
            // The copy's copy, told before what it was made of.
            change(30, "CopyDBSnapshot", &["further", "nightly"]),
            change(10, "CreateDBSnapshot", &["nightly", "orders"]),
            failed,
            // The name is given again, now to a snapshot of another database.
            change(40, "CreateDBSnapshot", &["nightly", "users"]),
        ]);
        let shared_at = |time: i64, name: &str| {
            matcher
                .store_of(&change(time, "ModifyDBSnapshotAttribute", &[name]))
                .map(str::to_string)
        };
        assert_eq!(shared_at(5, "nightly"), None);
        assert_eq!(shared_at(10, "nightly").as_deref(), Some("orders"));
        assert_eq!(shared_at(39, "nightly").as_deref(), Some("orders"));
        assert_eq!(shared_at(41, "nightly").as_deref(), Some("users"));
        assert_eq!(shared_at(50, "further").as_deref(), Some("orders"));
    }

    #[test]
    fn a_copy_from_another_account_is_not_of_the_database_of_the_same_name_here() {
        let matcher = matcher();
        let copied = |source: &str| {
            matcher
                .store_of(&change(5, "CopyDBSnapshot", &["copy", source, "orders"]))
                .map(str::to_string)
        };
        assert_eq!(copied("some-snapshot").as_deref(), Some("orders"));
        assert_eq!(
            copied("arn:aws:rds:us-east-1:444455556666:snapshot:shared-with-us"),
            None
        );
        // From another Region of the same account: the database is there.
        assert_eq!(
            copied(&format!(
                "arn:aws:rds:eu-west-1:{ACCOUNT}:snapshot:rds:orders-2026-12-24-03-10"
            )),
            None
        );
    }

    #[test]
    fn a_change_of_a_database_itself_is_matched_as_before() {
        let matcher = matcher();
        assert_eq!(
            matcher.store_of(&change(5, "ModifyDBInstance", &["users"])),
            Some("users")
        );
        assert_eq!(
            matcher.store_of(&change(5, "ModifyDBInstance", &["example-exports"])),
            None
        );
    }
}

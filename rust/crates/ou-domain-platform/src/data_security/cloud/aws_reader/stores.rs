//! AWS regional store readers (RDS/Aurora, DynamoDB, Redshift, OpenSearch, ElastiCache, EFS).

use super::*;
use crate::data_security::access::{level, AccessEntry};
use crate::data_security::cloud::{
    fact_all_of, fact_any_of, found_or_unknown, principal_type, set_fact, set_string_list,
    unique_sorted,
};
use crate::data_security::discovery::CloudStoreRead;
use crate::data_security::kinds::kind;
use crate::data_security::posture::SNAPSHOT_IDS_FACT;
use crate::data_security::response::aws::is_aws_region;
use ou_domain_core::cloud_savings::xml::{read_tag, read_tags};
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------
// RDS & Aurora
// ---------------------------------------------------------------------

pub(super) struct SnapshotApi {
    pub(super) list_action: &'static str,
    pub(super) list_iam: &'static str,
    pub(super) item_tag: &'static str,
    pub(super) id_tag: &'static str,
    pub(super) source_tag: &'static str,
    pub(super) arn_tag: &'static str,
    pub(super) encrypted_tag: &'static str,
    pub(super) arn_resource: &'static str,
    pub(super) attributes_action: &'static str,
    pub(super) attributes_iam: &'static str,
    pub(super) attributes_id_param: &'static str,
    pub(super) attribute_tag: &'static str,
}

pub(super) const INSTANCE_SNAPSHOTS: SnapshotApi = SnapshotApi {
    list_action: "DescribeDBSnapshots",
    list_iam: "rds:DescribeDBSnapshots",
    item_tag: "DBSnapshot",
    id_tag: "DBSnapshotIdentifier",
    source_tag: "DBInstanceIdentifier",
    arn_tag: "DBSnapshotArn",
    encrypted_tag: "Encrypted",
    arn_resource: "snapshot",
    attributes_action: "DescribeDBSnapshotAttributes",
    attributes_iam: "rds:DescribeDBSnapshotAttributes",
    attributes_id_param: "DBSnapshotIdentifier",
    attribute_tag: "DBSnapshotAttribute",
};

pub(super) const CLUSTER_SNAPSHOTS: SnapshotApi = SnapshotApi {
    list_action: "DescribeDBClusterSnapshots",
    list_iam: "rds:DescribeDBClusterSnapshots",
    item_tag: "DBClusterSnapshot",
    id_tag: "DBClusterSnapshotIdentifier",
    source_tag: "DBClusterIdentifier",
    arn_tag: "DBClusterSnapshotArn",
    encrypted_tag: "StorageEncrypted",
    arn_resource: "cluster-snapshot",
    attributes_action: "DescribeDBClusterSnapshotAttributes",
    attributes_iam: "rds:DescribeDBClusterSnapshotAttributes",
    attributes_id_param: "DBClusterSnapshotIdentifier",
    attribute_tag: "DBClusterSnapshotAttribute",
};

/// How what a snapshot open to everyone grants is named: this, and the snapshot.
const PUBLIC_SNAPSHOT: &str = "Public snapshot ";
/// How what a snapshot shared with an account grants is named: this, and the snapshot.
const SHARED_SNAPSHOT: &str = "Shared snapshot ";

pub(super) struct SnapshotRead {
    pub(super) id: String,
    pub(super) arn: String,
    pub(super) source: String,
    pub(super) encrypted: Option<bool>,
    pub(super) key_id: String,
    pub(super) is_public: Option<bool>,
    pub(super) shared_with: Vec<String>,
    pub(super) shares_unread: Option<Unread>,
}

pub(super) struct SnapshotListing {
    pub(super) snapshots: Vec<SnapshotRead>,
    pub(super) complete: bool,
}

pub(super) async fn read_rds_snapshots(
    ctx: &AccountContext<'_>,
    region: &str,
    api: &SnapshotApi,
) -> Result<Answer<SnapshotListing>, CallErr> {
    let listed = describe_pages(
        ctx,
        region,
        "rds",
        RDS_VERSION,
        api.list_action,
        api.list_iam,
        api.item_tag,
        "snapshot list request",
        &[("SnapshotType", "manual")],
        AWS_DATA_SECURITY_MAX_SNAPSHOTS_PER_REGION,
    )
    .await?;

    let (items, complete) = match listed {
        Ok(v) => v,
        Err(unread) => return Ok(Err(unread)),
    };

    let mut snapshots = Vec::new();
    for item in items {
        let id = xml_field(&item, api.id_tag);
        if id.is_empty() {
            continue;
        }
        let shares = ctx
            .attempt(api.attributes_iam, || async {
                let text = ctx
                    .query_call(
                        region,
                        "rds",
                        &[
                            ("Action", api.attributes_action.to_string()),
                            ("Version", RDS_VERSION.to_string()),
                            (api.attributes_id_param, id.clone()),
                        ],
                        "snapshot share request",
                    )
                    .await?;
                let values: Vec<String> = read_tags(&text, api.attribute_tag)
                    .into_iter()
                    .filter(|attr| xml_field(attr, "AttributeName") == "restore")
                    .flat_map(|attr| read_tags(&attr, "AttributeValue"))
                    .collect();
                Ok(values)
            })
            .await?;

        let (is_public, shared_with, shares_unread) = match shares {
            Ok(values) => {
                let public = values.iter().any(|v| v == "all");
                let shared = unique_sorted(values.into_iter().filter(|v| v != "all"));
                (Some(public), shared, None)
            }
            Err(unread) => (None, Vec::new(), Some(unread)),
        };

        snapshots.push(SnapshotRead {
            id,
            arn: xml_field(&item, api.arn_tag),
            source: xml_field(&item, api.source_tag),
            encrypted: read_flag(&xml_field(&item, api.encrypted_tag)),
            key_id: xml_field(&item, "KmsKeyId"),
            is_public,
            shared_with,
            shares_unread,
        });
    }

    if !complete {
        ctx.notes.mark_incomplete().await;
    }

    Ok(Ok(SnapshotListing {
        snapshots,
        complete,
    }))
}

pub(super) fn add_snapshot_access(
    ctx: &AccountContext<'_>,
    store: &mut CloudStoreRead,
    snapshot: &SnapshotRead,
) {
    if snapshot.is_public == Some(true) {
        add_access(
            store,
            public_entry(
                format!("{PUBLIC_SNAPSHOT}{}", snapshot.id),
                level::READ,
                "*",
            ),
        );
    }
    for account in &snapshot.shared_with {
        add_access(
            store,
            AccessEntry {
                principal: account.clone(),
                principal_name: None,
                principal_type: principal_type::ACCOUNT.to_string(),
                access_level: level::READ.to_string(),
                granted_via: format!("{SHARED_SNAPSHOT}{}", snapshot.id),
                is_external: !ctx.internal.contains(account),
                is_public: false,
                last_used_at: None,
                is_unused: false,
            },
        );
    }
    if snapshot.shares_unread.is_some() {
        for begins in [PUBLIC_SNAPSHOT, SHARED_SNAPSHOT] {
            store
                .unread_access
                .add(&[format!("{begins}{}", snapshot.id).as_str()]);
        }
    }
}

pub(super) fn apply_snapshots(
    ctx: &AccountContext<'_>,
    store: &mut CloudStoreRead,
    source_id: &str,
    listing: &Answer<SnapshotListing>,
    list_action: &str,
    attributes_action: &str,
) {
    let listed = match listing {
        Ok(listed) => listed,
        Err(unread) => {
            set_fact(&mut store.posture, "snapshotPublic", None);
            for list in ["snapshotSharedWith", "sharedSnapshotIds", SNAPSHOT_IDS_FACT] {
                set_string_list(&mut store.posture, list, None);
            }
            store.unread_access.add(&[PUBLIC_SNAPSHOT, SHARED_SNAPSHOT]);
            add_store_warning(store, ctx.notes.describe(unread, list_action));
            return;
        }
    };
    if !listed.complete {
        store.unread_access.add(&[PUBLIC_SNAPSHOT, SHARED_SNAPSHOT]);
        add_store_warning(
            store,
            format!("Its region has more snapshots than one read takes: the first {AWS_DATA_SECURITY_MAX_SNAPSHOTS_PER_REGION} were read."),
        );
    }

    let own: Vec<&SnapshotRead> = listed
        .snapshots
        .iter()
        .filter(|s| s.source == source_id)
        .collect();
    let all_read = listed.complete && own.iter().all(|s| s.is_public.is_some());
    let pub_facts: Vec<Option<bool>> = own.iter().map(|s| s.is_public).collect();
    let is_public = fact_any_of(&pub_facts);
    let external = unique_sorted(
        own.iter()
            .flat_map(|s| s.shared_with.iter())
            .filter(|acc| !ctx.internal.contains(*acc))
            .cloned(),
    );

    set_fact(
        &mut store.posture,
        "snapshotPublic",
        if is_public == Some(false) && !all_read {
            None
        } else {
            is_public
        },
    );
    set_string_list(
        &mut store.posture,
        "snapshotSharedWith",
        found_or_unknown(external, all_read),
    );
    let shared_ids: Vec<String> = own
        .iter()
        .filter(|s| {
            s.is_public == Some(true) || s.shared_with.iter().any(|acc| !ctx.internal.contains(acc))
        })
        .map(|s| s.id.clone())
        .collect();
    set_string_list(&mut store.posture, "sharedSnapshotIds", Some(shared_ids));
    // The activity log names only the snapshot when it is shared or exported: this says whose
    // it is.
    let own_ids: Vec<String> = own.iter().map(|snapshot| snapshot.id.clone()).collect();
    set_string_list(&mut store.posture, SNAPSHOT_IDS_FACT, Some(own_ids));

    for snapshot in own {
        add_snapshot_access(ctx, store, snapshot);
        if let Some(ref unread) = snapshot.shares_unread {
            add_store_warning(store, ctx.notes.describe(unread, attributes_action));
        }
    }
}

pub(super) async fn snapshot_store(
    ctx: &AccountContext<'_>,
    region: &str,
    snapshot: &SnapshotRead,
    api: &SnapshotApi,
) -> CloudStoreRead {
    let arn = if snapshot.arn.is_empty() {
        arn_of(
            ctx,
            "rds",
            region,
            &format!("{}:{}", api.arn_resource, snapshot.id),
        )
    } else {
        snapshot.arn.clone()
    };
    let mut store = new_store(
        ctx,
        kind::AWS_RDS_SNAPSHOT,
        snapshot.id.clone(),
        arn,
        Some(region.to_string()),
    );
    let external: Vec<String> = snapshot
        .shared_with
        .iter()
        .filter(|acc| !ctx.internal.contains(*acc))
        .cloned()
        .collect();

    set_fact(&mut store.posture, "snapshotPublic", snapshot.is_public);
    set_string_list(
        &mut store.posture,
        "snapshotSharedWith",
        found_or_unknown(external, snapshot.is_public.is_some()),
    );
    set_fact(&mut store.posture, "encryptedAtRest", snapshot.encrypted);
    let cmk = customer_key_fact(ctx, region, snapshot.encrypted, &snapshot.key_id).await;
    set_fact(&mut store.posture, "customerManagedKey", cmk);
    add_snapshot_access(ctx, &mut store, snapshot);
    if let Some(ref unread) = snapshot.shares_unread {
        add_store_warning(&mut store, ctx.notes.describe(unread, api.attributes_iam));
    }
    store
}

pub(super) async fn note_capped(
    ctx: &AccountContext<'_>,
    what: &str,
    region: &str,
    complete: bool,
) {
    if !complete {
        ctx.notes.mark_incomplete().await;
        ctx.notes
            .note(format!(
                "More {what} in {region} than one read takes: the first {AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION} were read."
            ))
            .await;
    }
}

pub(super) async fn read_rds(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let instances = describe_pages(
        ctx,
        region,
        "rds",
        RDS_VERSION,
        "DescribeDBInstances",
        "rds:DescribeDBInstances",
        "DBInstance",
        "database list request",
        &[],
        AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION,
    )
    .await?;
    let clusters = describe_pages(
        ctx,
        region,
        "rds",
        RDS_VERSION,
        "DescribeDBClusters",
        "rds:DescribeDBClusters",
        "DBCluster",
        "database cluster list request",
        &[],
        AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION,
    )
    .await?;
    let instance_snapshots = read_rds_snapshots(ctx, region, &INSTANCE_SNAPSHOTS).await?;
    let cluster_snapshots = read_rds_snapshots(ctx, region, &CLUSTER_SNAPSHOTS).await?;

    if instances.is_err()
        || clusters.is_err()
        || instance_snapshots.is_err()
        || cluster_snapshots.is_err()
    {
        ctx.notes.mark_incomplete().await;
    }

    let mut stores = Vec::new();
    let mut member_public: HashMap<String, Option<bool>> = HashMap::new();
    let mut instance_ids: HashSet<String> = HashSet::new();

    if let Ok((ref items, complete)) = instances {
        note_capped(ctx, "databases", region, complete).await;
        for item in items {
            let id = xml_field(item, "DBInstanceIdentifier");
            if id.is_empty() {
                continue;
            }
            instance_ids.insert(id.clone());
            let publicly_accessible = read_flag(&xml_field(item, "PubliclyAccessible"));
            if !xml_field(item, "DBClusterIdentifier").is_empty() {
                member_public.insert(id, publicly_accessible);
                continue;
            }
            let arn = {
                let raw = xml_field(item, "DBInstanceArn");
                if raw.is_empty() {
                    arn_of(ctx, "rds", region, &format!("db:{id}"))
                } else {
                    raw
                }
            };
            let mut store = new_store(
                ctx,
                kind::AWS_RDS_INSTANCE,
                id.clone(),
                arn,
                Some(region.to_string()),
            );
            let encrypted = read_flag(&xml_field(item, "StorageEncrypted"));
            let retention = read_number(&xml_field(item, "BackupRetentionPeriod"));
            set_fact(
                &mut store.posture,
                "publicNetworkAccess",
                publicly_accessible,
            );
            set_fact(&mut store.posture, "encryptedAtRest", encrypted);
            let cmk = customer_key_fact(ctx, region, encrypted, &xml_field(item, "KmsKeyId")).await;
            set_fact(&mut store.posture, "customerManagedKey", cmk);
            set_opt_number(&mut store.posture, "backupRetentionDays", retention);
            set_fact(
                &mut store.posture,
                "backupsEnabled",
                retention.map(|r| r > 0.0),
            );
            set_fact(
                &mut store.posture,
                "deletionProtection",
                read_flag(&xml_field(item, "DeletionProtection")),
            );
            let mut replica_arns = read_tags(
                &xml_field(item, "ReadReplicaDBInstanceIdentifiers"),
                "ReadReplicaDBInstanceIdentifier",
            );
            replica_arns.extend(read_tags(
                &xml_field(item, "DBInstanceAutomatedBackupsReplications"),
                "DBInstanceAutomatedBackupsArn",
            ));
            set_string_list(
                &mut store.posture,
                "replicationRegions",
                Some(other_regions(region, &replica_arns)),
            );
            store.tags = Some(read_xml_tag_set(&xml_field(item, "TagList")));
            apply_snapshots(
                ctx,
                &mut store,
                &id,
                &instance_snapshots,
                INSTANCE_SNAPSHOTS.list_iam,
                INSTANCE_SNAPSHOTS.attributes_iam,
            );
            stores.push(store);
        }
    }

    let mut cluster_ids: HashSet<String> = HashSet::new();
    if let Ok((ref items, complete)) = clusters {
        note_capped(ctx, "database clusters", region, complete).await;
        for item in items {
            let id = xml_field(item, "DBClusterIdentifier");
            if id.is_empty() {
                continue;
            }
            cluster_ids.insert(id.clone());
            let members: Vec<String> =
                read_tags(&xml_field(item, "DBClusterMembers"), "DBClusterMember")
                    .into_iter()
                    .map(|m| xml_field(&m, "DBInstanceIdentifier"))
                    .filter(|m| !m.is_empty())
                    .collect();
            let own_setting = read_flag(&xml_field(item, "PubliclyAccessible"));
            let store_kind = if xml_field(item, "Engine").starts_with("docdb") {
                kind::AWS_DOCUMENTDB_CLUSTER
            } else {
                kind::AWS_RDS_CLUSTER
            };
            let arn = {
                let raw = xml_field(item, "DBClusterArn");
                if raw.is_empty() {
                    arn_of(ctx, "rds", region, &format!("cluster:{id}"))
                } else {
                    raw
                }
            };
            let mut store = new_store(ctx, store_kind, id.clone(), arn, Some(region.to_string()));
            let encrypted = read_flag(&xml_field(item, "StorageEncrypted"));
            let retention = read_number(&xml_field(item, "BackupRetentionPeriod"));

            let public_network = if own_setting.is_some() {
                own_setting
            } else if members.is_empty() {
                Some(false)
            } else {
                let facts: Vec<Option<bool>> = members
                    .iter()
                    .map(|m| {
                        if instances.is_ok() {
                            member_public.get(m).copied().flatten()
                        } else {
                            None
                        }
                    })
                    .collect();
                fact_any_of(&facts)
            };
            set_fact(&mut store.posture, "publicNetworkAccess", public_network);
            set_fact(&mut store.posture, "encryptedAtRest", encrypted);
            let cmk = customer_key_fact(ctx, region, encrypted, &xml_field(item, "KmsKeyId")).await;
            set_fact(&mut store.posture, "customerManagedKey", cmk);
            set_opt_number(&mut store.posture, "backupRetentionDays", retention);
            set_fact(
                &mut store.posture,
                "backupsEnabled",
                retention.map(|r| r > 0.0),
            );
            set_fact(
                &mut store.posture,
                "deletionProtection",
                read_flag(&xml_field(item, "DeletionProtection")),
            );
            let replicas = read_tags(
                &xml_field(item, "ReadReplicaIdentifiers"),
                "ReadReplicaIdentifier",
            );
            set_string_list(
                &mut store.posture,
                "replicationRegions",
                Some(other_regions(region, &replicas)),
            );
            store.tags = Some(read_xml_tag_set(&xml_field(item, "TagList")));
            apply_snapshots(
                ctx,
                &mut store,
                &id,
                &cluster_snapshots,
                CLUSTER_SNAPSHOTS.list_iam,
                CLUSTER_SNAPSHOTS.attributes_iam,
            );
            stores.push(store);
        }
    }

    if let (Ok((_, true)), Ok(ref snap_list)) = (&instances, &instance_snapshots) {
        for snapshot in &snap_list.snapshots {
            if !instance_ids.contains(&snapshot.source) {
                stores.push(snapshot_store(ctx, region, snapshot, &INSTANCE_SNAPSHOTS).await);
            }
        }
    }
    if let (Ok((_, true)), Ok(ref snap_list)) = (&clusters, &cluster_snapshots) {
        for snapshot in &snap_list.snapshots {
            if !cluster_ids.contains(&snapshot.source) {
                stores.push(snapshot_store(ctx, region, snapshot, &CLUSTER_SNAPSHOTS).await);
            }
        }
    }

    Ok(stores)
}

// ---------------------------------------------------------------------
// DynamoDB
// ---------------------------------------------------------------------

pub(super) async fn read_dynamodb(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let listed = ctx
        .attempt("dynamodb:ListTables", || async {
            let mut names = Vec::new();
            let mut start = String::new();
            let max = AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION;
            for _ in 0..MAX_PAGES {
                let mut body = json!({ "Limit": PAGE_SIZE });
                if !start.is_empty() {
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert(
                            "ExclusiveStartTableName".to_string(),
                            Value::String(start.clone()),
                        );
                    }
                }
                let ans = ctx
                    .json_call(
                        region,
                        "dynamodb",
                        "DynamoDB_20120810.ListTables",
                        "1.0",
                        &body,
                        "table list request",
                    )
                    .await?;
                if let Some(arr) = ans.get("TableNames").and_then(Value::as_array) {
                    for raw in arr {
                        let name = json_text(Some(raw));
                        if !name.is_empty() {
                            names.push(name);
                        }
                    }
                }
                let next = json_text(ans.get("LastEvaluatedTableName"));
                if next.is_empty() || next == start {
                    let complete = names.len() <= max;
                    names.truncate(max);
                    return Ok((names, complete));
                }
                if names.len() >= max {
                    names.truncate(max);
                    return Ok((names, false));
                }
                start = next;
            }
            names.truncate(max);
            Ok((names, false))
        })
        .await?;

    let (names, complete) = match listed {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    note_capped(ctx, "tables", region, complete).await;

    let mut stores = Vec::new();
    for name in names {
        let described = ctx
            .attempt("dynamodb:DescribeTable", || async {
                let ans = ctx
                    .json_call(
                        region,
                        "dynamodb",
                        "DynamoDB_20120810.DescribeTable",
                        "1.0",
                        &json!({ "TableName": name }),
                        "table request",
                    )
                    .await?;
                Ok(ans
                    .get("Table")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default())
            })
            .await?;

        let backups = ctx
            .attempt("dynamodb:DescribeContinuousBackups", || async {
                let ans = ctx
                    .json_call(
                        region,
                        "dynamodb",
                        "DynamoDB_20120810.DescribeContinuousBackups",
                        "1.0",
                        &json!({ "TableName": name }),
                        "table backup request",
                    )
                    .await?;
                Ok(ans
                    .get("ContinuousBackupsDescription")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default())
            })
            .await?;

        let table_arn = described
            .as_ref()
            .ok()
            .map(|t| json_text(t.get("TableArn")))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| arn_of(ctx, "dynamodb", region, &format!("table/{name}")));
        let mut store = new_store(
            ctx,
            kind::AWS_DYNAMODB_TABLE,
            name,
            table_arn,
            Some(region.to_string()),
        );
        set_fact(&mut store.posture, "encryptedAtRest", Some(true));

        match described {
            Ok(table) => {
                let sse = table.get("SSEDescription").and_then(Value::as_object);
                let cmk = if sse
                    .map(|s| json_text(s.get("SSEType")).to_uppercase())
                    .as_deref()
                    == Some("KMS")
                {
                    let key_arn = sse
                        .map(|s| json_text(s.get("KMSMasterKeyArn")))
                        .unwrap_or_default();
                    is_customer_managed_key(ctx, region, &key_arn).await
                } else {
                    Some(false)
                };
                set_fact(&mut store.posture, "customerManagedKey", cmk);
                set_fact(
                    &mut store.posture,
                    "deletionProtection",
                    Some(json_flag(table.get("DeletionProtectionEnabled")).unwrap_or(false)),
                );
                let replicas: Vec<String> = table
                    .get("Replicas")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|raw| raw.as_object())
                            .map(|obj| json_text(obj.get("RegionName")))
                            .filter(|other| !other.is_empty() && other != region)
                            .collect()
                    })
                    .unwrap_or_default();
                set_string_list(
                    &mut store.posture,
                    "replicationRegions",
                    Some(unique_sorted(replicas)),
                );
                store.size_in_bytes = json_number(table.get("TableSizeBytes")).map(|n| n as i64);
                store.object_count = json_number(table.get("ItemCount")).map(|n| n as i64);
            }
            Err(unread) => {
                set_fact(&mut store.posture, "customerManagedKey", None);
                set_fact(&mut store.posture, "deletionProtection", None);
                set_string_list(&mut store.posture, "replicationRegions", None);
                add_store_warning(
                    &mut store,
                    ctx.notes.describe(&unread, "dynamodb:DescribeTable"),
                );
            }
        }

        match backups {
            Ok(desc) => {
                let recovery = desc
                    .get("PointInTimeRecoveryDescription")
                    .and_then(Value::as_object);
                let enabled = recovery
                    .map(|r| json_text(r.get("PointInTimeRecoveryStatus")).to_uppercase())
                    .as_deref()
                    == Some("ENABLED");
                set_fact(&mut store.posture, "pointInTimeRecovery", Some(enabled));
                if enabled {
                    let days = recovery
                        .and_then(|r| json_number(r.get("RecoveryPeriodInDays")))
                        .unwrap_or(35.0);
                    set_opt_number(&mut store.posture, "backupRetentionDays", Some(days));
                }
            }
            Err(unread) => {
                set_fact(&mut store.posture, "pointInTimeRecovery", None);
                set_opt_number(&mut store.posture, "backupRetentionDays", None);
                add_store_warning(
                    &mut store,
                    ctx.notes
                        .describe(&unread, "dynamodb:DescribeContinuousBackups"),
                );
            }
        }

        stores.push(store);
    }
    Ok(stores)
}

// ---------------------------------------------------------------------
// Redshift
// ---------------------------------------------------------------------

pub(super) async fn read_redshift(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let clusters = describe_pages(
        ctx,
        region,
        "redshift",
        REDSHIFT_VERSION,
        "DescribeClusters",
        "redshift:DescribeClusters",
        "Cluster",
        "warehouse list request",
        &[],
        AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION,
    )
    .await?;

    let (items, complete) = match clusters {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    note_capped(ctx, "warehouses", region, complete).await;

    let mut stores = Vec::new();
    for item in items {
        let id = xml_field(&item, "ClusterIdentifier");
        if id.is_empty() {
            continue;
        }
        let logging = ctx
            .attempt("redshift:DescribeLoggingStatus", || async {
                let text = ctx
                    .query_call(
                        region,
                        "redshift",
                        &[
                            ("Action", "DescribeLoggingStatus".to_string()),
                            ("Version", REDSHIFT_VERSION.to_string()),
                            ("ClusterIdentifier", id.clone()),
                        ],
                        "warehouse logging request",
                    )
                    .await?;
                Ok(read_flag(&read_tag(&text, "LoggingEnabled")))
            })
            .await?;

        let mut store = new_store(
            ctx,
            kind::AWS_REDSHIFT_CLUSTER,
            id.clone(),
            arn_of(ctx, "redshift", region, &format!("cluster:{id}")),
            Some(region.to_string()),
        );
        let encrypted = read_flag(&xml_field(&item, "Encrypted"));
        let retention = read_number(&xml_field(&item, "AutomatedSnapshotRetentionPeriod"));
        let copied_to = xml_field(
            &xml_field(&item, "ClusterSnapshotCopyStatus"),
            "DestinationRegion",
        );

        set_fact(
            &mut store.posture,
            "publicNetworkAccess",
            read_flag(&xml_field(&item, "PubliclyAccessible")),
        );
        set_fact(&mut store.posture, "encryptedAtRest", encrypted);
        let cmk = customer_key_fact(ctx, region, encrypted, &xml_field(&item, "KmsKeyId")).await;
        set_fact(&mut store.posture, "customerManagedKey", cmk);
        set_opt_number(&mut store.posture, "backupRetentionDays", retention);
        set_fact(
            &mut store.posture,
            "backupsEnabled",
            retention.map(|r| r > 0.0),
        );
        let repl = if !copied_to.is_empty() && copied_to != region && is_aws_region(&copied_to) {
            vec![copied_to]
        } else {
            Vec::new()
        };
        set_string_list(&mut store.posture, "replicationRegions", Some(repl));
        store.tags = Some(read_xml_tag_set(&xml_field(&item, "Tags")));

        match logging {
            Ok(flag) => set_fact(&mut store.posture, "accessLogging", flag),
            Err(unread) => {
                set_fact(&mut store.posture, "accessLogging", None);
                add_store_warning(
                    &mut store,
                    ctx.notes
                        .describe(&unread, "redshift:DescribeLoggingStatus"),
                );
            }
        }
        stores.push(store);
    }
    Ok(stores)
}

// ---------------------------------------------------------------------
// OpenSearch Service
// ---------------------------------------------------------------------

/// What a search domain's access policy grants is named so.
const ACCESS_POLICY: &str = "Access policy";

pub(super) fn tls_of_policy(policy: &str) -> String {
    let upper = policy.to_uppercase();
    let Some(idx) = upper.find("TLS-") else {
        return String::new();
    };
    let rest = &policy.as_bytes()[idx + 4..];
    if rest.len() >= 3 && rest[0].is_ascii_digit() && rest[1] == b'-' && rest[2].is_ascii_digit() {
        format!("{}.{}", rest[0] as char, rest[2] as char)
    } else {
        String::new()
    }
}

pub(super) async fn read_opensearch_domain(
    ctx: &AccountContext<'_>,
    region: &str,
    name: &str,
    status: Option<&Map<String, Value>>,
    unread: Option<&Unread>,
) -> CloudStoreRead {
    let arn = status
        .map(|s| json_text(s.get("ARN")))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| arn_of(ctx, "es", region, &format!("domain/{name}")));
    let mut store = new_store(
        ctx,
        kind::AWS_OPENSEARCH_DOMAIN,
        name.to_string(),
        arn,
        Some(region.to_string()),
    );
    let Some(status) = status else {
        for fact in [
            "publicRead",
            "publicWrite",
            "publicNetworkAccess",
            "encryptedAtRest",
            "customerManagedKey",
            "encryptionInTransitEnforced",
            "accessLogging",
        ] {
            set_fact(&mut store.posture, fact, None);
        }
        set_string_list(&mut store.posture, "sharedWithExternal", None);
        store
            .posture
            .insert("minimumTlsVersion".to_string(), Value::Null);
        store.unread_access.add(&[ACCESS_POLICY]);
        add_store_warning(
            &mut store,
            unread.map_or_else(
                || "AWS listed the domain, but did not say how it is set up.".to_string(),
                |unread| ctx.notes.describe(unread, "es:DescribeDomains"),
            ),
        );
        return store;
    };

    let vpc = status.get("VPCOptions").and_then(Value::as_object);
    let endpoints = status.get("Endpoints").and_then(Value::as_object);
    let in_vpc = vpc.is_some_and(|v| !json_text(v.get("VPCId")).is_empty())
        || endpoints.is_some_and(|e| !json_text(e.get("vpc")).is_empty());
    let at_rest = status
        .get("EncryptionAtRestOptions")
        .and_then(Value::as_object);
    let endpoint = status
        .get("DomainEndpointOptions")
        .and_then(Value::as_object);
    let security = status
        .get("AdvancedSecurityOptions")
        .and_then(Value::as_object);
    let audit = status
        .get("LogPublishingOptions")
        .and_then(Value::as_object)
        .and_then(|l| l.get("AUDIT_LOGS"))
        .and_then(Value::as_object);
    let encrypted = at_rest.and_then(|a| json_flag(a.get("Enabled")));
    let asks_for_user = security.and_then(|s| json_flag(s.get("Enabled"))) == Some(true)
        && security.and_then(|s| json_flag(s.get("AnonymousAuthEnabled"))) != Some(true);

    let policy_text = json_text(status.get("AccessPolicies"));
    let policy = if policy_text.is_empty() {
        Some(PolicyAnalysis::default())
    } else {
        analyze_policy(
            &policy_text,
            &OPENSEARCH_POLICY_ACTIONS,
            "The access policy",
            |acc| !ctx.internal.contains(acc),
            None,
        )
    };
    let reachable = !in_vpc && !asks_for_user;

    set_fact(&mut store.posture, "publicNetworkAccess", Some(!in_vpc));
    let public_read = policy.as_ref().map(|p| p.public_read && reachable);
    let public_write = policy.as_ref().map(|p| p.public_write && reachable);
    set_fact(&mut store.posture, "publicRead", public_read);
    set_fact(&mut store.posture, "publicWrite", public_write);

    if public_read == Some(true) || public_write == Some(true) {
        if let Some(ref p) = policy {
            store.posture.insert(
                "publicReason".to_string(),
                Value::String(format!(
                    "{}, and the domain is not in a VPC.",
                    p.public_reason
                )),
            );
        }
    }
    set_string_list(
        &mut store.posture,
        "sharedWithExternal",
        policy
            .as_ref()
            .map(|p| unique_sorted(external_principals(&p.grants))),
    );
    if let Some(ref p) = policy {
        for grant in &p.grants {
            if grant.is_public && !reachable {
                continue;
            }
            add_access(&mut store, grant_entry(grant, ACCESS_POLICY));
        }
    } else {
        store.unread_access.add(&[ACCESS_POLICY]);
        add_store_warning(
            &mut store,
            "The access policy is not JSON OneUptime can read.".to_string(),
        );
    }

    set_fact(&mut store.posture, "encryptedAtRest", encrypted);
    let kms_key = at_rest
        .map(|a| json_text(a.get("KmsKeyId")))
        .unwrap_or_default();
    let cmk = customer_key_fact(ctx, region, encrypted, &kms_key).await;
    set_fact(&mut store.posture, "customerManagedKey", cmk);
    let n2n = status
        .get("NodeToNodeEncryptionOptions")
        .and_then(Value::as_object)
        .and_then(|o| json_flag(o.get("Enabled")));
    let https = endpoint.and_then(|e| json_flag(e.get("EnforceHTTPS")));
    set_fact(
        &mut store.posture,
        "encryptionInTransitEnforced",
        fact_all_of(&[n2n, https]),
    );
    let tls_policy = endpoint
        .map(|e| json_text(e.get("TLSSecurityPolicy")))
        .unwrap_or_default();
    let tls_ver = tls_of_policy(&tls_policy);
    store.posture.insert(
        "minimumTlsVersion".to_string(),
        if tls_ver.is_empty() {
            Value::Null
        } else {
            Value::String(tls_ver)
        },
    );
    set_fact(
        &mut store.posture,
        "accessLogging",
        Some(audit.and_then(|a| json_flag(a.get("Enabled"))) == Some(true)),
    );
    store
}

pub(super) async fn read_opensearch(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let listed = ctx
        .attempt("es:ListDomainNames", || async {
            let ans = ctx
                .rest_call(
                    region,
                    "es",
                    None,
                    Method::GET,
                    "/2021-01-01/domain",
                    &[],
                    &[],
                    &[],
                    "search domain list request",
                    true,
                )
                .await?;
            let parsed: Option<Value> = serde_json::from_slice(&ans.bytes).ok();
            let names: Vec<String> = parsed
                .as_ref()
                .and_then(|j| j.get("DomainNames"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|raw| raw.as_object())
                        .map(|obj| json_text(obj.get("DomainName")))
                        .filter(|n| !n.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            Ok(names)
        })
        .await?;

    let all_names = match listed {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    let complete = all_names.len() <= AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION;
    note_capped(ctx, "search domains", region, complete).await;
    let names: Vec<String> = all_names
        .into_iter()
        .take(AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION)
        .collect();

    let mut stores = Vec::new();
    for batch in names.chunks(OPENSEARCH_DESCRIBE_BATCH) {
        let body = json!({ "DomainNames": batch }).to_string();
        let described = ctx
            .attempt("es:DescribeDomains", || async {
                let ans = ctx
                    .rest_call(
                        region,
                        "es",
                        None,
                        Method::POST,
                        "/2021-01-01/opensearch/domain-info",
                        &[],
                        &[("content-type", "application/json")],
                        body.as_bytes(),
                        "search domain request",
                        true,
                    )
                    .await?;
                let parsed: Option<Value> = serde_json::from_slice(&ans.bytes).ok();
                let list: Vec<Map<String, Value>> = parsed
                    .as_ref()
                    .and_then(|j| j.get("DomainStatusList"))
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().filter_map(|v| v.as_object().cloned()).collect())
                    .unwrap_or_default();
                Ok(list)
            })
            .await?;

        for name in batch {
            let status = described.as_ref().ok().and_then(|list| {
                list.iter()
                    .find(|cand| json_text(cand.get("DomainName")) == *name)
            });
            let unread = described.as_ref().err();
            stores.push(read_opensearch_domain(ctx, region, name, status, unread).await);
        }
    }
    Ok(stores)
}

// ---------------------------------------------------------------------
// ElastiCache & EFS
// ---------------------------------------------------------------------

pub(super) async fn read_elasticache(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let groups = describe_pages(
        ctx,
        region,
        "elasticache",
        ELASTICACHE_VERSION,
        "DescribeReplicationGroups",
        "elasticache:DescribeReplicationGroups",
        "ReplicationGroup",
        "cache list request",
        &[],
        AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION,
    )
    .await?;

    let (items, complete) = match groups {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    note_capped(ctx, "caches", region, complete).await;

    let mut stores = Vec::new();
    for item in items {
        let id = xml_field(&item, "ReplicationGroupId");
        if id.is_empty() {
            continue;
        }
        let arn = {
            let raw = xml_field(&item, "ARN");
            if raw.is_empty() {
                arn_of(
                    ctx,
                    "elasticache",
                    region,
                    &format!("replicationgroup:{id}"),
                )
            } else {
                raw
            }
        };
        let mut store = new_store(
            ctx,
            kind::AWS_ELASTICACHE_CLUSTER,
            id,
            arn,
            Some(region.to_string()),
        );
        let encrypted = read_flag(&xml_field(&item, "AtRestEncryptionEnabled"));
        let in_transit = read_flag(&xml_field(&item, "TransitEncryptionEnabled"));
        let retention = read_number(&xml_field(&item, "SnapshotRetentionLimit"));

        set_fact(&mut store.posture, "encryptedAtRest", encrypted);
        let cmk = customer_key_fact(ctx, region, encrypted, &xml_field(&item, "KmsKeyId")).await;
        set_fact(&mut store.posture, "customerManagedKey", cmk);
        let transit_enforced = if in_transit == Some(true)
            && xml_field(&item, "TransitEncryptionMode").eq_ignore_ascii_case("preferred")
        {
            Some(false)
        } else {
            in_transit
        };
        set_fact(
            &mut store.posture,
            "encryptionInTransitEnforced",
            transit_enforced,
        );
        set_opt_number(&mut store.posture, "backupRetentionDays", retention);
        set_fact(
            &mut store.posture,
            "backupsEnabled",
            retention.map(|r| r > 0.0),
        );
        stores.push(store);
    }
    Ok(stores)
}

pub(super) async fn read_efs(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let listed = ctx
        .attempt("elasticfilesystem:DescribeFileSystems", || async {
            let mut file_systems: Vec<Map<String, Value>> = Vec::new();
            let mut marker = String::new();
            let max = AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION;
            for _ in 0..MAX_PAGES {
                let page_size_s = PAGE_SIZE.to_string();
                let mut query: Vec<(&str, &str)> = vec![("MaxItems", &page_size_s)];
                if !marker.is_empty() {
                    query.push(("Marker", &marker));
                }
                let ans = ctx
                    .rest_call(
                        region,
                        "elasticfilesystem",
                        None,
                        Method::GET,
                        "/2015-02-01/file-systems",
                        &query,
                        &[],
                        &[],
                        "file system list request",
                        true,
                    )
                    .await?;
                let parsed: Option<Value> = serde_json::from_slice(&ans.bytes).ok();
                if let Some(arr) = parsed
                    .as_ref()
                    .and_then(|j| j.get("FileSystems"))
                    .and_then(Value::as_array)
                {
                    for raw in arr {
                        if let Some(obj) = raw.as_object() {
                            file_systems.push(obj.clone());
                        }
                    }
                }
                let next = parsed
                    .as_ref()
                    .map(|j| json_text(j.get("NextMarker")))
                    .unwrap_or_default();
                if next.is_empty() || next == marker {
                    let complete = file_systems.len() <= max;
                    file_systems.truncate(max);
                    return Ok((file_systems, complete));
                }
                if file_systems.len() >= max {
                    file_systems.truncate(max);
                    return Ok((file_systems, false));
                }
                marker = next;
            }
            file_systems.truncate(max);
            Ok((file_systems, false))
        })
        .await?;

    let (file_systems, complete) = match listed {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    note_capped(ctx, "file systems", region, complete).await;

    let mut stores = Vec::new();
    for fs in file_systems {
        let id = json_text(fs.get("FileSystemId"));
        if id.is_empty() {
            continue;
        }
        let name = {
            let n = json_text(fs.get("Name"));
            if n.is_empty() {
                id.clone()
            } else {
                n
            }
        };
        let arn = {
            let a = json_text(fs.get("FileSystemArn"));
            if a.is_empty() {
                arn_of(
                    ctx,
                    "elasticfilesystem",
                    region,
                    &format!("file-system/{id}"),
                )
            } else {
                a
            }
        };
        let mut store = new_store(
            ctx,
            kind::AWS_EFS_FILE_SYSTEM,
            name,
            arn,
            Some(region.to_string()),
        );
        let encrypted = json_flag(fs.get("Encrypted"));
        set_fact(&mut store.posture, "encryptedAtRest", encrypted);
        let cmk = customer_key_fact(ctx, region, encrypted, &json_text(fs.get("KmsKeyId"))).await;
        set_fact(&mut store.posture, "customerManagedKey", cmk);
        store.size_in_bytes = fs
            .get("SizeInBytes")
            .and_then(Value::as_object)
            .and_then(|o| json_number(o.get("Value")))
            .map(|n| n as i64);
        store.tags = Some(read_json_tag_set(fs.get("Tags")));
        stores.push(store);
    }
    Ok(stores)
}

pub(super) async fn read_region(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let mut stores = Vec::new();
    stores.extend(read_rds(ctx, region).await?);
    stores.extend(read_dynamodb(ctx, region).await?);
    stores.extend(read_redshift(ctx, region).await?);
    stores.extend(read_opensearch(ctx, region).await?);
    stores.extend(read_elasticache(ctx, region).await?);
    stores.extend(read_efs(ctx, region).await?);
    Ok(stores)
}

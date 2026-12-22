//! Member, log-resource, and log-owner matching helpers split out of [`super::records`].

use super::match_rules::{
    fold_connection_value, is_log_of_cloud_resource, match_email, SecurityConnectionLookups,
};
use super::records::{
    candidate_ids_by_text_columns, col_str, find_simple_ids_as_caller, get_log_resource_kind,
    Collector, SecurityConnectionMatch, MAX_ROWS_PER_READ,
};
use super::{
    address_in_project, is_refused_db_error, name_in_project, read_withheld_profiles_in_project,
    SecurityConnectionCertainty, SecurityConnectionKind, SecurityConnectionReason,
    SecurityLogOwner, SecurityLogResource,
};
use crate::security_data_hooks::common::{id_of, object, select, table};
use crate::security_signals::entities::{SecurityEntity, ENTITY_OTHER};
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::json;
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

pub(super) async fn match_members(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    lookups: &SecurityConnectionLookups,
    props: &InteractionProps,
    collector: &mut Collector,
) {
    if lookups.emails.is_empty() {
        return;
    }

    // 1. Find users matching emails (as OneUptime, root)
    let lowered_emails: Vec<String> = lookups.emails.iter().map(|e| e.to_lowercase()).collect();
    let user_rows: Vec<(Uuid, Option<String>, Option<String>)> = match sqlx::query_as(
        r#"SELECT "_id", "name", "email" FROM "User"
           WHERE "deletedAt" IS NULL AND LOWER("email") = ANY($1::text[])
           LIMIT $2"#,
    )
    .bind(&lowered_emails)
    .bind(i64::from(MAX_ROWS_PER_READ))
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            collector.mark_failed(SecurityConnectionKind::User);
            tracing::error!(%error, "Security connections: User records could not be read");
            return;
        }
    };

    let users_by_id: HashMap<Uuid, (Option<String>, Option<String>)> = user_rows
        .into_iter()
        .map(|(id, name, email)| (id, (name, email)))
        .collect();
    if users_by_id.is_empty() {
        return;
    }

    // 2. Check TeamMember rows with caller's permissions!
    let team_member_table = match table("TeamMember") {
        Ok(tbl) => tbl,
        Err(error) => {
            collector.record_error(SecurityConnectionKind::User, &error);
            return;
        }
    };
    let user_id_strings: Vec<String> = users_by_id.keys().map(Uuid::to_string).collect();
    let member_rows = match service
        .find_by(
            team_member_table,
            object([
                ("projectId", json!(project_id.to_string())),
                (
                    "userId",
                    json!({ "_type": "Includes", "value": user_id_strings }),
                ),
            ]),
            Some(&select(&["userId"])),
            None,
            0,
            MAX_ROWS_PER_READ,
            props,
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            collector.record_error(SecurityConnectionKind::User, &error);
            return;
        }
    };

    let member_user_ids: Vec<Uuid> = member_rows
        .iter()
        .filter_map(|row| id_of(row, "userId").and_then(|s| Uuid::parse_str(&s).ok()))
        .collect();
    if member_user_ids.is_empty() {
        return;
    }

    // 3. Pending invitee profile withholding (#9823, #9934, #10175)
    let withheld = match read_withheld_profiles_in_project(pool, project_id, &member_user_ids).await
    {
        Ok(map) => map,
        Err(error) => {
            collector.mark_failed(SecurityConnectionKind::User);
            tracing::error!(%error, "Security connections: pending invitee profiles could not be read");
            return;
        }
    };

    let mut entity_by_email: HashMap<String, SecurityEntity> = HashMap::new();
    for entity in &lookups.looked_up {
        entity_by_email.insert(fold_connection_value(&entity.value), entity.clone());
    }

    for user_id in member_user_ids {
        let Some((account_name, account_email)) = users_by_id.get(&user_id) else {
            continue;
        };
        let email = address_in_project(user_id, account_email.as_deref(), &withheld);
        let Some(entity) = entity_by_email.get(&fold_connection_value(&email)) else {
            continue;
        };
        if let Some(verdict) = match_email(&entity.value, Some(&email)) {
            let display_name = name_in_project(user_id, account_name.as_deref(), &email, &withheld);
            collector.add(
                SecurityConnectionKind::User,
                user_id.to_string(),
                if display_name.is_empty() {
                    email.clone()
                } else {
                    display_name
                },
                None,
                None,
                SecurityConnectionMatch {
                    entity: entity.clone(),
                    certainty: verdict.certainty,
                    reason: verdict.reason,
                    matched_value: email,
                },
            );
        }
    }
}

pub(super) async fn match_log_resources(
    service: &PgService,
    project_id: Uuid,
    log_resources: &[SecurityLogResource],
    props: &InteractionProps,
    only_linkable: bool,
    collector: &mut Collector,
) {
    let mut ids_by_kind: HashMap<SecurityConnectionKind, Vec<Uuid>> = HashMap::new();
    for resource in log_resources {
        let Some(kind) = get_log_resource_kind(&resource.resource_type) else {
            continue;
        };
        if only_linkable && !kind.is_affected_resource() {
            continue;
        }
        let Ok(id) = Uuid::parse_str(&resource.id) else {
            continue;
        };
        let list = ids_by_kind.entry(kind).or_default();
        if !list.contains(&id) && list.len() < MAX_ROWS_PER_READ as usize {
            list.push(id);
        }
    }

    for (kind, ids) in ids_by_kind {
        match read_names_by_id(service, kind, &ids, project_id, props).await {
            Ok(rows) => {
                for (id, name, identity) in rows {
                    collector.add(
                        kind,
                        id,
                        name.clone(),
                        identity,
                        None,
                        SecurityConnectionMatch {
                            entity: SecurityEntity::new(ENTITY_OTHER, &name),
                            certainty: SecurityConnectionCertainty::Exact,
                            reason: SecurityConnectionReason::LogSource,
                            matched_value: name,
                        },
                    );
                }
            }
            Err(error) => collector.record_error(kind, &error),
        }
    }
}

pub(super) async fn match_log_owners(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    log_owners: &[SecurityLogOwner],
    props: &InteractionProps,
    only_linkable: bool,
    collector: &mut Collector,
) {
    let mut stamped_ids: Vec<String> = Vec::new();
    let mut function_names: Vec<String> = Vec::new();
    for owner in log_owners {
        let value = owner.value.trim();
        if value.is_empty() {
            continue;
        }
        if owner.kind == SecurityConnectionKind::CloudResource
            && !stamped_ids.contains(&value.to_string())
            && stamped_ids.len() < MAX_ROWS_PER_READ as usize
        {
            stamped_ids.push(value.to_string());
        }
        if !only_linkable
            && owner.kind == SecurityConnectionKind::ServerlessFunction
            && !function_names.contains(&value.to_string())
            && function_names.len() < MAX_ROWS_PER_READ as usize
        {
            function_names.push(value.to_string());
        }
    }

    if !stamped_ids.is_empty() {
        let res = async {
            let ids = candidate_ids_by_text_columns(
                pool,
                "CloudResource",
                &["providerResourceId"],
                project_id,
                &stamped_ids,
                &[],
                MAX_ROWS_PER_READ,
            )
            .await?;
            let limit = u32::try_from(ids.len().max(1)).unwrap_or(MAX_ROWS_PER_READ);
            find_simple_ids_as_caller(
                service,
                "CloudResource",
                project_id,
                &ids,
                &["_id", "name", "providerResourceId"],
                limit,
                props,
            )
            .await
        }
        .await;
        match res {
            Ok(rows) => {
                for row in rows {
                    let Some(id) = id_of(&row, "_id") else {
                        continue;
                    };
                    let name = col_str(&row, "name");
                    let provider_id = col_str(&row, "providerResourceId");
                    for stamped in &stamped_ids {
                        if !is_log_of_cloud_resource(stamped, Some(&provider_id)) {
                            continue;
                        }
                        let display = if !name.is_empty() {
                            name.clone()
                        } else {
                            provider_id.clone()
                        };
                        collector.add(
                            SecurityConnectionKind::CloudResource,
                            id.clone(),
                            display.clone(),
                            None,
                            None,
                            SecurityConnectionMatch {
                                entity: SecurityEntity::new(ENTITY_OTHER, &display),
                                certainty: SecurityConnectionCertainty::Exact,
                                reason: SecurityConnectionReason::LogSource,
                                matched_value: provider_id.trim().to_string(),
                            },
                        );
                    }
                }
            }
            Err(error) => collector.record_error(SecurityConnectionKind::CloudResource, &error),
        }
    }

    if !function_names.is_empty() {
        let res = async {
            let tbl = table("ServerlessFunction")?;
            service
                .find_by(
                    tbl,
                    object([
                        ("projectId", json!(project_id.to_string())),
                        (
                            "functionIdentifier",
                            json!({ "_type": "Includes", "value": function_names }),
                        ),
                    ]),
                    Some(&select(&["_id", "name", "functionIdentifier"])),
                    None,
                    0,
                    MAX_ROWS_PER_READ,
                    props,
                    false,
                )
                .await
                .map(|r| r.rows)
        }
        .await;
        match res {
            Ok(rows) => {
                for row in rows {
                    let Some(id) = id_of(&row, "_id") else {
                        continue;
                    };
                    let ident = col_str(&row, "functionIdentifier").trim().to_string();
                    if ident.is_empty() || !function_names.contains(&ident) {
                        continue;
                    }
                    let name = col_str(&row, "name");
                    let display = if !name.is_empty() {
                        name
                    } else {
                        ident.clone()
                    };
                    collector.add(
                        SecurityConnectionKind::ServerlessFunction,
                        id,
                        display.clone(),
                        Some(ident.clone()),
                        None,
                        SecurityConnectionMatch {
                            entity: SecurityEntity::new(ENTITY_OTHER, &display),
                            certainty: SecurityConnectionCertainty::Exact,
                            reason: SecurityConnectionReason::LogSource,
                            matched_value: ident,
                        },
                    );
                }
            }
            Err(error) => {
                collector.record_error(SecurityConnectionKind::ServerlessFunction, &error)
            }
        }
    }
}

/// Resolves display names of log/span source records by `"kind:id"` (lowercased)
/// (`SecurityConnectedRecords.readNamesOfLogResources`).
pub async fn read_names_of_log_resources(
    service: &PgService,
    project_id: Uuid,
    resources: &[SecurityLogResource],
    props: &InteractionProps,
) -> HashMap<String, (SecurityConnectionKind, String)> {
    let mut ids_by_kind: HashMap<SecurityConnectionKind, Vec<Uuid>> = HashMap::new();
    for resource in resources {
        let Some(kind) = get_log_resource_kind(&resource.resource_type) else {
            continue;
        };
        let Ok(id) = Uuid::parse_str(&resource.id) else {
            continue;
        };
        let list = ids_by_kind.entry(kind).or_default();
        if !list.contains(&id) && list.len() < MAX_ROWS_PER_READ as usize {
            list.push(id);
        }
    }

    let mut names = HashMap::new();
    for (kind, ids) in ids_by_kind {
        match read_names_by_id(service, kind, &ids, project_id, props).await {
            Ok(rows) => {
                for (id, name, _) in rows {
                    if !name.is_empty() {
                        names.insert(
                            format!("{}:{}", kind.as_str(), id.to_lowercase()),
                            (kind, name),
                        );
                    }
                }
            }
            Err(error) => {
                if !is_refused_db_error(&error) {
                    tracing::error!(
                        kind = kind.as_str(),
                        %error,
                        "Security connections: names of log resource records could not be read"
                    );
                }
            }
        }
    }
    names
}

async fn read_names_by_id(
    service: &PgService,
    kind: SecurityConnectionKind,
    ids: &[Uuid],
    project_id: Uuid,
    props: &InteractionProps,
) -> Result<Vec<(String, String, Option<String>)>, DbError> {
    let limit = u32::try_from(ids.len().max(1)).unwrap_or(MAX_ROWS_PER_READ);
    let (tbl_name, cols, fallback_col, identity_col): (&str, &[&str], Option<&str>, Option<&str>) =
        match kind {
            SecurityConnectionKind::Service => ("Service", &["_id", "name"], None, Some("name")),
            SecurityConnectionKind::Host => (
                "Host",
                &["_id", "name", "hostIdentifier"],
                Some("hostIdentifier"),
                Some("hostIdentifier"),
            ),
            SecurityConnectionKind::DockerHost => (
                "DockerHost",
                &["_id", "name", "hostIdentifier"],
                Some("hostIdentifier"),
                None,
            ),
            SecurityConnectionKind::PodmanHost => (
                "PodmanHost",
                &["_id", "name", "hostIdentifier"],
                Some("hostIdentifier"),
                None,
            ),
            SecurityConnectionKind::KubernetesCluster => (
                "KubernetesCluster",
                &["_id", "name", "clusterIdentifier"],
                Some("clusterIdentifier"),
                Some("clusterIdentifier"),
            ),
            SecurityConnectionKind::OpenStackCloud => {
                ("OpenStackCloud", &["_id", "name"], None, Some("name"))
            }
            SecurityConnectionKind::NetworkDevice => (
                "NetworkDevice",
                &["_id", "name", "hostname"],
                Some("hostname"),
                None,
            ),
            SecurityConnectionKind::CloudResource => (
                "CloudResource",
                &["_id", "name", "providerResourceId"],
                Some("providerResourceId"),
                None,
            ),
            SecurityConnectionKind::ServerlessFunction => (
                "ServerlessFunction",
                &["_id", "name", "functionIdentifier"],
                Some("functionIdentifier"),
                Some("functionIdentifier"),
            ),
            _ => return Ok(Vec::new()),
        };

    let rows =
        find_simple_ids_as_caller(service, tbl_name, project_id, ids, cols, limit, props).await?;

    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = id_of(row, "_id")?;
            let name = col_str(row, "name");
            let display = if !name.is_empty() {
                name
            } else {
                fallback_col.map(|c| col_str(row, c)).unwrap_or_default()
            };
            let identity = identity_col
                .map(|c| col_str(row, c))
                .filter(|s| !s.is_empty());
            Some((id, display, identity))
        })
        .collect())
}

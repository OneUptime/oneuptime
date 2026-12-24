//! Cloud AI Agent key minting (`POST /resource-ai-access/agent-key`) and AWS Organization
//! fleet agent views & bulk key minting (`POST /resource-ai-access/organization`,
//! `POST /resource-ai-access/organization-agent-keys`) (`#16545`, `#16548`).

use super::ai_access_status::iso_ms;
use super::ai_access_types::{
    assert_ai_resource_product_is_on, aws_org_management_account_id, parse_resource_ai_target,
    AiResourceKind, AI_ACCESS_ADMIN_PERMISSIONS, AI_AGENT_ONLINE_WINDOW_MINUTES,
    CLOUD_AI_AGENT_MAX_PENDING_KEYS, CLOUD_AI_AGENT_PENDING_KEY_LIFETIME_HOURS,
    CLOUD_ORGANIZATION_MAX_ACCOUNTS,
};
use super::rbac::{
    assert_caller_may_read_row, assert_caller_may_update_row, caller_can_update_row,
    enriched_props, holds_unblocked_admin_permission, pg_service_for,
};
use super::{auth_person_request, AGENT_KEY_NOT_SERVED_MESSAGE};
use crate::shown_image_access::extract_row_uuid;
use crate::state::CoreDomainState;
use crate::{no_store_json, DomainError};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, RecordChange};
use rand::RngCore;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

pub(super) fn mint_cloud_ai_agent_key(account_id: &str) -> (String, String) {
    let mut random = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut random);
    let secret = hex::encode(random);
    let key = format!("ouca_{}_{}", account_id.trim().to_ascii_lowercase(), secret);
    let hash = hex::encode(Sha256::digest(key.as_bytes()));
    (key, hash)
}

pub(super) fn append_pending_cloud_ai_agent_key(
    existing: Option<&Value>,
    key_hash: &str,
    maker_user_id: Option<&str>,
    now_iso: &str,
) -> Value {
    let current = existing
        .and_then(Value::as_object)
        .and_then(|o| o.get("current"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut pending: Vec<Value> = Vec::with_capacity(CLOUD_AI_AGENT_MAX_PENDING_KEYS);
    let mut new_entry = Map::new();
    new_entry.insert("hash".to_string(), json!(key_hash));
    new_entry.insert("madeAt".to_string(), json!(now_iso));
    if let Some(uid) = maker_user_id.map(str::trim).filter(|s| !s.is_empty()) {
        new_entry.insert("madeByUserId".to_string(), json!(uid.to_ascii_lowercase()));
    }
    pending.push(Value::Object(new_entry));
    if let Some(prev_pending) = existing
        .and_then(Value::as_object)
        .and_then(|o| o.get("pending"))
        .and_then(Value::as_array)
    {
        for item in prev_pending {
            if pending.len() >= CLOUD_AI_AGENT_MAX_PENDING_KEYS {
                break;
            }
            if item.get("hash").and_then(Value::as_str) != Some(key_hash) {
                pending.push(item.clone());
            }
        }
    }
    let is_own_key_required = existing
        .and_then(Value::as_object)
        .and_then(|o| o.get("isOwnKeyRequired"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || !current.is_null();
    json!({
        "current": current,
        "pending": pending,
        "isOwnKeyRequired": is_own_key_required,
    })
}

/// Keeps a new key of an account's Cloud AI agent by its hash, pending until an agent connects
/// with it. Answers the account's keys as they were and as they are now; `None` when the account
/// is not there.
pub(super) async fn persist_cloud_account_agent_key(
    pool: &PgPool,
    project_id: Uuid,
    account_id: Uuid,
    key_hash: &str,
    maker_user_id: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Option<(Value, Value)>, DomainError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    let existing: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "aiAgentKeys"
           FROM "CloudAccount"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           FOR UPDATE"#,
    )
    .bind(account_id)
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    let Some(stored_keys) = existing else {
        return Ok(None);
    };
    let now_iso = iso_ms(now);
    let updated_keys =
        append_pending_cloud_ai_agent_key(stored_keys.as_ref(), key_hash, maker_user_id, &now_iso);
    sqlx::query(
        r#"UPDATE "CloudAccount"
           SET "aiAgentKeys" = $3,
               "aiAccessConfiguredAt" = COALESCE("aiAccessConfiguredAt", now()),
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(account_id)
    .bind(project_id)
    .bind(&updated_keys)
    .execute(&mut *tx)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    tx.commit()
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    Ok(Some((stored_keys.unwrap_or(Value::Null), updated_keys)))
}

/// Makes a new key of an account's Cloud AI agent for `props`, and tells the account's audit log
/// who made one (`recordAiAgentKeysChange`): the keys' column is nobody's to read, so the entry
/// says that it changed, never what it holds. Answers whether the account was there.
async fn make_cloud_account_agent_key(
    state: &CoreDomainState,
    pool: &PgPool,
    (account_id, project_id): (Uuid, Uuid),
    key_hash: &str,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<bool, DomainError> {
    let maker = props.user_id.as_deref();
    let written =
        persist_cloud_account_agent_key(pool, project_id, account_id, key_hash, maker, now).await?;
    let Some((were, are)) = written else {
        return Ok(false);
    };
    if let Some(table) = find_table("CloudAccount") {
        let keys = |keys: Value| Map::from_iter([("aiAgentKeys".to_string(), keys)]);
        let change = RecordChange::new(account_id, Some(project_id), Some(keys(were)), keys(are))
            .telling(&["aiAgentKeys"]);
        pg_service_for(state, pool)
            .record_update_in_audit_log(table, change, props)
            .await;
    }
    Ok(true)
}

/// `POST /resource-ai-access/agent-key`
pub(super) async fn resource_ai_agent_key(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_ai_resource_product_is_on(&state, &payload).await?;
    let (kind, resource_id) = parse_resource_ai_target(&payload)?;
    assert_caller_may_read_row(
        &state,
        kind.table_name(),
        &resource_id,
        &project_id,
        &props,
        &format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        ),
    )
    .await?;
    if !kind.is_cloud_account() {
        return Err(DomainError::BadData(format!(
            "Only a cloud account's Cloud AI agent connects with a key of its own. The {} connects with the telemetry ingestion key its collector uses.",
            kind.agent_display_name()
        )));
    }
    if !holds_unblocked_admin_permission(&props, &project_id, AI_ACCESS_ADMIN_PERMISSIONS) {
        return Err(DomainError::NotAuthorized(
            "Only Project Owners, Project Admins, or roles with Edit Auto Remediation Rule can issue a Cloud AI agent key."
                .to_string(),
        ));
    }
    assert_caller_may_update_row(
        &state,
        "CloudAccount",
        &resource_id,
        &project_id,
        &props,
        &format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        ),
        &format!(
            "You need permission to edit this {} to issue a Cloud AI agent key.",
            kind.sentence_name()
        ),
    )
    .await?;

    let Some(pool) = state.store.pg_pool() else {
        return Err(DomainError::BadData(
            AGENT_KEY_NOT_SERVED_MESSAGE.to_string(),
        ));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let aid = Uuid::parse_str(&resource_id)
        .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;

    let provider_matches: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "CloudAccount"
               WHERE "_id" = $1 AND "projectId" = $2
                 AND LOWER(COALESCE("provider", '')) = $3
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(aid)
    .bind(pid)
    .bind(kind.cloud_provider().unwrap_or(""))
    .fetch_one(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if !provider_matches {
        return Err(DomainError::NotFound(format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        )));
    }

    let now = Utc::now();
    let works_until = iso_ms(now + Duration::hours(CLOUD_AI_AGENT_PENDING_KEY_LIFETIME_HOURS));
    let (agent_key, key_hash) = mint_cloud_ai_agent_key(&resource_id);
    let persisted =
        make_cloud_account_agent_key(&state, pool, (aid, pid), &key_hash, &props, now).await?;
    if !persisted {
        return Err(DomainError::NotFound(
            "Cloud account not found in this project.".to_string(),
        ));
    }

    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "agentKey": agent_key,
            "worksUntilConnectedBy": works_until,
        }),
    ))
}

struct AwsOrganizationInfo {
    connection_id: Uuid,
    management_account_id: String,
}

async fn find_aws_organization_for_account(
    pool: &PgPool,
    project_id: Uuid,
    cloud_account_id: Uuid,
) -> Result<Option<AwsOrganizationInfo>, DomainError> {
    let row = sqlx::query(
        r#"SELECT a."cloudConnectionId", c."provider" AS "connProvider", c."config"
           FROM "CloudAccount" a
           INNER JOIN "CloudConnection" c
             ON c."_id" = a."cloudConnectionId"
            AND c."projectId" = a."projectId"
            AND c."deletedAt" IS NULL
           WHERE a."_id" = $1
             AND a."projectId" = $2
             AND LOWER(COALESCE(a."provider", '')) = 'aws'
             AND a."deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cloud_account_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let Some(row) = row else {
        return Ok(None);
    };
    let conn_id: Option<Uuid> = row.try_get("cloudConnectionId").ok().flatten();
    let conn_provider: String = row
        .try_get::<Option<String>, _>("connProvider")
        .ok()
        .flatten()
        .unwrap_or_default();
    let config: Option<Value> = row.try_get("config").ok().flatten();
    let Some(connection_id) = conn_id else {
        return Ok(None);
    };
    if !conn_provider.trim().eq_ignore_ascii_case("aws") {
        return Ok(None);
    }
    let Some(management_account_id) = aws_org_management_account_id(config.as_ref()) else {
        return Ok(None);
    };
    Ok(Some(AwsOrganizationInfo {
        connection_id,
        management_account_id,
    }))
}

struct OrgMemberAccount {
    cloud_account_id: Uuid,
    account_id: String,
    name: String,
}

async fn find_caller_readable_org_accounts(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: &str,
    connection_id: Uuid,
    props: &InteractionProps,
) -> Result<(Vec<OrgMemberAccount>, bool), DomainError> {
    let table = find_table("CloudAccount")
        .ok_or_else(|| DomainError::Internal("No CloudAccount table is known.".to_string()))?;
    let enriched = enriched_props(pool, props, project_id).await?;
    let service = pg_service_for(state, pool);

    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    query.insert(
        "cloudConnectionId".to_string(),
        json!(connection_id.to_string()),
    );
    query.insert("provider".to_string(), json!("aws"));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("accountId".to_string(), Value::Bool(true));
    select.insert("name".to_string(), Value::Bool(true));
    select.insert("providerAccountName".to_string(), Value::Bool(true));

    let limit = u32::try_from(CLOUD_ORGANIZATION_MAX_ACCOUNTS + 1).unwrap_or(501);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            limit,
            &enriched,
            false,
        )
        .await?;

    let is_truncated = found.rows.len() > CLOUD_ORGANIZATION_MAX_ACCOUNTS;
    let mut members = Vec::new();
    for row in found.rows.into_iter().take(CLOUD_ORGANIZATION_MAX_ACCOUNTS) {
        let Some(id) = extract_row_uuid(row.get("_id")).and_then(|s| Uuid::parse_str(&s).ok())
        else {
            continue;
        };
        let account_id = row
            .get("accountId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        if account_id.is_empty() {
            continue;
        }
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                row.get("providerAccountName")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(&account_id)
            .to_string();
        members.push(OrgMemberAccount {
            cloud_account_id: id,
            account_id,
            name,
        });
    }
    Ok((members, is_truncated))
}

/// `POST /resource-ai-access/organization`
pub(super) async fn resource_ai_organization(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    let (kind, resource_id) = parse_resource_ai_target(&payload)?;
    assert_caller_may_read_row(
        &state,
        kind.table_name(),
        &resource_id,
        &project_id,
        &props,
        &format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        ),
    )
    .await?;

    let not_an_org = json!({
        "isOrganization": false,
        "managementAccountId": Value::Null,
        "accounts": [],
        "isTruncated": false,
    });
    if kind != AiResourceKind::AwsAccount {
        return Ok(Json(not_an_org));
    }
    let Some(pool) = state.store.pg_pool() else {
        return Ok(Json(not_an_org));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let aid = Uuid::parse_str(&resource_id)
        .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;

    let Some(org) = find_aws_organization_for_account(pool, pid, aid).await? else {
        return Ok(Json(not_an_org));
    };

    let (mut members, is_truncated) =
        find_caller_readable_org_accounts(&state, pool, &project_id, org.connection_id, &props)
            .await?;
    let member_ids: Vec<Uuid> = members.iter().map(|m| m.cloud_account_id).collect();
    let now = Utc::now();
    let cutoff = now - Duration::minutes(AI_AGENT_ONLINE_WINDOW_MINUTES);

    let mut agent_by_account: HashMap<Uuid, (&'static str, Option<String>)> = HashMap::new();
    if !member_ids.is_empty() {
        let rows = sqlx::query(
            r#"SELECT "resourceId", "connectionStatus", "lastAliveAt"
               FROM "ResourceAiAgent"
               WHERE "projectId" = $1
                 AND "resourceType" = 'AwsAccount'
                 AND "resourceId" = ANY($2)
                 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST, "updatedAt" DESC"#,
        )
        .bind(pid)
        .bind(&member_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        let mut seen = HashSet::new();
        for row in rows {
            let Ok(rid) = row.try_get::<Uuid, _>("resourceId") else {
                continue;
            };
            if !seen.insert(rid) {
                continue;
            }
            let conn = row
                .try_get::<Option<String>, _>("connectionStatus")
                .ok()
                .flatten()
                .unwrap_or_default();
            let last_alive: Option<DateTime<Utc>> = row.try_get("lastAliveAt").ok().flatten();
            let state_str = if conn.eq_ignore_ascii_case("connected")
                && last_alive.is_some_and(|t| t >= cutoff)
            {
                "connected"
            } else {
                "offline"
            };
            agent_by_account.insert(rid, (state_str, last_alive.map(iso_ms)));
        }
    }

    members.sort_by(|a, b| {
        let a_mgmt = a.account_id == org.management_account_id;
        let b_mgmt = b.account_id == org.management_account_id;
        b_mgmt
            .cmp(&a_mgmt)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.account_id.cmp(&b.account_id))
    });

    let accounts: Vec<Value> = members
        .into_iter()
        .map(|m| {
            let (agent_state, last_seen) = agent_by_account
                .get(&m.cloud_account_id)
                .cloned()
                .unwrap_or(("none", None));
            json!({
                "cloudAccountId": m.cloud_account_id.to_string(),
                "accountId": m.account_id,
                "name": m.name,
                "isManagementAccount": m.account_id == org.management_account_id,
                "agent": agent_state,
                "lastSeenAt": last_seen,
            })
        })
        .collect();

    Ok(Json(json!({
        "isOrganization": true,
        "managementAccountId": org.management_account_id,
        "accounts": accounts,
        "isTruncated": is_truncated,
    })))
}

/// `POST /resource-ai-access/organization-agent-keys` (and `/organization-keys`)
pub(super) async fn resource_ai_organization_keys(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_ai_resource_product_is_on(&state, &payload).await?;
    let (kind, resource_id) = parse_resource_ai_target(&payload)?;
    assert_caller_may_read_row(
        &state,
        kind.table_name(),
        &resource_id,
        &project_id,
        &props,
        &format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        ),
    )
    .await?;
    if !holds_unblocked_admin_permission(&props, &project_id, AI_ACCESS_ADMIN_PERMISSIONS) {
        return Err(DomainError::NotAuthorized(
            "Only Project Owners, Project Admins, or roles with Edit Auto Remediation Rule can generate organization AI agent keys."
                .to_string(),
        ));
    }
    assert_caller_may_update_row(
        &state,
        kind.table_name(),
        &resource_id,
        &project_id,
        &props,
        &format!(
            "{} not found (or you do not have access to it).",
            kind.display_name()
        ),
        &format!(
            "You need permission to edit this {} to generate organization AI agent keys.",
            kind.sentence_name()
        ),
    )
    .await?;
    if kind != AiResourceKind::AwsAccount {
        return Err(DomainError::BadData(
            "Only an AWS account's Cloud AI agent is set up in every account of an organization at once."
                .to_string(),
        ));
    }

    let Some(pool) = state.store.pg_pool() else {
        return Err(DomainError::BadData(
            AGENT_KEY_NOT_SERVED_MESSAGE.to_string(),
        ));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let aid = Uuid::parse_str(&resource_id)
        .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;

    let Some(org) = find_aws_organization_for_account(pool, pid, aid).await? else {
        return Err(DomainError::BadData(
            "This AWS account's cloud connection reads this account alone, not an AWS Organization, so its agent is set up on its own."
                .to_string(),
        ));
    };

    let (mut members, _) =
        find_caller_readable_org_accounts(&state, pool, &project_id, org.connection_id, &props)
            .await?;
    members.sort_by(|a, b| {
        let a_mgmt = a.account_id == org.management_account_id;
        let b_mgmt = b.account_id == org.management_account_id;
        b_mgmt
            .cmp(&a_mgmt)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.account_id.cmp(&b.account_id))
    });

    let now = Utc::now();
    let works_until = iso_ms(now + Duration::hours(CLOUD_AI_AGENT_PENDING_KEY_LIFETIME_HOURS));
    let mut keys = Vec::new();
    let mut skipped = Vec::new();

    for member in members {
        let member_id_str = member.cloud_account_id.to_string();
        let can_update = match caller_can_update_row(
            &state,
            "CloudAccount",
            &member_id_str,
            &project_id,
            &props,
        )
        .await
        {
            Ok(allowed) => allowed,
            Err(DomainError::NotAuthorized(_)) => false,
            Err(other) => return Err(other),
        };
        if !can_update {
            skipped.push(json!({
                "cloudAccountId": member_id_str,
                "accountId": member.account_id,
                "name": member.name,
                "reason": "You do not have permission to edit this AWS account.",
            }));
            continue;
        }

        let (agent_key, key_hash) = mint_cloud_ai_agent_key(&member_id_str);
        if make_cloud_account_agent_key(
            &state,
            pool,
            (member.cloud_account_id, pid),
            &key_hash,
            &props,
            now,
        )
        .await?
        {
            keys.push(json!({
                "cloudAccountId": member_id_str,
                "accountId": member.account_id,
                "name": member.name,
                "agentKey": agent_key,
                "worksUntilConnectedBy": works_until,
            }));
        }
    }

    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "managementAccountId": org.management_account_id,
            "keys": keys,
            "skipped": skipped,
        }),
    ))
}

//! Axum handlers for `SecurityBlockCloudWafAPI` (`SecurityBlockCloudWafAPI.ts`).

use super::service::{self, is_waf_blocklist_on, CloudWafContext, CloudWafServiceError};
use super::types::{
    cloud_waf_reason, cloud_waf_reasons, AZURE_APP_GATEWAY_WAF_TYPE, AZURE_FRONT_DOOR_WAF_TYPE,
};
use crate::caller_guard::{first_refusal, Check, Envelope};
use crate::security_data_hooks::security_block_cloud_waf::{
    client_addresses, read_inventory_waf, InventoryWafError,
};
use crate::state::PlatformDomainState;
use crate::{assert_authenticated_project_principal, PlatformError, RequestHeaders};
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_config::EnvSource;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::PgRow;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Exact permission refusal message (`CLOUD_WAF_REFUSED_MESSAGE`).
pub const CLOUD_WAF_REFUSED_MESSAGE: &str = "Adding, checking and removing a WAF takes a role that can change where the blocklist is enforced: Project Owner, Project Admin or Security Admin.";

static CLOUD_WAF_CHECKS: [Check; 4] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Principal,
    Check::CanCreate("SecurityBlockCloudWaf", CLOUD_WAF_REFUSED_MESSAGE),
];

const CLOUD_WAF_CANDIDATES_LIMIT: i64 = 500;
const AWS_WAF_WEB_ACL_RESOURCE_TYPE: &str = "AWS::WAFv2::WebACL";
const CLOUD_ARMOR_POLICY_ASSET_TYPE: &str = "compute.googleapis.com/SecurityPolicy";

async fn authorize_cloud_waf_write(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
) -> Result<(Uuid, PgPool), Response> {
    if let Some(refused) = first_refusal(
        &CLOUD_WAF_CHECKS,
        Envelope::Thrown,
        state,
        headers,
        &HashMap::new(),
        &Value::Null,
    )
    .await
    {
        return Err(refused);
    }
    let (_principal, project_id_str) =
        assert_authenticated_project_principal(headers).map_err(IntoResponse::into_response)?;
    let project_id = Uuid::parse_str(&project_id_str).map_err(|_| {
        PlatformError::Thrown {
            code: ExceptionCode::BadDataException,
            message: "A valid project ID is required.".to_string(),
        }
        .into_response()
    })?;
    let pool = state.store.pg_pool().cloned().ok_or_else(|| {
        PlatformError::Thrown {
            code: ExceptionCode::ServerException,
            message: "PostgreSQL database is not configured.".to_string(),
        }
        .into_response()
    })?;
    Ok((project_id, pool))
}

fn clouds_of(state: &PlatformDomainState) -> Result<Arc<Clouds>, PlatformError> {
    if let Some(clouds) = &state.clouds {
        return Ok(Arc::clone(clouds));
    }
    Clouds::new(Arc::new(EnvSource::from_process_env().unwrap_or_default()))
        .map(Arc::new)
        .map_err(|msg| PlatformError::Thrown {
            code: ExceptionCode::ServerException,
            message: msg,
        })
}

fn map_service_error(err: CloudWafServiceError) -> PlatformError {
    match err {
        CloudWafServiceError::BadData(message) => PlatformError::Thrown {
            code: ExceptionCode::BadDataException,
            message,
        },
        CloudWafServiceError::Database(message) => PlatformError::Thrown {
            code: ExceptionCode::ServerException,
            message,
        },
    }
}

fn parse_cloud_waf_id(raw: &str) -> Result<Uuid, PlatformError> {
    Uuid::parse_str(raw.trim()).map_err(|_| PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: "A valid WAF ID is required.".to_string(),
    })
}

fn make_ctx<'a>(
    state: &'a PlatformDomainState,
    pool: &'a PgPool,
    clouds: Arc<Clouds>,
) -> CloudWafContext<'a> {
    CloudWafContext {
        pool,
        cache: Some(state.workspace_cache.as_ref()),
        lock_cache: Some(state.workspace_lock_cache.as_ref()),
        clouds,
        encryption_secret: &state.config.encryption_secret,
        previous_encryption_secret: state.config.previous_encryption_secret.as_deref(),
    }
}

/// `POST /api/security-block-cloud-waf/candidates`
pub async fn post_candidates(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    let (project_id, pool) = match authorize_cloud_waf_write(&state, &headers).await {
        Ok(v) => v,
        Err(refused) => return refused,
    };
    match post_candidates_inner(&pool, project_id).await {
        Ok(resp) => resp,
        Err(err) => err.into_response(),
    }
}

async fn post_candidates_inner(pool: &PgPool, project_id: Uuid) -> Result<Response, PlatformError> {
    let conn_rows = sqlx::query(
        r#"SELECT "_id", "name", "provider", "config"
           FROM "CloudConnection"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND LOWER("provider") IN ('aws', 'azure', 'gcp')
           ORDER BY "createdAt" ASC
           LIMIT 100"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| PlatformError::Thrown {
        code: ExceptionCode::ServerException,
        message: e.to_string(),
    })?;

    if conn_rows.is_empty() {
        return Ok(axum::response::IntoResponse::into_response(Json(json!({
            "candidates": [],
            "connections": [],
        }))));
    }

    struct ConnInfo {
        id: Uuid,
        name: String,
        provider: String,
        is_blocking_on: bool,
    }

    let mut connections: Vec<ConnInfo> = Vec::with_capacity(conn_rows.len());
    let mut conn_by_id: HashMap<Uuid, usize> = HashMap::with_capacity(conn_rows.len());
    let mut conn_ids: Vec<Uuid> = Vec::with_capacity(conn_rows.len());

    for row in conn_rows {
        let id: Uuid = row.try_get("_id").unwrap_or_default();
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let provider: String = row
            .try_get::<Option<String>, _>("provider")
            .ok()
            .flatten()
            .unwrap_or_default();
        let config: Option<Value> = row.try_get("config").ok().flatten();
        let is_blocking_on = is_waf_blocklist_on(config.as_ref());
        let idx = connections.len();
        connections.push(ConnInfo {
            id,
            name,
            provider,
            is_blocking_on,
        });
        conn_by_id.insert(id, idx);
        conn_ids.push(id);
    }

    let resource_rows = sqlx::query(
        r#"SELECT "_id", "name", "cloudProvider", "cloudResourceType", "cloudRegion",
                  "cloudAccountId", "cloudProperties", "providerResourceId", "cloudConnectionId"
           FROM "CloudResource"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", false) = false
             AND LOWER("cloudResourceType") IN ($2, $3, $4, $5)
             AND "cloudConnectionId" = ANY($6)
           ORDER BY "createdAt" ASC
           LIMIT $7"#,
    )
    .bind(project_id)
    .bind(AWS_WAF_WEB_ACL_RESOURCE_TYPE.to_lowercase())
    .bind(AZURE_APP_GATEWAY_WAF_TYPE.to_lowercase())
    .bind(AZURE_FRONT_DOOR_WAF_TYPE.to_lowercase())
    .bind(CLOUD_ARMOR_POLICY_ASSET_TYPE.to_lowercase())
    .bind(&conn_ids)
    .bind(CLOUD_WAF_CANDIDATES_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(|e| PlatformError::Thrown {
        code: ExceptionCode::ServerException,
        message: e.to_string(),
    })?;

    let picked_rows = service::load_project_cloud_wafs(pool, project_id)
        .await
        .map_err(map_service_error)?;
    let picked: HashSet<String> = picked_rows
        .into_iter()
        .map(|r| r.waf_id.to_lowercase())
        .collect();

    let mut candidates = Vec::with_capacity(resource_rows.len());
    for row in resource_rows {
        let id: Uuid = row.try_get("_id").unwrap_or_default();
        let res_name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let cloud_provider: String = row
            .try_get::<Option<String>, _>("cloudProvider")
            .ok()
            .flatten()
            .unwrap_or_default();
        let cloud_resource_type: String = row
            .try_get::<Option<String>, _>("cloudResourceType")
            .ok()
            .flatten()
            .unwrap_or_default();
        let cloud_region: String = row
            .try_get::<Option<String>, _>("cloudRegion")
            .ok()
            .flatten()
            .unwrap_or_default();
        let cloud_account_id: String = row
            .try_get::<Option<String>, _>("cloudAccountId")
            .ok()
            .flatten()
            .unwrap_or_default();
        let cloud_properties: Value = row
            .try_get::<Option<Value>, _>("cloudProperties")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let provider_resource_id: String = row
            .try_get::<Option<String>, _>("providerResourceId")
            .ok()
            .flatten()
            .unwrap_or_default();
        let cloud_connection_id: Option<Uuid> = row.try_get("cloudConnectionId").ok().flatten();

        let mut pg_row: PgRow = Map::new();
        pg_row.insert("name".to_string(), json!(res_name));
        pg_row.insert("cloudProvider".to_string(), json!(cloud_provider));
        pg_row.insert("cloudResourceType".to_string(), json!(cloud_resource_type));
        pg_row.insert("cloudRegion".to_string(), json!(cloud_region));
        pg_row.insert("cloudAccountId".to_string(), json!(cloud_account_id));
        pg_row.insert("cloudProperties".to_string(), cloud_properties.clone());
        pg_row.insert(
            "providerResourceId".to_string(),
            json!(provider_resource_id),
        );

        let (waf, refusal, refusal_reason) = match read_inventory_waf(&pg_row) {
            Ok(w) => (Some(w), String::new(), Value::Null),
            Err(InventoryWafError::NetworkPolicy { name, message }) => {
                let reason = cloud_waf_reason(
                    cloud_waf_reasons::NETWORK_POLICY,
                    [("policy", name)],
                    std::iter::empty::<(&str, f64)>(),
                )
                .to_json();
                (None, message, reason)
            }
            Err(InventoryWafError::Other(message)) => (None, message, Value::Null),
        };

        let conn = cloud_connection_id
            .and_then(|cid| conn_by_id.get(&cid))
            .map(|&idx| &connections[idx]);

        let prop_name = cloud_properties
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let display_name = match &waf {
            Some(w) if !w.name.is_empty() => w.name.as_str(),
            _ if !prop_name.is_empty() => prop_name,
            _ => res_name.as_str(),
        };
        let is_cloud_front =
            cloud_properties.get("Scope").and_then(Value::as_str) == Some("CLOUDFRONT");
        let addrs = client_addresses(
            waf.as_ref().map(|w| w.kind),
            waf.as_ref()
                .and_then(|w| w.cloud_armor_policy_type.as_deref()),
        );
        let is_picked = waf
            .as_ref()
            .is_some_and(|w| picked.contains(&w.waf_id.to_lowercase()));

        candidates.push(json!({
            "cloudResourceId": id.to_string(),
            "cloudProvider": cloud_provider,
            "kind": waf.as_ref().map(|w| json!(w.kind.as_str())).unwrap_or(Value::Null),
            "name": display_name,
            "region": cloud_region,
            "accountId": cloud_account_id,
            "isCloudFront": is_cloud_front,
            "cloudArmorPolicyType": waf.as_ref().and_then(|w| w.cloud_armor_policy_type.as_deref()).map(|s| json!(s)).unwrap_or(Value::Null),
            "clientAddresses": addrs,
            "connectionId": conn.map(|c| c.id.to_string()).unwrap_or_default(),
            "connectionName": conn.map(|c| c.name.as_str()).unwrap_or(""),
            "isBlockingOn": conn.is_some_and(|c| c.is_blocking_on),
            "isListed": waf.is_some(),
            "refusal": refusal,
            "refusalReason": refusal_reason,
            "isPicked": is_picked,
        }));
    }

    let conns_json: Vec<Value> = connections
        .into_iter()
        .map(|c| {
            json!({
                "_id": c.id.to_string(),
                "name": c.name,
                "provider": c.provider,
                "isBlockingOn": c.is_blocking_on,
            })
        })
        .collect();

    Ok(axum::response::IntoResponse::into_response(Json(json!({
        "candidates": candidates,
        "connections": conns_json,
    }))))
}

/// `POST /api/security-block-cloud-waf/check-access`
pub async fn post_check_access(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Option<Json<Value>>,
) -> Response {
    let (project_id, pool) = match authorize_cloud_waf_write(&state, &headers).await {
        Ok(v) => v,
        Err(refused) => return refused,
    };
    let run = async move {
        let body_obj = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));
        let cloud_resource_id = body_obj
            .get("cloudResourceId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
            .ok_or_else(|| PlatformError::Thrown {
                code: ExceptionCode::BadDataException,
                message: "Pick the policy to check.".to_string(),
            })?;
        let clouds = clouds_of(&state)?;
        let ctx = make_ctx(&state, &pool, clouds);
        let access = service::check_access(&ctx, project_id, cloud_resource_id)
            .await
            .map_err(map_service_error)?;

        let checks: Vec<Value> = access
            .checks
            .into_iter()
            .map(|c| {
                json!({
                    "permission": c.permission,
                    "isGranted": c.is_granted,
                })
            })
            .collect();

        Ok::<Response, PlatformError>(
            Json(json!({
                "checks": checks,
                "isGranted": access.is_granted,
                "command": access.command,
                "shell": access.shell,
            }))
            .into_response(),
        )
    };
    match run.await {
        Ok(resp) => resp,
        Err(err) => err.into_response(),
    }
}

/// `POST /api/security-block-cloud-waf/:cloudWafId/check`
pub async fn post_check(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(cloud_waf_id): Path<String>,
) -> Response {
    let (project_id, pool) = match authorize_cloud_waf_write(&state, &headers).await {
        Ok(v) => v,
        Err(refused) => return refused,
    };
    let run = async move {
        let waf_id = parse_cloud_waf_id(&cloud_waf_id)?;
        let clouds = clouds_of(&state)?;
        let ctx = make_ctx(&state, &pool, clouds);
        let checked = service::check(&ctx, project_id, waf_id)
            .await
            .map_err(map_service_error)?;
        Ok::<Response, PlatformError>(
            Json(json!({
                "cloudWaf": checked.to_api_json(),
            }))
            .into_response(),
        )
    };
    match run.await {
        Ok(resp) => resp,
        Err(err) => err.into_response(),
    }
}

/// `POST /api/security-block-cloud-waf/:cloudWafId/put-back`
pub async fn post_put_back(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(cloud_waf_id): Path<String>,
) -> Response {
    let (project_id, pool) = match authorize_cloud_waf_write(&state, &headers).await {
        Ok(v) => v,
        Err(refused) => return refused,
    };
    let run = async move {
        let waf_id = parse_cloud_waf_id(&cloud_waf_id)?;
        let clouds = clouds_of(&state)?;
        let ctx = make_ctx(&state, &pool, clouds);
        let updated = service::put_back(&ctx, project_id, waf_id)
            .await
            .map_err(map_service_error)?;
        Ok::<Response, PlatformError>(
            Json(json!({
                "cloudWaf": updated.to_api_json(),
            }))
            .into_response(),
        )
    };
    match run.await {
        Ok(resp) => resp,
        Err(err) => err.into_response(),
    }
}

/// `POST /api/security-block-cloud-waf/:cloudWafId/remove`
pub async fn post_remove(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(cloud_waf_id): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    let (project_id, pool) = match authorize_cloud_waf_write(&state, &headers).await {
        Ok(v) => v,
        Err(refused) => return refused,
    };
    let run = async move {
        let waf_id = parse_cloud_waf_id(&cloud_waf_id)?;
        let keep_in_cloud = body
            .as_ref()
            .and_then(|Json(v)| v.get("keepInCloud"))
            .and_then(Value::as_bool)
            == Some(true);
        let clouds = clouds_of(&state)?;
        let ctx = make_ctx(&state, &pool, clouds);
        let left_in_cloud = service::remove(&ctx, project_id, waf_id, keep_in_cloud)
            .await
            .map_err(map_service_error)?;
        let left_json: Vec<Value> = left_in_cloud.iter().map(|item| item.to_json()).collect();
        Ok::<Response, PlatformError>(
            Json(json!({
                "removed": true,
                "leftInCloud": left_json,
            }))
            .into_response(),
        )
    };
    match run.await {
        Ok(resp) => resp,
        Err(err) => err.into_response(),
    }
}

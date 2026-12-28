//! PostgreSQL-backed OAuth client/grant/token store and MCP audit log store.

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_base_api::SsoEvidence;
use ou_db_pg::reads_with_delete::ReadsWithDelete;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{CreateBy, DeleteBy, PgRow as ServicePgRow, PgServiceConfig, SqlxPgExecutor};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::oauth::{
    ClientAuthMethod, McpOAuthScope, McpOAuthStore, McpOAuthTokenType, OAuthGrantRecord,
    RegisteredOAuthClient, RevocationActor, StoredOAuthToken,
};
use crate::server::{McpAuditEntry, McpAuditStore};

/// Default global permissions granted to project API keys (matching `ou-base-api`).
use super::*;

// ============================================================================
// 5. PgMcpOAuthStore (McpOAuthStore -> "McpOAuthClient" / "McpOAuthGrant" / "McpOAuthToken")
// ============================================================================

/// Inserts the initial authorization code row into `"McpOAuthToken"` inside the
/// same transaction as `PgService::create_with("McpOAuthGrant", ...)`.
#[derive(Debug)]
struct InsertAuthCodeToken {
    grant_uuid: Uuid,
    token_type: &'static str,
    token_hash: String,
    expires_at: DateTime<Utc>,
    code_challenge: Option<String>,
    redirect_uri: Option<String>,
}

#[async_trait]
impl WritesWithRecord for InsertAuthCodeToken {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &ServicePgRow,
        _after: &ServicePgRow,
    ) -> Result<(), DbError> {
        let token_id = Uuid::new_v4();
        sqlx::query(
            r#"
            INSERT INTO "McpOAuthToken" (
                _id,
                version,
                "mcpOAuthGrantId",
                "tokenType",
                "tokenHash",
                "expiresAt",
                "codeChallenge",
                "redirectUri"
            )
            VALUES ($1, 1, $2, $3, $4, $5, $6, $7)
            "#,
        )
        .bind(token_id)
        .bind(self.grant_uuid)
        .bind(self.token_type)
        .bind(&self.token_hash)
        .bind(self.expires_at)
        .bind(self.code_challenge.as_deref())
        .bind(self.redirect_uri.as_deref())
        .execute(connection)
        .await
        .map_err(|e| {
            DbError::Database(format!(
                "failed to insert McpOAuthToken (authorization_code): {e}"
            ))
        })?;
        Ok(())
    }
}

/// Soft-deletes all `"McpOAuthToken"` rows belonging to one revoked grant inside
/// the same transaction as `PgService::delete_by("McpOAuthGrant", ...)`.
#[derive(Debug)]
struct RevokeGrantTokens {
    grant_uuid: Uuid,
    now: DateTime<Utc>,
}

#[async_trait]
impl ReadsWithDelete for RevokeGrantTokens {
    async fn before(&self, _connection: &mut PgConnection) -> Result<(), DbError> {
        Ok(())
    }

    async fn after(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        sqlx::query(
            r#"
            UPDATE "McpOAuthToken"
            SET "deletedAt" = COALESCE("deletedAt", $2),
                "updatedAt" = NOW()
            WHERE "mcpOAuthGrantId" = $1
            "#,
        )
        .bind(self.grant_uuid)
        .bind(self.now)
        .execute(connection)
        .await
        .map_err(|e| DbError::Database(format!("failed to revoke McpOAuthToken rows: {e}")))?;
        Ok(())
    }
}

/// Captures live earlier grant IDs before `PgService::delete_by` soft-deletes
/// them and soft-deletes all of their `"McpOAuthToken"` rows in the same
/// transaction (`McpOAuthGrantService.revokeEarlierGrantsOfClient`).
#[derive(Debug)]
struct RevokeEarlierGrantTokens {
    user_uuid: Uuid,
    project_uuid: Uuid,
    client_id: String,
    except_grant_uuid: Uuid,
    now: DateTime<Utc>,
    captured: Mutex<Vec<Uuid>>,
}

#[async_trait]
impl ReadsWithDelete for RevokeEarlierGrantTokens {
    async fn before(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let earlier: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT _id
            FROM "McpOAuthGrant"
            WHERE "userId" = $1
              AND "projectId" = $2
              AND "clientId" = $3
              AND _id <> $4
              AND "deletedAt" IS NULL
            FOR UPDATE
            "#,
        )
        .bind(self.user_uuid)
        .bind(self.project_uuid)
        .bind(&self.client_id)
        .bind(self.except_grant_uuid)
        .fetch_all(connection)
        .await
        .map_err(|e| {
            DbError::Database(format!("failed to query earlier McpOAuthGrant rows: {e}"))
        })?;
        *self.captured.lock() = earlier;
        Ok(())
    }

    async fn after(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let ids = self.captured.lock().clone();
        if ids.is_empty() {
            return Ok(());
        }
        sqlx::query(
            r#"
            UPDATE "McpOAuthToken"
            SET "deletedAt" = COALESCE("deletedAt", $2),
                "updatedAt" = NOW()
            WHERE "mcpOAuthGrantId" = ANY($1)
            "#,
        )
        .bind(&ids)
        .bind(self.now)
        .execute(connection)
        .await
        .map_err(|e| {
            DbError::Database(format!("failed to revoke earlier McpOAuthToken rows: {e}"))
        })?;
        Ok(())
    }
}

/// PostgreSQL-backed [`McpOAuthStore`] over Node's `"McpOAuthClient"`, `"McpOAuthGrant"`,
/// and `"McpOAuthToken"` tables.
#[derive(Debug, Clone)]
pub struct PgMcpOAuthStore {
    pool: PgPool,
    service: Arc<PgService>,
}

impl PgMcpOAuthStore {
    /// Creates a PostgreSQL MCP OAuth store backed by `pool` and a default [`PgService`].
    pub fn new(pool: PgPool) -> Self {
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = Arc::new(PgService::new(executor, PgServiceConfig::without_key()));
        Self { pool, service }
    }

    /// Creates a PostgreSQL MCP OAuth store backed by `pool` and `service`, so
    /// grant creation and revocation emit project audit-log entries through the
    /// server's [`PgService`] pipeline.
    pub fn with_service(pool: PgPool, service: Arc<PgService>) -> Self {
        Self { pool, service }
    }

    /// Returns the underlying PostgreSQL connection pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

#[async_trait]
impl McpOAuthStore for PgMcpOAuthStore {
    async fn insert_client(
        &self,
        client: &RegisteredOAuthClient,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let client_uuid = Uuid::parse_str(&client.client_id)
            .map_err(|_| format!("invalid client UUID '{}'", client.client_id))?;
        let redirect_uris_json = Value::Array(
            client
                .redirect_uris
                .iter()
                .map(|uri| Value::String(uri.clone()))
                .collect(),
        );
        let client_name = truncate_chars(&client.client_name, MAX_OAUTH_NAME_LEN);
        let client_uri = client.client_uri.as_deref().map(|u| truncate_chars(u, 500));

        sqlx::query(
            r#"
            INSERT INTO "McpOAuthClient" (
                _id,
                version,
                "clientName",
                "clientUri",
                "redirectUris",
                "tokenEndpointAuthMethod",
                "clientSecretHash",
                "lastUsedAt"
            )
            VALUES ($1, 1, $2, $3, $4, $5, $6, $7)
            "#,
        )
        .bind(client_uuid)
        .bind(client_name)
        .bind(client_uri)
        .bind(redirect_uris_json)
        .bind(client.token_endpoint_auth_method.as_db_str())
        .bind(client.client_secret_hash.as_deref())
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to insert McpOAuthClient: {e}"))?;

        Ok(())
    }

    async fn find_client(&self, client_id: &str) -> Result<Option<RegisteredOAuthClient>, String> {
        let Ok(client_uuid) = Uuid::parse_str(client_id.trim()) else {
            // Non-UUID client_id (e.g. CIMD HTTPS URL) is never in McpOAuthClient.
            return Ok(None);
        };
        let row: Option<(Uuid, String, Option<String>, Value, String, Option<String>)> =
            sqlx::query_as(
                r#"
                SELECT
                    _id,
                    "clientName",
                    "clientUri",
                    "redirectUris",
                    "tokenEndpointAuthMethod",
                    "clientSecretHash"
                FROM "McpOAuthClient"
                WHERE _id = $1
                  AND "deletedAt" IS NULL
                "#,
            )
            .bind(client_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("failed to query McpOAuthClient: {e}"))?;

        let Some((id, client_name, client_uri, redirect_uris_val, auth_method_str, secret_hash)) =
            row
        else {
            return Ok(None);
        };

        let redirect_uris: Vec<String> = redirect_uris_val
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let token_endpoint_auth_method =
            ClientAuthMethod::parse_db_str(&auth_method_str).unwrap_or(ClientAuthMethod::None);

        Ok(Some(RegisteredOAuthClient {
            client_id: id.to_string(),
            client_name,
            client_uri,
            redirect_uris,
            token_endpoint_auth_method,
            client_secret_hash: secret_hash,
            is_cimd: false,
        }))
    }

    async fn touch_client_last_used(
        &self,
        client_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let Ok(client_uuid) = Uuid::parse_str(client_id.trim()) else {
            return Ok(());
        };
        let threshold = now - chrono::Duration::days(1);
        sqlx::query(
            r#"
            UPDATE "McpOAuthClient"
            SET "lastUsedAt" = $2,
                "updatedAt" = $2
            WHERE _id = $1
              AND "deletedAt" IS NULL
              AND ("lastUsedAt" IS NULL OR "lastUsedAt" < $3)
            "#,
        )
        .bind(client_uuid)
        .bind(now)
        .bind(threshold)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to touch McpOAuthClient.lastUsedAt: {e}"))?;
        Ok(())
    }

    /// The grant is pending until its client collects the tokens, so it lapses with the code
    /// (`createPendingGrant`); collecting them, and every refresh, moves its end on. Written
    /// through `PgService::create_with` so the project audit log records who approved the client,
    /// with the initial authorization code inserted in the same transaction.
    async fn create_grant_with_code(
        &self,
        grant: &OAuthGrantRecord,
        code_hash: &str,
        code: &StoredOAuthToken,
        _now: DateTime<Utc>,
    ) -> Result<(), String> {
        let grant_uuid = Uuid::parse_str(&grant.grant_id)
            .map_err(|_| format!("invalid grant UUID '{}'", grant.grant_id))?;
        let project_uuid = Uuid::parse_str(&grant.project_id)
            .map_err(|_| format!("invalid project UUID '{}'", grant.project_id))?;
        let user_uuid = Uuid::parse_str(&grant.user_id)
            .map_err(|_| format!("invalid user UUID '{}'", grant.user_id))?;
        let table = find_table("McpOAuthGrant")
            .ok_or_else(|| "missing McpOAuthGrant table descriptor".to_string())?;
        let sso = grant.sso.as_ref();
        let scope_str = McpOAuthScope::format_list(&grant.scopes);
        let grant_name = truncate_chars(&grant.client_name, MAX_OAUTH_NAME_LEN);
        let client_id = truncate_chars(&grant.client_id, 500);
        let resource = truncate_chars(&grant.resource, 500);

        let mut data = Map::new();
        data.insert("_id".to_string(), Value::String(grant_uuid.to_string()));
        data.insert(
            "projectId".to_string(),
            Value::String(project_uuid.to_string()),
        );
        data.insert("userId".to_string(), Value::String(user_uuid.to_string()));
        data.insert("name".to_string(), Value::String(grant_name));
        data.insert("clientId".to_string(), Value::String(client_id));
        data.insert("scope".to_string(), Value::String(scope_str));
        data.insert("resource".to_string(), Value::String(resource));
        data.insert(
            "expiresAt".to_string(),
            Value::String(code.expires_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        if let Some(sso) = sso {
            data.insert(
                "ssoProviderType".to_string(),
                Value::String(sso.provider_type.clone()),
            );
            if let Some(provider_id) = sso
                .provider_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id).ok())
            {
                data.insert(
                    "ssoProviderId".to_string(),
                    Value::String(provider_id.to_string()),
                );
            }
            data.insert(
                "ssoExpiresAt".to_string(),
                Value::String(sso.expires_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }

        let mut props = InteractionProps::root();
        props.user_id = Some(user_uuid.to_string());
        props.user_type = UserType::User;
        props.tenant_id = Some(project_uuid.to_string());

        let mut create_by = CreateBy::new(data, props);
        create_by.writes.push(Arc::new(InsertAuthCodeToken {
            grant_uuid,
            token_type: code.token_type.as_db_str(),
            token_hash: code_hash.to_string(),
            expires_at: code.expires_at,
            code_challenge: code.code_challenge.clone(),
            redirect_uri: code.redirect_uri.clone(),
        }));

        self.service
            .create_with(table, create_by)
            .await
            .map_err(|e| format!("failed to insert McpOAuthGrant: {e}"))?;

        Ok(())
    }

    async fn find_live_token(
        &self,
        token_hash: &str,
        token_type: McpOAuthTokenType,
    ) -> Result<Option<(StoredOAuthToken, OAuthGrantRecord)>, String> {
        let row = sqlx::query(
            r#"
            SELECT
                t."tokenType",
                t."redirectUri",
                t."codeChallenge",
                t."expiresAt",
                t."consumedAt",
                g._id,
                g."clientId",
                g.name,
                g."userId",
                g."projectId",
                g.scope,
                g.resource,
                g."ssoProviderType",
                g."ssoProviderId",
                g."ssoExpiresAt",
                g."createdAt"
            FROM "McpOAuthToken" t
            INNER JOIN "McpOAuthGrant" g
                ON g._id = t."mcpOAuthGrantId"
            WHERE t."tokenHash" = $1
              AND t."tokenType" = $2
              AND t."deletedAt" IS NULL
              AND g."deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(token_hash)
        .bind(token_type.as_db_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("failed to query McpOAuthToken: {e}"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let read = || -> Result<(StoredOAuthToken, OAuthGrantRecord), sqlx::Error> {
            let grant = read_grant(&row)?;
            let raw_type: String = row.try_get("tokenType")?;
            let token = StoredOAuthToken {
                token_type: McpOAuthTokenType::parse_db_str(&raw_type).unwrap_or(token_type),
                grant_id: grant.grant_id.clone(),
                redirect_uri: row.try_get("redirectUri")?,
                code_challenge: row.try_get("codeChallenge")?,
                expires_at: row.try_get("expiresAt")?,
                consumed_at: row.try_get("consumedAt")?,
                revoked: false,
            };
            Ok((token, grant))
        };
        read()
            .map(Some)
            .map_err(|e| format!("failed to read McpOAuthToken: {e}"))
    }

    async fn consume_auth_code(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let res = sqlx::query(
            r#"
            UPDATE "McpOAuthToken"
            SET "consumedAt" = $2,
                "updatedAt" = NOW()
            WHERE "tokenHash" = $1
              AND "tokenType" = 'authorization_code'
              AND "consumedAt" IS NULL
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(token_hash)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to consume McpOAuthToken auth code: {e}"))?;

        Ok(res.rows_affected() > 0)
    }

    async fn delete_expired_token(&self, token_hash: &str) -> Result<(), String> {
        sqlx::query(
            r#"
            UPDATE "McpOAuthToken"
            SET "deletedAt" = NOW(),
                "updatedAt" = NOW()
            WHERE "tokenHash" = $1
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(token_hash)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to delete expired McpOAuthToken: {e}"))?;
        Ok(())
    }

    async fn issue_token_pair(
        &self,
        grant_id: &str,
        claim_refresh_hash: Option<&str>,
        access_hash: &str,
        access_expires_at: DateTime<Utc>,
        refresh_hash: &str,
        refresh_expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<OAuthGrantRecord>, String> {
        let Ok(grant_uuid) = Uuid::parse_str(grant_id.trim()) else {
            return Ok(None);
        };

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| format!("failed to begin issue_token_pair transaction: {e}"))?;

        let grant_row = sqlx::query(
            r#"
            SELECT _id, "clientId", name, "userId", "projectId", scope, resource,
                "ssoProviderType", "ssoProviderId", "ssoExpiresAt", "createdAt"
            FROM "McpOAuthGrant"
            WHERE _id = $1
              AND "deletedAt" IS NULL
            FOR UPDATE
            "#,
        )
        .bind(grant_uuid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| format!("failed to lock McpOAuthGrant: {e}"))?;

        let Some(grant_row) = grant_row else {
            tx.rollback()
                .await
                .map_err(|e| format!("failed to rollback transaction: {e}"))?;
            return Ok(None);
        };
        let grant =
            read_grant(&grant_row).map_err(|e| format!("failed to read McpOAuthGrant: {e}"))?;

        sqlx::query(
            r#"
            UPDATE "McpOAuthGrant"
            SET "activatedAt" = COALESCE("activatedAt", $2),
                "lastUsedAt" = $2,
                "expiresAt" = GREATEST("expiresAt", $3),
                "updatedAt" = NOW()
            WHERE _id = $1
            "#,
        )
        .bind(grant_uuid)
        .bind(now)
        .bind(refresh_expires_at)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to update McpOAuthGrant: {e}"))?;

        if let Some(refresh_to_claim) = claim_refresh_hash {
            sqlx::query(
                r#"
                UPDATE "McpOAuthToken"
                SET "consumedAt" = COALESCE("consumedAt", $2),
                    "updatedAt" = NOW()
                WHERE "tokenHash" = $1
                  AND "deletedAt" IS NULL
                "#,
            )
            .bind(refresh_to_claim)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("failed to mark refresh token consumed: {e}"))?;
        }

        let access_id = Uuid::new_v4();
        sqlx::query(
            r#"
            INSERT INTO "McpOAuthToken" (
                _id,
                version,
                "mcpOAuthGrantId",
                "tokenType",
                "tokenHash",
                "expiresAt"
            )
            VALUES ($1, 1, $2, 'access_token', $3, $4)
            "#,
        )
        .bind(access_id)
        .bind(grant_uuid)
        .bind(access_hash)
        .bind(access_expires_at)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to insert access token: {e}"))?;

        let refresh_id = Uuid::new_v4();
        sqlx::query(
            r#"
            INSERT INTO "McpOAuthToken" (
                _id,
                version,
                "mcpOAuthGrantId",
                "tokenType",
                "tokenHash",
                "expiresAt"
            )
            VALUES ($1, 1, $2, 'refresh_token', $3, $4)
            "#,
        )
        .bind(refresh_id)
        .bind(grant_uuid)
        .bind(refresh_hash)
        .bind(refresh_expires_at)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to insert refresh token: {e}"))?;

        tx.commit()
            .await
            .map_err(|e| format!("failed to commit issue_token_pair transaction: {e}"))?;

        Ok(Some(grant))
    }

    async fn revoke_grant_family(
        &self,
        grant_id: &str,
        now: DateTime<Utc>,
        actor: Option<&RevocationActor>,
    ) -> Result<(), String> {
        let Ok(grant_uuid) = Uuid::parse_str(grant_id.trim()) else {
            return Ok(());
        };
        let table = find_table("McpOAuthGrant")
            .ok_or_else(|| "missing McpOAuthGrant table descriptor".to_string())?;
        let mut props = InteractionProps::root();
        if let Some(actor) = actor {
            if !actor.user_id.trim().is_empty() {
                props.user_id = Some(actor.user_id.clone());
                props.user_type = UserType::User;
            }
            if !actor.project_id.trim().is_empty() {
                props.tenant_id = Some(actor.project_id.clone());
            }
            if !actor.grant_id.trim().is_empty() {
                props.mcp_oauth_grant_id = Some(actor.grant_id.clone());
            }
            if !actor.client_name.trim().is_empty() {
                props.mcp_client_name = Some(actor.client_name.clone());
            }
        }
        let mut delete_by = DeleteBy::by_id(grant_uuid, props);
        delete_by
            .reads
            .push(Arc::new(RevokeGrantTokens { grant_uuid, now }));
        self.service
            .delete_by(table, delete_by)
            .await
            .map_err(|e| format!("failed to revoke McpOAuthGrant: {e}"))?;
        Ok(())
    }

    async fn revoke_earlier_grants(
        &self,
        grant: &OAuthGrantRecord,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let user_uuid = Uuid::parse_str(grant.user_id.trim())
            .map_err(|_| format!("invalid user UUID '{}'", grant.user_id))?;
        let project_uuid = Uuid::parse_str(grant.project_id.trim())
            .map_err(|_| format!("invalid project UUID '{}'", grant.project_id))?;
        let grant_uuid = Uuid::parse_str(grant.grant_id.trim())
            .map_err(|_| format!("invalid grant UUID '{}'", grant.grant_id))?;
        let table = find_table("McpOAuthGrant")
            .ok_or_else(|| "missing McpOAuthGrant table descriptor".to_string())?;
        let mut query = Map::new();
        query.insert("userId".to_string(), Value::String(user_uuid.to_string()));
        query.insert(
            "projectId".to_string(),
            Value::String(project_uuid.to_string()),
        );
        query.insert(
            "clientId".to_string(),
            Value::String(grant.client_id.clone()),
        );
        query.insert(
            "_id".to_string(),
            json!({ "_type": "NotEqual", "value": grant_uuid.to_string() }),
        );
        let mut delete_by = DeleteBy::new(query, InteractionProps::root());
        delete_by.reads.push(Arc::new(RevokeEarlierGrantTokens {
            user_uuid,
            project_uuid,
            client_id: grant.client_id.clone(),
            except_grant_uuid: grant_uuid,
            now,
            captured: Mutex::new(Vec::new()),
        }));
        self.service
            .delete_by(table, delete_by)
            .await
            .map_err(|e| format!("failed to revoke earlier McpOAuthGrant rows: {e}"))?;
        Ok(())
    }
}

/// The grant a row of `"McpOAuthGrant"` holds. An SSO sign-in whose provider or end is not
/// written down is none (`McpOAuthGrantAccess.getSsoEvidence`); the grant's own creation is when
/// it was copied.
fn read_grant(row: &PgRow) -> Result<OAuthGrantRecord, sqlx::Error> {
    let provider_type: Option<String> = row.try_get("ssoProviderType")?;
    let provider_id: Option<Uuid> = row.try_get("ssoProviderId")?;
    let sso_expires_at: Option<DateTime<Utc>> = row.try_get("ssoExpiresAt")?;
    let captured_at: Option<DateTime<Utc>> = row.try_get("createdAt")?;
    let scope: String = row.try_get("scope")?;
    Ok(OAuthGrantRecord {
        grant_id: row.try_get::<Uuid, _>("_id")?.to_string(),
        client_id: row.try_get("clientId")?,
        client_name: row.try_get("name")?,
        user_id: row.try_get::<Uuid, _>("userId")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        scopes: McpOAuthScope::parse_list(&scope).0,
        resource: row.try_get("resource")?,
        sso: provider_type
            .filter(|kind| !kind.is_empty())
            .zip(sso_expires_at)
            .map(|(provider_type, expires_at)| SsoEvidence {
                provider_type,
                provider_id: provider_id.map(|id| id.to_string()),
                expires_at,
                captured_at,
            }),
        revoked: false,
    })
}

// ============================================================================
// 6. PgMcpAuditStore (McpAuditStore -> PostgreSQL ou_mcp_audit_log)
// ============================================================================

/// PostgreSQL-backed [`McpAuditStore`] persisting MCP tool invocations to `ou_mcp_audit_log`.
#[derive(Debug, Clone)]
pub struct PgMcpAuditStore {
    pool: PgPool,
}

impl PgMcpAuditStore {
    /// Creates a PostgreSQL MCP audit store backed by `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Ensures the `ou_mcp_audit_log` table and index exist (idempotent).
    pub async fn ensure_schema(&self) -> Result<(), String> {
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS ou_mcp_audit_log (
                id uuid PRIMARY KEY,
                "timestamp" timestamptz NOT NULL,
                tool_name text NOT NULL,
                project_id text,
                user_id text,
                mcp_client_id text,
                mcp_client_name text,
                success boolean NOT NULL
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to create ou_mcp_audit_log table: {e}"))?;

        sqlx::query(
            r#"
            CREATE INDEX IF NOT EXISTS idx_ou_mcp_audit_log_project_ts
            ON ou_mcp_audit_log (project_id, "timestamp" DESC)
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to create ou_mcp_audit_log index: {e}"))?;

        Ok(())
    }
}

#[async_trait]
impl McpAuditStore for PgMcpAuditStore {
    async fn record(&self, entry: &McpAuditEntry) -> Result<(), String> {
        sqlx::query(
            r#"
            INSERT INTO ou_mcp_audit_log (
                id,
                "timestamp",
                tool_name,
                project_id,
                user_id,
                mcp_client_id,
                mcp_client_name,
                success
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(entry.timestamp)
        .bind(&entry.tool_name)
        .bind(entry.project_id.as_deref())
        .bind(entry.user_id.as_deref())
        .bind(entry.mcp_client_id.as_deref())
        .bind(entry.mcp_client_name.as_deref())
        .bind(entry.success)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to insert ou_mcp_audit_log row: {e}"))?;
        Ok(())
    }

    async fn list(
        &self,
        project_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<McpAuditEntry>, String> {
        let lim = i64::try_from(limit.clamp(1, 1_000)).unwrap_or(100);
        #[allow(clippy::type_complexity)]
        let rows: Vec<(
            DateTime<Utc>,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            bool,
        )> = match project_id {
            Some(pid) => sqlx::query_as(
                r#"
                    SELECT
                        "timestamp",
                        tool_name,
                        project_id,
                        user_id,
                        mcp_client_id,
                        mcp_client_name,
                        success
                    FROM ou_mcp_audit_log
                    WHERE project_id = $1
                    ORDER BY "timestamp" DESC
                    LIMIT $2
                    "#,
            )
            .bind(pid)
            .bind(lim)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("failed to list ou_mcp_audit_log rows: {e}"))?,
            None => sqlx::query_as(
                r#"
                    SELECT
                        "timestamp",
                        tool_name,
                        project_id,
                        user_id,
                        mcp_client_id,
                        mcp_client_name,
                        success
                    FROM ou_mcp_audit_log
                    ORDER BY "timestamp" DESC
                    LIMIT $1
                    "#,
            )
            .bind(lim)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("failed to list ou_mcp_audit_log rows: {e}"))?,
        };

        Ok(rows
            .into_iter()
            .map(
                |(
                    timestamp,
                    tool_name,
                    project_id,
                    user_id,
                    mcp_client_id,
                    mcp_client_name,
                    success,
                )| McpAuditEntry {
                    timestamp,
                    tool_name,
                    project_id,
                    user_id,
                    mcp_client_id,
                    mcp_client_name,
                    success,
                },
            )
            .collect())
    }
}

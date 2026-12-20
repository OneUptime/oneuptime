//! PostgreSQL-backed OAuth client/grant/token store and MCP audit log store.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_base_api::SsoEvidence;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::PgPool;
use uuid::Uuid;

use crate::oauth::{
    ClientAuthMethod, McpOAuthScope, McpOAuthStore, McpOAuthTokenType, OAuthGrantRecord,
    RegisteredOAuthClient, StoredOAuthToken,
};
use crate::server::{McpAuditEntry, McpAuditStore};

/// Default global permissions granted to project API keys (matching `ou-base-api`).
use super::*;

// ============================================================================
// 5. PgMcpOAuthStore (McpOAuthStore -> "McpOAuthClient" / "McpOAuthGrant" / "McpOAuthToken")
// ============================================================================

/// PostgreSQL-backed [`McpOAuthStore`] over Node's `"McpOAuthClient"`, `"McpOAuthGrant"`,
/// and `"McpOAuthToken"` tables.
#[derive(Debug, Clone)]
pub struct PgMcpOAuthStore {
    pool: PgPool,
}

impl PgMcpOAuthStore {
    /// Creates a PostgreSQL MCP OAuth store backed by `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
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

    /// The grant is pending until its client collects the tokens, so it lapses with the code
    /// (`createPendingGrant`); collecting them, and every refresh, moves its end on.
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
        let sso = grant.sso.as_ref();
        let scope_str = McpOAuthScope::format_list(&grant.scopes);
        let grant_name = truncate_chars(&grant.client_name, MAX_OAUTH_NAME_LEN);
        let client_id = truncate_chars(&grant.client_id, 500);
        let resource = truncate_chars(&grant.resource, 500);

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| format!("failed to begin OAuth grant transaction: {e}"))?;

        sqlx::query(
            r#"
            INSERT INTO "McpOAuthGrant" (
                _id,
                version,
                "projectId",
                "userId",
                name,
                "clientId",
                scope,
                resource,
                "expiresAt",
                "ssoProviderType",
                "ssoProviderId",
                "ssoExpiresAt"
            )
            VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            "#,
        )
        .bind(grant_uuid)
        .bind(project_uuid)
        .bind(user_uuid)
        .bind(grant_name)
        .bind(client_id)
        .bind(scope_str)
        .bind(resource)
        .bind(code.expires_at)
        .bind(sso.map(|sso| sso.provider_type.as_str()))
        .bind(sso.and_then(|sso| Uuid::parse_str(sso.provider_id.as_deref()?).ok()))
        .bind(sso.map(|sso| sso.expires_at))
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to insert McpOAuthGrant: {e}"))?;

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
        .bind(grant_uuid)
        .bind(code.token_type.as_db_str())
        .bind(code_hash)
        .bind(code.expires_at)
        .bind(code.code_challenge.as_deref())
        .bind(code.redirect_uri.as_deref())
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to insert McpOAuthToken (authorization_code): {e}"))?;

        tx.commit()
            .await
            .map_err(|e| format!("failed to commit OAuth grant transaction: {e}"))?;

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

    async fn revoke_grant_family(&self, grant_id: &str, now: DateTime<Utc>) -> Result<(), String> {
        let Ok(grant_uuid) = Uuid::parse_str(grant_id.trim()) else {
            return Ok(());
        };
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| format!("failed to begin revoke_grant_family transaction: {e}"))?;

        sqlx::query(
            r#"
            UPDATE "McpOAuthGrant"
            SET "deletedAt" = COALESCE("deletedAt", $2),
                "updatedAt" = NOW()
            WHERE _id = $1
            "#,
        )
        .bind(grant_uuid)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to revoke McpOAuthGrant: {e}"))?;

        sqlx::query(
            r#"
            UPDATE "McpOAuthToken"
            SET "deletedAt" = COALESCE("deletedAt", $2),
                "updatedAt" = NOW()
            WHERE "mcpOAuthGrantId" = $1
            "#,
        )
        .bind(grant_uuid)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to revoke McpOAuthToken rows: {e}"))?;

        tx.commit()
            .await
            .map_err(|e| format!("failed to commit revoke_grant_family transaction: {e}"))?;

        Ok(())
    }

    async fn revoke_earlier_grants(
        &self,
        grant: &OAuthGrantRecord,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let earlier: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT _id
            FROM "McpOAuthGrant"
            WHERE "userId" = $1::uuid
              AND "projectId" = $2::uuid
              AND "clientId" = $3
              AND _id <> $4::uuid
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(&grant.user_id)
        .bind(&grant.project_id)
        .bind(&grant.client_id)
        .bind(&grant.grant_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("failed to query earlier McpOAuthGrant rows: {e}"))?;
        for grant_id in earlier {
            self.revoke_grant_family(&grant_id.to_string(), now).await?;
        }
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

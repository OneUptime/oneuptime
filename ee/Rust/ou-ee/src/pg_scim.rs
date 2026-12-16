//! PostgreSQL-backed SCIM 2.0 store & HTTP routers for Project SCIM, StatusPage SCIM
//! (with full Schemas, ResourceTypes, and Bulk parity), OAuth 2.0 token issuance, and
//! dual-secret rotation.
//!
//! Reads and writes Node's exact tables: `ProjectSCIM`, `StatusPageSCIM`, `ProjectSCIMUser`,
//! `User`, `Team`, `TeamMember`, `StatusPagePrivateUser`, `StatusPagePrivateUserSession`,
//! and `Project`.

use ou_auth::sso_provider_writes::ProviderTeamGrantHooks;
use ou_db_pg::grant_ceiling::SsoProviderKind;
use crate::billing::BillingMailer;
use crate::caller::{thrown, with_callers, Caller, EeAuth, Session, NOT_YOUR_PROJECTS_DATA};
use crate::license::{EnterpriseFeature, LicenseProvider};
use crate::scim::{
    bad_token_request, callers_project, evaluate_below_plan_scim, extract_scim_account_email,
    extract_scim_account_name, extract_scim_phone_number, generate_scim_client_secret,
    hash_scim_bearer_token, hyphenated_uuid, is_same_scim_name, is_stored_bearer_hash,
    listed_member_ids, may_update, merge_scim_user_attributes, paginate_scim_list,
    parse_oauth_token_params, parse_scim_filter, parse_scim_json_body, plan_scim_group_patch,
    read_bulk_request, read_scim_access_token, requested_user_active,
    revoke_previous_secret_response, rotate_secret_response, rotated_secret_columns, scim_answer,
    scim_deleted, scim_error_response, scim_group_patch_below_plan, scim_json_response,
    scim_resource_types_json, scim_schemas_json, scim_service_provider_config_json,
    scim_unauthorized, sign_scim_access_token, token_client_credentials, token_response,
    unanswered_user_filter, BelowPlanDecision, BulkAction, BulkDone, BulkOperation,
    ScimBearerVerifyOutcome, ScimConnectionConfig, ScimConnectionType, ScimFailure, ScimFilterTerm,
    ScimGroupPatchAction, ScimGroupRecord, ScimUpdateBelowPlan, ScimUserRecord,
    ACCESS_TOKEN_SECRET_ENDED, BEARER_REQUIRED, INVALID_CLIENT, NO_CONNECTION_TAKES_THEM,
    PROJECT_GROUP_NOT_FOUND, PROJECT_USER_NOT_FOUND, SCIM_BULK_RESPONSE_SCHEMA, SCIM_GROUP_SCHEMA,
    SCIM_MAX_BODY_BYTES, SCIM_UNAVAILABLE_MESSAGE, SCIM_USER_SCHEMA, SERVER_ERROR,
    UNASSIGNED_TEAM_NAME,
};
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Extension, Router};
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::crypto_tokens::{PasswordHash, TokenSigningKey};
use ou_auth::default_notification_settings::{
    seed_default_notification_settings_for_user,
    seed_default_notification_settings_for_user_all_projects,
};
use ou_auth::leave_cleanup::cleanup_user_on_project_leave;
use ou_auth::oidc::is_valid_email;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, HookRegistryError, ModelHooks, OnCreate,
    OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use parking_lot::RwLock;
use serde::Deserialize;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Table name for Project SCIM connections.
pub const PROJECT_SCIM_TABLE: &str = "ProjectSCIM";

/// Table name for Status Page SCIM connections.
pub const STATUS_PAGE_SCIM_TABLE: &str = "StatusPageSCIM";

/// Node's refusal when `autoProvisionUsers` is disabled on a Project SCIM connection.
pub const PROJECT_AUTO_PROVISION_DISABLED: &str = "Auto-provisioning is disabled for this project";

/// Node's refusal when `autoDeprovisionUsers` is disabled on a Project SCIM connection.
pub const PROJECT_AUTO_DEPROVISION_DISABLED: &str =
    "Auto-deprovisioning is disabled for this project";

/// Node's refusal when `autoProvisionUsers` is disabled on a Status Page SCIM connection.
pub const STATUS_PAGE_AUTO_PROVISION_DISABLED: &str =
    "Auto-provisioning is disabled for this status page";

/// Node's refusal when `autoDeprovisionUsers` is disabled on a Status Page SCIM connection.
pub const STATUS_PAGE_AUTO_DEPROVISION_DISABLED: &str =
    "Auto-deprovisioning is disabled for this status page";

/// Loaded SCIM connection row from `"ProjectSCIM"` or `"StatusPageSCIM"`.
#[derive(Debug, Clone)]
pub struct PgScimConnection {
    /// Core credentials & below-plan posture.
    pub config: ScimConnectionConfig,
    /// Owning project UUID.
    pub project_id: Uuid,
    /// Owning status page UUID (for `StatusPageSCIM` only).
    pub status_page_id: Option<Uuid>,
    /// Whether `POST /Users` is allowed for this connection.
    pub auto_provision_users: bool,
    /// Whether `DELETE /Users` and deactivation team/session removal are allowed.
    pub auto_deprovision_users: bool,
    /// Whether SCIM push groups manage team membership (`ProjectSCIM.enablePushGroups`).
    pub enable_push_groups: bool,
    /// Default team IDs linked via `"ProjectScimTeam"` (used when `!enable_push_groups`).
    pub default_team_ids: Vec<Uuid>,
}

/// PostgreSQL store for Project SCIM and StatusPage SCIM provisioning.
#[derive(Clone)]
pub struct PgScimStore {
    pool: PgPool,
    is_billing_enabled: bool,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    mailer: Option<Arc<dyn BillingMailer>>,
    dashboard_url: String,
}

/// Full SCIM User resource row rendered with RFC 7643 attributes & metadata (`#14489` #3, #12).
#[derive(Debug, Clone)]
pub(crate) struct PgScimUserView {
    pub(crate) record: ScimUserRecord,
    pub(crate) external_id: Option<String>,
    pub(crate) email: String,
    pub(crate) scim_attributes: Map<String, Value>,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

impl fmt::Debug for PgScimStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgScimStore")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .finish_non_exhaustive()
    }
}

type ProjectScimConnRow = (
    Uuid,
    Uuid,
    String,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<bool>,
    Option<bool>,
    Option<bool>,
    Option<String>,
);

type StatusPageScimConnRow = (
    Uuid,
    Uuid,
    Uuid,
    String,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<bool>,
    Option<bool>,
    Option<String>,
);

type TeamCandidateRow = (Uuid, String, Option<bool>, Option<DateTime<Utc>>);

/// Sanitized SCIM log entry persisted to `"ProjectSCIMLog"` or `"StatusPageSCIMLog"`.
#[derive(Debug)]
struct ScimLogEntry<'a> {
    operation_type: &'a str,
    status: &'a str,
    status_message: &'a str,
    http_method: &'a str,
    request_path: String,
    http_status_code: i32,
    affected_user_email: Option<String>,
    affected_group_name: Option<String>,
    request_body: Option<&'a Value>,
    response_body: Option<&'a Value>,
}

fn is_sensitive_scim_log_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "password",
        "bearertoken",
        "bearer_token",
        "authorization",
        "token",
        "secret",
        "apikey",
        "api_key",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Redacts sensitive credential keys inside SCIM log JSON (`SCIMLogger.ts`).
pub(crate) fn sanitize_scim_log_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    if is_sensitive_scim_log_key(k) {
                        (k.clone(), Value::String("[REDACTED]".to_string()))
                    } else {
                        (k.clone(), sanitize_scim_log_value(v))
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_scim_log_value).collect()),
        other => other.clone(),
    }
}

fn extract_bearer_token_input(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Object(map) => map
            .get("value")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string()),
        _ => None,
    }
}

/// `ModelHooks` for `"ProjectSCIM"` and `"StatusPageSCIM"` (`ProjectSCIMService.ts` /
/// `StatusPageSCIMService.ts` + `PresentedKey.toStoredHash`): auto-generates 32 random
/// bytes (64 hex chars) when `bearerToken` is omitted, stores only its `sha256$<hex>` hash
/// at rest, returns the plaintext token once on create via `CarryForward`, and hashes any
/// newly written `bearerToken` on update.
pub struct ScimBearerTokenHooks {
    encryption_secret: Arc<RwLock<String>>,
}

impl fmt::Debug for ScimBearerTokenHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScimBearerTokenHooks")
            .finish_non_exhaustive()
    }
}

impl ScimBearerTokenHooks {
    /// Creates SCIM bearer-token model hooks backed by the shared encryption secret cell.
    pub fn new(encryption_secret: Arc<RwLock<String>>) -> Self {
        Self { encryption_secret }
    }

    fn current_secret(&self) -> String {
        let guard = self.encryption_secret.read();
        if guard.is_empty() {
            "secret".to_string()
        } else {
            guard.clone()
        }
    }
}

#[async_trait]
impl ModelHooks for ScimBearerTokenHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let provided = create_by
            .data
            .get("bearerToken")
            .and_then(extract_bearer_token_input)
            .filter(|s| !s.is_empty());
        let raw = provided.unwrap_or_else(generate_scim_client_secret);
        if is_stored_bearer_hash(&raw) {
            create_by
                .data
                .insert("bearerToken".to_string(), Value::String(raw));
            return Ok(OnCreate::new(create_by));
        }
        let secret = self.current_secret();
        let hashed = hash_scim_bearer_token(&raw, &secret);
        create_by
            .data
            .insert("bearerToken".to_string(), Value::String(hashed));
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(raw),
        ))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(plain) = on_create.carry_forward.take::<String>() {
            created.insert("bearerToken".to_string(), Value::String(plain));
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(raw) = update_by
            .data
            .get("bearerToken")
            .and_then(extract_bearer_token_input)
            .filter(|s| !s.is_empty() && !is_stored_bearer_hash(s))
        {
            let secret = self.current_secret();
            let hashed = hash_scim_bearer_token(&raw, &secret);
            update_by
                .data
                .insert("bearerToken".to_string(), Value::String(hashed));
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Registers `ProjectSCIM` and `StatusPageSCIM` bearer-token hashing hooks.
pub fn register_scim_model_hooks(
    registry: &mut PgHookRegistry,
    encryption_secret: Arc<RwLock<String>>,
) -> Result<(), HookRegistryError> {
    let hooks: Arc<dyn ModelHooks> = Arc::new(ScimBearerTokenHooks::new(encryption_secret));
    registry.register(PROJECT_SCIM_TABLE, Arc::clone(&hooks))?;
    // A SCIM connection can add people to any team of its project, Owners included: only
    // someone who may hand on every permission saves one (Node's `SsoProviderTeamGrant`).
    registry.register_additional(
        PROJECT_SCIM_TABLE,
        Arc::new(ProviderTeamGrantHooks::new(SsoProviderKind::Scim)),
    )?;
    registry.register(STATUS_PAGE_SCIM_TABLE, hooks)
}

fn is_plan_below_scim(is_billing_enabled: bool, plan_name: Option<&str>) -> bool {
    if !is_billing_enabled {
        return false;
    }
    !matches!(plan_name, Some("Scale" | "Enterprise"))
}

fn db_fail(err: sqlx::Error) -> ScimFailure {
    tracing::error!(%err, "SCIM PostgreSQL query failed");
    ScimFailure::internal("SCIM storage query failed")
}

fn parse_uuid_or_not_found(raw: &str, detail: &str) -> Result<Uuid, ScimFailure> {
    hyphenated_uuid(raw).ok_or_else(|| ScimFailure::not_found(detail))
}

fn slug_for(prefix: &str, id: Uuid) -> String {
    format!("{prefix}-{}", id.simple())
}

/// Trims and caps an IdP display name to `max_chars` (`50` for `"User".name`, `100` for
/// `"TeamMember"."inviteeName"`).
fn cap_scim_name(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let trimmed = raw?.trim();
    let kept: String = trimmed.chars().take(max_chars).collect();
    let kept = kept.trim();
    (!kept.is_empty()).then(|| kept.to_string())
}

impl PgScimStore {
    /// Creates a new PostgreSQL SCIM store.
    pub fn new(pool: PgPool, is_billing_enabled: bool) -> Self {
        Self {
            pool,
            is_billing_enabled,
            encryption_secret: "secret".to_string(),
            previous_encryption_secret: None,
            mailer: None,
            dashboard_url: String::new(),
        }
    }

    /// Configures current and optional previous `ENCRYPTION_SECRET` values used to verify
    /// Node `PresentedKey.toStoredHash` (`sha256$<hex>`) bearer tokens.
    #[must_use]
    pub fn with_encryption_secrets(mut self, current: String, previous: Option<String>) -> Self {
        if !current.is_empty() {
            self.encryption_secret = current;
        }
        self.previous_encryption_secret = previous.filter(|p| !p.is_empty());
        self
    }

    /// Configures mailer + public URL for hosted `InviteMember` emails (`#14489` #8) and
    /// Status Page SCIM welcome/set-password emails (`#14489` #11).
    #[must_use]
    pub fn with_mailer(mut self, mailer: Arc<dyn BillingMailer>, dashboard_url: String) -> Self {
        self.mailer = Some(mailer);
        self.dashboard_url = dashboard_url.trim_end_matches('/').to_string();
        self
    }

    /// Active encryption secret used for SCIM bearer token hashing.
    pub fn encryption_secret(&self) -> &str {
        &self.encryption_secret
    }

    /// Optional previous encryption secret during key rotation.
    pub fn previous_encryption_secret(&self) -> Option<&str> {
        self.previous_encryption_secret.as_deref()
    }

    /// Rehashes a bearer token matched under `ENCRYPTION_SECRET_PREVIOUS` (or legacy format)
    /// into the current `ENCRYPTION_SECRET` and clears `"EncryptionSecretPendingRehash"` (`#14489` #9).
    pub async fn rehash_bearer_token(
        &self,
        scim_id: Uuid,
        is_status_page: bool,
        previous_stored: &str,
        presented: &str,
    ) -> Result<(), sqlx::Error> {
        let new_hash = hash_scim_bearer_token(presented, &self.encryption_secret);
        let (table, sql) = if is_status_page {
            (
                STATUS_PAGE_SCIM_TABLE,
                r#"UPDATE "StatusPageSCIM" SET "bearerToken" = $2, "updatedAt" = NOW()
                   WHERE _id = $1 AND "bearerToken" = $3 AND "deletedAt" IS NULL"#,
            )
        } else {
            (
                PROJECT_SCIM_TABLE,
                r#"UPDATE "ProjectSCIM" SET "bearerToken" = $2, "updatedAt" = NOW()
                   WHERE _id = $1 AND "bearerToken" = $3 AND "deletedAt" IS NULL"#,
            )
        };
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(scim_id)
            .bind(&new_hash)
            .bind(previous_stored)
            .execute(&self.pool)
            .await?;
        sqlx::query(
            r#"DELETE FROM "EncryptionSecretPendingRehash"
               WHERE "credentialTable" = $1 AND "credentialColumn" = 'bearerToken' AND "credentialId" = $2"#,
        )
        .bind(table)
        .bind(scim_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Repairs existing SCIM-provisioned `"User"` rows that were created unverified or without
    /// a generated password, verifying them and seeding default notification rules (`#14489` #1).
    pub async fn repair_unverified_scim_users(&self) -> Result<u64, sqlx::Error> {
        let user_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT u._id
               FROM "User" u
               JOIN "ProjectSCIMUser" su ON su."userId" = u._id AND su."deletedAt" IS NULL
               WHERE u."deletedAt" IS NULL AND COALESCE(u."isEmailVerified", false) = false"#,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut repaired = 0u64;
        for uid in user_ids {
            let salt = PasswordHash::generate_salt();
            let pw_hash =
                PasswordHash::hash(&Uuid::new_v4().to_string(), &salt, &self.encryption_secret)
                    .unwrap_or_default();
            sqlx::query(
                r#"UPDATE "User"
                   SET "isEmailVerified" = true,
                       password = COALESCE(password, $2),
                       "passwordSalt" = COALESCE("passwordSalt", $3),
                       "isPasswordGenerated" = CASE WHEN password IS NULL THEN true ELSE "isPasswordGenerated" END,
                       "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(uid)
            .bind(&pw_hash)
            .bind(&salt)
            .execute(&self.pool)
            .await?;
            seed_default_notification_settings_for_user_all_projects(&self.pool, uid).await?;
            repaired += 1;
        }
        Ok(repaired)
    }

    /// Loads one `"ProjectSCIM"` connection joined with its `"Project"."planName"`
    /// and configured default teams from `"ProjectScimTeam"`.
    pub async fn find_project_connection(
        &self,
        scim_id: Uuid,
    ) -> Result<Option<PgScimConnection>, sqlx::Error> {
        let row: Option<ProjectScimConnRow> = sqlx::query_as(
            r#"SELECT s._id, s."projectId", s."bearerToken",
                      s."oauthClientSecretHash", s."oauthClientSecretExpiresAt",
                      s."oauthPreviousClientSecretHash", s."oauthPreviousClientSecretExpiresAt",
                      s."autoProvisionUsers", s."autoDeprovisionUsers", s."enablePushGroups",
                      p."planName"
               FROM "ProjectSCIM" s
               JOIN "Project" p ON p._id = s."projectId" AND p."deletedAt" IS NULL
               WHERE s._id = $1 AND s."deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(scim_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some((
            id,
            project_id,
            bearer,
            cur_hash,
            cur_exp,
            prev_hash,
            prev_exp,
            auto_provision,
            auto_deprovision,
            enable_push_groups,
            plan_name,
        )) = row
        else {
            return Ok(None);
        };

        let default_team_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT pst."teamId"
               FROM "ProjectScimTeam" pst
               JOIN "Team" t ON t._id = pst."teamId"
                            AND t."projectId" = $2
                            AND t."deletedAt" IS NULL
               WHERE pst."projectScimId" = $1"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(Some(PgScimConnection {
            config: ScimConnectionConfig {
                id,
                scope_id: project_id.to_string(),
                below_plan: is_plan_below_scim(self.is_billing_enabled, plan_name.as_deref()),
                project_plan: plan_name,
                bearer_token_hash: Some(bearer),
                oauth_client_secret_hash: cur_hash,
                oauth_client_secret_expires_at: cur_exp,
                oauth_previous_client_secret_hash: prev_hash,
                oauth_previous_client_secret_expires_at: prev_exp,
            },
            project_id,
            status_page_id: None,
            auto_provision_users: auto_provision.unwrap_or(false),
            auto_deprovision_users: auto_deprovision.unwrap_or(false),
            enable_push_groups: enable_push_groups.unwrap_or(false),
            default_team_ids,
        }))
    }

    /// Loads one `"StatusPageSCIM"` connection joined with its `"Project"."planName"`.
    pub async fn find_status_page_connection(
        &self,
        scim_id: Uuid,
    ) -> Result<Option<PgScimConnection>, sqlx::Error> {
        let row: Option<StatusPageScimConnRow> = sqlx::query_as(
            r#"SELECT s._id, s."projectId", s."statusPageId", s."bearerToken",
                      s."oauthClientSecretHash", s."oauthClientSecretExpiresAt",
                      s."oauthPreviousClientSecretHash", s."oauthPreviousClientSecretExpiresAt",
                      s."autoProvisionUsers", s."autoDeprovisionUsers",
                      p."planName"
               FROM "StatusPageSCIM" s
               JOIN "Project" p ON p._id = s."projectId" AND p."deletedAt" IS NULL
               WHERE s._id = $1 AND s."deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(scim_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(
            |(
                id,
                project_id,
                status_page_id,
                bearer,
                cur_hash,
                cur_exp,
                prev_hash,
                prev_exp,
                auto_provision,
                auto_deprovision,
                plan_name,
            )| PgScimConnection {
                config: ScimConnectionConfig {
                    id,
                    scope_id: project_id.to_string(),
                    below_plan: is_plan_below_scim(self.is_billing_enabled, plan_name.as_deref()),
                    project_plan: plan_name,
                    bearer_token_hash: Some(bearer),
                    oauth_client_secret_hash: cur_hash,
                    oauth_client_secret_expires_at: cur_exp,
                    oauth_previous_client_secret_hash: prev_hash,
                    oauth_previous_client_secret_expires_at: prev_exp,
                },
                project_id,
                status_page_id: Some(status_page_id),
                auto_provision_users: auto_provision.unwrap_or(false),
                auto_deprovision_users: auto_deprovision.unwrap_or(false),
                enable_push_groups: false,
                default_team_ids: Vec::new(),
            },
        ))
    }

    /// Loads either a Project or StatusPage connection by ID.
    pub async fn find_connection(
        &self,
        scim_id: Uuid,
        is_status_page: bool,
    ) -> Result<Option<PgScimConnection>, sqlx::Error> {
        if is_status_page {
            self.find_status_page_connection(scim_id).await
        } else {
            self.find_project_connection(scim_id).await
        }
    }

    /// Finds either a Project SCIM or StatusPage SCIM connection by ID.
    pub async fn find_any_connection(
        &self,
        id: Uuid,
    ) -> Result<Option<(ScimConnectionType, PgScimConnection)>, sqlx::Error> {
        if let Some(c) = self.find_project_connection(id).await? {
            return Ok(Some((ScimConnectionType::Project, c)));
        }
        Ok(self
            .find_status_page_connection(id)
            .await?
            .map(|c| (ScimConnectionType::StatusPage, c)))
    }

    /// Persists rotated OAuth client secret hashes/expiries on `"ProjectSCIM"` or `"StatusPageSCIM"`.
    pub async fn save_oauth_secrets(
        &self,
        conn: &ScimConnectionConfig,
        is_status_page: bool,
    ) -> Result<(), sqlx::Error> {
        let sql = if is_status_page {
            r#"UPDATE "StatusPageSCIM"
               SET "oauthClientSecretHash" = $2,
                   "oauthClientSecretExpiresAt" = $3,
                   "oauthPreviousClientSecretHash" = $4,
                   "oauthPreviousClientSecretExpiresAt" = $5,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#
        } else {
            r#"UPDATE "ProjectSCIM"
               SET "oauthClientSecretHash" = $2,
                   "oauthClientSecretExpiresAt" = $3,
                   "oauthPreviousClientSecretHash" = $4,
                   "oauthPreviousClientSecretExpiresAt" = $5,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#
        };
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(conn.id)
            .bind(&conn.oauth_client_secret_hash)
            .bind(conn.oauth_client_secret_expires_at)
            .bind(&conn.oauth_previous_client_secret_hash)
            .bind(conn.oauth_previous_client_secret_expires_at)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Ensures the auto-managed `"Unassigned"` team exists for `project_id` and returns its ID.
    async fn ensure_unassigned_team(&self, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
        let existing: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "Team"
               WHERE "projectId" = $1 AND name = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(UNASSIGNED_TEAM_NAME)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(id) = existing {
            return Ok(id);
        }
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team"
               (_id, version, "projectId", name, slug,
                "isPermissionsEditable", "isTeamDeleteable", "isTeamEditable")
               VALUES ($1, 1, $2, $3, $4, false, false, false)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(UNASSIGNED_TEAM_NAME)
        .bind(slug_for("unassigned", id))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Reads the non-Unassigned team IDs that `user_id` belongs to in `project_id`.
    async fn real_group_ids_for_user(
        &self,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<BTreeSet<String>, sqlx::Error> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT tm."teamId"
               FROM "TeamMember" tm
               JOIN "Team" t ON t._id = tm."teamId" AND t."deletedAt" IS NULL
               WHERE tm."projectId" = $1
                 AND tm."userId" = $2
                 AND tm."deletedAt" IS NULL
                 AND tm."teamId" IS NOT NULL
                 AND t.name <> $3"#,
        )
        .bind(project_id)
        .bind(user_id)
        .bind(UNASSIGNED_TEAM_NAME)
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.into_iter().map(|u| u.to_string()).collect())
    }

    /// Returns `true` when SCIM should auto-accept a new team membership for `user_id`
    /// (`ProjectSCIMAccountPolicy.addUserToTeam`): always on self-hosted; on Cloud only when
    /// the user already holds at least one accepted membership in `project_id`.
    async fn should_accept_membership(
        &self,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        if !self.is_billing_enabled {
            return Ok(true);
        }
        sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $1
                     AND "userId" = $2
                     AND "hasAcceptedInvitation" = true
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Returns `true` when this project manages `user_id` (`ProjectSCIMAccountPolicy.isAccountManagedByProject`):
    /// non-master-admin, accepted in `project_id`, and no membership in any other project.
    async fn may_change_user_name(
        &self,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "User" u
                   WHERE u._id = $2
                     AND u."deletedAt" IS NULL
                     AND COALESCE(u."isMasterAdmin", false) = false
               )
               AND EXISTS(
                   SELECT 1 FROM "TeamMember" tm
                   WHERE tm."projectId" = $1
                     AND tm."userId" = $2
                     AND tm."hasAcceptedInvitation" = true
                     AND tm."deletedAt" IS NULL
               )
               AND NOT EXISTS(
                   SELECT 1 FROM "TeamMember" tm
                   WHERE tm."projectId" <> $1
                     AND tm."userId" = $2
                     AND tm."deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Resolves the `TeamMember.inviteeName` to attach on creation: explicit IdP `displayName`
    /// first, otherwise any existing `inviteeName` in `project_id` or `User.name`.
    async fn resolve_invitee_name(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        provided: Option<&str>,
    ) -> Result<Option<String>, sqlx::Error> {
        if let Some(name) = cap_scim_name(provided, 100) {
            return Ok(Some(name));
        }
        let stored: Option<String> = sqlx::query_scalar(
            r#"SELECT COALESCE(
                   (SELECT "inviteeName" FROM "TeamMember"
                    WHERE "projectId" = $1 AND "userId" = $2
                      AND "inviteeName" IS NOT NULL AND "deletedAt" IS NULL
                    LIMIT 1),
                   (SELECT name FROM "User"
                    WHERE _id = $2 AND "deletedAt" IS NULL
                    LIMIT 1)
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        Ok(cap_scim_name(stored.as_deref(), 100))
    }

    /// Enforces `Project.seatLimit` (`> 0`) before adding a new person to `project_id` (`#14489` #7).
    async fn assert_project_seat_available(
        &self,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), ScimFailure> {
        let already_in_project: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
        .map_err(db_fail)?;
        if already_in_project {
            return Ok(());
        }
        let seat_limit: Option<i32> = sqlx::query_scalar(
            r#"SELECT "seatLimit" FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?
        .flatten();
        if let Some(limit) = seat_limit.filter(|&l| l > 0) {
            let distinct_users: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(DISTINCT "userId") FROM "TeamMember"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_fail)?;
            if distinct_users >= i64::from(limit) {
                return Err(ScimFailure::bad_request(
                    "This project has reached its seat limit. Upgrade the plan or increase the seat limit to add more users.",
                ));
            }
        }
        Ok(())
    }

    /// Enforces self-hosted Enterprise license `userLimit` before creating a new `"User"` (`#14489` #7).
    async fn assert_enterprise_user_limit(
        &self,
        license: &LicenseProvider,
    ) -> Result<(), ScimFailure> {
        if self.is_billing_enabled {
            return Ok(());
        }
        let user_limit = license
            .get_snapshot(Utc::now())
            .await
            .user_limit
            .filter(|&l| l > 0);
        if let Some(limit) = user_limit {
            let active_users: i64 =
                sqlx::query_scalar(r#"SELECT COUNT(*) FROM "User" WHERE "deletedAt" IS NULL"#)
                    .fetch_one(&self.pool)
                    .await
                    .map_err(db_fail)?;
            if active_users >= limit as i64 {
                return Err(ScimFailure::bad_request(&format!(
                    "Enterprise license user limit ({limit}) has been reached."
                )));
            }
        }
        Ok(())
    }

    /// Removes `user_id` from the specified `team_ids` only, preserving manual/other team
    /// memberships and refusing to remove the last member of any team with
    /// `"shouldHaveAtLeastOneMember" = true` unless `skip_last_member_guard` is set (`#14489` #5).
    async fn remove_user_from_teams_guarded(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        team_ids: &[Uuid],
        skip_last_member_guard: bool,
    ) -> Result<(), sqlx::Error> {
        for &team_id in team_ids {
            if !skip_last_member_guard {
                let needs_member: bool = sqlx::query_scalar(
                    r#"SELECT COALESCE("shouldHaveAtLeastOneMember", false)
                       FROM "Team"
                       WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(team_id)
                .bind(project_id)
                .fetch_optional(&self.pool)
                .await?
                .unwrap_or(false);
                if needs_member {
                    let count: i64 = sqlx::query_scalar(
                        r#"SELECT COUNT(DISTINCT "userId") FROM "TeamMember"
                           WHERE "projectId" = $1 AND "teamId" = $2 AND "deletedAt" IS NULL"#,
                    )
                    .bind(project_id)
                    .bind(team_id)
                    .fetch_one(&self.pool)
                    .await?;
                    if count <= 1 {
                        continue;
                    }
                }
            }
            sqlx::query(
                r#"UPDATE "TeamMember"
                   SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(team_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    async fn ensure_team_membership(
        &self,
        project_id: Uuid,
        team_id: Uuid,
        user_id: Uuid,
        invitee_name: Option<&str>,
    ) -> Result<(), ScimFailure> {
        let exists: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "TeamMember"
               WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;
        if exists.is_some() {
            return Ok(());
        }
        self.assert_project_seat_available(project_id, user_id)
            .await?;
        let had_any_membership: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
        .map_err(db_fail)?;
        let accept = self
            .should_accept_membership(project_id, user_id)
            .await
            .map_err(db_fail)?;
        let resolved_name = self
            .resolve_invitee_name(project_id, user_id, invitee_name)
            .await
            .map_err(db_fail)?;
        let accepted_at = accept.then(Utc::now);
        sqlx::query(
            r#"INSERT INTO "TeamMember"
               (_id, version, "teamId", "projectId", "userId",
                "hasAcceptedInvitation", "invitationAcceptedAt", "inviteeName")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(team_id)
        .bind(project_id)
        .bind(user_id)
        .bind(accept)
        .bind(accepted_at)
        .bind(resolved_name.as_deref())
        .execute(&self.pool)
        .await
        .map_err(db_fail)?;
        if accept {
            seed_default_notification_settings_for_user(&self.pool, project_id, user_id)
                .await
                .map_err(db_fail)?;
        } else if self.is_billing_enabled && !had_any_membership {
            // Hosted first invitation into the project: send InviteMember email (#14489 #8).
            if let Some(mailer) = &self.mailer {
                let (to_email, project_name): (String, String) = sqlx::query_as(
                    r#"SELECT u.email, COALESCE(p.name, 'OneUptime')
                       FROM "User" u
                       JOIN "Project" p ON p._id = $2 AND p."deletedAt" IS NULL
                       WHERE u._id = $1 AND u."deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(user_id)
                .bind(project_id)
                .fetch_one(&self.pool)
                .await
                .map_err(db_fail)?;
                let sign_in_url = format!("{}/accounts", self.dashboard_url);
                let mut vars = Map::new();
                vars.insert(
                    "projectName".to_string(),
                    Value::String(project_name.clone()),
                );
                vars.insert(
                    "registerLink".to_string(),
                    Value::String(sign_in_url.clone()),
                );
                vars.insert("signInLink".to_string(), Value::String(sign_in_url));
                let _ = mailer
                    .send_template(
                        &to_email,
                        &format!("You have been invited to {project_name}"),
                        "InviteMember.hbs",
                        vars,
                        Some(project_id),
                    )
                    .await;
            }
        }
        Ok(())
    }

    /// Reconciles a user's membership in `"Unassigned"` based on whether they have any real groups.
    async fn reconcile_unassigned_membership(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        invitee_name: Option<&str>,
    ) -> Result<(), ScimFailure> {
        let real = self
            .real_group_ids_for_user(project_id, user_id)
            .await
            .map_err(db_fail)?;
        let unassigned_id = self
            .ensure_unassigned_team(project_id)
            .await
            .map_err(db_fail)?;
        if real.is_empty() {
            self.ensure_team_membership(project_id, unassigned_id, user_id, invitee_name)
                .await?;
        } else {
            sqlx::query(
                r#"UPDATE "TeamMember"
                   SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(unassigned_id)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db_fail)?;
        }
        Ok(())
    }

    /// Best-effort insert into `"ProjectSCIMLog"` or `"StatusPageSCIMLog"` (`SCIMLogger.ts`).
    async fn record_scim_log(&self, conn: &PgScimConnection, entry: ScimLogEntry<'_>) {
        let now_iso = Utc::now().to_rfc3339();
        let mut payload = Map::new();
        payload.insert("timestamp".into(), Value::String(now_iso.clone()));
        payload.insert("executedAt".into(), Value::String(now_iso));
        if let Some(req) = entry.request_body {
            payload.insert("request".into(), sanitize_scim_log_value(req));
        }
        if let Some(resp) = entry.response_body {
            payload.insert("response".into(), sanitize_scim_log_value(resp));
        }
        let log_body = Value::Object(payload).to_string();
        let result = if let Some(status_page_id) = conn.status_page_id {
            sqlx::query(
                r#"INSERT INTO "StatusPageSCIMLog"
                   (_id, version, "projectId", "statusPageId", "statusPageScimId",
                    "operationType", status, "statusMessage", "logBody",
                    "httpMethod", "requestPath", "httpStatusCode", "affectedUserEmail")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)"#,
            )
            .bind(Uuid::new_v4())
            .bind(conn.project_id)
            .bind(status_page_id)
            .bind(conn.config.id)
            .bind(entry.operation_type)
            .bind(entry.status)
            .bind(entry.status_message)
            .bind(&log_body)
            .bind(entry.http_method)
            .bind(&entry.request_path)
            .bind(entry.http_status_code)
            .bind(entry.affected_user_email.as_deref())
            .execute(&self.pool)
            .await
        } else {
            sqlx::query(
                r#"INSERT INTO "ProjectSCIMLog"
                   (_id, version, "projectId", "projectScimId",
                    "operationType", status, "statusMessage", "logBody",
                    "httpMethod", "requestPath", "httpStatusCode",
                    "affectedUserEmail", "affectedGroupName")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)"#,
            )
            .bind(Uuid::new_v4())
            .bind(conn.project_id)
            .bind(conn.config.id)
            .bind(entry.operation_type)
            .bind(entry.status)
            .bind(entry.status_message)
            .bind(&log_body)
            .bind(entry.http_method)
            .bind(&entry.request_path)
            .bind(entry.http_status_code)
            .bind(entry.affected_user_email.as_deref())
            .bind(entry.affected_group_name.as_deref())
            .execute(&self.pool)
            .await
        };
        if let Err(err) = result {
            tracing::warn!("SCIM log persistence failed: {err}");
        }
    }

    /// Renders a full RFC 7643 SCIM User JSON object from stored attributes + metadata (`#14489` #12).
    pub(crate) fn render_user_view(base_url: &str, view: &PgScimUserView) -> Value {
        let mut obj = Map::new();
        obj.insert("schemas".into(), serde_json::json!([SCIM_USER_SCHEMA]));
        obj.insert("id".into(), Value::String(view.record.id.clone()));
        if let Some(ext) = &view.external_id {
            obj.insert("externalId".into(), Value::String(ext.clone()));
        }
        obj.insert(
            "userName".into(),
            Value::String(view.record.user_name.clone()),
        );
        if let Some(name_val) = view.scim_attributes.get("name") {
            obj.insert("name".into(), name_val.clone());
        }
        obj.insert(
            "displayName".into(),
            Value::String(view.record.display_name.clone()),
        );
        if let Some(emails_val) = view.scim_attributes.get("emails") {
            obj.insert("emails".into(), emails_val.clone());
        } else {
            obj.insert(
                "emails".into(),
                serde_json::json!([{ "value": view.email, "primary": true }]),
            );
        }
        if let Some(phones_val) = view.scim_attributes.get("phoneNumbers") {
            obj.insert("phoneNumbers".into(), phones_val.clone());
        }
        obj.insert("active".into(), Value::Bool(view.record.active));
        obj.insert(
            "meta".into(),
            serde_json::json!({
                "resourceType": "User",
                "created": view.created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                "lastModified": view.updated_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                "location": format!("{base_url}/Users/{}", view.record.id),
            }),
        );
        Value::Object(obj)
    }

    /// Renders a full RFC 7643 SCIM Group JSON object with member `display` and `$ref` (`#14489` #12).
    pub(crate) async fn render_group_json(
        &self,
        base_url: &str,
        g: &ScimGroupRecord,
    ) -> Result<Value, ScimFailure> {
        let member_uuids: Vec<Uuid> = g
            .members
            .iter()
            .filter_map(|id| hyphenated_uuid(id))
            .collect();
        let display_by_id: HashMap<Uuid, String> = if member_uuids.is_empty() {
            HashMap::new()
        } else {
            let rows: Vec<(Uuid, Option<String>, String)> = sqlx::query_as(
                r#"SELECT _id, name, email FROM "User" WHERE _id = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&member_uuids)
            .fetch_all(&self.pool)
            .await
            .map_err(db_fail)?;
            rows.into_iter()
                .map(|(id, name, email)| {
                    let label = name.filter(|n| !n.trim().is_empty()).unwrap_or(email);
                    (id, label)
                })
                .collect()
        };
        let members: Vec<Value> = g
            .members
            .iter()
            .map(|id| {
                let mut m = Map::new();
                m.insert("value".into(), Value::String(id.clone()));
                if let Some(display) = hyphenated_uuid(id).and_then(|u| display_by_id.get(&u)) {
                    m.insert("display".into(), Value::String(display.clone()));
                }
                m.insert(
                    "$ref".into(),
                    Value::String(format!("{base_url}/Users/{id}")),
                );
                Value::Object(m)
            })
            .collect();
        Ok(serde_json::json!({
            "schemas": [SCIM_GROUP_SCHEMA],
            "id": g.id,
            "displayName": g.display_name,
            "members": members,
            "meta": {
                "resourceType": "Group",
                "location": format!("{base_url}/Groups/{}", g.id),
            }
        }))
    }

    /// Lists Project SCIM users matching `terms` (with case-sensitive `externalId` match, `#14489` #12).
    pub(crate) async fn list_project_users(
        &self,
        conn: &PgScimConnection,
        terms: &[ScimFilterTerm],
    ) -> Result<Vec<PgScimUserView>, ScimFailure> {
        type ScimUserRow = (
            Uuid,
            Option<String>,
            Option<String>,
            bool,
            Option<Value>,
            DateTime<Utc>,
            DateTime<Utc>,
            String,
            Option<String>,
        );
        let rows: Vec<ScimUserRow> = sqlx::query_as(
            r#"SELECT su."userId", su."userName", su."externalId", su."isActive",
                          su."scimAttributes", su."createdAt", su."updatedAt",
                          u.email, u.name
                   FROM "ProjectSCIMUser" su
                   JOIN "User" u ON u._id = su."userId" AND u."deletedAt" IS NULL
                   WHERE su."projectScimId" = $1 AND su."deletedAt" IS NULL
                   ORDER BY su."createdAt" ASC"#,
        )
        .bind(conn.config.id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_fail)?;

        let mut out = Vec::new();
        for (
            user_id,
            scim_user_name,
            external_id,
            is_active,
            scim_attrs_val,
            created_at,
            updated_at,
            email,
            display_name,
        ) in rows
        {
            let user_name = scim_user_name.unwrap_or_else(|| email.clone());
            let id_str = user_id.to_string();
            let matches = terms.iter().all(|term| {
                let raw_expected = term
                    .value
                    .as_str()
                    .map_or_else(|| term.value.to_string(), ToString::to_string);
                match term.attribute.as_str() {
                    "username" => user_name.eq_ignore_ascii_case(&raw_expected),
                    "id" => id_str.eq_ignore_ascii_case(&raw_expected),
                    // RFC 7643 §3.1: externalId is caseExact (#14489 #12).
                    _ => {
                        term.attribute == "externalid"
                            && external_id.as_deref() == Some(raw_expected.as_str())
                    }
                }
            });
            if !matches {
                continue;
            }
            let groups = self
                .real_group_ids_for_user(conn.project_id, user_id)
                .await
                .map_err(db_fail)?;
            let scim_attributes = scim_attrs_val
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let resolved_display =
                extract_scim_account_name(&Value::Object(scim_attributes.clone()))
                    .or(display_name)
                    .unwrap_or_else(|| user_name.clone());
            out.push(PgScimUserView {
                record: ScimUserRecord {
                    id: id_str,
                    display_name: resolved_display,
                    user_name,
                    active: is_active,
                    groups,
                },
                external_id,
                email,
                scim_attributes,
                created_at,
                updated_at,
            });
        }
        Ok(out)
    }

    /// Reads one Project SCIM user by `user_id`.
    pub(crate) async fn get_project_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
    ) -> Result<PgScimUserView, ScimFailure> {
        let user_id = parse_uuid_or_not_found(user_id_raw, PROJECT_USER_NOT_FOUND)?;
        type OneScimUserRow = (
            Option<String>,
            Option<String>,
            bool,
            Option<Value>,
            DateTime<Utc>,
            DateTime<Utc>,
            String,
            Option<String>,
        );
        let row: Option<OneScimUserRow> = sqlx::query_as(
            r#"SELECT su."userName", su."externalId", su."isActive", su."scimAttributes",
                      su."createdAt", su."updatedAt", u.email, u.name
               FROM "ProjectSCIMUser" su
               JOIN "User" u ON u._id = su."userId" AND u."deletedAt" IS NULL
               WHERE su."projectScimId" = $1 AND su."userId" = $2 AND su."deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(conn.config.id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;
        let Some((
            scim_user_name,
            external_id,
            is_active,
            scim_attrs_val,
            created_at,
            updated_at,
            email,
            display_name,
        )) = row
        else {
            return Err(ScimFailure::not_found(PROJECT_USER_NOT_FOUND));
        };
        let user_name = scim_user_name.unwrap_or_else(|| email.clone());
        let groups = self
            .real_group_ids_for_user(conn.project_id, user_id)
            .await
            .map_err(db_fail)?;
        let scim_attributes = scim_attrs_val
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let resolved_display = extract_scim_account_name(&Value::Object(scim_attributes.clone()))
            .or(display_name)
            .unwrap_or_else(|| user_name.clone());
        Ok(PgScimUserView {
            record: ScimUserRecord {
                id: user_id.to_string(),
                display_name: resolved_display,
                user_name,
                active: is_active,
                groups,
            },
            external_id,
            email,
            scim_attributes,
            created_at,
            updated_at,
        })
    }

    /// Provisions a Project SCIM user into `"User"` (verified + generated password, `#14489` #1),
    /// `"ProjectSCIMUser"` (with 409 uniqueness conflict, `#14489` #6, and stored `scimAttributes`,
    /// `#14489` #3/#12), and `"TeamMember"` (enforcing license & project seat limits, `#14489` #7).
    pub(crate) async fn create_project_user(
        &self,
        conn: &PgScimConnection,
        body: &serde_json::Value,
        license: &LicenseProvider,
    ) -> Result<PgScimUserView, ScimFailure> {
        if !conn.auto_provision_users {
            return Err(ScimFailure::bad_request(PROJECT_AUTO_PROVISION_DISABLED));
        }
        let user_name = body
            .get("userName")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ScimFailure::bad_request("userName is required"))?;
        let email = extract_scim_account_email(body).ok_or_else(|| {
            ScimFailure::bad_request("A valid email address is required in userName or emails")
        })?;
        let account_name = extract_scim_account_name(body);
        let phone = extract_scim_phone_number(body);
        let external_id = body
            .get("externalId")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let active = requested_user_active(body, true).unwrap_or(true);
        let scim_attrs = merge_scim_user_attributes(&Map::new(), body, true);

        // Check duplicate by userName on this SCIM connection -> 409 uniqueness (#14489 #6).
        let dup_by_username: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "ProjectSCIMUser"
               WHERE "projectScimId" = $1 AND lower("userName") = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(conn.config.id)
        .bind(user_name.to_ascii_lowercase())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;
        if dup_by_username.is_some() {
            return Err(ScimFailure::conflict(
                "User already exists in this SCIM connection",
            ));
        }

        let existing_user: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "User" WHERE lower(email) = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(&email)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;

        if let Some(existing_uid) = existing_user {
            let dup_by_user: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT _id FROM "ProjectSCIMUser"
                   WHERE "projectScimId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(conn.config.id)
            .bind(existing_uid)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_fail)?;
            if dup_by_user.is_some() {
                return Err(ScimFailure::conflict(
                    "User already exists in this SCIM connection",
                ));
            }
        } else {
            self.assert_enterprise_user_limit(license).await?;
        }

        // Check project seat limit before inserting a new User so we don't leave orphan accounts.
        if active {
            if let Some(existing_uid) = existing_user {
                self.assert_project_seat_available(conn.project_id, existing_uid)
                    .await?;
            } else {
                self.assert_project_seat_available(conn.project_id, Uuid::nil())
                    .await?;
            }
        }

        let stored_user_name = cap_scim_name(account_name.as_deref(), 50);
        let user_id = match existing_user {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4();
                let salt = PasswordHash::generate_salt();
                let pw_hash =
                    PasswordHash::hash(&Uuid::new_v4().to_string(), &salt, &self.encryption_secret)
                        .map_err(password_hash_fail)?;
                sqlx::query(
                    r#"INSERT INTO "User"
                       (_id, version, name, email, slug, password, "passwordSalt",
                        "isPasswordGenerated", "isEmailVerified", "companyPhoneNumber")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, true, true, $7)"#,
                )
                .bind(id)
                .bind(stored_user_name.as_deref())
                .bind(&email)
                .bind(slug_for("user", id))
                .bind(&pw_hash)
                .bind(&salt)
                .bind(phone.as_deref())
                .execute(&self.pool)
                .await
                .map_err(db_fail)?;
                id
            }
        };

        let insert_link = sqlx::query(
            r#"INSERT INTO "ProjectSCIMUser"
               (_id, version, "projectId", "projectScimId", "userId",
                "isActive", "userName", "externalId", "scimAttributes")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(Uuid::new_v4())
        .bind(conn.project_id)
        .bind(conn.config.id)
        .bind(user_id)
        .bind(active)
        .bind(user_name)
        .bind(external_id)
        .bind(Value::Object(scim_attrs))
        .execute(&self.pool)
        .await;
        if let Err(err) = insert_link {
            if err
                .as_database_error()
                .and_then(|d| d.code())
                .is_some_and(|c| c == "23505")
            {
                return Err(ScimFailure::conflict(
                    "User already exists in this SCIM connection",
                ));
            }
            return Err(db_fail(err));
        }

        if active {
            let invitee_label = account_name.as_deref().unwrap_or(user_name);
            if !conn.enable_push_groups && !conn.default_team_ids.is_empty() {
                for &team_id in &conn.default_team_ids {
                    self.ensure_team_membership(
                        conn.project_id,
                        team_id,
                        user_id,
                        Some(invitee_label),
                    )
                    .await?;
                }
            }
            self.reconcile_unassigned_membership(conn.project_id, user_id, Some(invitee_label))
                .await?;
        }
        self.get_project_user(conn, &user_id.to_string()).await
    }

    /// Updates or deprovisions a Project SCIM user (full PUT & PATCH attributes + account policy
    /// + default-team-only guarded removal + project leave clean-up, `#14489` #2, #3, #5).
    pub(crate) async fn update_project_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
        body: &serde_json::Value,
        is_put: bool,
        base_url: &str,
    ) -> Result<serde_json::Value, ScimFailure> {
        let current = self.get_project_user(conn, user_id_raw).await?;
        let user_id = parse_uuid_or_not_found(&current.record.id, PROJECT_USER_NOT_FOUND)?;
        let merged_attrs = merge_scim_user_attributes(&current.scim_attributes, body, is_put);
        let merged_val = Value::Object(merged_attrs.clone());

        let next_user_name = merged_attrs
            .get("userName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| current.record.user_name.clone());
        let next_external_id = merged_attrs
            .get("externalId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let next_active = requested_user_active(body, is_put).unwrap_or(current.record.active);
        let next_name = extract_scim_account_name(&merged_val);
        let next_phone = extract_scim_phone_number(&merged_val);
        let next_email = extract_scim_account_email(&merged_val);

        sqlx::query(
            r#"UPDATE "ProjectSCIMUser"
               SET "isActive" = $3,
                   "userName" = $4,
                   "externalId" = $5,
                   "scimAttributes" = $6,
                   "updatedAt" = NOW()
               WHERE "projectScimId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(conn.config.id)
        .bind(user_id)
        .bind(next_active)
        .bind(&next_user_name)
        .bind(next_external_id.as_deref())
        .bind(&merged_val)
        .execute(&self.pool)
        .await
        .map_err(db_fail)?;

        if let Some(invitee_name) = cap_scim_name(next_name.as_deref(), 100) {
            sqlx::query(
                r#"UPDATE "TeamMember"
                   SET "inviteeName" = $3, "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "userId" = $2
                     AND "hasAcceptedInvitation" = false
                     AND "deletedAt" IS NULL"#,
            )
            .bind(conn.project_id)
            .bind(user_id)
            .bind(&invitee_name)
            .execute(&self.pool)
            .await
            .map_err(db_fail)?;
        }

        // Apply ProjectSCIMAccountPolicy (#14489 #3): only modify User profile if this project manages the account.
        if self
            .may_change_user_name(conn.project_id, user_id)
            .await
            .map_err(db_fail)?
        {
            if let Some(capped_name) = cap_scim_name(next_name.as_deref(), 50) {
                sqlx::query(r#"UPDATE "User" SET name = $2, "updatedAt" = NOW() WHERE _id = $1"#)
                    .bind(user_id)
                    .bind(&capped_name)
                    .execute(&self.pool)
                    .await
                    .map_err(db_fail)?;
            }
            if let Some(ref phone) = next_phone {
                sqlx::query(
                    r#"UPDATE "User" SET "companyPhoneNumber" = $2, "updatedAt" = NOW() WHERE _id = $1"#,
                )
                .bind(user_id)
                .bind(phone)
                .execute(&self.pool)
                .await
                .map_err(db_fail)?;
            }
            if !self.is_billing_enabled {
                if let Some(ref email) = next_email {
                    if !email.eq_ignore_ascii_case(&current.email) {
                        let taken: bool = sqlx::query_scalar(
                            r#"SELECT EXISTS(
                                   SELECT 1 FROM "User"
                                   WHERE lower(email) = $1 AND _id <> $2 AND "deletedAt" IS NULL
                               )"#,
                        )
                        .bind(email)
                        .bind(user_id)
                        .fetch_one(&self.pool)
                        .await
                        .map_err(db_fail)?;
                        if !taken {
                            sqlx::query(
                                r#"UPDATE "User" SET email = $2, "updatedAt" = NOW() WHERE _id = $1"#,
                            )
                            .bind(user_id)
                            .bind(email)
                            .execute(&self.pool)
                            .await
                            .map_err(db_fail)?;
                        }
                    }
                }
            }
        }

        if let Some(active) = requested_user_active(body, is_put) {
            if !active && conn.auto_deprovision_users && !conn.enable_push_groups {
                self.remove_user_from_teams_guarded(
                    conn.project_id,
                    user_id,
                    &conn.default_team_ids,
                    false,
                )
                .await
                .map_err(db_fail)?;
                let _ = cleanup_user_on_project_leave(&self.pool, conn.project_id, user_id)
                    .await
                    .map_err(db_fail)?;
            } else if active && !conn.enable_push_groups && !conn.config.below_plan {
                for &team_id in &conn.default_team_ids {
                    self.ensure_team_membership(
                        conn.project_id,
                        team_id,
                        user_id,
                        next_name.as_deref(),
                    )
                    .await?;
                }
            }
        }

        let refreshed = self.get_project_user(conn, &user_id.to_string()).await?;
        Ok(Self::render_user_view(base_url, &refreshed))
    }

    /// Deletes a Project SCIM user link, removing ONLY configured default teams (when Push Groups
    /// is off, respecting `shouldHaveAtLeastOneMember`) + `"Unassigned"`, and running project-leave
    /// clean-up once no accepted memberships remain (`#14489` #2, #5).
    pub(crate) async fn delete_project_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
    ) -> Result<(), ScimFailure> {
        let user_id = parse_uuid_or_not_found(user_id_raw, PROJECT_USER_NOT_FOUND)?;
        let existing: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "ProjectSCIMUser"
               WHERE "projectScimId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(conn.config.id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;
        if existing.is_none() {
            return Err(ScimFailure::not_found(PROJECT_USER_NOT_FOUND));
        }
        if !conn.auto_deprovision_users {
            return Err(ScimFailure::bad_request(PROJECT_AUTO_DEPROVISION_DISABLED));
        }
        sqlx::query(
            r#"UPDATE "ProjectSCIMUser"
               SET "deletedAt" = NOW(), "isActive" = false, "updatedAt" = NOW()
               WHERE "projectScimId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(conn.config.id)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(db_fail)?;
        if !conn.enable_push_groups && !conn.default_team_ids.is_empty() {
            self.remove_user_from_teams_guarded(
                conn.project_id,
                user_id,
                &conn.default_team_ids,
                false,
            )
            .await
            .map_err(db_fail)?;
        }
        let unassigned_team: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "Team"
               WHERE "projectId" = $1 AND name = $2 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(conn.project_id)
        .bind(UNASSIGNED_TEAM_NAME)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;
        if let Some(unassigned_id) = unassigned_team {
            self.remove_user_from_teams_guarded(conn.project_id, user_id, &[unassigned_id], true)
                .await
                .map_err(db_fail)?;
        }
        let _ = cleanup_user_on_project_leave(&self.pool, conn.project_id, user_id)
            .await
            .map_err(db_fail)?;
        Ok(())
    }

    async fn group_members(
        &self,
        project_id: Uuid,
        team_id: Uuid,
    ) -> Result<BTreeSet<String>, sqlx::Error> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "teamId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(team_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.into_iter().map(|u| u.to_string()).collect())
    }

    async fn connection_user_ids(&self, scim_id: Uuid) -> Result<BTreeSet<Uuid>, sqlx::Error> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "ProjectSCIMUser"
               WHERE "projectScimId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(scim_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.into_iter().collect())
    }

    /// Lists SCIM-linked `"Team"` rows in `conn.project_id`.
    pub(crate) async fn list_project_groups(
        &self,
        conn: &PgScimConnection,
    ) -> Result<Vec<ScimGroupRecord>, ScimFailure> {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT _id, name FROM "Team"
               WHERE "projectId" = $1
                 AND "scimGroupLinkedAt" IS NOT NULL
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(conn.project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_fail)?;

        let mut out = Vec::with_capacity(rows.len());
        for (team_id, name) in rows {
            let members = self
                .group_members(conn.project_id, team_id)
                .await
                .map_err(db_fail)?;
            out.push(ScimGroupRecord {
                id: team_id.to_string(),
                display_name: name,
                members,
            });
        }
        Ok(out)
    }

    /// Reads one SCIM-linked `"Team"` by ID.
    pub(crate) async fn get_project_group(
        &self,
        conn: &PgScimConnection,
        group_id_raw: &str,
    ) -> Result<ScimGroupRecord, ScimFailure> {
        let team_id = parse_uuid_or_not_found(group_id_raw, PROJECT_GROUP_NOT_FOUND)?;
        let name: Option<String> = sqlx::query_scalar(
            r#"SELECT name FROM "Team"
               WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(team_id)
        .bind(conn.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;
        let Some(display_name) = name else {
            return Err(ScimFailure::not_found(PROJECT_GROUP_NOT_FOUND));
        };
        let members = self
            .group_members(conn.project_id, team_id)
            .await
            .map_err(db_fail)?;
        Ok(ScimGroupRecord {
            id: team_id.to_string(),
            display_name,
            members,
        })
    }

    async fn sync_group_members_diff(
        &self,
        conn: &PgScimConnection,
        team_id: Uuid,
        before: &BTreeSet<String>,
        after: &BTreeSet<String>,
    ) -> Result<(), ScimFailure> {
        let valid_users = self
            .connection_user_ids(conn.config.id)
            .await
            .map_err(db_fail)?;
        let mut touched = BTreeSet::new();
        for uid in before.difference(after).filter_map(|s| hyphenated_uuid(s)) {
            sqlx::query(
                r#"UPDATE "TeamMember"
                   SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL"#,
            )
            .bind(conn.project_id)
            .bind(team_id)
            .bind(uid)
            .execute(&self.pool)
            .await
            .map_err(db_fail)?;
            touched.insert(uid);
        }
        for uid in after
            .difference(before)
            .filter_map(|s| hyphenated_uuid(s))
            .filter(|u| valid_users.contains(u))
        {
            self.ensure_team_membership(conn.project_id, team_id, uid, None)
                .await?;
            touched.insert(uid);
        }
        for uid in touched {
            self.reconcile_unassigned_membership(conn.project_id, uid, None)
                .await?;
        }
        Ok(())
    }

    /// Creates or adopts a SCIM-linked `"Team"` (`SCIMGroupMatch`) and adds valid SCIM
    /// members without dropping existing members. Returns `(group, created_new)` so callers
    /// answer `201 Created` for a new team and `200 OK` when adopting an existing team.
    pub(crate) async fn create_project_group(
        &self,
        conn: &PgScimConnection,
        body: &serde_json::Value,
    ) -> Result<(ScimGroupRecord, bool), ScimFailure> {
        let display_name = body
            .get("displayName")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .ok_or_else(|| ScimFailure::bad_request("displayName is required"))?;
        let member_ids = listed_member_ids(body.get("members"))?;

        let candidates: Vec<TeamCandidateRow> = sqlx::query_as(
            r#"SELECT _id, name, "isTeamEditable", "scimGroupLinkedAt"
               FROM "Team"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(conn.project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_fail)?;

        let adopted = candidates
            .iter()
            .find(|(_, name, _, _)| name == display_name)
            .or_else(|| {
                candidates.iter().find(|(_, name, editable, linked_at)| {
                    is_same_scim_name(name, display_name)
                        && linked_at.is_none()
                        && *editable != Some(false)
                })
            })
            .cloned();

        let (team_id, created_new) = if let Some((existing_id, existing_name, _, linked_at)) =
            adopted
        {
            if existing_name != display_name {
                sqlx::query(
                    r#"UPDATE "Team" SET name = $2, "updatedAt" = NOW() WHERE _id = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(existing_id)
                .bind(display_name)
                .execute(&self.pool)
                .await
                .map_err(db_fail)?;
            }
            if linked_at.is_none() {
                sqlx::query(
                    r#"UPDATE "Team" SET "scimGroupLinkedAt" = NOW(), "updatedAt" = NOW() WHERE _id = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(existing_id)
                .execute(&self.pool)
                .await
                .map_err(db_fail)?;
            }
            let existing_members = self
                .group_members(conn.project_id, existing_id)
                .await
                .map_err(db_fail)?;
            let mut desired = existing_members.clone();
            desired.extend(member_ids);
            self.sync_group_members_diff(conn, existing_id, &existing_members, &desired)
                .await?;
            (existing_id, false)
        } else {
            let team_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Team"
                   (_id, version, "projectId", name, slug,
                    "isTeamEditable", "isTeamDeleteable", "shouldHaveAtLeastOneMember",
                    "scimGroupLinkedAt")
                   VALUES ($1, 1, $2, $3, $4, true, true, false, NOW())"#,
            )
            .bind(team_id)
            .bind(conn.project_id)
            .bind(display_name)
            .bind(slug_for("scim-team", team_id))
            .execute(&self.pool)
            .await
            .map_err(db_fail)?;
            let desired: BTreeSet<String> = member_ids.into_iter().collect();
            self.sync_group_members_diff(conn, team_id, &BTreeSet::new(), &desired)
                .await?;
            (team_id, true)
        };
        let group = self.get_project_group(conn, &team_id.to_string()).await?;
        Ok((group, created_new))
    }

    /// Applies RFC 7644 group PATCH operations with diff-only `"TeamMember"` updates.
    pub(crate) async fn patch_project_group(
        &self,
        conn: &PgScimConnection,
        group_id_raw: &str,
        operations: Option<&serde_json::Value>,
        base_url: &str,
    ) -> Result<serde_json::Value, ScimFailure> {
        let group = self.get_project_group(conn, group_id_raw).await?;
        let team_id = parse_uuid_or_not_found(&group.id, PROJECT_GROUP_NOT_FOUND)?;
        let mut actions = plan_scim_group_patch(operations);
        if conn.config.below_plan {
            let (verdict, allowed) =
                scim_group_patch_below_plan(&actions, &group.display_name, &group.members);
            if verdict == ScimUpdateBelowPlan::Refused {
                return Err(ScimFailure::below_plan(&conn.config.stopped_message()));
            }
            actions = allowed;
        }
        let mut next_name = group.display_name.clone();
        let mut next_members = group.members.clone();
        for action in &actions {
            match action {
                ScimGroupPatchAction::RemoveMembers(ids) => {
                    let removed: BTreeSet<String> = ids.iter().map(|i| i.to_lowercase()).collect();
                    next_members.retain(|m| !removed.contains(&m.to_lowercase()));
                }
                ScimGroupPatchAction::AddMembers(ids) => {
                    next_members.extend(ids.iter().cloned());
                }
                ScimGroupPatchAction::ReplaceMembers(ids) => {
                    let listed: BTreeSet<String> = ids.iter().map(|i| i.to_lowercase()).collect();
                    next_members.retain(|m| listed.contains(&m.to_lowercase()));
                    if !conn.config.below_plan {
                        next_members.extend(ids.iter().cloned());
                    }
                }
                ScimGroupPatchAction::Rename(name) => {
                    next_name.clone_from(name);
                }
                ScimGroupPatchAction::Ignored => {}
            }
        }
        if next_name != group.display_name {
            sqlx::query(
                r#"UPDATE "Team" SET name = $2, "updatedAt" = NOW() WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(team_id)
            .bind(&next_name)
            .execute(&self.pool)
            .await
            .map_err(db_fail)?;
        }
        self.sync_group_members_diff(conn, team_id, &group.members, &next_members)
            .await?;
        let refreshed = self.get_project_group(conn, &group.id).await?;
        self.render_group_json(base_url, &refreshed).await
    }

    /// Replaces a SCIM group's name and member list (PUT).
    pub(crate) async fn replace_project_group(
        &self,
        conn: &PgScimConnection,
        group_id_raw: &str,
        body: &serde_json::Value,
        base_url: &str,
    ) -> Result<serde_json::Value, ScimFailure> {
        let group = self.get_project_group(conn, group_id_raw).await?;
        let team_id = parse_uuid_or_not_found(&group.id, PROJECT_GROUP_NOT_FOUND)?;
        let member_ids = listed_member_ids(body.get("members"))?;
        if let Some(name) = body
            .get("displayName")
            .and_then(|v| v.as_str())
            .filter(|n| !n.is_empty())
        {
            sqlx::query(
                r#"UPDATE "Team" SET name = $2, "updatedAt" = NOW() WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(team_id)
            .bind(name)
            .execute(&self.pool)
            .await
            .map_err(db_fail)?;
        }
        let desired: BTreeSet<String> = member_ids.into_iter().collect();
        self.sync_group_members_diff(conn, team_id, &group.members, &desired)
            .await?;
        let refreshed = self.get_project_group(conn, &group.id).await?;
        self.render_group_json(base_url, &refreshed).await
    }

    /// Soft-deletes a SCIM group `"Team"` and its `"TeamMember"` rows.
    pub(crate) async fn delete_project_group(
        &self,
        conn: &PgScimConnection,
        group_id_raw: &str,
    ) -> Result<(), ScimFailure> {
        let team_id = parse_uuid_or_not_found(group_id_raw, PROJECT_GROUP_NOT_FOUND)?;
        let members = self
            .group_members(conn.project_id, team_id)
            .await
            .map_err(db_fail)?;
        let res = sqlx::query(
            r#"UPDATE "Team" SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE _id = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(team_id)
        .bind(conn.project_id)
        .execute(&self.pool)
        .await
        .map_err(db_fail)?;
        if res.rows_affected() == 0 {
            return Err(ScimFailure::not_found(PROJECT_GROUP_NOT_FOUND));
        }
        sqlx::query(
            r#"UPDATE "TeamMember" SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "teamId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(conn.project_id)
        .bind(team_id)
        .execute(&self.pool)
        .await
        .map_err(db_fail)?;
        for uid in members.iter().filter_map(|s| hyphenated_uuid(s)) {
            self.reconcile_unassigned_membership(conn.project_id, uid, None)
                .await?;
        }
        Ok(())
    }

    /// Lists `"StatusPagePrivateUser"` rows matching `terms`.
    pub(crate) async fn list_status_page_users(
        &self,
        conn: &PgScimConnection,
        terms: &[ScimFilterTerm],
    ) -> Result<Vec<PgScimUserView>, ScimFailure> {
        let status_page_id = conn.status_page_id.unwrap_or_default();
        type StatusPageUserRow = (Uuid, Option<String>, DateTime<Utc>, DateTime<Utc>);
        let rows: Vec<StatusPageUserRow> = sqlx::query_as(
            r#"SELECT _id, email, "createdAt", "updatedAt" FROM "StatusPagePrivateUser"
               WHERE "projectId" = $1 AND "statusPageId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(conn.project_id)
        .bind(status_page_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_fail)?;

        Ok(rows
            .into_iter()
            .filter_map(|(id, email, created_at, updated_at)| {
                let email = email?;
                let matches = terms.iter().all(|term| {
                    let expected = term
                        .value
                        .as_str()
                        .map_or_else(|| term.value.to_string(), ToString::to_string)
                        .to_lowercase();
                    email.to_lowercase() == expected
                });
                matches.then(|| PgScimUserView {
                    record: ScimUserRecord {
                        id: id.to_string(),
                        display_name: email.clone(),
                        user_name: email.clone(),
                        active: true,
                        groups: BTreeSet::new(),
                    },
                    external_id: None,
                    email,
                    scim_attributes: Map::new(),
                    created_at,
                    updated_at,
                })
            })
            .collect())
    }

    /// Reads one `"StatusPagePrivateUser"` by ID.
    pub(crate) async fn get_status_page_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
    ) -> Result<PgScimUserView, ScimFailure> {
        let status_page_id = conn.status_page_id.unwrap_or_default();
        let user_id = parse_uuid_or_not_found(user_id_raw, "User not found")?;
        let row: Option<(Option<String>, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT email, "createdAt", "updatedAt" FROM "StatusPagePrivateUser"
               WHERE _id = $1 AND "projectId" = $2 AND "statusPageId" = $3 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(user_id)
        .bind(conn.project_id)
        .bind(status_page_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;
        let Some((Some(email), created_at, updated_at)) = row else {
            return Err(ScimFailure::not_found("User not found"));
        };
        Ok(PgScimUserView {
            record: ScimUserRecord {
                id: user_id.to_string(),
                display_name: email.clone(),
                user_name: email.clone(),
                active: true,
                groups: BTreeSet::new(),
            },
            external_id: None,
            email,
            scim_attributes: Map::new(),
            created_at,
            updated_at,
        })
    }

    /// Creates a `"StatusPagePrivateUser"` row with email validation, generated password, and
    /// welcome/set-password email when the status page does not require SSO (`#14489` #11).
    pub(crate) async fn create_status_page_user(
        &self,
        conn: &PgScimConnection,
        body: &serde_json::Value,
    ) -> Result<PgScimUserView, ScimFailure> {
        if !conn.auto_provision_users {
            return Err(ScimFailure::bad_request(
                STATUS_PAGE_AUTO_PROVISION_DISABLED,
            ));
        }
        let status_page_id = conn.status_page_id.unwrap_or_default();
        let raw_email = body
            .get("userName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                body.get("emails")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(|e| e.get("value"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .ok_or_else(|| ScimFailure::bad_request("Email is required for user creation"))?;
        if !is_valid_email(raw_email) {
            return Err(ScimFailure::bad_request("Email is not in valid format"));
        }
        let email = raw_email.to_ascii_lowercase();
        let existing: Option<(Uuid, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT _id, "createdAt", "updatedAt" FROM "StatusPagePrivateUser"
               WHERE "projectId" = $1 AND "statusPageId" = $2 AND lower(email) = $3 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(conn.project_id)
        .bind(status_page_id)
        .bind(&email)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;
        let (id, created_at, updated_at) = match existing {
            Some(found) => found,
            None => {
                let id = Uuid::new_v4();
                let salt = PasswordHash::generate_salt();
                let pw_hash =
                    PasswordHash::hash(&Uuid::new_v4().to_string(), &salt, &self.encryption_secret)
                        .map_err(password_hash_fail)?;
                let reset_raw = Uuid::new_v4().to_string();
                let reset_hash = hash_link_token(&reset_raw, &self.encryption_secret);
                let reset_exp = Utc::now() + ChronoDuration::days(7);
                let now = Utc::now();
                sqlx::query(
                    r#"INSERT INTO "StatusPagePrivateUser"
                       (_id, version, "projectId", "statusPageId", email,
                        password, "passwordSalt", "resetPasswordToken", "resetPasswordExpires",
                        "isSsoUser")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, false)"#,
                )
                .bind(id)
                .bind(conn.project_id)
                .bind(status_page_id)
                .bind(&email)
                .bind(&pw_hash)
                .bind(&salt)
                .bind(&reset_hash)
                .bind(reset_exp)
                .execute(&self.pool)
                .await
                .map_err(db_fail)?;

                if let Some(mailer) = &self.mailer {
                    let sp_info: Option<(String, bool)> = sqlx::query_as(
                        r#"SELECT COALESCE(name, 'Status Page'), COALESCE("requireSsoForLogin", false)
                           FROM "StatusPage"
                           WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
                    )
                    .bind(status_page_id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(db_fail)?;
                    if let Some((sp_name, false)) = sp_info {
                        let link = format!(
                            "{}/status-page/{status_page_id}/reset-password/{reset_raw}",
                            self.dashboard_url
                        );
                        let mut vars = Map::new();
                        vars.insert("statusPageName".to_string(), Value::String(sp_name.clone()));
                        vars.insert("resetPasswordLink".to_string(), Value::String(link));
                        let _ = mailer
                            .send_template(
                                &email,
                                &format!("You have been invited to {sp_name}"),
                                "StatusPageWelcomeEmail.hbs",
                                vars,
                                Some(conn.project_id),
                            )
                            .await;
                    }
                }
                (id, now, now)
            }
        };
        Ok(PgScimUserView {
            record: ScimUserRecord {
                id: id.to_string(),
                display_name: email.clone(),
                user_name: email.clone(),
                active: true,
                groups: BTreeSet::new(),
            },
            external_id: None,
            email,
            scim_attributes: Map::new(),
            created_at,
            updated_at,
        })
    }

    /// Updates or deactivates a `"StatusPagePrivateUser"`, supporting PATCH & PUT `userName`/
    /// `emails` updates with email validation and hard-deleting on deactivate (`#14489` #11).
    pub(crate) async fn update_status_page_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
        body: &serde_json::Value,
        is_put: bool,
        base_url: &str,
    ) -> Result<serde_json::Value, ScimFailure> {
        let mut user = self.get_status_page_user(conn, user_id_raw).await?;
        let user_id = parse_uuid_or_not_found(&user.record.id, "User not found")?;
        if requested_user_active(body, is_put) == Some(false) {
            if conn.auto_deprovision_users {
                self.delete_status_page_user(conn, user_id_raw).await?;
            }
            user.record.active = false;
            return Ok(Self::render_user_view(base_url, &user));
        }
        let merged = merge_scim_user_attributes(&Map::new(), body, is_put);
        let raw_next_email = merged
            .get("userName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                merged
                    .get("emails")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(|e| e.get("value"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        if let Some(candidate) = raw_next_email {
            if !is_valid_email(candidate) {
                return Err(ScimFailure::bad_request("Email is not in valid format"));
            }
            let lowered = candidate.to_ascii_lowercase();
            sqlx::query(
                r#"UPDATE "StatusPagePrivateUser" SET email = $2, "updatedAt" = NOW() WHERE _id = $1"#,
            )
            .bind(user_id)
            .bind(&lowered)
            .execute(&self.pool)
            .await
            .map_err(db_fail)?;
            user.record.user_name = lowered.clone();
            user.record.display_name = lowered.clone();
            user.email = lowered;
        }
        Ok(Self::render_user_view(base_url, &user))
    }

    /// Hard-deletes a `"StatusPagePrivateUser"` (cascading its sessions so address and password
    /// hash do not linger, `#14489` #11).
    pub(crate) async fn delete_status_page_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
    ) -> Result<(), ScimFailure> {
        if !conn.auto_deprovision_users {
            return Err(ScimFailure::bad_request(
                STATUS_PAGE_AUTO_DEPROVISION_DISABLED,
            ));
        }
        let status_page_id = conn.status_page_id.unwrap_or_default();
        let user_id = parse_uuid_or_not_found(user_id_raw, "User not found")?;
        let res = sqlx::query(
            r#"DELETE FROM "StatusPagePrivateUser"
               WHERE _id = $1 AND "projectId" = $2 AND "statusPageId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(user_id)
        .bind(conn.project_id)
        .bind(status_page_id)
        .execute(&self.pool)
        .await
        .map_err(db_fail)?;
        if res.rows_affected() == 0 {
            return Err(ScimFailure::not_found("User not found"));
        }
        Ok(())
    }
}

/// Shared PostgreSQL-backed state for the SCIM 2.0 Identity & API routers.
pub struct PgScimApiState {
    /// Enterprise license provider checked first on every SCIM route.
    pub license: Arc<LicenseProvider>,
    /// Installation signing key for SCIM OAuth 2.0 access tokens.
    pub token_signing_key: TokenSigningKey,
    /// Public URL base (no trailing slash) for SCIM resource `location` headers.
    pub public_url: String,
    /// PostgreSQL store over SCIM/User/Team/StatusPagePrivateUser tables.
    pub store: Arc<PgScimStore>,
}

impl fmt::Debug for PgScimApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgScimApiState")
            .field("public_url", &self.public_url)
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}

/// Builds the PostgreSQL-backed SCIM `/identity` router (Project SCIM + StatusPage SCIM
/// with full Schemas, ResourceTypes, Bulk, Users, Groups, and OAuth token parity).
pub fn build_pg_scim_identity_router(state: Arc<PgScimApiState>) -> Router {
    Router::new()
        .route("/scim/oauth/token", post(pg_scim_oauth_token))
        // Project SCIM
        .route(
            "/scim/v2/{scim_id}/ServiceProviderConfig",
            get(pg_project_spc),
        )
        .route("/scim/v2/{scim_id}/Schemas", get(pg_project_schemas))
        .route(
            "/scim/v2/{scim_id}/ResourceTypes",
            get(pg_project_resource_types),
        )
        .route("/scim/v2/{scim_id}/Bulk", post(pg_project_bulk))
        .route(
            "/scim/v2/{scim_id}/Users",
            get(pg_project_list_users).post(pg_project_create_user),
        )
        .route(
            "/scim/v2/{scim_id}/Users/{user_id}",
            get(pg_project_get_user)
                .put(pg_project_put_user)
                .patch(pg_project_patch_user)
                .delete(pg_project_delete_user),
        )
        .route(
            "/scim/v2/{scim_id}/Groups",
            get(pg_project_list_groups).post(pg_project_create_group),
        )
        .route(
            "/scim/v2/{scim_id}/Groups/{group_id}",
            get(pg_project_get_group)
                .put(pg_project_put_group)
                .patch(pg_project_patch_group)
                .delete(pg_project_delete_group),
        )
        // StatusPage SCIM (full Schemas, ResourceTypes, Bulk, GET/PUT/PATCH/DELETE parity)
        .route(
            "/status-page-scim/v2/{scim_id}/ServiceProviderConfig",
            get(pg_status_page_spc),
        )
        .route(
            "/status-page-scim/v2/{scim_id}/Schemas",
            get(pg_status_page_schemas),
        )
        .route(
            "/status-page-scim/v2/{scim_id}/ResourceTypes",
            get(pg_status_page_resource_types),
        )
        .route(
            "/status-page-scim/v2/{scim_id}/Bulk",
            post(pg_status_page_bulk),
        )
        .route(
            "/status-page-scim/v2/{scim_id}/Users",
            get(pg_status_page_list_users).post(pg_status_page_create_user),
        )
        .route(
            "/status-page-scim/v2/{scim_id}/Users/{user_id}",
            get(pg_status_page_get_user)
                .put(pg_status_page_put_user)
                .patch(pg_status_page_patch_user)
                .delete(pg_status_page_delete_user),
        )
        .layer(DefaultBodyLimit::max(SCIM_MAX_BODY_BYTES))
        .with_state(state)
}

/// Builds the PostgreSQL-backed SCIM OAuth client-secret rotation `/api` router.
pub fn build_pg_scim_api_router(state: Arc<PgScimApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/project-scim/{id}/oauth-client-secret",
            post(pg_rotate_project_secret),
        )
        .route(
            "/project-scim/{id}/oauth-client-secret/previous",
            delete(pg_revoke_previous_project_secret),
        )
        .route(
            "/status-page-scim/{id}/oauth-client-secret",
            post(pg_rotate_status_page_secret),
        )
        .route(
            "/status-page-scim/{id}/oauth-client-secret/previous",
            delete(pg_revoke_previous_status_page_secret),
        )
        .with_state(state);
    with_callers(router, auth)
}

async fn pg_scim_license_gate(state: &PgScimApiState, now: DateTime<Utc>) -> Result<(), Response> {
    if state
        .license
        .is_feature_active(EnterpriseFeature::Scim, now)
        .await
    {
        return Ok(());
    }
    Err(scim_error_response(
        StatusCode::FORBIDDEN,
        None,
        SCIM_UNAVAILABLE_MESSAGE,
    ))
}

async fn pg_gate_and_auth(
    state: &PgScimApiState,
    scim_id_raw: &str,
    headers: &HeaderMap,
    is_status_page: bool,
) -> Result<PgScimConnection, Response> {
    let now = Utc::now();
    pg_scim_license_gate(state, now).await?;
    let Some(bearer) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|b| !b.is_empty())
    else {
        return Err(scim_unauthorized(BEARER_REQUIRED));
    };
    let Some(scim_id) = hyphenated_uuid(scim_id_raw) else {
        return Err(scim_unauthorized(NO_CONNECTION_TAKES_THEM));
    };
    let connection = state
        .store
        .find_connection(scim_id, is_status_page)
        .await
        .map_err(|e| db_fail(e).into_response())?;
    let route_type = if is_status_page {
        ScimConnectionType::StatusPage
    } else {
        ScimConnectionType::Project
    };
    match read_scim_access_token(&state.token_signing_key, bearer, scim_id_raw, now) {
        Some(claims) => match connection.filter(|_| claims.connection_type == route_type) {
            Some(conn)
                if conn
                    .config
                    .is_live_secret_fingerprint(&claims.secret_fingerprint, now) =>
            {
                Ok(conn)
            }
            Some(_) => Err(scim_unauthorized(ACCESS_TOKEN_SECRET_ENDED)),
            None => Err(scim_unauthorized(NO_CONNECTION_TAKES_THEM)),
        },
        None => match connection {
            Some(conn) => {
                let outcome = conn.config.verify_bearer_token_outcome(
                    bearer,
                    Some(state.store.encryption_secret()),
                    state.store.previous_encryption_secret(),
                );
                match outcome {
                    ScimBearerVerifyOutcome::MatchedCurrent => Ok(conn),
                    ScimBearerVerifyOutcome::MatchedNeedsRehash => {
                        let prev = conn.config.bearer_token_hash.as_deref().unwrap_or_default();
                        let _ = state
                            .store
                            .rehash_bearer_token(conn.config.id, is_status_page, prev, bearer)
                            .await;
                        Ok(conn)
                    }
                    ScimBearerVerifyOutcome::Rejected => {
                        Err(scim_unauthorized(NO_CONNECTION_TAKES_THEM))
                    }
                }
            }
            None => Err(scim_unauthorized(NO_CONNECTION_TAKES_THEM)),
        },
    }
}

fn scim_base_url(state: &PgScimApiState, scim_id: &str, is_status_page: bool) -> String {
    let base = state.public_url.trim_end_matches('/');
    if is_status_page {
        format!("{base}/identity/status-page-scim/v2/{scim_id}")
    } else {
        format!("{base}/identity/scim/v2/{scim_id}")
    }
}

fn scim_created_response(status: StatusCode, location: &str, body: Value) -> Response {
    let mut resp = scim_json_response(status, body);
    if let Ok(val) = HeaderValue::from_str(location) {
        resp.headers_mut().insert(header::LOCATION, val);
    }
    resp
}

async fn pg_scim_oauth_token(
    State(state): State<Arc<PgScimApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let now = Utc::now();
    if let Err(refusal) = pg_scim_license_gate(&state, now).await {
        return refusal;
    }
    let params = parse_oauth_token_params(&body);
    let outcome = async {
        match params.get("grant_type").map(String::as_str) {
            None | Some("") => {
                return Err((
                    bad_token_request(
                        "invalid_request",
                        "grant_type is required: client_credentials.",
                    ),
                    false,
                ));
            }
            Some("client_credentials") => {}
            Some(_) => {
                return Err((
                    bad_token_request(
                        "unsupported_grant_type",
                        "SCIM connections take the client_credentials grant only.",
                    ),
                    false,
                ));
            }
        }
        let (client_id, client_secret, via_basic) =
            token_client_credentials(&headers, &params).map_err(|r| (r, false))?;
        let Some(id) = hyphenated_uuid(&client_id) else {
            return Err((INVALID_CLIENT, via_basic));
        };
        let found = state
            .store
            .find_any_connection(id)
            .await
            .map_err(|_| (SERVER_ERROR, false))?;
        let Some((conn_type, conn, secret_hash)) = found.and_then(|(ct, c)| {
            let hash = c.config.match_oauth_client_secret(&client_secret, now)?;
            Some((ct, c, hash))
        }) else {
            return Err((INVALID_CLIENT, via_basic));
        };
        sign_scim_access_token(
            &state.token_signing_key,
            &conn.config.id.to_string(),
            conn_type,
            &secret_hash,
            now,
        )
        .or(Err((SERVER_ERROR, false)))
    }
    .await;
    token_response(outcome)
}

async fn pg_spc(state: &PgScimApiState, scim_id: &str, headers: &HeaderMap, sp: bool) -> Response {
    if let Err(resp) = pg_gate_and_auth(state, scim_id, headers, sp).await {
        return resp;
    }
    let base = scim_base_url(state, scim_id, sp);
    scim_json_response(StatusCode::OK, scim_service_provider_config_json(&base))
}

async fn pg_project_spc(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    pg_spc(&state, &scim_id, &headers, false).await
}

async fn pg_status_page_spc(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    pg_spc(&state, &scim_id, &headers, true).await
}

fn scim_db_resp(err: sqlx::Error) -> Response {
    db_fail(err).into_response()
}

async fn pg_project_schemas(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    let base = scim_base_url(&state, &scim_id, false);
    Ok(scim_json_response(
        StatusCode::OK,
        scim_schemas_json(&base, false),
    ))
}

async fn pg_status_page_schemas(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_gate_and_auth(&state, &scim_id, &headers, true).await?;
    let base = scim_base_url(&state, &scim_id, true);
    Ok(scim_json_response(
        StatusCode::OK,
        scim_schemas_json(&base, true),
    ))
}

async fn pg_project_resource_types(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    let base = scim_base_url(&state, &scim_id, false);
    Ok(scim_json_response(
        StatusCode::OK,
        scim_resource_types_json(&base, false),
    ))
}

async fn pg_status_page_resource_types(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_gate_and_auth(&state, &scim_id, &headers, true).await?;
    let base = scim_base_url(&state, &scim_id, true);
    Ok(scim_json_response(
        StatusCode::OK,
        scim_resource_types_json(&base, true),
    ))
}

#[derive(Deserialize)]
struct ScimListQuery {
    filter: Option<String>,
    #[serde(rename = "startIndex")]
    start_index: Option<i64>,
    count: Option<i64>,
}

async fn pg_list_users(
    state: &PgScimApiState,
    scim_id: &str,
    q: &ScimListQuery,
    headers: &HeaderMap,
    is_status_page: bool,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(state, scim_id, headers, is_status_page).await?;
    let terms = match q
        .filter
        .as_deref()
        .filter(|f| !f.is_empty())
        .map(parse_scim_filter)
    {
        Some(Ok(t)) if !t.is_empty() => t,
        Some(_) => {
            return Ok(scim_error_response(
                StatusCode::BAD_REQUEST,
                Some("invalidFilter"),
                "Invalid SCIM filter expression",
            ));
        }
        None => Vec::new(),
    };
    if let Some(detail) = unanswered_user_filter(&terms, is_status_page) {
        return Ok(scim_error_response(
            StatusCode::BAD_REQUEST,
            Some("invalidFilter"),
            detail,
        ));
    }
    let list = if is_status_page {
        state.store.list_status_page_users(&conn, &terms).await
    } else {
        state.store.list_project_users(&conn, &terms).await
    }
    .map_err(ScimFailure::into_response)?;
    let base = scim_base_url(state, scim_id, is_status_page);
    let resources: Vec<serde_json::Value> = list
        .iter()
        .map(|u| PgScimStore::render_user_view(&base, u))
        .collect();
    Ok(scim_json_response(
        StatusCode::OK,
        paginate_scim_list(resources, q.start_index, q.count),
    ))
}

async fn pg_project_list_users(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    Query(q): Query<ScimListQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_list_users(&state, &scim_id, &q, &headers, false).await
}

async fn pg_status_page_list_users(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    Query(q): Query<ScimListQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_list_users(&state, &scim_id, &q, &headers, true).await
}

fn scim_route_path(is_status_page: bool, scim_id: &str, suffix: &str) -> String {
    if is_status_page {
        format!("/status-page-scim/v2/{scim_id}/{suffix}")
    } else {
        format!("/scim/v2/{scim_id}/{suffix}")
    }
}

async fn pg_create_user(
    state: &PgScimApiState,
    scim_id: &str,
    headers: &HeaderMap,
    raw_body: &[u8],
    is_status_page: bool,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(state, scim_id, headers, is_status_page).await?;
    let body = parse_scim_json_body(raw_body)?;
    let path = scim_route_path(is_status_page, scim_id, "Users");
    let email = body
        .get("userName")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    if evaluate_below_plan_scim(conn.config.below_plan, &Method::POST, "Users", Some(&body))
        == BelowPlanDecision::Reject402
    {
        let msg = conn.config.stopped_message();
        state
            .store
            .record_scim_log(
                &conn,
                ScimLogEntry {
                    operation_type: "CreateUser",
                    status: "Error",
                    status_message: &msg,
                    http_method: "POST",
                    request_path: path,
                    http_status_code: 402,
                    affected_user_email: email,
                    affected_group_name: None,
                    request_body: Some(&body),
                    response_body: None,
                },
            )
            .await;
        return Ok(scim_error_response(
            StatusCode::PAYMENT_REQUIRED,
            None,
            &msg,
        ));
    }
    let outcome = if is_status_page {
        state.store.create_status_page_user(&conn, &body).await
    } else {
        state
            .store
            .create_project_user(&conn, &body, &state.license)
            .await
    };
    let base = scim_base_url(state, scim_id, is_status_page);
    match outcome {
        Ok(u) => {
            let resp_json = PgScimStore::render_user_view(&base, &u);
            let location = format!("{base}/Users/{}", u.record.id);
            state
                .store
                .record_scim_log(
                    &conn,
                    ScimLogEntry {
                        operation_type: "CreateUser",
                        status: "Success",
                        status_message: "User provisioned",
                        http_method: "POST",
                        request_path: path,
                        http_status_code: 201,
                        affected_user_email: Some(u.email.clone()),
                        affected_group_name: None,
                        request_body: Some(&body),
                        response_body: Some(&resp_json),
                    },
                )
                .await;
            Ok(scim_created_response(
                StatusCode::CREATED,
                &location,
                resp_json,
            ))
        }
        Err(failure) => {
            let failure_body = failure.body();
            state
                .store
                .record_scim_log(
                    &conn,
                    ScimLogEntry {
                        operation_type: "CreateUser",
                        status: "Error",
                        status_message: &failure.detail,
                        http_method: "POST",
                        request_path: path,
                        http_status_code: i32::from(failure.status.as_u16()),
                        affected_user_email: email,
                        affected_group_name: None,
                        request_body: Some(&body),
                        response_body: Some(&failure_body),
                    },
                )
                .await;
            Err(failure.into_response())
        }
    }
}

async fn pg_project_create_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    pg_create_user(&state, &scim_id, &headers, &body, false).await
}

async fn pg_status_page_create_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    pg_create_user(&state, &scim_id, &headers, &body, true).await
}

async fn pg_project_get_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    let base = scim_base_url(&state, &scim_id, false);
    Ok(scim_answer(
        state
            .store
            .get_project_user(&conn, &user_id)
            .await
            .map(|u| PgScimStore::render_user_view(&base, &u)),
    ))
}

async fn pg_status_page_get_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, true).await?;
    let base = scim_base_url(&state, &scim_id, true);
    Ok(scim_answer(
        state
            .store
            .get_status_page_user(&conn, &user_id)
            .await
            .map(|u| PgScimStore::render_user_view(&base, &u)),
    ))
}

async fn pg_modify_user(
    state: &PgScimApiState,
    scim_id: &str,
    user_id: &str,
    headers: &HeaderMap,
    raw_body: &[u8],
    is_put: bool,
    is_status_page: bool,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(state, scim_id, headers, is_status_page).await?;
    let body = parse_scim_json_body(raw_body)?;
    let method = if is_put { Method::PUT } else { Method::PATCH };
    let method_str = if is_put { "PUT" } else { "PATCH" };
    let path = scim_route_path(is_status_page, scim_id, &format!("Users/{user_id}"));
    let effective =
        match evaluate_below_plan_scim(conn.config.below_plan, &method, "Users", Some(&body)) {
            BelowPlanDecision::Allow => body.clone(),
            BelowPlanDecision::AllowDeprovisionOnly(stripped) => stripped,
            BelowPlanDecision::Reject402 => {
                let msg = conn.config.stopped_message();
                state
                    .store
                    .record_scim_log(
                        &conn,
                        ScimLogEntry {
                            operation_type: "UpdateUser",
                            status: "Error",
                            status_message: &msg,
                            http_method: method_str,
                            request_path: path,
                            http_status_code: 402,
                            affected_user_email: None,
                            affected_group_name: None,
                            request_body: Some(&body),
                            response_body: None,
                        },
                    )
                    .await;
                return Ok(scim_error_response(
                    StatusCode::PAYMENT_REQUIRED,
                    None,
                    &msg,
                ));
            }
        };
    let base = scim_base_url(state, scim_id, is_status_page);
    let outcome = if is_status_page {
        state
            .store
            .update_status_page_user(&conn, user_id, &effective, is_put, &base)
            .await
    } else {
        state
            .store
            .update_project_user(&conn, user_id, &effective, is_put, &base)
            .await
    };
    match &outcome {
        Ok(resp_json) => {
            let email = resp_json
                .get("userName")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            state
                .store
                .record_scim_log(
                    &conn,
                    ScimLogEntry {
                        operation_type: "UpdateUser",
                        status: "Success",
                        status_message: "User updated",
                        http_method: method_str,
                        request_path: path,
                        http_status_code: 200,
                        affected_user_email: email,
                        affected_group_name: None,
                        request_body: Some(&body),
                        response_body: Some(resp_json),
                    },
                )
                .await;
        }
        Err(failure) => {
            let failure_body = failure.body();
            state
                .store
                .record_scim_log(
                    &conn,
                    ScimLogEntry {
                        operation_type: "UpdateUser",
                        status: "Error",
                        status_message: &failure.detail,
                        http_method: method_str,
                        request_path: path,
                        http_status_code: i32::from(failure.status.as_u16()),
                        affected_user_email: None,
                        affected_group_name: None,
                        request_body: Some(&body),
                        response_body: Some(&failure_body),
                    },
                )
                .await;
        }
    }
    Ok(scim_answer(outcome))
}

async fn pg_project_put_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    pg_modify_user(&state, &scim_id, &user_id, &headers, &body, true, false).await
}

async fn pg_project_patch_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    pg_modify_user(&state, &scim_id, &user_id, &headers, &body, false, false).await
}

async fn pg_status_page_put_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    pg_modify_user(&state, &scim_id, &user_id, &headers, &body, true, true).await
}

async fn pg_status_page_patch_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    pg_modify_user(&state, &scim_id, &user_id, &headers, &body, false, true).await
}

async fn pg_delete_user_inner(
    state: &PgScimApiState,
    scim_id: &str,
    user_id: &str,
    headers: &HeaderMap,
    is_status_page: bool,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(state, scim_id, headers, is_status_page).await?;
    let path = scim_route_path(is_status_page, scim_id, &format!("Users/{user_id}"));
    let outcome = if is_status_page {
        state.store.delete_status_page_user(&conn, user_id).await
    } else {
        state.store.delete_project_user(&conn, user_id).await
    };
    let (status_label, msg, code) = match &outcome {
        Ok(()) => ("Success", "User deprovisioned", 204),
        Err(f) => ("Error", f.detail.as_str(), i32::from(f.status.as_u16())),
    };
    state
        .store
        .record_scim_log(
            &conn,
            ScimLogEntry {
                operation_type: "DeleteUser",
                status: status_label,
                status_message: msg,
                http_method: "DELETE",
                request_path: path,
                http_status_code: code,
                affected_user_email: None,
                affected_group_name: None,
                request_body: None,
                response_body: None,
            },
        )
        .await;
    Ok(scim_deleted(outcome))
}

async fn pg_project_delete_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_delete_user_inner(&state, &scim_id, &user_id, &headers, false).await
}

async fn pg_status_page_delete_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_delete_user_inner(&state, &scim_id, &user_id, &headers, true).await
}

async fn pg_project_list_groups(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    Query(q): Query<ScimListQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    let groups = state
        .store
        .list_project_groups(&conn)
        .await
        .map_err(ScimFailure::into_response)?;
    let base = scim_base_url(&state, &scim_id, false);
    let mut resources = Vec::with_capacity(groups.len());
    for g in &groups {
        resources.push(
            state
                .store
                .render_group_json(&base, g)
                .await
                .map_err(ScimFailure::into_response)?,
        );
    }
    Ok(scim_json_response(
        StatusCode::OK,
        paginate_scim_list(resources, q.start_index, q.count),
    ))
}

async fn pg_project_create_group(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    let body = parse_scim_json_body(&body)?;
    let path = scim_route_path(false, &scim_id, "Groups");
    let group_name = body
        .get("displayName")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string());
    if evaluate_below_plan_scim(conn.config.below_plan, &Method::POST, "Groups", Some(&body))
        == BelowPlanDecision::Reject402
    {
        let msg = conn.config.stopped_message();
        state
            .store
            .record_scim_log(
                &conn,
                ScimLogEntry {
                    operation_type: "CreateGroup",
                    status: "Error",
                    status_message: &msg,
                    http_method: "POST",
                    request_path: path,
                    http_status_code: 402,
                    affected_user_email: None,
                    affected_group_name: group_name,
                    request_body: Some(&body),
                    response_body: None,
                },
            )
            .await;
        return Ok(scim_error_response(
            StatusCode::PAYMENT_REQUIRED,
            None,
            &msg,
        ));
    }
    let base = scim_base_url(&state, &scim_id, false);
    match state.store.create_project_group(&conn, &body).await {
        Ok((g, created)) => {
            let status = if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            let resp_json = state
                .store
                .render_group_json(&base, &g)
                .await
                .map_err(ScimFailure::into_response)?;
            let location = format!("{base}/Groups/{}", g.id);
            state
                .store
                .record_scim_log(
                    &conn,
                    ScimLogEntry {
                        operation_type: "CreateGroup",
                        status: "Success",
                        status_message: if created {
                            "Group created"
                        } else {
                            "Existing team adopted as SCIM group"
                        },
                        http_method: "POST",
                        request_path: path,
                        http_status_code: i32::from(status.as_u16()),
                        affected_user_email: None,
                        affected_group_name: Some(g.display_name.clone()),
                        request_body: Some(&body),
                        response_body: Some(&resp_json),
                    },
                )
                .await;
            Ok(scim_created_response(status, &location, resp_json))
        }
        Err(failure) => {
            let failure_body = failure.body();
            state
                .store
                .record_scim_log(
                    &conn,
                    ScimLogEntry {
                        operation_type: "CreateGroup",
                        status: "Error",
                        status_message: &failure.detail,
                        http_method: "POST",
                        request_path: path,
                        http_status_code: i32::from(failure.status.as_u16()),
                        affected_user_email: None,
                        affected_group_name: group_name,
                        request_body: Some(&body),
                        response_body: Some(&failure_body),
                    },
                )
                .await;
            Err(failure.into_response())
        }
    }
}

async fn pg_project_get_group(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, group_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    let base = scim_base_url(&state, &scim_id, false);
    let rendered = match state.store.get_project_group(&conn, &group_id).await {
        Ok(g) => state.store.render_group_json(&base, &g).await,
        Err(e) => Err(e),
    };
    Ok(scim_answer(rendered))
}

async fn pg_project_put_group(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, group_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    let body = parse_scim_json_body(&body)?;
    if evaluate_below_plan_scim(conn.config.below_plan, &Method::PUT, "Groups", Some(&body))
        == BelowPlanDecision::Reject402
    {
        return Ok(scim_error_response(
            StatusCode::PAYMENT_REQUIRED,
            None,
            &conn.config.stopped_message(),
        ));
    }
    let base = scim_base_url(&state, &scim_id, false);
    Ok(scim_answer(
        state
            .store
            .replace_project_group(&conn, &group_id, &body, &base)
            .await,
    ))
}

async fn pg_project_patch_group(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, group_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    let body = parse_scim_json_body(&body)?;
    let base = scim_base_url(&state, &scim_id, false);
    Ok(scim_answer(
        state
            .store
            .patch_project_group(&conn, &group_id, body.get("Operations"), &base)
            .await,
    ))
}

async fn pg_project_delete_group(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, group_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    Ok(scim_deleted(
        state.store.delete_project_group(&conn, &group_id).await,
    ))
}

async fn pg_run_bulk(
    state: &PgScimApiState,
    scim_id: &str,
    headers: &HeaderMap,
    raw_body: &[u8],
    is_status_page: bool,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(state, scim_id, headers, is_status_page).await?;
    let body = parse_scim_json_body(raw_body)?;
    if evaluate_below_plan_scim(conn.config.below_plan, &Method::POST, "Bulk", Some(&body))
        == BelowPlanDecision::Reject402
    {
        return Ok(scim_error_response(
            StatusCode::PAYMENT_REQUIRED,
            None,
            &conn.config.stopped_message(),
        ));
    }
    let operations = match read_bulk_request(&body) {
        Ok(ops) => ops,
        Err(detail) => {
            return Ok(scim_error_response(
                StatusCode::BAD_REQUEST,
                Some("invalidValue"),
                &detail,
            ));
        }
    };
    let fail_on_errors = body
        .get("failOnErrors")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let mut results = Vec::with_capacity(operations.len());
    let mut errors = 0_u32;
    for op in &operations {
        let mut entry = serde_json::Map::new();
        entry.insert("method".into(), op.method.into());
        if let Some(bulk_id) = op.bulk_id {
            entry.insert("bulkId".into(), bulk_id.clone());
        }
        let outcome = pg_run_bulk_op(state, &conn, scim_id, op, is_status_page).await;
        let stops = match outcome {
            Ok(done) => {
                entry.insert("status".into(), done.status.into());
                entry.insert("location".into(), done.location.into());
                if let Some(resp) = done.response {
                    entry.insert("response".into(), resp);
                }
                false
            }
            Err(failure) => {
                errors += 1;
                entry.insert("status".into(), failure.status.as_u16().to_string().into());
                entry.insert("response".into(), failure.body());
                fail_on_errors > 0.0 && f64::from(errors) >= fail_on_errors
            }
        };
        results.push(serde_json::Value::Object(entry));
        if stops {
            break;
        }
    }
    Ok(scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": [SCIM_BULK_RESPONSE_SCHEMA],
            "Operations": results,
        }),
    ))
}

async fn pg_run_bulk_op(
    state: &PgScimApiState,
    conn: &PgScimConnection,
    scim_id: &str,
    op: &BulkOperation<'_>,
    is_status_page: bool,
) -> Result<BulkDone, ScimFailure> {
    let done = |status, location, response| BulkDone {
        status,
        location,
        response,
    };
    let base = scim_base_url(state, scim_id, is_status_page);
    let prefix = format!("{base}/Users");
    let groups = format!("/scim/v2/{scim_id}/Groups");
    match (op.resource_type, op.action, is_status_page) {
        ("Users", BulkAction::Create, false) => {
            let u = state
                .store
                .create_project_user(conn, op.data, &state.license)
                .await?;
            Ok(done(
                "201",
                format!("{prefix}/{}", u.record.id),
                Some(PgScimStore::render_user_view(&base, &u)),
            ))
        }
        ("Users", BulkAction::Create, true) => {
            let u = state.store.create_status_page_user(conn, op.data).await?;
            Ok(done(
                "201",
                format!("{prefix}/{}", u.record.id),
                Some(PgScimStore::render_user_view(&base, &u)),
            ))
        }
        ("Users", BulkAction::Replace(id), false) => {
            let u = state
                .store
                .update_project_user(conn, id, op.data, true, &base)
                .await?;
            Ok(done("200", format!("{prefix}/{id}"), Some(u)))
        }
        ("Users", BulkAction::Replace(id), true) => {
            let u = state
                .store
                .update_status_page_user(conn, id, op.data, true, &base)
                .await?;
            Ok(done("200", format!("{prefix}/{id}"), Some(u)))
        }
        ("Users", BulkAction::Patch(id), false) => {
            let u = state
                .store
                .update_project_user(conn, id, op.data, false, &base)
                .await?;
            Ok(done("200", format!("{prefix}/{id}"), Some(u)))
        }
        ("Users", BulkAction::Patch(id), true) => {
            let u = state
                .store
                .update_status_page_user(conn, id, op.data, false, &base)
                .await?;
            Ok(done("200", format!("{prefix}/{id}"), Some(u)))
        }
        ("Users", BulkAction::Delete(id), false) => {
            state.store.delete_project_user(conn, id).await?;
            Ok(done("204", format!("{prefix}/{id}"), None))
        }
        ("Users", BulkAction::Delete(id), true) => {
            state.store.delete_status_page_user(conn, id).await?;
            Ok(done("204", format!("{prefix}/{id}"), None))
        }
        ("Groups", BulkAction::Create, false) => {
            let (g, created) = state.store.create_project_group(conn, op.data).await?;
            let status = if created { "201" } else { "200" };
            let rendered = state.store.render_group_json(&base, &g).await?;
            Ok(done(status, format!("{groups}/{}", g.id), Some(rendered)))
        }
        ("Groups", BulkAction::Replace(id), false) => {
            let g = state
                .store
                .replace_project_group(conn, id, op.data, &base)
                .await?;
            Ok(done("200", format!("{groups}/{id}"), Some(g)))
        }
        ("Groups", BulkAction::Patch(id), false) => {
            let g = state
                .store
                .patch_project_group(conn, id, op.data.get("Operations"), &base)
                .await?;
            Ok(done("200", format!("{groups}/{id}"), Some(g)))
        }
        ("Groups", BulkAction::Delete(id), false) => {
            state.store.delete_project_group(conn, id).await?;
            Ok(done("204", format!("{groups}/{id}"), None))
        }
        (resource_type, _, _) => Err(ScimFailure::bad_request(&format!(
            "Unknown resource type: {resource_type}"
        ))),
    }
}

async fn pg_project_bulk(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    pg_run_bulk(&state, &scim_id, &headers, &body, false).await
}

async fn pg_status_page_bulk(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    pg_run_bulk(&state, &scim_id, &headers, &body, true).await
}

async fn pg_load_owned_scim(
    state: &PgScimApiState,
    id: &str,
    caller: &Caller,
    is_status_page: bool,
) -> Result<(Session, PgScimConnection), Response> {
    let (session, project) = callers_project(caller).await?;
    let Some(scim_id) = hyphenated_uuid(id) else {
        return Err(thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            NOT_YOUR_PROJECTS_DATA,
        ));
    };
    let conn = state
        .store
        .find_connection(scim_id, is_status_page)
        .await
        .map_err(scim_db_resp)?;
    match conn {
        Some(c) if c.config.scope_id.eq_ignore_ascii_case(&project) => Ok((session, c)),
        _ => Err(thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            NOT_YOUR_PROJECTS_DATA,
        )),
    }
}

async fn pg_rotate_secret(
    state: &PgScimApiState,
    id: &str,
    caller: &Caller,
    is_status_page: bool,
) -> Result<Response, Response> {
    let (session, conn) = pg_load_owned_scim(state, id, caller, is_status_page).await?;
    let now = Utc::now();
    let new_secret = generate_scim_client_secret();
    let columns = rotated_secret_columns(
        &ScimConnectionConfig::hash_secret(&new_secret),
        conn.config.live_current_secret(now).map(|(h, _)| h),
    );
    may_update(&session, is_status_page, conn.config.id, columns)?;
    let mut updated = conn.config;
    updated.rotate_oauth_secret(&new_secret, now);
    state
        .store
        .save_oauth_secrets(&updated, is_status_page)
        .await
        .map_err(scim_db_resp)?;
    Ok(rotate_secret_response(
        &updated,
        &new_secret,
        &state.public_url,
    ))
}

async fn pg_revoke_previous_secret(
    state: &PgScimApiState,
    id: &str,
    caller: &Caller,
    is_status_page: bool,
) -> Result<Response, Response> {
    let (session, conn) = pg_load_owned_scim(state, id, caller, is_status_page).await?;
    let columns = serde_json::Map::from_iter([(
        "oauthPreviousClientSecretHash".to_string(),
        serde_json::Value::Null,
    )]);
    may_update(&session, is_status_page, conn.config.id, columns)?;
    let mut updated = conn.config;
    updated.clear_previous_oauth_secret();
    state
        .store
        .save_oauth_secrets(&updated, is_status_page)
        .await
        .map_err(scim_db_resp)?;
    Ok(revoke_previous_secret_response(updated.id))
}

async fn pg_rotate_project_secret(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_rotate_secret(&state, &id, &caller, false).await
}

async fn pg_revoke_previous_project_secret(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_revoke_previous_secret(&state, &id, &caller, false).await
}

async fn pg_rotate_status_page_secret(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_rotate_secret(&state, &id, &caller, true).await
}

async fn pg_revoke_previous_status_page_secret(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    pg_revoke_previous_secret(&state, &id, &caller, true).await
}

fn password_hash_fail(err: ou_auth::AuthError) -> ScimFailure {
    ScimFailure::internal(&format!("Password hash failed: {err}"))
}

#[cfg(test)]
mod wave3f_pg_scim_unit_tests {
    use super::*;

    #[test]
    fn password_hash_fail_and_invalid_location_header_fallbacks() {
        let fail = password_hash_fail(ou_auth::AuthError::Internal("scrypt error".to_string()));
        assert_eq!(fail.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(fail.detail.contains("Password hash failed: scrypt error"));

        let resp_ok = scim_created_response(
            StatusCode::CREATED,
            "https://oneuptime.test/scim/v2/1/Users/1",
            serde_json::json!({ "id": "1" }),
        );
        assert_eq!(resp_ok.status(), StatusCode::CREATED);
        assert!(resp_ok.headers().get(header::LOCATION).is_some());

        let resp = scim_created_response(
            StatusCode::CREATED,
            "https://invalid\nlocation",
            serde_json::json!({ "id": "1" }),
        );
        assert_eq!(resp.status(), StatusCode::CREATED);
        assert!(resp.headers().get(header::LOCATION).is_none());
    }
}

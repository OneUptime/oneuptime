//! PostgreSQL-backed SCIM 2.0 store & HTTP routers for Project SCIM, StatusPage SCIM
//! (with full Schemas, ResourceTypes, and Bulk parity), OAuth 2.0 token issuance, and
//! dual-secret rotation.
//!
//! Reads and writes Node's exact tables: `ProjectSCIM`, `StatusPageSCIM`, `ProjectSCIMUser`,
//! `User`, `Team`, `TeamMember`, `StatusPagePrivateUser`, `StatusPagePrivateUserSession`,
//! and `Project`.

use crate::billing::BillingMailer;
use crate::caller::{
    thrown, thrown_error, with_callers, Caller, EeAuth, Session, NOT_YOUR_PROJECTS_DATA,
};
use crate::license::{format_seat_limit_reached_message, EnterpriseFeature, LicenseProvider};
use crate::pg_license::{evaluate_enterprise_seat_usage, PgLicenseStore};
use crate::scim::{
    bad_token_request, callers_project, generate_scim_client_secret, hash_scim_bearer_token,
    hyphenated_uuid, is_stored_bearer_hash, merge_scim_user_attributes, parse_oauth_token_params,
    read_scim_access_token, requested_user_active, revoke_previous_secret_response,
    rotate_secret_response, rotated_secret_columns, scim_error_response, scim_json_response,
    scim_resource_types_json, scim_schemas_json, scim_service_provider_config_json,
    scim_unauthorized, sign_scim_access_token, token_client_credentials, token_response,
    ScimBearerVerifyOutcome, ScimConnectionConfig, ScimConnectionType, ScimFailure, ScimFilterTerm,
    ScimUserRecord, ACCESS_TOKEN_SECRET_ENDED, BEARER_REQUIRED, INVALID_CLIENT,
    NO_CONNECTION_TAKES_THEM, SCIM_MAX_BODY_BYTES, SCIM_UNAVAILABLE_MESSAGE, SCIM_USER_SCHEMA,
    SERVER_ERROR,
};
use crate::scim_people::{table, write_fail};
use crate::scim_routes;
use async_trait::async_trait;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Extension, Router};
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::crypto_tokens::{PasswordHash, TokenSigningKey};
use ou_auth::default_notification_settings::seed_default_notification_settings_for_user_all_projects;
use ou_auth::oidc::is_valid_email;
use ou_auth::sso_provider_writes::ProviderTeamGrantHooks;
use ou_db_pg::grant_ceiling::SsoProviderKind;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgHookRegistry, PgRow, PgService, UpdateBy,
};
use parking_lot::RwLock;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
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

/// `UpdateBy.misc_data_props` key signaling who changed a user's email address
/// (`EMAIL_ADDRESS_CHANGED_BY_KEY`).
pub const EMAIL_ADDRESS_CHANGED_BY_KEY: &str = "emailAddressChangedBy";

/// `UpdateBy.misc_data_props` value indicating an identity provider changed the email via SCIM.
pub const EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER: &str = "identityProvider";

/// Builds a root [`UpdateBy`] changing `email` with `emailAddressChangedBy = identityProvider`
/// so account notification emails attribute the change to the organization's identity provider.
pub(crate) fn scim_email_update_by(id: Uuid, email: &str) -> UpdateBy {
    let change = Map::from_iter([("email".to_string(), Value::String(email.to_string()))]);
    let mut update = UpdateBy::by_id(id, change, InteractionProps::root());
    update.misc_data_props.insert(
        EMAIL_ADDRESS_CHANGED_BY_KEY.to_string(),
        Value::String(EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER.to_string()),
    );
    update
}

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
    service: Arc<PgService>,
    is_billing_enabled: bool,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    mailer: Option<Arc<dyn BillingMailer>>,
    dashboard_url: String,
}

/// A status page's reader as its SCIM connection describes them: the address they sign in with,
/// and when they were added and last changed (`StatusPageSCIM.ts`).
#[derive(Debug, Clone)]
pub(crate) struct PgScimUserView {
    pub(crate) record: ScimUserRecord,
    pub(crate) email: String,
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

/// Sanitized SCIM log entry persisted to `"ProjectSCIMLog"` or `"StatusPageSCIMLog"`.
#[derive(Debug)]
pub(crate) struct ScimLogEntry<'a> {
    pub(crate) operation_type: &'a str,
    pub(crate) status: &'a str,
    pub(crate) status_message: &'a str,
    pub(crate) http_method: &'a str,
    pub(crate) request_path: String,
    pub(crate) http_status_code: i32,
    pub(crate) affected_user_email: Option<String>,
    pub(crate) affected_group_name: Option<String>,
    pub(crate) request_body: Option<&'a Value>,
    pub(crate) response_body: Option<&'a Value>,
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

    fn current_secret(&self) -> Result<String, DbError> {
        let guard = self.encryption_secret.read();
        if guard.trim().is_empty() {
            return Err(DbError::BadData(
                "Encryption secret is not configured; cannot hash SCIM bearer token.".to_string(),
            ));
        }
        Ok(guard.clone())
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
        let secret = self.current_secret()?;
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
            let secret = self.current_secret()?;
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

pub(crate) fn db_fail(err: sqlx::Error) -> ScimFailure {
    ScimFailure::internal(&format!("SCIM PostgreSQL query failed: {err}"))
}

pub(crate) fn parse_uuid_or_not_found(raw: &str, detail: &str) -> Result<Uuid, ScimFailure> {
    hyphenated_uuid(raw).ok_or_else(|| ScimFailure::not_found(detail))
}

pub(crate) fn slug_for(prefix: &str, id: Uuid) -> String {
    format!("{prefix}-{}", id.simple())
}

/// Trims and caps an IdP display name to `max_chars` (`50` for `"User".name`, `100` for
/// `"TeamMember"."inviteeName"`).
pub(crate) fn cap_scim_name(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let trimmed = raw?.trim();
    let kept: String = trimmed.chars().take(max_chars).collect();
    let kept = kept.trim();
    (!kept.is_empty()).then(|| kept.to_string())
}

impl PgScimStore {
    /// A store over `pool`, which writes teams, memberships and status pages' private users
    /// through `service`, with the hooks of everybody else's writes of them.
    pub fn new(pool: PgPool, service: Arc<PgService>, is_billing_enabled: bool) -> Self {
        Self {
            pool,
            service,
            is_billing_enabled,
            encryption_secret: "secret".to_string(),
            previous_encryption_secret: None,
            mailer: None,
            dashboard_url: String::new(),
        }
    }

    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub(crate) fn service(&self) -> &PgService {
        &self.service
    }

    /// Whether this is the hosted service.
    pub(crate) fn is_billing_enabled(&self) -> bool {
        self.is_billing_enabled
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

    /// Returns `true` when this project manages `user_id` (`ProjectSCIMAccountPolicy.isAccountManagedByProject`):
    /// non-master-admin, accepted in `project_id`, and no membership in any other project.
    pub(crate) async fn may_change_user_name(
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

    /// Enforces `Project.seatLimit` (`> 0`) before adding a new person to `project_id` (`#14489` #7).
    pub(crate) async fn assert_project_seat_available(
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

    /// Enforces multi-instance self-hosted Enterprise license seat accounting before creating
    /// a new `"User"` via SCIM (`#14489` #7, `#16864`), delegating to the same seat calculation
    /// used by [`crate::pg_license::PgEnterpriseLicensing::assert_seat_available_for_new_user`].
    pub(crate) async fn assert_enterprise_user_limit(
        &self,
        license: &LicenseProvider,
    ) -> Result<(), ScimFailure> {
        let license_store = PgLicenseStore::new(self.pool.clone());
        if let Some(usage) =
            evaluate_enterprise_seat_usage(&license_store, license, self.is_billing_enabled)
                .await
                .map_err(db_fail)?
        {
            if usage.is_enforced && !usage.has_seat_for_new_user {
                if let Some(limit) = usage.user_limit {
                    return Err(ScimFailure::bad_request(
                        &format_seat_limit_reached_message(usage.seats_in_use, limit),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Best-effort insert into `"ProjectSCIMLog"` or `"StatusPageSCIMLog"` (`SCIMLogger.ts`).
    pub(crate) async fn record_scim_log(&self, conn: &PgScimConnection, entry: ScimLogEntry<'_>) {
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

    /// Renders a status page's reader as an RFC 7643 SCIM User with its metadata (`#14489` #12).
    pub(crate) fn render_user_view(base_url: &str, view: &PgScimUserView) -> Value {
        let mut obj = Map::new();
        obj.insert("schemas".into(), serde_json::json!([SCIM_USER_SCHEMA]));
        obj.insert("id".into(), Value::String(view.record.id.clone()));
        obj.insert(
            "userName".into(),
            Value::String(view.record.user_name.clone()),
        );
        obj.insert(
            "displayName".into(),
            Value::String(view.record.display_name.clone()),
        );
        obj.insert(
            "emails".into(),
            serde_json::json!([{ "value": view.email, "primary": true }]),
        );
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
                    email,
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
            email,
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
            email,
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
            if lowered != user.email {
                // With the hooks of every write of it: a link already mailed to the old address
                // works no more, and the old address is told (`StatusPagePrivateUserService`)
                // with `emailAddressChangedBy = identityProvider`.
                let update = scim_email_update_by(user_id, &lowered);
                self.service
                    .update_by(table("StatusPagePrivateUser")?, update)
                    .await
                    .map_err(write_fail)?;
            }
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
        .merge(scim_routes::routes())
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
    if state.store.is_billing_enabled()
        || state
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

pub(crate) async fn pg_gate_and_auth(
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

pub(crate) fn scim_base_url(state: &PgScimApiState, scim_id: &str, is_status_page: bool) -> String {
    let base = state.public_url.trim_end_matches('/');
    if is_status_page {
        format!("{base}/identity/status-page-scim/v2/{scim_id}")
    } else {
        format!("{base}/identity/scim/v2/{scim_id}")
    }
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

const SCIM_SECRET_NOT_FOUND: &str =
    "SCIM connection not found, or you may not change its client secrets.";

async fn update_scim_oauth_secrets_row(
    service: &PgService,
    table_name: &str,
    id: Uuid,
    data: Map<String, Value>,
    server_set_columns: Map<String, Value>,
    props: InteractionProps,
) -> Result<u64, DbError> {
    let table =
        find_table(table_name).ok_or(DbError::Database(format!("{table_name} is not a table")))?;
    let mut update_by = UpdateBy::by_id(id, data, props);
    update_by.server_set_columns = server_set_columns;
    service.update_by(table, update_by).await
}

async fn pg_update_scim_oauth_secrets(
    state: &PgScimApiState,
    session: &Session,
    is_status_page: bool,
    id: Uuid,
    data: Map<String, Value>,
    server_set_columns: Map<String, Value>,
) -> Result<(), Response> {
    let table_name = if is_status_page {
        STATUS_PAGE_SCIM_TABLE
    } else {
        PROJECT_SCIM_TABLE
    };
    let updated = update_scim_oauth_secrets_row(
        state.store.service(),
        table_name,
        id,
        data,
        server_set_columns,
        session.props().clone(),
    )
    .await
    .map_err(|err| thrown_error(&err))?;
    if updated == 0 {
        return Err(thrown(StatusCode::NOT_FOUND, SCIM_SECRET_NOT_FOUND));
    }
    Ok(())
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
    let mut updated = conn.config;
    updated.rotate_oauth_secret(&new_secret, now);
    let data = rotated_secret_columns(
        updated.oauth_client_secret_hash.as_deref().unwrap_or(""),
        updated.oauth_previous_client_secret_hash.clone(),
    );
    let server_set_columns = Map::from_iter([
        (
            "oauthClientSecretExpiresAt".to_string(),
            updated
                .oauth_client_secret_expires_at
                .map_or(Value::Null, |dt| Value::String(dt.to_rfc3339())),
        ),
        (
            "oauthPreviousClientSecretExpiresAt".to_string(),
            updated
                .oauth_previous_client_secret_expires_at
                .map_or(Value::Null, |dt| Value::String(dt.to_rfc3339())),
        ),
    ]);
    pg_update_scim_oauth_secrets(
        state,
        &session,
        is_status_page,
        updated.id,
        data,
        server_set_columns,
    )
    .await?;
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
    let data = Map::from_iter([("oauthPreviousClientSecretHash".to_string(), Value::Null)]);
    let server_set_columns = Map::from_iter([(
        "oauthPreviousClientSecretExpiresAt".to_string(),
        Value::Null,
    )]);
    let mut updated = conn.config;
    updated.clear_previous_oauth_secret();
    pg_update_scim_oauth_secrets(
        state,
        &session,
        is_status_page,
        updated.id,
        data,
        server_set_columns,
    )
    .await?;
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

pub(crate) fn password_hash_fail(err: ou_auth::AuthError) -> ScimFailure {
    ScimFailure::internal(&format!("Password hash failed: {err}"))
}

#[cfg(test)]
mod wave3f_pg_scim_unit_tests {
    use super::*;

    #[test]
    fn a_password_that_cannot_be_hashed_fails_the_request() {
        let fail = password_hash_fail(ou_auth::AuthError::Internal("scrypt error".to_string()));
        assert_eq!(fail.status, StatusCode::INTERNAL_SERVER_ERROR);
        // Why is logged; the identity provider is told Node's sentence alone.
        assert_eq!(fail.detail, crate::scim::SCIM_INTERNAL_ERROR_MESSAGE);
        assert!(!fail.body().to_string().contains("scrypt"));
    }
}

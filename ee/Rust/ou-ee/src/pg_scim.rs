//! PostgreSQL-backed SCIM 2.0 store & HTTP routers for Project SCIM, StatusPage SCIM
//! (with full Schemas, ResourceTypes, and Bulk parity), OAuth 2.0 token issuance, and
//! dual-secret rotation.
//!
//! Reads and writes Node's exact tables: `ProjectSCIM`, `StatusPageSCIM`, `ProjectSCIMUser`,
//! `User`, `Team`, `TeamMember`, `StatusPagePrivateUser`, `StatusPagePrivateUserSession`,
//! and `Project`.

use crate::caller::{thrown, with_callers, Caller, EeAuth, Session, NOT_YOUR_PROJECTS_DATA};
use crate::license::{ClientPeer, EnterpriseFeature, LicenseProvider};
use crate::pg_license::{seat_refusal, PgLicenseStore};
use crate::scim::{
    bad_token_request, callers_project, generate_scim_client_secret, hash_scim_bearer_token,
    hyphenated_uuid, is_stored_bearer_hash, merge_scim_user_attributes, parse_oauth_token_params,
    read_scim_access_token, requested_user_active, revoke_previous_secret_response,
    rotate_secret_response, rotated_secret_columns, scim_error_response, scim_json_response,
    scim_resource_types_json, scim_schemas_json, scim_service_provider_config_json,
    scim_unauthorized, sign_scim_access_token, status_page_reader_address,
    token_client_credentials, token_response, ScimBearerVerifyOutcome, ScimConnectionConfig,
    ScimConnectionType, ScimFailure, ScimFilterTerm, ScimUserRecord, TokenRefusal,
    ACCESS_TOKEN_SECRET_ENDED, BEARER_REQUIRED, INVALID_CLIENT, NO_CONNECTION_TAKES_THEM,
    SCIM_OAUTH_TOKEN_MAX_BODY_BYTES, SCIM_OAUTH_TOKEN_TTL_SECS, SCIM_UNAVAILABLE_MESSAGE,
    SCIM_USER_SCHEMA, SERVER_ERROR,
};
use crate::scim_log::{
    client_secret_refusal, ScimLogEntry, ScimSteps, BELOW_PLAN_STEP, REMOVES_NOBODY_STEP,
};
use crate::scim_people::{table, write_fail};
use crate::scim_routes;
use async_trait::async_trait;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Extension, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::oidc::is_valid_email;
use ou_auth::sso_provider_writes::ProviderTeamGrantHooks;
use ou_cache::LocalCacheBackend;
use ou_db_pg::grant_ceiling::SsoProviderKind;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgHookRegistry, PgRow, PgService, UpdateBy,
};
use ou_domain_core::account_emails::{
    EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER, EMAIL_ADDRESS_CHANGED_BY_KEY,
};
use ou_security::client_ip::ClientIpResolver;
use ou_security::rate_limit::{
    build_rate_limit_response, count_client_request, sanitize_key_segment,
    seconds_until_window_end, window_index_for, CacheRateLimitStore, ClientCounterSpec,
    RateLimitStore,
};
use parking_lot::RwLock;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// The 404 for somebody who is no user of the connection's status page.
const READER_NOT_FOUND: &str = "User not found or not part of this status page";

/// Table name for Project SCIM connections.
pub const PROJECT_SCIM_TABLE: &str = "ProjectSCIM";

/// Table name for Status Page SCIM connections.
pub const STATUS_PAGE_SCIM_TABLE: &str = "StatusPageSCIM";

/// Node's refusal when `autoProvisionUsers` is disabled on a Project SCIM connection.
pub const PROJECT_AUTO_PROVISION_DISABLED: &str = "Auto-provisioning is disabled for this project";

/// Node's refusal when `autoDeprovisionUsers` is disabled on a Project SCIM connection.
pub const PROJECT_AUTO_DEPROVISION_DISABLED: &str =
    "Auto-deprovisioning is disabled for this project";

/// SCIM's change of a person's address, which names the organization's identity provider as who
/// made it: the email to the address they had says so.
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
    /// What the request it was read for did, for its log. Read anew for every request.
    pub(crate) steps: ScimSteps,
}

/// PostgreSQL store for Project SCIM and StatusPage SCIM provisioning.
#[derive(Clone)]
pub struct PgScimStore {
    pool: PgPool,
    service: Arc<PgService>,
    is_billing_enabled: bool,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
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
        if !create_by.props.is_root {
            create_by.data.remove("oauthClientSecretHash");
            create_by.data.remove("oauthPreviousClientSecretHash");
        }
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
        if !update_by.props.is_root {
            update_by.data.remove("oauthClientSecretHash");
            update_by.data.remove("oauthPreviousClientSecretHash");
        }
        let sent = update_by.data.get("bearerToken");
        if let Some(raw) = sent
            .and_then(extract_bearer_token_input)
            .filter(|token| !is_stored_bearer_hash(token))
        {
            // One of nothing but spaces is taken as an empty one, which leaves the token there is.
            let written = match raw.is_empty() {
                true => raw,
                false => hash_scim_bearer_token(&raw, &self.current_secret()?),
            };
            update_by
                .data
                .insert("bearerToken".to_string(), Value::String(written));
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
            steps: ScimSteps::default(),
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
                steps: ScimSteps::default(),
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

    /// Enforces `Project.seatLimit` (`> 0`) before adding a new person to `project_id` (`#14489` #7),
    /// on a server that bills its projects.
    pub(crate) async fn assert_project_seat_available(
        &self,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), ScimFailure> {
        if !self.is_billing_enabled {
            return Ok(());
        }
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

    /// Refuses one more account where the license has no seat left for it, counted as sign-up,
    /// invitations and single sign-on count them (`UserService.onBeforeCreate`): the people of
    /// this server, and those the servers it shares the license with reported.
    pub(crate) async fn assert_enterprise_user_limit(
        &self,
        license: &LicenseProvider,
    ) -> Result<(), ScimFailure> {
        let store = PgLicenseStore::new(self.pool.clone());
        let refusal = seat_refusal(&store, license, self.is_billing_enabled)
            .await
            .map_err(db_fail)?;
        refusal.map_or(Ok(()), |words| Err(ScimFailure::bad_request(&words)))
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
            serde_json::json!([{ "value": view.email, "type": "work", "primary": true }]),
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
               ORDER BY "createdAt", _id"#,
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
                    let text = term.text().map(|text| text.to_lowercase());
                    text == Some(email.to_lowercase())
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
        let user_id = parse_uuid_or_not_found(user_id_raw, READER_NOT_FOUND)?;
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
            return Err(ScimFailure::not_found(READER_NOT_FOUND));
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

    /// The status page's user with the address `email`, which is in lower case.
    async fn reader_at(
        &self,
        conn: &PgScimConnection,
        email: &str,
    ) -> Result<Option<Uuid>, ScimFailure> {
        sqlx::query_scalar(
            r#"SELECT _id FROM "StatusPagePrivateUser"
               WHERE "projectId" = $1 AND "statusPageId" = $2 AND lower(email) = $3 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(conn.project_id)
        .bind(conn.status_page_id.unwrap_or_default())
        .bind(email)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)
    }

    /// The status page's reader at the address the identity provider sends, whom it adds when there
    /// is none (`StatusPageSCIM.ts`).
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
        let described = Value::Object(merge_scim_user_attributes(&Map::new(), body, true));
        let address = status_page_reader_address(&described)
            .ok_or_else(|| ScimFailure::bad_request("Email is required for user creation"))?;
        if !is_valid_email(address) {
            return Err(ScimFailure::bad_request("Email is not in valid format"));
        }
        let email = address.to_ascii_lowercase();
        let reader = match self.reader_at(conn, &email).await? {
            Some(reader) => {
                conn.note(format!("{email} is a user of the status page already."));
                reader
            }
            None => {
                // As the team adds one: the service counts the invitation and emails it, and its
                // link sets their password. They get none here, or they would be listed as joined.
                let reader = json!({
                    "projectId": conn.project_id,
                    "statusPageId": status_page_id,
                    "email": email,
                });
                let reader = self.create("StatusPagePrivateUser", reader).await?;
                conn.note(format!("Added {email} to the status page."));
                reader
            }
        };
        self.get_status_page_user(conn, &reader.to_string()).await
    }

    /// Applies a `PUT` or a `PATCH` to a status page's user: another address is theirs from then on,
    /// and one who is deactivated is taken off the page, where the connection removes people
    /// (`#14489` #11).
    ///
    /// Below the plan SCIM needs, they are still taken off, and keep their address. A request that
    /// asks for nothing new is answered, and one with another address is refused.
    pub(crate) async fn update_status_page_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
        body: &serde_json::Value,
        is_put: bool,
        base_url: &str,
    ) -> Result<serde_json::Value, ScimFailure> {
        let mut user = self.get_status_page_user(conn, user_id_raw).await?;
        let user_id = parse_uuid_or_not_found(&user.record.id, READER_NOT_FOUND)?;
        let deactivates = requested_user_active(body, is_put) == Some(false);
        let is_taken_off = deactivates && conn.auto_deprovision_users;
        // Of a reader, only the address they sign in with is kept. A change of another one, such as
        // the one at home, leaves it as it is.
        let kept = Map::from_iter([(
            "emails".to_string(),
            json!([{ "value": user.email, "type": "work", "primary": true }]),
        )]);
        let described = Value::Object(merge_scim_user_attributes(&kept, body, is_put));
        let address = status_page_reader_address(&described)
            .filter(|address| !address.eq_ignore_ascii_case(&user.email));
        if conn.config.below_plan {
            if address.is_some() && !is_taken_off {
                return Err(ScimFailure::below_plan(&conn.config.stopped_message()));
            }
            conn.note(BELOW_PLAN_STEP);
        }
        if deactivates && !is_taken_off {
            conn.note(REMOVES_NOBODY_STEP);
        }
        if is_taken_off {
            self.delete_status_page_user(conn, user_id_raw).await?;
        } else if let Some(address) = address {
            if !is_valid_email(address) {
                return Err(ScimFailure::bad_request("Email is not in valid format"));
            }
            let address = address.to_ascii_lowercase();
            if self.reader_at(conn, &address).await?.is_some() {
                return Err(ScimFailure::conflict(&format!(
                    "Another user of this status page has the userName \"{address}\"."
                )));
            }
            // With the hooks of every write of it: a link already mailed to the old address works
            // no more, and the old address is told (`StatusPagePrivateUserService`).
            let update = scim_email_update_by(user_id, &address);
            self.service
                .update_by(table("StatusPagePrivateUser")?, update)
                .await
                .map_err(write_fail)?;
            conn.note(format!(
                "The user's address was {}, and is {address} now.",
                user.email
            ));
            user.record.user_name = address.clone();
            user.record.display_name = address.clone();
            user.email = address;
        } else if !deactivates {
            conn.note(
                "The request changes nothing: of a status page's user, only the address is kept.",
            );
        }
        // Somebody who stays, because the connection removes nobody, is active as before.
        user.record.active = !is_taken_off;
        Ok(Self::render_user_view(base_url, &user))
    }

    /// Hard-deletes a `"StatusPagePrivateUser"` (cascading its sessions so address and password
    /// hash do not linger, `#14489` #11), and answers the address they had.
    pub(crate) async fn delete_status_page_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
    ) -> Result<String, ScimFailure> {
        if !conn.auto_deprovision_users {
            return Err(ScimFailure::bad_request(
                STATUS_PAGE_AUTO_DEPROVISION_DISABLED,
            ));
        }
        let status_page_id = conn.status_page_id.unwrap_or_default();
        let user_id = parse_uuid_or_not_found(user_id_raw, READER_NOT_FOUND)?;
        let deleted: Option<Option<String>> = sqlx::query_scalar(
            r#"DELETE FROM "StatusPagePrivateUser"
               WHERE _id = $1 AND "projectId" = $2 AND "statusPageId" = $3 AND "deletedAt" IS NULL
               RETURNING email"#,
        )
        .bind(user_id)
        .bind(conn.project_id)
        .bind(status_page_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;
        let email = deleted.ok_or_else(|| ScimFailure::not_found(READER_NOT_FOUND))?;
        (self.service)
            .announce_delete("StatusPagePrivateUser", &[user_id], conn.project_id)
            .await;
        conn.note("The user may not read the status page any more, and is signed out of it.");
        Ok(email.unwrap_or_default())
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

/// Default per-IP rate limit on unauthenticated `POST /scim/oauth/token` requests.
pub const SCIM_OAUTH_TOKEN_RATE_LIMIT_PER_IP: u64 = 60;
/// Rate-limit window in seconds for `POST /scim/oauth/token`.
pub const SCIM_OAUTH_TOKEN_RATE_LIMIT_WINDOW_SECS: u64 = 60;

#[derive(Clone)]
struct ScimOAuthRateLimiter {
    store: Arc<CacheRateLimitStore>,
    client_ip: ClientIpResolver,
    limit: u64,
    window_seconds: u64,
}

impl ScimOAuthRateLimiter {
    fn new(limit: u64, window_seconds: u64, client_ip: ClientIpResolver) -> Self {
        Self {
            store: Arc::new(CacheRateLimitStore::new(Arc::new(LocalCacheBackend::new(
                4096,
            )))),
            client_ip,
            limit: limit.max(1),
            window_seconds: window_seconds.max(1),
        }
    }

    async fn check(&self, headers: &HeaderMap, peer: Option<std::net::IpAddr>) -> Option<Response> {
        let now_ms = self.store.now_ms();
        let window_index = window_index_for(now_ms, self.window_seconds);
        let client = self.client_ip.resolve(headers, peer).map_or_else(
            || "unknown".to_string(),
            |ip| sanitize_key_segment(&ip, false),
        );
        let counters = [ClientCounterSpec {
            scope: "scim_oauth_token",
            limit: self.limit,
            ipv6_network_limit: Some(self.limit.saturating_mul(10)),
            key_prefix: "scim:oauth-token:rl:i:".to_string(),
            window_index,
        }];
        let ttl_seconds = self.window_seconds.saturating_mul(2);
        if let Ok(Some(_)) =
            count_client_request(self.store.as_ref(), &client, ttl_seconds, &[], &counters).await
        {
            let retry_after = seconds_until_window_end(now_ms, self.window_seconds);
            return Some(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many SCIM token requests. Please retry later.",
                Some(retry_after),
            ));
        }
        None
    }
}

/// Builds the PostgreSQL-backed SCIM `/identity` router (Project SCIM + StatusPage SCIM
/// with full Schemas, ResourceTypes, Bulk, Users, Groups, and OAuth token parity).
pub fn build_pg_scim_identity_router(state: Arc<PgScimApiState>) -> Router {
    build_pg_scim_identity_router_with_oauth_limit(
        state,
        SCIM_OAUTH_TOKEN_RATE_LIMIT_PER_IP,
        SCIM_OAUTH_TOKEN_RATE_LIMIT_WINDOW_SECS,
        ClientIpResolver::default(),
    )
}

/// Builds the SCIM `/identity` router with an explicit per-IP OAuth token rate limit and
/// client IP resolver.
pub fn build_pg_scim_identity_router_with_oauth_limit(
    state: Arc<PgScimApiState>,
    oauth_limit_per_ip: u64,
    oauth_window_seconds: u64,
    client_ip: ClientIpResolver,
) -> Router {
    let oauth_limiter =
        ScimOAuthRateLimiter::new(oauth_limit_per_ip, oauth_window_seconds, client_ip);
    let oauth_router = Router::new()
        .route("/scim/oauth/token", post(pg_scim_oauth_token))
        .layer(Extension(oauth_limiter))
        .layer(DefaultBodyLimit::max(SCIM_OAUTH_TOKEN_MAX_BODY_BYTES));
    let scim_v2_router = Router::new()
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
        .merge(scim_routes::routes());
    oauth_router.merge(scim_v2_router).with_state(state)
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

/// What became of a client's request for an access token, or its refusal, with whether the client
/// authenticated with HTTP Basic.
type AccessToken = Result<String, (TokenRefusal, bool)>;

/// The access token for the connection a client names, or why it gets none (RFC 6749, section 4.4).
fn access_token_for(
    state: &PgScimApiState,
    grant_type: Option<&str>,
    client: &Result<(String, String, bool), TokenRefusal>,
    found: &Result<Option<(ScimConnectionType, PgScimConnection)>, sqlx::Error>,
    now: DateTime<Utc>,
) -> AccessToken {
    let refused = |error, description| Err((bad_token_request(error, description), false));
    match grant_type {
        None | Some("") => {
            return refused(
                "invalid_request",
                "grant_type is required: client_credentials.",
            )
        }
        Some("client_credentials") => {}
        Some(_) => {
            return refused(
                "unsupported_grant_type",
                "SCIM connections take the client_credentials grant only.",
            )
        }
    }
    let (_, secret, via_basic) = client.as_ref().map_err(|refusal| (*refusal, false))?;
    let found = found.as_ref().map_err(|_| (SERVER_ERROR, false))?;
    let Some((kind, conn, hash)) = found.as_ref().and_then(|(kind, conn)| {
        let hash = conn.config.match_oauth_client_secret(secret, now)?;
        Some((*kind, conn, hash))
    }) else {
        return Err((INVALID_CLIENT, *via_basic));
    };
    let id = conn.config.id.to_string();
    sign_scim_access_token(&state.token_signing_key, &id, kind, &hash, now)
        .or(Err((SERVER_ERROR, false)))
}

/// Gives a connection's client an access token, or refuses it. Either is in the connection's log
/// when the client is one OneUptime knows: a secret that expired stops provisioning, and its
/// administrators look there for why.
async fn pg_scim_oauth_token(
    State(state): State<Arc<PgScimApiState>>,
    Extension(limiter): Extension<ScimOAuthRateLimiter>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Some(refusal) = limiter.check(&headers, peer).await {
        return refusal;
    }
    let now = Utc::now();
    if let Err(refusal) = pg_scim_license_gate(&state, now).await {
        return refusal;
    }
    let params = match parse_oauth_token_params(&body) {
        Ok(params) => params,
        Err(description) => {
            return token_response(Err((
                bad_token_request("invalid_request", description),
                false,
            )));
        }
    };
    let client = token_client_credentials(&headers, &params);
    let id = client
        .as_ref()
        .ok()
        .and_then(|(id, ..)| hyphenated_uuid(id));
    let found = match id {
        Some(id) => state.store.find_any_connection(id).await,
        None => Ok(None),
    };
    let grant_type = params.get("grant_type").map(String::as_str);
    let token = access_token_for(&state, grant_type, &client, &found, now);
    if let (Ok((_, secret, _)), Ok(Some((_, conn)))) = (&client, &found) {
        let (status, http_status_code, said) = match &token {
            Ok(_) => {
                let minutes = SCIM_OAUTH_TOKEN_TTL_SECS / 60;
                let said = format!("Issued an access token for {minutes} minutes.");
                ("Success", StatusCode::OK, said)
            }
            Err((refusal, _)) => {
                let why = if refusal.status == StatusCode::UNAUTHORIZED {
                    client_secret_refusal(&conn.config, secret)
                } else {
                    refusal.description.to_string()
                };
                ("Error", refusal.status, format!("Refused: {why}"))
            }
        };
        conn.note(said.as_str());
        let entry = ScimLogEntry {
            operation_type: "IssueAccessToken",
            status,
            status_message: &said,
            http_method: "POST",
            request_path: "/scim/oauth/token",
            http_status_code,
            ..ScimLogEntry::default()
        };
        state.store.record_scim_log(conn, entry).await;
    }
    token_response(token)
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
    (caller, session): (&Caller, &Session),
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
    .map_err(|err| caller.thrown_error(&err))?;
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
    let mut server_set_columns = rotated_secret_columns(
        updated.oauth_client_secret_hash.as_deref().unwrap_or(""),
        updated.oauth_previous_client_secret_hash.clone(),
    );
    server_set_columns.insert(
        "oauthClientSecretExpiresAt".to_string(),
        updated
            .oauth_client_secret_expires_at
            .map_or(Value::Null, |dt| Value::String(dt.to_rfc3339())),
    );
    server_set_columns.insert(
        "oauthPreviousClientSecretExpiresAt".to_string(),
        updated
            .oauth_previous_client_secret_expires_at
            .map_or(Value::Null, |dt| Value::String(dt.to_rfc3339())),
    );
    pg_update_scim_oauth_secrets(
        state,
        (caller, &session),
        is_status_page,
        updated.id,
        Map::new(),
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
    let server_set_columns = Map::from_iter([
        ("oauthPreviousClientSecretHash".to_string(), Value::Null),
        (
            "oauthPreviousClientSecretExpiresAt".to_string(),
            Value::Null,
        ),
    ]);
    let mut updated = conn.config;
    updated.clear_previous_oauth_secret();
    pg_update_scim_oauth_secrets(
        state,
        (caller, &session),
        is_status_page,
        updated.id,
        Map::new(),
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

    #[tokio::test]
    async fn scim_hooks_strip_direct_oauth_client_secret_hash_writes_for_non_root() {
        let hooks = ScimBearerTokenHooks::new(Arc::new(RwLock::new("enc-secret".to_string())));
        let executor = Arc::new(ou_db_pg::InMemoryPgExecutor::new());
        let service = PgService::new(executor, ou_db_pg::PgServiceConfig::default());
        let Some(table) = find_table(PROJECT_SCIM_TABLE) else {
            return;
        };
        let ctx = HookContext {
            service: &service,
            table,
        };

        let user_props = InteractionProps::for_user(Uuid::new_v4().to_string(), None::<String>);
        let create_by = CreateBy::new(
            serde_json::json!({
                "oauthClientSecretHash": "attacker-hash",
                "oauthPreviousClientSecretHash": "attacker-prev-hash"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            user_props.clone(),
        );
        let on_create = hooks.on_before_create(ctx, create_by).await;
        assert!(on_create.is_ok());
        if let Ok(on_create) = on_create {
            assert!(!on_create
                .create_by
                .data
                .contains_key("oauthClientSecretHash"));
            assert!(!on_create
                .create_by
                .data
                .contains_key("oauthPreviousClientSecretHash"));
        }

        let update_by = UpdateBy::by_id(
            Uuid::new_v4(),
            serde_json::json!({
                "oauthClientSecretHash": "attacker-hash",
                "oauthPreviousClientSecretHash": "attacker-prev-hash"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            user_props,
        );
        let on_update = hooks.on_before_update(ctx, update_by).await;
        assert!(on_update.is_ok());
        if let Ok(on_update) = on_update {
            assert!(!on_update
                .update_by
                .data
                .contains_key("oauthClientSecretHash"));
            assert!(!on_update
                .update_by
                .data
                .contains_key("oauthPreviousClientSecretHash"));
        }
    }
}

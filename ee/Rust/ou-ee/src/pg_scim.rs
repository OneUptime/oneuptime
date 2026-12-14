//! PostgreSQL-backed SCIM 2.0 store & HTTP routers for Project SCIM, StatusPage SCIM
//! (with full Schemas, ResourceTypes, and Bulk parity), OAuth 2.0 token issuance, and
//! dual-secret rotation.
//!
//! Reads and writes Node's exact tables: `ProjectSCIM`, `StatusPageSCIM`, `ProjectSCIMUser`,
//! `User`, `Team`, `TeamMember`, `StatusPagePrivateUser`, `StatusPagePrivateUserSession`,
//! and `Project`.

use crate::caller::{thrown, with_callers, Caller, EeAuth, Session, NOT_YOUR_PROJECTS_DATA};
use crate::license::{EnterpriseFeature, LicenseProvider};
use crate::scim::{
    bad_token_request, callers_project, evaluate_below_plan_scim, group_to_scim_json,
    hyphenated_uuid, listed_member_ids, may_update, parse_scim_filter, plan_scim_group_patch,
    read_bulk_request, read_scim_access_token, requested_user_active, rotated_secret_columns,
    scim_answer, scim_deleted, scim_error_response, scim_group_patch_below_plan,
    scim_json_response, scim_unauthorized, sign_scim_access_token, token_client_credentials,
    token_response, unanswered_user_filter, user_to_scim_json, BelowPlanDecision, BulkAction,
    BulkDone, BulkOperation, ScimConnectionConfig, ScimConnectionType, ScimFailure, ScimFilterTerm,
    ScimGroupPatchAction, ScimGroupRecord, ScimUpdateBelowPlan, ScimUserRecord,
    ACCESS_TOKEN_SECRET_ENDED, BEARER_REQUIRED, INVALID_CLIENT, NO_CONNECTION_TAKES_THEM,
    PROJECT_GROUP_NOT_FOUND, PROJECT_USER_NOT_FOUND, SCIM_BULK_MAX_OPERATIONS,
    SCIM_BULK_RESPONSE_SCHEMA, SCIM_GROUP_SCHEMA, SCIM_LIST_SCHEMA, SCIM_UNAVAILABLE_MESSAGE,
    SCIM_USER_SCHEMA, SERVER_ERROR, UNASSIGNED_TEAM_NAME,
};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use ou_auth::crypto_tokens::TokenSigningKey;
use serde::Deserialize;
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Loaded SCIM connection row from `"ProjectSCIM"` or `"StatusPageSCIM"`.
#[derive(Debug, Clone)]
pub struct PgScimConnection {
    /// Core credentials & below-plan posture.
    pub config: ScimConnectionConfig,
    /// Owning project UUID.
    pub project_id: Uuid,
    /// Owning status page UUID (for `StatusPageSCIM` only).
    pub status_page_id: Option<Uuid>,
}

/// PostgreSQL store for Project SCIM and StatusPage SCIM provisioning.
#[derive(Clone)]
pub struct PgScimStore {
    pool: PgPool,
    is_billing_enabled: bool,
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
    Option<String>,
);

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

impl PgScimStore {
    /// Creates a new PostgreSQL SCIM store.
    pub fn new(pool: PgPool, is_billing_enabled: bool) -> Self {
        Self {
            pool,
            is_billing_enabled,
        }
    }

    /// Loads one `"ProjectSCIM"` connection joined with its `"Project"."planName"`.
    pub async fn find_project_connection(
        &self,
        scim_id: Uuid,
    ) -> Result<Option<PgScimConnection>, sqlx::Error> {
        let row: Option<ProjectScimConnRow> = sqlx::query_as(
            r#"SELECT s._id, s."projectId", s."bearerToken",
                      s."oauthClientSecretHash", s."oauthClientSecretExpiresAt",
                      s."oauthPreviousClientSecretHash", s."oauthPreviousClientSecretExpiresAt",
                      p."planName"
               FROM "ProjectSCIM" s
               JOIN "Project" p ON p._id = s."projectId" AND p."deletedAt" IS NULL
               WHERE s._id = $1 AND s."deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(scim_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(
            |(id, project_id, bearer, cur_hash, cur_exp, prev_hash, prev_exp, plan_name)| {
                PgScimConnection {
                    config: ScimConnectionConfig {
                        id,
                        scope_id: project_id.to_string(),
                        below_plan: is_plan_below_scim(
                            self.is_billing_enabled,
                            plan_name.as_deref(),
                        ),
                        bearer_token_hash: Some(bearer),
                        oauth_client_secret_hash: cur_hash,
                        oauth_client_secret_expires_at: cur_exp,
                        oauth_previous_client_secret_hash: prev_hash,
                        oauth_previous_client_secret_expires_at: prev_exp,
                    },
                    project_id,
                    status_page_id: None,
                }
            },
        ))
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
                plan_name,
            )| PgScimConnection {
                config: ScimConnectionConfig {
                    id,
                    scope_id: project_id.to_string(),
                    below_plan: is_plan_below_scim(self.is_billing_enabled, plan_name.as_deref()),
                    bearer_token_hash: Some(bearer),
                    oauth_client_secret_hash: cur_hash,
                    oauth_client_secret_expires_at: cur_exp,
                    oauth_previous_client_secret_hash: prev_hash,
                    oauth_previous_client_secret_expires_at: prev_exp,
                },
                project_id,
                status_page_id: Some(status_page_id),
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
        sqlx::query(sql)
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

    /// Reconciles a user's membership in `"Unassigned"` based on whether they have any real groups.
    async fn reconcile_unassigned_membership(
        &self,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        let real = self.real_group_ids_for_user(project_id, user_id).await?;
        let unassigned_id = self.ensure_unassigned_team(project_id).await?;
        if real.is_empty() {
            let exists: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT _id FROM "TeamMember"
                   WHERE "projectId" = $1 AND "teamId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(unassigned_id)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?;
            if exists.is_none() {
                sqlx::query(
                    r#"INSERT INTO "TeamMember"
                       (_id, version, "teamId", "projectId", "userId",
                        "hasAcceptedInvitation", "invitationAcceptedAt")
                       VALUES ($1, 1, $2, $3, $4, true, NOW())"#,
                )
                .bind(Uuid::new_v4())
                .bind(unassigned_id)
                .bind(project_id)
                .bind(user_id)
                .execute(&self.pool)
                .await?;
            }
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
            .await?;
        }
        Ok(())
    }

    /// Lists Project SCIM users matching `terms`.
    pub(crate) async fn list_project_users(
        &self,
        conn: &PgScimConnection,
        terms: &[ScimFilterTerm],
    ) -> Result<Vec<ScimUserRecord>, ScimFailure> {
        type ScimUserRow = (
            Uuid,
            Option<String>,
            Option<String>,
            bool,
            String,
            Option<String>,
        );
        let rows: Vec<ScimUserRow> = sqlx::query_as(
            r#"SELECT su."userId", su."userName", su."externalId", su."isActive",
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
        for (user_id, scim_user_name, external_id, is_active, email, display_name) in rows {
            let user_name = scim_user_name.unwrap_or(email);
            let id_str = user_id.to_string();
            let matches = terms.iter().all(|term| {
                let expected = term
                    .value
                    .as_str()
                    .map_or_else(|| term.value.to_string(), ToString::to_string)
                    .to_lowercase();
                match term.attribute.as_str() {
                    "username" => user_name.to_lowercase() == expected,
                    "id" => id_str.to_lowercase() == expected,
                    _ => {
                        term.attribute == "externalid"
                            && external_id
                                .as_deref()
                                .is_some_and(|e| e.to_lowercase() == expected)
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
            out.push(ScimUserRecord {
                id: id_str,
                display_name: display_name.unwrap_or_else(|| user_name.clone()),
                user_name,
                active: is_active,
                groups,
            });
        }
        Ok(out)
    }

    /// Reads one Project SCIM user by `user_id`.
    pub(crate) async fn get_project_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
    ) -> Result<ScimUserRecord, ScimFailure> {
        let user_id = parse_uuid_or_not_found(user_id_raw, PROJECT_USER_NOT_FOUND)?;
        let row: Option<(Option<String>, bool, String, Option<String>)> = sqlx::query_as(
            r#"SELECT su."userName", su."isActive", u.email, u.name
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
        let Some((scim_user_name, is_active, email, display_name)) = row else {
            return Err(ScimFailure::not_found(PROJECT_USER_NOT_FOUND));
        };
        let user_name = scim_user_name.unwrap_or(email);
        let groups = self
            .real_group_ids_for_user(conn.project_id, user_id)
            .await
            .map_err(db_fail)?;
        Ok(ScimUserRecord {
            id: user_id.to_string(),
            display_name: display_name.unwrap_or_else(|| user_name.clone()),
            user_name,
            active: is_active,
            groups,
        })
    }

    /// Provisions a Project SCIM user into `"User"`, `"ProjectSCIMUser"`, and `"TeamMember"`.
    pub(crate) async fn create_project_user(
        &self,
        conn: &PgScimConnection,
        body: &serde_json::Value,
    ) -> Result<ScimUserRecord, ScimFailure> {
        let user_name = body
            .get("userName")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ScimFailure::bad_request("userName is required"))?;
        let email = user_name.to_ascii_lowercase();
        let display_name = body
            .get("displayName")
            .and_then(|v| v.as_str())
            .unwrap_or(user_name);
        let external_id = body.get("externalId").and_then(|v| v.as_str());
        let active = requested_user_active(body, true).unwrap_or(true);

        let existing_user: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "User" WHERE lower(email) = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(&email)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;

        let user_id = match existing_user {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "User" (_id, version, name, email, slug)
                       VALUES ($1, 1, $2, $3, $4)"#,
                )
                .bind(id)
                .bind(display_name)
                .bind(&email)
                .bind(slug_for("user", id))
                .execute(&self.pool)
                .await
                .map_err(db_fail)?;
                id
            }
        };

        let existing_link: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "ProjectSCIMUser"
               WHERE "projectScimId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(conn.config.id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;

        if let Some(link_id) = existing_link {
            sqlx::query(
                r#"UPDATE "ProjectSCIMUser"
                   SET "isActive" = $2, "userName" = $3, "externalId" = COALESCE($4, "externalId"),
                       "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(link_id)
            .bind(active)
            .bind(user_name)
            .bind(external_id)
            .execute(&self.pool)
            .await
            .map_err(db_fail)?;
        } else {
            sqlx::query(
                r#"INSERT INTO "ProjectSCIMUser"
                   (_id, version, "projectId", "projectScimId", "userId",
                    "isActive", "userName", "externalId")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
            )
            .bind(Uuid::new_v4())
            .bind(conn.project_id)
            .bind(conn.config.id)
            .bind(user_id)
            .bind(active)
            .bind(user_name)
            .bind(external_id)
            .execute(&self.pool)
            .await
            .map_err(db_fail)?;
        }

        if active {
            self.reconcile_unassigned_membership(conn.project_id, user_id)
                .await
                .map_err(db_fail)?;
        }
        self.get_project_user(conn, &user_id.to_string()).await
    }

    /// Updates or deprovisions a Project SCIM user.
    pub(crate) async fn update_project_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
        body: &serde_json::Value,
        is_put: bool,
    ) -> Result<serde_json::Value, ScimFailure> {
        let mut user = self.get_project_user(conn, user_id_raw).await?;
        let user_id = parse_uuid_or_not_found(&user.id, PROJECT_USER_NOT_FOUND)?;
        if let Some(active) = requested_user_active(body, is_put) {
            user.active = active;
            sqlx::query(
                r#"UPDATE "ProjectSCIMUser"
                   SET "isActive" = $3, "updatedAt" = NOW()
                   WHERE "projectScimId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(conn.config.id)
            .bind(user_id)
            .bind(active)
            .execute(&self.pool)
            .await
            .map_err(db_fail)?;
            if !active {
                sqlx::query(
                    r#"UPDATE "TeamMember"
                       SET "deletedAt" = NOW(), "updatedAt" = NOW()
                       WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(conn.project_id)
                .bind(user_id)
                .execute(&self.pool)
                .await
                .map_err(db_fail)?;
                user.groups.clear();
            }
        }
        if is_put {
            if let Some(name) = body.get("displayName").and_then(|v| v.as_str()) {
                user.display_name = name.to_string();
                sqlx::query(r#"UPDATE "User" SET name = $2, "updatedAt" = NOW() WHERE _id = $1"#)
                    .bind(user_id)
                    .bind(name)
                    .execute(&self.pool)
                    .await
                    .map_err(db_fail)?;
            }
        }
        Ok(user_to_scim_json(&user))
    }

    /// Deletes a Project SCIM user link and removes all project team memberships.
    pub(crate) async fn delete_project_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
    ) -> Result<(), ScimFailure> {
        let user_id = parse_uuid_or_not_found(user_id_raw, PROJECT_USER_NOT_FOUND)?;
        let res = sqlx::query(
            r#"UPDATE "ProjectSCIMUser"
               SET "deletedAt" = NOW(), "isActive" = false, "updatedAt" = NOW()
               WHERE "projectScimId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(conn.config.id)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(db_fail)?;
        if res.rows_affected() == 0 {
            return Err(ScimFailure::not_found(PROJECT_USER_NOT_FOUND));
        }
        sqlx::query(
            r#"UPDATE "TeamMember"
               SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(conn.project_id)
        .bind(user_id)
        .execute(&self.pool)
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
            sqlx::query(
                r#"INSERT INTO "TeamMember"
                   (_id, version, "teamId", "projectId", "userId",
                    "hasAcceptedInvitation", "invitationAcceptedAt")
                   VALUES ($1, 1, $2, $3, $4, true, NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(team_id)
            .bind(conn.project_id)
            .bind(uid)
            .execute(&self.pool)
            .await
            .map_err(db_fail)?;
            touched.insert(uid);
        }
        for uid in touched {
            self.reconcile_unassigned_membership(conn.project_id, uid)
                .await
                .map_err(db_fail)?;
        }
        Ok(())
    }

    /// Creates a SCIM-linked `"Team"` and diff-adds valid SCIM members.
    pub(crate) async fn create_project_group(
        &self,
        conn: &PgScimConnection,
        body: &serde_json::Value,
    ) -> Result<ScimGroupRecord, ScimFailure> {
        let display_name = body
            .get("displayName")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .ok_or_else(|| ScimFailure::bad_request("displayName is required"))?;
        let member_ids = listed_member_ids(body.get("members"))?;
        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team"
               (_id, version, "projectId", name, slug, "scimGroupLinkedAt")
               VALUES ($1, 1, $2, $3, $4, NOW())"#,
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
        self.get_project_group(conn, &team_id.to_string()).await
    }

    /// Applies RFC 7644 group PATCH operations with diff-only `"TeamMember"` updates.
    pub(crate) async fn patch_project_group(
        &self,
        conn: &PgScimConnection,
        group_id_raw: &str,
        operations: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, ScimFailure> {
        let group = self.get_project_group(conn, group_id_raw).await?;
        let team_id = parse_uuid_or_not_found(&group.id, PROJECT_GROUP_NOT_FOUND)?;
        let mut actions = plan_scim_group_patch(operations);
        if conn.config.below_plan {
            let (verdict, allowed) =
                scim_group_patch_below_plan(&actions, &group.display_name, &group.members);
            if verdict == ScimUpdateBelowPlan::Refused {
                return Err(ScimFailure::below_plan(
                    "Upgrade your plan to modify SCIM groups",
                ));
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
        Ok(group_to_scim_json(&refreshed))
    }

    /// Replaces a SCIM group's name and member list (PUT).
    pub(crate) async fn replace_project_group(
        &self,
        conn: &PgScimConnection,
        group_id_raw: &str,
        body: &serde_json::Value,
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
        Ok(group_to_scim_json(&refreshed))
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
            self.reconcile_unassigned_membership(conn.project_id, uid)
                .await
                .map_err(db_fail)?;
        }
        Ok(())
    }

    /// Lists `"StatusPagePrivateUser"` rows matching `terms`.
    pub(crate) async fn list_status_page_users(
        &self,
        conn: &PgScimConnection,
        terms: &[ScimFilterTerm],
    ) -> Result<Vec<ScimUserRecord>, ScimFailure> {
        let status_page_id = conn.status_page_id.unwrap_or_default();
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT _id, email FROM "StatusPagePrivateUser"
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
            .filter_map(|(id, email)| {
                let email = email?;
                let matches = terms.iter().all(|term| {
                    let expected = term
                        .value
                        .as_str()
                        .map_or_else(|| term.value.to_string(), ToString::to_string)
                        .to_lowercase();
                    email.to_lowercase() == expected
                });
                matches.then(|| ScimUserRecord {
                    id: id.to_string(),
                    display_name: email.clone(),
                    user_name: email,
                    active: true,
                    groups: BTreeSet::new(),
                })
            })
            .collect())
    }

    /// Reads one `"StatusPagePrivateUser"` by ID.
    pub(crate) async fn get_status_page_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
    ) -> Result<ScimUserRecord, ScimFailure> {
        let status_page_id = conn.status_page_id.unwrap_or_default();
        let user_id = parse_uuid_or_not_found(user_id_raw, "User not found")?;
        let email: Option<String> = sqlx::query_scalar(
            r#"SELECT email FROM "StatusPagePrivateUser"
               WHERE _id = $1 AND "projectId" = $2 AND "statusPageId" = $3 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(user_id)
        .bind(conn.project_id)
        .bind(status_page_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?
        .flatten();
        let Some(email) = email else {
            return Err(ScimFailure::not_found("User not found"));
        };
        Ok(ScimUserRecord {
            id: user_id.to_string(),
            display_name: email.clone(),
            user_name: email,
            active: true,
            groups: BTreeSet::new(),
        })
    }

    /// Creates a `"StatusPagePrivateUser"` row.
    pub(crate) async fn create_status_page_user(
        &self,
        conn: &PgScimConnection,
        body: &serde_json::Value,
    ) -> Result<ScimUserRecord, ScimFailure> {
        let status_page_id = conn.status_page_id.unwrap_or_default();
        let user_name = body
            .get("userName")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ScimFailure::bad_request("userName is required"))?;
        let email = user_name.to_ascii_lowercase();
        let existing: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "StatusPagePrivateUser"
               WHERE "projectId" = $1 AND "statusPageId" = $2 AND lower(email) = $3 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(conn.project_id)
        .bind(status_page_id)
        .bind(&email)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_fail)?;
        let id = match existing {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "StatusPagePrivateUser"
                       (_id, version, "projectId", "statusPageId", email, "isSsoUser")
                       VALUES ($1, 1, $2, $3, $4, true)"#,
                )
                .bind(id)
                .bind(conn.project_id)
                .bind(status_page_id)
                .bind(&email)
                .execute(&self.pool)
                .await
                .map_err(db_fail)?;
                id
            }
        };
        Ok(ScimUserRecord {
            id: id.to_string(),
            display_name: email.clone(),
            user_name: email,
            active: true,
            groups: BTreeSet::new(),
        })
    }

    /// Updates or deactivates a `"StatusPagePrivateUser"` (revoking `"StatusPagePrivateUserSession"` on deactivate).
    pub(crate) async fn update_status_page_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
        body: &serde_json::Value,
        is_put: bool,
    ) -> Result<serde_json::Value, ScimFailure> {
        let mut user = self.get_status_page_user(conn, user_id_raw).await?;
        let user_id = parse_uuid_or_not_found(&user.id, "User not found")?;
        if requested_user_active(body, is_put) == Some(false) {
            self.delete_status_page_user(conn, user_id_raw).await?;
            user.active = false;
            return Ok(user_to_scim_json(&user));
        }
        if is_put {
            if let Some(new_email) = body
                .get("userName")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let lowered = new_email.to_ascii_lowercase();
                sqlx::query(
                    r#"UPDATE "StatusPagePrivateUser" SET email = $2, "updatedAt" = NOW() WHERE _id = $1"#,
                )
                .bind(user_id)
                .bind(&lowered)
                .execute(&self.pool)
                .await
                .map_err(db_fail)?;
                user.user_name = lowered.clone();
                user.display_name = lowered;
            }
        }
        Ok(user_to_scim_json(&user))
    }

    /// Soft-deletes a `"StatusPagePrivateUser"` and revokes all its `"StatusPagePrivateUserSession"` rows.
    pub(crate) async fn delete_status_page_user(
        &self,
        conn: &PgScimConnection,
        user_id_raw: &str,
    ) -> Result<(), ScimFailure> {
        let status_page_id = conn.status_page_id.unwrap_or_default();
        let user_id = parse_uuid_or_not_found(user_id_raw, "User not found")?;
        let res = sqlx::query(
            r#"UPDATE "StatusPagePrivateUser"
               SET "deletedAt" = NOW(), "updatedAt" = NOW()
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
        sqlx::query(
            r#"UPDATE "StatusPagePrivateUserSession"
               SET "isRevoked" = true,
                   "revokedAt" = NOW(),
                   "revokedReason" = 'scim-deprovisioned',
                   "updatedAt" = NOW()
               WHERE "statusPagePrivateUserId" = $1
                 AND "isRevoked" = false
                 AND "deletedAt" IS NULL"#,
        )
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(db_fail)?;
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
        None => connection
            .filter(|conn| conn.config.verify_bearer_token(bearer))
            .ok_or_else(|| scim_unauthorized(NO_CONNECTION_TAKES_THEM)),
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
    let params: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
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
    scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
            "patch": { "supported": true },
            "bulk": {
                "supported": true,
                "maxOperations": SCIM_BULK_MAX_OPERATIONS,
                "maxPayloadSize": 1048576
            },
            "filter": { "supported": true, "maxResults": 200 }
        }),
    )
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
    Ok(scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": [SCIM_LIST_SCHEMA],
            "totalResults": 2,
            "Resources": [{ "id": SCIM_USER_SCHEMA }, { "id": SCIM_GROUP_SCHEMA }]
        }),
    ))
}

async fn pg_status_page_schemas(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_gate_and_auth(&state, &scim_id, &headers, true).await?;
    Ok(scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": [SCIM_LIST_SCHEMA],
            "totalResults": 1,
            "Resources": [{ "id": SCIM_USER_SCHEMA }]
        }),
    ))
}

async fn pg_project_resource_types(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    Ok(scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": [SCIM_LIST_SCHEMA],
            "totalResults": 2,
            "Resources": [{ "id": "User" }, { "id": "Group" }]
        }),
    ))
}

async fn pg_status_page_resource_types(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_gate_and_auth(&state, &scim_id, &headers, true).await?;
    Ok(scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": [SCIM_LIST_SCHEMA],
            "totalResults": 1,
            "Resources": [{ "id": "User" }]
        }),
    ))
}

#[derive(Deserialize)]
struct ScimListQuery {
    filter: Option<String>,
}

async fn pg_list_users(
    state: &PgScimApiState,
    scim_id: &str,
    filter: Option<&str>,
    headers: &HeaderMap,
    is_status_page: bool,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(state, scim_id, headers, is_status_page).await?;
    let terms = match filter.filter(|f| !f.is_empty()).map(parse_scim_filter) {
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
    let resources: Vec<serde_json::Value> = list.iter().map(user_to_scim_json).collect();
    Ok(scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": [SCIM_LIST_SCHEMA],
            "totalResults": resources.len(),
            "Resources": resources
        }),
    ))
}

async fn pg_project_list_users(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    Query(q): Query<ScimListQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_list_users(&state, &scim_id, q.filter.as_deref(), &headers, false).await
}

async fn pg_status_page_list_users(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    Query(q): Query<ScimListQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_list_users(&state, &scim_id, q.filter.as_deref(), &headers, true).await
}

async fn pg_create_user(
    state: &PgScimApiState,
    scim_id: &str,
    headers: &HeaderMap,
    body: serde_json::Value,
    is_status_page: bool,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(state, scim_id, headers, is_status_page).await?;
    if evaluate_below_plan_scim(conn.config.below_plan, &Method::POST, "Users", Some(&body))
        == BelowPlanDecision::Reject402
    {
        return Ok(scim_error_response(
            StatusCode::PAYMENT_REQUIRED,
            None,
            "Upgrade your plan to provision new SCIM users",
        ));
    }
    let u = if is_status_page {
        state.store.create_status_page_user(&conn, &body).await
    } else {
        state.store.create_project_user(&conn, &body).await
    }
    .map_err(ScimFailure::into_response)?;
    Ok(scim_json_response(
        StatusCode::CREATED,
        user_to_scim_json(&u),
    ))
}

async fn pg_project_create_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    pg_create_user(&state, &scim_id, &headers, body, false).await
}

async fn pg_status_page_create_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    pg_create_user(&state, &scim_id, &headers, body, true).await
}

async fn pg_project_get_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    Ok(scim_answer(
        state
            .store
            .get_project_user(&conn, &user_id)
            .await
            .map(|u| user_to_scim_json(&u)),
    ))
}

async fn pg_status_page_get_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, true).await?;
    Ok(scim_answer(
        state
            .store
            .get_status_page_user(&conn, &user_id)
            .await
            .map(|u| user_to_scim_json(&u)),
    ))
}

async fn pg_modify_user(
    state: &PgScimApiState,
    scim_id: &str,
    user_id: &str,
    headers: &HeaderMap,
    body: serde_json::Value,
    is_put: bool,
    is_status_page: bool,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(state, scim_id, headers, is_status_page).await?;
    let method = if is_put { Method::PUT } else { Method::PATCH };
    let effective =
        match evaluate_below_plan_scim(conn.config.below_plan, &method, "Users", Some(&body)) {
            BelowPlanDecision::Allow => body,
            BelowPlanDecision::AllowDeprovisionOnly(stripped) => stripped,
            BelowPlanDecision::Reject402 => {
                return Ok(scim_error_response(
                    StatusCode::PAYMENT_REQUIRED,
                    None,
                    "Upgrade your plan to update SCIM users",
                ));
            }
        };
    let outcome = if is_status_page {
        state
            .store
            .update_status_page_user(&conn, user_id, &effective, is_put)
            .await
    } else {
        state
            .store
            .update_project_user(&conn, user_id, &effective, is_put)
            .await
    };
    Ok(scim_answer(outcome))
}

async fn pg_project_put_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    pg_modify_user(&state, &scim_id, &user_id, &headers, body, true, false).await
}

async fn pg_project_patch_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    pg_modify_user(&state, &scim_id, &user_id, &headers, body, false, false).await
}

async fn pg_status_page_put_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    pg_modify_user(&state, &scim_id, &user_id, &headers, body, true, true).await
}

async fn pg_status_page_patch_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    pg_modify_user(&state, &scim_id, &user_id, &headers, body, false, true).await
}

async fn pg_project_delete_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    Ok(scim_deleted(
        state.store.delete_project_user(&conn, &user_id).await,
    ))
}

async fn pg_status_page_delete_user(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, true).await?;
    Ok(scim_deleted(
        state.store.delete_status_page_user(&conn, &user_id).await,
    ))
}

async fn pg_project_list_groups(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    let groups = state
        .store
        .list_project_groups(&conn)
        .await
        .map_err(ScimFailure::into_response)?;
    let resources: Vec<serde_json::Value> = groups.iter().map(group_to_scim_json).collect();
    Ok(scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": [SCIM_LIST_SCHEMA],
            "totalResults": resources.len(),
            "Resources": resources
        }),
    ))
}

async fn pg_project_create_group(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    if evaluate_below_plan_scim(conn.config.below_plan, &Method::POST, "Groups", Some(&body))
        == BelowPlanDecision::Reject402
    {
        return Ok(scim_error_response(
            StatusCode::PAYMENT_REQUIRED,
            None,
            "Upgrade your plan to create SCIM groups",
        ));
    }
    let g = state
        .store
        .create_project_group(&conn, &body)
        .await
        .map_err(ScimFailure::into_response)?;
    Ok(scim_json_response(
        StatusCode::CREATED,
        group_to_scim_json(&g),
    ))
}

async fn pg_project_get_group(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, group_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    Ok(scim_answer(
        state
            .store
            .get_project_group(&conn, &group_id)
            .await
            .map(|g| group_to_scim_json(&g)),
    ))
}

async fn pg_project_put_group(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, group_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    if evaluate_below_plan_scim(conn.config.below_plan, &Method::PUT, "Groups", Some(&body))
        == BelowPlanDecision::Reject402
    {
        return Ok(scim_error_response(
            StatusCode::PAYMENT_REQUIRED,
            None,
            "Upgrade your plan to modify SCIM groups",
        ));
    }
    Ok(scim_answer(
        state
            .store
            .replace_project_group(&conn, &group_id, &body)
            .await,
    ))
}

async fn pg_project_patch_group(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath((scim_id, group_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(&state, &scim_id, &headers, false).await?;
    Ok(scim_answer(
        state
            .store
            .patch_project_group(&conn, &group_id, body.get("Operations"))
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
    body: serde_json::Value,
    is_status_page: bool,
) -> Result<Response, Response> {
    let conn = pg_gate_and_auth(state, scim_id, headers, is_status_page).await?;
    if evaluate_below_plan_scim(conn.config.below_plan, &Method::POST, "Bulk", Some(&body))
        == BelowPlanDecision::Reject402
    {
        return Ok(scim_error_response(
            StatusCode::PAYMENT_REQUIRED,
            None,
            "Upgrade your plan for non-DELETE SCIM bulk operations",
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
    let prefix = if is_status_page {
        format!(
            "{}/identity/status-page-scim/v2/{scim_id}/Users",
            state.public_url
        )
    } else {
        format!("{}/identity/scim/v2/{scim_id}/Users", state.public_url)
    };
    let groups = format!("/scim/v2/{scim_id}/Groups");
    match (op.resource_type, op.action, is_status_page) {
        ("Users", BulkAction::Create, false) => {
            let u = state.store.create_project_user(conn, op.data).await?;
            Ok(done(
                "201",
                format!("{prefix}/{}", u.id),
                Some(user_to_scim_json(&u)),
            ))
        }
        ("Users", BulkAction::Create, true) => {
            let u = state.store.create_status_page_user(conn, op.data).await?;
            Ok(done(
                "201",
                format!("{prefix}/{}", u.id),
                Some(user_to_scim_json(&u)),
            ))
        }
        ("Users", BulkAction::Replace(id), false) => {
            let u = state
                .store
                .update_project_user(conn, id, op.data, true)
                .await?;
            Ok(done("200", format!("{prefix}/{id}"), Some(u)))
        }
        ("Users", BulkAction::Replace(id), true) => {
            let u = state
                .store
                .update_status_page_user(conn, id, op.data, true)
                .await?;
            Ok(done("200", format!("{prefix}/{id}"), Some(u)))
        }
        ("Users", BulkAction::Patch(id), false) => {
            let u = state
                .store
                .update_project_user(conn, id, op.data, false)
                .await?;
            Ok(done("200", format!("{prefix}/{id}"), Some(u)))
        }
        ("Users", BulkAction::Patch(id), true) => {
            let u = state
                .store
                .update_status_page_user(conn, id, op.data, false)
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
            let g = state.store.create_project_group(conn, op.data).await?;
            Ok(done(
                "201",
                format!("{groups}/{}", g.id),
                Some(group_to_scim_json(&g)),
            ))
        }
        ("Groups", BulkAction::Replace(id), false) => {
            let g = state.store.replace_project_group(conn, id, op.data).await?;
            Ok(done("200", format!("{groups}/{id}"), Some(g)))
        }
        ("Groups", BulkAction::Patch(id), false) => {
            let g = state
                .store
                .patch_project_group(conn, id, op.data.get("Operations"))
                .await?;
            Ok(done("200", format!("{groups}/{id}"), Some(g)))
        }
        ("Groups", BulkAction::Delete(id), false) => {
            state.store.delete_project_group(conn, id).await?;
            Ok(done("204", format!("{groups}/{id}"), None))
        }
        (resource_type, _, _) => Err(ScimFailure::bad_request(format!(
            "Unknown resource type: {resource_type}"
        ))),
    }
}

async fn pg_project_bulk(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    pg_run_bulk(&state, &scim_id, &headers, body, false).await
}

async fn pg_status_page_bulk(
    State(state): State<Arc<PgScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    pg_run_bulk(&state, &scim_id, &headers, body, true).await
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
    let new_secret = format!("scim_sec_{}", Uuid::new_v4());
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
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "clientSecret": new_secret,
            "hasPreviousSecret": updated.oauth_previous_client_secret_hash.is_some()
        })),
    )
        .into_response())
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
    Ok(StatusCode::NO_CONTENT.into_response())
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

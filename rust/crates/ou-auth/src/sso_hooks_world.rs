//! Scoped and paginated PostgreSQL snapshots for [`crate::sso_hooks`] anti-lockout checks.
//!
//! Matches Node's `SsoSignInWays`:
//! - A project-scoped change loads only the projects it touches (and their enabled project
//!   providers and attachments), never the entire `Project` table.
//! - Global changes that reduce reach across the whole server, and turning on server-wide
//!   `GlobalConfig.requireSsoForLogin`, scan projects in keyset pages of [`PROJECT_PAGE_SIZE`].
//! - Global provider reach checks keep per-provider total attachment counts from lightweight
//!   `GROUP BY` queries so "restricted with zero attachments reaches every project" stays exact
//!   even when only one page of projects is loaded.

use crate::sso_hooks::{
    GlobalProviderKind, ProjectProviderKind, StrandReason, StrandedProject, StrandedProjects,
    GLOBAL_OIDC_PROJECT_TABLE, GLOBAL_OIDC_TABLE, GLOBAL_SSO_PROJECT_TABLE, GLOBAL_SSO_TABLE,
    PROJECT_OIDC_TABLE, PROJECT_SSO_TABLE,
};
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use sqlx::pool::PoolConnection;
use sqlx::{AssertSqlSafe, PgConnection, PgExecutor, PgPool, Postgres, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Maximum number of projects evaluated per database page (`SsoSignInWays.PROJECT_PAGE_SIZE`).
pub(crate) const PROJECT_PAGE_SIZE: usize = 500;

#[derive(Debug, Clone)]
pub(crate) struct ProjectRow {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) require_sso_for_login: bool,
    pub(crate) required_provider_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub(crate) struct GlobalProviderRow {
    pub(crate) id: Uuid,
    pub(crate) kind: GlobalProviderKind,
    pub(crate) is_enabled: bool,
    pub(crate) restrict_to_attached: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct AttachmentRow {
    pub(crate) id: Uuid,
    pub(crate) provider_id: Uuid,
    pub(crate) kind: GlobalProviderKind,
    pub(crate) project_id: Uuid,
    pub(crate) is_enabled: bool,
}

/// Lightweight server-wide SSO facts (global config + global providers + attachment counts per
/// provider) loaded once before checking explicit projects or scanning pages.
#[derive(Debug, Clone)]
pub(crate) struct SsoGlobalFacts {
    pub(crate) server_requires_sso: bool,
    pub(crate) global_providers: Vec<GlobalProviderRow>,
    /// Total non-deleted attachment rows per `(kind, provider_id)` across the whole database.
    pub(crate) attachment_counts: HashMap<(GlobalProviderKind, Uuid), i64>,
}

/// Which rows of `"Project"` a paginated scan should visit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectPageFilter {
    /// Every non-deleted project (when server-wide Require SSO is already on).
    All,
    /// Only projects with `requireSsoForLogin = true`.
    OnlyRequiringSso,
    /// Only projects with `requireSsoForLogin = false` (projects newly covered when turning on
    /// server-wide Require SSO).
    OnlyNotRequiringSso,
}

#[derive(Debug, Clone)]
pub(crate) struct SsoWorld {
    pub(crate) server_requires_sso: bool,
    pub(crate) projects: Vec<ProjectRow>,
    /// Enabled project-scoped SAML/OIDC providers for [`Self::projects`].
    pub(crate) project_providers: Vec<(Uuid, ProjectProviderKind, Uuid)>,
    pub(crate) global_providers: Vec<GlobalProviderRow>,
    /// Non-deleted global provider attachments for [`Self::projects`].
    pub(crate) attachments: Vec<AttachmentRow>,
    /// Total non-deleted attachment count per `(kind, provider_id)` across the whole database.
    pub(crate) attachment_counts: HashMap<(GlobalProviderKind, Uuid), i64>,
}

/// Whether the server requires single sign-on of everybody.
pub(crate) async fn read_server_rule(executor: impl PgExecutor<'_>) -> Result<bool, DbError> {
    let is_required: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("requireSsoForLogin", false)
           FROM "GlobalConfig"
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'
             AND "deletedAt" IS NULL"#,
    )
    .fetch_optional(executor)
    .await
    .map_err(|e| DbError::Database(format!("Failed reading GlobalConfig SSO setting: {e}")))?;
    Ok(is_required.unwrap_or(false))
}

/// A connection to read the rules with.
pub(crate) async fn connect(pool: &PgPool) -> Result<PoolConnection<Postgres>, DbError> {
    pool.acquire()
        .await
        .map_err(|e| DbError::Database(format!("Failed reading the SSO rules: {e}")))
}

impl SsoGlobalFacts {
    /// Loads `GlobalConfig.requireSsoForLogin`, all non-deleted global SAML/OIDC providers, and
    /// each global provider's total non-deleted attachment count.
    pub(crate) async fn load(connection: &mut PgConnection) -> Result<Self, DbError> {
        let server_requires_sso = read_server_rule(&mut *connection).await?;

        let mut global_providers = Vec::new();
        for (table, kind) in [
            (GLOBAL_SSO_TABLE, GlobalProviderKind::Saml),
            (GLOBAL_OIDC_TABLE, GlobalProviderKind::Oidc),
        ] {
            let sql = format!(
                r#"SELECT _id,
                          COALESCE("isEnabled", false) AS is_enabled,
                          COALESCE("restrictToAttachedProjects", false) AS restrict_to_attached
                   FROM "{table}"
                   WHERE "deletedAt" IS NULL"#
            );
            let rows = sqlx::query(AssertSqlSafe(sql))
                .fetch_all(&mut *connection)
                .await
                .map_err(|e| {
                    DbError::Database(format!("Failed reading {table} for SSO check: {e}"))
                })?;
            for r in rows {
                let col_err = |col: &'static str| {
                    move |e: sqlx::Error| {
                        DbError::Database(format!(
                            "Failed reading {table}.{col} for SSO check: {e}"
                        ))
                    }
                };
                global_providers.push(GlobalProviderRow {
                    id: r.try_get("_id").map_err(col_err("_id"))?,
                    kind,
                    is_enabled: r.try_get("is_enabled").map_err(col_err("isEnabled"))?,
                    restrict_to_attached: r
                        .try_get("restrict_to_attached")
                        .map_err(col_err("restrictToAttachedProjects"))?,
                });
            }
        }

        let mut attachment_counts = HashMap::new();
        for (table, fk, kind) in [
            (
                GLOBAL_SSO_PROJECT_TABLE,
                "globalSsoId",
                GlobalProviderKind::Saml,
            ),
            (
                GLOBAL_OIDC_PROJECT_TABLE,
                "globalOidcId",
                GlobalProviderKind::Oidc,
            ),
        ] {
            let sql = format!(
                r#"SELECT "{fk}" AS provider_id, COUNT(*)::bigint AS cnt
                   FROM "{table}"
                   WHERE "deletedAt" IS NULL
                   GROUP BY "{fk}""#
            );
            let rows = sqlx::query(AssertSqlSafe(sql))
                .fetch_all(&mut *connection)
                .await
                .map_err(|e| {
                    DbError::Database(format!(
                        "Failed counting attachments in {table} for SSO check: {e}"
                    ))
                })?;
            for r in rows {
                let provider_id: Uuid = r.try_get("provider_id").map_err(|e| {
                    DbError::Database(format!("Failed reading {table}.{fk} count: {e}"))
                })?;
                let cnt: i64 = r.try_get("cnt").map_err(|e| {
                    DbError::Database(format!("Failed reading {table} attachment count: {e}"))
                })?;
                attachment_counts.insert((kind, provider_id), cnt);
            }
        }

        Ok(Self {
            server_requires_sso,
            global_providers,
            attachment_counts,
        })
    }

    /// Whether `gp` reaches every project on the server under `self` (enabled, and either
    /// unrestricted or restricted with zero attachments).
    pub(crate) fn provider_reaches_every_project(&self, gp: &GlobalProviderRow) -> bool {
        if !gp.is_enabled {
            return false;
        }
        if !gp.restrict_to_attached {
            return true;
        }
        self.attachment_counts
            .get(&(gp.kind, gp.id))
            .copied()
            .unwrap_or(0)
            <= 0
    }

    /// The enabled global providers that sign people in to a brand-new project.
    pub(crate) fn ways_into_new_project(&self) -> HashSet<Uuid> {
        self.global_providers
            .iter()
            .filter(|gp| self.provider_reaches_every_project(gp))
            .map(|gp| gp.id)
            .collect()
    }

    /// Whether any global provider that reached every project in `self` no longer reaches every
    /// project in `after`.
    pub(crate) fn any_provider_loses_server_wide_reach(&self, after: &Self) -> bool {
        for before_gp in &self.global_providers {
            if !self.provider_reaches_every_project(before_gp) {
                continue;
            }
            let still_reaches_all = after
                .global_providers
                .iter()
                .find(|gp| gp.kind == before_gp.kind && gp.id == before_gp.id)
                .is_some_and(|gp| after.provider_reaches_every_project(gp));
            if !still_reaches_all {
                return true;
            }
        }
        false
    }
}

/// Fetches project IDs that currently have an enabled attachment to any provider in
/// `(kind, provider_ids)`.
pub(crate) async fn attached_project_ids_for_providers(
    connection: &mut PgConnection,
    kind: GlobalProviderKind,
    provider_ids: &[Uuid],
) -> Result<Vec<Uuid>, DbError> {
    if provider_ids.is_empty() {
        return Ok(Vec::new());
    }
    let (table, fk) = match kind {
        GlobalProviderKind::Saml => (GLOBAL_SSO_PROJECT_TABLE, "globalSsoId"),
        GlobalProviderKind::Oidc => (GLOBAL_OIDC_PROJECT_TABLE, "globalOidcId"),
    };
    let sql = format!(
        r#"SELECT DISTINCT "projectId"
           FROM "{table}"
           WHERE "{fk}" = ANY($1::uuid[])
             AND COALESCE("isEnabled", true) = true
             AND "deletedAt" IS NULL"#
    );
    sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(provider_ids)
        .fetch_all(&mut *connection)
        .await
        .map_err(|e| DbError::Database(format!("Failed reading {table} attached projects: {e}")))
}

fn project_row_from_pg(r: &sqlx::postgres::PgRow) -> Result<ProjectRow, DbError> {
    let col_err = |col: &'static str| {
        move |e: sqlx::Error| {
            DbError::Database(format!("Failed reading Project.{col} for SSO check: {e}"))
        }
    };
    Ok(ProjectRow {
        id: r.try_get("_id").map_err(col_err("_id"))?,
        name: r.try_get("name").map_err(col_err("name"))?,
        require_sso_for_login: r
            .try_get("require_sso")
            .map_err(col_err("requireSsoForLogin"))?,
        required_provider_id: r
            .try_get("requireSsoWithSsoProviderId")
            .map_err(col_err("requireSsoWithSsoProviderId"))?,
    })
}

/// Fetches one keyset-paginated page of projects ordered by `("createdAt", _id)`.
pub(crate) async fn fetch_project_page(
    connection: &mut PgConnection,
    filter: ProjectPageFilter,
    cursor: Option<(DateTime<Utc>, Uuid)>,
    page_size: usize,
) -> Result<Vec<(DateTime<Utc>, ProjectRow)>, DbError> {
    let filter_sql = match filter {
        ProjectPageFilter::All => "",
        ProjectPageFilter::OnlyRequiringSso => {
            r#" AND COALESCE("requireSsoForLogin", false) = true"#
        }
        ProjectPageFilter::OnlyNotRequiringSso => {
            r#" AND COALESCE("requireSsoForLogin", false) = false"#
        }
    };
    let limit = i64::try_from(page_size.max(1)).unwrap_or(500);
    let rows = if let Some((after_created_at, after_id)) = cursor {
        let sql = format!(
            r#"SELECT _id,
                      COALESCE("createdAt", '1970-01-01T00:00:00Z'::timestamptz) AS created_at,
                      COALESCE(name, '') AS name,
                      COALESCE("requireSsoForLogin", false) AS require_sso,
                      "requireSsoWithSsoProviderId"
               FROM "Project"
               WHERE "deletedAt" IS NULL{filter_sql}
                 AND (COALESCE("createdAt", '1970-01-01T00:00:00Z'::timestamptz), _id) > ($1, $2)
               ORDER BY COALESCE("createdAt", '1970-01-01T00:00:00Z'::timestamptz) ASC, _id ASC
               LIMIT $3"#
        );
        sqlx::query(AssertSqlSafe(sql))
            .bind(after_created_at)
            .bind(after_id)
            .bind(limit)
            .fetch_all(&mut *connection)
            .await
    } else {
        let sql = format!(
            r#"SELECT _id,
                      COALESCE("createdAt", '1970-01-01T00:00:00Z'::timestamptz) AS created_at,
                      COALESCE(name, '') AS name,
                      COALESCE("requireSsoForLogin", false) AS require_sso,
                      "requireSsoWithSsoProviderId"
               FROM "Project"
               WHERE "deletedAt" IS NULL{filter_sql}
               ORDER BY COALESCE("createdAt", '1970-01-01T00:00:00Z'::timestamptz) ASC, _id ASC
               LIMIT $1"#
        );
        sqlx::query(AssertSqlSafe(sql))
            .bind(limit)
            .fetch_all(&mut *connection)
            .await
    }
    .map_err(|e| DbError::Database(format!("Failed reading projects page for SSO check: {e}")))?;

    rows.iter()
        .map(|r| {
            let created_at: DateTime<Utc> = r.try_get("created_at").map_err(|e| {
                DbError::Database(format!(
                    "Failed reading Project.createdAt for SSO check: {e}"
                ))
            })?;
            Ok((created_at, project_row_from_pg(r)?))
        })
        .collect()
}

impl SsoWorld {
    /// Builds a scoped [`SsoWorld`] for `projects`, loading only enabled project providers and
    /// global provider attachments belonging to those projects.
    pub(crate) async fn from_projects(
        connection: &mut PgConnection,
        facts: &SsoGlobalFacts,
        projects: Vec<ProjectRow>,
    ) -> Result<Self, DbError> {
        let project_ids: Vec<Uuid> = projects.iter().map(|p| p.id).collect();
        let mut project_providers = Vec::new();
        let mut attachments = Vec::new();

        if !project_ids.is_empty() {
            for (table, kind) in [
                (PROJECT_SSO_TABLE, ProjectProviderKind::Saml),
                (PROJECT_OIDC_TABLE, ProjectProviderKind::Oidc),
            ] {
                let sql = format!(
                    r#"SELECT _id, "projectId" FROM "{table}"
                       WHERE "projectId" = ANY($1::uuid[])
                         AND COALESCE("isEnabled", false) = true
                         AND "deletedAt" IS NULL"#
                );
                let rows = sqlx::query(AssertSqlSafe(sql))
                    .bind(&project_ids)
                    .fetch_all(&mut *connection)
                    .await
                    .map_err(|e| {
                        DbError::Database(format!("Failed reading {table} for SSO check: {e}"))
                    })?;
                for r in rows {
                    let id: Uuid = r.try_get("_id").map_err(|e| {
                        DbError::Database(format!("Failed reading {table}._id for SSO check: {e}"))
                    })?;
                    let project_id: Uuid = r.try_get("projectId").map_err(|e| {
                        DbError::Database(format!(
                            "Failed reading {table}.projectId for SSO check: {e}"
                        ))
                    })?;
                    project_providers.push((id, kind, project_id));
                }
            }

            for (table, fk, kind) in [
                (
                    GLOBAL_SSO_PROJECT_TABLE,
                    "globalSsoId",
                    GlobalProviderKind::Saml,
                ),
                (
                    GLOBAL_OIDC_PROJECT_TABLE,
                    "globalOidcId",
                    GlobalProviderKind::Oidc,
                ),
            ] {
                let sql = format!(
                    r#"SELECT _id, "{fk}" AS provider_id, "projectId",
                              COALESCE("isEnabled", true) AS is_enabled
                       FROM "{table}"
                       WHERE "projectId" = ANY($1::uuid[])
                         AND "deletedAt" IS NULL"#
                );
                let rows = sqlx::query(AssertSqlSafe(sql))
                    .bind(&project_ids)
                    .fetch_all(&mut *connection)
                    .await
                    .map_err(|e| {
                        DbError::Database(format!("Failed reading {table} for SSO check: {e}"))
                    })?;
                for r in rows {
                    let col_err = |col: &'static str| {
                        move |e: sqlx::Error| {
                            DbError::Database(format!(
                                "Failed reading {table}.{col} for SSO check: {e}"
                            ))
                        }
                    };
                    attachments.push(AttachmentRow {
                        id: r.try_get("_id").map_err(col_err("_id"))?,
                        provider_id: r.try_get("provider_id").map_err(col_err(fk))?,
                        kind,
                        project_id: r.try_get("projectId").map_err(col_err("projectId"))?,
                        is_enabled: r.try_get("is_enabled").map_err(col_err("isEnabled"))?,
                    });
                }
            }
        }

        Ok(Self {
            server_requires_sso: facts.server_requires_sso,
            projects,
            project_providers,
            global_providers: facts.global_providers.clone(),
            attachments,
            attachment_counts: facts.attachment_counts.clone(),
        })
    }

    /// Loads a scoped [`SsoWorld`] containing only the specified non-deleted `project_ids`.
    pub(crate) async fn load_projects_by_ids(
        connection: &mut PgConnection,
        facts: &SsoGlobalFacts,
        project_ids: &[Uuid],
    ) -> Result<Self, DbError> {
        if project_ids.is_empty() {
            return Self::from_projects(connection, facts, Vec::new()).await;
        }
        let proj_rows = sqlx::query(
            r#"SELECT _id, COALESCE(name, '') AS name,
                      COALESCE("requireSsoForLogin", false) AS require_sso,
                      "requireSsoWithSsoProviderId"
               FROM "Project"
               WHERE _id = ANY($1::uuid[])
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, _id ASC"#,
        )
        .bind(project_ids)
        .fetch_all(&mut *connection)
        .await
        .map_err(|e| DbError::Database(format!("Failed reading projects for SSO check: {e}")))?;
        let projects = proj_rows
            .iter()
            .map(project_row_from_pg)
            .collect::<Result<Vec<_>, _>>()?;
        Self::from_projects(connection, facts, projects).await
    }

    /// Computes whether a global provider reaches `project_id` under Node's `SsoSignInWays` rule:
    /// - must be enabled;
    /// - if `restrict_to_attached == false`, reaches every project;
    /// - if `restrict_to_attached == true` and it has zero non-deleted attachments anywhere on the
    ///   server, reaches every project;
    /// - if `restrict_to_attached == true` and it has at least one attachment, reaches only
    ///   projects with an enabled attachment.
    pub(crate) fn global_provider_reaches(&self, gp: &GlobalProviderRow, project_id: Uuid) -> bool {
        if !gp.is_enabled {
            return false;
        }
        if !gp.restrict_to_attached {
            return true;
        }
        let total_attachments = self
            .attachment_counts
            .get(&(gp.kind, gp.id))
            .copied()
            .unwrap_or(0);
        if total_attachments <= 0 {
            return true;
        }
        self.attachments.iter().any(|att| {
            att.provider_id == gp.id
                && att.kind == gp.kind
                && att.project_id == project_id
                && att.is_enabled
        })
    }

    /// Returns all enabled provider IDs that currently reach `project_id`.
    pub(crate) fn ways_into_project(&self, project_id: Uuid) -> HashSet<Uuid> {
        let mut ways = HashSet::new();
        for (pid, _kind, proj_id) in &self.project_providers {
            if *proj_id == project_id {
                ways.insert(*pid);
            }
        }
        for gp in &self.global_providers {
            if self.global_provider_reaches(gp, project_id) {
                ways.insert(gp.id);
            }
        }
        ways
    }

    pub(crate) fn strand_reason_for_project(&self, proj: &ProjectRow) -> Option<StrandReason> {
        let requires = proj.require_sso_for_login || self.server_requires_sso;
        if !requires {
            return None;
        }
        let ways = self.ways_into_project(proj.id);
        if let Some(required_id) = proj.required_provider_id {
            if !ways.contains(&required_id) {
                return Some(StrandReason::RequiredProvider);
            }
            return None;
        }
        if ways.is_empty() {
            return Some(StrandReason::NoProvider);
        }
        None
    }

    /// Appends projects newly stranded in `after` that were NOT already stranded in `self`.
    pub(crate) fn collect_newly_stranded(&self, after: &SsoWorld, out: &mut StrandedProjects) {
        let before_by_id: HashMap<Uuid, &ProjectRow> =
            self.projects.iter().map(|p| (p.id, p)).collect();
        for proj in &after.projects {
            let Some(reason) = after.strand_reason_for_project(proj) else {
                continue;
            };
            // Do not blame this change for a project that was already broken beforehand.
            if let Some(before_proj) = before_by_id.get(&proj.id) {
                if self.strand_reason_for_project(before_proj).is_some() {
                    continue;
                }
            }
            out.push(StrandedProject {
                project_id: proj.id,
                name: proj.name.clone(),
                reason,
                requires_sso_itself: proj.require_sso_for_login,
            });
        }
    }
}

/// Evaluates a proposed change (encoded by `build_after`) against either every matching project in
/// keyset pages of `page_size` (when `scan_filter` is `Some`) or only `explicit_project_ids` in
/// chunks of `page_size`.
pub(crate) async fn find_newly_stranded<F>(
    connection: &mut PgConnection,
    facts: &SsoGlobalFacts,
    scan_filter: Option<ProjectPageFilter>,
    explicit_project_ids: &[Uuid],
    page_size: usize,
    mut build_after: F,
) -> Result<StrandedProjects, DbError>
where
    F: FnMut(&SsoWorld) -> SsoWorld,
{
    let mut stranded = StrandedProjects::default();
    if let Some(filter) = scan_filter {
        let mut cursor = None;
        loop {
            let page = fetch_project_page(connection, filter, cursor, page_size).await?;
            if page.is_empty() {
                break;
            }
            let fetched = page.len();
            cursor = page.last().map(|(ts, proj)| (*ts, proj.id));
            let projects: Vec<ProjectRow> = page.into_iter().map(|(_, proj)| proj).collect();
            let before = SsoWorld::from_projects(connection, facts, projects).await?;
            let after = build_after(&before);
            before.collect_newly_stranded(&after, &mut stranded);
            if fetched < page_size {
                break;
            }
        }
    } else {
        for chunk in explicit_project_ids.chunks(page_size.max(1)) {
            let before = SsoWorld::load_projects_by_ids(connection, facts, chunk).await?;
            let after = build_after(&before);
            before.collect_newly_stranded(&after, &mut stranded);
        }
    }
    Ok(stranded)
}

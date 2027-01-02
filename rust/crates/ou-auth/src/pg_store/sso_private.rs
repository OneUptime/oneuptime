//! PostgreSQL `IdentityStore` SSO provider, project SSO, reseller, and private-user/session operations.

use super::identity_store::ACCEPTED_INVITATION_COLUMNS;
use super::*;
use crate::member_set_up::{accepted_invitations_on, put_in_teams_on};
use ou_db_pg::hooks::create_limit::{self, CreateLimit};
use ou_db_pg::hooks::people_limit::ProjectPeopleLimit;
use ou_db_pg::{announce_insert, announce_update, announce_upsert};
use ou_security::page_ip_allowlist_entries;
use sqlx::postgres::PgArguments;
use sqlx::query::Query;
use sqlx::PgConnection;

/// Whether the projects `p` of a query, every one somebody is in, manage their sign-in
/// ([`IdentityStore::projects_manage_sign_in`]).
const PROJECTS_MANAGE_SIGN_IN: &str = r#"COALESCE(bool_and(COALESCE(p."requireSsoForLogin", false)
    AND COALESCE(p."manageSignInWithSso", false)) AND bool_or(NOT p."isBlocked"), false)"#;

impl PgIdentityStore {
    /// The projects' rule in one read: one that no longer exists counts for nothing.
    pub(super) async fn pg_projects_manage_sign_in(
        &self,
        projects: &HashSet<String>,
    ) -> Result<bool, AuthError> {
        let projects: Vec<Uuid> = projects.iter().filter_map(|id| id_of(id)).collect();
        let sql = format!(
            r#"SELECT {PROJECTS_MANAGE_SIGN_IN} FROM "Project" p
               WHERE p."_id" = ANY($1) AND p."deletedAt" IS NULL"#
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(projects)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)
    }

    pub(super) async fn pg_find_user_sso_projects(
        &self,
        user_id: &str,
        limit: usize,
    ) -> Result<Vec<UserSsoProject>, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT DISTINCT p."_id", p."name"
               FROM "TeamMember" tm
               INNER JOIN "Project" p ON p."_id" = tm."projectId" AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
               WHERE tm."userId" = $1
                 AND tm."hasAcceptedInvitation" = true
                 AND tm."deletedAt" IS NULL
                 AND (
                   EXISTS (
                     SELECT 1 FROM "ProjectSSO" s
                     WHERE s."projectId" = p."_id" AND s."isEnabled" = true AND s."deletedAt" IS NULL
                   )
                   OR EXISTS (
                     SELECT 1 FROM "ProjectOIDC" o
                     WHERE o."projectId" = p."_id" AND o."isEnabled" = true AND o."deletedAt" IS NULL
                   )
                 )
               ORDER BY p."name" ASC
               LIMIT $2"#,
        )
        .bind(user)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let project_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_name = text(&row, "name").map_err(failed)?;
            out.push(UserSsoProject {
                project_id: project_id.to_string(),
                project_name,
            });
        }
        Ok(out)
    }

    pub(super) async fn pg_discover_project_providers(
        &self,
        protocol: DiscoveredProtocol,
        domain: &str,
    ) -> Result<Vec<DiscoveredProvider>, AuthError> {
        let verified = sqlx::query(
            r#"SELECT "_id", "projectId" FROM "Domain"
               WHERE LOWER("domain") = $1 AND "isVerified" = true AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC LIMIT $2"#,
        )
        .bind(domain)
        .bind(i64::from(LIMIT_PER_PROJECT))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        // Each project once, where its oldest verified row of the domain is.
        let mut projects: Vec<(Uuid, Vec<Uuid>)> = Vec::new();
        for row in &verified {
            let id: Uuid = row.try_get("_id").map_err(failed)?;
            let project: Uuid = row.try_get("projectId").map_err(failed)?;
            match projects.iter_mut().find(|(seen, _)| *seen == project) {
                Some((_, domains)) => domains.push(id),
                None => projects.push((project, vec![id])),
            }
        }
        let (table, join, column) = match protocol {
            DiscoveredProtocol::Saml => ("ProjectSSO", "ProjectSsoDomain", "projectSsoId"),
            DiscoveredProtocol::Oidc => ("ProjectOIDC", "ProjectOidcDomain", "projectOidcId"),
        };
        let sql = format!(
            r#"SELECT p."_id", p."projectId", p."name", p."description",
               o."name" AS "projectName"
               FROM "{table}" p
               INNER JOIN "Project" o ON o."_id" = p."projectId" AND o."deletedAt" IS NULL
                 AND o."isBlocked" = false
               WHERE p."projectId" = $1 AND p."isEnabled" = true AND p."deletedAt" IS NULL
               AND p."_id" IN (SELECT j."{column}" FROM "{join}" j WHERE j."domainId" = ANY($2))
               ORDER BY p."createdAt" ASC, p."_id" ASC LIMIT $3"#
        );
        let mut found = Vec::new();
        for (project, domains) in projects {
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project)
                .bind(&domains)
                .bind(i64::from(LIMIT_PER_PROJECT))
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            for row in rows {
                let id: Uuid = row.try_get("_id").map_err(failed)?;
                let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
                found.push(DiscoveredProvider {
                    id: id.to_string(),
                    project_id: project_id.to_string(),
                    project_name: row.try_get("projectName").map_err(failed)?,
                    name: row.try_get("name").map_err(failed)?,
                    description: row.try_get("description").map_err(failed)?,
                });
            }
        }
        Ok(found)
    }

    pub(super) async fn pg_has_enabled_project_sso_providers(&self) -> Result<bool, AuthError> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "ProjectSSO" s
                 INNER JOIN "Project" p ON p."_id" = s."projectId"
                 WHERE s."isEnabled" = true AND s."deletedAt" IS NULL
                   AND p."deletedAt" IS NULL AND p."isBlocked" = false)
               OR EXISTS (SELECT 1 FROM "ProjectOIDC" o
                 INNER JOIN "Project" p ON p."_id" = o."projectId"
                 WHERE o."isEnabled" = true AND o."deletedAt" IS NULL
                   AND p."deletedAt" IS NULL AND p."isBlocked" = false)"#,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    pub(super) async fn pg_find_project_name(
        &self,
        project_id: &str,
    ) -> Result<Option<String>, AuthError> {
        // A malformed id is bound as NULL, which names no project.
        sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(project_id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)
    }

    pub(super) async fn pg_find_project_sign_in_rule(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectSignInRule>, AuthError> {
        let Some(project) = id_of(project_id) else {
            return Ok(None);
        };
        let required: Option<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "requireSsoWithSsoProviderId" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(required.map(|required| ProjectSignInRule {
            required_provider_id: required.map(|id| id.to_string()),
        }))
    }

    pub(super) async fn pg_list_global_providers_kept_to_attached_projects(
        &self,
    ) -> Result<HashSet<String>, AuthError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "GlobalSSO" WHERE "isEnabled" = true
                 AND "restrictToAttachedProjects" = true AND "deletedAt" IS NULL
               UNION SELECT "_id" FROM "GlobalOIDC" WHERE "isEnabled" = true
                 AND "restrictToAttachedProjects" = true AND "deletedAt" IS NULL"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(ids.into_iter().map(|id| id.to_string()).collect())
    }

    pub(super) async fn pg_teams_of_other_projects(
        &self,
        provider_type: &str,
        provider_id: &str,
    ) -> Result<Vec<(String, i64)>, AuthError> {
        let mut tables = SAML_TABLES.iter().chain(&OIDC_TABLES);
        let attachments = tables
            .find(|table| table.table == provider_type)
            .and_then(|table| table.attachments);
        let (Some((projects, column, project_teams, project_column)), Ok(provider_id)) =
            (attachments, Uuid::parse_str(provider_id))
        else {
            return Ok(Vec::new());
        };
        let sql = format!(
            r#"SELECT p."projectId"::text, count(*) FROM "{projects}" p
               JOIN "{project_teams}" j ON j."{project_column}" = p."_id"
               JOIN "Team" t ON t."_id" = j."teamId" AND t."deletedAt" IS NULL
                 AND t."projectId" IS DISTINCT FROM p."projectId"
               WHERE p."{column}" = $1 AND p."isEnabled" = true AND p."deletedAt" IS NULL
               GROUP BY p."projectId""#
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(provider_id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)
    }

    pub(super) async fn pg_list_global_saml_providers(
        &self,
    ) -> Result<Vec<SamlProviderConfig>, AuthError> {
        let (tables, is_on) = ([&SAML_TABLES[1]], r#""isEnabled" = true"#);
        self.saml_providers(&tables, ProviderUse::SignIn, is_on, None)
            .await
    }

    pub(super) async fn pg_list_global_oidc_providers(
        &self,
    ) -> Result<Vec<OidcProviderConfig>, AuthError> {
        let (tables, is_on) = ([&OIDC_TABLES[1]], r#""isEnabled" = true"#);
        self.oidc_providers(&tables, ProviderUse::SignIn, is_on, None)
            .await
    }

    pub(super) async fn pg_list_scoped_providers(
        &self,
        tables: &[ProviderTable; 5],
        owner_id: &str,
    ) -> Result<Vec<ListedProvider>, AuthError> {
        let Some(owner) = owned_by(owner_id) else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        for table in scoped(tables) {
            let columns = r#""_id", "name", "description", "createdAt""#;
            let sql = format!(
                r#"SELECT "_id", "name", "description" FROM (
                     {} AND "isEnabled" = true AND "{}" = $1 ORDER BY "_id" LIMIT $2) listed
                   ORDER BY "createdAt""#,
                table.select(columns, ProviderUse::SignIn),
                table.owner.unwrap_or("_id")
            );
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(owner)
                .bind(i64::from(LIMIT_PER_PROJECT))
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            for row in rows {
                found.push(ListedProvider {
                    id: row.try_get::<Uuid, _>("_id").map_err(failed)?.to_string(),
                    name: row.try_get("name").map_err(failed)?,
                    description: row.try_get("description").map_err(failed)?,
                });
            }
        }
        Ok(found)
    }

    pub(super) async fn pg_find_saml_provider(
        &self,
        id: &str,
        provider_use: ProviderUse,
    ) -> Result<Option<SamlProviderConfig>, AuthError> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        let tables: Vec<&ProviderTable> = SAML_TABLES.iter().collect();
        Ok(self
            .saml_providers(&tables, provider_use, r#""_id" = $1"#, Some(id))
            .await?
            .into_iter()
            .next())
    }

    pub(super) async fn pg_find_oidc_provider(
        &self,
        id: &str,
        provider_use: ProviderUse,
    ) -> Result<Option<OidcProviderConfig>, AuthError> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        let tables: Vec<&ProviderTable> = OIDC_TABLES.iter().collect();
        Ok(self
            .oidc_providers(&tables, provider_use, r#""_id" = $1"#, Some(id))
            .await?
            .into_iter()
            .next())
    }

    pub(super) async fn pg_find_oidc_name_claim(
        &self,
        id: &str,
    ) -> Result<Option<String>, AuthError> {
        let Some(provider_id) = id_of(id) else {
            return Ok(None);
        };
        for table in &OIDC_TABLES {
            let sql = format!(
                r#"SELECT "nameClaimName" FROM "{}" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
                table.table
            );
            if let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(provider_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed)?
            {
                let claim: Option<String> = row.try_get("nameClaimName").map_err(failed)?;
                return Ok(claim
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()));
            }
        }
        Ok(None)
    }

    pub(super) async fn pg_get_project_sso_binding(
        &self,
        provider_id: &str,
        user_id: &str,
    ) -> Result<Option<String>, AuthError> {
        let (Some(provider), Some(user)) = (id_of(provider_id), id_of(user_id)) else {
            return Ok(None);
        };
        sqlx::query_scalar(
            r#"SELECT "objectId" FROM "UserProjectSsoIdentity" WHERE "projectSsoId" = $1
               AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(provider)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)
    }

    pub(super) async fn pg_bind_project_sso_identity(
        &self,
        provider_id: &str,
        user_id: &str,
        object_id: &str,
    ) -> Result<bool, AuthError> {
        let (Some(provider), Some(user)) = (id_of(provider_id), id_of(user_id)) else {
            return Ok(false);
        };
        // The first object ID a provider names for an account is the one it
        // stays bound to (`ProjectSsoIdentityBinding`): kept unless a binding
        // is there, then compared with it.
        sqlx::query(
            r#"INSERT INTO "UserProjectSsoIdentity" ("_id", "userId", "projectId",
               "projectSsoId", "objectId", "version", "createdByActorType", "createdAt",
               "updatedAt")
               SELECT $1, $2, p."projectId", p."_id", $4, 1, $5, now(), now()
               FROM "ProjectSSO" p WHERE p."_id" = $3
               ON CONFLICT DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(user)
        .bind(provider)
        .bind(object_id)
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(self
            .get_project_sso_binding(provider_id, user_id)
            .await?
            .is_none_or(|bound| bound == object_id))
    }

    pub(super) async fn pg_valid_project_teams(
        &self,
        project_id: &str,
    ) -> Result<HashSet<String>, AuthError> {
        let Some(project) = id_of(project_id) else {
            return Ok(HashSet::new());
        };
        let teams: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Team" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(teams.into_iter().map(|team| team.to_string()).collect())
    }

    pub(super) async fn pg_add_user_to_project_teams(
        &self,
        project_id: &str,
        user_id: &str,
        team_ids: &[String],
    ) -> Result<SsoTeamMembershipOutcome, AuthError> {
        let valid = self.valid_project_teams(project_id).await?;
        let teams = filter_project_teams(team_ids, &valid);
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(SsoTeamMembershipOutcome::NoTeams);
        };
        if teams.is_empty() {
            return Ok(SsoTeamMembershipOutcome::NoTeams);
        }
        let mut write = self.pool.begin().await.map_err(failed)?;
        if !self.has_room_for(&mut write, project, user).await? {
            return Ok(SsoTeamMembershipOutcome::NoRoom);
        }
        // Two sign-ins of one person at the same moment join one after the other: the second
        // finds the memberships of the first.
        sqlx::query(r#"SELECT 1 FROM "User" WHERE "_id" = $1 FOR NO KEY UPDATE"#)
            .bind(user)
            .execute(&mut *write)
            .await
            .map_err(failed)?;
        let mut memberships = Vec::new();
        for team in teams.iter().filter_map(|team| id_of(team)) {
            let membership = Uuid::new_v4();
            let joined = sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId",
                   "hasAcceptedInvitation", "invitationAcceptedAt", "version",
                   "createdByActorType", "createdAt", "updatedAt")
                   SELECT $1, $2, $3, $4, true, now(), 1, $5, now(), now()
                   WHERE NOT EXISTS (SELECT 1 FROM "TeamMember" WHERE "teamId" = $2
                   AND "userId" = $4 AND "deletedAt" IS NULL)"#,
            )
            .bind(membership)
            .bind(team)
            .bind(project)
            .bind(user)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *write)
            .await
            .map_err(failed)?;
            if joined.rows_affected() > 0 {
                memberships.push(membership);
            }
        }
        let set_up = put_in_teams_on(&mut write, project, user, &memberships);
        set_up.await.map_err(failed)?;
        write.commit().await.map_err(failed)?;
        for &membership in &memberships {
            announce_insert("TeamMember", &[membership]).await;
            if let Some(audit) = &self.session_audit {
                audit.joined_a_team(membership, project, user).await;
            }
        }
        self.milestones()
            .note_second_member_joined_in_background(project.to_string());
        Ok(SsoTeamMembershipOutcome::Added)
    }

    /// Whether the project's plan has room for `user`, asked under the lock that everybody added
    /// to the project is asked under. `write` keeps the lock until the memberships are written, so
    /// two people who come at the same moment never take one seat. A server that bills nobody
    /// holds no project to a plan.
    async fn has_room_for(
        &self,
        write: &mut PgConnection,
        project: Uuid,
        user: Uuid,
    ) -> Result<bool, AuthError> {
        if !self.is_billing_enabled {
            return Ok(true);
        }
        let plan: Option<(Option<i32>, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "seatLimit", "planName", "paymentProviderPlanId" FROM "Project"
               WHERE "_id" = $1"#,
        )
        .bind(project)
        .fetch_optional(&mut *write)
        .await
        .map_err(failed)?;
        let limit = plan.and_then(|(seats, name, price)| {
            let plans = &self.subscription_plans;
            let is_free = plans.is_on_free_plan(name.as_deref(), price.as_deref());
            ProjectPeopleLimit::new(project, Some(user), seats.map(i64::from), is_free)
        });
        let Some(limit) = limit else {
            return Ok(true);
        };
        let limit: Arc<dyn CreateLimit> = Arc::new(limit);
        match create_limit::decide(&[limit], write).await {
            Ok(()) => Ok(true),
            Err(error) if ProjectPeopleLimit::is_refusal(&error) => Ok(false),
            Err(error) => {
                tracing::warn!(%error, "The people of a project could not be counted.");
                let message = IDENTITY_STORE_UNAVAILABLE_MESSAGE.to_string();
                Err(AuthError::ServiceUnavailable(message))
            }
        }
    }

    pub(super) async fn pg_user_projects(
        &self,
        user_id: &str,
    ) -> Result<HashSet<String>, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(HashSet::new());
        };
        let projects: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId" FROM "TeamMember" WHERE "userId" = $1
               AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
        )
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(projects
            .into_iter()
            .map(|project| project.to_string())
            .collect())
    }

    /// The projects' rule in one read (`SsoManagedSignIn.readProjects`): every
    /// membership counts, an invitation not accepted yet included, and a
    /// project that no longer exists counts for nothing.
    pub(super) async fn pg_is_user_managed_by_sso(
        &self,
        user: &UserRecord,
    ) -> Result<bool, AuthError> {
        if user.is_master_admin {
            return Ok(false);
        }
        if self.get_global_settings().await?.is_sso_required {
            return Ok(true);
        }
        let Some(user) = id_of(&user.id) else {
            return Ok(false);
        };
        let sql = format!(
            r#"SELECT {PROJECTS_MANAGE_SIGN_IN}
               FROM "TeamMember" m INNER JOIN "Project" p ON p."_id" = m."projectId"
               WHERE m."userId" = $1 AND m."deletedAt" IS NULL AND p."deletedAt" IS NULL"#
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(user)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)
    }

    pub(super) async fn pg_has_any_membership(&self, user_id: &str) -> Result<bool, AuthError> {
        let Some(user) = id_of(user_id) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "TeamMember" WHERE "userId" = $1 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    pub(super) async fn pg_has_any_project_membership(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError> {
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project)
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    pub(super) async fn pg_accept_pending_project_invitations(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, AuthError> {
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(0);
        };
        let mut write = self.pool.begin().await.map_err(failed)?;
        let accepted: Vec<Uuid> = sqlx::query_scalar(
            r#"UPDATE "TeamMember"
               SET "hasAcceptedInvitation" = true,
                   "invitationAcceptedAt" = now(),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "projectId" = $1
                 AND "userId" = $2
                 AND "hasAcceptedInvitation" = false
                 AND "deletedAt" IS NULL
               RETURNING "_id""#,
        )
        .bind(project)
        .bind(user)
        .fetch_all(&mut *write)
        .await
        .map_err(failed)?;
        let set_up = accepted_invitations_on(&mut write, project, user, &accepted);
        set_up.await.map_err(failed)?;
        write.commit().await.map_err(failed)?;
        if !accepted.is_empty() {
            announce_update("TeamMember", &accepted, &ACCEPTED_INVITATION_COLUMNS).await;
            self.milestones()
                .note_second_member_joined_in_background(project.to_string());
        }
        Ok(accepted.len())
    }

    pub(super) async fn pg_find_reseller(
        &self,
        reseller_id: &str,
    ) -> Result<Option<ResellerRecord>, AuthError> {
        let row = sqlx::query(
            r#"SELECT "resellerId", "username", "password" FROM "Reseller"
               WHERE "resellerId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(reseller_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let read = |row: &PgRow| -> Result<ResellerRecord, sqlx::Error> {
            Ok(ResellerRecord {
                id: row.try_get("resellerId")?,
                username: row.try_get("username")?,
                password: row.try_get("password")?,
            })
        };
        row.as_ref().map(read).transpose().map_err(failed)
    }

    pub(super) async fn pg_update_reseller_password(
        &self,
        reseller_id: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        sqlx::query(
            r#"UPDATE "Reseller"
               SET "password" = $2, "updatedAt" = now(), "version" = "version" + 1
               WHERE "resellerId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(reseller_id)
        .bind(new_password)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn pg_find_status_page_master_password_hash(
        &self,
        status_page_id: &str,
    ) -> Result<Option<String>, AuthError> {
        let Some(id) = id_of(status_page_id) else {
            return Ok(None);
        };
        let hash: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT CASE WHEN sp."enableMasterPassword" THEN NULLIF(sp."masterPassword", '') ELSE NULL END
               FROM "StatusPage" sp
               WHERE sp."_id" = $1
                 AND sp."deletedAt" IS NULL
                 AND sp."isArchived" = false
                 AND EXISTS (
                     SELECT 1 FROM "Project" p
                     WHERE p."_id" = sp."projectId"
                       AND p."deletedAt" IS NULL
                       AND COALESCE(p."isBlocked", false) = false
                 )"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(hash.flatten())
    }

    pub(super) async fn pg_find_private_resource(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceConfig>, AuthError> {
        Ok(self
            .find_private_resource_details(kind, resource_id)
            .await?
            .filter(|details| !details.is_archived)
            .map(|details| details.config))
    }

    pub(super) async fn pg_find_private_resource_details(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceDetails>, AuthError> {
        let Some(id) = id_of(resource_id) else {
            return Ok(None);
        };
        let sql = match kind {
            PrivateResourceKind::StatusPage => {
                r#"SELECT sp."projectId",
                          NOT sp."isPublicStatusPage" AS "requireSignIn",
                          sp."requireSsoForLogin",
                          sp."enableMagicLinkLogin",
                          COALESCE(NULLIF(sp."pageTitle", ''), sp."name") AS "name",
                          (sp."isArchived" OR NOT EXISTS (
                              SELECT 1 FROM "Project" p
                              WHERE p."_id" = sp."projectId"
                                AND p."deletedAt" IS NULL
                                AND COALESCE(p."isBlocked", false) = false
                          )) AS "isArchived",
                          (sp."enableMasterPassword" AND NULLIF(sp."masterPassword", '') IS NOT NULL) AS "hasMasterPassword",
                          (NOT sp."isArchived" AND EXISTS (
                              SELECT 1 FROM "Project" p
                              WHERE p."_id" = sp."projectId"
                                AND p."deletedAt" IS NULL
                                AND COALESCE(p."isBlocked", false) = false
                          ) AND f."_id" IS NOT NULL) AS "isLogoServed",
                          sp."smtpConfigId",
                          NULL::uuid AS "shareKey",
                          sp."ipWhitelist"
                   FROM "StatusPage" sp
                   LEFT JOIN "File" f
                     ON f."_id" = sp."logoFileId"
                    AND f."projectId" = sp."projectId"
                    AND f."deletedAt" IS NULL
                   WHERE sp."_id" = $1 AND sp."deletedAt" IS NULL"#
            }
            PrivateResourceKind::Dashboard => {
                r#"SELECT "projectId",
                          "requireSignIn",
                          "requireSsoForLogin",
                          false AS "enableMagicLinkLogin",
                          COALESCE(NULLIF("pageTitle", ''), "name") AS "name",
                          -- Its public link answers nobody then.
                          ("isArchived" OR NOT "isPublicDashboard" OR NOT EXISTS (
                              SELECT 1 FROM "Project" p
                              WHERE p."_id" = d."projectId"
                                AND p."deletedAt" IS NULL
                                AND COALESCE(p."isBlocked", false) = false
                          )) AS "isArchived",
                          -- One that asks for a sign-in never takes the password instead.
                          false AS "hasMasterPassword",
                          false AS "isLogoServed",
                          NULL::uuid AS "smtpConfigId",
                          NULL::uuid AS "shareKey",
                          "ipWhitelist"
                   FROM "Dashboard" d
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
            PrivateResourceKind::Form => {
                r#"SELECT f."projectId",
                          f."requireSignIn",
                          f."requireSsoForLogin",
                          false AS "enableMagicLinkLogin",
                          f."name",
                          (NOT (f."isEnabled" OR f."enableFollowUps") OR NOT EXISTS (
                              SELECT 1 FROM "Project" p
                              WHERE p."_id" = f."projectId"
                                AND p."deletedAt" IS NULL
                                AND COALESCE(p."isBlocked", false) = false
                          )) AS "isArchived",
                          false AS "hasMasterPassword",
                          false AS "isLogoServed",
                          NULL::uuid AS "smtpConfigId",
                          f."shareKey",
                          f."ipWhitelist"
                   FROM "Form" f
                   WHERE f."_id" = $1 AND f."deletedAt" IS NULL"#
            }
        };
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?
        else {
            return Ok(None);
        };
        let project: Uuid = row.try_get("projectId").map_err(failed)?;
        let require_sign_in = flag(&row, "requireSignIn").map_err(failed)?;
        let sso_only = flag(&row, "requireSsoForLogin").map_err(failed)?;
        let magic_links = flag(&row, "enableMagicLinkLogin").map_err(failed)?;
        let name = text(&row, "name").map_err(failed)?;
        let is_archived = flag(&row, "isArchived").map_err(failed)?;
        let has_master_password = flag(&row, "hasMasterPassword").map_err(failed)?;
        let is_logo_served = flag(&row, "isLogoServed").map_err(failed)?;
        let smtp_config_id = uuid_text(&row, "smtpConfigId").map_err(failed)?;
        let share_key: Option<Uuid> = row.try_get("shareKey").map_err(failed)?;
        let public_url = match kind {
            PrivateResourceKind::StatusPage => {
                self.public_address(
                    "StatusPageDomain",
                    "statusPageId",
                    id,
                    &format!("/status-page/{id}"),
                )
                .await?
            }
            PrivateResourceKind::Dashboard => {
                self.public_address(
                    "DashboardDomain",
                    "dashboardId",
                    id,
                    &format!("/public-dashboard/{id}"),
                )
                .await?
            }
            PrivateResourceKind::Form => {
                let share_key = share_key.map(|key| key.to_string()).unwrap_or_default();
                self.public_address(
                    "FormDomain",
                    "formId",
                    id,
                    &format!("/accounts/form/{share_key}"),
                )
                .await?
            }
        };
        let stored: Option<&str> = row.try_get("ipWhitelist").map_err(failed)?;
        let stored = stored.unwrap_or_default();
        // A form's list of blank lines is no list.
        let is_no_list = kind == PrivateResourceKind::Form && stored.trim().is_empty();
        let ip_allowlist = if is_no_list {
            Vec::new()
        } else {
            page_ip_allowlist_entries(stored)
        };
        let logo_url = is_logo_served.then(|| {
            format!(
                "{}{}/status-page-api/logo/{id}",
                self.protocol.as_prefix(),
                self.host
            )
        });
        Ok(Some(PrivateResourceDetails {
            config: PrivateResourceConfig {
                kind,
                resource_id: id.to_string(),
                project_id: project.to_string(),
                require_sign_in,
                allow_password_sign_in: !sso_only,
                allow_magic_link_sign_in: magic_links,
                public_url,
                name,
            },
            is_archived,
            has_master_password,
            ip_allowlist,
            logo_url,
            smtp_config_id,
        }))
    }

    pub(super) async fn pg_find_private_user_by_email(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        email: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let Some(resource) = id_of(resource_id) else {
            return Ok(None);
        };
        let tables = private_tables(kind);
        let sql = format!(
            r#"SELECT {} FROM "{}" WHERE "{}" = $1 AND "email" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC LIMIT 1"#,
            tables.user_columns(),
            tables.users,
            tables.owner
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(resource)
            .bind(email.trim().to_ascii_lowercase())
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| private_user_of(kind, &row))
            .transpose()
            .map_err(failed)
    }

    pub(super) async fn pg_find_private_user_by_id(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        let tables = private_tables(kind);
        let sql = format!(
            r#"SELECT {} FROM "{}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            tables.user_columns(),
            tables.users
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| private_user_of(kind, &row))
            .transpose()
            .map_err(failed)
    }

    pub(super) async fn pg_find_private_user_by_reset_token(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let Some(resource) = id_of(resource_id) else {
            return Ok(None);
        };
        let tables = private_tables(kind);
        let sql = format!(
            r#"SELECT {} FROM "{}" WHERE "{}" = $1 AND "resetPasswordToken" = $2
               AND "deletedAt" IS NULL ORDER BY "createdAt" ASC, "_id" ASC LIMIT 1"#,
            tables.user_columns(),
            tables.users,
            tables.owner
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(resource)
            .bind(token_hash)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| private_user_of(kind, &row))
            .transpose()
            .map_err(failed)
    }

    pub(super) async fn pg_consume_private_user_magic_link(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let tables = private_tables(kind);
        let Some(resource) = id_of(resource_id).filter(|_| tables.has_magic_links) else {
            return Ok(None);
        };
        let sql = format!(
            r#"UPDATE "{}" SET "magicLinkToken" = NULL, "magicLinkExpires" = NULL,
               "updatedAt" = now(), "version" = "version" + 1
               WHERE "{}" = $1 AND "magicLinkToken" = $2 AND "magicLinkExpires" > $3
               AND "deletedAt" IS NULL RETURNING {}"#,
            tables.users,
            tables.owner,
            tables.user_columns()
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(resource)
            .bind(token_hash)
            .bind(now)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| private_user_of(kind, &row))
            .transpose()
            .map_err(failed)
    }

    pub(super) async fn pg_upsert_private_user(
        &self,
        mut user: PrivateUserRecord,
    ) -> Result<PrivateUserRecord, AuthError> {
        user.email = user.email.trim().to_ascii_lowercase();
        let (Some(id), Some(resource)) = (id_of(&user.id), id_of(&user.resource_id)) else {
            return Err(AuthError::BadData(
                "A private user's IDs must be UUIDs.".to_string(),
            ));
        };
        let tables = private_tables(user.kind);
        // A dashboard's or a form's user says whether it has a password
        // (`hasPassword`); a status page's keeps its sign-in links.
        let (extra_columns, extra_values, extra_updates) = if tables.has_magic_links {
            (
                r#", "magicLinkToken", "magicLinkExpires""#,
                ", $8, $9",
                r#", "magicLinkToken" = EXCLUDED."magicLinkToken",
                   "magicLinkExpires" = EXCLUDED."magicLinkExpires""#,
            )
        } else {
            (
                r#", "hasPassword""#,
                ", $10",
                r#", "hasPassword" = EXCLUDED."hasPassword""#,
            )
        };
        let sql = format!(
            r#"INSERT INTO "{users}" ("_id", "projectId", "{owner}", "email", "password",
               "passwordSalt", "resetPasswordToken", "resetPasswordExpires"{extra_columns},
               "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, r."projectId", r."_id", $3, $4, $5, $6, $7{extra_values}, 1, $11,
               now(), now() FROM "{resource}" r WHERE r."_id" = $2
               ON CONFLICT ("_id") DO UPDATE SET "email" = EXCLUDED."email",
               "password" = EXCLUDED."password", "passwordSalt" = EXCLUDED."passwordSalt",
               "resetPasswordToken" = EXCLUDED."resetPasswordToken",
               "resetPasswordExpires" = EXCLUDED."resetPasswordExpires"{extra_updates},
               "version" = "{users}"."version" + 1, "updatedAt" = now()
               RETURNING "projectId", to_jsonb("{users}") AS "written""#,
            users = tables.users,
            owner = tables.owner,
            resource = tables.resource,
        );
        let before: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT to_jsonb(u) FROM "{}" u WHERE u."_id" = $1"#,
            tables.users
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let done = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(resource)
            .bind(&user.email)
            .bind(nonempty(&user.password_hash))
            .bind(&user.password_salt)
            .bind(&user.reset_password_token)
            .bind(user.reset_password_expires_at)
            .bind(&user.magic_link_token)
            .bind(user.magic_link_expires_at)
            .bind(!user.password_hash.is_empty())
            .bind(SYSTEM_ACTOR)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some(row) = done else {
            return Err(AuthError::NotFound("Resource not found.".to_string()));
        };
        let project: Uuid = row.try_get("projectId").map_err(failed)?;
        let written: Value = row.try_get("written").map_err(failed)?;
        announce_upsert(tables.users, id, before.as_ref(), &written).await;
        Ok(PrivateUserRecord {
            project_id: project.to_string(),
            ..user
        })
    }

    /// `private_user_of_provider`. Who adds somebody holds their address at that page meanwhile,
    /// so another sign-in of theirs waits, and then finds them.
    pub(super) async fn pg_private_user_of_provider(
        &self,
        resource: &PrivateResourceConfig,
        email: &str,
    ) -> Result<PrivateUserRecord, AuthError> {
        let (kind, resource_id) = (resource.kind, &resource.resource_id);
        let email = email.trim().to_ascii_lowercase();
        let known = self.pg_find_private_user_by_email(kind, resource_id, &email);
        if let Some(user) = known.await? {
            return Ok(user);
        }
        let tables = private_tables(kind);
        let (id, page) = (Uuid::new_v4(), id_of(resource_id));
        let theirs = page.map(|page| format!("{}:{page}:{email}", tables.users));
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(theirs)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        let sql = format!(
            r#"INSERT INTO "{users}" ("_id", "projectId", "{owner}", "email", "isSsoUser",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, r."projectId", r."_id", $3, true, 1, $4, now(), now()
               FROM "{resource}" r
               WHERE r."_id" = $2 AND NOT EXISTS (SELECT 1 FROM "{users}" u
                   WHERE u."{owner}" = $2 AND u."email" = $3 AND u."deletedAt" IS NULL)
               RETURNING to_jsonb("{users}")"#,
            users = tables.users,
            owner = tables.owner,
            resource = tables.resource,
        );
        let added: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(page)
            .bind(&email)
            .bind(SYSTEM_ACTOR)
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        if let Some(added) = added {
            announce_upsert(tables.users, id, None, &added).await;
        }
        let now = self.pg_find_private_user_by_email(kind, resource_id, &email);
        now.await?
            .ok_or_else(|| AuthError::NotFound("Resource not found.".to_string()))
    }

    pub(super) async fn pg_keep_private_user_link(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
        link: PrivateUserLink,
        token_hash: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let tables = private_tables(kind);
        let columns = match link {
            PrivateUserLink::ResetPassword => ["resetPasswordToken", "resetPasswordExpires"],
            PrivateUserLink::SignIn if tables.has_magic_links => {
                ["magicLinkToken", "magicLinkExpires"]
            }
            PrivateUserLink::SignIn => return Ok(None),
        };
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        let [token, expires] = columns;
        let sql = format!(
            r#"UPDATE "{}" SET "{token}" = $2, "{expires}" = $3,
               "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL RETURNING {}"#,
            tables.users,
            tables.user_columns()
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(token_hash)
            .bind(expires_at)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        announce_update(tables.users, &[id], &columns).await;
        private_user_of(kind, &row).map(Some).map_err(failed)
    }

    pub(super) async fn pg_reset_private_user_password(
        &self,
        read: &PrivateUserRecord,
        hash: &str,
        salt: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let (Some(id), Some(link)) = (id_of(&read.id), &read.reset_password_token) else {
            return Ok(None);
        };
        let tables = private_tables(read.kind);
        let users = tables.users;
        let mut write = self.pool.begin().await.map_err(failed)?;
        // Whoever comes second with the same link waits here, and then finds it spent.
        let before: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT to_jsonb(u) FROM "{users}" u WHERE u."_id" = $1
               AND u."resetPasswordToken" = $2 AND u."deletedAt" IS NULL FOR NO KEY UPDATE"#
        )))
        .bind(id)
        .bind(link)
        .fetch_optional(&mut *write)
        .await
        .map_err(failed)?;
        let Some(before) = before else {
            return Ok(None);
        };
        // A status page's reader may hold a sign-in link; a dashboard's or a form's says
        // whether they have a password.
        let own = if tables.has_magic_links {
            r#""magicLinkToken" = NULL, "magicLinkExpires" = NULL"#
        } else {
            r#""hasPassword" = true"#
        };
        let sql = format!(
            r#"UPDATE "{users}" SET "password" = $2, "passwordSalt" = $3,
               "resetPasswordToken" = NULL, "resetPasswordExpires" = NULL, {own},
               "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 RETURNING {}, to_jsonb("{users}") AS "written""#,
            tables.user_columns()
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(hash)
            .bind(salt)
            .fetch_one(&mut *write)
            .await
            .map_err(failed)?;
        let written: Value = row.try_get("written").map_err(failed)?;
        let user = private_user_of(read.kind, &row).map_err(failed)?;
        let sql = format!(
            r#"UPDATE "{sessions}"
               SET "isRevoked" = true, "revokedAt" = now(), "revokedReason" = $2,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "{session_user}" = $1 AND "isRevoked" = false AND "deletedAt" IS NULL
               RETURNING "_id""#,
            sessions = tables.sessions,
            session_user = tables.session_user,
        );
        let ended: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(READER_PASSWORD_CHANGED)
            .fetch_all(&mut *write)
            .await
            .map_err(failed)?;
        write.commit().await.map_err(failed)?;
        announce_upsert(users, id, Some(&before), &written).await;
        self.record_readers_ended(read.kind, &ended, None).await;
        Ok(Some(user))
    }

    pub(super) async fn pg_upgrade_private_user_password_hash(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<Option<StoredPassword>, AuthError> {
        let Some(id) = id_of(user_id) else {
            return Ok(None);
        };
        let users = private_tables(kind).users;
        // The statement `updateColumnsByIdWithoutHooks` builds for it.
        let sql = format!(
            r#"UPDATE "{users}" SET "password" = $1, "passwordSalt" = $2
               WHERE "_id" = $3 AND "password" IS NOT DISTINCT FROM $4
               AND "passwordSalt" IS NOT DISTINCT FROM $5"#,
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(hash)
            .bind(salt)
            .bind(id)
            .bind(stored_hash)
            .bind(stored_salt)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        stored_password(&self.pool, users, id, "").await
    }

    pub(super) async fn pg_create_private_session(
        &self,
        input: &CreatePrivateSessionInput,
    ) -> Result<PrivateSessionRecord, AuthError> {
        let kind = input.kind;
        let (Some(resource), Some(user)) = (id_of(&input.resource_id), id_of(&input.user_id))
        else {
            return Err(AuthError::BadData(
                "A private session's IDs must be UUIDs.".to_string(),
            ));
        };
        let (sso_uuid, oidc_uuid) = match input.sso_binding.as_ref() {
            Some(PrivateSsoBinding {
                method: PrivateSsoMethod::Saml,
                provider_id,
            }) => (id_of(provider_id), None),
            Some(PrivateSsoBinding {
                method: PrivateSsoMethod::Oidc,
                provider_id,
            }) => (None, id_of(provider_id)),
            None => (None, None),
        };
        let tables = private_tables(kind);
        let refresh_token = Uuid::new_v4().to_string();
        // A new session lives its 30 days, or until its page's "Sign readers out after" if
        // that comes first (Node's `getRefreshTokenExpiryForPage`).
        let now = Utc::now();
        let mut expires_at = now + ChronoDuration::days(SESSION_IDLE_DAYS);
        let ends_at = self
            .private_session_ends_at(kind, &input.resource_id, now)
            .await?;
        if let Some(ends_at) = ends_at {
            expires_at = expires_at.min(ends_at);
        }
        let additional_info = session_sign_in_info(input.sign_in.as_ref(), input.origin.as_ref());
        let sql = format!(
            r#"INSERT INTO "{sessions}" ("_id", "projectId", "{owner}", "{session_user}",
               "refreshToken", "refreshTokenExpiresAt", "lastActiveAt", "isRevoked",
               "{sso_col}", "{oidc_col}", "additionalInfo", "ipAddress", "userAgent",
               "deviceName", "deviceType", "deviceOS", "deviceBrowser", "version",
               "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, r."projectId", r."_id", $3, $4, LEAST($5, now() + {length}), now(), false,
                      $7, $8, $9, $10, $11, $12, $13, $14, $15, 1, $6, now(), now()
               FROM "{resource}" r WHERE r."_id" = $2
               RETURNING "_id", "{owner}" AS "resourceId", "{session_user}" AS "userId",
               "createdAt", "refreshTokenExpiresAt", "isRevoked",
               "{sso_col}" AS "ssoId", "{oidc_col}" AS "oidcId""#,
            sessions = tables.sessions,
            owner = tables.owner,
            session_user = tables.session_user,
            sso_col = tables.sso_col,
            oidc_col = tables.oidc_col,
            resource = tables.resource,
            length = tables.session_length_sql("r"),
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(resource)
            .bind(user)
            .bind(self.hash(&refresh_token))
            .bind(expires_at)
            .bind(SYSTEM_ACTOR)
            .bind(sso_uuid)
            .bind(oidc_uuid)
            .bind(Value::Object(additional_info));
        let mut write = self.pool.begin().await.map_err(failed)?;
        if let Some(read) = &input.password_read {
            assert_password_still(&mut write, tables.users, user, read).await?;
        }
        let row = bind_client(query, &input.client)
            .fetch_optional(&mut *write)
            .await
            .map_err(failed)?
            .ok_or_else(|| AuthError::NotFound("Resource not found.".to_string()))?;
        write.commit().await.map_err(failed)?;
        let session = private_session_of(kind, &row, refresh_token).map_err(failed)?;
        self.keep_private_sign_in(kind, resource, user).await;
        if let (PrivateResourceKind::StatusPage, Some(id)) = (kind, id_of(&session.id)) {
            self.record_sign_in(SessionKind::StatusPageReader, id).await;
        }
        Ok(session)
    }

    /// Writes when a private user last signed in: their list tells by it who has signed up from
    /// who was only invited. The sign-in goes on without it (`recordSuccessfulSignIn`).
    async fn keep_private_sign_in(&self, kind: PrivateResourceKind, resource: Uuid, user: Uuid) {
        let tables = private_tables(kind);
        let sql = format!(
            r#"UPDATE "{users}" SET "lastActive" = now()
               WHERE "_id" = $1 AND "{owner}" = $2 AND "deletedAt" IS NULL"#,
            users = tables.users,
            owner = tables.owner,
        );
        let written = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(user)
            .bind(resource)
            .execute(&self.pool)
            .await;
        if let Err(error) = written {
            tracing::warn!(%error, "Could not write when {} {user} signed in.", tables.users);
        }
    }

    pub(super) async fn pg_find_live_private_session(
        &self,
        kind: PrivateResourceKind,
        refresh_token: &str,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        // A login code Node's sign-in left is not a session to renew
        // (`isLoginCodeSession`).
        let tables = private_tables(kind);
        let sql = format!(
            r#"SELECT "_id", "{owner}" AS "resourceId", "{session_user}" AS "userId",
               "createdAt", "refreshTokenExpiresAt", "isRevoked",
               "{sso_col}" AS "ssoId", "{oidc_col}" AS "oidcId"
               FROM "{sessions}"
               WHERE ("refreshToken" = $1
               OR ("refreshToken" = $2 AND "updatedAt" > now() - make_interval(hours => $3)))
               AND "isRevoked" = false AND "deletedAt" IS NULL
               AND ("additionalInfo" ->> '{login_code_key}') IS DISTINCT FROM 'login-code'
               LIMIT 1"#,
            sessions = tables.sessions,
            owner = tables.owner,
            session_user = tables.session_user,
            sso_col = tables.sso_col,
            oidc_col = tables.oidc_col,
            login_code_key = tables.login_code_key,
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.hash(refresh_token))
            .bind(self.hash(&self.successor(refresh_token)))
            .bind(REPLACED_REFRESH_TOKEN_HOURS)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some(session) = row
            .map(|row| private_session_of(kind, &row, refresh_token.to_string()))
            .transpose()
            .map_err(failed)?
        else {
            return Ok(None);
        };
        if !self.is_pg_private_session_sso_valid(kind, &session).await? {
            self.end_private_session(
                kind,
                &session.id,
                "SSO provider disabled, ended, or SSO required",
            )
            .await?;
            return Ok(None);
        }
        Ok(Some(session))
    }

    pub(super) async fn pg_renew_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        refresh_token: &str,
        client: &PrivateSessionClient,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        let tables = private_tables(kind);
        let check_sql = format!(
            r#"SELECT "_id", "{owner}" AS "resourceId", "{session_user}" AS "userId",
               "createdAt", "refreshTokenExpiresAt", "isRevoked",
               "{sso_col}" AS "ssoId", "{oidc_col}" AS "oidcId"
               FROM "{sessions}"
               WHERE "_id" = $1::uuid AND "isRevoked" = false AND "deletedAt" IS NULL
               LIMIT 1"#,
            sessions = tables.sessions,
            owner = tables.owner,
            session_user = tables.session_user,
            sso_col = tables.sso_col,
            oidc_col = tables.oidc_col,
        );
        let existing_row = sqlx::query(sqlx::AssertSqlSafe(check_sql.as_str()))
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some(existing) = existing_row
            .map(|r| private_session_of(kind, &r, String::new()))
            .transpose()
            .map_err(failed)?
        else {
            return Ok(None);
        };
        if !self
            .is_pg_private_session_sso_valid(kind, &existing)
            .await?
        {
            self.end_private_session(
                kind,
                &existing.id,
                "SSO provider disabled, ended, or SSO required",
            )
            .await?;
            return Ok(None);
        }
        // A status page's "Sign readers out after" counts from the sign-in: a session past it
        // ends here rather than renew, and one within it is renewed no further than its end
        // (Node's `doesSignInStillCount` and `capRefreshTokenExpiry`).
        let mut expires_at = Utc::now() + ChronoDuration::days(SESSION_IDLE_DAYS);
        let ends_at = self
            .private_session_ends_at(kind, &existing.resource_id, existing.created_at)
            .await?;
        if let Some(ends_at) = ends_at {
            if ends_at <= Utc::now() {
                self.end_private_session(kind, &existing.id, SIGN_IN_NO_LONGER_ACCEPTED_REASON)
                    .await?;
                return Ok(None);
            }
            expires_at = expires_at.min(ends_at);
        }

        let renewed = self.successor(refresh_token);
        let sql = format!(
            r#"UPDATE "{sessions}" s SET "refreshToken" = $1,
               "refreshTokenExpiresAt" = CASE WHEN s."refreshToken" = $10 THEN LEAST($2, s."createdAt" + (
                   SELECT {length} FROM "{resource}" r WHERE r."_id" = s."{owner}"
               )) ELSE s."refreshTokenExpiresAt" END,
               "ipAddress" = CASE WHEN s."refreshToken" = $10 THEN COALESCE($4, s."ipAddress") ELSE s."ipAddress" END,
               "userAgent" = CASE WHEN s."refreshToken" = $10 THEN COALESCE($5, s."userAgent") ELSE s."userAgent" END,
               "deviceName" = CASE WHEN s."refreshToken" = $10 THEN COALESCE($6, s."deviceName") ELSE s."deviceName" END,
               "deviceType" = CASE WHEN s."refreshToken" = $10 THEN COALESCE($7, s."deviceType") ELSE s."deviceType" END,
               "deviceOS" = CASE WHEN s."refreshToken" = $10 THEN COALESCE($8, s."deviceOS") ELSE s."deviceOS" END,
               "deviceBrowser" = CASE WHEN s."refreshToken" = $10 THEN COALESCE($9, s."deviceBrowser") ELSE s."deviceBrowser" END,
               "lastActiveAt" = CASE WHEN s."refreshToken" = $10 THEN now() ELSE s."lastActiveAt" END,
               "updatedAt" = CASE WHEN s."refreshToken" = $10 THEN now() ELSE s."updatedAt" END,
               "version" = CASE WHEN s."refreshToken" = $10 THEN "version" + 1 ELSE "version" END
               WHERE "_id" = $3::uuid
               AND (s."refreshToken" = $10
                    OR (s."refreshToken" = $1 AND s."updatedAt" > now() - make_interval(hours => $11)))
               AND "isRevoked" = false AND "deletedAt" IS NULL
               RETURNING "_id", "{owner}" AS "resourceId", "{session_user}" AS "userId",
               "createdAt", "refreshTokenExpiresAt", "isRevoked",
               "{sso_col}" AS "ssoId", "{oidc_col}" AS "oidcId""#,
            sessions = tables.sessions,
            owner = tables.owner,
            session_user = tables.session_user,
            sso_col = tables.sso_col,
            oidc_col = tables.oidc_col,
            resource = tables.resource,
            length = tables.session_length_sql("r"),
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.hash(&renewed))
            .bind(expires_at)
            .bind(session_id);
        let row = bind_client(query, client)
            .bind(self.hash(refresh_token))
            .bind(REPLACED_REFRESH_TOKEN_HOURS)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.map(|row| private_session_of(kind, &row, renewed))
            .transpose()
            .map_err(failed)
    }

    pub(super) async fn pg_end_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        reason: &str,
    ) -> Result<(), AuthError> {
        let sql = format!(
            r#"UPDATE "{}" SET "isRevoked" = true, "revokedAt" = now(), "revokedReason" = $2,
               "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1::uuid AND "isRevoked" = false AND "deletedAt" IS NULL
               RETURNING "_id""#,
            private_tables(kind).sessions
        );
        let ended: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(session_id)
            .bind(reason)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        self.record_readers_ended(kind, &ended, None).await;
        Ok(())
    }

    pub(super) async fn pg_revoke_private_session(
        &self,
        session_id: &str,
        signed_out_from: Option<&str>,
    ) -> Result<bool, AuthError> {
        let Some(id) = id_of(session_id) else {
            return Ok(false);
        };
        let mut revoked = false;
        for kind in PRIVATE_KINDS {
            let sql = format!(
                r#"UPDATE "{}" SET "isRevoked" = true, "revokedAt" = now(),
                   "revokedReason" = $2, "updatedAt" = now(), "version" = "version" + 1
                   WHERE "_id" = $1 AND "isRevoked" = false AND "deletedAt" IS NULL
                   RETURNING "_id""#,
                private_tables(kind).sessions
            );
            let ended: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id)
                .bind(READER_SIGNED_OUT)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            self.record_readers_ended(kind, &ended, signed_out_from)
                .await;
            revoked |= !ended.is_empty();
        }
        Ok(revoked)
    }
}

/// The next parameters of `query`: from where a private session is used, in the order its
/// statements name them. What does not fit its column is shortened.
fn bind_client<'q>(
    query: Query<'q, Postgres, PgArguments>,
    client: &PrivateSessionClient,
) -> Query<'q, Postgres, PgArguments> {
    let short = |text: &Option<String>| truncate_short_text(text.as_deref(), SHORT_TEXT_LIMIT);
    let device = &client.device;
    query
        .bind(short(&client.ip_address))
        .bind(client.user_agent.clone())
        .bind(short(&device.device_name))
        .bind(short(&device.device_type))
        .bind(short(&device.device_os))
        .bind(short(&device.device_browser))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn find_private_user_by_email_returns_oldest_row_deterministically(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        let page_id = Uuid::new_v4();
        let newer_id = Uuid::new_v4();
        let older_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Order Proj', $2)"#,
        )
        .bind(project_id)
        .bind(format!("ord-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "pageTitle")
               VALUES ($1, 1, $2, 'Order Page', $3, 'Order Page')"#,
        )
        .bind(page_id)
        .bind(project_id)
        .bind(format!("ord-sp-{}", page_id.simple()))
        .execute(&pool)
        .await?;

        // Insert the NEWER row first in physical heap order, and the OLDER row second with an
        // earlier createdAt, so an unordered query would return the newer row while ordered
        // lookup must consistently return the older row (#21704).
        sqlx::query(
            r#"INSERT INTO "StatusPagePrivateUser" (
                   "_id", "version", "projectId", "statusPageId", "email", "createdAt", "updatedAt"
               ) VALUES
                   ($1, 1, $3, $4, 'dup@example.com', now(), now()),
                   ($2, 1, $3, $4, 'dup@example.com', now() - interval '1 hour', now() - interval '1 hour')"#,
        )
        .bind(newer_id)
        .bind(older_id)
        .bind(project_id)
        .bind(page_id)
        .execute(&pool)
        .await?;

        let store = PgIdentityStore::new(
            pool.clone(),
            &crate::AuthConfig::new(
                "oneuptime.example.com",
                crate::HttpProtocol::Http,
                "test-secret",
            ),
        );
        let found = store
            .pg_find_private_user_by_email(
                PrivateResourceKind::StatusPage,
                &page_id.to_string(),
                "dup@example.com",
            )
            .await?
            .ok_or("expected private user row")?;
        assert_eq!(found.id, older_id.to_string());
        Ok(())
    }
}

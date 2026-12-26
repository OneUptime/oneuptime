//! Status page content seeding, attachments, forms, and PostgreSQL test seed helpers.

use super::*;
use crate::pg_store::{id_of, SYSTEM_ACTOR};
use crate::state::{
    AttachmentHolder, AttachmentOwner, FormRecord, ScheduledMaintenanceRecord, StatusPageContent,
    StatusPageDomainRecord, StoredFile,
};
use ou_db_pg::Slug;
use sqlx::PgPool;
use uuid::Uuid;

impl TwinStore {
    /// Keeps what a status page shows: on PostgreSQL, seeds the underlying
    /// status page resources, monitors, incidents, episodes, scheduled
    /// maintenances, and announcements.
    pub async fn seed_status_page_content(
        &self,
        status_page_id: &str,
        content: StatusPageContent,
    ) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory
                .seed_status_page_content(status_page_id, content);
            return Ok(());
        };
        let Some(page_id) = id_of(status_page_id) else {
            return Ok(());
        };
        let Some(project_id) = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "projectId" FROM "StatusPage" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page_id)
        .fetch_optional(pool)
        .await?
        else {
            return Ok(());
        };

        let status_name = if content.overall_status.trim().is_empty() {
            "Operational".to_string()
        } else {
            content.overall_status.clone()
        };
        let status_id = Uuid::new_v4();
        let is_operational = status_name.eq_ignore_ascii_case("Operational");
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" (
                   "_id", "projectId", "name", "slug", "color",
                   "isOperationalState", "isOfflineState", "priority",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, '#22C55E', $5, $6, $7, 1, $8, now(), now())"#,
        )
        .bind(status_id)
        .bind(project_id)
        .bind(&status_name)
        .bind(slug_of(&status_name, "monitor-status"))
        .bind(is_operational)
        .bind(!is_operational)
        .bind(if is_operational { 1i32 } else { 3i32 })
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;

        let resource_items = if content.resources.is_empty() && !is_operational {
            vec![serde_json::json!({ "name": "Primary Monitor" })]
        } else {
            content.resources.clone()
        };
        let mut first_monitor_id: Option<Uuid> = None;
        for (idx, res) in resource_items.iter().enumerate() {
            let res_id = res
                .get("id")
                .and_then(serde_json::Value::as_str)
                .and_then(id_of)
                .unwrap_or_else(Uuid::new_v4);
            let res_name = res
                .get("displayName")
                .or_else(|| res.get("name"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Resource");
            let monitor_id = Uuid::new_v4();
            if first_monitor_id.is_none() {
                first_monitor_id = Some(monitor_id);
            }
            sqlx::query(
                r#"INSERT INTO "Monitor" (
                       "_id", "projectId", "name", "slug", "monitorType",
                       "currentMonitorStatusId", "version", "createdByActorType",
                       "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, 'Website', $5, 1, $6, now(), now())"#,
            )
            .bind(monitor_id)
            .bind(project_id)
            .bind(res_name)
            .bind(slug_of(res_name, "monitor"))
            .bind(status_id)
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;

            sqlx::query(
                r#"INSERT INTO "StatusPageResource" (
                       "_id", "projectId", "statusPageId", "monitorId",
                       "displayName", "order", "version", "createdByActorType",
                       "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, 1, $7, now(), now())
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(res_id)
            .bind(project_id)
            .bind(page_id)
            .bind(monitor_id)
            .bind(res_name)
            .bind(i32::try_from(idx + 1).unwrap_or(1))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }

        seed_status_page_incidents_and_episodes(
            pool,
            project_id,
            page_id,
            first_monitor_id,
            &content.incidents,
            &content.episodes,
        )
        .await?;
        seed_status_page_maintenances_and_announcements(
            pool,
            project_id,
            page_id,
            &content.scheduled_maintenances,
            &content.announcements,
        )
        .await?;

        Ok(())
    }

    /// Keeps an ACME challenge's answer (`AcmeChallenge`).
    pub async fn seed_acme_challenge(&self, token: &str, challenge: &str) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_acme_challenge(token, challenge);
            return Ok(());
        };
        sqlx::query(
            r#"INSERT INTO "AcmeChallenge" ("_id", "domain", "token", "challenge", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 'status.example.test', $2, $3, 1, $4, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(token)
        .bind(challenge)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Turns a status page's overall status badge on, with its token: on
    /// PostgreSQL `enableEmbeddedOverallStatus` and the token, encrypted.
    pub async fn seed_status_page_badge(
        &self,
        status_page_id: &str,
        token: Option<&str>,
    ) -> SeedResult {
        let Some(store) = &self.postgres else {
            self.memory.seed_status_page_badge(status_page_id, token);
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "StatusPage" SET "enableEmbeddedOverallStatus" = true,
                   "embeddedOverallStatusToken" = $2 WHERE "_id" = $1"#,
        )
        .bind(uuid(status_page_id)?)
        .bind(token.map(|token| store.encrypted(token)))
        .execute(store.pool())
        .await?;
        Ok(())
    }

    /// Keeps a scheduled maintenance event: on PostgreSQL its state
    /// (`ScheduledMaintenanceState`), its row and its status pages.
    pub async fn seed_scheduled_maintenance(
        &self,
        record: ScheduledMaintenanceRecord,
    ) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_scheduled_maintenance(record);
            return Ok(());
        };
        let project = uuid(&record.project_id)?;
        ensure_project(pool, project).await?;
        let state = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug",
                   "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, '#4A90E2', 1, 1, $5, now(), now())"#,
        )
        .bind(state)
        .bind(project)
        .bind(&record.current_state_name)
        .bind(slug_of(&record.current_state_name, "state"))
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;
        let id = uuid(&record.id)?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "description",
                   "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                   "isVisibleOnStatusPage", "publishOnStatusPageAt", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, $11, now(), $12)"#,
        )
        .bind(id)
        .bind(project)
        .bind(&record.title)
        .bind(&record.description)
        .bind(slug_of(&record.title, "scheduled-maintenance"))
        .bind(state)
        .bind(record.starts_at)
        .bind(record.ends_at)
        .bind(record.is_visible_on_status_page)
        .bind(record.publish_on_status_page_at)
        .bind(SYSTEM_ACTOR)
        .bind(record.updated_at)
        .execute(pool)
        .await?;
        for page in &record.status_page_ids {
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenanceStatusPage"
                       ("scheduledMaintenanceId", "statusPageId") VALUES ($1, $2)"#,
            )
            .bind(id)
            .bind(uuid(page)?)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    /// Keeps an announcement or a note with the files attached to it.
    pub async fn seed_attachment_holder(&self, holder: AttachmentHolder) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_attachment_holder(holder);
            return Ok(());
        };
        let id = uuid(&holder.id)?;
        let project = uuid(&holder.project_id)?;
        ensure_project(pool, project).await?;
        let (row, files) = match holder.owner {
            AttachmentOwner::StatusPageAnnouncement => (
                sqlx::query(
                    r#"INSERT INTO "StatusPageAnnouncement" ("_id", "projectId", "title",
                           "showAnnouncementAt", "description", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, 'Announcement', COALESCE($3, now()), '', 1, $4, now(),
                           now())"#,
                )
                .bind(id)
                .bind(project)
                .bind(holder.show_at)
                .bind(SYSTEM_ACTOR),
                r#"INSERT INTO "StatusPageAnnouncementFile" ("statusPageAnnouncementId", "fileId")
                   VALUES ($1, $2)"#,
            ),
            AttachmentOwner::ScheduledMaintenancePublicNote => (
                sqlx::query(
                    r#"INSERT INTO "ScheduledMaintenancePublicNote" ("_id", "projectId",
                           "scheduledMaintenanceId", "note", "isPublished", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, 'Note', $4, 1, $5, now(), now())"#,
                )
                .bind(id)
                .bind(project)
                .bind(holder.scheduled_maintenance_id.as_deref().and_then(id_of))
                .bind(holder.is_published)
                .bind(SYSTEM_ACTOR),
                r#"INSERT INTO "ScheduledMaintenancePublicNoteFile"
                       ("scheduledMaintenancePublicNoteId", "fileId") VALUES ($1, $2)"#,
            ),
            AttachmentOwner::ScheduledMaintenanceInternalNote => (
                sqlx::query(
                    r#"INSERT INTO "ScheduledMaintenanceInternalNote" ("_id", "projectId",
                           "scheduledMaintenanceId", "note", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, 'Note', 1, $4, now(), now())"#,
                )
                .bind(id)
                .bind(project)
                .bind(holder.scheduled_maintenance_id.as_deref().and_then(id_of))
                .bind(SYSTEM_ACTOR),
                r#"INSERT INTO "ScheduledMaintenanceInternalNoteFile"
                       ("scheduledMaintenanceInternalNoteId", "fileId") VALUES ($1, $2)"#,
            ),
        };
        row.execute(pool).await?;
        for file in &holder.file_ids {
            sqlx::query(sqlx::AssertSqlSafe(files))
                .bind(id)
                .bind(uuid(file)?)
                .execute(pool)
                .await?;
        }
        for page in &holder.status_page_ids {
            sqlx::query(
                r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId")
                   VALUES ($1, $2)"#,
            )
            .bind(id)
            .bind(uuid(page)?)
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    /// Keeps a file (`File`).
    pub async fn seed_file(&self, file: StoredFile) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_file(file);
            return Ok(());
        };
        let project = file.project_id.as_deref().map(uuid).transpose()?;
        if let Some(project) = project {
            ensure_project(pool, project).await?;
        }
        insert_file(
            pool,
            uuid(&file.id)?,
            project,
            &file.name,
            &file.file_type,
            &file.bytes,
        )
        .await
    }

    /// Keeps a form: on PostgreSQL its `Form` row and, with a custom
    /// domain, its `Domain` and `FormDomain` rows.
    pub async fn seed_form(&self, form: FormRecord) -> SeedResult {
        let Some(pool) = self.pool() else {
            self.memory.seed_form(form);
            return Ok(());
        };
        let id = uuid(&form.id)?;
        let project = uuid(&form.project_id)?;
        ensure_project(pool, project).await?;
        let plan_name = if form.project_on_forms_plan {
            "Growth"
        } else {
            "Free"
        };
        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderPlanId" = $2
               WHERE "_id" = $1 AND "paymentProviderPlanId" IS NULL"#,
        )
        .bind(project)
        .bind(plan_name)
        .execute(pool)
        .await?;
        let logo_file_id = form.logo_file_id.as_deref().map(uuid).transpose()?;
        let favicon_file_id = form.favicon_file_id.as_deref().map(uuid).transpose()?;
        if let (Some(fid), Some((file_type, bytes))) = (logo_file_id, &form.branding_logo) {
            sqlx::query(
                r#"INSERT INTO "File" ("_id", "projectId", "file", "name", "fileType", "slug",
                       "isPublic", "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 'form-logo', $4, $5, false, 1, $6, now(), now())
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(fid)
            .bind(project)
            .bind(bytes)
            .bind(file_type)
            .bind(slug_of("form-logo", "file"))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }
        if let (Some(fid), Some((file_type, bytes))) = (favicon_file_id, &form.branding_favicon) {
            sqlx::query(
                r#"INSERT INTO "File" ("_id", "projectId", "file", "name", "fileType", "slug",
                       "isPublic", "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 'form-favicon', $4, $5, false, 1, $6, now(), now())
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(fid)
            .bind(project)
            .bind(bytes)
            .bind(file_type)
            .bind(slug_of("form-favicon", "file"))
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "Form" ("_id", "projectId", "name", "description", "isEnabled",
                   "shareKey", "fields", "ipWhitelist", "requireSignIn",
                   "targetType", "targetSettings", "templates", "successMessage",
                   "enableFollowUps", "logoFileId", "logoAltText", "faviconFileId",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                   1, $18, now(), now())"#,
        )
        .bind(id)
        .bind(project)
        .bind(&form.title)
        .bind(&form.description)
        .bind(form.is_enabled)
        .bind(uuid(&form.share_key)?)
        .bind(serde_json::Value::Array(form.fields.clone()))
        .bind(form.ip_allowlist.join("\n"))
        .bind(form.require_sign_in)
        .bind(&form.target_type)
        .bind(&form.target_settings)
        .bind(&form.templates)
        .bind(&form.success_message)
        .bind(form.enable_follow_ups)
        .bind(logo_file_id)
        .bind(&form.logo_alt_text)
        .bind(favicon_file_id)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;
        if let Some(full_domain) = &form.custom_domain {
            let domain = seed_domain(pool, project, full_domain).await?;
            sqlx::query(
                r#"INSERT INTO "FormDomain" ("_id", "projectId", "domainId", "formId",
                       "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified",
                       "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, '', $5, $6, true, 1, $7, now(), now())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(domain)
            .bind(id)
            .bind(full_domain)
            .bind(form.cname_verification_token.clone().unwrap_or_default())
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }
        Ok(())
    }
}

/// A slug as Node's `Slug.getSlug` makes one for a row named `name`; a row
/// a test leaves unnamed is slugged by what it is, as no two slugs may match.
pub(super) fn slug_of(name: &str, fallback: &str) -> String {
    Slug::get_slug(
        if name.trim().is_empty() {
            fallback
        } else {
            name
        },
        Some(100),
    )
}

/// The project a row belongs to (`Project`), made once.
pub async fn ensure_project(pool: &PgPool, project: Uuid) -> SeedResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType",
               "createdAt", "updatedAt") VALUES ($1, 'Project', $2, 1, $3, now(), now())
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(project)
    .bind(Slug::get_slug("Project", Some(100)))
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn insert_file(
    pool: &PgPool,
    id: Uuid,
    project: Option<Uuid>,
    name: &str,
    file_type: &str,
    bytes: &[u8],
) -> SeedResult {
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "projectId", "file", "name", "fileType", "slug",
               "isPublic", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, false, 1, $7, now(), now())"#,
    )
    .bind(id)
    .bind(project)
    .bind(bytes)
    .bind(name)
    .bind(file_type)
    .bind(slug_of(name, "file"))
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn seed_domain(
    pool: &PgPool,
    project: Uuid,
    full_domain: &str,
) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
    let domain = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "slug", "isVerified",
               "domainVerificationText", "version", "createdByActorType", "createdAt",
               "updatedAt")
           VALUES ($1, $2, $3, $4, true, $5, 1, $6, now(), now())"#,
    )
    .bind(domain)
    .bind(project)
    .bind(full_domain)
    .bind(slug_of(full_domain, "domain"))
    .bind(format!("oneuptime-verification-{}", domain.simple()))
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;
    Ok(domain)
}

pub(super) async fn seed_status_page_domain(
    pool: &PgPool,
    project: Uuid,
    status_page: Uuid,
    domain: &StatusPageDomainRecord,
) -> SeedResult {
    let domain_id = seed_domain(pool, project, &domain.full_domain).await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" ("_id", "projectId", "domainId", "statusPageId",
               "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified",
               "isSslProvisioned", "isCustomCertificate", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, '', $5, $6, $7, $8, $9, 1, $10, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(domain_id)
    .bind(status_page)
    .bind(&domain.full_domain)
    .bind(&domain.cname_verification_token)
    .bind(domain.is_cname_verified)
    .bind(domain.is_ssl_provisioned)
    .bind(domain.is_custom_certificate)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_status_page_incidents_and_episodes(
    pool: &PgPool,
    project_id: Uuid,
    page_id: Uuid,
    first_monitor_id: Option<Uuid>,
    incidents: &[serde_json::Value],
    episodes: &[serde_json::Value],
) -> SeedResult {
    let mut first_incident_id: Option<Uuid> = None;
    if incidents.is_empty() && episodes.is_empty() {
        return Ok(());
    }
    let inc_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "projectId", "name", "slug", "color",
               "isCreatedState", "order", "version", "createdByActorType",
               "createdAt", "updatedAt"
           )
           VALUES ($1, $2, 'Investigating', $3, '#EF4444', true, 1, 1, $4, now(), now())"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(slug_of("Investigating", "incident-state"))
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;

    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "projectId", "name", "slug", "color",
               "order", "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, 'Critical', $3, '#EF4444', 1, 1, $4, now(), now())"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(slug_of("Critical", "incident-severity"))
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await?;

    for inc in incidents {
        let inc_id = inc
            .get("id")
            .and_then(serde_json::Value::as_str)
            .and_then(id_of)
            .unwrap_or_else(Uuid::new_v4);
        if first_incident_id.is_none() {
            first_incident_id = Some(inc_id);
        }
        let title = inc
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Incident");
        let desc = inc
            .get("description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "projectId", "title", "description", "slug",
                   "currentIncidentStateId", "incidentSeverityId",
                   "isVisibleOnStatusPage", "isPrivate", "declaredAt",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, $5, $6, $7, true, false, now(), 1, $8, now(), now())
               ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(inc_id)
        .bind(project_id)
        .bind(title)
        .bind(desc)
        .bind(slug_of(title, "incident"))
        .bind(inc_state_id)
        .bind(inc_sev_id)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(inc_id)
        .bind(page_id)
        .execute(pool)
        .await?;
        if let Some(monitor_id) = first_monitor_id {
            sqlx::query(
                r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
                   VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
            )
            .bind(inc_id)
            .bind(monitor_id)
            .execute(pool)
            .await?;
        }
    }

    if !episodes.is_empty() {
        let member_inc_id = match first_incident_id {
            Some(id) => id,
            None => {
                let helper_id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "Incident" (
                           "_id", "projectId", "title", "slug",
                           "currentIncidentStateId", "incidentSeverityId",
                           "isVisibleOnStatusPage", "isPrivate", "declaredAt",
                           "version", "createdByActorType", "createdAt", "updatedAt"
                       )
                       VALUES ($1, $2, 'Episode Incident', $3, $4, $5, true, false, now(), 1, $6, now(), now())"#,
                )
                .bind(helper_id)
                .bind(project_id)
                .bind(slug_of("Episode Incident", "incident"))
                .bind(inc_state_id)
                .bind(inc_sev_id)
                .bind(SYSTEM_ACTOR)
                .execute(pool)
                .await?;
                sqlx::query(
                    r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(helper_id)
                .bind(page_id)
                .execute(pool)
                .await?;
                if let Some(monitor_id) = first_monitor_id {
                    sqlx::query(
                        r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
                           VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                    )
                    .bind(helper_id)
                    .bind(monitor_id)
                    .execute(pool)
                    .await?;
                }
                helper_id
            }
        };

        for ep in episodes {
            let ep_id = ep
                .get("id")
                .and_then(serde_json::Value::as_str)
                .and_then(id_of)
                .unwrap_or_else(Uuid::new_v4);
            let title = ep
                .get("title")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Episode");
            let desc = ep
                .get("description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            sqlx::query(
                r#"INSERT INTO "IncidentEpisode" (
                       "_id", "projectId", "title", "description",
                       "currentIncidentStateId", "incidentSeverityId",
                       "isVisibleOnStatusPage", "isPrivate", "declaredAt",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, true, false, now(), 1, $7, now(), now())
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(ep_id)
            .bind(project_id)
            .bind(title)
            .bind(desc)
            .bind(inc_state_id)
            .bind(inc_sev_id)
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "IncidentEpisodeMember" (
                       "_id", "projectId", "incidentEpisodeId", "incidentId",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, 1, $5, now(), now())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(ep_id)
            .bind(member_inc_id)
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}

async fn seed_status_page_maintenances_and_announcements(
    pool: &PgPool,
    project_id: Uuid,
    page_id: Uuid,
    scheduled_maintenances: &[serde_json::Value],
    announcements: &[serde_json::Value],
) -> SeedResult {
    if !scheduled_maintenances.is_empty() {
        let sm_state_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" (
                   "_id", "projectId", "name", "slug", "color",
                   "isScheduledState", "order", "version", "createdByActorType",
                   "createdAt", "updatedAt"
               )
               VALUES ($1, $2, 'Scheduled', $3, '#4A90E2', true, 1, 1, $4, now(), now())"#,
        )
        .bind(sm_state_id)
        .bind(project_id)
        .bind(slug_of("Scheduled", "sm-state"))
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;

        for sm in scheduled_maintenances {
            let sm_id = sm
                .get("id")
                .and_then(serde_json::Value::as_str)
                .and_then(id_of)
                .unwrap_or_else(Uuid::new_v4);
            let title = sm
                .get("title")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Scheduled Maintenance");
            let desc = sm
                .get("description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenance" (
                       "_id", "projectId", "title", "description", "slug",
                       "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                       "isVisibleOnStatusPage", "version", "createdByActorType",
                       "createdAt", "updatedAt"
                   )
                   VALUES (
                       $1, $2, $3, $4, $5, $6, now(), now() + interval '1 hour',
                       true, 1, $7, now(), now()
                   )
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(sm_id)
            .bind(project_id)
            .bind(title)
            .bind(desc)
            .bind(slug_of(title, "scheduled-maintenance"))
            .bind(sm_state_id)
            .bind(SYSTEM_ACTOR)
            .execute(pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenanceStatusPage"
                       ("scheduledMaintenanceId", "statusPageId")
                   VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
            )
            .bind(sm_id)
            .bind(page_id)
            .execute(pool)
            .await?;
        }
    }

    for ann in announcements {
        let ann_id = ann
            .get("id")
            .and_then(serde_json::Value::as_str)
            .and_then(id_of)
            .unwrap_or_else(Uuid::new_v4);
        let title = ann
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Announcement");
        let desc = ann
            .get("description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        sqlx::query(
            r#"INSERT INTO "StatusPageAnnouncement" (
                   "_id", "projectId", "title", "description", "showAnnouncementAt",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, now() - interval '1 minute', 1, $5, now(), now())
               ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(ann_id)
        .bind(project_id)
        .bind(title)
        .bind(desc)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(ann_id)
        .bind(page_id)
        .execute(pool)
        .await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{
        CalendarFeedKind, PlatformConfig, PlatformStore, StatusPageRecord,
        StatusPageSubscriberRecord,
    };
    use crate::topology::{
        TopologyCollectionRequest, TopologyCollectionSearchRequest, TopologyConnectionSection,
        TopologyConnectionsPage, TopologyEntityAllTimeConnectionsRequest,
        TopologyEntityConnectionsRequest, TopologyEntityRequest, TopologyEntityTarget,
    };
    use chrono::Utc;
    use serde_json::json;

    async fn exercise_twin_store_delegators(store: &TwinStore, project_id: &str, page_id: &str) {
        let now = Utc::now();
        let _ = store.pg_pool();
        let _ = store.clickhouse_client();
        let _ = store.get_slo(project_id, &Uuid::new_v4().to_string()).await;
        let _ = store.list_slos(project_id).await;
        let _ = store
            .list_burn_rate_rules(&Uuid::new_v4().to_string())
            .await;
        let _ = store.add_burn_rate_rules(Vec::new()).await;
        let _ = store.list_policy_tiers(&Uuid::new_v4().to_string()).await;
        let _ = store.add_policy_tiers(Vec::new()).await;
        let _ = store.find_status_page(page_id).await;
        let _ = store.status_page_content(page_id).await;
        let _ = store.find_status_page_domains(page_id).await;
        let _ = store
            .has_verified_status_page_custom_domain(page_id, "status.example.test")
            .await;
        let _ = store
            .get_status_page_master_page(page_id, true, false)
            .await;
        let _ = store.find_acme_challenge("tok").await;
        let _ = store.find_status_page_badge(page_id).await;
        let _ = store.get_subscriber(&Uuid::new_v4().to_string()).await;
        let _ = store.list_subscribers(page_id).await;
        let _ = store
            .upsert_subscriber(StatusPageSubscriberRecord {
                id: Uuid::new_v4().to_string(),
                status_page_id: page_id.to_string(),
                project_id: project_id.to_string(),
                subscriber_email: Some("twin@example.test".into()),
                unsubscribe_token: "a".repeat(64),
                is_confirmed: true,
                is_unsubscribed: false,
                subscribed_resource_ids: Vec::new(),
            })
            .await;
        let _ = store.get_subscriber_full(&Uuid::new_v4().to_string()).await;
        let _ = store
            .list_subscribers_with(page_id, "subscriberEmail", "twin@example.test")
            .await;
        let _ = store
            .soft_delete_subscriber(&Uuid::new_v4().to_string())
            .await;
        let _ = store.get_status_page_subscriber_policy(page_id).await;
        let _ = store
            .atomic_unsubscribe_subscriber(page_id, &Uuid::new_v4().to_string(), now)
            .await;
        let _ = store.validate_status_page_resource_ids(page_id, &[]).await;
        let _ = store
            .get_scheduled_maintenance(project_id, &Uuid::new_v4().to_string())
            .await;
        let _ = store.list_scheduled_maintenances(project_id).await;
        let _ = store.find_dashboard(&Uuid::new_v4().to_string()).await;
        let _ = store.find_dashboard("dash.example.test").await;
        let _ = store.get_form(&Uuid::new_v4().to_string()).await;
        let _ = store.find_form_by_share_key("missing-sk").await;
        let _ = store
            .get_data_source(project_id, &Uuid::new_v4().to_string())
            .await;
        let _ = store.find_short_link("abc12345").await;
        let _ = store.delete_short_link("abc12345").await;
        let _ = store.read_project_name(project_id).await;
        let _ = store
            .read_team_maintenance_calendar(project_id, now, now)
            .await;
        let _ = store
            .find_calendar_feed_by_token_hash(CalendarFeedKind::OnCallProject, "deadbeef")
            .await;
        let _ = store
            .list_member_project_ids(&Uuid::new_v4().to_string())
            .await;
        let _ = store
            .list_user_shift_schedules(&Uuid::new_v4().to_string(), &[], now, now)
            .await;
        let _ = store
            .materialize_calendar_schedules(project_id, &[], now, now, now)
            .await;
        let _ = store.topology_service_map(project_id, now, now).await;
        let _ = store.topology_infrastructure(project_id, now, now).await;
        let _ = store
            .topology_collection_page(
                project_id,
                &TopologyCollectionRequest {
                    range_start: now,
                    entity_type: "s3.bucket".into(),
                    include_inactive: true,
                    name_terms: Vec::new(),
                    cursor: None,
                    limit: 5,
                },
                now,
            )
            .await;
        let _ = store
            .topology_collection_search(
                project_id,
                &TopologyCollectionSearchRequest {
                    range_start: now,
                    include_inactive: true,
                    types: Vec::new(),
                },
                now,
            )
            .await;
        let target = TopologyEntityTarget {
            entity_key: "svc:a".into(),
            entity_type: None,
        };
        let page = TopologyConnectionsPage {
            section: TopologyConnectionSection::Calls,
            offset: 0,
            limit: 5,
        };
        let _ = store
            .topology_entity(
                project_id,
                &TopologyEntityRequest {
                    range_start: now,
                    target: target.clone(),
                },
                now,
            )
            .await;
        let _ = store
            .topology_entity_connections(
                project_id,
                &TopologyEntityConnectionsRequest {
                    range_start: now,
                    target: target.clone(),
                    page,
                },
                now,
            )
            .await;
        let _ = store
            .topology_entity_all_time(project_id, &target, now)
            .await;
        let _ = store
            .topology_entity_all_time_connections(
                project_id,
                &TopologyEntityAllTimeConnectionsRequest { target, page },
                now,
            )
            .await;
        let _ = store
            .get_security_case(project_id, &Uuid::new_v4().to_string())
            .await;
        let _ = store
            .get_playbook_run(project_id, &Uuid::new_v4().to_string())
            .await;
        let _ = store
            .get_follow_up("Incident", &Uuid::new_v4().to_string())
            .await;
        let _ = store
            .find_active_form_private_user_session(
                &Uuid::new_v4().to_string(),
                &Uuid::new_v4().to_string(),
                &Uuid::new_v4().to_string(),
                false,
                now,
            )
            .await;
        let _ = store
            .get_form_security_settings(&Uuid::new_v4().to_string())
            .await;
        let _ = store
            .get_subscriber_message_template(page_id, "Incident", "Email")
            .await;
        let _ = store
            .find_status_page_notice_recipients(page_id, None)
            .await;
        let _ = store
            .find_user_name_or_email(&Uuid::new_v4().to_string())
            .await;
        let _ = store.find_status_page_name(page_id).await;
        let _ = store
            .signed_in_status_page_reader(
                page_id,
                &Uuid::new_v4().to_string(),
                &Uuid::new_v4().to_string(),
            )
            .await;
    }

    #[tokio::test]
    async fn twin_store_seed_form_and_status_page_incidents_and_episodes_work_on_postgres(
    ) -> TwinResult {
        // Also exercise in-memory branch of TwinStore delegators!
        crate::testing::in_memory(async {
            let cfg = PlatformConfig::default();
            let store = crate::testing::store(&cfg);
            let pid = Uuid::new_v4().to_string();
            let sp = Uuid::new_v4().to_string();
            store
                .seed_status_page(StatusPageRecord {
                    id: sp.clone(),
                    project_id: pid.clone(),
                    name: "Mem Status".into(),
                    is_public: true,
                    ..StatusPageRecord::default()
                })
                .await?;
            store
                .seed_form(FormRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: pid.clone(),
                    share_key: "mem-sk".into(),
                    title: "Mem Form".into(),
                    ..FormRecord::default()
                })
                .await?;
            exercise_twin_store_delegators(&store, &pid, &sp).await;
            Ok(())
        })
        .await?;

        crate::testing::postgres(async {
            let cfg = PlatformConfig::default();
            let store = crate::testing::store(&cfg);
            let project_id = Uuid::new_v4().to_string();
            let page_id = Uuid::new_v4().to_string();
            let page_ep_only = Uuid::new_v4().to_string();
            let form_id = Uuid::new_v4().to_string();

            store
                .seed_status_page(StatusPageRecord {
                    id: page_id.clone(),
                    project_id: project_id.clone(),
                    name: "Seeded Status".into(),
                    is_public: true,
                    ..StatusPageRecord::default()
                })
                .await?;
            store
                .seed_status_page(StatusPageRecord {
                    id: page_ep_only.clone(),
                    project_id: project_id.clone(),
                    name: "Episodes Only Status".into(),
                    is_public: true,
                    ..StatusPageRecord::default()
                })
                .await?;

            // Exercises `seed_status_page_content` + `seed_status_page_incidents_and_episodes`
            // (both incidents AND episodes, plus scheduled maintenances & announcements)
            store
                .seed_status_page_content(
                    &page_id,
                    StatusPageContent {
                        overall_status: "Degraded".into(),
                        resources: vec![json!({ "id": Uuid::new_v4().to_string(), "name": "API" })],
                        incidents: vec![json!({
                            "id": Uuid::new_v4().to_string(),
                            "title": "Latency Spike",
                            "description": "Elevated p99"
                        })],
                        episodes: vec![json!({
                            "id": Uuid::new_v4().to_string(),
                            "title": "Regional Outage Episode",
                            "description": "Correlated alerts"
                        })],
                        scheduled_maintenances: vec![json!({
                            "id": Uuid::new_v4().to_string(),
                            "title": "DB Maintenance",
                            "description": "Upgrade"
                        })],
                        announcements: vec![json!({
                            "id": Uuid::new_v4().to_string(),
                            "title": "Planned Notice",
                            "description": "Heads up"
                        })],
                        ..StatusPageContent::default()
                    },
                )
                .await?;

            // Exercises the `first_incident_id == None` helper-incident path for episodes-only pages!
            store
                .seed_status_page_content(
                    &page_ep_only,
                    StatusPageContent {
                        overall_status: "Degraded".into(),
                        resources: vec![
                            json!({ "id": Uuid::new_v4().to_string(), "name": "Edge" }),
                        ],
                        incidents: Vec::new(),
                        episodes: vec![json!({
                            "id": Uuid::new_v4().to_string(),
                            "title": "Standalone Episode",
                            "description": "No direct incident seeded"
                        })],
                        ..StatusPageContent::default()
                    },
                )
                .await?;

            // Exercises `seed_form` WITH logo_file_id + branding_logo + favicon_file_id + branding_favicon
            store
                .seed_form(FormRecord {
                    id: form_id.clone(),
                    project_id: project_id.clone(),
                    share_key: Uuid::new_v4().to_string(),
                    title: "Incident Intake".into(),
                    description: "Submit an issue".into(),
                    target_type: "Incident".into(),
                    is_enabled: true,
                    enable_follow_ups: true,
                    fields: vec![json!({ "id": "f1", "label": "Title" })],
                    logo_file_id: Some(Uuid::new_v4().to_string()),
                    branding_logo: Some(("image/png".into(), vec![137, 80, 78, 71])),
                    favicon_file_id: Some(Uuid::new_v4().to_string()),
                    branding_favicon: Some(("image/x-icon".into(), vec![0, 0, 1, 0])),
                    ..FormRecord::default()
                })
                .await?;

            exercise_twin_store_delegators(&store, &project_id, &page_id).await;
            Ok(())
        })
        .await
    }
}

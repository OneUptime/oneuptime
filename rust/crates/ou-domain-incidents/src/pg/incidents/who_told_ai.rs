//! Affected resources, monitors, severities and status pages.

use super::rows::*;
use super::*;
use ou_db_pg::list_order::in_list_order;

impl PgIncidentsStore {
    /// Lists the project's resources across Node's 18 resource tables, as the server: for the
    /// names of what an answer has already been found to be about. What a person may pick is read
    /// with their permissions (`incidents_api::affected_resources`).
    pub(super) async fn list_affected_resources_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<AffectedResourceEntry>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let branches: Vec<String> = AFFECTED_RESOURCE_TABLES
            .iter()
            .map(|spec| {
                let archived_filter = if spec.has_archived {
                    r#" AND r."isArchived" = false"#
                } else {
                    ""
                };
                let subtitle_expr = if spec.table == "NetworkDevice" {
                    r#"CASE WHEN btrim(COALESCE(r."hostname", '')) <> ''
                            AND lower(btrim(r."hostname")) <> lower(btrim(r."name"))
                        THEN btrim(r."hostname")
                        ELSE NULL END"#
                } else {
                    r#"NULLIF(btrim(COALESCE(r."description", '')), '')"#
                };
                format!(
                    r#"SELECT r."_id", r."projectId", '{kind}'::text AS kind, r."name",
                           {subtitle_expr} AS subtitle
                       FROM "{table}" r
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL{archived_filter}"#,
                    kind = spec.canonical_kind,
                    table = spec.table,
                )
            })
            .collect();
        let sql = format!(
            r#"SELECT jsonb_build_object(
                   'id', q."_id",
                   'projectId', q."projectId",
                   'kind', q.kind,
                   'name', q."name",
                   'subtitle', q.subtitle
               )
               FROM ({}) q
               ORDER BY q.kind, q."name", q."_id""#,
            branches.join(" UNION ALL ")
        );
        decode_all(self.all(&sql, project_id).await?)
    }

    /// Upserts an affected resource row into the matching Node resource table.
    pub(super) async fn upsert_affected_resource_impl(
        &self,
        entry: AffectedResourceEntry,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&entry.id)?;
        let project_id = id_to_write(&entry.project_id)?;
        let spec = affected_resource_spec(&entry.kind).ok_or_else(|| {
            DomainError::BadData(format!("Unknown affected resource kind: {}", entry.kind))
        })?;
        let name = fit(&entry.name, 100);
        let slug = unique_slug(&entry.name, id);
        let description: Option<String> = entry
            .subtitle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| fit(s, 500));

        match spec.insert_kind {
            ResourceInsertKind::Monitor => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "description",
                           "monitorType", "currentMonitorStatusId", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, 'Manual',
                           (SELECT s."_id" FROM "MonitorStatus" s
                            WHERE s."projectId" = $2 AND s."deletedAt" IS NULL
                            ORDER BY s."priority", s."_id" LIMIT 1),
                           1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                           "description" = EXCLUDED."description",
                           "isArchived" = false, "deletedAt" = NULL,
                           "version" = "Monitor"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&name)
                .bind(&slug)
                .bind(&description)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            ResourceInsertKind::NetworkDevice => {
                let hostname = entry
                    .subtitle
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| fit(&entry.name, 100), |s| fit(s, 100));
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug",
                           "description", "hostname", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                           "description" = EXCLUDED."description",
                           "hostname" = EXCLUDED."hostname",
                           "isArchived" = false, "deletedAt" = NULL,
                           "version" = "NetworkDevice"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&name)
                .bind(&slug)
                .bind(&description)
                .bind(&hostname)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            ResourceInsertKind::DatabaseServer => {
                let db_identifier = id.to_string();
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "DatabaseServer" ("_id", "projectId", "name", "slug",
                           "description", "databaseIdentifier", "dbSystem", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 'postgresql', 1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                           "description" = EXCLUDED."description",
                           "isArchived" = false, "deletedAt" = NULL,
                           "version" = "DatabaseServer"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&name)
                .bind(&slug)
                .bind(&description)
                .bind(&db_identifier)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            ResourceInsertKind::WithIdentifier(ident_col) => {
                let ident_val = id.to_string();
                let archived_set = if spec.has_archived {
                    r#""isArchived" = false, "#
                } else {
                    ""
                };
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "{table}" ("_id", "projectId", "name", "slug", "description",
                           "{ident_col}", "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                           "description" = EXCLUDED."description",
                           {archived_set}"deletedAt" = NULL,
                           "version" = "{table}"."version" + 1, "updatedAt" = now()"#,
                    table = spec.table,
                )))
                .bind(id)
                .bind(project_id)
                .bind(&name)
                .bind(&slug)
                .bind(&description)
                .bind(&ident_val)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            ResourceInsertKind::Standard => {
                let archived_set = if spec.has_archived {
                    r#""isArchived" = false, "#
                } else {
                    ""
                };
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "{table}" ("_id", "projectId", "name", "slug", "description",
                           "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, 1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                           "description" = EXCLUDED."description",
                           {archived_set}"deletedAt" = NULL,
                           "version" = "{table}"."version" + 1, "updatedAt" = now()"#,
                    table = spec.table,
                )))
                .bind(id)
                .bind(project_id)
                .bind(&name)
                .bind(&slug)
                .bind(&description)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
        }
        Ok(())
    }

    pub(super) async fn get_monitor_impl(
        &self,
        monitor_id: &str,
    ) -> Result<Option<MonitorSummary>, DomainError> {
        let Some(id) = uuid_of(monitor_id) else {
            return Ok(None);
        };
        let row = self.one(&monitor_select(r#"m."_id" = $1"#), id).await?;
        row.map(decode).transpose()
    }

    pub(super) async fn list_monitors_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorSummary>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            "{} ORDER BY m.\"name\", m.\"_id\"",
            monitor_select(r#"m."projectId" = $1"#)
        );
        decode_all(self.all(&sql, id).await?)
    }

    pub(super) async fn list_project_severities_impl(
        &self,
        project_id: &str,
    ) -> Result<(Vec<(String, String)>, Vec<(String, String)>), DomainError> {
        let Some(pid) = uuid_of(project_id) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let incident_rows: Vec<(Uuid, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "name" FROM "IncidentSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY {}"#,
            in_list_order("IncidentSeverity")
        )))
        .bind(pid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let alert_rows: Vec<(Uuid, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "name" FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY {}"#,
            in_list_order("AlertSeverity")
        )))
        .bind(pid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok((
            incident_rows
                .into_iter()
                .map(|(id, name)| (id.to_string(), name))
                .collect(),
            alert_rows
                .into_iter()
                .map(|(id, name)| (id.to_string(), name))
                .collect(),
        ))
    }

    /// Writes the monitor's name and type, the status pages it is shown on
    /// (`StatusPageResource`), its monitor groups (`MonitorGroupResource`), and the on-call
    /// policies and severity its incidents are declared with, in its criteria
    /// (`monitorSteps`). A new monitor starts in the project's first monitor status.
    pub(super) async fn upsert_monitor_impl(
        &self,
        monitor: MonitorSummary,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&monitor.id)?;
        let project_id = id_to_write(&monitor.project_id)?;
        let steps = monitor_steps_json(&monitor)?;
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
                   "monitorSteps", "currentMonitorStatusId", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, (SELECT s."_id" FROM "MonitorStatus" s
                   WHERE s."projectId" = $2 AND s."deletedAt" IS NULL ORDER BY s."priority" LIMIT 1),
                   1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "monitorType" = EXCLUDED."monitorType", "monitorSteps" = EXCLUDED."monitorSteps",
                   "version" = "Monitor"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&monitor.name, 100))
        .bind(Slug::get_slug(&monitor.name, Some(100)))
        .bind(fit(&monitor.monitor_type, 100))
        .bind(steps)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let pages = ids_to_write(&monitor.status_page_ids)?;
        sqlx::query(
            r#"DELETE FROM "StatusPageResource" WHERE "monitorId" = $1 AND NOT ("statusPageId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&pages)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "StatusPageResource" ("_id", "projectId", "statusPageId", "monitorId",
                   "displayName", "order", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT gen_random_uuid(), $2, x, $1, $3, (SELECT COALESCE(MAX(r."order"), 0) + 1
                   FROM "StatusPageResource" r WHERE r."statusPageId" = x), 1, '{SYSTEM_ACTOR}',
                   now(), now()
               FROM unnest($4::uuid[]) x WHERE NOT EXISTS (SELECT 1 FROM "StatusPageResource" r
                   WHERE r."statusPageId" = x AND r."monitorId" = $1 AND r."deletedAt" IS NULL)"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&monitor.name, 100))
        .bind(&pages)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let groups = ids_to_write(&monitor.monitor_group_ids)?;
        replace_owners(
            &mut tx,
            "MonitorGroupResource",
            "monitorId",
            "monitorGroupId",
            project_id,
            id,
            &groups,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    /// The project's status pages, each with how many subscribers it tells by email, by SMS
    /// and by webhook, Slack or Microsoft Teams: confirmed subscribers who have not
    /// unsubscribed.
    pub(super) async fn list_status_pages_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<StatusPageSummary>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows = self
            .all(
                r#"SELECT jsonb_build_object('id', p."_id", 'projectId', p."projectId",
                       'name', p."name", 'enableNotifications', p."sendSubscriberNotifications",
                       'emailSubscriberCount', (SELECT COUNT(*) FROM "StatusPageSubscriber" s
                           WHERE s."statusPageId" = p."_id" AND s."deletedAt" IS NULL
                           AND NOT s."isUnsubscribed" AND s."isSubscriptionConfirmed"
                           AND s."subscriberEmail" IS NOT NULL),
                       'smsSubscriberCount', (SELECT COUNT(*) FROM "StatusPageSubscriber" s
                           WHERE s."statusPageId" = p."_id" AND s."deletedAt" IS NULL
                           AND NOT s."isUnsubscribed" AND s."isSubscriptionConfirmed"
                           AND s."subscriberPhone" IS NOT NULL),
                       'webhookSubscriberCount', (SELECT COUNT(*) FROM "StatusPageSubscriber" s
                           WHERE s."statusPageId" = p."_id" AND s."deletedAt" IS NULL
                           AND NOT s."isUnsubscribed" AND (s."subscriberWebhook" IS NOT NULL
                               OR s."slackIncomingWebhookUrl" IS NOT NULL
                               OR s."microsoftTeamsIncomingWebhookUrl" IS NOT NULL)))
                   FROM "StatusPage" p WHERE p."projectId" = $1 AND p."deletedAt" IS NULL
                   ORDER BY p."name", p."_id""#,
                id,
            )
            .await?;
        decode_all(rows)
    }

    /// Writes the status page's name and whether it tells its subscribers. Its subscriber
    /// counts are read from its subscribers (`StatusPageSubscriber`), which this does not
    /// write.
    pub(super) async fn upsert_status_page_impl(
        &self,
        page: StatusPageSummary,
    ) -> Result<(), DomainError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug",
                   "sendSubscriberNotifications", "version", "createdByActorType", "createdAt",
                   "updatedAt")
               VALUES ($1, $2, $3, $4, $5, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "sendSubscriberNotifications" = EXCLUDED."sendSubscriberNotifications",
                   "version" = "StatusPage"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id_to_write(&page.id)?)
        .bind(id_to_write(&page.project_id)?)
        .bind(fit(&page.name, 100))
        .bind(Slug::get_slug(&page.name, Some(100)))
        .bind(page.enable_notifications)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum ResourceInsertKind {
    Monitor,
    NetworkDevice,
    DatabaseServer,
    WithIdentifier(&'static str),
    Standard,
}

struct AffectedResourceTableSpec {
    canonical_kind: &'static str,
    table: &'static str,
    has_archived: bool,
    insert_kind: ResourceInsertKind,
}

const AFFECTED_RESOURCE_TABLES: [AffectedResourceTableSpec; 18] = [
    AffectedResourceTableSpec {
        canonical_kind: "monitor",
        table: "Monitor",
        has_archived: true,
        insert_kind: ResourceInsertKind::Monitor,
    },
    AffectedResourceTableSpec {
        canonical_kind: "host",
        table: "Host",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("hostIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "networkDevice",
        table: "NetworkDevice",
        has_archived: true,
        insert_kind: ResourceInsertKind::NetworkDevice,
    },
    AffectedResourceTableSpec {
        canonical_kind: "kubernetesCluster",
        table: "KubernetesCluster",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("clusterIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "databaseServer",
        table: "DatabaseServer",
        has_archived: true,
        insert_kind: ResourceInsertKind::DatabaseServer,
    },
    AffectedResourceTableSpec {
        canonical_kind: "cloudResource",
        table: "CloudResource",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("resourceIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "service",
        table: "Service",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "dockerHost",
        table: "DockerHost",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("hostIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "podmanHost",
        table: "PodmanHost",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("hostIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "proxmoxCluster",
        table: "ProxmoxCluster",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "openStackCloud",
        table: "OpenStackCloud",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "vmwareVCenter",
        table: "VMwareVCenter",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "xcpNgPool",
        table: "XcpNgPool",
        has_archived: true,
        insert_kind: ResourceInsertKind::WithIdentifier("poolIdentifier"),
    },
    AffectedResourceTableSpec {
        canonical_kind: "cephCluster",
        table: "CephCluster",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "storageArray",
        table: "StorageArray",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "dockerSwarmCluster",
        table: "DockerSwarmCluster",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "iotFleet",
        table: "IoTFleet",
        has_archived: true,
        insert_kind: ResourceInsertKind::Standard,
    },
    AffectedResourceTableSpec {
        canonical_kind: "networkSite",
        table: "NetworkSite",
        has_archived: false,
        insert_kind: ResourceInsertKind::Standard,
    },
];

fn affected_resource_spec(kind: &str) -> Option<&'static AffectedResourceTableSpec> {
    let trimmed = kind.trim();
    AFFECTED_RESOURCE_TABLES.iter().find(|spec| {
        spec.canonical_kind.eq_ignore_ascii_case(trimmed)
            || spec.table.eq_ignore_ascii_case(trimmed)
    })
}

fn unique_slug(name: &str, id: Uuid) -> String {
    let base = Slug::get_slug(name, Some(100));
    if base.is_empty() {
        id.to_string()
    } else {
        base
    }
}

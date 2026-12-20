//! Affected resources, monitors, severities, status pages, who-was-told logs, and AI activity logs.

use super::rows::*;
use super::*;

impl PgIncidentsStore {
    /// Lists affected resources across Node's 18 resource tables (`AffectedResourceSearch`),
    /// including each table's searchable text fields, `NetworkDevice.hostname` detail, labels,
    /// and user/team owners so `POST /api/affected-resources/search` enforces label and owned
    /// scopes accurately (#14084).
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
                let detail_expr = if spec.table == "NetworkDevice" {
                    r#"CASE WHEN btrim(COALESCE(r."hostname", '')) <> ''
                            AND lower(btrim(r."hostname")) <> lower(btrim(r."name"))
                        THEN btrim(r."hostname")
                        ELSE NULL END"#
                } else {
                    "NULL::text"
                };
                let search_text_expr = match spec.table {
                    "Host" => {
                        r#"NULLIF(btrim(concat_ws(' ', r."name", r."hostIdentifier", r."hostIpAddresses"::text, r."description")), '')"#
                    }
                    "NetworkDevice" => {
                        r#"NULLIF(btrim(concat_ws(' ', r."name", r."hostname", r."dnsName", r."description")), '')"#
                    }
                    _ => r#"NULLIF(btrim(concat_ws(' ', r."name", r."description")), '')"#,
                };
                let fk_col = format!("{}Id", spec.canonical_kind);
                format!(
                    r#"SELECT r."_id", r."projectId", '{kind}'::text AS kind, r."name",
                           {subtitle_expr} AS subtitle,
                           {detail_expr} AS detail,
                           {search_text_expr} AS search_text,
                           COALESCE((SELECT jsonb_agg(l."labelId")
                               FROM "{table}Label" l WHERE l."{fk_col}" = r."_id"), '[]'::jsonb) AS label_ids,
                           COALESCE((SELECT jsonb_agg(ou."userId")
                               FROM "{table}OwnerUser" ou
                               WHERE ou."{fk_col}" = r."_id" AND ou."deletedAt" IS NULL), '[]'::jsonb) AS owner_user_ids,
                           COALESCE((SELECT jsonb_agg(ot."teamId")
                               FROM "{table}OwnerTeam" ot
                               WHERE ot."{fk_col}" = r."_id" AND ot."deletedAt" IS NULL), '[]'::jsonb) AS owner_team_ids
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
                   'subtitle', q.subtitle,
                   'detail', q.detail,
                   'searchText', q.search_text,
                   'labelIds', q.label_ids,
                   'ownerUserIds', q.owner_user_ids,
                   'ownerTeamIds', q.owner_team_ids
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
        let incident_rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", "name" FROM "IncidentSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "order" ASC, "name" ASC"#,
        )
        .bind(pid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let alert_rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", "name" FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "order" ASC, "name" ASC"#,
        )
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

    /// Lists notification audit entries across Node's 8 notification log tables
    /// (`WhoWasToldService`), excluding status page subscriber logs (`statusPageId IS NULL`).
    pub(super) async fn list_who_was_told_impl(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<WhoWasToldEntry>, DomainError> {
        let (Some(project_id), Some(record_id)) = (uuid_of(project_id), uuid_of(record_id)) else {
            return Ok(Vec::new());
        };
        let (record_col, canonical_kind) = if record_kind.eq_ignore_ascii_case("incident") {
            ("incidentId", "incident")
        } else if record_kind.eq_ignore_ascii_case("alert") {
            ("alertId", "alert")
        } else {
            return Ok(Vec::new());
        };
        let sql = format!(
            r#"SELECT jsonb_build_object(
                   'id', q."_id",
                   'projectId', q."projectId",
                   'channel', q.channel,
                   'userId', q.user_id,
                   'userName', q.user_name,
                   'userEmail', q.user_email,
                   'destination', q.destination,
                   'isWebhook', q.is_webhook,
                   'status', q.status,
                   'statusMessage', q.status_message,
                   'errorCode', q.error_code,
                   'workspaceType', q.workspace_type,
                   'channelId', q.channel_id,
                   'channelName', q.channel_name,
                   'isOnCallPage', q.is_on_call_page,
                   'sentAt', q."createdAt"
               )
               FROM (
                   SELECT l."_id", l."projectId", 'Email'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."toEmail"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "EmailLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'SMS'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."toNumber"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          l."errorCode"::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "SmsLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'Call'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."toNumber"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          l."errorCode"::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "CallLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'Push'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."deviceName"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "PushNotificationLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'WhatsApp'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."toNumber"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "WhatsAppLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'Telegram'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."toChatId"::text AS destination, false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "TelegramLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", 'Webhook'::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          l."webhookUrl"::text AS destination, true AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          NULL::text AS workspace_type,
                          NULL::text AS channel_id,
                          NULL::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "WebhookLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."deletedAt" IS NULL

                   UNION ALL

                   SELECT l."_id", l."projectId", l."workspaceType"::text AS channel,
                          l."userId" AS user_id,
                          u."name" AS user_name, u."email" AS user_email,
                          COALESCE(NULLIF(btrim(l."channelName"), ''), NULLIF(btrim(l."channelId"), '')) AS destination,
                          false AS is_webhook,
                          l."status"::text AS status,
                          l."statusMessage"::text AS status_message,
                          NULL::text AS error_code,
                          l."workspaceType"::text AS workspace_type,
                          l."channelId"::text AS channel_id,
                          l."channelName"::text AS channel_name,
                          (l."onCallDutyPolicyId" IS NOT NULL) AS is_on_call_page,
                          l."createdAt"
                   FROM "WorkspaceNotificationLog" l
                   LEFT JOIN "User" u ON u."_id" = l."userId" AND u."deletedAt" IS NULL
                   WHERE l."projectId" = $1 AND l."{record_col}" = $2
                     AND l."statusPageId" IS NULL AND l."actionType" = 'SendMessage'
                     AND l."deletedAt" IS NULL
               ) q
               ORDER BY q."createdAt" DESC, q."_id" ASC"#
        );
        let raw_rows: Vec<Value> =
            sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project_id)
                .bind(record_id)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
        let rows: Vec<WhoWasToldRow> = decode_all(raw_rows)?;
        let record_id_str = record_id.to_string();
        Ok(rows
            .into_iter()
            .map(|row| {
                let recipient_label = resolve_who_was_told_recipient(
                    row.user_name.as_deref(),
                    row.user_email.as_deref(),
                    row.destination.as_deref(),
                    row.is_webhook,
                );
                let user_display = row
                    .user_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        row.user_email
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .map(str::to_string);
                let address = if row.is_webhook {
                    Some(resolve_who_was_told_recipient(
                        None,
                        None,
                        row.destination.as_deref(),
                        true,
                    ))
                    .filter(|s| !s.is_empty())
                } else {
                    row.destination
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                };
                WhoWasToldEntry {
                    id: row.id,
                    project_id: row.project_id,
                    record_kind: canonical_kind.to_string(),
                    record_id: record_id_str.clone(),
                    channel: row.channel,
                    recipient_label,
                    status: row.status,
                    sent_at: row.sent_at,
                    restricted: false,
                    user_id: row.user_id,
                    user_name: user_display,
                    status_message: row.status_message,
                    error_code: row.error_code,
                    workspace_type: row.workspace_type,
                    channel_id: row.channel_id,
                    channel_name: row.channel_name,
                    address,
                    is_on_call_page: row.is_on_call_page,
                }
            })
            .collect())
    }

    /// Inserts or updates a notification audit row in the matching Node notification log table.
    pub(super) async fn add_who_was_told_impl(
        &self,
        entry: WhoWasToldEntry,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&entry.id)?;
        let project_id = id_to_write(&entry.project_id)?;
        let record_id = id_to_write(&entry.record_id)?;
        let (incident_id, alert_id) = if entry.record_kind.eq_ignore_ascii_case("incident") {
            (Some(record_id), None)
        } else if entry.record_kind.eq_ignore_ascii_case("alert") {
            (None, Some(record_id))
        } else {
            return Err(DomainError::BadData(format!(
                "Unsupported record kind for who-was-told: {}",
                entry.record_kind
            )));
        };
        let status = fit(&entry.status, 100);
        let channel_key = entry.channel.trim().to_ascii_lowercase();
        match channel_key.as_str() {
            "email" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "EmailLog" ("_id", "projectId", "incidentId", "alertId",
                           "toEmail", "subject", "status", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, 'Notification', $6, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "toEmail" = EXCLUDED."toEmail",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "EmailLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 100))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "sms" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "SmsLog" ("_id", "projectId", "incidentId", "alertId",
                           "toNumber", "status", "smsCostInUSDCents", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 0, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "toNumber" = EXCLUDED."toNumber",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "SmsLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 30))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "call" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "CallLog" ("_id", "projectId", "incidentId", "alertId",
                           "toNumber", "callData", "status", "callCostInUSDCents", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, '{{}}'::jsonb, $6, 0, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "toNumber" = EXCLUDED."toNumber",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "CallLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 30))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "push" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "PushNotificationLog" ("_id", "projectId", "incidentId",
                           "alertId", "title", "deviceName", "status", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, 'Notification', $5, $6, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "deviceName" = EXCLUDED."deviceName",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "PushNotificationLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 100))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "whatsapp" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "WhatsAppLog" ("_id", "projectId", "incidentId", "alertId",
                           "toNumber", "status", "whatsAppCostInUSDCents", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 0, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "toNumber" = EXCLUDED."toNumber",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "WhatsAppLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 30))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "telegram" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "TelegramLog" ("_id", "projectId", "incidentId", "alertId",
                           "toChatId", "status", "telegramCostInUSDCents", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 0, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "toChatId" = EXCLUDED."toChatId",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "TelegramLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 100))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "webhook" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "WebhookLog" ("_id", "projectId", "incidentId", "alertId",
                           "webhookUrl", "status", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', $7, $7)
                       ON CONFLICT ("_id") DO UPDATE SET "webhookUrl" = EXCLUDED."webhookUrl",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "WebhookLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(&entry.recipient_label, 500))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            _ => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "WorkspaceNotificationLog" ("_id", "projectId", "incidentId",
                           "alertId", "workspaceType", "channelName", "actionType", "status",
                           "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 'SendMessage', $7, 1, '{SYSTEM_ACTOR}', $8, $8)
                       ON CONFLICT ("_id") DO UPDATE SET "workspaceType" = EXCLUDED."workspaceType",
                           "channelName" = EXCLUDED."channelName",
                           "status" = EXCLUDED."status", "deletedAt" = NULL,
                           "version" = "WorkspaceNotificationLog"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(fit(entry.channel.trim(), 100))
                .bind(fit(&entry.recipient_label, 500))
                .bind(&status)
                .bind(entry.sent_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
        }
        Ok(())
    }

    /// Lists AI activity logs across `"AIRun"`, `"AutoRemediationSuggestion"`, and
    /// `"RunnerJob"` (`IncidentAlertAiLogsReader`), enforcing incident-over-alert precedence
    /// and returning full metadata for Logs, Insights, and Outcomes (#14083).
    pub(super) async fn list_ai_activity_logs_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<AiActivityLogEntry>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows = self
            .all(
                r#"SELECT jsonb_build_object(
                       'id', q."_id",
                       'projectId', q."projectId",
                       'subjectKind', q.subject_kind,
                       'subjectId', q.subject_id,
                       'kind', q.kind,
                       'outcome', q.outcome,
                       'model', q.model,
                       'summary', q.summary,
                       'createdAt', q."createdAt",
                       'status', q.status,
                       'completedAt', q.completed_at,
                       'reportSummary', q.report_summary,
                       'humanVerdict', q.human_verdict,
                       'autoGrade', q.auto_grade,
                       'suggestionType', q.suggestion_type,
                       'executionMode', q.execution_mode,
                       'verificationStatus', q.verification_status,
                       'approvedFrom', q.approved_from,
                       'firstApprovedByUserId', q.first_approved_by_user_id,
                       'runbookName', q.runbook_name,
                       'ruleName', q.rule_name,
                       'taskNumber', q.task_number,
                       'codeFixTaskType', q.code_fix_task_type,
                       'pullRequestNumber', q.pull_request_number,
                       'pullRequestTitle', q.pull_request_title,
                       'pullRequestUrl', q.pull_request_url,
                       'productionCheck', q.production_check,
                       'productionStatus', q.production_status,
                       'productionSummary', q.production_summary,
                       'productionStatusAt', q.production_status_at,
                       'commandOrigin', q.command_origin,
                       'exitCode', q.exit_code,
                       'errorMessage', q.error_message
                   )
                   FROM (
                       -- Investigations (AIRun.runType = 'Investigation')
                       SELECT r."_id", r."projectId",
                              CASE WHEN r."triggeredByIncidentId" IS NOT NULL THEN 'incident' ELSE 'alert' END AS subject_kind,
                              COALESCE(r."triggeredByIncidentId", r."triggeredByAlertId")::text AS subject_id,
                              'Investigation'::text AS kind,
                              COALESCE(NULLIF(btrim(r."humanVerdict"), ''), NULLIF(btrim(r."autoGrade"), ''), r."status", '') AS outcome,
                              COALESCE(r."modelName", '') AS model,
                              COALESCE(NULLIF(btrim(r."analysisTldr"), ''), NULLIF(btrim(r."title"), ''), '') AS summary,
                              r."createdAt",
                              r."status"::text AS status,
                              r."completedAt" AS completed_at,
                              NULL::text AS report_summary,
                              NULLIF(btrim(r."humanVerdict"), '') AS human_verdict,
                              NULLIF(btrim(r."autoGrade"), '') AS auto_grade,
                              NULL::text AS suggestion_type,
                              NULL::text AS execution_mode,
                              NULL::text AS verification_status,
                              NULL::text AS approved_from,
                              NULL::text AS first_approved_by_user_id,
                              NULL::text AS runbook_name,
                              NULL::text AS rule_name,
                              NULL::bigint AS task_number,
                              NULL::text AS code_fix_task_type,
                              NULL::bigint AS pull_request_number,
                              NULL::text AS pull_request_title,
                              NULL::text AS pull_request_url,
                              NULL::text AS production_check,
                              NULL::text AS production_status,
                              NULL::text AS production_summary,
                              NULL::timestamptz AS production_status_at,
                              NULL::text AS command_origin,
                              NULL::int AS exit_code,
                              NULLIF(btrim(r."errorMessage"), '') AS error_message
                       FROM "AIRun" r
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
                         AND r."runType" = 'Investigation'
                         AND (r."triggeredByIncidentId" IS NOT NULL OR r."triggeredByAlertId" IS NOT NULL)

                       UNION ALL

                       -- FixTasks (AIRun.runType = 'CodeFix' AND codeTaskId IS NULL)
                       SELECT r."_id", r."projectId",
                              CASE WHEN r."triggeredByIncidentId" IS NOT NULL THEN 'incident' ELSE 'alert' END AS subject_kind,
                              COALESCE(r."triggeredByIncidentId", r."triggeredByAlertId")::text AS subject_id,
                              'FixTask'::text AS kind,
                              COALESCE(NULLIF(btrim(pr."productionStatus"), ''), NULLIF(btrim(r."humanVerdict"), ''), r."status", '') AS outcome,
                              COALESCE(r."modelName", '') AS model,
                              COALESCE(NULLIF(btrim(r."analysisTldr"), ''), NULLIF(btrim(pr."productionSummary"), ''), NULLIF(btrim(r."title"), ''), NULLIF(btrim(pr."title"), ''), '') AS summary,
                              r."createdAt",
                              r."status"::text AS status,
                              r."completedAt" AS completed_at,
                              NULL::text AS report_summary,
                              NULLIF(btrim(r."humanVerdict"), '') AS human_verdict,
                              NULLIF(btrim(r."autoGrade"), '') AS auto_grade,
                              NULL::text AS suggestion_type,
                              NULL::text AS execution_mode,
                              NULL::text AS verification_status,
                              NULL::text AS approved_from,
                              NULL::text AS first_approved_by_user_id,
                              NULL::text AS runbook_name,
                              NULL::text AS rule_name,
                              r."taskNumber"::bigint AS task_number,
                              NULLIF(btrim(r."codeFixTaskType"), '') AS code_fix_task_type,
                              pr."pullRequestNumber"::bigint AS pull_request_number,
                              NULLIF(btrim(pr."title"), '') AS pull_request_title,
                              NULLIF(btrim(pr."pullRequestUrl"), '') AS pull_request_url,
                              NULLIF(btrim(pr."productionCheck"), '') AS production_check,
                              NULLIF(btrim(pr."productionStatus"), '') AS production_status,
                              NULLIF(btrim(pr."productionSummary"), '') AS production_summary,
                              pr."productionStatusAt" AS production_status_at,
                              NULL::text AS command_origin,
                              NULL::int AS exit_code,
                              NULLIF(btrim(r."errorMessage"), '') AS error_message
                       FROM "AIRun" r
                       LEFT JOIN LATERAL (
                           SELECT p."productionCheck", p."productionStatus", p."productionSummary",
                                  p."productionStatusAt", p."pullRequestNumber", p."pullRequestUrl",
                                  p."title"
                           FROM "AIAgentTaskPullRequest" p
                           WHERE p."projectId" = $1 AND p."deletedAt" IS NULL
                             AND (p."aiRunId" = r."_id" OR p."aiRunId" IN (
                                 SELECT reply."_id" FROM "AIRun" reply
                                 WHERE reply."codeTaskId" = r."_id" AND reply."deletedAt" IS NULL
                             ))
                           ORDER BY p."createdAt" DESC, p."_id" DESC
                           LIMIT 1
                       ) pr ON true
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
                         AND r."runType" = 'CodeFix' AND r."codeTaskId" IS NULL
                         AND (r."triggeredByIncidentId" IS NOT NULL OR r."triggeredByAlertId" IS NOT NULL)

                       UNION ALL

                       -- Fixes (AutoRemediationSuggestion)
                       SELECT s."_id", s."projectId",
                              CASE WHEN s."incidentId" IS NOT NULL THEN 'incident' ELSE 'alert' END AS subject_kind,
                              COALESCE(s."incidentId", s."alertId")::text AS subject_id,
                              'Fix'::text AS kind,
                              COALESCE(NULLIF(btrim(s."verificationStatus"), ''), s."status", '') AS outcome,
                              COALESCE(NULLIF(btrim(s."ruleNameSnapshot"), ''), NULLIF(btrim(s."runbookNameSnapshot"), ''), '') AS model,
                              COALESCE(NULLIF(btrim(s."rationaleMarkdown"), ''), NULLIF(btrim(s."runbookNameSnapshot"), ''), '') AS summary,
                              s."createdAt",
                              s."status"::text AS status,
                              s."verificationCompletedAt" AS completed_at,
                              NULL::text AS report_summary,
                              NULL::text AS human_verdict,
                              NULL::text AS auto_grade,
                              NULLIF(btrim(s."suggestionType"), '') AS suggestion_type,
                              NULLIF(btrim(s."executionMode"), '') AS execution_mode,
                              NULLIF(btrim(s."verificationStatus"), '') AS verification_status,
                              NULLIF(btrim(s."approvedFrom"), '') AS approved_from,
                              s."firstApprovedByUserId"::text AS first_approved_by_user_id,
                              NULLIF(btrim(s."runbookNameSnapshot"), '') AS runbook_name,
                              NULLIF(btrim(s."ruleNameSnapshot"), '') AS rule_name,
                              NULL::bigint AS task_number,
                              NULL::text AS code_fix_task_type,
                              NULL::bigint AS pull_request_number,
                              NULL::text AS pull_request_title,
                              NULL::text AS pull_request_url,
                              NULL::text AS production_check,
                              NULL::text AS production_status,
                              NULL::text AS production_summary,
                              NULL::timestamptz AS production_status_at,
                              NULL::text AS command_origin,
                              NULL::int AS exit_code,
                              NULL::text AS error_message
                       FROM "AutoRemediationSuggestion" s
                       WHERE s."projectId" = $1 AND s."deletedAt" IS NULL
                         AND (s."incidentId" IS NOT NULL OR s."alertId" IS NOT NULL)

                       UNION ALL

                       -- Commands (RunnerJob with origin IN ('AiInvestigation', 'AiRemediation'))
                       SELECT cmd."_id", cmd."projectId",
                              CASE WHEN cmd.inc_id IS NOT NULL THEN 'incident' ELSE 'alert' END AS subject_kind,
                              COALESCE(cmd.inc_id, cmd.alt_id) AS subject_id,
                              'Command'::text AS kind,
                              cmd.outcome,
                              cmd.model,
                              cmd.summary,
                              cmd."createdAt",
                              cmd.status,
                              cmd.completed_at,
                              NULL::text AS report_summary,
                              NULL::text AS human_verdict,
                              NULL::text AS auto_grade,
                              NULL::text AS suggestion_type,
                              NULL::text AS execution_mode,
                              NULL::text AS verification_status,
                              NULL::text AS approved_from,
                              NULL::text AS first_approved_by_user_id,
                              NULL::text AS runbook_name,
                              NULL::text AS rule_name,
                              NULL::bigint AS task_number,
                              NULL::text AS code_fix_task_type,
                              NULL::bigint AS pull_request_number,
                              NULL::text AS pull_request_title,
                              NULL::text AS pull_request_url,
                              NULL::text AS production_check,
                              NULL::text AS production_status,
                              NULL::text AS production_summary,
                              NULL::timestamptz AS production_status_at,
                              cmd.command_origin,
                              cmd.exit_code,
                              cmd.error_message
                       FROM (
                           SELECT j."_id", j."projectId",
                                  COALESCE(
                                      s."incidentId"::text,
                                      r."triggeredByIncidentId"::text,
                                      NULLIF(btrim(j."payload"->>'incidentId'), '')
                                  ) AS inc_id,
                                  COALESCE(
                                      s."alertId"::text,
                                      r."triggeredByAlertId"::text,
                                      NULLIF(btrim(j."payload"->>'alertId'), '')
                                  ) AS alt_id,
                                  COALESCE(j."status", '') AS outcome,
                                  COALESCE(
                                      NULLIF(btrim(r."modelName"), ''),
                                      NULLIF(btrim(j."payload"->>'model'), ''),
                                      ''
                                  ) AS model,
                                  COALESCE(
                                      NULLIF(btrim(j."payload"->>'displayCommand'), ''),
                                      NULLIF(btrim(j."payload"->>'command'), ''),
                                      NULLIF(btrim(j."script"), ''),
                                      ''
                                  ) AS summary,
                                  j."createdAt",
                                  j."status"::text AS status,
                                  j."completedAt" AS completed_at,
                                  NULLIF(btrim(j."origin"), '') AS command_origin,
                                  j."exitCode" AS exit_code,
                                  NULLIF(btrim(j."errorMessage"), '') AS error_message
                           FROM "RunnerJob" j
                           LEFT JOIN "AutoRemediationSuggestion" s
                             ON s."_id" = j."autoRemediationSuggestionId" AND s."deletedAt" IS NULL
                           LEFT JOIN "AIRun" r
                             ON r."_id" = j."aiRunId" AND r."deletedAt" IS NULL
                           WHERE j."projectId" = $1 AND j."deletedAt" IS NULL
                             AND j."origin" IN ('AiInvestigation', 'AiRemediation')
                       ) cmd
                       WHERE cmd.inc_id IS NOT NULL OR cmd.alt_id IS NOT NULL
                   ) q
                   ORDER BY q."createdAt" DESC, q."_id" ASC"#,
                project_id,
            )
            .await?;
        decode_all(rows)
    }

    pub(super) async fn list_ai_activity_extras_impl(
        &self,
        project_id: &str,
    ) -> Result<AiActivityStoreExtras, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(AiActivityStoreExtras::default());
        };
        let mut extras = AiActivityStoreExtras::default();

        // 1. Not-started investigation codes from Incident and Alert.
        let not_started_rows: Vec<(String, String, String)> = sqlx::query_as(
            r#"SELECT 'incident'::text, i."_id"::text, btrim(i."aiInvestigationDecision"->>'code')
               FROM "Incident" i
               WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
                 AND i."aiInvestigationDecision" IS NOT NULL
                 AND NULLIF(btrim(i."aiInvestigationDecision"->>'code'), '') IS NOT NULL
               UNION ALL
               SELECT 'alert'::text, a."_id"::text, btrim(a."aiInvestigationDecision"->>'code')
               FROM "Alert" a
               WHERE a."projectId" = $1 AND a."deletedAt" IS NULL
                 AND a."aiInvestigationDecision" IS NOT NULL
                 AND NULLIF(btrim(a."aiInvestigationDecision"->>'code'), '') IS NOT NULL"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        for (kind, id, code) in not_started_rows {
            extras
                .not_started_codes
                .insert((kind, id.to_lowercase()), code);
        }

        // 2. Held on-call execution logs with aiHoldOutcome.
        let held_rows = self
            .all(
                r#"SELECT jsonb_build_object(
                       'id', e."_id"::text,
                       'subjectKind', CASE
                           WHEN e."triggeredByIncidentId" IS NOT NULL THEN 'incident'
                           WHEN e."triggeredByAlertId" IS NOT NULL THEN 'alert'
                           ELSE NULL
                       END,
                       'subjectId', COALESCE(e."triggeredByIncidentId", e."triggeredByAlertId")::text,
                       'outcome', btrim(e."aiHoldOutcome"),
                       'createdAt', e."createdAt"
                   )
                   FROM "OnCallDutyPolicyExecutionLog" e
                   WHERE e."projectId" = $1 AND e."deletedAt" IS NULL
                     AND NULLIF(btrim(e."aiHoldOutcome"), '') IS NOT NULL
                   ORDER BY e."createdAt" DESC, e."_id" DESC
                   LIMIT 5000"#,
                project_id,
            )
            .await?;
        extras.held_pages = decode_all::<AiHeldPageRow>(held_rows)?;

        // 3. Fix pull requests with productionStatus, each with the fix task it was opened by
        //    (`AiOutcomesReader.readFixTaskRuns`): a pull request a later turn of a Code task
        //    opened - the fix asked again, a reply - is its task's, so what it was a fix of and
        //    when it started are the first turn's. Only a fix task (`CodeFix`) is a fix of an
        //    incident or alert.
        let pr_rows = self
            .all(
                r#"SELECT jsonb_build_object(
                       'id', p."_id"::text,
                       'subjectKind', CASE
                           WHEN t.run_type <> 'CodeFix' THEN NULL
                           WHEN t.incident_id IS NOT NULL THEN 'incident'
                           WHEN t.alert_id IS NOT NULL THEN 'alert'
                           ELSE NULL
                       END,
                       'subjectId', CASE
                           WHEN t.run_type <> 'CodeFix' THEN NULL
                           ELSE COALESCE(t.incident_id, t.alert_id)::text
                       END,
                       'productionStatus', btrim(p."productionStatus"),
                       'productionCheck', NULLIF(btrim(p."productionCheck"), ''),
                       'pullRequestNumber', p."pullRequestNumber"::bigint,
                       'pullRequestTitle', NULLIF(btrim(p."title"), ''),
                       'pullRequestUrl', NULLIF(btrim(p."pullRequestUrl"), ''),
                       'createdAt', p."createdAt",
                       'fixStartedAt', t.created_at
                   )
                   FROM "AIAgentTaskPullRequest" p
                   LEFT JOIN "AIRun" r ON r."_id" = p."aiRunId" AND r."deletedAt" IS NULL
                   LEFT JOIN "AIRun" f ON f."_id" = r."codeTaskId" AND f."deletedAt" IS NULL
                   LEFT JOIN LATERAL (
                       SELECT
                           CASE WHEN f."_id" IS NOT NULL THEN f."runType" ELSE r."runType" END AS run_type,
                           CASE WHEN f."_id" IS NOT NULL THEN f."triggeredByIncidentId" ELSE r."triggeredByIncidentId" END AS incident_id,
                           CASE WHEN f."_id" IS NOT NULL THEN f."triggeredByAlertId" ELSE r."triggeredByAlertId" END AS alert_id,
                           CASE WHEN f."_id" IS NOT NULL THEN f."createdAt" ELSE r."createdAt" END AS created_at
                   ) t ON true
                   WHERE p."projectId" = $1 AND p."deletedAt" IS NULL
                     AND NULLIF(btrim(p."productionStatus"), '') IS NOT NULL
                   ORDER BY p."createdAt" DESC, p."_id" DESC
                   LIMIT 5000"#,
                project_id,
            )
            .await?;
        extras.pull_request_fixes = decode_all::<AiPullRequestFixRow>(pr_rows)?;

        // 4. Open preventive AIInsight rows.
        let insight_rows = self
            .all(
                r#"SELECT jsonb_build_object(
                       'id', i."_id"::text,
                       'title', COALESCE(i."title", ''),
                       'insightType', COALESCE(i."insightType", ''),
                       'severity', COALESCE(i."severity", ''),
                       'status', COALESCE(i."status", ''),
                       'lastSeenAt', i."lastSeenAt",
                       'occurrenceCount', i."occurrenceCount"::bigint
                   )
                   FROM "AIInsight" i
                   WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
                     AND COALESCE(i."status", '') NOT IN ('Resolved', 'Dismissed', 'Ignored')
                   ORDER BY i."lastSeenAt" DESC NULLS LAST, i."createdAt" DESC
                   LIMIT 20"#,
                project_id,
            )
            .await?;
        extras.preventive_insights = decode_all::<AiPreventiveInsightRow>(insight_rows)?;

        Ok(extras)
    }

    /// Inserts or updates an AI activity log entry in `"AIRun"`, `"AutoRemediationSuggestion"`,
    /// or `"RunnerJob"`.
    pub(super) async fn add_ai_activity_log_impl(
        &self,
        entry: AiActivityLogEntry,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&entry.id)?;
        let project_id = id_to_write(&entry.project_id)?;
        let subject_id = id_to_write(&entry.subject_id)?;
        let (incident_id, alert_id) = if entry.subject_kind.eq_ignore_ascii_case("incident") {
            (Some(subject_id), None)
        } else if entry.subject_kind.eq_ignore_ascii_case("alert") {
            (None, Some(subject_id))
        } else {
            return Err(DomainError::BadData(format!(
                "Unsupported AI activity subject kind: {}",
                entry.subject_kind
            )));
        };
        let outcome = fit(&entry.outcome, 100);
        let model = fit(&entry.model, 100);
        let summary_short = fit(&entry.summary, 500);
        match entry.kind.trim().to_ascii_lowercase().as_str() {
            "investigation" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "AIRun" ("_id", "projectId", "runType", "status", "humanVerdict",
                           "modelName", "analysisTldr", "triggeredByIncidentId", "triggeredByAlertId",
                           "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, 'Investigation', 'Completed', NULLIF($3, ''), NULLIF($4, ''),
                           NULLIF($5, ''), $6, $7, 1, '{SYSTEM_ACTOR}', $8, $8)
                       ON CONFLICT ("_id") DO UPDATE SET "humanVerdict" = EXCLUDED."humanVerdict",
                           "modelName" = EXCLUDED."modelName",
                           "analysisTldr" = EXCLUDED."analysisTldr",
                           "triggeredByIncidentId" = EXCLUDED."triggeredByIncidentId",
                           "triggeredByAlertId" = EXCLUDED."triggeredByAlertId",
                           "deletedAt" = NULL,
                           "version" = "AIRun"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&outcome)
                .bind(&model)
                .bind(&summary_short)
                .bind(incident_id)
                .bind(alert_id)
                .bind(entry.created_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "fixtask" | "pullrequest" | "codefix" => {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "AIRun" ("_id", "projectId", "runType", "status", "humanVerdict",
                           "modelName", "analysisTldr", "title", "triggeredByIncidentId",
                           "triggeredByAlertId", "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, 'CodeFix', 'Completed', NULLIF($3, ''), NULLIF($4, ''),
                           NULLIF($5, ''), NULLIF($5, ''), $6, $7, 1, '{SYSTEM_ACTOR}', $8, $8)
                       ON CONFLICT ("_id") DO UPDATE SET "humanVerdict" = EXCLUDED."humanVerdict",
                           "modelName" = EXCLUDED."modelName",
                           "analysisTldr" = EXCLUDED."analysisTldr",
                           "title" = EXCLUDED."title",
                           "triggeredByIncidentId" = EXCLUDED."triggeredByIncidentId",
                           "triggeredByAlertId" = EXCLUDED."triggeredByAlertId",
                           "deletedAt" = NULL,
                           "version" = "AIRun"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&outcome)
                .bind(&model)
                .bind(&summary_short)
                .bind(incident_id)
                .bind(alert_id)
                .bind(entry.created_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "fix" => {
                let status = if outcome.is_empty() {
                    "Suggested".to_string()
                } else {
                    outcome.clone()
                };
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "projectId", "incidentId",
                           "alertId", "status", "executionMode", "verificationStatus",
                           "rationaleMarkdown", "ruleNameSnapshot", "version", "createdByActorType",
                           "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, 'Suggest', NULLIF($6, ''), NULLIF($7, ''),
                           NULLIF($8, ''), 1, '{SYSTEM_ACTOR}', $9, $9)
                       ON CONFLICT ("_id") DO UPDATE SET "status" = EXCLUDED."status",
                           "verificationStatus" = EXCLUDED."verificationStatus",
                           "rationaleMarkdown" = EXCLUDED."rationaleMarkdown",
                           "ruleNameSnapshot" = EXCLUDED."ruleNameSnapshot",
                           "deletedAt" = NULL,
                           "version" = "AutoRemediationSuggestion"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(incident_id)
                .bind(alert_id)
                .bind(&status)
                .bind(&outcome)
                .bind(&entry.summary)
                .bind(&model)
                .bind(entry.created_at)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            "command" => {
                let status = if outcome.is_empty() {
                    "Succeeded".to_string()
                } else {
                    outcome.clone()
                };
                let mut payload = serde_json::Map::new();
                if let Some(inc) = incident_id {
                    payload.insert("incidentId".to_string(), json!(inc.to_string()));
                }
                if let Some(alt) = alert_id {
                    payload.insert("alertId".to_string(), json!(alt.to_string()));
                }
                if !entry.summary.is_empty() {
                    payload.insert("displayCommand".to_string(), json!(entry.summary));
                }
                if !model.is_empty() {
                    payload.insert("model".to_string(), json!(model));
                }
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "RunnerJob" ("_id", "projectId", "stepId", "status", "script",
                           "timeoutInMs", "claimDeadlineAt", "stepType", "payload", "origin",
                           "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, 'ai-command', $3, $4, 60000, $5, 'Bash', $6,
                           'AiInvestigation', 1, '{SYSTEM_ACTOR}', $5, $5)
                       ON CONFLICT ("_id") DO UPDATE SET "status" = EXCLUDED."status",
                           "script" = EXCLUDED."script", "payload" = EXCLUDED."payload",
                           "deletedAt" = NULL,
                           "version" = "RunnerJob"."version" + 1, "updatedAt" = now()"#
                )))
                .bind(id)
                .bind(project_id)
                .bind(&status)
                .bind(&entry.summary)
                .bind(entry.created_at)
                .bind(Value::Object(payload))
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            _ => {
                return Err(DomainError::BadData(format!(
                    "Unsupported AI activity log kind: {}",
                    entry.kind
                )));
            }
        }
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WhoWasToldRow {
    id: String,
    project_id: String,
    channel: String,
    user_id: Option<String>,
    user_name: Option<String>,
    user_email: Option<String>,
    destination: Option<String>,
    is_webhook: bool,
    status: String,
    status_message: Option<String>,
    error_code: Option<String>,
    workspace_type: Option<String>,
    channel_id: Option<String>,
    channel_name: Option<String>,
    is_on_call_page: bool,
    sent_at: DateTime<Utc>,
}

fn resolve_who_was_told_recipient(
    user_name: Option<&str>,
    user_email: Option<&str>,
    destination: Option<&str>,
    is_webhook: bool,
) -> String {
    if let Some(name) = user_name.map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_string();
    }
    if let Some(email) = user_email.map(str::trim).filter(|s| !s.is_empty()) {
        return email.to_string();
    }
    let dest = destination.map(str::trim).unwrap_or("");
    if is_webhook && !dest.is_empty() {
        if let Ok(parsed) = Url::parse(dest) {
            if let Some(host) = parsed.host_str() {
                return host.to_string();
            }
        }
    }
    dest.to_string()
}

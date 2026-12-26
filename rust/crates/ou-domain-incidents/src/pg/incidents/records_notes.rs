//! Projects, states, timelines, incidents, alerts, episodes, files, notes, approvals, feeds, action items, and video calls.

use super::rows::*;
use super::*;

impl PgIncidentsStore {
    pub(super) async fn get_project_impl(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(None);
        };
        let sequences: Vec<String> = NUMBER_KINDS
            .iter()
            .map(|(kind, name)| {
                let (counter, starts_at, prefix) = sequence_columns(*kind);
                format!(
                    r#"'{name}', jsonb_build_array(p."{counter}", p."{starts_at}", p."{prefix}")"#
                )
            })
            .collect();
        let sql = format!(
            r#"SELECT jsonb_build_object('id', p."_id", 'name', p."name", 'enableAi', p."enableAi",
                'aiContext', p."aiContext",
                'limitIncidentsToOneEpisode', p."limitIncidentsToOneEpisode",
                'limitAlertsToOneEpisode', p."limitAlertsToOneEpisode",
                'disableOnCallNotificationFallback', p."disableOnCallNotificationFallback",
                'requirePhoneMethodForOnCall', COALESCE(p."requirePhoneMethodForOnCall", false),
                'sequences', jsonb_build_object({}))
            FROM "Project" p WHERE p."_id" = $1 AND p."deletedAt" IS NULL"#,
            sequences.join(", ")
        );
        let Some(row) = self.one(&sql, id).await? else {
            return Ok(None);
        };
        let row: ProjectRow = decode(row)?;
        let sequences = NUMBER_KINDS
            .iter()
            .filter_map(|(kind, name)| {
                row.sequences
                    .get(*name)
                    .map(|(counter, starts_at, prefix)| {
                        let config = NumberSequenceConfig {
                            counter: *counter,
                            starts_at: *starts_at,
                            prefix: prefix.clone(),
                        };
                        (*kind, config)
                    })
            })
            .collect();
        Ok(Some(ProjectRecord {
            id: row.id,
            name: row.name,
            enable_ai: row.enable_ai,
            ai_context: row.ai_context,
            limit_incidents_to_one_episode: row.limit_incidents_to_one_episode,
            limit_alerts_to_one_episode: row.limit_alerts_to_one_episode,
            sequences,
            is_on_call_fallback_enabled: !row.disable_on_call_notification_fallback,
            require_phone_method_for_on_call: row.require_phone_method_for_on_call,
        }))
    }

    pub(super) async fn upsert_project_impl(
        &self,
        project: ProjectRecord,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&project.id)?;
        let mut tx = self.begin().await?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "enableAi", "aiContext",
                   "limitIncidentsToOneEpisode", "limitAlertsToOneEpisode",
                   "disableOnCallNotificationFallback", "requirePhoneMethodForOnCall", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, $10, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "enableAi" = EXCLUDED."enableAi", "aiContext" = EXCLUDED."aiContext",
                   "limitIncidentsToOneEpisode" = EXCLUDED."limitIncidentsToOneEpisode",
                   "limitAlertsToOneEpisode" = EXCLUDED."limitAlertsToOneEpisode",
                   "disableOnCallNotificationFallback" = EXCLUDED."disableOnCallNotificationFallback",
                   "requirePhoneMethodForOnCall" = EXCLUDED."requirePhoneMethodForOnCall",
                   "version" = "Project"."version" + 1, "updatedAt" = now()"#,
        )
        .bind(id)
        .bind(fit(&project.name, 100))
        .bind(Slug::get_slug(&project.name, Some(100)))
        .bind(project.enable_ai)
        .bind(&project.ai_context)
        .bind(project.limit_incidents_to_one_episode)
        .bind(project.limit_alerts_to_one_episode)
        .bind(!project.is_on_call_fallback_enabled)
        .bind(project.require_phone_method_for_on_call)
        .bind(SYSTEM_ACTOR)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        // A kind the project keeps no counter for is a counter at 0 with no prefix, as its
        // columns are kept for every project.
        let none = NumberSequenceConfig {
            counter: 0,
            starts_at: None,
            prefix: None,
        };
        for (kind, _) in NUMBER_KINDS {
            let config = project.sequences.get(&kind).unwrap_or(&none);
            let (counter, starts_at, prefix) = sequence_columns(kind);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "Project" SET "{counter}" = $2, "{starts_at}" = $3, "{prefix}" = $4
                   WHERE "_id" = $1"#
            )))
            .bind(id)
            .bind(i32::try_from(config.counter).unwrap_or(i32::MAX))
            .bind(
                config
                    .starts_at
                    .map(|n| i32::try_from(n).unwrap_or(i32::MAX)),
            )
            .bind(&config.prefix)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)
    }

    /// `ProjectService`'s counter: one statement takes the next number of a kind, so two
    /// records made at once never share one.
    pub(super) async fn take_next_number_impl(
        &self,
        project_id: &str,
        kind: NumberKind,
    ) -> Result<(i64, Option<String>), DomainError> {
        let not_found = || DomainError::NotFound("Project not found.".to_string());
        let id = uuid_of(project_id).ok_or_else(not_found)?;
        let (counter, starts_at, prefix) = sequence_columns(kind);
        let taken: Option<(i32, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "Project" SET "{counter}" = GREATEST("{counter}" + 1, COALESCE("{starts_at}", 0))
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               RETURNING "{counter}" AS "counter", "{prefix}" AS "prefix""#
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let (number, prefix) = taken.ok_or_else(not_found)?;
        Ok((i64::from(number), prefix))
    }

    pub(super) async fn list_states_impl(
        &self,
        project_id: &str,
        record_kind: StateTimelineRecordKind,
    ) -> Result<Vec<StateDefinition>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let t = state_table(record_kind);
        let sql = format!(
            r#"SELECT jsonb_build_object('id', s."_id", 'projectId', s."projectId", 'name', s."name",
                   'order', s."order", 'isCreatedState', s."{created}",
                   'isAcknowledgedState', s."{acknowledged}", 'isResolvedState', s."isResolvedState")
               FROM "{table}" s WHERE s."projectId" = $1 AND s."deletedAt" IS NULL
               ORDER BY s."order", s."_id""#,
            created = t.created,
            acknowledged = t.acknowledged,
            table = t.table,
        );
        decode_all(self.all(&sql, id).await?)
    }

    pub(super) async fn upsert_state_impl(
        &self,
        record_kind: StateTimelineRecordKind,
        state: StateDefinition,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&state.id)?;
        let project_id = id_to_write(&state.project_id)?;
        let t = state_table(record_kind);
        let (slug_column, slug_value) = if t.has_slug {
            (r#", "slug""#, ", $9")
        } else {
            ("", "")
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "name", "color", "order", "{created}",
                   "{acknowledged}", "isResolvedState", "version", "createdByActorType",
                   "createdAt", "updatedAt"{slug_column})
               VALUES ($1, $2, $3, $4, COALESCE($5, (SELECT COALESCE(MAX(o."order"), 0) + 1
                   FROM "{table}" o WHERE o."projectId" = $2)), $6, $7, $8, 1, '{SYSTEM_ACTOR}',
                   now(), now(){slug_value})
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "order" = EXCLUDED."order", "{created}" = EXCLUDED."{created}",
                   "{acknowledged}" = EXCLUDED."{acknowledged}",
                   "isResolvedState" = EXCLUDED."isResolvedState",
                   "version" = "{table}"."version" + 1, "updatedAt" = now()"#,
            table = t.table,
            created = t.created,
            acknowledged = t.acknowledged,
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&state.name, 100))
        .bind(DEFAULT_COLOR)
        .bind(
            state
                .order
                .map(|order| i16::try_from(order).unwrap_or(i16::MAX)),
        )
        .bind(state.is_created_state)
        .bind(state.is_acknowledged_state)
        .bind(state.is_resolved_state)
        .bind(Slug::get_slug(&state.name, Some(100)))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn list_timeline_rows_impl(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
    ) -> Result<Vec<StateTimelineRow>, DomainError> {
        let Some(id) = uuid_of(record_id) else {
            return Ok(Vec::new());
        };
        let tl = timeline_table(record_kind);
        let st = state_table(record_kind);
        let kind = serde_json::to_value(record_kind).map_err(super::super::undecodable)?;
        let sql = format!(
            r#"SELECT jsonb_build_object('id', t."_id", 'projectId', t."projectId",
                   'recordKind', $2::jsonb, 'recordId', t."{record}", 'stateId', t."{state}",
                   'stateName', COALESCE(s."name", ''),
                   'isCreatedState', COALESCE(s."{created}", false),
                   'isResolvedState', COALESCE(s."isResolvedState", false),
                   'startsAt', COALESCE(t."startsAt", t."createdAt"), 'endsAt', t."endsAt",
                   'deletedAt', t."deletedAt")
               FROM "{table}" t LEFT JOIN "{states}" s ON s."_id" = t."{state}"
               WHERE t."{record}" = $1 AND t."deletedAt" IS NULL
               ORDER BY COALESCE(t."startsAt", t."createdAt"), t."endsAt" NULLS LAST, t."_id""#,
            record = tl.record,
            state = tl.state,
            table = tl.table,
            states = st.table,
            created = st.created,
        );
        let rows = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(kind)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        decode_all(rows)
    }

    pub(super) async fn save_timeline_row_impl(
        &self,
        row: StateTimelineRow,
    ) -> Result<(), DomainError> {
        let tl = timeline_table(row.record_kind);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "{record}", "{state}", "startsAt",
                   "endsAt", "deletedAt", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "{state}" = EXCLUDED."{state}",
                   "startsAt" = EXCLUDED."startsAt", "endsAt" = EXCLUDED."endsAt",
                   "deletedAt" = EXCLUDED."deletedAt", "version" = "{table}"."version" + 1,
                   "updatedAt" = now()"#,
            table = tl.table,
            record = tl.record,
            state = tl.state,
        )))
        .bind(id_to_write(&row.id)?)
        .bind(id_to_write(&row.project_id)?)
        .bind(id_to_write(&row.record_id)?)
        .bind(id_to_write(&row.state_id)?)
        .bind(row.starts_at)
        .bind(row.ends_at)
        .bind(row.deleted_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn set_record_current_state_impl(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
        state_id: &str,
        resolved_at: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        let tl = timeline_table(record_kind);
        let is_episode = matches!(
            record_kind,
            StateTimelineRecordKind::IncidentEpisode | StateTimelineRecordKind::AlertEpisode
        );
        let resolved = if is_episode {
            r#", "resolvedAt" = $3"#
        } else {
            ""
        };
        let sql = format!(
            r#"UPDATE "{parent}" SET "{column}" = $2{resolved}, "updatedAt" = now(),
                   "version" = "version" + 1 WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            parent = tl.parent,
            column = tl.parent_state,
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id_to_write(record_id)?)
            .bind(id_to_write(state_id)?);
        let query = if is_episode {
            query.bind(resolved_at)
        } else {
            query
        };
        query.execute(&self.pool).await.map_err(failed)?;
        Ok(())
    }

    pub(super) async fn get_incident_impl(
        &self,
        incident_id: &str,
    ) -> Result<Option<IncidentRecord>, DomainError> {
        let Some(id) = uuid_of(incident_id) else {
            return Ok(None);
        };
        let row = self.one(&incident_select(r#"i."_id" = $1"#), id).await?;
        row.map(|row| decode::<IncidentRow>(row).map(Into::into))
            .transpose()
    }

    pub(super) async fn list_incidents_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<IncidentRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            "{} ORDER BY i.\"createdAt\" DESC, i.\"_id\"",
            incident_select(r#"i."projectId" = $1"#)
        );
        let rows: Vec<IncidentRow> = decode_all(self.all(&sql, id).await?)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Writes the incident's own columns, and its monitors, labels, services, status pages,
    /// postmortem attachments and owners. A new incident takes a slug from its title, as
    /// `IncidentService` makes one, and needs a severity, as Node's does.
    pub(super) async fn upsert_incident_impl(
        &self,
        incident: IncidentRecord,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&incident.id)?;
        let project_id = id_to_write(&incident.project_id)?;
        let notified: Vec<String> = incident
            .status_pages_notified_on_creation
            .iter()
            .map(|page| page.to_lowercase())
            .collect();
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "description", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                   "incidentNumberWithPrefix", "declaredAt", "rootCause", "postmortemNote",
                   "isVisibleOnStatusPage", "isScopedToStatusPages", "statusPagesNotifiedOnCreation",
                   "isPrivate", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, COALESCE($7, (SELECT x."incidentSeverityId"
                   FROM "Incident" x WHERE x."_id" = $1)), $8, $9, COALESCE($10, $17), $11, $12,
                   $13, $14, $15, $16, 1, '{SYSTEM}', $17, $17)
               ON CONFLICT ("_id") DO UPDATE SET "title" = EXCLUDED."title",
                   "description" = EXCLUDED."description",
                   "currentIncidentStateId" = EXCLUDED."currentIncidentStateId",
                   "incidentSeverityId" = EXCLUDED."incidentSeverityId",
                   "incidentNumber" = EXCLUDED."incidentNumber",
                   "incidentNumberWithPrefix" = EXCLUDED."incidentNumberWithPrefix",
                   "declaredAt" = EXCLUDED."declaredAt", "rootCause" = EXCLUDED."rootCause",
                   "postmortemNote" = EXCLUDED."postmortemNote",
                   "isVisibleOnStatusPage" = EXCLUDED."isVisibleOnStatusPage",
                   "isScopedToStatusPages" = EXCLUDED."isScopedToStatusPages",
                   "statusPagesNotifiedOnCreation" = EXCLUDED."statusPagesNotifiedOnCreation",
                   "isPrivate" = EXCLUDED."isPrivate", "version" = "Incident"."version" + 1,
                   "updatedAt" = now()"#
                .replace("{SYSTEM}", SYSTEM_ACTOR),
        ))
        .bind(id)
        .bind(project_id)
        .bind(fit(&incident.title, 500))
        .bind(&incident.description)
        .bind(Slug::get_slug(&incident.title, Some(100)))
        .bind(id_to_write(&incident.current_incident_state_id)?)
        .bind(optional_id(incident.incident_severity_id.as_deref())?)
        .bind(i32::try_from(incident.incident_number).unwrap_or(i32::MAX))
        .bind(&incident.incident_number_with_prefix)
        .bind(incident.declared_at)
        .bind(&incident.root_cause)
        .bind(&incident.postmortem_note)
        .bind(incident.is_visible_on_status_page)
        .bind(!incident.status_page_ids.is_empty())
        .bind(json!(notified))
        .bind(incident.privacy.is_private)
        .bind(incident.created_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let attachments = ids_to_write(&incident.postmortem_attachment_ids)?;
        replace_links(
            &mut tx,
            "IncidentPostmortemAttachmentFile",
            "incidentId",
            "fileId",
            id,
            &attachments,
        )
        .await?;
        let monitors = ids_to_write(&incident.monitor_ids)?;
        replace_links(
            &mut tx,
            "IncidentMonitor",
            "incidentId",
            "monitorId",
            id,
            &monitors,
        )
        .await?;
        let labels = ids_to_write(&incident.label_ids)?;
        replace_links(
            &mut tx,
            "IncidentLabel",
            "incidentId",
            "labelId",
            id,
            &labels,
        )
        .await?;
        let services = ids_to_write(&incident.service_ids)?;
        replace_links(
            &mut tx,
            "IncidentService",
            "incidentId",
            "serviceId",
            id,
            &services,
        )
        .await?;
        let pages = ids_to_write(&incident.status_page_ids)?;
        replace_links(
            &mut tx,
            "IncidentStatusPage",
            "incidentId",
            "statusPageId",
            id,
            &pages,
        )
        .await?;
        let users = ids_to_write(&incident.privacy.owner_user_ids)?;
        replace_owners(
            &mut tx,
            "IncidentOwnerUser",
            "incidentId",
            "userId",
            project_id,
            id,
            &users,
        )
        .await?;
        let teams = ids_to_write(&incident.privacy.owner_team_ids)?;
        replace_owners(
            &mut tx,
            "IncidentOwnerTeam",
            "incidentId",
            "teamId",
            project_id,
            id,
            &teams,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    pub(super) async fn get_alert_impl(
        &self,
        alert_id: &str,
    ) -> Result<Option<AlertRecord>, DomainError> {
        let Some(id) = uuid_of(alert_id) else {
            return Ok(None);
        };
        let row = self.one(&alert_select(r#"a."_id" = $1"#), id).await?;
        row.map(|row| decode::<AlertRow>(row).map(Into::into))
            .transpose()
    }

    pub(super) async fn list_alerts_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<AlertRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            "{} ORDER BY a.\"createdAt\" DESC, a.\"_id\"",
            alert_select(r#"a."projectId" = $1"#)
        );
        let rows: Vec<AlertRow> = decode_all(self.all(&sql, id).await?)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Writes the alert's own columns, labels, services and owners. The resource it is about
    /// is read from the resources it names (`AlertHost` and the others), which this does not
    /// write: an alert names them as its monitor finds them.
    pub(super) async fn upsert_alert_impl(&self, alert: AlertRecord) -> Result<(), DomainError> {
        let id = id_to_write(&alert.id)?;
        let project_id = id_to_write(&alert.project_id)?;
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Alert" ("_id", "projectId", "title", "description",
                   "currentAlertStateId", "alertSeverityId", "alertNumber",
                   "alertNumberWithPrefix", "monitorId", "seriesFingerprint", "isPrivate",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, COALESCE($6, (SELECT x."alertSeverityId"
                   FROM "Alert" x WHERE x."_id" = $1)), $7, $8, $9, $10, $11, 1, '{SYSTEM_ACTOR}',
                   $12, $12)
               ON CONFLICT ("_id") DO UPDATE SET "title" = EXCLUDED."title",
                   "description" = EXCLUDED."description",
                   "currentAlertStateId" = EXCLUDED."currentAlertStateId",
                   "alertSeverityId" = EXCLUDED."alertSeverityId",
                   "alertNumber" = EXCLUDED."alertNumber",
                   "alertNumberWithPrefix" = EXCLUDED."alertNumberWithPrefix",
                   "monitorId" = EXCLUDED."monitorId",
                   "seriesFingerprint" = EXCLUDED."seriesFingerprint",
                   "isPrivate" = EXCLUDED."isPrivate", "version" = "Alert"."version" + 1,
                   "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&alert.title, 500))
        .bind(&alert.description)
        .bind(id_to_write(&alert.current_alert_state_id)?)
        .bind(optional_id(alert.alert_severity_id.as_deref())?)
        .bind(i32::try_from(alert.alert_number).unwrap_or(i32::MAX))
        .bind(&alert.alert_number_with_prefix)
        .bind(optional_id(alert.monitor_id.as_deref())?)
        .bind(&alert.series_fingerprint)
        .bind(alert.privacy.is_private)
        .bind(alert.created_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let labels = ids_to_write(&alert.label_ids)?;
        replace_links(&mut tx, "AlertLabel", "alertId", "labelId", id, &labels).await?;
        let services = ids_to_write(&alert.service_ids)?;
        replace_links(
            &mut tx,
            "AlertService",
            "alertId",
            "serviceId",
            id,
            &services,
        )
        .await?;
        let users = ids_to_write(&alert.privacy.owner_user_ids)?;
        replace_owners(
            &mut tx,
            "AlertOwnerUser",
            "alertId",
            "userId",
            project_id,
            id,
            &users,
        )
        .await?;
        let teams = ids_to_write(&alert.privacy.owner_team_ids)?;
        replace_owners(
            &mut tx,
            "AlertOwnerTeam",
            "alertId",
            "teamId",
            project_id,
            id,
            &teams,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    pub(super) async fn get_episode_impl(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Option<EpisodeRecord>, DomainError> {
        let Some(id) = uuid_of(episode_id) else {
            return Ok(None);
        };
        let row = self
            .one(&episode_select(kind, r#"e."_id" = $1"#), id)
            .await?;
        row.map(decode).transpose()
    }

    pub(super) async fn list_episodes_impl(
        &self,
        project_id: &str,
        kind: EpisodeKind,
    ) -> Result<Vec<EpisodeRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            "{} ORDER BY e.\"createdAt\" DESC, e.\"_id\"",
            episode_select(kind, r#"e."projectId" = $1"#)
        );
        decode_all(self.all(&sql, id).await?)
    }

    /// Writes the episode's own columns and owners. Node keeps an alert episode's flapping,
    /// how many times it was opened again and when it started flapping; an incident
    /// episode's postmortem and whether it shows on status pages. The times it was opened
    /// again are read from its state timeline, and its status pages from its incidents'.
    pub(super) async fn upsert_episode_impl(
        &self,
        episode: EpisodeRecord,
    ) -> Result<(), DomainError> {
        let t = episode_table(episode.kind);
        let id = id_to_write(&episode.id)?;
        let project_id = id_to_write(&episode.project_id)?;
        let (columns, values, updates) = match episode.kind {
            EpisodeKind::Incident => (
                r#", "postmortemNote", "isVisibleOnStatusPage""#,
                ", $16, $17",
                r#", "postmortemNote" = EXCLUDED."postmortemNote",
                   "isVisibleOnStatusPage" = EXCLUDED."isVisibleOnStatusPage""#,
            ),
            EpisodeKind::Alert => (
                r#", "isFlapping", "reopenCount", "flappingDetectedAt""#,
                ", $16, $17, CASE WHEN $16 THEN now() END",
                r#", "isFlapping" = EXCLUDED."isFlapping", "reopenCount" = EXCLUDED."reopenCount",
                   "flappingDetectedAt" = CASE WHEN EXCLUDED."isFlapping"
                       THEN COALESCE("AlertEpisode"."flappingDetectedAt", now()) END"#,
            ),
        };
        let mut tx = self.begin().await?;
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "title", "description",
                   "titleTemplate", "descriptionTemplate", "{state}", "{rule}",
                   "groupingKey", "episodeNumber", "episodeNumberWithPrefix", "createdAt",
                   "{last}", "resolvedAt", "isPrivate", "version", "createdByActorType",
                   "updatedAt"{columns})
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, 1, '{SYSTEM_ACTOR}',
                   now(){values})
               ON CONFLICT ("_id") DO UPDATE SET "title" = EXCLUDED."title",
                   "description" = EXCLUDED."description",
                   "titleTemplate" = EXCLUDED."titleTemplate",
                   "descriptionTemplate" = EXCLUDED."descriptionTemplate",
                   "{state}" = EXCLUDED."{state}", "{rule}" = EXCLUDED."{rule}",
                   "groupingKey" = EXCLUDED."groupingKey",
                   "episodeNumber" = EXCLUDED."episodeNumber",
                   "episodeNumberWithPrefix" = EXCLUDED."episodeNumberWithPrefix",
                   "{last}" = EXCLUDED."{last}", "resolvedAt" = EXCLUDED."resolvedAt",
                   "isPrivate" = EXCLUDED."isPrivate", "version" = "{table}"."version" + 1,
                   "updatedAt" = now(){updates}"#,
            table = t.table,
            state = t.state,
            rule = t.rule,
            last = t.last_added,
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(fit(&episode.title, 500))
            .bind(&episode.description)
            .bind(&episode.title_template)
            .bind(&episode.description_template)
            .bind(id_to_write(&episode.current_state_id)?)
            .bind(optional_id(episode.grouping_rule_id.as_deref())?)
            .bind(&episode.grouping_key)
            .bind(i32::try_from(episode.episode_number).unwrap_or(i32::MAX))
            .bind(&episode.episode_number_with_prefix)
            .bind(episode.created_at)
            .bind(episode.last_activity_at)
            .bind(episode.resolved_at)
            .bind(episode.privacy.is_private);
        let query = match episode.kind {
            EpisodeKind::Incident => query
                .bind(&episode.postmortem_note)
                .bind(episode.is_visible_on_status_page),
            EpisodeKind::Alert => query
                .bind(episode.is_flapping)
                .bind(i32::try_from(episode.reopen_timestamps.len()).unwrap_or(i32::MAX)),
        };
        query.execute(&mut *tx).await.map_err(failed)?;
        let users = ids_to_write(&episode.privacy.owner_user_ids)?;
        replace_owners(
            &mut tx,
            t.owner_users,
            t.member_episode,
            "userId",
            project_id,
            id,
            &users,
        )
        .await?;
        let teams = ids_to_write(&episode.privacy.owner_team_ids)?;
        replace_owners(
            &mut tx,
            t.owner_teams,
            t.member_episode,
            "teamId",
            project_id,
            id,
            &teams,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    pub(super) async fn list_memberships_for_record_impl(
        &self,
        project_id: &str,
        kind: EpisodeKind,
        record_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError> {
        let (Some(project_id), Some(record_id)) = (uuid_of(project_id), uuid_of(record_id)) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(member_select(
            kind,
            r#"m."projectId" = $1 AND m."{record}" = $2"#,
        )))
        .bind(project_id)
        .bind(record_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        decode_all(rows)
    }

    pub(super) async fn list_members_of_episode_impl(
        &self,
        kind: EpisodeKind,
        episode_id: &str,
    ) -> Result<Vec<EpisodeMemberRecord>, DomainError> {
        let Some(id) = uuid_of(episode_id) else {
            return Ok(Vec::new());
        };
        decode_all(
            self.all(&member_select(kind, r#"m."{episode}" = $1"#), id)
                .await?,
        )
    }

    /// Adds the record to the episode, once, as `IncidentEpisodeMemberService` does: the
    /// record names its episode, and the episode counts its records and keeps when the last
    /// one was added. Node's feed items about the add and its raise of the episode's
    /// severity are not written here.
    pub(super) async fn add_episode_member_impl(
        &self,
        member: EpisodeMemberRecord,
    ) -> Result<(), DomainError> {
        let t = episode_table(member.kind);
        let episode_id = id_to_write(&member.episode_id)?;
        let record_id = id_to_write(&member.record_id)?;
        let mut tx = self.begin().await?;
        let added = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{members}" ("_id", "projectId", "{episode}", "{record}", "addedAt",
                   "isFirstMembership", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, $2, $3, $4, $5, NOT EXISTS (SELECT 1 FROM "{members}" f
                   WHERE f."{record}" = $4 AND f."deletedAt" IS NULL), 1, '{SYSTEM_ACTOR}', $5, $5
               WHERE NOT EXISTS (SELECT 1 FROM "{members}" m WHERE m."{episode}" = $3
                   AND m."{record}" = $4 AND m."deletedAt" IS NULL)"#,
            members = t.members,
            episode = t.member_episode,
            record = t.member_record,
        )))
        .bind(id_to_write(&member.id)?)
        .bind(id_to_write(&member.project_id)?)
        .bind(episode_id)
        .bind(record_id)
        .bind(member.added_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        if added.rows_affected() > 0 {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{records}" SET "{record_episode}" = $1, "updatedAt" = now(),
                       "version" = "version" + 1 WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
                records = t.record_table,
                record_episode = t.record_episode,
            )))
            .bind(episode_id)
            .bind(record_id)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{table}" SET "{count}" = (SELECT COUNT(*) FROM "{members}" m
                       WHERE m."{episode}" = $1 AND m."deletedAt" IS NULL),
                       "{last}" = GREATEST(COALESCE("{last}", $2), $2), "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1"#,
                table = t.table,
                count = t.count,
                members = t.members,
                episode = t.member_episode,
                last = t.last_added,
            )))
            .bind(episode_id)
            .bind(member.added_at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)
    }

    pub(super) async fn get_file_impl(
        &self,
        file_id: &str,
    ) -> Result<Option<FileRecord>, DomainError> {
        let Some(id) = uuid_of(file_id) else {
            return Ok(None);
        };
        type FileQueryRow = (Uuid, Option<Uuid>, String, String, Vec<u8>);
        let row: Option<FileQueryRow> = sqlx::query_as(
            r#"SELECT "_id", "projectId", "name", "fileType", "file" FROM "File"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(
            row.map(|(id, project_id, name, file_type, bytes)| FileRecord {
                id: id.to_string(),
                project_id: project_id.map(|p| p.to_string()).unwrap_or_default(),
                name,
                file_type,
                bytes,
            }),
        )
    }

    pub(super) async fn upsert_file_impl(&self, file: FileRecord) -> Result<(), DomainError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "File" ("_id", "projectId", "name", "fileType", "file", "slug",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "projectId" = EXCLUDED."projectId",
                   "name" = EXCLUDED."name", "fileType" = EXCLUDED."fileType",
                   "file" = EXCLUDED."file", "version" = "File"."version" + 1,
                   "updatedAt" = now()"#
        )))
        .bind(id_to_write(&file.id)?)
        .bind(optional_id(Some(&file.project_id))?)
        .bind(fit(&file.name, 100))
        .bind(fit(&file.file_type, 100))
        .bind(&file.bytes)
        .bind(Slug::get_slug(&file.name, Some(100)))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn get_note_impl(
        &self,
        kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<NoteRecord>, DomainError> {
        let Some(id) = uuid_of(note_id) else {
            return Ok(None);
        };
        let t = note_table(kind);
        let (pending, published) = if t.is_public {
            (r#"n."pendingNote""#, r#"n."isPublished""#)
        } else {
            ("NULL::text", "true")
        };
        let sql = format!(
            r#"SELECT jsonb_build_object('id', n."_id", 'projectId', n."projectId",
                   'parentId', n."{parent}", 'note', n."note", 'pendingNote', {pending},
                   'attachmentIds', {files}, 'isPublished', {published},
                   'createdByUserId', n."createdByUserId")
               FROM "{table}" n WHERE n."_id" = $1 AND n."deletedAt" IS NULL"#,
            parent = t.parent,
            files = links(t.files, t.file_note, "fileId", "n"),
            table = t.table,
        );
        let Some(row) = self.one(&sql, id).await? else {
            return Ok(None);
        };
        let row: NoteRow = decode(row)?;
        Ok(Some(NoteRecord {
            id: row.id,
            project_id: row.project_id,
            kind,
            parent_id: row.parent_id,
            note: row.note,
            pending_edit_note: row.pending_note,
            attachment_ids: row.attachment_ids,
            is_published: row.is_published,
            created_by_user_id: row.created_by_user_id,
        }))
    }

    /// Writes the note and its files. A public note published here for the first time is
    /// posted now (`postedAt`), as Node posts a note its last approval publishes.
    pub(super) async fn upsert_note_impl(&self, note: NoteRecord) -> Result<(), DomainError> {
        let t = note_table(note.kind);
        let id = id_to_write(&note.id)?;
        let (columns, values, updates) = if t.is_public {
            (
                r#", "pendingNote", "isPublished", "postedAt""#,
                ", $7, $8, CASE WHEN $8 THEN now() END",
                format!(
                    r#", "pendingNote" = EXCLUDED."pendingNote", "isPublished" = EXCLUDED."isPublished",
                       "postedAt" = CASE WHEN EXCLUDED."isPublished" AND NOT "{table}"."isPublished"
                           THEN now() ELSE "{table}"."postedAt" END"#,
                    table = t.table
                ),
            )
        } else {
            (r#", "postedAt""#, ", now()", String::new())
        };
        let mut tx = self.begin().await?;
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "{parent}", "note", "createdByUserId",
                   "version", "createdByActorType", "createdAt", "updatedAt"{columns})
               VALUES ($1, $2, $3, $4, $5, 1, $6, now(), now(){values})
               ON CONFLICT ("_id") DO UPDATE SET "note" = EXCLUDED."note",
                   "version" = "{table}"."version" + 1, "updatedAt" = now(){updates}"#,
            table = t.table,
            parent = t.parent,
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(id_to_write(&note.project_id)?)
            .bind(id_to_write(&note.parent_id)?)
            .bind(&note.note)
            .bind(optional_id(note.created_by_user_id.as_deref())?)
            .bind(actor_of(note.created_by_user_id.as_deref()));
        let query = if t.is_public {
            query.bind(&note.pending_edit_note).bind(note.is_published)
        } else {
            query
        };
        query.execute(&mut *tx).await.map_err(failed)?;
        let files = ids_to_write(&note.attachment_ids)?;
        replace_links(&mut tx, t.files, t.file_note, "fileId", id, &files).await?;
        tx.commit().await.map_err(failed)
    }

    /// The project's approval steps for the note's kind (`PublicNoteApprovalStep`, with its
    /// users and teams), in their order: approval is on while there is a step.
    pub(super) async fn get_approval_policy_impl(
        &self,
        project_id: &str,
        note_kind: NoteKind,
    ) -> Result<Option<PublicNoteApprovalPolicy>, DomainError> {
        let (Some(id), Some(event_type)) = (uuid_of(project_id), note_table(note_kind).event_type)
        else {
            return Ok(None);
        };
        let steps: Vec<ApprovalStepRow> = decode_all(
            sqlx::query_scalar::<_, Value>(APPROVAL_STEPS)
                .bind(id)
                .bind(event_type)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?,
        )?;
        if steps.is_empty() {
            return Ok(None);
        }
        Ok(Some(PublicNoteApprovalPolicy {
            project_id: id.to_string(),
            is_enabled: true,
            steps: steps
                .into_iter()
                .map(|step| PublicNoteApprovalPolicyStep {
                    id: Some(step.id),
                    order: step.order,
                    name: step.name.unwrap_or_default(),
                    approver_user_ids: step.user_ids,
                    approver_team_ids: step.team_ids,
                })
                .collect(),
        }))
    }

    /// Replaces the project's approval steps for the note's kind. Node has no switch apart
    /// from the steps: a policy that is not enabled is kept as no steps.
    pub(super) async fn upsert_approval_policy_impl(
        &self,
        note_kind: NoteKind,
        policy: PublicNoteApprovalPolicy,
    ) -> Result<(), DomainError> {
        let event_type = note_table(note_kind)
            .event_type
            .ok_or_else(|| DomainError::BadData("Only public notes are approved.".to_string()))?;
        let project_id = id_to_write(&policy.project_id)?;
        let mut tx = self.begin().await?;
        sqlx::query(
            r#"DELETE FROM "PublicNoteApprovalStep" WHERE "projectId" = $1 AND "eventType" = $2"#,
        )
        .bind(project_id)
        .bind(event_type)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let steps = if policy.is_enabled {
            policy.steps
        } else {
            Vec::new()
        };
        for step in steps {
            let step_id = Uuid::new_v4();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "PublicNoteApprovalStep" ("_id", "projectId", "eventType", "name",
                       "order", "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, 1, '{SYSTEM_ACTOR}', now(), now())"#
            )))
            .bind(step_id)
            .bind(project_id)
            .bind(event_type)
            .bind(Some(step.name.as_str()).filter(|name| !name.is_empty()))
            .bind(i32::try_from(step.order).unwrap_or(i32::MAX))
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
            let users = ids_to_write(&step.approver_user_ids)?;
            replace_links(
                &mut tx,
                "PublicNoteApprovalStepUser",
                "publicNoteApprovalStepId",
                "userId",
                step_id,
                &users,
            )
            .await?;
            let teams = ids_to_write(&step.approver_team_ids)?;
            replace_links(
                &mut tx,
                "PublicNoteApprovalStepTeam",
                "publicNoteApprovalStepId",
                "teamId",
                step_id,
                &teams,
            )
            .await?;
        }
        tx.commit().await.map_err(failed)
    }

    /// A public note's approval, from its columns (`approvalStatus`, `approval`): the round it
    /// is in, its approvals and its rejection, each at the place of its step now.
    pub(super) async fn get_approval_request_impl(
        &self,
        note_kind: NoteKind,
        note_id: &str,
    ) -> Result<Option<PublicNoteApprovalRequestRecord>, DomainError> {
        let t = note_table(note_kind);
        let (Some(id), Some(event_type)) = (uuid_of(note_id), t.event_type) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT jsonb_build_object('id', n."_id", 'projectId', n."projectId",
                   'approvalStatus', n."approvalStatus", 'approval', n."approval")
               FROM "{table}" n WHERE n."_id" = $1 AND n."deletedAt" IS NULL
                   AND n."approvalStatus" IS NOT NULL"#,
            table = t.table
        );
        let Some(row) = self.one(&sql, id).await? else {
            return Ok(None);
        };
        let row: NoteApprovalRow = decode(row)?;
        let project_id = id_to_write(&row.project_id)?;
        let steps: Vec<ApprovalStepRow> = decode_all(
            sqlx::query_scalar::<_, Value>(APPROVAL_STEPS)
                .bind(project_id)
                .bind(event_type)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?,
        )?;
        let round: ApprovalRound = row
            .approval
            .clone()
            .map(decode)
            .transpose()?
            .unwrap_or_default();
        Ok(Some(request_of(row, note_kind, &steps, round)))
    }

    /// Writes a public note's approval as Node keeps it: its status, and the round it is in
    /// (`PublicNoteApprovalRound`) - who sent it, whether it is an edit, and the approvals and
    /// rejection since it was last sent. A round sent again starts with none, and at a time of
    /// its own (`startRound`), which is what tells a round apart: whom it asked, and what its
    /// chat messages asked about, are kept by that time.
    pub(super) async fn upsert_approval_request_impl(
        &self,
        req: PublicNoteApprovalRequestRecord,
    ) -> Result<(), DomainError> {
        let t = note_table(req.note_kind);
        let event_type = t
            .event_type
            .ok_or_else(|| DomainError::BadData("Only public notes are approved.".to_string()))?;
        let note_id = id_to_write(&req.note_id)?;
        let project_id = id_to_write(&req.project_id)?;
        let steps: Vec<ApprovalStepRow> = decode_all(
            sqlx::query_scalar::<_, Value>(APPROVAL_STEPS)
                .bind(project_id)
                .bind(event_type)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?,
        )?;
        let round = round_of(&req, &steps);
        let status = match req.status {
            PublicNoteApprovalStatus::PendingApproval => "WaitingForApproval",
            PublicNoteApprovalStatus::Approved => "Approved",
            PublicNoteApprovalStatus::Rejected => "Rejected",
        };
        let done = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "approvalStatus" = $2,
                   "approval" = jsonb_set($3::jsonb, '{{submittedAt}}', COALESCE(
                       CASE WHEN "approval"->>'submittedByUserId' IS NOT DISTINCT FROM $4
                               AND NOT ("approvalStatus" IS NOT DISTINCT FROM 'Rejected'
                                   AND $2 = 'WaitingForApproval')
                           THEN "approval"->'submittedAt' END, to_jsonb(now()))),
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            table = t.table
        )))
        .bind(note_id)
        .bind(status)
        .bind(round)
        .bind(req.submitted_by_user_id.as_deref().map(str::to_lowercase))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        if done.rows_affected() == 0 {
            return Err(DomainError::NotFound("Public note not found.".to_string()));
        }
        Ok(())
    }

    pub(super) async fn append_feed_items_impl(
        &self,
        items: Vec<FeedItemRecord>,
    ) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        for item in items {
            let feed = feed_table(&item.record_kind).ok_or_else(|| {
                DomainError::BadData(format!("{} has no feed.", item.record_kind))
            })?;
            let event_type = if item.event_type == STATE_CHANGED {
                feed.state_changed.to_string()
            } else {
                item.event_type.clone()
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("_id", "projectId", "{record}", "feedInfoInMarkdown",
                       "{event}", "displayColor", "userId", "postedAt", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, $9, $8, $8)"#,
                table = feed.table,
                record = feed.record,
                event = feed.event_type,
            )))
            .bind(id_to_write(&item.id)?)
            .bind(id_to_write(&item.project_id)?)
            .bind(id_to_write(&item.record_id)?)
            .bind(&item.feed_info_in_markdown)
            .bind(fit(&event_type, 100))
            .bind(FEED_COLOR)
            .bind(optional_id(item.user_id.as_deref())?)
            .bind(item.created_at)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)
    }

    pub(super) async fn list_feed_items_impl(
        &self,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Vec<FeedItemRecord>, DomainError> {
        let (Some(feed), Some(id)) = (feed_table(record_kind), uuid_of(record_id)) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            r#"SELECT jsonb_build_object('id', f."_id", 'projectId', f."projectId",
                   'recordId', f."{record}", 'feedInfoInMarkdown', f."feedInfoInMarkdown",
                   'userId', f."userId", 'eventType', f."{event}",
                   'createdAt', COALESCE(f."postedAt", f."createdAt"))
               FROM "{table}" f WHERE f."{record}" = $1 AND f."deletedAt" IS NULL
               ORDER BY f."createdAt", f.xmin::text::bigint, f."_id""#,
            record = feed.record,
            event = feed.event_type,
            table = feed.table,
        );
        let rows: Vec<FeedRow> = decode_all(self.all(&sql, id).await?)?;
        Ok(rows
            .into_iter()
            .map(|row| FeedItemRecord {
                id: row.id,
                project_id: row.project_id,
                record_kind: record_kind.to_string(),
                record_id: row.record_id,
                feed_info_in_markdown: row.feed_info_in_markdown,
                user_id: row.user_id,
                event_type: if row.event_type == feed.state_changed {
                    STATE_CHANGED.to_string()
                } else {
                    row.event_type
                },
                created_at: row.created_at,
            })
            .collect())
    }

    pub(super) async fn list_action_items_impl(
        &self,
        incident_id: &str,
    ) -> Result<Vec<PostmortemActionItemRecord>, DomainError> {
        let Some(id) = uuid_of(incident_id) else {
            return Ok(Vec::new());
        };
        let sql = format!("{ACTION_ITEMS} WHERE a.\"incidentId\" = $1 AND a.\"deletedAt\" IS NULL ORDER BY a.\"_id\"");
        let rows: Vec<ActionItemRow> = decode_all(self.all(&sql, id).await?)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    pub(super) async fn get_action_item_impl(
        &self,
        action_item_id: &str,
    ) -> Result<Option<PostmortemActionItemRecord>, DomainError> {
        let Some(id) = uuid_of(action_item_id) else {
            return Ok(None);
        };
        let sql = format!("{ACTION_ITEMS} WHERE a.\"_id\" = $1 AND a.\"deletedAt\" IS NULL");
        let row = self.one(&sql, id).await?;
        row.map(|row| decode::<ActionItemRow>(row).map(Into::into))
            .transpose()
    }

    /// Writes the action item: done is `Done` and closed now, open is `Open`
    /// (`PostmortemActionItemStatus`).
    pub(super) async fn upsert_action_item_impl(
        &self,
        item: PostmortemActionItemRecord,
    ) -> Result<(), DomainError> {
        let status = if item.is_completed { "Done" } else { "Open" };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "IncidentPostmortemActionItem" ("_id", "projectId", "incidentId",
                   "title", "dueDate", "status", "closedAt", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, CASE WHEN $6 = 'Done' THEN now() END, 1,
                   '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "title" = EXCLUDED."title",
                   "dueDate" = EXCLUDED."dueDate", "status" = EXCLUDED."status",
                   "closedAt" = CASE WHEN EXCLUDED."status" = 'Done'
                       THEN COALESCE("IncidentPostmortemActionItem"."closedAt", now()) END,
                   "version" = "IncidentPostmortemActionItem"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id_to_write(&item.id)?)
        .bind(id_to_write(&item.project_id)?)
        .bind(id_to_write(&item.incident_id)?)
        .bind(fit(&item.title, 500))
        .bind(due_date_of(item.due_date.as_deref())?)
        .bind(status)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn get_video_call_impl(
        &self,
        call_id: &str,
    ) -> Result<Option<IncidentVideoCallRecord>, DomainError> {
        let Some(id) = uuid_of(call_id) else {
            return Ok(None);
        };
        let row = self
            .one(
                r#"SELECT jsonb_build_object('id', c."_id", 'projectId', c."projectId",
                       'incidentId', c."incidentId", 'provider', c."provider", 'title', c."title",
                       'transcript', c."transcript", 'transcriptSource', c."transcriptSource",
                       'callSummaryStatus', c."callSummaryStatus", 'callSummary', c."callSummary",
                       'rootCauseSuggestionStatus', c."rootCauseSuggestionStatus",
                       'rootCauseSuggestionReviewedAt', c."rootCauseSuggestionReviewedAt",
                       'rootCauseSuggestionReviewedByUserId', c."rootCauseSuggestionReviewedByUserId",
                       'callSummaryPosts', c."callSummaryPosts")
                   FROM "IncidentVideoCall" c WHERE c."_id" = $1 AND c."deletedAt" IS NULL"#,
                id,
            )
            .await?;
        row.map(|row| decode::<VideoCallRow>(row).map(Into::into))
            .transpose()
    }

    /// Writes the call as Node keeps it: its summary as a `CallSummary`, the channels it was
    /// posted in as `callSummaryPosts`. A call this crate starts has no meeting link yet
    /// (`joinUrl`): it is written empty.
    pub(super) async fn upsert_video_call_impl(
        &self,
        call: IncidentVideoCallRecord,
    ) -> Result<(), DomainError> {
        let now = Utc::now();
        let id = id_to_write(&call.id)?;
        let mut tx = self.begin().await?;
        let stored: Option<Value> = sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "callSummaryPosts" FROM "IncidentVideoCall" WHERE "_id" = $1 FOR UPDATE"#,
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?
        .flatten();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "IncidentVideoCall" ("_id", "projectId", "incidentId", "provider",
                   "title", "joinUrl", "transcript", "transcriptSource", "transcriptAddedAt",
                   "callSummaryStatus", "callSummary", "callSummaryUpdatedAt",
                   "rootCauseSuggestionStatus", "rootCauseSuggestionReviewedAt",
                   "rootCauseSuggestionReviewedByUserId", "callSummaryPosts", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, '', $6, $7, CASE WHEN $6 IS NOT NULL THEN now() END,
                   $8, $9, CASE WHEN $9 IS NOT NULL THEN now() END, $10, $11, $12, $13, 1,
                   '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "provider" = EXCLUDED."provider",
                   "title" = EXCLUDED."title", "transcript" = EXCLUDED."transcript",
                   "transcriptSource" = EXCLUDED."transcriptSource",
                   "transcriptAddedAt" = CASE WHEN EXCLUDED."transcript" IS NULL THEN NULL
                       WHEN "IncidentVideoCall"."transcript" IS NOT DISTINCT FROM EXCLUDED."transcript"
                       THEN "IncidentVideoCall"."transcriptAddedAt" ELSE now() END,
                   "callSummaryStatus" = EXCLUDED."callSummaryStatus",
                   "callSummary" = EXCLUDED."callSummary",
                   "callSummaryUpdatedAt" = EXCLUDED."callSummaryUpdatedAt",
                   "rootCauseSuggestionStatus" = EXCLUDED."rootCauseSuggestionStatus",
                   "rootCauseSuggestionReviewedAt" = EXCLUDED."rootCauseSuggestionReviewedAt",
                   "rootCauseSuggestionReviewedByUserId" = EXCLUDED."rootCauseSuggestionReviewedByUserId",
                   "callSummaryPosts" = EXCLUDED."callSummaryPosts",
                   "version" = "IncidentVideoCall"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(id_to_write(&call.project_id)?)
        .bind(id_to_write(&call.incident_id)?)
        .bind(fit(&call.provider, 100))
        .bind(fit(&call.title, 500))
        .bind(&call.transcript)
        .bind(&call.transcript_source)
        .bind(call_summary_status_text(call.call_summary_status))
        .bind(call_summary_json(&call, now))
        .bind(call.root_cause_suggestion_status.map(root_cause_status_text))
        .bind(call.root_cause_suggestion_reviewed_at)
        .bind(optional_id(call.root_cause_suggestion_reviewed_by_user_id.as_deref())?)
        .bind(call_summary_posts_json(&call, stored.as_ref()))
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    /// A suggestion goes with the transcript it was read in.
    pub(super) async fn review_suggested_root_cause_impl(
        &self,
        call_id: &str,
        decision: RootCauseSuggestionStatus,
        reviewed: Option<(DateTime<Utc>, Option<String>)>,
    ) -> Result<bool, DomainError> {
        let (at, by) = reviewed.unzip();
        let written = sqlx::query(
            r#"UPDATE "IncidentVideoCall"
               SET "rootCauseSuggestionStatus" = $2, "rootCauseSuggestionReviewedAt" = $3,
                   "rootCauseSuggestionReviewedByUserId" = $4,
                   "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                   AND "rootCauseSuggestionStatus" IS NOT NULL"#,
        )
        .bind(id_to_write(call_id)?)
        .bind(root_cause_status_text(decision))
        .bind(at)
        .bind(optional_id(by.flatten().as_deref())?)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(written.rows_affected() > 0)
    }
}

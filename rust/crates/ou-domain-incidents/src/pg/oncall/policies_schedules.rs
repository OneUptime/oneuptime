//! Policies, escalation rules, schedules, overrides, teams, on-call rules, and holiday calendars.

use super::rows::*;
use super::*;
use crate::policy_runs::shift_materializer::attached_policies_of;

impl PgOnCallStore {
    /// Writes a schedule's layers and their people as `layers` holds them: layers and people
    /// no longer there are deleted, as Node deletes them.
    pub(super) async fn write_layers(
        tx: &mut Transaction<'static, Postgres>,
        project_id: Uuid,
        schedule_id: Uuid,
        timezone: Option<&str>,
        layers: &[StoredScheduleLayer],
        hold: bool,
    ) -> Result<(), DomainError> {
        let layer_ids: Vec<Uuid> = layers
            .iter()
            .map(|layer| id_to_write(&layer.id))
            .collect::<Result<_, _>>()?;
        sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyScheduleLayerUser" WHERE "onCallDutyPolicyScheduleId" = $1
               AND NOT ("onCallDutyPolicyScheduleLayerId" = ANY($2))"#,
        )
        .bind(schedule_id)
        .bind(&layer_ids)
        .execute(&mut **tx)
        .await
        .map_err(failed)?;
        sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyScheduleLayer" WHERE "onCallDutyPolicyScheduleId" = $1
               AND NOT ("_id" = ANY($2))"#,
        )
        .bind(schedule_id)
        .bind(&layer_ids)
        .execute(&mut **tx)
        .await
        .map_err(failed)?;
        for (layer, layer_id) in layers.iter().zip(&layer_ids) {
            let tz = parse_tz(layer.config.timezone.as_deref().or(timezone));
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId",
                       "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime",
                       "rotation", "restrictionTimes", "holidayCalendarId", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                       "order" = EXCLUDED."order", "startsAt" = EXCLUDED."startsAt",
                       "handOffTime" = EXCLUDED."handOffTime", "rotation" = EXCLUDED."rotation",
                       "restrictionTimes" = EXCLUDED."restrictionTimes",
                       "holidayCalendarId" = EXCLUDED."holidayCalendarId",
                       "version" = "OnCallDutyPolicyScheduleLayer"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(layer_id)
            .bind(project_id)
            .bind(schedule_id)
            .bind(fit(&layer.name, 100))
            .bind(layer.order)
            .bind(layer.config.start_date_time_of_layer)
            .bind(layer.config.hand_off_time)
            .bind(rotation_json(layer.config.rotation))
            .bind(restriction_json(&layer.config.restriction_times, tz))
            .bind(optional_id(layer.holiday_calendar_id.as_deref())?)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
            let user_ids: Vec<Uuid> = layer
                .layer_users
                .iter()
                .map(|user| id_to_write(&user.id))
                .collect::<Result<_, _>>()?;
            sqlx::query(
                r#"DELETE FROM "OnCallDutyPolicyScheduleLayerUser"
                   WHERE "onCallDutyPolicyScheduleLayerId" = $1 AND NOT ("_id" = ANY($2))"#,
            )
            .bind(layer_id)
            .bind(&user_ids)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
            for (user, row_id) in layer.layer_users.iter().zip(&user_ids) {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId",
                           "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "userId",
                           "order", "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "userId" = EXCLUDED."userId",
                           "order" = EXCLUDED."order",
                           "onCallDutyPolicyScheduleLayerId" = EXCLUDED."onCallDutyPolicyScheduleLayerId",
                           "version" = "OnCallDutyPolicyScheduleLayerUser"."version" + 1,
                           "updatedAt" = now()"#
                )))
                .bind(row_id)
                .bind(project_id)
                .bind(schedule_id)
                .bind(layer_id)
                .bind(id_to_write(&user.user_id)?)
                .bind(user.order)
                .execute(&mut **tx)
                .await
                .map_err(failed)?;
            }
        }
        // `ScheduleLayerChanges.hold`: Node's workers tell who is on call once the change
        // is quiet (`OnCallDutySchedule:TellLayerChanges`). A save of the Layers page holds
        // nothing: it is told at once (`ScheduleLayersSave`).
        if !hold {
            return Ok(());
        }
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule" SET "shiftConfigVersion" = "shiftConfigVersion" + 1,
                   "rosterRefreshDueAt" = now() + make_interval(secs => $2), "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(schedule_id)
        .bind(LAYER_CHANGE_QUIET_SECONDS as f64)
        .execute(&mut **tx)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// Replaces the people of a rule, or the schedules it pages one way, with `ids`.
    pub(super) async fn replace_rule_links(
        tx: &mut Transaction<'static, Postgres>,
        rule: &EscalationRuleRecord,
        table: &str,
        column: &str,
        next_in_rotation: Option<bool>,
        ids: &[Uuid],
    ) -> Result<(), DomainError> {
        let rule_id = id_to_write(&rule.id)?;
        let way = match next_in_rotation {
            Some(next) => format!(r#" AND "pageNextInRotation" = {next}"#),
            None => String::new(),
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DELETE FROM "{table}" WHERE "onCallDutyPolicyEscalationRuleId" = $1
               AND NOT ("{column}" = ANY($2)){way}"#
        )))
        .bind(rule_id)
        .bind(ids)
        .execute(&mut **tx)
        .await
        .map_err(failed)?;
        let (way_column, way_value) = match next_in_rotation {
            Some(next) => (r#", "pageNextInRotation""#.to_string(), format!(", {next}")),
            None => (String::new(), String::new()),
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "onCallDutyPolicyId",
                   "onCallDutyPolicyEscalationRuleId", "{column}", "version", "createdByActorType",
                   "createdAt", "updatedAt"{way_column})
               SELECT gen_random_uuid(), $3, $4, $1, x.id, 1, '{SYSTEM_ACTOR}', {IN_ORDER}, {IN_ORDER}{way_value}
               FROM unnest($2::uuid[]) WITH ORDINALITY AS x(id, n)
               WHERE NOT EXISTS (SELECT 1 FROM "{table}" o WHERE o."onCallDutyPolicyEscalationRuleId" = $1
                   AND o."{column}" = x.id AND o."deletedAt" IS NULL{way})"#
        )))
        .bind(rule_id)
        .bind(ids)
        .bind(id_to_write(&rule.project_id)?)
        .bind(id_to_write(&rule.on_call_duty_policy_id)?)
        .execute(&mut **tx)
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn get_policy_impl(
        &self,
        policy_id: &str,
    ) -> Result<Option<OnCallPolicyRecord>, DomainError> {
        let Some(id) = uuid_of(policy_id) else {
            return Ok(None);
        };
        Ok(self
            .policies(r#"p."_id" = $1"#, id)
            .await?
            .into_iter()
            .next())
    }

    pub(super) async fn list_policies_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.policies(r#"p."projectId" = $1"#, id).await
    }

    pub(super) async fn list_policies_in_service_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.policies(r#"p."projectId" = $1 AND NOT p."isArchived""#, id)
            .await
    }

    /// The policies that page each of `schedule_ids`, by name, as the calendar feeds read them.
    pub(super) async fn policies_paging_schedules_impl(
        &self,
        schedule_ids: &[String],
    ) -> Result<HashMap<String, Vec<PagingPolicy>>, DomainError> {
        let ids: Vec<Uuid> = schedule_ids.iter().filter_map(|id| uuid_of(id)).collect();
        let attached = attached_policies_of(&self.pool, &ids).await?;
        Ok(attached
            .into_iter()
            .map(|(schedule, rules)| {
                let mut policies: Vec<PagingPolicy> = rules
                    .into_iter()
                    .map(|rule| PagingPolicy {
                        id: rule.policy_id.to_string(),
                        name: rule.policy_name,
                    })
                    .collect();
                policies.dedup();
                (schedule.to_string(), policies)
            })
            .collect())
    }

    /// Writes the policy's name, its repeats and its owner teams. Node keeps no working
    /// hours on a policy (an on-call rule pages during them): a policy is read with none.
    pub(super) async fn upsert_policy_impl(
        &self,
        policy: OnCallPolicyRecord,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&policy.id)?;
        let project_id = id_to_write(&policy.project_id)?;
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug",
                   "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "repeatPolicyIfNoOneAcknowledges" = EXCLUDED."repeatPolicyIfNoOneAcknowledges",
                   "repeatPolicyIfNoOneAcknowledgesNoOfTimes" = EXCLUDED."repeatPolicyIfNoOneAcknowledgesNoOfTimes",
                   "version" = "OnCallDutyPolicy"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&policy.name, 100))
        .bind(Slug::get_slug(&policy.name, Some(100)))
        .bind(policy.repeat_policy_if_no_one_acknowledges)
        .bind(i32::try_from(policy.repeat_policy_if_no_one_acknowledges_no_of_times).unwrap_or(i32::MAX))
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let teams = ids_to_write(&policy.owner_team_ids)?;
        replace_owner_teams(
            &mut tx,
            "OnCallDutyPolicyOwnerTeam",
            "onCallDutyPolicyId",
            project_id,
            id,
            &teams,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    pub(super) async fn list_escalation_rules_impl(
        &self,
        policy_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError> {
        let Some(id) = uuid_of(policy_id) else {
            return Ok(Vec::new());
        };
        let rows = self
            .all(
                r#"SELECT jsonb_build_object('id', r."_id", 'projectId', r."projectId",
                       'onCallDutyPolicyId', r."onCallDutyPolicyId", 'name', r."name",
                       'order', r."order", 'escalateAfterInMinutes', COALESCE(r."escalateAfterInMinutes", 0),
                       'userIds', COALESCE((SELECT jsonb_agg(u."userId" ORDER BY u."createdAt", u."_id")
                           FROM "OnCallDutyPolicyEscalationRuleUser" u
                           WHERE u."onCallDutyPolicyEscalationRuleId" = r."_id" AND u."deletedAt" IS NULL
                           AND u."userId" IS NOT NULL), '[]'::jsonb),
                       'teamIds', COALESCE((SELECT jsonb_agg(t."teamId" ORDER BY t."createdAt", t."_id")
                           FROM "OnCallDutyPolicyEscalationRuleTeam" t
                           WHERE t."onCallDutyPolicyEscalationRuleId" = r."_id" AND t."deletedAt" IS NULL
                           AND t."teamId" IS NOT NULL), '[]'::jsonb),
                       'scheduleIds', COALESCE((SELECT jsonb_agg(s."onCallDutyPolicyScheduleId" ORDER BY s."createdAt", s."_id")
                           FROM "OnCallDutyPolicyEscalationRuleSchedule" s
                           WHERE s."onCallDutyPolicyEscalationRuleId" = r."_id" AND s."deletedAt" IS NULL
                           AND NOT s."pageNextInRotation" AND s."onCallDutyPolicyScheduleId" IS NOT NULL), '[]'::jsonb),
                       'nextInRotationScheduleIds', COALESCE((SELECT jsonb_agg(s."onCallDutyPolicyScheduleId" ORDER BY s."createdAt", s."_id")
                           FROM "OnCallDutyPolicyEscalationRuleSchedule" s
                           WHERE s."onCallDutyPolicyEscalationRuleId" = r."_id" AND s."deletedAt" IS NULL
                           AND s."pageNextInRotation" AND s."onCallDutyPolicyScheduleId" IS NOT NULL), '[]'::jsonb))
                   FROM "OnCallDutyPolicyEscalationRule" r
                   WHERE r."onCallDutyPolicyId" = $1 AND r."deletedAt" IS NULL
                   ORDER BY r."order", r."_id""#,
                id,
            )
            .await?;
        let has_levels = !rows.is_empty();
        let levels = decode_readable(rows, "level of an on-call policy");
        if has_levels && levels.is_empty() {
            // The policy must not look like one without levels.
            return Err(DomainError::Internal(ROW_UNREADABLE_MESSAGE.to_string()));
        }
        Ok(levels)
    }

    pub(super) async fn upsert_escalation_rule_impl(
        &self,
        rule: EscalationRuleRecord,
    ) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId",
                   "name", "order", "escalateAfterInMinutes", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name", "order" = EXCLUDED."order",
                   "escalateAfterInMinutes" = EXCLUDED."escalateAfterInMinutes",
                   "version" = "OnCallDutyPolicyEscalationRule"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id_to_write(&rule.id)?)
        .bind(id_to_write(&rule.project_id)?)
        .bind(id_to_write(&rule.on_call_duty_policy_id)?)
        .bind(fit(&rule.name, 100))
        .bind(rule.order)
        .bind(i32::try_from(rule.escalate_after_in_minutes).unwrap_or(i32::MAX))
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let users = ids_to_write(&rule.user_ids)?;
        Self::replace_rule_links(
            &mut tx,
            &rule,
            "OnCallDutyPolicyEscalationRuleUser",
            "userId",
            None,
            &users,
        )
        .await?;
        let teams = ids_to_write(&rule.team_ids)?;
        Self::replace_rule_links(
            &mut tx,
            &rule,
            "OnCallDutyPolicyEscalationRuleTeam",
            "teamId",
            None,
            &teams,
        )
        .await?;
        let schedules = ids_to_write(&rule.schedule_ids)?;
        Self::replace_rule_links(
            &mut tx,
            &rule,
            "OnCallDutyPolicyEscalationRuleSchedule",
            "onCallDutyPolicyScheduleId",
            Some(false),
            &schedules,
        )
        .await?;
        let next = ids_to_write(&rule.next_in_rotation_schedule_ids)?;
        Self::replace_rule_links(
            &mut tx,
            &rule,
            "OnCallDutyPolicyEscalationRuleSchedule",
            "onCallDutyPolicyScheduleId",
            Some(true),
            &next,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    /// Deletes the rule and whom it pages, as Node deletes them.
    pub(super) async fn delete_escalation_rule_impl(
        &self,
        policy_id: &str,
        rule_id: &str,
    ) -> Result<bool, DomainError> {
        let (Some(policy_id), Some(rule_id)) = (uuid_of(policy_id), uuid_of(rule_id)) else {
            return Ok(false);
        };
        let mut tx = self.begin().await?;
        for table in [
            "OnCallDutyPolicyEscalationRuleUser",
            "OnCallDutyPolicyEscalationRuleTeam",
            "OnCallDutyPolicyEscalationRuleSchedule",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"DELETE FROM "{table}" WHERE "onCallDutyPolicyEscalationRuleId" = $1
                   AND "onCallDutyPolicyId" = $2"#
            )))
            .bind(rule_id)
            .bind(policy_id)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        let done = sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyEscalationRule" WHERE "_id" = $1 AND "onCallDutyPolicyId" = $2"#,
        )
        .bind(rule_id)
        .bind(policy_id)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    pub(super) async fn get_schedule_impl(
        &self,
        schedule_id: &str,
    ) -> Result<Option<OnCallScheduleRecord>, DomainError> {
        let Some(id) = uuid_of(schedule_id) else {
            return Ok(None);
        };
        Ok(self
            .schedules(r#"s."_id" = $1"#, id)
            .await?
            .into_iter()
            .next())
    }

    pub(super) async fn list_schedules_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.schedules(r#"s."projectId" = $1"#, id).await
    }

    pub(super) async fn upsert_schedule_impl(
        &self,
        schedule: OnCallScheduleRecord,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&schedule.id)?;
        let project_id = id_to_write(&schedule.project_id)?;
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone",
                   "coversOnlyActiveHours", "rosterOffHoursUntil", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "timezone" = EXCLUDED."timezone",
                   "coversOnlyActiveHours" = EXCLUDED."coversOnlyActiveHours",
                   "rosterOffHoursUntil" = EXCLUDED."rosterOffHoursUntil",
                   "version" = "OnCallDutyPolicySchedule"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&schedule.name, 100))
        .bind(Slug::get_slug(&schedule.name, Some(100)))
        .bind(&schedule.timezone)
        .bind(schedule.covers_only_active_hours)
        .bind(schedule.roster_off_hours_until)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let teams = ids_to_write(&schedule.owner_team_ids)?;
        replace_owner_teams(
            &mut tx,
            "OnCallDutyPolicyScheduleOwnerTeam",
            "onCallDutyPolicyScheduleId",
            project_id,
            id,
            &teams,
        )
        .await?;
        let owner_users = ids_to_write(&schedule.owner_user_ids)?;
        sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyScheduleOwnerUser"
               WHERE "onCallDutyPolicyScheduleId" = $1 AND NOT ("userId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&owner_users)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        if !owner_users.is_empty() {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "OnCallDutyPolicyScheduleOwnerUser" (
                       "_id", "projectId", "onCallDutyPolicyScheduleId", "userId",
                       "isOwnerNotified", "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   SELECT gen_random_uuid(), $1, $2, x.id, false, 1, '{SYSTEM_ACTOR}', {IN_ORDER}, {IN_ORDER}
                   FROM unnest($3::uuid[]) WITH ORDINALITY AS x(id, n)
                   WHERE NOT EXISTS (
                       SELECT 1 FROM "OnCallDutyPolicyScheduleOwnerUser" o
                       WHERE o."onCallDutyPolicyScheduleId" = $2 AND o."userId" = x.id AND o."deletedAt" IS NULL
                   )"#
            )))
            .bind(project_id)
            .bind(id)
            .bind(&owner_users)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        let label_uuids = ids_to_write(&schedule.label_ids)?;
        sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyScheduleLabel"
               WHERE "onCallDutyPolicyScheduleId" = $1 AND NOT ("labelId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&label_uuids)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        if !label_uuids.is_empty() {
            sqlx::query(
                r#"INSERT INTO "OnCallDutyPolicyScheduleLabel" ("onCallDutyPolicyScheduleId", "labelId")
                   SELECT $1, x.id
                   FROM unnest($2::uuid[]) AS x(id)
                   ON CONFLICT DO NOTHING"#,
            )
            .bind(id)
            .bind(&label_uuids)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        Self::write_layers(
            &mut tx,
            project_id,
            id,
            schedule.timezone.as_deref(),
            &schedule.layers,
            true,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    /// Saves the layers only if they are still as the save read them: the schedule's row is
    /// held for the save, so two saves at once are one after the other, and the second is
    /// refused (`ScheduleLayersSave`).
    pub(super) async fn compare_and_save_schedule_layers_impl(
        &self,
        schedule_id: &str,
        expected_version: &str,
        new_layers: Vec<StoredScheduleLayer>,
    ) -> Result<ScheduleLayersState, DomainError> {
        let not_found = || DomainError::NotFound("On-call schedule not found.".to_string());
        let id = uuid_of(schedule_id).ok_or_else(not_found)?;
        let mut tx = self.begin().await?;
        let held: Option<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT "projectId", "timezone" FROM "OnCallDutyPolicySchedule"
               WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE"#,
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?;
        let (project_id, timezone) = held.ok_or_else(not_found)?;
        let current = self
            .get_schedule(schedule_id)
            .await?
            .ok_or_else(not_found)?;
        if ScheduleLayersSaveUtil::get_version(&schedule_layers_state_of(&current))
            != expected_version
        {
            return Err(DomainError::Conflict(
                SCHEDULE_LAYERS_CONFLICT_MESSAGE.to_string(),
            ));
        }
        Self::write_layers(
            &mut tx,
            project_id,
            id,
            timezone.as_deref(),
            &new_layers,
            false,
        )
        .await?;
        tx.commit().await.map_err(failed)?;
        let saved = self
            .get_schedule(schedule_id)
            .await?
            .ok_or_else(not_found)?;
        Ok(schedule_layers_state_of(&saved))
    }

    pub(super) async fn refresh_schedule_roster_and_bump_version_impl(
        &self,
        schedule_id: &str,
        current_user_id: Option<String>,
        next_user_id: Option<String>,
        roster_start_at: Option<DateTime<Utc>>,
        roster_handoff_at: Option<DateTime<Utc>>,
        roster_off_hours_until: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        let Some(id) = uuid_of(schedule_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "currentUserIdOnRoster" = $2,
                   "nextUserIdOnRoster" = $3,
                   "rosterStartAt" = $4,
                   "rosterHandoffAt" = $5,
                   "rosterOffHoursUntil" = $6,
                   "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(optional_id(current_user_id.as_deref())?)
        .bind(optional_id(next_user_id.as_deref())?)
        .bind(roster_start_at)
        .bind(roster_handoff_at)
        .bind(roster_off_hours_until)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// `ProjectScopedReferenceValidator.findProjectMemberIds`: a `TeamMember` row in any of
    /// the project's teams, an invitation still pending included.
    pub(super) async fn find_project_member_ids_impl(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashSet<String>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(HashSet::new());
        };
        let ids: Vec<Uuid> = user_ids.iter().filter_map(|id| uuid_of(id)).collect();
        let found: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember" WHERE "projectId" = $1
               AND "userId" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(found.into_iter().map(|id| id.to_string()).collect())
    }

    pub(super) async fn list_overrides_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<StoredUserOverride>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.overrides(r#"o."projectId" = $1"#, id).await
    }

    pub(super) async fn get_override_impl(
        &self,
        override_id: &str,
    ) -> Result<Option<StoredUserOverride>, DomainError> {
        let Some(id) = uuid_of(override_id) else {
            return Ok(None);
        };
        Ok(self
            .overrides(r#"o."_id" = $1"#, id)
            .await?
            .into_iter()
            .next())
    }

    pub(super) async fn upsert_override_impl(
        &self,
        ov: StoredUserOverride,
    ) -> Result<(), DomainError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "onCallDutyPolicyId",
                   "overrideUserId", "routeAlertsToUserId", "startsAt", "endsAt", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "onCallDutyPolicyId" = EXCLUDED."onCallDutyPolicyId",
                   "overrideUserId" = EXCLUDED."overrideUserId",
                   "routeAlertsToUserId" = EXCLUDED."routeAlertsToUserId",
                   "startsAt" = EXCLUDED."startsAt", "endsAt" = EXCLUDED."endsAt",
                   "version" = "OnCallDutyPolicyUserOverride"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id_to_write(&ov.id)?)
        .bind(id_to_write(&ov.project_id)?)
        .bind(optional_id(ov.record.on_call_duty_policy_id.as_deref())?)
        .bind(id_to_write(&ov.record.override_user_id)?)
        .bind(optional_id(ov.record.route_alerts_to_user_id.as_deref())?)
        .bind(ov.record.starts_at)
        .bind(ov.record.ends_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn list_time_logs_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallTimeLogRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows = self
            .all(
                r#"SELECT jsonb_build_object('id', l."_id", 'projectId', l."projectId",
                       'userId', l."userId", 'onCallDutyPolicyId', l."onCallDutyPolicyId",
                       'startsAt', l."startsAt", 'endsAt', l."endsAt")
                   FROM "OnCallDutyPolicyTimeLog" l WHERE l."projectId" = $1 AND l."deletedAt" IS NULL
                   ORDER BY l."startsAt", l."_id""#,
                id,
            )
            .await?;
        decode_all(rows)
    }

    pub(super) async fn upsert_time_log_impl(
        &self,
        log: OnCallTimeLogRecord,
    ) -> Result<(), DomainError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyTimeLog" ("_id", "projectId", "userId",
                   "onCallDutyPolicyId", "startsAt", "endsAt", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "userId" = EXCLUDED."userId",
                   "onCallDutyPolicyId" = EXCLUDED."onCallDutyPolicyId",
                   "startsAt" = EXCLUDED."startsAt", "endsAt" = EXCLUDED."endsAt",
                   "version" = "OnCallDutyPolicyTimeLog"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id_to_write(&log.id)?)
        .bind(id_to_write(&log.project_id)?)
        .bind(id_to_write(&log.user_id)?)
        .bind(optional_id(log.on_call_duty_policy_id.as_deref())?)
        .bind(log.starts_at)
        .bind(log.ends_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn get_team_impl(
        &self,
        team_id: &str,
    ) -> Result<Option<TeamRecord>, DomainError> {
        let Some(id) = uuid_of(team_id) else {
            return Ok(None);
        };
        Ok(self.teams(r#"t."_id" = $1"#, id).await?.into_iter().next())
    }

    pub(super) async fn list_teams_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.teams(r#"t."projectId" = $1"#, id).await
    }

    /// Writes the team and its members, each a member who accepted the invitation.
    pub(super) async fn upsert_team_impl(&self, team: TeamRecord) -> Result<(), DomainError> {
        let id = id_to_write(&team.id)?;
        let project_id = id_to_write(&team.project_id)?;
        let members = ids_to_write(&team.member_user_ids)?;
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, '{SYSTEM_ACTOR}', $5, $5)
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "version" = "Team"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&team.name, 100))
        .bind(Slug::get_slug(&team.name, Some(100)))
        .bind(team.created_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(r#"DELETE FROM "TeamMember" WHERE "teamId" = $1 AND NOT ("userId" = ANY($2))"#)
            .bind(id)
            .bind(&members)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId",
                   "hasAcceptedInvitation", "invitationAcceptedAt", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               SELECT gen_random_uuid(), $1, $2, x.id, true, now(), 1, '{SYSTEM_ACTOR}', {IN_ORDER}, {IN_ORDER}
               FROM unnest($3::uuid[]) WITH ORDINALITY AS x(id, n) WHERE NOT EXISTS (SELECT 1 FROM "TeamMember" m
                   WHERE m."teamId" = $1 AND m."userId" = x.id AND m."deletedAt" IS NULL)"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(&members)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    pub(super) async fn upsert_on_call_rule_impl(
        &self,
        rule: OnCallRuleRecord,
    ) -> Result<(), DomainError> {
        let (rule_table, join_table, fk_col) = on_call_rule_tables(rule.kind);
        let id = id_to_write(&rule.id)?;
        let project_id = id_to_write(&rule.project_id)?;
        let cal_id = optional_id(rule.working_hours_holiday_calendar_id.as_deref())?;
        let policy_ids = ids_to_write(&rule.on_call_duty_policy_ids)?;
        let tz: Tz = rule
            .working_hours_timezone
            .as_deref()
            .and_then(|z| z.trim().parse::<Tz>().ok())
            .unwrap_or(ou_tz::UTC);
        let working_hours_val = rule
            .working_hours
            .as_ref()
            .map(|rt| restriction_json(rt, tz));
        let ai_hold = rule
            .ai_hold_time_in_minutes
            .and_then(|v| i32::try_from(v).ok());

        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{rule_table}" (
                   "_id", "projectId", "name", "isEnabled", "whenToPage", "pageAs",
                   "workingHours", "workingHoursTimezone", "workingHoursHolidayCalendarId",
                   "aiHoldTimeInMinutes", "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, 'Responder', $6, $7, $8, $9, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET
                   "name" = EXCLUDED."name",
                   "isEnabled" = EXCLUDED."isEnabled",
                   "whenToPage" = EXCLUDED."whenToPage",
                   "workingHours" = EXCLUDED."workingHours",
                   "workingHoursTimezone" = EXCLUDED."workingHoursTimezone",
                   "workingHoursHolidayCalendarId" = EXCLUDED."workingHoursHolidayCalendarId",
                   "aiHoldTimeInMinutes" = EXCLUDED."aiHoldTimeInMinutes",
                   "version" = "{rule_table}"."version" + 1,
                   "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&rule.name, 100))
        .bind(rule.is_enabled)
        .bind(when_to_page_str(rule.when_to_page))
        .bind(working_hours_val)
        .bind(&rule.working_hours_timezone)
        .bind(cal_id)
        .bind(ai_hold)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DELETE FROM "{join_table}" WHERE "{fk_col}" = $1"#
        )))
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        for pid in policy_ids {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{join_table}" ("{fk_col}", "onCallDutyPolicyId")
                   VALUES ($1, $2) ON CONFLICT DO NOTHING"#
            )))
            .bind(id)
            .bind(pid)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }

        tx.commit().await.map_err(failed)?;
        Ok(())
    }

    pub(super) async fn list_on_call_rules_impl(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        let Some(project_uuid) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let (rule_table, join_table, fk_col) = on_call_rule_tables(kind);
        let sql = format!(
            r#"SELECT jsonb_build_object(
                   'id', r."_id",
                   'projectId', r."projectId",
                   'name', r."name",
                   'isEnabled', r."isEnabled",
                   'whenToPage', r."whenToPage",
                   'workingHours', r."workingHours",
                   'workingHoursTimezone', r."workingHoursTimezone",
                   'workingHoursHolidayCalendarId', r."workingHoursHolidayCalendarId",
                   'aiHoldTimeInMinutes', r."aiHoldTimeInMinutes",
                   'onCallDutyPolicyIds', COALESCE((
                       SELECT jsonb_agg(j."onCallDutyPolicyId" ORDER BY j."onCallDutyPolicyId")
                       FROM "{join_table}" j
                       WHERE j."{fk_col}" = r."_id"
                   ), '[]'::jsonb)
               )
               FROM "{rule_table}" r
               WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
               ORDER BY r."name", r."_id""#
        );
        let rows: Vec<OnCallRuleRow> = decode_all(self.all(&sql, project_uuid).await?)?;
        Ok(rows
            .into_iter()
            .map(|row| on_call_rule_of(kind, row))
            .collect())
    }

    pub(super) async fn list_on_call_rules_for_policy_impl(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
        policy_id: &str,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        let (Some(project_uuid), Some(policy_uuid)) = (uuid_of(project_id), uuid_of(policy_id))
        else {
            return Ok(Vec::new());
        };
        let (rule_table, join_table, fk_col) = on_call_rule_tables(kind);
        let sql = format!(
            r#"SELECT jsonb_build_object(
                   'id', r."_id",
                   'projectId', r."projectId",
                   'name', r."name",
                   'isEnabled', r."isEnabled",
                   'whenToPage', r."whenToPage",
                   'workingHours', r."workingHours",
                   'workingHoursTimezone', r."workingHoursTimezone",
                   'workingHoursHolidayCalendarId', r."workingHoursHolidayCalendarId",
                   'aiHoldTimeInMinutes', r."aiHoldTimeInMinutes",
                   'onCallDutyPolicyIds', COALESCE((
                       SELECT jsonb_agg(j."onCallDutyPolicyId" ORDER BY j."onCallDutyPolicyId")
                       FROM "{join_table}" j
                       WHERE j."{fk_col}" = r."_id"
                   ), '[]'::jsonb)
               )
               FROM "{rule_table}" r
               WHERE r."projectId" = $1
                 AND r."deletedAt" IS NULL
                 AND r."isEnabled" = TRUE
                 AND EXISTS (
                     SELECT 1 FROM "{join_table}" j
                     WHERE j."{fk_col}" = r."_id" AND j."onCallDutyPolicyId" = $2
                 )
               ORDER BY r."name", r."_id""#
        );
        let raw: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_uuid)
            .bind(policy_uuid)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        let rows: Vec<OnCallRuleRow> = decode_all(raw)?;
        Ok(rows
            .into_iter()
            .map(|row| on_call_rule_of(kind, row))
            .collect())
    }

    pub(super) async fn get_holiday_calendar_impl(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        let Some(id) = uuid_of(calendar_id) else {
            return Ok(None);
        };
        let row = self
            .one(
                r#"SELECT jsonb_build_object('id', c."_id", 'projectId', c."projectId", 'name', c."name",
                       'calendarUrl', c."calendarUrl", 'calendarHost', c."calendarHost",
                       'lastReadAt', c."lastReadAt", 'lastReadAttemptAt', c."lastReadAttemptAt",
                       'lastReadError', c."lastReadError", 'lastReadHttpStatus', c."lastReadHttpStatus",
                       'nextReadAt', c."nextReadAt",
                       'holidays', COALESCE((SELECT jsonb_agg(jsonb_build_object('name', h."name",
                           'startsOn', h."startsOn", 'endsOn', h."endsOn") ORDER BY h."startsOn", h."_id")
                           FROM "Holiday" h WHERE h."holidayCalendarId" = c."_id" AND h."deletedAt" IS NULL), '[]'::jsonb))
                   FROM "HolidayCalendar" c WHERE c."_id" = $1 AND c."deletedAt" IS NULL"#,
                id,
            )
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let row: CalendarRow = decode(row)?;
        Ok(Some(HolidayCalendarRecord {
            id: row.id,
            project_id: row.project_id,
            name: row.name,
            calendar_url: super::super::decrypted(
                row.calendar_url,
                &self.encryption_secret,
                self.previous_encryption_secret.as_deref(),
            ),
            calendar_host: row.calendar_host,
            holidays: row.holidays.into_iter().filter_map(holiday_of).collect(),
            last_read_at: row.last_read_at,
            last_read_attempt_at: row.last_read_attempt_at,
            last_read_error: row.last_read_error,
            last_read_http_status: row.last_read_http_status,
            next_read_at: row.next_read_at,
        }))
    }

    /// Writes the calendar, its link encrypted, and its holidays as days: those it no
    /// longer has are deleted; each new one is the link's when the calendar has a link.
    pub(super) async fn upsert_holiday_calendar_impl(
        &self,
        calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&calendar.id)?;
        let project_id = id_to_write(&calendar.project_id)?;
        let url = calendar
            .calendar_url
            .as_deref()
            .filter(|url| !url.is_empty())
            .map(|url| ou_crypto::encrypt(url, &self.encryption_secret));
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "HolidayCalendar" ("_id", "projectId", "name", "calendarUrl", "calendarHost",
                   "lastReadAt", "lastReadAttemptAt", "lastReadError", "lastReadHttpStatus",
                   "nextReadAt", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "calendarUrl" = EXCLUDED."calendarUrl", "calendarHost" = EXCLUDED."calendarHost",
                   "lastReadAt" = EXCLUDED."lastReadAt", "lastReadAttemptAt" = EXCLUDED."lastReadAttemptAt",
                   "lastReadError" = EXCLUDED."lastReadError",
                   "lastReadHttpStatus" = EXCLUDED."lastReadHttpStatus",
                   "nextReadAt" = EXCLUDED."nextReadAt",
                   "version" = "HolidayCalendar"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&calendar.name, 100))
        .bind(url)
        .bind(&calendar.calendar_host)
        .bind(calendar.last_read_at)
        .bind(calendar.last_read_attempt_at)
        .bind(calendar.last_read_error.as_deref().map(|e| fit(e, 500)))
        .bind(calendar.last_read_http_status.map(i32::from))
        .bind(calendar.next_read_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let days: Vec<(String, String, String)> = calendar
            .holidays
            .iter()
            .map(|holiday| {
                let (starts, ends) = holiday_days(holiday);
                (holiday.name.clone().unwrap_or_default(), starts, ends)
            })
            .collect();
        let names: Vec<String> = days.iter().map(|d| d.0.clone()).collect();
        let starts: Vec<String> = days.iter().map(|d| d.1.clone()).collect();
        let ends: Vec<String> = days.iter().map(|d| d.2.clone()).collect();
        sqlx::query(
            r#"DELETE FROM "Holiday" h
               WHERE h."holidayCalendarId" = $1
                 AND h."isFromCalendarLink" = TRUE
                 AND NOT EXISTS (
                   SELECT 1 FROM unnest($2::text[], $3::text[], $4::text[]) AS x(name, starts, ends)
                   WHERE x.name = h."name" AND x.starts = h."startsOn" AND x.ends = h."endsOn")"#,
        )
        .bind(id)
        .bind(&names)
        .bind(&starts)
        .bind(&ends)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Holiday" ("_id", "projectId", "holidayCalendarId", "name", "startsOn",
                   "endsOn", "isFromCalendarLink", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT gen_random_uuid(), $2, $1, x.name, x.starts, x.ends, $5, 1, '{SYSTEM_ACTOR}', now(), now()
               FROM unnest($3::text[], $4::text[], $6::text[]) AS x(name, starts, ends)
               WHERE NOT EXISTS (SELECT 1 FROM "Holiday" h WHERE h."holidayCalendarId" = $1
                   AND h."name" = x.name AND h."startsOn" = x.starts AND h."endsOn" = x.ends
                   AND h."deletedAt" IS NULL)"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(&names)
        .bind(&starts)
        .bind(calendar.calendar_url.as_deref().is_some_and(|url| !url.is_empty()))
        .bind(&ends)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    pub(super) async fn refresh_schedule_roster_snapshot_impl(
        &self,
        schedule_id: &str,
        snapshot: &ScheduleRosterSnapshot,
        bump_version: bool,
    ) -> Result<(), DomainError> {
        let Some(id) = uuid_of(schedule_id) else {
            return Ok(());
        };
        let sql = if bump_version {
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "currentUserIdOnRoster" = $2,
                   "nextUserIdOnRoster" = $3,
                   "rosterStartAt" = $4,
                   "rosterHandoffAt" = $5,
                   "rosterNextStartAt" = $6,
                   "rosterNextHandoffAt" = $7,
                   "rosterTurnKey" = $8,
                   "rosterOffHoursUntil" = $9,
                   "rosterRefreshDueAt" = NULL,
                   "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        } else {
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "currentUserIdOnRoster" = $2,
                   "nextUserIdOnRoster" = $3,
                   "rosterStartAt" = $4,
                   "rosterHandoffAt" = $5,
                   "rosterNextStartAt" = $6,
                   "rosterNextHandoffAt" = $7,
                   "rosterTurnKey" = $8,
                   "rosterOffHoursUntil" = $9,
                   "rosterRefreshDueAt" = NULL,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        };
        sqlx::query(sql)
            .bind(id)
            .bind(optional_id(snapshot.current_user_id.as_deref())?)
            .bind(optional_id(snapshot.next_user_id.as_deref())?)
            .bind(snapshot.roster_start_at)
            .bind(snapshot.roster_handoff_at)
            .bind(snapshot.roster_next_start_at)
            .bind(snapshot.roster_next_handoff_at)
            .bind(snapshot.roster_turn_key.as_deref().map(|k| fit(k, 500)))
            .bind(snapshot.roster_off_hours_until)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn mark_schedules_for_holiday_calendar_refresh_impl(
        &self,
        calendar_id: &str,
    ) -> Result<u64, DomainError> {
        let Some(cal_id) = uuid_of(calendar_id) else {
            return Ok(0);
        };
        mark_schedules_off_on_holiday_calendars(&self.pool, &[cal_id])
            .await
            .map_err(failed)
    }
}

/// Replaces the teams an owner table names for a record with `ids`.
async fn replace_owner_teams(
    tx: &mut Transaction<'static, Postgres>,
    table: &str,
    owner: &str,
    project_id: Uuid,
    owner_id: Uuid,
    ids: &[Uuid],
) -> Result<(), DomainError> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"DELETE FROM "{table}" WHERE "{owner}" = $1 AND NOT ("teamId" = ANY($2))"#
    )))
    .bind(owner_id)
    .bind(ids)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "teamId", "{owner}", "version",
               "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), $3, x.id, $1, 1, '{SYSTEM_ACTOR}', {IN_ORDER}, {IN_ORDER}
           FROM unnest($2::uuid[]) WITH ORDINALITY AS x(id, n) WHERE NOT EXISTS (SELECT 1 FROM "{table}" o
               WHERE o."{owner}" = $1 AND o."teamId" = x.id AND o."deletedAt" IS NULL)"#
    )))
    .bind(owner_id)
    .bind(ids)
    .bind(project_id)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    Ok(())
}

/// The schedules with a layer that is off on one of these holiday calendars
/// (`getScheduleIdsOffOnHolidayCalendars`).
pub(crate) async fn get_schedule_ids_off_on_holiday_calendars<'e, E>(
    executor: E,
    calendar_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    if calendar_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        r#"SELECT DISTINCT "onCallDutyPolicyScheduleId"
           FROM "OnCallDutyPolicyScheduleLayer"
           WHERE "holidayCalendarId" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(calendar_ids)
    .fetch_all(executor)
    .await
}

/// Has the next roster run work out who is on call on these schedules, and tell them; their
/// shifts' version moves on, so calendar feeds and reminders read them again. Returns how
/// many schedules it marked.
pub(crate) async fn mark_schedules_for_roster_refresh<'e, E>(
    executor: E,
    schedule_ids: &[Uuid],
) -> Result<u64, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    if schedule_ids.is_empty() {
        return Ok(0);
    }
    let res = sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "rosterRefreshDueAt" = now(),
               "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1,
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "deletedAt" IS NULL
             AND "_id" = ANY($1)"#,
    )
    .bind(schedule_ids)
    .execute(executor)
    .await?;
    Ok(res.rows_affected())
}

/// Tells the schedules that are off on `calendar_ids`' holidays that their holidays changed,
/// as Node's `HolidayService.tellCalendarsChanged` does: the schedules of the layers on those
/// calendars (`getScheduleIdsOffOnHolidayCalendars`; a schedule has no calendar of its own)
/// have their shifts' version bumped (`propagateShiftConfigChange`) and their roster worked
/// out again by the next roster run (`rosterRefreshDueAt`). Returns how many it told.
pub(crate) async fn mark_schedules_off_on_holiday_calendars<'e, E>(
    executor: E,
    calendar_ids: &[Uuid],
) -> Result<u64, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    if calendar_ids.is_empty() {
        return Ok(0);
    }
    let res = sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "rosterRefreshDueAt" = now(),
               "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1,
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "deletedAt" IS NULL
             AND "_id" IN (
                 SELECT DISTINCT "onCallDutyPolicyScheduleId"
                 FROM "OnCallDutyPolicyScheduleLayer"
                 WHERE "holidayCalendarId" = ANY($1) AND "deletedAt" IS NULL
             )"#,
    )
    .bind(calendar_ids)
    .execute(executor)
    .await?;
    Ok(res.rows_affected())
}

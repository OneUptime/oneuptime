//! User project wire listing, welcome checklist, milestones, and paging reachability
//! queries for PostgreSQL `ProjectStore`.

use super::super::{failed, id_of, PgCoreStore};
use crate::state::{LegacyChecklistCounts, ProjectWelcomeChecklistRow, WelcomeChecklistMutation};
use crate::welcome_checklist::{
    apply_welcome_checklist_mutation, extract_operative_on_call_policy_ids, MAX_MONITORS_READ,
    MAX_POLICIES_CHECKED_FOR_RESPONDERS,
};
use crate::DomainError;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::HashSet;
use uuid::Uuid;

impl PgCoreStore {
    pub(super) async fn list_user_projects_wire_impl(
        &self,
        user_id: &str,
        include_customer_support: bool,
    ) -> Result<Vec<Value>, DomainError> {
        let Some(uid) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"
            SELECT DISTINCT ON (p."_id")
                p."_id",
                p."name",
                p."trialEndsAt",
                p."paymentProviderPlanId",
                p."resellerId",
                p."billingMarketplace",
                p."isFeatureFlagMonitorGroupsEnabled",
                p."enableAi",
                p."defaultTableColumns",
                p."productSettings",
                p."paymentProviderMeteredSubscriptionStatus",
                p."paymentProviderSubscriptionStatus",
                p."isBlocked",
                p."createdByUserId",
                r."_id" AS "reseller__id",
                r."enableTelemetryFeatures" AS "reseller_enableTelemetryFeatures",
                r."name" AS "reseller_name",
                r."description" AS "reseller_description",
                r."changePlanLink" AS "reseller_changePlanLink"
            FROM "Project" p
            LEFT JOIN "Reseller" r
                ON r."_id" = p."resellerId" AND r."deletedAt" IS NULL
            WHERE p."deletedAt" IS NULL
              AND (
                EXISTS (
                    SELECT 1
                    FROM "TeamMember" tm
                    WHERE tm."projectId" = p."_id"
                      AND tm."userId" = $1
                      AND tm."hasAcceptedInvitation" = TRUE
                      AND tm."deletedAt" IS NULL
                )
                OR ($2 AND COALESCE(p."letCustomerSupportAccessProject", FALSE) = TRUE)
              )
            ORDER BY p."_id" ASC
            "#,
        )
        .bind(uid)
        .bind(include_customer_support)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let pid: Uuid = row.try_get("_id").map_err(failed)?;
            let name: Option<String> = row.try_get("name").map_err(failed)?;
            let trial_ends_at: Option<DateTime<Utc>> =
                row.try_get("trialEndsAt").map_err(failed)?;
            let plan_id: Option<String> = row.try_get("paymentProviderPlanId").map_err(failed)?;
            let reseller_id: Option<Uuid> = row.try_get("resellerId").map_err(failed)?;
            let billing_marketplace: Option<String> =
                row.try_get("billingMarketplace").map_err(failed)?;
            let monitor_groups: Option<bool> = row
                .try_get("isFeatureFlagMonitorGroupsEnabled")
                .map_err(failed)?;
            let enable_ai: Option<bool> = row.try_get("enableAi").map_err(failed)?;
            let default_table_columns: Option<Value> =
                row.try_get("defaultTableColumns").map_err(failed)?;
            let product_settings: Option<Value> = row.try_get("productSettings").map_err(failed)?;
            let metered_status: Option<String> = row
                .try_get("paymentProviderMeteredSubscriptionStatus")
                .map_err(failed)?;
            let sub_status: Option<String> = row
                .try_get("paymentProviderSubscriptionStatus")
                .map_err(failed)?;
            let is_blocked: Option<bool> = row.try_get("isBlocked").map_err(failed)?;
            let created_by_user_id: Option<Uuid> =
                row.try_get("createdByUserId").map_err(failed)?;

            let mut obj = serde_json::Map::new();
            obj.insert("_id".to_string(), Value::String(pid.to_string()));
            if let Some(v) = name {
                obj.insert("name".to_string(), Value::String(v));
            }
            if let Some(dt) = trial_ends_at {
                obj.insert(
                    "trialEndsAt".to_string(),
                    json!({
                        "_type": "DateTime",
                        "value": dt.to_rfc3339_opts(SecondsFormat::Millis, true),
                    }),
                );
            }
            if let Some(v) = plan_id {
                obj.insert("paymentProviderPlanId".to_string(), Value::String(v));
            }
            if let Some(rid) = reseller_id {
                obj.insert(
                    "resellerId".to_string(),
                    json!({ "_type": "ObjectID", "value": rid.to_string() }),
                );
            }
            if let Some(v) = billing_marketplace {
                obj.insert("billingMarketplace".to_string(), Value::String(v));
            }
            if let Some(v) = monitor_groups {
                obj.insert(
                    "isFeatureFlagMonitorGroupsEnabled".to_string(),
                    Value::Bool(v),
                );
            }
            if let Some(v) = enable_ai {
                obj.insert("enableAi".to_string(), Value::Bool(v));
            }
            if let Some(v) = default_table_columns {
                obj.insert("defaultTableColumns".to_string(), v);
            }
            if let Some(v) = product_settings {
                obj.insert("productSettings".to_string(), v);
            }
            if let Some(v) = metered_status {
                obj.insert(
                    "paymentProviderMeteredSubscriptionStatus".to_string(),
                    Value::String(v),
                );
            }
            if let Some(v) = sub_status {
                obj.insert(
                    "paymentProviderSubscriptionStatus".to_string(),
                    Value::String(v),
                );
            }
            if let Some(v) = is_blocked {
                obj.insert("isBlocked".to_string(), Value::Bool(v));
            }
            if let Some(cb) = created_by_user_id {
                obj.insert(
                    "createdByUserId".to_string(),
                    json!({ "_type": "ObjectID", "value": cb.to_string() }),
                );
            }
            if let Some(rid) = row
                .try_get::<Option<Uuid>, _>("reseller__id")
                .map_err(failed)?
            {
                let mut res_obj = serde_json::Map::new();
                res_obj.insert("_id".to_string(), Value::String(rid.to_string()));
                if let Some(v) = row
                    .try_get::<Option<bool>, _>("reseller_enableTelemetryFeatures")
                    .map_err(failed)?
                {
                    res_obj.insert("enableTelemetryFeatures".to_string(), Value::Bool(v));
                }
                if let Some(v) = row
                    .try_get::<Option<String>, _>("reseller_name")
                    .map_err(failed)?
                {
                    res_obj.insert("name".to_string(), Value::String(v));
                }
                if let Some(v) = row
                    .try_get::<Option<String>, _>("reseller_description")
                    .map_err(failed)?
                {
                    res_obj.insert("description".to_string(), Value::String(v));
                }
                if let Some(v) = row
                    .try_get::<Option<String>, _>("reseller_changePlanLink")
                    .map_err(failed)?
                {
                    res_obj.insert(
                        "changePlanLink".to_string(),
                        json!({ "_type": "URL", "value": v }),
                    );
                }
                obj.insert("reseller".to_string(), Value::Object(res_obj));
            }
            out.push(Value::Object(obj));
        }
        Ok(out)
    }

    pub(super) async fn get_project_welcome_checklist_impl(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectWelcomeChecklistRow>, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "goals", "welcomeChecklistState", "planName", "paymentProviderPlanId"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(ProjectWelcomeChecklistRow {
            goals: row.try_get("goals").map_err(failed)?,
            welcome_checklist_state: row.try_get("welcomeChecklistState").map_err(failed)?,
            plan_name: row.try_get("planName").map_err(failed)?,
            payment_provider_plan_id: row.try_get("paymentProviderPlanId").map_err(failed)?,
        }))
    }

    pub(super) async fn mutate_project_welcome_checklist_impl(
        &self,
        project_id: &str,
        mutation: WelcomeChecklistMutation,
    ) -> Result<Value, DomainError> {
        let pid = id_of(project_id)
            .ok_or_else(|| DomainError::NotFound("Project not found.".to_string()))?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let row = sqlx::query(
            r#"SELECT "welcomeChecklistState"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               FOR UPDATE"#,
        )
        .bind(pid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Err(DomainError::NotFound("Project not found.".to_string()));
        };
        let current_raw: Option<Value> = row.try_get("welcomeChecklistState").map_err(failed)?;
        let (next_state, next_goals, changed) =
            apply_welcome_checklist_mutation(current_raw.as_ref(), &mutation);
        if let Some(goals_json) = next_goals {
            sqlx::query(
                r#"UPDATE "Project"
                   SET "goals" = $1, "welcomeChecklistState" = $2
                   WHERE "_id" = $3"#,
            )
            .bind(&goals_json)
            .bind(&next_state)
            .bind(pid)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        } else if changed {
            sqlx::query(
                r#"UPDATE "Project"
                   SET "welcomeChecklistState" = $1
                   WHERE "_id" = $2"#,
            )
            .bind(&next_state)
            .bind(pid)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        tx.commit().await.map_err(failed)?;
        Ok(next_state)
    }

    pub(super) async fn list_project_milestones_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows: Vec<String> = sqlx::query_scalar(
            r#"SELECT "milestone"
               FROM "ProjectMilestone"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(rows)
    }

    pub(super) async fn read_legacy_checklist_counts_impl(
        &self,
        project_id: &str,
    ) -> Result<LegacyChecklistCounts, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(LegacyChecklistCounts::default());
        };
        let (monitors, status_pages, team_members, on_call_policies): (i64, i64, i64, i64) =
            sqlx::query_as(
                r#"SELECT
                     (SELECT COUNT(*)::bigint FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL),
                     (SELECT COUNT(*)::bigint FROM "StatusPage" WHERE "projectId" = $1 AND "deletedAt" IS NULL),
                     (SELECT COUNT(*)::bigint FROM "TeamMember" WHERE "projectId" = $1 AND "deletedAt" IS NULL),
                     (SELECT COUNT(*)::bigint FROM "OnCallDutyPolicy" WHERE "projectId" = $1 AND "deletedAt" IS NULL)"#,
            )
            .bind(pid)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?;
        Ok(LegacyChecklistCounts {
            monitors: u64::try_from(monitors.max(0)).unwrap_or(0),
            status_pages: u64::try_from(status_pages.max(0)).unwrap_or(0),
            team_members: u64::try_from(team_members.max(0)).unwrap_or(0),
            on_call_policies: u64::try_from(on_call_policies.max(0)).unwrap_or(0),
        })
    }

    pub(super) async fn has_finished_tool_import_impl(
        &self,
        project_id: &str,
    ) -> Result<bool, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(false);
        };
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM "ToolImportRun"
                 WHERE "projectId" = $1 AND "status" = 'Completed' AND "deletedAt" IS NULL
               )"#,
        )
        .bind(pid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        Ok(exists)
    }

    pub(super) async fn has_policy_that_pages_someone_impl(
        &self,
        project_id: &str,
        custom_channels_are_active: bool,
    ) -> Result<bool, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(false);
        };
        let rule_policy_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "IncidentOnCallRule" r
               JOIN "IncidentOnCallRuleOnCallDutyPolicy" j ON j."incidentOnCallRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
               UNION
               SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "AlertOnCallRule" r
               JOIN "AlertOnCallRuleOnCallDutyPolicy" j ON j."alertOnCallRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
               UNION
               SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "IncidentEpisodeOnCallRule" r
               JOIN "IncidentEpisodeOnCallRuleOnCallDutyPolicy" j ON j."incidentEpisodeOnCallRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
               UNION
               SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "AlertEpisodeOnCallRule" r
               JOIN "AlertEpisodeOnCallRuleOnCallDutyPolicy" j ON j."alertEpisodeOnCallRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
               UNION
               SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "IncidentGroupingRule" r
               JOIN "IncidentGroupingRuleOnCallDutyPolicy" j ON j."incidentGroupingRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
               UNION
               SELECT DISTINCT j."onCallDutyPolicyId"
               FROM "AlertGroupingRule" r
               JOIN "AlertGroupingRuleOnCallDutyPolicy" j ON j."alertGroupingRuleId" = r."_id"
               WHERE r."projectId" = $1 AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let monitor_steps_rows: Vec<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "monitorSteps"
               FROM "Monitor"
               WHERE "projectId" = $1
                 AND "disableActiveMonitoring" = FALSE
                 AND "isArchived" = FALSE
                 AND "deletedAt" IS NULL
               LIMIT $2"#,
        )
        .bind(pid)
        .bind(MAX_MONITORS_READ)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut candidate_ids: Vec<Uuid> = Vec::new();
        let mut seen: HashSet<Uuid> = HashSet::new();
        for id in rule_policy_ids {
            if seen.insert(id) {
                candidate_ids.push(id);
            }
        }
        for steps in monitor_steps_rows.into_iter().flatten() {
            for raw_id in extract_operative_on_call_policy_ids(&steps) {
                if let Some(id) = id_of(&raw_id) {
                    if seen.insert(id) {
                        candidate_ids.push(id);
                    }
                }
            }
        }
        if candidate_ids.is_empty() {
            return Ok(false);
        }

        let active_rows: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "OnCallDutyPolicy"
               WHERE "projectId" = $1
                 AND "_id" = ANY($2)
                 AND "isArchived" = FALSE
                 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&candidate_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let active_set: HashSet<Uuid> = active_rows.into_iter().collect();
        let in_service: Vec<Uuid> = candidate_ids
            .into_iter()
            .filter(|id| active_set.contains(id))
            .take(MAX_POLICIES_CHECKED_FOR_RESPONDERS)
            .collect();
        if in_service.is_empty() {
            return Ok(false);
        }

        let allow_unverified_admin_phone: bool = sqlx::query_scalar(
            r#"SELECT "allowUnverifiedAdminPhoneNotifications"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?
        .unwrap_or(false);

        // A custom channel paging everyone reaches every responder, while custom channels are
        // active: none does otherwise, as readiness counts none (`getChannelsThatAreOn`).
        let has_default_custom_channel: bool = custom_channels_are_active
            && sqlx::query_scalar(
                r#"SELECT EXISTS (
                     SELECT 1 FROM "CustomNotificationChannel"
                     WHERE "isEnabled" = TRUE
                       AND "pageEveryoneByDefault" = TRUE
                       AND "deletedAt" IS NULL
                   )"#,
            )
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?;

        for policy_id in in_service {
            let responder_ids: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT DISTINCT tm."userId"
                   FROM "TeamMember" tm
                   WHERE tm."projectId" = $1
                     AND tm."hasAcceptedInvitation" = TRUE
                     AND tm."deletedAt" IS NULL
                     AND tm."userId" IN (
                       SELECT u."userId"
                       FROM "OnCallDutyPolicyEscalationRuleUser" u
                       JOIN "OnCallDutyPolicyEscalationRule" r
                         ON r."_id" = u."onCallDutyPolicyEscalationRuleId"
                       WHERE r."onCallDutyPolicyId" = $2
                         AND r."deletedAt" IS NULL
                         AND u."deletedAt" IS NULL
                         AND u."userId" IS NOT NULL
                       UNION
                       SELECT m."userId"
                       FROM "OnCallDutyPolicyEscalationRuleTeam" t
                       JOIN "OnCallDutyPolicyEscalationRule" r
                         ON r."_id" = t."onCallDutyPolicyEscalationRuleId"
                       JOIN "TeamMember" m
                         ON m."teamId" = t."teamId"
                         AND m."projectId" = $1
                         AND m."hasAcceptedInvitation" = TRUE
                         AND m."deletedAt" IS NULL
                       WHERE r."onCallDutyPolicyId" = $2
                         AND r."deletedAt" IS NULL
                         AND t."deletedAt" IS NULL
                         AND t."teamId" IS NOT NULL
                       UNION
                       SELECT lu."userId"
                       FROM "OnCallDutyPolicyEscalationRuleSchedule" s
                       JOIN "OnCallDutyPolicyEscalationRule" r
                         ON r."_id" = s."onCallDutyPolicyEscalationRuleId"
                       JOIN "OnCallDutyPolicySchedule" sc
                         ON sc."_id" = s."onCallDutyPolicyScheduleId"
                         AND sc."deletedAt" IS NULL
                       JOIN "OnCallDutyPolicyScheduleLayer" sl
                         ON sl."onCallDutyPolicyScheduleId" = sc."_id"
                         AND sl."deletedAt" IS NULL
                       JOIN "OnCallDutyPolicyScheduleLayerUser" lu
                         ON lu."onCallDutyPolicyScheduleLayerId" = sl."_id"
                         AND lu."deletedAt" IS NULL
                       WHERE r."onCallDutyPolicyId" = $2
                         AND r."deletedAt" IS NULL
                         AND s."deletedAt" IS NULL
                         AND s."onCallDutyPolicyScheduleId" IS NOT NULL
                     )"#,
            )
            .bind(pid)
            .bind(policy_id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
            if responder_ids.is_empty() {
                continue;
            }
            if has_default_custom_channel {
                return Ok(true);
            }
            let reachable: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (
                     SELECT 1
                     FROM "UserNotificationRule" nr
                     WHERE nr."projectId" = $1
                       AND nr."userId" = ANY($2)
                       AND COALESCE(nr."isOptOut", FALSE) = FALSE
                       AND nr."deletedAt" IS NULL
                       AND (
                         EXISTS (SELECT 1 FROM "UserEmail" e WHERE e."projectId" = $1 AND e."userId" = nr."userId" AND e."isVerified" = TRUE AND e."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserPush" p WHERE p."projectId" = $1 AND p."userId" = nr."userId" AND p."isVerified" = TRUE AND p."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserSMS" s WHERE s."projectId" = $1 AND s."userId" = nr."userId" AND (s."isVerified" = TRUE OR ($3 AND s."isAddedByAdmin" = TRUE)) AND s."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserCall" c WHERE c."projectId" = $1 AND c."userId" = nr."userId" AND (c."isVerified" = TRUE OR ($3 AND c."isAddedByAdmin" = TRUE)) AND c."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserWhatsApp" w WHERE w."projectId" = $1 AND w."userId" = nr."userId" AND w."isVerified" = TRUE AND w."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserSlack" sk WHERE sk."projectId" = $1 AND sk."userId" = nr."userId" AND sk."isVerified" = TRUE AND sk."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserMicrosoftTeams" mt WHERE mt."projectId" = $1 AND mt."userId" = nr."userId" AND mt."isVerified" = TRUE AND mt."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserMattermost" mm WHERE mm."projectId" = $1 AND mm."userId" = nr."userId" AND mm."isVerified" = TRUE AND mm."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserTelegram" tg WHERE tg."projectId" = $1 AND tg."userId" = nr."userId" AND tg."isVerified" = TRUE AND tg."deletedAt" IS NULL)
                         OR EXISTS (SELECT 1 FROM "UserWebhook" wh WHERE wh."projectId" = $1 AND wh."userId" = nr."userId" AND wh."deletedAt" IS NULL)
                       )
                   )"#,
            )
            .bind(pid)
            .bind(&responder_ids)
            .bind(allow_unverified_admin_phone)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?;
            if reachable {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) async fn has_pending_project_invitation_impl(
        &self,
        project_id: &str,
    ) -> Result<bool, DomainError> {
        let Some(pid) = id_of(project_id) else {
            return Ok(false);
        };
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM "TeamMember"
                 WHERE "projectId" = $1
                   AND "hasAcceptedInvitation" = FALSE
                   AND "deletedAt" IS NULL
               )"#,
        )
        .bind(pid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        Ok(exists)
    }

    pub(super) async fn can_user_be_paged_by_phone_or_app_impl(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<bool>, DomainError> {
        let (Some(pid), Some(uid)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(None);
        };
        let is_member: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM "TeamMember"
                 WHERE "projectId" = $1
                   AND "userId" = $2
                   AND "hasAcceptedInvitation" = TRUE
                   AND "deletedAt" IS NULL
               )"#,
        )
        .bind(pid)
        .bind(uid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        if !is_member {
            return Ok(None);
        }
        let reachable: bool = sqlx::query_scalar(
            r#"SELECT (
                 EXISTS (SELECT 1 FROM "UserSMS" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                 OR EXISTS (SELECT 1 FROM "UserCall" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                 OR EXISTS (SELECT 1 FROM "UserWhatsApp" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                 OR EXISTS (SELECT 1 FROM "UserPush" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
               )"#,
        )
        .bind(pid)
        .bind(uid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        Ok(Some(reachable))
    }
}

//! Policy execution logs, user on-call logs, timelines, fire drills, and acknowledgements.

use super::*;
use crate::policy_runs::acknowledgement_clocks::start_clock_of_answered_run;
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, PendingRecordKind, RecordLifecycleState,
};

impl PgOnCallStore {
    /// The monitor's last fire drill: Node keeps a drill on the runs it started
    /// (`testPageFireDrillId`, `testPageFireDrillMonitorId`, `testPageFireDrillFailure`), as
    /// `OnCallFireDrillHistoryService` reads it.
    pub(super) async fn get_last_fire_drill_impl(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Option<FireDrillRecord>, DomainError> {
        let (Some(project_id), Some(monitor_id)) = (uuid_of(project_id), uuid_of(monitor_id))
        else {
            return Ok(None);
        };
        let row: Option<Value> = sqlx::query_scalar(
            r#"SELECT jsonb_build_object('id', e."testPageFireDrillId", 'projectId', MIN(e."projectId"::text),
                   'monitorId', MIN(e."testPageFireDrillMonitorId"::text),
                   'eventKey', COALESCE(MIN(e."testPageFireDrillFailure"->>'eventKey'), ''),
                   'startedByUserId', COALESCE(MIN(e."createdByUserId"::text), ''),
                   'startedAt', MIN(e."createdAt"),
                   'executionLogIds', jsonb_agg(e."_id" ORDER BY e."createdAt", e."_id"))
               FROM "OnCallDutyPolicyExecutionLog" e WHERE e."projectId" = $1
               AND e."testPageFireDrillMonitorId" = $2 AND e."testPageFireDrillId" IS NOT NULL
               AND e."deletedAt" IS NULL
               GROUP BY e."testPageFireDrillId" ORDER BY MIN(e."createdAt") DESC LIMIT 1"#,
        )
        .bind(project_id)
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.map(decode).transpose()
    }

    /// Marks the drill's runs as its own. A drill that started no run is kept nowhere: Node
    /// keeps a drill only on its runs.
    pub(super) async fn add_fire_drill_impl(
        &self,
        drill: FireDrillRecord,
    ) -> Result<(), DomainError> {
        let runs = ids_to_write(&drill.execution_log_ids)?;
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "testPageFireDrillId" = $2,
                   "testPageFireDrillMonitorId" = $3,
                   "testPageFireDrillFailure" = jsonb_build_object('eventKey', $4::text),
                   "createdByUserId" = COALESCE("createdByUserId", $5), "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&runs)
        .bind(id_to_write(&drill.id)?)
        .bind(id_to_write(&drill.monitor_id)?)
        .bind(&drill.event_key)
        .bind(optional_id(Some(&drill.started_by_user_id))?)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn get_execution_log_impl(
        &self,
        execution_log_id: &str,
    ) -> Result<Option<ExecutionLogRecord>, DomainError> {
        let Some(id) = uuid_of(execution_log_id) else {
            return Ok(None);
        };
        Ok(self
            .execution_logs(r#"e."_id" = $1"#, id)
            .await?
            .into_iter()
            .next())
    }

    pub(super) async fn list_execution_logs_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<ExecutionLogRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.execution_logs(r#"e."projectId" = $1"#, id).await
    }

    /// Writes the run as Node keeps it: the record it was started for (a test page stands in
    /// for an incident: `testPageRecordKind`), its repeats counted from one
    /// (`onCallPolicyExecutionRepeatCount`), when a run held for working hours starts
    /// paging (`pagingStartsAt`), and the workflow whose step started it - written once, as
    /// the run is created (`onCreatePermitted`).
    ///
    /// What whoever asked for a direct page wrote to the people it pages is written as the run is
    /// created too (`pageMessage`).
    ///
    /// The status it had is read in the same statement, so the record's feed hears once of a
    /// run that waited starting to page, and of how a run ended (`onUpdateSuccess`).
    pub(super) async fn upsert_execution_log_impl(
        &self,
        log: ExecutionLogRecord,
        page_message: Option<&str>,
    ) -> Result<(), DomainError> {
        let is_test_page = log.is_test_page || log.record_kind == TriggeredRecordKind::TestPage;
        let triggered = triggered_by_column(log.record_kind).filter(|_| !is_test_page);
        let (column, value) = match triggered {
            Some(column) => (format!(r#", "{column}""#), ", $18".to_string()),
            None => (String::new(), String::new()),
        };
        let sql = format!(
            r#"WITH "before" AS (
                   SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1
               )
               INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId",
                   "status", "statusMessage", "userNotificationEventType",
                   "lastExecutedEscalationRuleOrder", "lastExecutedEscalationRuleId",
                   "lastEscalationRuleExecutedAt", "executeNextEscalationRuleInMinutes",
                   "onCallPolicyExecutionRepeatCount", "pagingStartsAt", "acknowledgedByUserId",
                   "acknowledgedAt", "createdAt", "testPageRecordKind", "pageMessage",
                   "createdByUserId", "testPageWalksEscalation", "isObserverPage",
                   "triggeredByWorkflowId", "triggeredByWorkflowName", "testPageSeverityId",
                   "triggeredByUserId", "pageAgainNumber", "version", "createdByActorType", "updatedAt"{column})
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                   $19, $20, $21, $22, $23, $24, $25, $26, 1, '{SYSTEM_ACTOR}', now(){value})
               ON CONFLICT ("_id") DO UPDATE SET
                   "status" = CASE
                       WHEN "OnCallDutyPolicyExecutionLog"."acknowledgedAt" IS NOT NULL THEN "OnCallDutyPolicyExecutionLog"."status"
                       ELSE EXCLUDED."status"
                   END,
                   "onCallDutyPolicyId" = EXCLUDED."onCallDutyPolicyId",
                   "statusMessage" = CASE
                       WHEN "OnCallDutyPolicyExecutionLog"."acknowledgedAt" IS NOT NULL THEN "OnCallDutyPolicyExecutionLog"."statusMessage"
                       ELSE EXCLUDED."statusMessage"
                   END,
                   "lastExecutedEscalationRuleOrder" = EXCLUDED."lastExecutedEscalationRuleOrder",
                   "lastExecutedEscalationRuleId" = EXCLUDED."lastExecutedEscalationRuleId",
                   "lastEscalationRuleExecutedAt" = EXCLUDED."lastEscalationRuleExecutedAt",
                   "executeNextEscalationRuleInMinutes" = EXCLUDED."executeNextEscalationRuleInMinutes",
                   "onCallPolicyExecutionRepeatCount" = EXCLUDED."onCallPolicyExecutionRepeatCount",
                   "pagingStartsAt" = EXCLUDED."pagingStartsAt",
                   "acknowledgedByUserId" = COALESCE("OnCallDutyPolicyExecutionLog"."acknowledgedByUserId", EXCLUDED."acknowledgedByUserId"),
                   "acknowledgedAt" = COALESCE("OnCallDutyPolicyExecutionLog"."acknowledgedAt", EXCLUDED."acknowledgedAt"),
                   "createdByUserId" = EXCLUDED."createdByUserId",
                   "testPageRecordKind" = COALESCE(EXCLUDED."testPageRecordKind", "OnCallDutyPolicyExecutionLog"."testPageRecordKind"),
                   "testPageSeverityId" = COALESCE(EXCLUDED."testPageSeverityId", "OnCallDutyPolicyExecutionLog"."testPageSeverityId"),
                   "testPageWalksEscalation" = EXCLUDED."testPageWalksEscalation",
                   "isObserverPage" = EXCLUDED."isObserverPage",
                   "version" = "OnCallDutyPolicyExecutionLog"."version" + 1, "updatedAt" = now()
               RETURNING "status", (SELECT "status" FROM "before") AS "statusBefore""#
        );
        let test_page_record_kind = is_test_page.then(|| {
            log.test_page_record_kind
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Incident")
        });
        let test_page_severity_id = if is_test_page {
            optional_id(log.test_page_severity_id.as_deref())?
        } else {
            None
        };
        // A test page's title is kept as its message: it has no record that has one.
        let page_message = if is_test_page {
            Some(log.trigger_title.as_str())
        } else {
            page_message
        };
        let query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id_to_write(&log.id)?)
            .bind(id_to_write(&log.project_id)?)
            .bind(optional_id(Some(&log.on_call_duty_policy_id))?)
            .bind(status_text(log.status)?)
            .bind(fit(&log.status_message, 500))
            .bind(event_type_of(if is_test_page {
                TriggeredRecordKind::TestPage
            } else {
                log.record_kind
            }))
            .bind(log.last_executed_escalation_rule_order)
            .bind(optional_id(
                log.last_executed_escalation_rule_id.as_deref(),
            )?)
            .bind(log.last_escalation_rule_executed_at)
            .bind(i32::try_from(log.execute_next_escalation_rule_in_minutes).unwrap_or(i32::MAX))
            .bind(i32::try_from(log.executed_policy_repeats.saturating_add(1)).unwrap_or(i32::MAX))
            .bind(log.wait_until)
            .bind(optional_id(log.acknowledged_by_user_id.as_deref())?)
            .bind(log.acknowledged_at)
            .bind(log.created_at)
            .bind(test_page_record_kind)
            .bind(page_message.map(|message| fit(message, 500)))
            .bind(optional_id(Some(&log.record_id))?)
            .bind(optional_id(log.started_by_user_id.as_deref())?)
            .bind(log.walks_escalation)
            .bind(log.is_observer_page)
            .bind(optional_id(log.triggered_by_workflow_id.as_deref())?)
            .bind(
                log.triggered_by_workflow_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(|name| fit(name, 100)),
            )
            .bind(test_page_severity_id)
            .bind(optional_id(log.triggered_by_user_id.as_deref())?)
            .bind((log.page_again_number > 0).then_some(log.page_again_number));
        let written = query.fetch_one(&self.pool).await.map_err(failed)?;
        let status_before = written
            .try_get::<Option<String>, _>("statusBefore")
            .ok()
            .flatten();
        let status_now = written
            .try_get::<Option<String>, _>("status")
            .ok()
            .flatten();
        if status_before.is_none() && !is_test_page && log.started_by_user_id.is_some() {
            // Whoever asked for a page of people is who started its run, too: they are named
            // to whom it pages.
            sqlx::query(
                r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "triggeredByUserId" = "createdByUserId"
                   WHERE "_id" = $1"#,
            )
            .bind(id_to_write(&log.id)?)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        }
        if status_before.is_none()
            && !is_test_page
            && !log.on_call_duty_policy_id.trim().is_empty()
            && log.status != OnCallDutyPolicyStatus::Error
        {
            self.milestones().reach_in_background(
                log.project_id.clone(),
                ActivationMilestone::FirstOnCallPolicyExecuted,
                None,
            );
        }
        if is_test_page && log.acknowledged_at.is_some() {
            self.milestones().reach_in_background(
                log.project_id.clone(),
                ActivationMilestone::FirstTestPageAcknowledged,
                log.acknowledged_at,
            );
        }
        if let (Some(feed), Some(id)) = (&self.paging_feed, uuid_of(&log.id)) {
            feed.run_status_written(id, status_before.as_deref(), status_now.as_deref())
                .await;
        }
        Ok(())
    }

    pub(super) async fn tell_run_feed_impl(&self, run_id: &str, news: RunFeedNews) {
        if let (Some(feed), Some(id)) = (&self.paging_feed, uuid_of(run_id)) {
            feed.tell_run(id, news).await;
        }
    }

    pub(super) async fn recover_pending_initial_feed_entry_impl(
        &self,
        run_id: &str,
        pending: &crate::policy_runs::in_flight::StartedFeedPending,
    ) {
        if let (Some(feed), Some(id)) = (&self.paging_feed, uuid_of(run_id)) {
            feed.recover_pending_initial_feed_entry(id, pending).await;
        }
    }

    pub(super) async fn recover_started_feed_entry_for_escalation_impl(&self, run_id: &str) {
        if let (Some(feed), Some(id)) = (&self.paging_feed, uuid_of(run_id)) {
            feed.recover_started_feed_entry_for_escalation(id).await;
        }
    }

    /// Atomically transitions a due `Waiting` execution log to `Executing`, returning `true` iff
    /// this caller won the compare-and-set. The run keeps when it began to page
    /// (`claimWaitingRun`).
    pub(super) async fn claim_waiting_execution_impl(
        &self,
        execution_log_id: &str,
        now: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        let Some(id) = uuid_of(execution_log_id) else {
            return Ok(false);
        };
        let done = sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
                  SET "status" = 'Executing',
                      "pagingStartsAt" = $3,
                      "statusMessage" = $2,
                      "updatedAt" = now(),
                      "version" = "version" + 1
                WHERE "_id" = $1
                  AND "status" = 'Waiting'
                  AND "acknowledgedAt" IS NULL
                  AND "deletedAt" IS NULL
                  AND ("pagingStartsAt" IS NULL OR "pagingStartsAt" <= $3)"#,
        )
        .bind(id)
        .bind(fit(status_message, 500))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        if done.rows_affected() > 0 {
            if let Some(feed) = &self.paging_feed {
                feed.run_status_written(id, Some("Waiting"), Some("Executing"))
                    .await;
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// `claimEscalationAdvance`: one statement takes the run's next step, so of two workers
    /// only one advances it.
    pub(super) async fn claim_escalation_advance_impl(
        &self,
        execution_log_id: &str,
        expected_last_executed_at: Option<DateTime<Utc>>,
        new_last_executed_at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let Some(id) = uuid_of(execution_log_id) else {
            return Ok(false);
        };
        let done = sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "lastEscalationRuleExecutedAt" = $3,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Executing' AND "deletedAt" IS NULL
               AND "lastEscalationRuleExecutedAt" IS NOT DISTINCT FROM $2"#,
        )
        .bind(id)
        .bind(expected_last_executed_at)
        .bind(new_last_executed_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    pub(super) async fn give_back_escalation_advance_impl(
        &self,
        execution_log_id: &str,
        claimed_at: DateTime<Utc>,
        previous_last_executed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError> {
        let Some(id) = uuid_of(execution_log_id) else {
            return Ok(false);
        };
        let done = sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "lastEscalationRuleExecutedAt" = $3,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "lastEscalationRuleExecutedAt" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(claimed_at)
        .bind(previous_last_executed_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    /// One statement writes how far the run came, unless it ended or moved on meanwhile. The
    /// record's feed hears of how it ended, as from [`Self::upsert_execution_log_impl`].
    pub(super) async fn write_run_progress_impl(
        &self,
        log: &ExecutionLogRecord,
        from: &RunPlace,
    ) -> Result<bool, DomainError> {
        let Some(id) = uuid_of(&log.id) else {
            return Ok(false);
        };
        let status = status_text(log.status)?;
        let status_before = status_text(from.status)?;
        let done = sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = $2, "statusMessage" = $3,
                   "lastExecutedEscalationRuleOrder" = $4, "lastExecutedEscalationRuleId" = $5,
                   "lastEscalationRuleExecutedAt" = $6, "executeNextEscalationRuleInMinutes" = $7,
                   "onCallPolicyExecutionRepeatCount" = $8, "pagingStartsAt" = $9,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = $12 AND "deletedAt" IS NULL
               AND "lastExecutedEscalationRuleId" IS NOT DISTINCT FROM $10
               AND "lastEscalationRuleExecutedAt" IS NOT DISTINCT FROM $11"#,
        )
        .bind(id)
        .bind(&status)
        .bind(fit(&log.status_message, 500))
        .bind(log.last_executed_escalation_rule_order)
        .bind(optional_id(
            log.last_executed_escalation_rule_id.as_deref(),
        )?)
        .bind(log.last_escalation_rule_executed_at)
        .bind(i32::try_from(log.execute_next_escalation_rule_in_minutes).unwrap_or(i32::MAX))
        .bind(i32::try_from(log.executed_policy_repeats.saturating_add(1)).unwrap_or(i32::MAX))
        .bind(log.wait_until)
        .bind(optional_id(from.rule_id.as_deref())?)
        .bind(from.since)
        .bind(&status_before)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        let is_written = done.rows_affected() > 0;
        if let (true, Some(feed)) = (is_written, &self.paging_feed) {
            feed.run_status_written(id, Some(&status_before), Some(&status))
                .await;
        }
        Ok(is_written)
    }

    /// Adds a line to the run's timeline ([`insert_line_of_run`]), and tells the record's feed.
    pub(super) async fn add_execution_log_timeline_impl(
        &self,
        row: ExecutionLogTimelineRecord,
    ) -> Result<(), DomainError> {
        insert_line_of_run(&self.pool, &row).await?;
        self.tell_line_written(&row).await;
        Ok(())
    }

    async fn tell_line_written(&self, row: &ExecutionLogTimelineRecord) {
        if let (Some(feed), Some(id)) = (&self.paging_feed, uuid_of(&row.id)) {
            feed.step_created(id).await;
        }
    }

    pub(super) async fn set_execution_log_timeline_status_impl(
        &self,
        id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<(), DomainError> {
        let step_id = id_to_write(id)?;
        let before: Option<Option<String>> = sqlx::query_scalar(
            r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" AS t SET "status" = $2,
                   "statusMessage" = $3, "version" = t."version" + 1, "updatedAt" = now()
               FROM (SELECT "_id", "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
                     WHERE "_id" = $1 FOR UPDATE) AS before
               WHERE t."_id" = before."_id"
               RETURNING before."status""#,
        )
        .bind(step_id)
        .bind(fit(status, 100))
        .bind(fit(status_message, 500))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        if let (Some(feed), Some(before)) = (&self.paging_feed, before) {
            feed.step_status_written(step_id, Some(before.as_deref().unwrap_or_default()))
                .await;
        }
        Ok(())
    }

    pub(super) async fn list_execution_log_timelines_impl(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<ExecutionLogTimelineRecord>, DomainError> {
        let Some(id) = uuid_of(execution_log_id) else {
            return Ok(Vec::new());
        };
        let rows = self
            .all(
                r#"SELECT jsonb_build_object('id', t."_id", 'executionLogId', t."onCallDutyPolicyExecutionLogId",
                       'projectId', t."projectId", 'onCallDutyPolicyId', COALESCE(t."onCallDutyPolicyId"::text, ''),
                       'escalationRuleId', t."onCallDutyPolicyEscalationRuleId",
                       'escalationRuleOrder', t."escalationRuleOrder", 'alertedUserId', t."alertSentToUserId",
                       'teamId', t."userBelongsToTeamId", 'scheduleId', t."onCallDutyScheduleId",
                       'isNextInRotation', t."isNextInRotation",
                       'overridedByUserId', t."overridedByUserId",
                       'status', t."status", 'statusMessage', t."statusMessage",
                       'isSkipped', t."status" = 'Skipped', 'createdAt', t."createdAt")
                   FROM "OnCallDutyPolicyExecutionLogTimeline" t
                   WHERE t."onCallDutyPolicyExecutionLogId" = $1 AND t."deletedAt" IS NULL
                   ORDER BY t."createdAt", t.xmin::text::bigint, t."_id""#,
                id,
            )
            .await?;
        decode_all(rows)
    }

    pub(super) async fn get_user_on_call_log_impl(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogRecord>, DomainError> {
        let Some(id) = uuid_of(id) else {
            return Ok(None);
        };
        Ok(self
            .user_logs(r#"u."_id" = $1"#, &[id])
            .await?
            .into_iter()
            .next())
    }

    pub(super) async fn list_user_on_call_logs_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.user_logs(r#"u."projectId" = $1"#, &[id]).await
    }

    /// The person's pages in the run, and - a test page has no record - about its record.
    pub(super) async fn list_pages_of_person_impl(
        &self,
        run: &ExecutionLogRecord,
        user_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        let (Some(user), Some(run_id)) = (uuid_of(user_id), uuid_of(&run.id)) else {
            return Ok(Vec::new());
        };
        let record = triggered_by_column(run.record_kind)
            .filter(|_| !run.is_test_page)
            .zip(uuid_of(&run.record_id));
        match record {
            Some((column, record_id)) => {
                let filter = format!(
                    r#"u."userId" = $1 AND (u."onCallDutyPolicyExecutionLogId" = $2 OR u."{column}" = $3)"#
                );
                self.user_logs(&filter, &[user, run_id, record_id]).await
            }
            None => {
                self.user_logs(
                    r#"u."userId" = $1 AND u."onCallDutyPolicyExecutionLogId" = $2"#,
                    &[user, run_id],
                )
                .await
            }
        }
    }

    /// Writes a person's page. Node names, on each page, the line of the run that paged the
    /// person (`onCallDutyPolicyExecutionLogTimelineId`): the run's latest line about them that
    /// is not about a page they did not get, whose team, schedule and override the page names
    /// too, as Node writes both alike.
    pub(super) async fn upsert_user_on_call_log_impl(
        &self,
        log: UserOnCallLogRecord,
    ) -> Result<(), DomainError> {
        let status = status_text(log.status)?;
        let done = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "onCallDutyPolicyId",
                   "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage",
                   "userNotificationEventType", "triggeredByIncidentId", "triggeredByAlertId",
                   "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId",
                   "mergedIntoUserOnCallLogId", "acknowledgedAt", "acknowledgedByUserId",
                   "userBelongsToTeamId", "onCallDutyScheduleId", "overridedByUserId", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, $2, $3, e."onCallDutyPolicyId", e."_id",
                   (SELECT r."_id" FROM "OnCallDutyPolicyEscalationRule" r WHERE r."_id" = $5), t."_id",
                   $6, $11, e."userNotificationEventType", e."triggeredByIncidentId", e."triggeredByAlertId",
                   e."triggeredByIncidentEpisodeId", e."triggeredByAlertEpisodeId", $7, $8,
                   CASE WHEN $8::timestamptz IS NOT NULL THEN $3 END,
                   t."userBelongsToTeamId", t."onCallDutyScheduleId", t."overridedByUserId",
                   1, '{SYSTEM_ACTOR}', $9, $10
               FROM "OnCallDutyPolicyExecutionLog" e
               JOIN LATERAL (SELECT l."_id", l."userBelongsToTeamId", l."onCallDutyScheduleId",
                       l."overridedByUserId"
                   FROM "OnCallDutyPolicyExecutionLogTimeline" l
                   WHERE l."onCallDutyPolicyExecutionLogId" = e."_id"
                   AND (l."alertSentToUserId" = $3 OR l."alertSentToUserId" IS NULL)
                   ORDER BY (l."alertSentToUserId" = $3) DESC NULLS LAST,
                       (l."status" = 'Skipped'), l."createdAt" DESC, l.xmin::text::bigint DESC,
                       l."_id" DESC
                   LIMIT 1) t ON true
               WHERE e."_id" = $4
               ON CONFLICT ("_id") DO UPDATE SET "status" = EXCLUDED."status",
                   "statusMessage" = EXCLUDED."statusMessage",
                   "mergedIntoUserOnCallLogId" = EXCLUDED."mergedIntoUserOnCallLogId",
                   "acknowledgedAt" = EXCLUDED."acknowledgedAt",
                   "acknowledgedByUserId" = EXCLUDED."acknowledgedByUserId",
                   "version" = "UserOnCallLog"."version" + 1, "updatedAt" = EXCLUDED."updatedAt""#
        )))
        .bind(id_to_write(&log.id)?)
        .bind(id_to_write(&log.project_id)?)
        .bind(id_to_write(&log.user_id)?)
        .bind(id_to_write(&log.execution_log_id)?)
        .bind(log.escalation_rule_id.as_deref().and_then(uuid_of))
        .bind(fit(&status, 100))
        .bind(optional_id(log.merged_into_user_on_call_log_id.as_deref())?)
        .bind(log.acknowledged_at.or(log.seen_at))
        .bind(log.created_at)
        .bind(log.updated_at)
        .bind(fit(log.status_message.as_deref().unwrap_or(&status), 500))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        if done.rows_affected() == 0 {
            return Err(DomainError::BadData(
                "A page is written after the line of its run that pages the person.".to_string(),
            ));
        }
        Ok(())
    }

    pub(super) async fn get_user_on_call_log_timeline_impl(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogTimelineRecord>, DomainError> {
        let Some(id) = uuid_of(id) else {
            return Ok(None);
        };
        Ok(self
            .user_log_timelines(r#"t."_id" = $1"#, id)
            .await?
            .into_iter()
            .next())
    }

    pub(super) async fn list_user_on_call_log_timelines_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserOnCallLogTimelineRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.user_log_timelines(r#"t."projectId" = $1"#, id).await
    }

    /// Writes one notification of a page, naming what its page names (the run, the run's
    /// line, the record, the event), as Node's rows do. Which method it went out on is the
    /// method's own row (`userCallId`...), which this does not name.
    pub(super) async fn upsert_user_on_call_log_timeline_impl(
        &self,
        row: UserOnCallLogTimelineRecord,
    ) -> Result<(), DomainError> {
        let notification_id = id_to_write(&row.id)?;
        let written: Option<(bool, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"WITH "before" AS (SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1)
               INSERT INTO "UserOnCallLogTimeline" ("_id", "projectId", "userId", "userNotificationLogId",
                   "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
                   "onCallDutyPolicyExecutionLogTimelineId", "onCallDutyPolicyEscalationRuleId",
                   "userNotificationEventType", "triggeredByIncidentId", "triggeredByAlertId",
                   "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId",
                   "userBelongsToTeamId", "status", "statusMessage", "isAcknowledged",
                   "acknowledgedAt", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, $2, $3, u."_id", u."onCallDutyPolicyId", $9,
                   u."onCallDutyPolicyExecutionLogTimelineId", u."onCallDutyPolicyEscalationRuleId",
                   u."userNotificationEventType", u."triggeredByIncidentId", u."triggeredByAlertId",
                   u."triggeredByIncidentEpisodeId", u."triggeredByAlertEpisodeId",
                   u."userBelongsToTeamId", $5, $6, $7::timestamptz IS NOT NULL, $7, 1,
                   '{SYSTEM_ACTOR}', $8, $8
               FROM "UserOnCallLog" u WHERE u."_id" = $4
               ON CONFLICT ("_id") DO UPDATE SET "status" = EXCLUDED."status",
                   "statusMessage" = EXCLUDED."statusMessage",
                   "isAcknowledged" = EXCLUDED."isAcknowledged",
                   "acknowledgedAt" = EXCLUDED."acknowledgedAt",
                   "version" = "UserOnCallLogTimeline"."version" + 1, "updatedAt" = now()
               RETURNING (xmax = 0), (SELECT "status" FROM "before")"#
        )))
        .bind(notification_id)
        .bind(id_to_write(&row.project_id)?)
        .bind(id_to_write(&row.user_id)?)
        .bind(id_to_write(&row.user_on_call_log_id)?)
        .bind(fit(&row.status, 100))
        .bind(fit(&row.status_message, 500))
        .bind(row.acknowledged_at)
        .bind(row.created_at)
        .bind(id_to_write(&row.execution_log_id)?)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some((is_new, status_before)) = written else {
            return Err(DomainError::BadData(
                "A notification is written after the page it is part of.".to_string(),
            ));
        };
        if is_notification_delivered_status(&row.status) {
            self.milestones().reach_in_background(
                row.project_id.clone(),
                ActivationMilestone::FirstNotificationDelivered,
                None,
            );
        }
        if let Some(feed) = &self.paging_feed {
            if is_new {
                feed.notifications_created(&[notification_id]).await;
            } else {
                feed.notification_status_written(
                    notification_id,
                    &fit(&row.status, 100),
                    status_before.as_deref(),
                )
                .await;
            }
        }
        Ok(())
    }

    pub(super) async fn claim_user_on_call_log_timeline_acknowledge_impl(
        &self,
        id: &str,
        from_statuses: &[&str],
        acknowledged_at: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        let Some(row_id) = uuid_of(id) else {
            return Ok(false);
        };
        let allowed: Vec<String> = from_statuses.iter().map(|s| (*s).to_string()).collect();
        let claimed_project: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "UserOnCallLogTimeline"
               SET "status" = 'Acknowledged',
                   "statusMessage" = $3,
                   "isAcknowledged" = true,
                   "acknowledgedAt" = $4,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "status" = ANY($2)
               RETURNING "projectId""#,
        )
        .bind(row_id)
        .bind(&allowed)
        .bind(status_message)
        .bind(acknowledged_at)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let claimed = claimed_project.is_some();
        if let Some(pid) = claimed_project {
            self.milestones().reach_in_background(
                pid.to_string(),
                ActivationMilestone::FirstNotificationDelivered,
                None,
            );
        }
        if let (true, Some(feed)) = (claimed, &self.paging_feed) {
            feed.notification_status_written(row_id, "Acknowledged", None)
                .await;
        }
        Ok(claimed)
    }

    pub(super) async fn transition_user_on_call_log_timelines_status_impl(
        &self,
        user_on_call_log_id: &str,
        from_statuses: &[&str],
        to_status: &str,
        status_message: &str,
    ) -> Result<u64, DomainError> {
        let Some(log_id) = uuid_of(user_on_call_log_id) else {
            return Ok(0);
        };
        let to = (to_status, status_message);
        let written = move_notifications(&self.pool, &[log_id], from_statuses, to).await?;
        self.tell_notifications_moved(&written, to_status).await;
        Ok(written.len() as u64)
    }

    async fn tell_notifications_moved(&self, moved: &[MovedNotification], to_status: &str) {
        if is_notification_delivered_status(to_status) {
            let milestones = self.milestones();
            for (_, pid, _) in moved {
                milestones.reach_in_background(
                    pid.to_string(),
                    ActivationMilestone::FirstNotificationDelivered,
                    None,
                );
            }
        }
        if let Some(feed) = &self.paging_feed {
            for (id, _, before) in moved {
                feed.notification_status_written(*id, to_status, before.as_deref())
                    .await;
            }
        }
    }

    /// Writes in one transaction that a person passes `pages` of theirs on: a page that says so
    /// while its run waits for its person, or the other way round, would hold the next level back
    /// for the whole wait (#17760). The record's feed hears of it once it is written.
    pub(super) async fn pass_pages_on_impl(
        &self,
        line: ExecutionLogTimelineRecord,
        pages: Vec<UserOnCallLogRecord>,
    ) -> Result<(), DomainError> {
        let ids = pages
            .iter()
            .map(|page| id_to_write(&page.id))
            .collect::<Result<Vec<_>, _>>()?;
        let status = status_text(UserNotificationExecutionStatus::PassedOn)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        insert_line_of_run(&mut *tx, &line).await?;
        sqlx::query(
            r#"UPDATE "UserOnCallLog" SET "status" = $2, "statusMessage" = $3, "updatedAt" = $4,
                   "version" = "version" + 1
               WHERE "_id" = ANY($1)"#,
        )
        .bind(&ids)
        .bind(&status)
        .bind(&line.status_message)
        .bind(line.created_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let to = ("Passed On", line.status_message.as_str());
        let moved = move_notifications(&mut *tx, &ids, &PASS_ON_MOVES_ON_FROM, to).await?;
        tx.commit().await.map_err(failed)?;
        self.tell_line_written(&line).await;
        self.tell_notifications_moved(&moved, "Passed On").await;
        Ok(())
    }

    pub(super) async fn resolve_user_display_names_impl(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        let Some(project_uuid) = uuid_of(project_id) else {
            return Ok(HashMap::new());
        };
        let uuids: Vec<Uuid> = user_ids.iter().filter_map(|s| uuid_of(s)).collect();
        if uuids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT DISTINCT u."_id",
                      COALESCE(NULLIF(btrim(u."name"), ''), NULLIF(btrim(u."email"), ''), '')
               FROM "User" u
               INNER JOIN "TeamMember" tm
                 ON tm."userId" = u."_id"
                AND tm."projectId" = $2
                AND tm."hasAcceptedInvitation" = TRUE
                AND tm."deletedAt" IS NULL
               WHERE u."_id" = ANY($1)
                 AND u."deletedAt" IS NULL"#,
        )
        .bind(&uuids)
        .bind(project_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(rows
            .into_iter()
            .filter(|(_, name)| !name.is_empty())
            .map(|(id, name)| (id.to_string().to_lowercase(), name))
            .collect())
    }

    pub(super) async fn read_people_impl(
        &self,
        user_ids: &[String],
    ) -> Result<HashMap<String, PersonInWords>, DomainError> {
        let ids: Vec<Uuid> = user_ids.iter().filter_map(|id| uuid_of(id)).collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", COALESCE(NULLIF(btrim("name"), ''), NULLIF(btrim("email"), '')),
                      NULLIF(btrim("timezone"), '')
               FROM "User" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(rows
            .into_iter()
            .map(|(id, name, timezone)| (id.to_string(), PersonInWords { name, timezone }))
            .collect())
    }

    pub(super) async fn resolve_user_profiles_impl(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, UserProfileSummary>, DomainError> {
        let Some(project_uuid) = uuid_of(project_id) else {
            return Ok(HashMap::new());
        };
        let uuids: Vec<Uuid> = user_ids.iter().filter_map(|s| uuid_of(s)).collect();
        if uuids.is_empty() {
            return Ok(HashMap::new());
        }
        type UserProfileQueryRow = (Uuid, Option<String>, Option<String>, Option<Uuid>);
        let rows: Vec<UserProfileQueryRow> = sqlx::query_as(
            r#"SELECT DISTINCT u."_id", u."name", u."email", u."profilePictureId"
               FROM "User" u
               INNER JOIN "TeamMember" tm
                 ON tm."userId" = u."_id"
                AND tm."projectId" = $2
                AND tm."hasAcceptedInvitation" = TRUE
                AND tm."deletedAt" IS NULL
               WHERE u."_id" = ANY($1)
                 AND u."deletedAt" IS NULL"#,
        )
        .bind(&uuids)
        .bind(project_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(rows
            .into_iter()
            .map(|(id, name, email, pic)| {
                let id_str = id.to_string().to_lowercase();
                (
                    id_str.clone(),
                    UserProfileSummary {
                        id: id_str,
                        name: name.filter(|s| !s.trim().is_empty()),
                        email: email.filter(|s| !s.trim().is_empty()),
                        profile_picture_id: pic.map(|u| u.to_string().to_lowercase()),
                    },
                )
            })
            .collect())
    }

    pub(super) async fn find_accepted_project_member_ids_impl(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<Option<HashSet<String>>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Some(HashSet::new()));
        };
        let ids: Vec<Uuid> = user_ids.iter().filter_map(|id| uuid_of(id)).collect();
        if ids.is_empty() {
            return Ok(Some(HashSet::new()));
        }
        let found: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1
                 AND "userId" = ANY($2)
                 AND "hasAcceptedInvitation" = TRUE
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(Some(
            found
                .into_iter()
                .map(|id| id.to_string().to_lowercase())
                .collect(),
        ))
    }

    pub(super) async fn acknowledge_triggered_record_impl(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let (Some(proj_uuid), Some(rec_uuid), Some(user_uuid)) =
            (uuid_of(project_id), uuid_of(record_id), uuid_of(user_id))
        else {
            return Ok(false);
        };
        let (
            record_table,
            state_table,
            current_col,
            timeline_table,
            record_fk_col,
            timeline_state_col,
            triggered_col,
        ) = match record_kind {
            TriggeredRecordKind::Incident => (
                "Incident",
                "IncidentState",
                "currentIncidentStateId",
                "IncidentStateTimeline",
                "incidentId",
                "incidentStateId",
                "triggeredByIncidentId",
            ),
            TriggeredRecordKind::Alert => (
                "Alert",
                "AlertState",
                "currentAlertStateId",
                "AlertStateTimeline",
                "alertId",
                "alertStateId",
                "triggeredByAlertId",
            ),
            TriggeredRecordKind::IncidentEpisode => (
                "IncidentEpisode",
                "IncidentState",
                "currentIncidentStateId",
                "IncidentEpisodeStateTimeline",
                "incidentEpisodeId",
                "incidentStateId",
                "triggeredByIncidentEpisodeId",
            ),
            TriggeredRecordKind::AlertEpisode => (
                "AlertEpisode",
                "AlertState",
                "currentAlertStateId",
                "AlertEpisodeStateTimeline",
                "alertEpisodeId",
                "alertStateId",
                "triggeredByAlertEpisodeId",
            ),
            TriggeredRecordKind::TestPage => return Ok(false),
        };

        let mut tx = self.begin().await?;
        let cur_state_sql = format!(
            r#"SELECT "{current_col}" FROM "{record_table}"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               FOR UPDATE"#
        );
        let cur_state: Option<Option<Uuid>> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(cur_state_sql))
                .bind(rec_uuid)
                .bind(proj_uuid)
                .fetch_optional(&mut *tx)
                .await
                .map_err(failed)?;
        let Some(cur_state_id) = cur_state else {
            tx.rollback().await.map_err(failed)?;
            return Ok(false);
        };

        // Load project states to find the acknowledged state and verify current state < ack order.
        let states_sql = format!(
            r#"SELECT "_id", COALESCE("order", 0), COALESCE("isAcknowledgedState", FALSE), COALESCE("isResolvedState", FALSE)
               FROM "{state_table}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY COALESCE("order", 0) ASC, "_id" ASC"#
        );
        let state_rows: Vec<(Uuid, i32, bool, bool)> =
            sqlx::query_as(sqlx::AssertSqlSafe(states_sql))
                .bind(proj_uuid)
                .fetch_all(&mut *tx)
                .await
                .map_err(failed)?;
        let Some((ack_state_id, ack_order, _, _)) =
            state_rows.iter().find(|(_, _, is_ack, _)| *is_ack).copied()
        else {
            tx.rollback().await.map_err(failed)?;
            return Ok(false);
        };
        if let Some(cur_id) = cur_state_id {
            if let Some((_, cur_order, cur_is_ack, cur_is_res)) =
                state_rows.iter().find(|(sid, _, _, _)| *sid == cur_id)
            {
                if *cur_is_ack || *cur_is_res || *cur_order >= ack_order {
                    tx.rollback().await.map_err(failed)?;
                    return Ok(false);
                }
            }
        }

        // Close any open state timeline row for this record.
        let close_tl_sql = format!(
            r#"UPDATE "{timeline_table}"
               SET "endsAt" = $2, "updatedAt" = now(), "version" = "version" + 1
               WHERE "{record_fk_col}" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#
        );
        sqlx::query(sqlx::AssertSqlSafe(close_tl_sql))
            .bind(rec_uuid)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        // Insert the acknowledged state timeline row as the acknowledging user.
        let insert_tl_sql = format!(
            r#"INSERT INTO "{timeline_table}" (
                   "_id", "projectId", "{record_fk_col}", "{timeline_state_col}",
                   "createdByUserId", "startsAt", "isOwnerNotified",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, $4,
                   $5, $6, FALSE,
                   1, 'User', now(), now()
               )"#
        );
        sqlx::query(sqlx::AssertSqlSafe(insert_tl_sql))
            .bind(Uuid::new_v4())
            .bind(proj_uuid)
            .bind(rec_uuid)
            .bind(ack_state_id)
            .bind(user_uuid)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        // Advance the record's current state column.
        let update_rec_sql = format!(
            r#"UPDATE "{record_table}"
               SET "{current_col}" = $2, "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        sqlx::query(sqlx::AssertSqlSafe(update_rec_sql))
            .bind(rec_uuid)
            .bind(ack_state_id)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        // Start acknowledgement timeout clocks for policies on this record that configure one.
        let start_clock_sql = format!(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" AS log
               SET "acknowledgementTimeoutStartedAt" = COALESCE(log."acknowledgementTimeoutStartedAt", $2),
                   "version" = log."version" + 1,
                   "updatedAt" = now()
               FROM "OnCallDutyPolicy" AS pol
               WHERE log."{triggered_col}" = $1
                 AND log."onCallDutyPolicyId" = pol."_id"
                 AND log."deletedAt" IS NULL
                 AND pol."deletedAt" IS NULL
                 AND COALESCE(pol."isArchived", FALSE) = FALSE
                 AND COALESCE(log."isObserverPage", FALSE) = FALSE
                 AND pol."acknowledgementTimeoutInMinutes" IS NOT NULL
                 AND pol."acknowledgementTimeoutInMinutes" > 0
                 AND log."acknowledgementTimeoutStartedAt" IS NULL"#
        );
        sqlx::query(sqlx::AssertSqlSafe(start_clock_sql))
            .bind(rec_uuid)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        // Answer open person pages (and hand-started pages) of this user on this record.
        let answer_person_sql = format!(
            r#"UPDATE "UserOnCallLog"
               SET "status" = 'Completed',
                   "acknowledgedAt" = COALESCE("acknowledgedAt", $3),
                   "acknowledgedByUserId" = COALESCE("acknowledgedByUserId", $2),
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "{triggered_col}" = $1
                 AND "userId" = $2
                 AND "deletedAt" IS NULL
                 AND "status" IN ('Scheduled', 'Started', 'Executing', 'Already Paged')"#
        );
        sqlx::query(sqlx::AssertSqlSafe(answer_person_sql))
            .bind(rec_uuid)
            .bind(user_uuid)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        tx.commit().await.map_err(failed)?;
        if matches!(
            record_kind,
            TriggeredRecordKind::Incident | TriggeredRecordKind::Alert
        ) {
            self.milestones().reach_in_background(
                proj_uuid.to_string(),
                ActivationMilestone::FirstIncidentOrAlertAcknowledged,
                Some(at),
            );
        }
        Ok(true)
    }

    pub(super) async fn is_triggered_record_taken_impl(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        goes_on_until_answered: bool,
    ) -> Result<bool, DomainError> {
        let kind = match record_kind {
            TriggeredRecordKind::Incident => PendingRecordKind::Incident,
            TriggeredRecordKind::Alert => PendingRecordKind::Alert,
            TriggeredRecordKind::IncidentEpisode => PendingRecordKind::IncidentEpisode,
            TriggeredRecordKind::AlertEpisode => PendingRecordKind::AlertEpisode,
            TriggeredRecordKind::TestPage => return Ok(false),
        };
        let (Some(project_id), Some(record_id)) = (uuid_of(project_id), uuid_of(record_id)) else {
            return Ok(false);
        };
        let stage = read_record_lifecycle_state(&self.pool, project_id, kind, record_id).await?;
        Ok(match stage {
            RecordLifecycleState::Open => false,
            RecordLifecycleState::Acknowledged => !goes_on_until_answered,
            RecordLifecycleState::Resolved | RecordLifecycleState::Deleted => true,
        })
    }

    pub(super) async fn start_ack_timeout_on_page_acknowledged_impl(
        &self,
        execution_log_id: &str,
        acknowledged_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let Some(exec_uuid) = uuid_of(execution_log_id) else {
            return Ok(());
        };
        start_clock_of_answered_run(&self.pool, exec_uuid, acknowledged_at).await
    }

    pub(super) async fn record_first_paged_at_impl(
        &self,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let Some(rec_uuid) = uuid_of(record_id) else {
            return Ok(());
        };
        let table_name = match record_kind {
            TriggeredRecordKind::Incident => "Incident",
            TriggeredRecordKind::Alert => "Alert",
            TriggeredRecordKind::IncidentEpisode => "IncidentEpisode",
            TriggeredRecordKind::AlertEpisode => "AlertEpisode",
            TriggeredRecordKind::TestPage => return Ok(()),
        };
        let sql = format!(
            r#"UPDATE "{table_name}"
               SET "firstPagedAt" = $2,
                   "updatedAt" = now()
               WHERE "_id" = $1
                 AND "firstPagedAt" IS NULL
                 AND "deletedAt" IS NULL"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(rec_uuid)
            .bind(at)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn list_user_projects_with_on_call_policies_impl(
        &self,
        user_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let Some(uid) = uuid_of(user_id) else {
            return Ok(Vec::new());
        };
        let rows: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT tm."projectId"
               FROM "TeamMember" tm
               INNER JOIN "Project" p ON p."_id" = tm."projectId" AND p."deletedAt" IS NULL
               WHERE tm."userId" = $1
                 AND tm."hasAcceptedInvitation" = TRUE
                 AND tm."deletedAt" IS NULL
               ORDER BY tm."projectId" ASC"#,
        )
        .bind(uid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(rows
            .into_iter()
            .map(|id| id.to_string().to_lowercase())
            .collect())
    }
}

/// Adds a line to a run's timeline, naming the run's record and event, as each of Node's lines
/// does, and the team, schedule and override that sent the page to its person, when one did -
/// each only while it is there. A skipped level is a line whose status is `Skipped`.
async fn insert_line_of_run(
    executor: impl sqlx::PgExecutor<'_>,
    row: &ExecutionLogTimelineRecord,
) -> Result<(), DomainError> {
    let rule_name = row.escalation_rule_id.as_deref().and_then(uuid_of);
    sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId",
                   "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
                   "onCallDutyPolicyEscalationRuleId", "escalationRuleOrder", "escalationRuleName",
                   "alertSentToUserId", "status", "statusMessage", "userNotificationEventType",
                   "triggeredByIncidentId", "triggeredByAlertId", "triggeredByIncidentEpisodeId",
                   "triggeredByAlertEpisodeId", "userBelongsToTeamId", "onCallDutyScheduleId",
                   "overridedByUserId", "isNextInRotation", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               SELECT $1, $2, $3, e."_id", (SELECT r."_id" FROM "OnCallDutyPolicyEscalationRule" r WHERE r."_id" = $5),
                   $6, (SELECT r."name" FROM "OnCallDutyPolicyEscalationRule" r WHERE r."_id" = $5),
                   $7, $8, $9, e."userNotificationEventType", e."triggeredByIncidentId",
                   e."triggeredByAlertId", e."triggeredByIncidentEpisodeId", e."triggeredByAlertEpisodeId",
                   (SELECT tm."_id" FROM "Team" tm WHERE tm."_id" = $11),
                   (SELECT s."_id" FROM "OnCallDutyPolicySchedule" s WHERE s."_id" = $12),
                   (SELECT u."_id" FROM "User" u WHERE u."_id" = $13),
                   $14, 1, '{SYSTEM_ACTOR}', $10, $10
               FROM "OnCallDutyPolicyExecutionLog" e WHERE e."_id" = $4"#
        )))
        .bind(id_to_write(&row.id)?)
        .bind(id_to_write(&row.project_id)?)
        .bind(optional_id(Some(&row.on_call_duty_policy_id))?)
        .bind(id_to_write(&row.execution_log_id)?)
        .bind(rule_name)
        .bind(row.escalation_rule_order)
        .bind(optional_id(row.alerted_user_id.as_deref())?)
        .bind(fit(if row.is_skipped { "Skipped" } else { &row.status }, 100))
        .bind(fit(&row.status_message, 500))
        .bind(row.created_at)
        .bind(optional_id(row.team_id.as_deref())?)
        .bind(optional_id(row.schedule_id.as_deref())?)
        .bind(optional_id(row.overrided_by_user_id.as_deref())?)
        .bind(row.is_next_in_rotation)
    .execute(executor)
    .await
    .map_err(failed)?;
    Ok(())
}

/// A notification that moved on: its id, its project, and the status it had.
type MovedNotification = (Uuid, Uuid, Option<String>);

/// Moves the notifications of `pages` that are in one of `from_statuses` to a status, with what
/// is said of it (`to`).
async fn move_notifications(
    executor: impl sqlx::PgExecutor<'_>,
    pages: &[Uuid],
    from_statuses: &[&str],
    to: (&str, &str),
) -> Result<Vec<MovedNotification>, DomainError> {
    let allowed: Vec<String> = from_statuses.iter().map(|s| (*s).to_string()).collect();
    let (to_status, status_message) = to;
    sqlx::query_as(
        r#"UPDATE "UserOnCallLogTimeline" AS t
           SET "status" = $3,
               "statusMessage" = $4,
               "version" = t."version" + 1,
               "updatedAt" = now()
           FROM (SELECT "_id", "status" FROM "UserOnCallLogTimeline"
                 WHERE "userNotificationLogId" = ANY($1) AND "deletedAt" IS NULL
                   AND "status" = ANY($2)
                 FOR UPDATE) AS before
           WHERE t."_id" = before."_id"
           RETURNING t."_id", t."projectId", before."status""#,
    )
    .bind(pages)
    .bind(&allowed)
    .bind(to_status)
    .bind(status_message)
    .fetch_all(executor)
    .await
    .map_err(failed)
}

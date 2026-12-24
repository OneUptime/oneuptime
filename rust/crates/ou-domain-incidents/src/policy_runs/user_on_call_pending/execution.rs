//! Per-log execution, merged-page settlement, rule evaluation, and zero-rule fallback.

use super::*;
use crate::paging_feed::run_text::PAGE_NAMES_NO_RECORD_MESSAGE;

async fn complete_pending_log(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    message: &str,
    clear_backoff: bool,
    report: &mut UserOnCallPendingReport,
) {
    if update_user_on_call_log_status(deps, ctx.log_id, UserOnCallPageStatus::Completed, message)
        .await
        .is_ok()
    {
        report.completed = report.completed.saturating_add(1);
        if clear_backoff {
            forget_failures(deps, ctx).await;
        }
    }
}

/// Forgets that earlier tries failed, once one did not.
async fn forget_failures(deps: &UserOnCallPendingDeps<'_>, ctx: &PendingLogCtx) {
    if ctx.failed_before {
        let _ = deps.cache.delete(&failure_key(ctx.log_id)).await;
    }
}

/// Whether the last try failed, and it is not time for the next one yet.
fn is_in_retry_backoff(failure: &str, now: DateTime<Utc>) -> bool {
    serde_json::from_str::<LogFailureBackoff>(failure)
        .is_ok_and(|failure| now.timestamp_millis() < failure.retry_at - 30_000)
}

/// Steps 3 & 4: verify accepted project membership and short-circuit test pages.
/// Returns `true` when processing should continue.
async fn check_membership_and_test_page(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    report: &mut UserOnCallPendingReport,
) -> bool {
    // 3. Project membership check (`TeamMember.hasAcceptedInvitation = TRUE`).
    //    NEVER treat a transient DB error as "removed from project" (`#14414` Finding 4c).
    let is_member: bool = match sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(ctx.project_id)
    .bind(ctx.user_id)
    .fetch_one(deps.pool)
    .await
    {
        Ok(flag) => flag,
        Err(err) => {
            record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
            return false;
        }
    };
    if !is_member {
        complete_pending_log(
            deps,
            ctx,
            "Execution stopped because this user is no longer a member of the project.",
            true,
            report,
        )
        .await;
        return false;
    }

    // 4. Test page check.
    let is_test_page =
        ctx.event_type.eq_ignore_ascii_case("Test Page") || ctx.test_page_kind.is_some();
    if is_test_page {
        complete_pending_log(
            deps,
            ctx,
            "Test page notification rules executed.",
            true,
            report,
        )
        .await;
        return false;
    }

    true
}

/// Step 5: confirm the target record exists and is still active for this page.
async fn resolve_active_record(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    report: &mut UserOnCallPendingReport,
) -> Option<(PendingRecordKind, Uuid)> {
    let Some((record_kind, record_id)) = ctx.record_ref() else {
        complete_pending_log(
            deps,
            ctx,
            PAGE_NAMES_NO_RECORD_MESSAGE,
            false,
            report,
        )
        .await;
        return None;
    };

    let lifecycle = match read_record_lifecycle_state(
        deps.pool,
        ctx.project_id,
        record_kind,
        record_id,
    )
    .await
    {
        Ok(st) => st,
        Err(err) => {
            record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
            return None;
        }
    };

    let ends_only_by_answer = ctx.ends_only_by_answer();
    match lifecycle {
        RecordLifecycleState::Deleted => {
            let msg = format!(
                "Execution completed because {} is deleted.",
                record_kind.noun()
            );
            complete_pending_log(deps, ctx, &msg, true, report).await;
            None
        }
        RecordLifecycleState::Resolved => {
            let msg = format!(
                "Execution completed because {} is already resolved.",
                record_kind.noun()
            );
            complete_pending_log(deps, ctx, &msg, true, report).await;
            None
        }
        RecordLifecycleState::Acknowledged => {
            if !ends_only_by_answer || ctx.run_acknowledged_at.is_some() {
                let msg = format!(
                    "Execution completed because {} is already acknowledged.",
                    record_kind.noun()
                );
                complete_pending_log(deps, ctx, &msg, true, report).await;
                return None;
            }
            Some((record_kind, record_id))
        }
        RecordLifecycleState::Open => {
            if ends_only_by_answer && ctx.run_acknowledged_at.is_some() {
                complete_pending_log(
                    deps,
                    ctx,
                    "Execution completed because this page is already acknowledged.",
                    true,
                    report,
                )
                .await;
                return None;
            }
            Some((record_kind, record_id))
        }
    }
}

/// Step 6: resolve `Already Paged` merged pages via `evaluate_merged_page_standing`.
/// Returns `true` when this log should proceed to rule evaluation.
async fn resolve_already_paged_merge(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &mut PendingLogCtx,
    record_id: Uuid,
    report: &mut UserOnCallPendingReport,
) -> bool {
    if ctx.status_str != UserOnCallPageStatus::AlreadyPaged.as_str() {
        return true;
    }

    let cover_record = match ctx.merged_into_id {
        Some(cover_id) => load_cover_page_record(deps.pool, cover_id, record_id).await,
        None => None,
    };
    let reading = evaluate_merged_page_standing(cover_record.as_ref(), ctx.policy_id.is_none());
    match reading.standing {
        OnCallMergedPageStanding::Waits => {
            report.skipped = report.skipped.saturating_add(1);
            false
        }
        OnCallMergedPageStanding::Answered => {
            let ack_at = reading.acknowledged_at.unwrap_or(ctx.now);
            if let Err(err) = sqlx::query(
                r#"UPDATE "UserOnCallLog"
                   SET "status" = $2,
                       "statusMessage" = 'Acknowledged via covering on-call page.',
                       "acknowledgedAt" = COALESCE("acknowledgedAt", $3),
                       "acknowledgedByUserId" = COALESCE("acknowledgedByUserId", "userId"),
                       "version" = "version" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(ctx.log_id)
            .bind(UserOnCallPageStatus::Completed.as_str())
            .bind(ack_at)
            .execute(deps.pool)
            .await
            {
                tracing::error!(
                    log_id = %ctx.log_id,
                    error = %err,
                    "Failed marking merged UserOnCallLog as acknowledged"
                );
                report.failed = report.failed.saturating_add(1);
                return false;
            }
            let acknowledged: Result<Option<Option<String>>, sqlx::Error> = sqlx::query_scalar(
                r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" AS t
                   SET "status" = 'Successfully Acknowledged',
                       "acknowledgedAt" = COALESCE(t."acknowledgedAt", $2),
                       "isAcknowledged" = TRUE,
                       "version" = t."version" + 1,
                       "updatedAt" = NOW()
                   FROM (SELECT "_id", "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
                         WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE) AS before
                   WHERE t."_id" = before."_id"
                   RETURNING before."status""#,
            )
            .bind(ctx.exec_tl_id)
            .bind(ack_at)
            .fetch_optional(deps.pool)
            .await;
            if let (Ok(Some(before)), Some(feed)) = (&acknowledged, deps.dispatcher.paging_feed()) {
                feed.step_status_written(
                    ctx.exec_tl_id,
                    Some(before.as_deref().unwrap_or_default()),
                )
                .await;
            }
            if let Err(err) = acknowledged {
                tracing::error!(
                    log_id = %ctx.log_id,
                    timeline_id = %ctx.exec_tl_id,
                    error = %err,
                    "Failed marking execution log timeline as acknowledged for merged page"
                );
                report.failed = report.failed.saturating_add(1);
                return false;
            }
            report.merged_settled = report.merged_settled.saturating_add(1);
            forget_failures(deps, ctx).await;
            false
        }
        OnCallMergedPageStanding::TakesOver => {
            for (k, ms) in reading.claims_to_import {
                let iso = DateTime::from_timestamp_millis(ms)
                    .unwrap_or(ctx.now)
                    .to_rfc3339();
                ctx.executed_map.entry(k).or_insert(iso);
            }
            let merged_json: Value = Value::Object(
                ctx.executed_map
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect(),
            );
            let take_over_msg = reading
                .take_over_message
                .unwrap_or_else(|| "Covering page ended; paging now.".to_string());
            if let Err(err) = sqlx::query(
                r#"UPDATE "UserOnCallLog"
                   SET "status" = $2,
                       "statusMessage" = $3,
                       "executedNotificationRules" = $4,
                       "mergedIntoUserOnCallLogId" = NULL,
                       "version" = "version" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(ctx.log_id)
            .bind(UserOnCallPageStatus::Executing.as_str())
            .bind(&take_over_msg)
            .bind(&merged_json)
            .execute(deps.pool)
            .await
            {
                tracing::error!(
                    log_id = %ctx.log_id,
                    error = %err,
                    "Failed transitioning merged UserOnCallLog to Executing on takeover"
                );
                report.failed = report.failed.saturating_add(1);
                return false;
            }
            let taken_over: Result<Option<Option<String>>, sqlx::Error> = sqlx::query_scalar(
                r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" AS t
                   SET "status" = $2,
                       "statusMessage" = $3,
                       "version" = t."version" + 1,
                       "updatedAt" = NOW()
                   FROM (SELECT "_id", "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
                         WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE) AS before
                   WHERE t."_id" = before."_id"
                   RETURNING before."status""#,
            )
            .bind(ctx.exec_tl_id)
            .bind(UserOnCallPageStatus::Executing.as_str())
            .bind(&take_over_msg)
            .fetch_optional(deps.pool)
            .await;
            if let (Ok(Some(before)), Some(feed)) = (&taken_over, deps.dispatcher.paging_feed()) {
                feed.step_status_written(
                    ctx.exec_tl_id,
                    Some(before.as_deref().unwrap_or_default()),
                )
                .await;
            }
            if let Err(err) = taken_over {
                tracing::error!(
                    log_id = %ctx.log_id,
                    timeline_id = %ctx.exec_tl_id,
                    error = %err,
                    "Failed transitioning execution log timeline to Executing on takeover"
                );
                report.failed = report.failed.saturating_add(1);
                return false;
            }
            report.merged_settled = report.merged_settled.saturating_add(1);
            true
        }
    }
}

/// Step 7: load matching `UserNotificationRule` rows (NULL-safe `isOptOut`).
async fn load_matching_pending_rules(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    dispatch: &RuleDispatchContext<'_>,
    report: &mut UserOnCallPendingReport,
) -> Option<Vec<PendingRuleRow>> {
    let all_rules: Vec<PendingRuleRow> = match sqlx::query_as(
        r#"SELECT "_id", "notifyAfterMinutes", COALESCE("repeatEveryMinutes", 0),
                  "incidentSeverityId", "alertSeverityId",
                  "userEmailId", "userSmsId", "userCallId", "userPushId",
                  "userWhatsAppId", "userTelegramId", "userSlackId",
                  "userMicrosoftTeamsId", "userMattermostId",
                  "userWebhookId", "customNotificationChannelId"
           FROM "UserNotificationRule"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "ruleType" = $3
             AND ("isOptOut" IS NULL OR "isOptOut" = FALSE)
             AND "deletedAt" IS NULL
           ORDER BY "notifyAfterMinutes" ASC, "createdAt" ASC"#,
    )
    .bind(ctx.project_id)
    .bind(ctx.user_id)
    .bind(dispatch.rule_type)
    .fetch_all(deps.pool)
    .await
    {
        Ok(r) => r,
        Err(err) => {
            record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
            return None;
        }
    };

    Some(
        all_rules
            .into_iter()
            .filter(|r| {
                let rule_sev = if dispatch.is_incident_sev { r.3 } else { r.4 };
                is_rule_for_severity(dispatch.severity_id, rule_sev)
            })
            .collect(),
    )
}

/// Step 8: zero-rule fallback re-entry when no rules matched and nothing executed yet.
async fn run_zero_rule_fallback(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    dispatch: &RuleDispatchContext<'_>,
    executed_keys: &mut HashSet<String>,
    report: &mut UserOnCallPendingReport,
) {
    // Scope opt-out check strictly to this record's severity (`#14414` Finding 4e) so
    // opting out of a low severity never suppresses paging for a higher severity!
    let sev_col = if dispatch.is_incident_sev {
        "incidentSeverityId"
    } else {
        "alertSeverityId"
    };
    let opted_out: bool = match dispatch.severity_id {
        Some(sev_id) => sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "UserNotificationRule"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "ruleType" = $3
                     AND "{sev_col}" = $4
                     AND "isOptOut" = TRUE AND "deletedAt" IS NULL
               )"#
        )))
        .bind(ctx.project_id)
        .bind(ctx.user_id)
        .bind(dispatch.rule_type)
        .bind(sev_id)
        .fetch_one(deps.pool)
        .await
        .unwrap_or(false),
        None => sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "UserNotificationRule"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "ruleType" = $3
                     AND "isOptOut" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(ctx.project_id)
        .bind(ctx.user_id)
        .bind(dispatch.rule_type)
        .fetch_one(deps.pool)
        .await
        .unwrap_or(false),
    };

    if opted_out {
        if let Err(err) = sqlx::query(
            r#"UPDATE "UserOnCallLog"
               SET "status" = $2,
                   "statusMessage" = 'User opted out of notifications for this severity.',
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(ctx.log_id)
        .bind(UserOnCallPageStatus::Completed.as_str())
        .execute(deps.pool)
        .await
        {
            tracing::error!(
                log_id = %ctx.log_id,
                error = %err,
                "Failed marking opted-out UserOnCallLog as Completed"
            );
            report.failed = report.failed.saturating_add(1);
            return;
        }
        let skipped: Result<Option<Option<String>>, sqlx::Error> = sqlx::query_scalar(
            r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" AS t
               SET "status" = 'Skipped',
                   "statusMessage" = 'User opted out of notifications for this severity.',
                   "version" = t."version" + 1,
                   "updatedAt" = NOW()
               FROM (SELECT "_id", "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
                     WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE) AS before
               WHERE t."_id" = before."_id"
               RETURNING before."status""#,
        )
        .bind(ctx.exec_tl_id)
        .fetch_optional(deps.pool)
        .await;
        if let (Ok(Some(before)), Some(feed)) = (&skipped, deps.dispatcher.paging_feed()) {
            feed.step_status_written(ctx.exec_tl_id, Some(before.as_deref().unwrap_or_default()))
                .await;
        }
        if let Err(err) = skipped {
            tracing::error!(
                log_id = %ctx.log_id,
                timeline_id = %ctx.exec_tl_id,
                error = %err,
                "Failed marking opted-out execution log timeline as Skipped"
            );
            report.failed = report.failed.saturating_add(1);
            return;
        }
        report.completed = report.completed.saturating_add(1);
        forget_failures(deps, ctx).await;
        return;
    }

    let disable_fallback: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("disableOnCallNotificationFallback", FALSE)
           FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(ctx.project_id)
    .fetch_optional(deps.pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(false);

    if disable_fallback {
        if let Err(err) = update_user_on_call_log_status(
            deps,
            ctx.log_id,
            UserOnCallPageStatus::Error,
            "No notification rules found for this user.",
        )
        .await
        {
            tracing::error!(
                log_id = %ctx.log_id,
                error = %err,
                "Failed to mark UserOnCallLog Error when fallback is disabled"
            );
        }
        report.failed = report.failed.saturating_add(1);
        forget_failures(deps, ctx).await;
        return;
    }

    let claimed_at_iso = ctx.now.to_rfc3339();
    let in_flight = OnCallRuleClaimInFlight {
        claim_key: FALLBACK_CLAIM_KEY.to_string(),
        rule_id: String::new(),
        claimed_at_ms: ctx.now.timestamp_millis(),
        owed: false,
    };
    if let Ok(serialized) = serde_json::to_string(&in_flight) {
        let _ = deps
            .cache
            .set(
                &in_flight_claim_key(ctx.log_id),
                serialized,
                Duration::from_secs(ON_CALL_RULE_CLAIM_CACHE_TTL_SECS),
            )
            .await;
    }
    match atomic_claim_notification_rule(deps.pool, ctx.log_id, FALLBACK_CLAIM_KEY, &claimed_at_iso)
        .await
    {
        Ok(true) => {
            match deps
                .dispatcher
                .execute_rule_delivery_for_pending_log(
                    dispatch.page,
                    None,
                    &[],
                    0,
                    true,
                    dispatch.message,
                )
                .await
            {
                Ok(sent) => {
                    let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
                    executed_keys.insert(FALLBACK_CLAIM_KEY.to_string());
                    if sent {
                        report.rules_dispatched = report.rules_dispatched.saturating_add(1);
                        match update_user_on_call_log_status(
                            deps,
                            ctx.log_id,
                            UserOnCallPageStatus::Completed,
                            "Fallback notification sent.",
                        )
                        .await
                        {
                            Ok(()) => {
                                report.completed = report.completed.saturating_add(1);
                            }
                            Err(err) => {
                                tracing::error!(
                                    log_id = %ctx.log_id,
                                    error = %err,
                                    "Failed to mark UserOnCallLog Completed after fallback delivery"
                                );
                                report.failed = report.failed.saturating_add(1);
                            }
                        }
                    } else {
                        if let Err(err) = update_user_on_call_log_status(
                            deps,
                            ctx.log_id,
                            UserOnCallPageStatus::Error,
                            "No verified notification methods available for fallback.",
                        )
                        .await
                        {
                            tracing::error!(
                                log_id = %ctx.log_id,
                                error = %err,
                                "Failed to mark UserOnCallLog Error after empty fallback"
                            );
                        }
                        report.failed = report.failed.saturating_add(1);
                    }
                    forget_failures(deps, ctx).await;
                }
                Err(err) => {
                    give_back_claim(
                        deps,
                        ctx.log_id,
                        FALLBACK_CLAIM_KEY,
                        "",
                        ctx.now.timestamp_millis(),
                        &claimed_at_iso,
                    )
                    .await;
                    record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report)
                        .await;
                }
            }
        }
        Ok(false) => {
            let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
        }
        Err(err) => {
            let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
            record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
        }
    }
}

/// Step 9: dispatch due notification rules & repeats, record check timing, and mark completed.
async fn dispatch_due_rules_and_finalize(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    dispatch: &RuleDispatchContext<'_>,
    rules: &[PendingRuleRow],
    executed_keys: &mut HashSet<String>,
    report: &mut UserOnCallPendingReport,
) {
    let minutes_since_start =
        u32::try_from((ctx.now - ctx.created_at).num_minutes().max(0)).unwrap_or(0);
    let mut is_all_executed = true;
    let mut dispatched_any = false;
    let log_id_str = ctx.log_id.to_string();
    let mut rules_checked_at_loaded: Option<Option<DateTime<Utc>>> = None;

    for rule in rules {
        let rule_id = rule.0;
        let rule_id_str = rule_id.to_string();
        let notify_after = u32::try_from(rule.1.max(0)).unwrap_or(0);
        let repeat_every = u32::try_from(rule.2.max(0)).unwrap_or(0);

        if is_rule_fully_executed(executed_keys, &rule_id_str, repeat_every) {
            continue;
        }
        is_all_executed = false;

        let Some(exec_num) = get_due_rule_execution(
            executed_keys,
            &rule_id_str,
            notify_after,
            repeat_every,
            i64::from(minutes_since_start),
            false,
        ) else {
            continue;
        };

        // Compute when this rule delivery came due (`OnCallRulesTick.getScheduledSend`) BEFORE
        // inserting its claim into `executed_keys`, so a coalesced repeat is timed from the first
        // missed repeat (`get_first_owed_rule_execution`).
        let rules_checked_at = match rules_checked_at_loaded {
            Some(cached) => cached,
            None => {
                let read = timing::read_rules_checked_at(deps.cache, &log_id_str).await;
                rules_checked_at_loaded = Some(read);
                read
            }
        };
        let owed_exec = get_first_owed_rule_execution(executed_keys, &rule_id_str, exec_num);
        let owed_after_minutes =
            get_rule_execution_due_after_minutes(notify_after, repeat_every, owed_exec);
        let scheduled_at = ctx.created_at + ChronoDuration::minutes(i64::from(owed_after_minutes));
        let scheduled_send = ScheduledSendMoment {
            due_at: timing::get_rule_delivery_due_at(scheduled_at, rules_checked_at, ctx.now),
            schedule: if exec_num > 0 {
                SendSchedule::Repeat
            } else {
                SendSchedule::RuleWait
            },
        };

        let claim_key = if exec_num == 0 {
            rule_id_str.clone()
        } else {
            get_repeat_claim_key(&rule_id_str, exec_num)
        };
        let claimed_at_iso = ctx.now.to_rfc3339();
        let in_flight = OnCallRuleClaimInFlight {
            claim_key: claim_key.clone(),
            rule_id: rule_id_str.clone(),
            claimed_at_ms: ctx.now.timestamp_millis(),
            owed: false,
        };
        if let Ok(serialized) = serde_json::to_string(&in_flight) {
            let _ = deps
                .cache
                .set(
                    &in_flight_claim_key(ctx.log_id),
                    serialized,
                    Duration::from_secs(ON_CALL_RULE_CLAIM_CACHE_TTL_SECS),
                )
                .await;
        }

        let won_claim = match atomic_claim_notification_rule(
            deps.pool,
            ctx.log_id,
            &claim_key,
            &claimed_at_iso,
        )
        .await
        {
            Ok(won) => won,
            Err(err) => {
                let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
                record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
                return;
            }
        };

        if !won_claim {
            let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
            executed_keys.insert(claim_key);
            continue;
        }

        let method_ids: Vec<(DispatchChannel, Uuid)> = [
            (DispatchChannel::Email, rule.5),
            (DispatchChannel::Sms, rule.6),
            (DispatchChannel::Call, rule.7),
            (DispatchChannel::Push, rule.8),
            (DispatchChannel::WhatsApp, rule.9),
            (DispatchChannel::Telegram, rule.10),
            (DispatchChannel::Slack, rule.11),
            (DispatchChannel::MicrosoftTeams, rule.12),
            (DispatchChannel::Mattermost, rule.13),
            (DispatchChannel::Webhook, rule.14),
            (DispatchChannel::CustomChannel, rule.15),
        ]
        .into_iter()
        .filter_map(|(ch, id_opt)| id_opt.map(|id| (ch, id)))
        .collect();

        match timing::run_as_scheduled_send(
            scheduled_send,
            deps.dispatcher.execute_rule_delivery_for_pending_log(
                dispatch.page,
                Some(rule_id),
                &method_ids,
                exec_num,
                false,
                dispatch.message,
            ),
        )
        .await
        {
            Ok(_) => {
                let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
                executed_keys.insert(claim_key);
                dispatched_any = true;
            }
            Err(err) => {
                give_back_claim(
                    deps,
                    ctx.log_id,
                    &claim_key,
                    &rule_id_str,
                    ctx.now.timestamp_millis(),
                    &claimed_at_iso,
                )
                .await;
                record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
                return;
            }
        }
    }

    // Record when this tick finished checking the log's rules (`OnCallRulesTick.finish`) so a
    // rule added or modified before the next tick is timed from this check rather than reading as
    // platform lateness. A log that was already done is not ticked again.
    if !is_all_executed {
        timing::remember_rules_checked_at(deps.cache, &log_id_str, ctx.now).await;
    }

    if dispatched_any {
        report.rules_dispatched = report.rules_dispatched.saturating_add(1);
    }

    // Re-check whether all rules are now fully executed after this tick's deliveries.
    let all_done_now = is_all_executed
        || rules.iter().all(|r| {
            let repeat_every = u32::try_from(r.2.max(0)).unwrap_or(0);
            is_rule_fully_executed(executed_keys, &r.0.to_string(), repeat_every)
        });

    if all_done_now && !ctx.waits_for_claim_in_flight {
        complete_pending_log(deps, ctx, "All notification rules executed.", false, report).await;
    } else if !dispatched_any {
        report.skipped = report.skipped.saturating_add(1);
    }
    forget_failures(deps, ctx).await;
}

pub(super) async fn process_single_user_on_call_log(
    deps: &UserOnCallPendingDeps<'_>,
    row: &PgRow,
    log_id: Uuid,
    now: DateTime<Utc>,
    report: &mut UserOnCallPendingReport,
) {
    // 1. Retry backoff check, and what a server that stopped part way left, read at once.
    let (failure_key, claim_key) = (failure_key(log_id), in_flight_claim_key(log_id));
    let (failure, claim) = tokio::join!(deps.cache.get(&failure_key), deps.cache.get(&claim_key));
    let failure = failure.ok().flatten();
    if failure
        .as_deref()
        .is_some_and(|failure| is_in_retry_backoff(failure, now))
    {
        report.skipped = report.skipped.saturating_add(1);
        return;
    }

    let Some(mut ctx) = PendingLogCtx::from_row(row, log_id, now) else {
        return;
    };
    ctx.failed_before = failure.is_some();

    // 2. Settle any stale Valkey in-flight claim.
    let claim = claim.ok().flatten();
    match settle_in_flight_claim(deps, log_id, claim, &ctx.executed_map, now).await {
        InFlightSettlement::NotYet => {
            ctx.waits_for_claim_in_flight = true;
        }
        InFlightSettlement::GivenBack(key) => {
            ctx.executed_map.remove(&key);
            report.claims_recovered = report.claims_recovered.saturating_add(1);
        }
        InFlightSettlement::None | InFlightSettlement::Settled => {}
    }

    // 3–4. Project membership & test page checks.
    if !check_membership_and_test_page(deps, &ctx, report).await {
        return;
    }

    // 5. Record existence & lifecycle state check.
    let Some((record_kind, record_id)) = resolve_active_record(deps, &ctx, report).await else {
        return;
    };

    // 6. `Already Paged` merge resolution.
    if !resolve_already_paged_merge(deps, &mut ctx, record_id, report).await {
        return;
    }

    let page = ctx.to_loaded_page_row();
    let (record_title, severity_id, is_incident_sev) =
        load_record_title_and_severity(deps.pool, &page).await;
    let message = record_title.unwrap_or_else(|| format!("On-call {}", record_kind.noun()));
    let rule_type = rule_type_for_record(&page);
    let dispatch = RuleDispatchContext {
        page: &page,
        rule_type,
        severity_id,
        is_incident_sev,
        message: &message,
    };

    // 7. Load matching `UserNotificationRule` rows.
    let Some(rules) = load_matching_pending_rules(deps, &ctx, &dispatch, report).await else {
        return;
    };

    let mut executed_keys: HashSet<String> = ctx.executed_map.keys().cloned().collect();

    // 8. Zero-rule fallback re-entry when no rules matched and nothing executed yet.
    if rules.is_empty() && executed_keys.is_empty() && !ctx.waits_for_claim_in_flight {
        run_zero_rule_fallback(deps, &ctx, &dispatch, &mut executed_keys, report).await;
        return;
    }

    // 9. Due rule & push-only repeat loop.
    dispatch_due_rules_and_finalize(deps, &ctx, &dispatch, &rules, &mut executed_keys, report)
        .await;
}

async fn give_back_claim(
    deps: &UserOnCallPendingDeps<'_>,
    log_id: Uuid,
    claim_key: &str,
    rule_id: &str,
    claimed_at_ms: i64,
    claimed_at_iso: &str,
) {
    let owed = OnCallRuleClaimInFlight {
        claim_key: claim_key.to_string(),
        rule_id: rule_id.to_string(),
        claimed_at_ms,
        owed: true,
    };
    if let Ok(serialized) = serde_json::to_string(&owed) {
        let _ = deps
            .cache
            .set(
                &in_flight_claim_key(log_id),
                serialized,
                Duration::from_secs(ON_CALL_RULE_CLAIM_CACHE_TTL_SECS),
            )
            .await;
    }
    if let Ok(true) =
        atomic_release_notification_rule_claim(deps.pool, log_id, claim_key, claimed_at_iso).await
    {
        let _ = deps.cache.delete(&in_flight_claim_key(log_id)).await;
    }
}

async fn record_transient_failure(
    deps: &UserOnCallPendingDeps<'_>,
    log_id: Uuid,
    now: DateTime<Utc>,
    err_msg: &str,
    report: &mut UserOnCallPendingReport,
) {
    let fk = failure_key(log_id);
    let prev = deps
        .cache
        .get(&fk)
        .await
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<LogFailureBackoff>(&s).ok());
    let tries = prev
        .as_ref()
        .map_or(1, |p| p.failed_tries.saturating_add(1));
    if tries >= MAX_RETRY_TRIES {
        if let Err(err) = update_user_on_call_log_status(
            deps,
            log_id,
            UserOnCallPageStatus::Error,
            &format!("Notification rule execution failed after {tries} attempts: {err_msg}"),
        )
        .await
        {
            tracing::error!(
                log_id = %log_id,
                error = %err,
                "Failed to settle UserOnCallLog to Error after max retry tries"
            );
        }
        let _ = deps.cache.delete(&fk).await;
    } else {
        let retry_at = now.timestamp_millis() + backoff_minutes(tries) * 60_000;
        let rec = LogFailureBackoff {
            failed_tries: tries,
            first_failed_at: prev
                .as_ref()
                .map_or(now.timestamp_millis(), |p| p.first_failed_at),
            last_failed_at: now.timestamp_millis(),
            retry_at,
            last_error: err_msg.chars().take(300).collect(),
        };
        if let Ok(serialized) = serde_json::to_string(&rec) {
            let _ = deps.cache.set(&fk, serialized, FAILURE_BACKOFF_TTL).await;
        }
    }
    report.failed = report.failed.saturating_add(1);
}

async fn load_cover_page_record(
    pool: &PgPool,
    cover_log_id: Uuid,
    record_id: Uuid,
) -> Option<UserOnCallPageRecord> {
    let row = sqlx::query(
        r#"SELECT u."_id", u."userId", u."status", u."acknowledgedAt", u."createdAt",
                  u."executedNotificationRules", u."userNotificationEventType",
                  u."onCallDutyPolicyExecutionLogId",
                  e."status" AS "runStatus",
                  e."onCallDutyPolicyId",
                  p."name" AS "policyName",
                  e."triggeredByUserId",
                  e."triggeredByWorkflowId",
                  COALESCE(e."pageAgainNumber", 0) AS "pageAgainNumber",
                  COALESCE(e."isObserverPage", FALSE) AS "isObserverPage",
                  e."testPageRecordKind"
           FROM "UserOnCallLog" u
           LEFT JOIN "OnCallDutyPolicyExecutionLog" e
             ON e."_id" = u."onCallDutyPolicyExecutionLogId" AND e."deletedAt" IS NULL
           LEFT JOIN "OnCallDutyPolicy" p
             ON p."_id" = e."onCallDutyPolicyId" AND p."deletedAt" IS NULL
           WHERE u."_id" = $1 AND u."deletedAt" IS NULL"#,
    )
    .bind(cover_log_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let id: Uuid = row.try_get("_id").ok()?;
    let user_id: Uuid = row.try_get("userId").ok()?;
    let status: String = row.try_get("status").ok()?;
    let acknowledged_at: Option<DateTime<Utc>> = row.try_get("acknowledgedAt").ok().flatten();
    let created_at: DateTime<Utc> = row.try_get("createdAt").ok()?;
    let raw_exec: Option<Value> = row.try_get("executedNotificationRules").ok().flatten();
    let event_type: String = row
        .try_get("userNotificationEventType")
        .unwrap_or_else(|_| "Incident Created".to_string());
    let exec_log_id: Uuid = row.try_get("onCallDutyPolicyExecutionLogId").ok()?;
    let run_status: String = row
        .try_get::<Option<String>, _>("runStatus")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Executing".to_string());
    let policy_id: Option<Uuid> = row.try_get("onCallDutyPolicyId").ok().flatten();
    let policy_name: Option<String> = row.try_get("policyName").ok().flatten();
    let trig_user: Option<Uuid> = row.try_get("triggeredByUserId").ok().flatten();
    let trig_wf: Option<Uuid> = row.try_get("triggeredByWorkflowId").ok().flatten();
    let page_again: i32 = row.try_get("pageAgainNumber").unwrap_or(0);
    let is_observer: bool = row.try_get("isObserverPage").unwrap_or(false);
    let test_kind: Option<String> = row.try_get("testPageRecordKind").ok().flatten();

    let parsed_event_type = if test_kind.is_some() || event_type.eq_ignore_ascii_case("Test Page") {
        UserNotificationEventType::Test
    } else {
        parse_event_type(&event_type)
    };

    Some(UserOnCallPageRecord {
        user_on_call_log_id: id.to_string(),
        user_id: user_id.to_string(),
        record_key: record_id.to_string(),
        status: parse_page_status(&status),
        run_status: parse_policy_run_status(&run_status),
        acknowledged_at,
        created_at,
        executed_claims: parse_executed_rules_timestamps(raw_exec.as_ref()),
        run: OnCallRunDescriptor {
            execution_log_id: exec_log_id.to_string(),
            event_type: parsed_event_type,
            policy_id: policy_id.map(|u| u.to_string()),
            policy_name,
            triggered_by_user_id: trig_user.map(|u| u.to_string()),
            triggered_by_user_name: None,
            triggered_by_workflow_id: trig_wf.map(|u| u.to_string()),
            triggered_by_workflow_name: None,
            page_again_number: u32::try_from(page_again.max(0)).unwrap_or(0),
            is_observer_page: is_observer,
        },
    })
}

//! One try at a page: settling one merged into another, its start when that failed, and the
//! rules of its person that are due.

use super::retries::FailedTries;
use super::*;

/// The title of a test page: it is about no record.
const TEST_PAGE_TITLE: &str = "OneUptime On-Call Test Page";

async fn complete_pending_log(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    message: &str,
    report: &mut UserOnCallPendingReport,
) -> Result<(), sqlx::Error> {
    update_user_on_call_log_status(deps, ctx.log_id, UserOnCallPageStatus::Completed, message)
        .await?;
    report.completed = report.completed.saturating_add(1);
    Ok(())
}

/// Whether the page's person is a member of its project: a read that failed says nothing about
/// it (`#14414` Finding 4c).
pub(super) async fn is_project_member(
    pool: &PgPool,
    ctx: &PendingLogCtx,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(ctx.project_id)
    .bind(ctx.user_id)
    .fetch_one(pool)
    .await
}

/// Why a page is over whose record of `kind` is in `lifecycle`: "incident is resolved", "this
/// page is acknowledged". None while the record calls for it.
pub(super) fn why_over(
    ctx: &PendingLogCtx,
    kind: PendingRecordKind,
    lifecycle: RecordLifecycleState,
) -> Option<String> {
    let noun = kind.noun();
    let goes_on_until_answered = ctx.ends_only_by_answer();
    let is_answered = goes_on_until_answered && ctx.run_acknowledged_at.is_some();
    match lifecycle {
        RecordLifecycleState::Deleted => Some(format!("{noun} is deleted")),
        _ if is_answered => Some(answered_reason(ctx.page_again_number).to_string()),
        RecordLifecycleState::Resolved => Some(format!("{noun} is resolved")),
        RecordLifecycleState::Acknowledged if !goes_on_until_answered => {
            Some(format!("{noun} is acknowledged"))
        }
        RecordLifecycleState::Acknowledged | RecordLifecycleState::Open => None,
    }
}

/// The page's record, while it still calls for the page; the page ends here when it does not.
async fn resolve_active_record(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    report: &mut UserOnCallPendingReport,
) -> Result<Option<(PendingRecordKind, Uuid)>, sqlx::Error> {
    let Some((record_kind, record_id)) = ctx.record_ref() else {
        let message = "Execution completed because this page names no incident, alert or episode.";
        complete_pending_log(deps, ctx, message, report).await?;
        return Ok(None);
    };
    let lifecycle =
        record_lifecycle_state(deps.pool, ctx.project_id, record_kind, record_id).await?;
    let Some(reason) = why_over(ctx, record_kind, lifecycle) else {
        return Ok(Some((record_kind, record_id)));
    };
    complete_pending_log(deps, ctx, &page_ended_message(&reason), report).await?;
    Ok(None)
}

/// Writes where the run's line that paged the person stands, with its page in `tx`: the status
/// it had. None when it is gone.
async fn write_line(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PendingLogCtx,
    status: &str,
    message: Option<&str>,
    acknowledged_at: Option<DateTime<Utc>>,
) -> Result<Option<String>, sqlx::Error> {
    let before: Option<Option<String>> = sqlx::query_scalar(
        r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" AS t
           SET "status" = $2,
               "statusMessage" = COALESCE($3, t."statusMessage"),
               "acknowledgedAt" = COALESCE(t."acknowledgedAt", $4),
               "isAcknowledged" = t."isAcknowledged" OR $4 IS NOT NULL,
               "version" = t."version" + 1,
               "updatedAt" = NOW()
           FROM (SELECT "_id", "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
                 WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE) AS before
           WHERE t."_id" = before."_id"
           RETURNING before."status""#,
    )
    .bind(ctx.exec_tl_id)
    .bind(status)
    .bind(message)
    .bind(acknowledged_at)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(before.map(Option::unwrap_or_default))
}

/// Tells the feed that the run's line that paged the person changed.
async fn tell_line_written(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    before: Option<String>,
) {
    if let (Some(before), Some(feed)) = (before, deps.dispatcher.paging_feed()) {
        feed.step_status_written(ctx.exec_tl_id, Some(&before))
            .await;
    }
}

/// What becomes of a page now.
enum PageGoesOn {
    /// It pages its person: it is merged into no other.
    Itself,
    /// It pages its person from now on, as this line says: the page it was merged into is over
    /// without their answer. What that one sent counts as sent.
    TakingOver(String),
    /// Not now: the page it is merged into stands for it, or was answered, and this one with it.
    No,
}

/// A page merged into the person's open page from another run (`Already Paged`): it waits on
/// that page, is answered with it, or takes over from it (`evaluate_merged_page_standing`).
async fn read_merged_page(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &mut PendingLogCtx,
    record_id: Uuid,
    report: &mut UserOnCallPendingReport,
) -> Result<PageGoesOn, sqlx::Error> {
    if ctx.status_str != UserOnCallPageStatus::AlreadyPaged.as_str() {
        return Ok(PageGoesOn::Itself);
    }
    let cover_record = match ctx.merged_into_id {
        Some(cover_id) => load_cover_page_record(deps.pool, cover_id, record_id).await?,
        None => None,
    };
    let is_direct_page = ctx.policy_id.is_none();
    let reading = evaluate_merged_page_standing(cover_record.as_ref(), is_direct_page);
    match reading.standing {
        OnCallMergedPageStanding::Waits => {
            report.skipped = report.skipped.saturating_add(1);
            Ok(PageGoesOn::No)
        }
        OnCallMergedPageStanding::Answered => {
            let ack_at = reading.acknowledged_at.unwrap_or(ctx.now);
            let mut tx = deps.pool.begin().await?;
            sqlx::query(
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
            .execute(&mut *tx)
            .await?;
            let before = write_line(
                &mut tx,
                ctx,
                "Successfully Acknowledged",
                None,
                Some(ack_at),
            )
            .await?;
            tx.commit().await?;
            tell_line_written(deps, ctx, before).await;
            report.merged_settled = report.merged_settled.saturating_add(1);
            Ok(PageGoesOn::No)
        }
        OnCallMergedPageStanding::TakesOver => {
            for (k, ms) in reading.claims_to_import {
                let iso = DateTime::from_timestamp_millis(ms)
                    .unwrap_or(ctx.now)
                    .to_rfc3339();
                ctx.executed_map.entry(k).or_insert(iso);
            }
            report.merged_settled = report.merged_settled.saturating_add(1);
            // The other page is named by what it is, or, when it is gone or has lost its name,
            // as this page's own line named it when it was merged.
            let named = cover_record
                .and_then(|cover| get_on_call_page_cover_name(&cover.run).name)
                .or_else(|| read_merged_line(Some(&ctx.status_message)).and_then(|(_, name)| name));
            let message =
                get_on_call_page_merge_taken_over_message(named.as_deref(), is_direct_page);
            Ok(PageGoesOn::TakingOver(message))
        }
    }
}

/// Whether a page that takes over from another has anything left to send its person: the other
/// sent what is in `sent`.
fn has_anything_left(rules: &[PendingRuleRow], sent: &HashMap<String, String>) -> bool {
    if rules.is_empty() {
        return sent.is_empty();
    }
    let sent: HashSet<String> = sent.keys().cloned().collect();
    rules.iter().any(|rule| {
        let repeat_every = u32::try_from(rule.2.max(0)).unwrap_or(0);
        !is_rule_fully_executed(&sent, &rule.0.to_string(), repeat_every)
    })
}

/// Writes that a page takes over from the one it was merged into (`takeOverMergedPage`), with
/// what that one sent as sent, before any of its rules runs.
async fn take_over_merged_page(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    message: &str,
) -> Result<(), sqlx::Error> {
    let executing = UserOnCallPageStatus::Executing.as_str();
    let mut tx = deps.pool.begin().await?;
    sqlx::query(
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
    .bind(executing)
    .bind(message)
    .bind(json!(ctx.executed_map))
    .execute(&mut *tx)
    .await?;
    let before = write_line(&mut tx, ctx, executing, Some(message), None).await?;
    tx.commit().await?;
    tell_line_written(deps, ctx, before).await;
    Ok(())
}

/// The person's rules for the page's kind and severity of record (NULL-safe `isOptOut`).
async fn load_matching_pending_rules(
    pool: &PgPool,
    ctx: &PendingLogCtx,
    dispatch: &RuleDispatchContext<'_>,
) -> Result<Vec<PendingRuleRow>, sqlx::Error> {
    let mut rules: Vec<PendingRuleRow> = sqlx::query_as(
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
    .fetch_all(pool)
    .await?;
    rules.retain(|rule| {
        let of_severity = if dispatch.is_incident_sev {
            rule.3
        } else {
            rule.4
        };
        is_rule_for_severity(dispatch.severity_id, of_severity)
    });
    Ok(rules)
}

/// Starts a page of which nothing went out yet: its start failed, or it just took over from the
/// page it was merged into. The rules it ran; none, when the page is over with it.
async fn start_page(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    page: &LoadedPageRow,
    message: &str,
    report: &mut UserOnCallPendingReport,
) -> Result<Option<HashSet<String>>, sqlx::Error> {
    // Whoever takes over joined the record's channels as the page before paged them.
    if ctx.status_str != UserOnCallPageStatus::AlreadyPaged.as_str() {
        deps.dispatcher.add_to_record_channels(page).await;
    }
    let due_as_written = ScheduledSendMoment {
        due_at: ctx.created_at,
        schedule: SendSchedule::RuleWait,
    };
    let started =
        timing::run_as_scheduled_send(due_as_written, deps.dispatcher.start_page(page, message))
            .await?;
    match started {
        DispatchPageOutcome::NotSent(why) => {
            end_page_not_sent(deps, ctx, why, report).await?;
            return Ok(None);
        }
        DispatchPageOutcome::Sent => {
            report.rules_dispatched = report.rules_dispatched.saturating_add(1);
        }
        DispatchPageOutcome::WaitingForDelayedRules | DispatchPageOutcome::StartsLater => {}
    }
    let stands: Option<(String, Option<Value>)> = sqlx::query_as(
        r#"SELECT "status", "executedNotificationRules" FROM "UserOnCallLog"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(ctx.log_id)
    .fetch_optional(deps.pool)
    .await?;
    let Some((status, ran)) = stands else {
        return Ok(None);
    };
    if status == UserOnCallPageStatus::Completed.as_str() {
        report.completed = report.completed.saturating_add(1);
    }
    Ok((status == UserOnCallPageStatus::Executing.as_str())
        .then(|| parse_executed_rules_map(ran.as_ref()).into_keys().collect()))
}

/// Ends a page that sends its person nothing.
async fn end_page_not_sent(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    why: WhyNotSent,
    report: &mut UserOnCallPendingReport,
) -> Result<(), sqlx::Error> {
    let message = match why {
        WhyNotSent::OptedOut => {
            let message = "User opted out of notifications for this severity.";
            let mut tx = deps.pool.begin().await?;
            sqlx::query(
                r#"UPDATE "UserOnCallLog"
                   SET "status" = $2,
                       "statusMessage" = $3,
                       "version" = "version" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(ctx.log_id)
            .bind(UserOnCallPageStatus::Completed.as_str())
            .bind(message)
            .execute(&mut *tx)
            .await?;
            let before = write_line(&mut tx, ctx, "Skipped", Some(message), None).await?;
            tx.commit().await?;
            tell_line_written(deps, ctx, before).await;
            report.completed = report.completed.saturating_add(1);
            return Ok(());
        }
        WhyNotSent::NoRule => "No notification rules found for this user.",
        WhyNotSent::NoMethod | WhyNotSent::NotDelivered => {
            "No verified notification methods available for fallback."
        }
    };
    update_user_on_call_log_status(deps, ctx.log_id, UserOnCallPageStatus::Error, message).await?;
    report.failed = report.failed.saturating_add(1);
    Ok(())
}

/// Runs the rules and repeats that are due, notes when the page's rules were looked at, and
/// completes a page whose rules all ran. A rule that fails does not hold up the others.
async fn run_due_rules(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    dispatch: &RuleDispatchContext<'_>,
    rules: &[PendingRuleRow],
    executed_keys: &mut HashSet<String>,
    report: &mut UserOnCallPendingReport,
) -> Result<(), sqlx::Error> {
    let minutes_since_start =
        u32::try_from((ctx.now - ctx.created_at).num_minutes().max(0)).unwrap_or(0);
    let mut is_all_executed = true;
    let mut dispatched_any = false;
    let mut failed = None;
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
        let methods: Vec<(DispatchChannel, Uuid)> = [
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

        let later = LaterRule {
            claim: &claim_key,
            rule_id,
            methods: &methods,
            repeat_number: exec_num,
        };
        match timing::run_as_scheduled_send(
            scheduled_send,
            deps.dispatcher
                .run_later_rule(dispatch.page, &later, dispatch.message),
        )
        .await
        {
            Ok(is_run_now) => {
                executed_keys.insert(claim_key);
                dispatched_any |= is_run_now;
            }
            Err(error) => {
                tracing::error!(log_id = %ctx.log_id, %rule_id, %error, "Could not run a notification rule of a page; it is tried again");
                failed.get_or_insert(error);
            }
        }
    }

    if dispatched_any {
        report.rules_dispatched = report.rules_dispatched.saturating_add(1);
    }
    if let Some(error) = failed {
        return Err(error);
    }

    // Record when this tick finished checking the log's rules (`OnCallRulesTick.finish`) so a
    // rule added or modified before the next tick is timed from this check rather than reading as
    // platform lateness. A log that was already done is not ticked again.
    if !is_all_executed {
        timing::remember_rules_checked_at(deps.cache, &log_id_str, ctx.now).await;
    }

    // Re-check whether all rules are now fully executed after this tick's deliveries.
    let all_done_now = is_all_executed
        || rules.iter().all(|r| {
            let repeat_every = u32::try_from(r.2.max(0)).unwrap_or(0);
            is_rule_fully_executed(executed_keys, &r.0.to_string(), repeat_every)
        });

    if all_done_now && !ctx.waits_for_claim_in_flight {
        complete_pending_log(deps, ctx, "All notification rules executed.", report).await?;
    } else if !dispatched_any {
        report.skipped = report.skipped.saturating_add(1);
    }
    Ok(())
}

/// Works on one page, unless its last try failed and it is not time for the next one yet. A try
/// that fails is made again, a few times.
pub(super) async fn process_single_user_on_call_log(
    deps: &UserOnCallPendingDeps<'_>,
    row: &PgRow,
    log_id: Uuid,
    now: DateTime<Utc>,
    report: &mut UserOnCallPendingReport,
) {
    // What earlier tries came to, and what a server that stopped part way left, read at once.
    let (failure_key, claim_key) = (failure_key(log_id), in_flight_claim_key(log_id));
    let (failed, claim) = tokio::join!(deps.cache.get(&failure_key), deps.cache.get(&claim_key));
    let failed: Option<FailedTries> = failed
        .ok()
        .flatten()
        .and_then(|failed| serde_json::from_str(&failed).ok());
    if failed
        .as_ref()
        .is_some_and(|failed| !failed.may_try_again(now))
    {
        report.skipped = report.skipped.saturating_add(1);
        return;
    }
    let Some(mut ctx) = PendingLogCtx::from_row(row, log_id, now) else {
        return;
    };
    match run_pending_log(deps, &mut ctx, claim.ok().flatten(), report).await {
        Ok(()) => {
            if failed.is_some() {
                let _ = deps.cache.delete(&failure_key).await;
            }
        }
        Err(error) => note_failed_try(deps, &ctx, failed, &error, report).await,
    }
}

/// One try at a page: whatever fails of it is tried again.
async fn run_pending_log(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &mut PendingLogCtx,
    claim: Option<String>,
    report: &mut UserOnCallPendingReport,
) -> Result<(), sqlx::Error> {
    match settle_in_flight_claim(deps, ctx.log_id, claim, &ctx.executed_map, ctx.now).await? {
        InFlightSettlement::NotYet => {
            ctx.waits_for_claim_in_flight = true;
        }
        InFlightSettlement::GivenBack(key) => {
            ctx.executed_map.remove(&key);
            report.claims_recovered = report.claims_recovered.saturating_add(1);
        }
        InFlightSettlement::None | InFlightSettlement::Settled => {}
    }
    if !is_project_member(deps.pool, ctx).await? {
        let message = "Execution stopped because this user is no longer a member of the project.";
        return complete_pending_log(deps, ctx, message, report).await;
    }
    if [
        UserOnCallPageStatus::Scheduled.as_str(),
        UserOnCallPageStatus::Started.as_str(),
    ]
    .contains(&ctx.status_str.as_str())
    {
        sqlx::query(
            r#"UPDATE "UserOnCallLog"
               SET "status" = 'Executing', "version" = "version" + 1, "updatedAt" = NOW()
               WHERE "_id" = $1 AND "status" IN ('Scheduled', 'Started')"#,
        )
        .bind(ctx.log_id)
        .execute(deps.pool)
        .await?;
    }
    let has_run_a_rule = !ctx.executed_map.is_empty() || ctx.waits_for_claim_in_flight;
    if ctx.is_test_page() {
        let page = ctx.to_loaded_page_row();
        if !has_run_a_rule
            && start_page(deps, ctx, &page, TEST_PAGE_TITLE, report)
                .await?
                .is_none()
        {
            return Ok(());
        }
        let message = "Test page notification rules executed.";
        return complete_pending_log(deps, ctx, message, report).await;
    }
    let Some((record_kind, record_id)) = resolve_active_record(deps, ctx, report).await? else {
        return Ok(());
    };
    let taking_over = match read_merged_page(deps, ctx, record_id, report).await? {
        PageGoesOn::Itself => None,
        PageGoesOn::TakingOver(message) => Some(message),
        PageGoesOn::No => return Ok(()),
    };

    let page = ctx.to_loaded_page_row();
    let (record_title, severity_id, is_incident_sev) =
        load_record_title_and_severity(deps.pool, &page).await?;
    let message = record_title.unwrap_or_else(|| format!("On-call {}", record_kind.noun()));
    let dispatch = RuleDispatchContext {
        page: &page,
        rule_type: rule_type_for_record(&page),
        severity_id,
        is_incident_sev,
        message: &message,
    };
    let rules = load_matching_pending_rules(deps.pool, ctx, &dispatch).await?;
    if let Some(line) = taking_over {
        if !has_anything_left(&rules, &ctx.executed_map) {
            // It ends without sending anything, and its line goes on saying who paged them.
            return complete_pending_log(deps, ctx, &ctx.status_message, report).await;
        }
        take_over_merged_page(deps, ctx, &line).await?;
    }
    let mut executed_keys: HashSet<String> = ctx.executed_map.keys().cloned().collect();
    // A page whose rules all come later started already.
    let is_started = !executed_keys.is_empty()
        || ctx.waits_for_claim_in_flight
        || (!rules.is_empty() && ctx.status_message == WAITING_FOR_LATER_RULES_MESSAGE);
    if !is_started {
        match start_page(deps, ctx, &page, &message, report).await? {
            Some(ran) => executed_keys = ran,
            None => return Ok(()),
        }
    }
    run_due_rules(deps, ctx, &dispatch, &rules, &mut executed_keys, report).await
}

/// Keeps that a try at a page failed, and with what: it is tried again after a wait, and ends
/// in error once it ran out of tries.
async fn note_failed_try(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    earlier: Option<FailedTries>,
    error: &sqlx::Error,
    report: &mut UserOnCallPendingReport,
) {
    tracing::error!(log_id = %ctx.log_id, %error, "Could not send what is due of an on-call page; it is tried again");
    report.failed = report.failed.saturating_add(1);
    let failed = FailedTries::with_one_more(earlier, ctx.now, &error.to_string());
    let key = failure_key(ctx.log_id);
    if failed.is_out_of_tries() {
        let ending = failed.ending(ctx.record_ref().map(|(kind, _)| kind.noun()));
        let ended =
            update_user_on_call_log_status(deps, ctx.log_id, UserOnCallPageStatus::Error, &ending)
                .await;
        match ended {
            Ok(()) => {
                let _ = deps.cache.delete(&key).await;
                return;
            }
            Err(error) => {
                tracing::error!(log_id = %ctx.log_id, %error, "Could not end an on-call page that ran out of tries; it ends after its next one");
            }
        }
    }
    if let Ok(kept) = serde_json::to_string(&failed) {
        let _ = deps.cache.set(&key, kept, FAILURE_BACKOFF_TTL).await;
    }
}

async fn load_cover_page_record(
    pool: &PgPool,
    cover_log_id: Uuid,
    record_id: Uuid,
) -> Result<Option<UserOnCallPageRecord>, sqlx::Error> {
    let Some(row) = sqlx::query(
        r#"SELECT u."_id", u."userId", u."status", u."acknowledgedAt", u."createdAt",
                  u."executedNotificationRules", u."userNotificationEventType",
                  u."onCallDutyPolicyExecutionLogId",
                  e."status" AS "runStatus",
                  e."onCallDutyPolicyId",
                  p."name" AS "policyName",
                  e."triggeredByUserId",
                  e."triggeredByWorkflowId",
                  e."triggeredByWorkflowName",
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
    .await?
    else {
        return Ok(None);
    };

    let id: Uuid = row.try_get("_id")?;
    let user_id: Uuid = row.try_get("userId")?;
    let status: String = row.try_get("status")?;
    let acknowledged_at: Option<DateTime<Utc>> = row.try_get("acknowledgedAt")?;
    let created_at: DateTime<Utc> = row.try_get("createdAt")?;
    let raw_exec: Option<Value> = row.try_get("executedNotificationRules")?;
    let event_type: String = row.try_get("userNotificationEventType")?;
    let exec_log_id: Uuid = row.try_get("onCallDutyPolicyExecutionLogId")?;
    let run_status: Option<String> = row.try_get("runStatus")?;
    let policy_id: Option<Uuid> = row.try_get("onCallDutyPolicyId")?;
    let policy_name: Option<String> = row.try_get("policyName")?;
    let trig_user: Option<Uuid> = row.try_get("triggeredByUserId")?;
    let trig_wf: Option<Uuid> = row.try_get("triggeredByWorkflowId")?;
    let page_again: i32 = row.try_get("pageAgainNumber")?;
    let is_observer: bool = row.try_get("isObserverPage")?;
    let test_kind: Option<String> = row.try_get("testPageRecordKind")?;

    let parsed_event_type = if test_kind.is_some() || event_type.eq_ignore_ascii_case("Test Page") {
        UserNotificationEventType::Test
    } else {
        parse_event_type(&event_type)
    };

    Ok(Some(UserOnCallPageRecord {
        user_on_call_log_id: id.to_string(),
        user_id: user_id.to_string(),
        record_key: record_id.to_string(),
        status: parse_page_status(&status),
        run_status: run_status_of(run_status.as_deref()),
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
            triggered_by_workflow_name: row.try_get("triggeredByWorkflowName")?,
            page_again_number: u32::try_from(page_again.max(0)).unwrap_or(0),
            is_observer_page: is_observer,
        },
    }))
}

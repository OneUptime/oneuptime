//! Sends the notifications of pages again that did not go out yet
//! (`live_notifications::waiting`): those a reason that passes kept, and those that were on
//! their way when a server stopped. Each is tried after a minute, then less often, for a day at
//! most, and no more once nobody needs it: the page was answered, its record is over, or the
//! person left the project.

use super::execution::{is_project_member, why_over};
use super::*;
use crate::live_notifications::{sent_right_now, DueAgain, NOT_KNOWN_YET, NOT_SENT_YET};
#[cfg(test)]
use crate::policy_runs::page_endings::{acknowledged_reason, deleted_reason, resolved_reason};
use ou_runtime::job_failures::one_failed;

/// Why a notification is not sent again, after "because". One whose page is over says why that is
/// ([`because_over`]).
const PAGE_IS_DELETED: &str = "the page was deleted";
const PAGE_IS_ANSWERED: &str = "the page was answered";
const PAGE_IS_ABOUT_NOTHING: &str = "the page names no incident, alert or episode";
const PERSON_LEFT: &str = "the person is no longer a member of the project";
const OUT_OF_TIME: &str = "OneUptime tried for a day";

/// How long a notification is tried.
pub(super) const TRIED_FOR_HOURS: i32 = 24;

/// How far back the job looks for notifications to send again: it still sees those it ends.
const LOOK_BACK_HOURS: i32 = 26;

/// The most notifications read at once.
const DUE_AT_ONCE: usize = 500;

/// Every channel a page can go through.
const CHANNELS: [DispatchChannel; 11] = [
    DispatchChannel::Email,
    DispatchChannel::Sms,
    DispatchChannel::Call,
    DispatchChannel::Push,
    DispatchChannel::WhatsApp,
    DispatchChannel::Telegram,
    DispatchChannel::Slack,
    DispatchChannel::MicrosoftTeams,
    DispatchChannel::Mattermost,
    DispatchChannel::Webhook,
    DispatchChannel::CustomChannel,
];

/// A notification that is looked after now.
struct Waiting {
    due: DueAgain,
    /// It was tried for a day.
    is_out_of_time: bool,
}

/// Sends every notification again that is due, those tried longest ago first.
///
/// # Errors
///
/// The database's, when it does not say which are due.
pub(super) async fn send_what_is_due_again(
    deps: &UserOnCallPendingDeps<'_>,
    has_passed: &(dyn Fn() -> bool + Sync),
) -> Result<UserOnCallPendingReport, sqlx::Error> {
    let mut report = UserOnCallPendingReport::default();
    loop {
        let waiting = read_waiting(deps.pool).await?;
        let read = waiting.len();
        if read == 0 {
            break;
        }
        let mut of_pages: HashMap<Uuid, Vec<Waiting>> = HashMap::new();
        for one in waiting {
            of_pages.entry(one.due.page_id).or_default().push(one);
        }
        let ids: Vec<Uuid> = of_pages.keys().copied().collect();
        let pages = read_pages(deps.pool, &ids).await?;
        let mut works: Vec<BoxFuture<'_, UserOnCallPendingReport>> =
            Vec::with_capacity(of_pages.len());
        for (page_id, waiting) in of_pages {
            let page = pages.get(&page_id);
            works.push(Box::pin(async move {
                look_after(deps, page_id, page, &waiting).await
            }));
        }
        let mut failed = 0;
        for of_page in work_on(works, has_passed).await {
            failed += of_page.failed;
            report.add(&of_page);
        }
        // Those that failed are still due: the next run comes back to them.
        if read < DUE_AT_ONCE || failed > 0 || has_passed() {
            break;
        }
    }
    Ok(report)
}

/// The notifications that are due, by the clock of the database, which all servers share.
async fn read_waiting(pool: &PgPool) -> Result<Vec<Waiting>, sqlx::Error> {
    let methods = CHANNELS
        .map(|channel| format!(r#"n."{}""#, channel.timeline_column()))
        .join(", ");
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT n."_id", n."userNotificationLogId", n."userNotificationRuleId",
                  n."statusMessage", n."updatedAt", {methods},
                  n."createdAt" < clock_timestamp() - make_interval(hours => $4)
                      AS "isOutOfTime",
                  CASE WHEN n."userPushId" IS NULL THEN 0 ELSE (
                      SELECT COUNT(*) FROM "UserOnCallLogTimeline" AS "before"
                      WHERE "before"."userNotificationLogId" = n."userNotificationLogId"
                        AND "before"."userNotificationRuleId" = n."userNotificationRuleId"
                        AND "before"."userPushId" = n."userPushId"
                        AND "before"."createdAt" < n."createdAt"
                        AND "before"."deletedAt" IS NULL
                  ) END AS "repeatNumber"
           FROM "UserOnCallLogTimeline" AS n
           WHERE n."status" = 'Sending' AND n."deletedAt" IS NULL
             AND COALESCE(n."userNotificationEventType", '') <> 'Test Page'
             AND n."_id" <> ALL($1)
             AND n."createdAt" >= clock_timestamp() - make_interval(hours => $5)
             AND CASE
                 WHEN n."createdAt" < clock_timestamp() - make_interval(hours => $4)
                     THEN starts_with(n."statusMessage", $2) OR starts_with(n."statusMessage", $3)
                 -- It may have arrived already: each wait is as long as all before it.
                 WHEN starts_with(n."statusMessage", $3)
                     THEN n."updatedAt" <= clock_timestamp()
                         - GREATEST(n."updatedAt" - n."createdAt", interval '1 minute')
                 ELSE n."updatedAt" <= clock_timestamp()
                     - LEAST(
                         GREATEST((n."updatedAt" - n."createdAt") / 4, interval '1 minute'),
                         interval '15 minutes'
                     )
             END
           ORDER BY n."updatedAt" ASC
           LIMIT $6"#
    )))
    .bind(sent_right_now())
    .bind(NOT_SENT_YET)
    .bind(NOT_KNOWN_YET)
    .bind(TRIED_FOR_HOURS)
    .bind(LOOK_BACK_HOURS)
    .bind(DUE_AT_ONCE as i64)
    .fetch_all(pool)
    .await?;
    rows.iter().map(waiting_of).collect()
}

fn waiting_of(row: &PgRow) -> Result<Waiting, sqlx::Error> {
    let mut method = None;
    for channel in CHANNELS {
        if let Some(id) = row.try_get::<Option<Uuid>, _>(channel.timeline_column())? {
            method = Some((channel, id));
        }
    }
    let repeats: i64 = row.try_get("repeatNumber")?;
    Ok(Waiting {
        due: DueAgain {
            id: row.try_get("_id")?,
            page_id: row.try_get("userNotificationLogId")?,
            rule_id: row.try_get("userNotificationRuleId")?,
            method,
            line: row.try_get("statusMessage")?,
            written_at: row.try_get("updatedAt")?,
            repeat_number: u32::try_from(repeats).unwrap_or(0),
        },
        is_out_of_time: row.try_get("isOutOfTime")?,
    })
}

/// The pages `ids`, each with its run.
pub(super) async fn read_pages(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, PgRow>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"{PAGE_WITH_ITS_RUN} AND u."_id" = ANY($1)"#
    )))
    .bind(ids)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|row| Ok((row.try_get("_id")?, row)))
    .collect()
}

/// Sends the notifications `waiting` of one page again, or ends them.
async fn look_after(
    deps: &UserOnCallPendingDeps<'_>,
    page_id: Uuid,
    page: Option<&PgRow>,
    waiting: &[Waiting],
) -> UserOnCallPendingReport {
    let mut report = UserOnCallPendingReport::default();
    let worked = async {
        let ctx = page.and_then(|row| PendingLogCtx::from_row(row, page_id, Utc::now()));
        let why_not = match &ctx {
            Some(ctx) => why_not_needed(deps.pool, ctx).await?,
            None => Some(PAGE_IS_DELETED.to_string()),
        };
        let mut again = Vec::new();
        for one in waiting {
            let because = match &why_not {
                Some(because) => because.as_str(),
                None if one.is_out_of_time => OUT_OF_TIME,
                None => {
                    again.push(one.due.clone());
                    continue;
                }
            };
            let ended = deps.dispatcher.give_up_on(&one.due, because).await?;
            report.notifications_given_up += u64::from(ended);
        }
        let Some(ctx) = ctx.filter(|_| !again.is_empty()) else {
            return Ok(());
        };
        let page = ctx.to_loaded_page_row();
        let title = load_record_title_and_severity(deps.pool, &page).await?.0;
        let noun = ctx.record_ref().map_or("page", |(kind, _)| kind.noun());
        let message = title.unwrap_or_else(|| format!("On-call {noun}"));
        let (sent, given_up) = deps.dispatcher.send_again(&page, &message, &again).await?;
        report.notifications_sent_again += sent;
        report.notifications_given_up += given_up;
        Ok::<(), sqlx::Error>(())
    }
    .await;
    if let Err(error) = worked {
        report.failed += 1;
        tracing::error!(log_id = %page_id, %error, "Could not send what did not go out of an on-call page again; the next run tries it");
        one_failed("on-call pages", &error);
    }
    report
}

/// Whether the person of a page acknowledged or escalated it.
pub(super) fn is_answered(ctx: &PendingLogCtx) -> bool {
    ctx.acknowledged_at.is_some()
        || matches!(
            parse_page_status(&ctx.status_str),
            UserOnCallPageStatus::Acknowledged
                | UserOnCallPageStatus::Escalated
                | UserOnCallPageStatus::PassedOn
        )
}

/// Why nobody needs the notifications of a page any more; none while somebody does.
async fn why_not_needed(pool: &PgPool, ctx: &PendingLogCtx) -> Result<Option<String>, sqlx::Error> {
    if is_answered(ctx) {
        return Ok(Some(PAGE_IS_ANSWERED.to_string()));
    }
    if !is_project_member(pool, ctx).await? {
        return Ok(Some(PERSON_LEFT.to_string()));
    }
    let Some((kind, record)) = ctx.record_ref() else {
        return Ok(Some(PAGE_IS_ABOUT_NOTHING.to_string()));
    };
    let lifecycle = record_lifecycle_state(pool, ctx.project_id, kind, record).await?;
    Ok(why_over(ctx, kind, lifecycle).map(|reason| because_over(kind, reason)))
}

/// The `reason` a page is over ([`why_over`]), after "because": "the incident is resolved".
fn because_over(kind: PendingRecordKind, reason: String) -> String {
    if reason.starts_with(kind.noun()) {
        format!("the {reason}")
    } else {
        reason
    }
}

/// Every reason not to send a notification again, for the test of what the Dashboard reads
/// (`escalation/log_lines_tests.rs`).
#[cfg(test)]
pub(crate) fn every_because() -> Vec<String> {
    let mut all = [
        PAGE_IS_DELETED,
        PAGE_IS_ANSWERED,
        PAGE_IS_ABOUT_NOTHING,
        PERSON_LEFT,
        OUT_OF_TIME,
    ]
    .map(str::to_string)
    .to_vec();
    all.extend([0, 1].map(|page_again| {
        because_over(
            PendingRecordKind::Incident,
            answered_reason(page_again).to_string(),
        )
    }));
    for kind in [
        PendingRecordKind::Incident,
        PendingRecordKind::Alert,
        PendingRecordKind::IncidentEpisode,
        PendingRecordKind::AlertEpisode,
    ] {
        let over = [deleted_reason, resolved_reason, acknowledged_reason];
        all.extend(over.map(|reason| because_over(kind, reason(kind.noun()))));
    }
    all
}

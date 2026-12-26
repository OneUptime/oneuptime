//! Weekly Monday digest of what OneUptime AI did on security cases
//! (`SecurityCases:SendAiWeeklyDigest`, Node's
//! `Common/Utils/SecurityCase/SecurityCaseAiWeeklyDigest.ts` &
//! `Common/Server/Utils/SecurityCase/SecurityCaseAiWeeklyDigest.ts`).
//!
//! Covers the 7 days before `now` (`[week_start, now)`):
//! - cases OneUptime AI responded first to (resolved without alerting anyone, handed to people,
//!   or taken/paged by a person);
//! - median time to contain over cases OneUptime AI worked (`aiTookCaseAt IS NOT NULL`) that
//!   were contained during the week;
//! - addresses blocked and blocks lifted again;
//! - approvals asked of people, how many were answered, and median approval wait;
//! - steps undone by people.
//!
//! The weekly run leaves a job for each project. That one reads all of the digest before it queues
//! the emails, and is tried again when something of it cannot be read just now.
//!
//! Numbers only, plus a link to Security Events > Overview: silent for a week with no activity.
//! Sent to accepted project members holding `ProjectOwner` or `SecurityAdmin` who can read
//! `SecurityCase` (never `ProjectAdmin` alone).

use crate::security_data_hooks::common::{holds_any_of, table};
use chrono::{DateTime, Duration, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_model_hooks::cloud_cost_report::is_project_member;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::owed_emails::OwedEmail;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The weekly run, and the job of each project it leaves.
const DIGEST_JOB: &str = "SecurityCases:SendAiWeeklyDigest";

/// The week a digest covers, before the moment it is sent (`SECURITY_CASE_AI_DIGEST_WEEK_IN_DAYS`).
pub const WEEKLY_DIGEST_DAYS: i64 = 7;

/// Maximum rows of each kind read for one project's digest (`DIGEST_ROWS_READ_LIMIT`).
const DIGEST_ROWS_READ_LIMIT: i64 = 5000;

/// Non-breaking space held between a count and its unit (`NO_BREAK_SPACE`).
const NBSP: &str = "\u{00a0}";

/// Permissions that qualify a member (alongside `SecurityCase` Read) to receive the digest
/// (`SECURITY_CASE_AI_DIGEST_PERMISSIONS`).
const DIGEST_PERMISSIONS: [&str; 2] = ["ProjectOwner", "SecurityAdmin"];

/// How an AI hold ended, in the three buckets the digest reports (`SecurityCaseAiHoldEnd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiHoldEnd {
    /// Contained (verified) or closed with nobody alerted.
    Resolved,
    /// Handed to people by AI or a server/project rule.
    HandedToPeople,
    /// Stopped by a person (`PageNow`, `TakenByPerson`) or priority rise (`RoseInPriority`).
    Stopped,
}

/// Maps a stored `SecurityCase.aiHoldOutcome` string to its [`AiHoldEnd`] bucket
/// (`getSecurityCaseAiHoldEnd`).
pub fn hold_end_of(outcome: Option<&str>) -> Option<AiHoldEnd> {
    match outcome? {
        "Resolved" => Some(AiHoldEnd::Resolved),
        "NeedsApproval" | "HandedOff" | "TimeRanOut" | "NotStarted" | "NotMalicious"
        | "NotVerified" | "ActiveAttack" | "TurnedOff" | "ProductOff" => {
            Some(AiHoldEnd::HandedToPeople)
        }
        "PageNow" | "RoseInPriority" | "TakenByPerson" => Some(AiHoldEnd::Stopped),
        _ => None,
    }
}

/// A case row read for weekly digest computation (`SecurityCaseAiDigestCaseRow`).
#[derive(Debug, Clone)]
pub struct DigestCaseRow {
    /// When the case opened.
    pub created_at: DateTime<Utc>,
    /// When the case was contained.
    pub contained_at: Option<DateTime<Utc>>,
    /// When OneUptime AI took the case.
    pub ai_took_case_at: Option<DateTime<Utc>>,
    /// Stored `aiHoldOutcome`.
    pub ai_hold_outcome: Option<String>,
    /// When the AI hold ended.
    pub ai_hold_ended_at: Option<DateTime<Utc>>,
}

/// An AI action row read for weekly digest computation (`SecurityCaseAiDigestActionRow`).
#[derive(Debug, Clone)]
pub struct DigestActionRow {
    /// Stored `SecurityCaseAiAction.kind`.
    pub kind: String,
    /// Stored `SecurityCaseAiAction.status`.
    pub status: String,
    /// When approval was asked.
    pub asked_at: Option<DateTime<Utc>>,
    /// When a person decided.
    pub decided_at: Option<DateTime<Utc>>,
    /// When the action completed.
    pub done_at: Option<DateTime<Utc>>,
    /// When a person undid the action.
    pub undone_at: Option<DateTime<Utc>>,
}

/// Weekly digest metrics for one project (`SecurityCaseAiWeeklyDigestNumbers`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WeeklyDigestNumbers {
    /// Total cases whose AI hold ended during the week.
    pub cases_held: u64,
    /// Held cases resolved without alerting anyone.
    pub cases_resolved_without_person: u64,
    /// Held cases handed to people.
    pub cases_handed_to_people: u64,
    /// Held cases stopped/taken/paged by a person or priority rise.
    pub cases_stopped_by_person: u64,
    /// Cases OneUptime AI worked that were contained during the week.
    pub cases_contained: u64,
    /// Median minutes from `created_at` to `contained_at`.
    pub median_time_to_contain_in_minutes: Option<i64>,
    /// Addresses blocked during the week.
    pub blocks_made: u64,
    /// Blocks lifted or undone during the week.
    pub blocks_lifted: u64,
    /// Steps asked of a person during the week.
    pub approvals_asked: u64,
    /// Asked steps answered by a person.
    pub approvals_answered: u64,
    /// Median minutes from `asked_at` to `decided_at`.
    pub median_approval_wait_in_minutes: Option<i64>,
    /// Non-hand-off actions undone by people during the week.
    pub undone_by_people: u64,
    /// Whether there is anything to report (silent otherwise).
    pub has_activity: bool,
}

fn is_in_week(
    at: Option<DateTime<Utc>>,
    week_start: DateTime<Utc>,
    week_end: DateTime<Utc>,
) -> bool {
    at.is_some_and(|t| t >= week_start && t < week_end)
}

fn span_ms(from: Option<DateTime<Utc>>, to: Option<DateTime<Utc>>) -> Option<i64> {
    let span = (to? - from?).num_milliseconds();
    (span >= 0).then_some(span)
}

/// Median of millisecond spans rounded to whole minutes (`getMedianMinutes`).
pub fn median_minutes(spans_ms: &[i64]) -> Option<i64> {
    if spans_ms.is_empty() {
        return None;
    }
    let mut sorted = spans_ms.to_vec();
    sorted.sort_unstable();
    let mid = sorted.len() / 2;
    #[allow(clippy::cast_precision_loss)]
    let median_ms: f64 = if sorted.len() % 2 == 1 {
        sorted[mid] as f64
    } else {
        (sorted[mid - 1] as f64 + sorted[mid] as f64) / 2.0
    };
    #[allow(clippy::cast_possible_truncation)]
    Some((median_ms / 60_000.0).round() as i64)
}

/// Computes the weekly digest numbers for `[week_start, week_end)`
/// (`computeSecurityCaseAiWeeklyDigest`).
pub fn compute_weekly_digest(
    cases: &[DigestCaseRow],
    actions: &[DigestActionRow],
    week_start: DateTime<Utc>,
    week_end: DateTime<Utc>,
) -> WeeklyDigestNumbers {
    let mut digest = WeeklyDigestNumbers::default();
    let mut contains_ms: Vec<i64> = Vec::new();

    for row in cases {
        if let Some(end) = hold_end_of(row.ai_hold_outcome.as_deref()) {
            if is_in_week(row.ai_hold_ended_at, week_start, week_end) {
                digest.cases_held += 1;
                match end {
                    AiHoldEnd::Resolved => digest.cases_resolved_without_person += 1,
                    AiHoldEnd::HandedToPeople => digest.cases_handed_to_people += 1,
                    AiHoldEnd::Stopped => digest.cases_stopped_by_person += 1,
                }
            }
        }
        if row.ai_took_case_at.is_some() && is_in_week(row.contained_at, week_start, week_end) {
            if let Some(span) = span_ms(Some(row.created_at), row.contained_at) {
                digest.cases_contained += 1;
                contains_ms.push(span);
            }
        }
    }

    let mut waits_ms: Vec<i64> = Vec::new();
    for action in actions {
        let is_block = action.kind == "BlockAddress";
        if is_block
            && (action.status == "Done" || action.status == "Undone")
            && is_in_week(action.done_at, week_start, week_end)
        {
            digest.blocks_made += 1;
        }
        if (is_block && is_in_week(action.undone_at, week_start, week_end))
            || (action.kind == "LiftBlock"
                && action.status == "Done"
                && is_in_week(action.done_at, week_start, week_end))
        {
            digest.blocks_lifted += 1;
        }
        if is_in_week(action.asked_at, week_start, week_end) {
            digest.approvals_asked += 1;
            if let Some(wait) = span_ms(action.asked_at, action.decided_at) {
                digest.approvals_answered += 1;
                waits_ms.push(wait);
            }
        }
        if action.kind != "HandToPeople" && is_in_week(action.undone_at, week_start, week_end) {
            digest.undone_by_people += 1;
        }
    }

    digest.median_time_to_contain_in_minutes = median_minutes(&contains_ms);
    digest.median_approval_wait_in_minutes = median_minutes(&waits_ms);
    digest.has_activity = digest.cases_held > 0
        || digest.cases_contained > 0
        || digest.blocks_made > 0
        || digest.blocks_lifted > 0
        || digest.approvals_asked > 0
        || digest.undone_by_people > 0;
    digest
}

fn count_word(value: u64, one: &str, other: &str) -> String {
    format!("{value}{NBSP}{}", if value == 1 { one } else { other })
}

fn minutes_word(value: i64) -> String {
    let abs = u64::try_from(value.max(0)).unwrap_or(0);
    count_word(abs, "minute", "minutes")
}

/// Subject line of the weekly digest email (`getSecurityCaseAiWeeklyDigestSubject`).
pub fn weekly_digest_subject(ai_name: &str) -> String {
    format!("What {ai_name} did on security cases this week")
}

/// Plain-text summary lines of the digest (`getSecurityCaseAiWeeklyDigestLines`).
pub fn weekly_digest_lines(digest: &WeeklyDigestNumbers, ai_name: &str) -> Vec<String> {
    let mut lines = Vec::new();
    if digest.cases_held > 0 {
        lines.push(format!(
            "Responded first to {}: {} resolved with nobody alerted, {} handed to people, {} taken or paged by a person.",
            count_word(digest.cases_held, "case", "cases"),
            digest.cases_resolved_without_person,
            digest.cases_handed_to_people,
            digest.cases_stopped_by_person,
        ));
    }
    if digest.cases_contained > 0 {
        if let Some(median) = digest.median_time_to_contain_in_minutes {
            lines.push(format!(
                "Time to contain: {} at the median, over the {} it worked that were contained.",
                minutes_word(median),
                count_word(digest.cases_contained, "case", "cases"),
            ));
        }
    }
    if digest.blocks_made > 0 || digest.blocks_lifted > 0 {
        lines.push(format!(
            "Blocks: {} blocked, {} lifted again.",
            count_word(digest.blocks_made, "address", "addresses"),
            count_word(digest.blocks_lifted, "block", "blocks"),
        ));
    }
    if digest.approvals_asked > 0 {
        match digest.median_approval_wait_in_minutes {
            Some(median) => lines.push(format!(
                "Approvals: {} asked of a person, {} answered after {} at the median.",
                count_word(digest.approvals_asked, "step", "steps"),
                digest.approvals_answered,
                minutes_word(median),
            )),
            None => lines.push(format!(
                "Approvals: {} asked of a person, none answered yet.",
                count_word(digest.approvals_asked, "step", "steps"),
            )),
        }
    }
    if digest.undone_by_people > 0 {
        lines.push(format!(
            "Undone by a person: {} of {ai_name}'s.",
            count_word(digest.undone_by_people, "step", "steps"),
        ));
    }
    lines
}

fn escape_html(text: &str) -> String {
    ou_config::escape::escape_html(text)
}

/// HTML body placed inside `SimpleMessage.hbs` (`getSecurityCaseAiWeeklyDigestHtml`).
pub fn weekly_digest_html(
    project_name: &str,
    digest: &WeeklyDigestNumbers,
    overview_link: Option<&str>,
    ai_name: &str,
) -> String {
    let trimmed = project_name.trim();
    let project_label = if trimmed.is_empty() {
        "your project"
    } else {
        trimmed
    };
    let footer_project = if trimmed.is_empty() {
        "this project"
    } else {
        trimmed
    };
    let bullets = weekly_digest_lines(digest, ai_name)
        .into_iter()
        .map(|line| format!("&bull; {}", escape_html(&line)))
        .collect::<Vec<_>>()
        .join(" <br/> ");
    let mut paragraphs = vec![
        escape_html(&format!(
            "Here is what {ai_name} did on the security cases of {project_label} in the last {WEEKLY_DIGEST_DAYS}{NBSP}days."
        )),
        bullets,
    ];
    if let Some(link) = overview_link.filter(|l| !l.trim().is_empty()) {
        let escaped = escape_html(link);
        paragraphs.push(format!(
            "{} <br/> <a href=\"{escaped}\">{escaped}</a>",
            escape_html("Every case is on Security Events, Overview:"),
        ));
    }
    paragraphs.push(escape_html(&format!(
        "You get this email because you are a Project Owner or Security Admin of {footer_project}. It comes each Monday after a week in which {ai_name} worked your security cases."
    )));
    paragraphs.join(" <br/> <br/> ")
}

/// One recipient of a project's weekly digest.
#[derive(Debug, Clone)]
pub struct DigestRecipient {
    /// User ID.
    pub user_id: Uuid,
    /// Email address.
    pub email: String,
}

/// Reads the weekly digest numbers for one project (`SecurityCaseAiWeeklyDigest.read`).
pub async fn read_project_digest(
    pool: &PgPool,
    project_id: Uuid,
    week_start: DateTime<Utc>,
    week_end: DateTime<Utc>,
) -> Result<WeeklyDigestNumbers, String> {
    let held_rows = sqlx::query(
        r#"SELECT "_id", "createdAt", "containedAt", "aiTookCaseAt", "aiHoldOutcome", "aiHoldEndedAt"
           FROM "SecurityCase"
           WHERE "projectId" = $1
             AND "aiHoldEndedAt" >= $2
             AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(week_start)
    .bind(DIGEST_ROWS_READ_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("could not read held security cases for weekly digest: {e}"))?;

    let contained_rows = sqlx::query(
        r#"SELECT "_id", "createdAt", "containedAt", "aiTookCaseAt", "aiHoldOutcome", "aiHoldEndedAt"
           FROM "SecurityCase"
           WHERE "projectId" = $1
             AND "containedAt" >= $2
             AND "aiTookCaseAt" IS NOT NULL
             AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(week_start)
    .bind(DIGEST_ROWS_READ_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("could not read contained security cases for weekly digest: {e}"))?;

    let action_rows = sqlx::query(
        r#"SELECT "kind", "status", "askedAt", "decidedAt", "doneAt", "undoneAt"
           FROM "SecurityCaseAiAction"
           WHERE "projectId" = $1
             AND "updatedAt" >= $2
             AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(week_start)
    .bind(DIGEST_ROWS_READ_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("could not read security case AI actions for weekly digest: {e}"))?;

    let mut cases_by_id: HashMap<Uuid, DigestCaseRow> = HashMap::new();
    for row in held_rows.into_iter().chain(contained_rows) {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(created_at) = row.try_get::<DateTime<Utc>, _>("createdAt") else {
            continue;
        };
        cases_by_id.insert(
            id,
            DigestCaseRow {
                created_at,
                contained_at: row.try_get("containedAt").ok().flatten(),
                ai_took_case_at: row.try_get("aiTookCaseAt").ok().flatten(),
                ai_hold_outcome: row.try_get("aiHoldOutcome").ok().flatten(),
                ai_hold_ended_at: row.try_get("aiHoldEndedAt").ok().flatten(),
            },
        );
    }

    let actions: Vec<DigestActionRow> = action_rows
        .into_iter()
        .map(|row| DigestActionRow {
            kind: row
                .try_get::<Option<String>, _>("kind")
                .ok()
                .flatten()
                .unwrap_or_default(),
            status: row
                .try_get::<Option<String>, _>("status")
                .ok()
                .flatten()
                .unwrap_or_default(),
            asked_at: row.try_get("askedAt").ok().flatten(),
            decided_at: row.try_get("decidedAt").ok().flatten(),
            done_at: row.try_get("doneAt").ok().flatten(),
            undone_at: row.try_get("undoneAt").ok().flatten(),
        })
        .collect();

    let cases: Vec<DigestCaseRow> = cases_by_id.into_values().collect();
    Ok(compute_weekly_digest(
        &cases, &actions, week_start, week_end,
    ))
}

/// Members of `project_id` who hold `ProjectOwner` or `SecurityAdmin` AND can read `SecurityCase`
/// (`SecurityCaseAiWeeklyDigest.whoGetsIt`).
pub async fn who_gets_digest(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<DigestRecipient>, String> {
    let case_table = table("SecurityCase").map_err(|e| e.to_string())?;
    let rows = sqlx::query(
        r#"SELECT tm."userId", u."email"
           FROM "TeamMember" tm
           INNER JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
           WHERE tm."projectId" = $1
             AND tm."hasAcceptedInvitation" = TRUE
             AND tm."deletedAt" IS NULL
             AND tm."userId" IS NOT NULL
             AND u."email" IS NOT NULL
           ORDER BY tm."createdAt" ASC, tm."_id" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(DIGEST_ROWS_READ_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("could not read project members for AI weekly digest: {e}"))?;

    let project_str = project_id.to_string();
    let mut seen = HashSet::new();
    let mut recipients = Vec::new();

    for row in rows {
        let Ok(Some(user_id)) = row.try_get::<Option<Uuid>, _>("userId") else {
            continue;
        };
        let Some(email) = row
            .try_get::<Option<String>, _>("email")
            .ok()
            .flatten()
            .map(|e| e.trim().to_owned())
            .filter(|e| !e.is_empty())
        else {
            continue;
        };
        if !seen.insert(user_id) {
            continue;
        }
        let props = props_of_person_in_project(pool, &user_id.to_string(), &project_str)
            .await
            .map_err(|e| format!("could not read what {user_id} may do for weekly digest: {e}"))?;
        if is_project_member(&props, &project_str)
            && holds_any_of(&props, &project_str, &DIGEST_PERMISSIONS)
            && holds_any_of(&props, &project_str, case_table.read_permissions())
        {
            recipients.push(DigestRecipient { user_id, email });
        }
    }
    Ok(recipients)
}

/// Projects with AI case activity since `week_start` (`findProjectsWithActivity`).
pub async fn find_projects_with_activity(
    pool: &PgPool,
    week_start: DateTime<Utc>,
) -> Result<Vec<Uuid>, String> {
    sqlx::query_scalar::<_, Uuid>(
        r#"SELECT DISTINCT "projectId" FROM (
               SELECT "projectId" FROM "SecurityCaseAiAction"
               WHERE "updatedAt" >= $1 AND "deletedAt" IS NULL
               UNION
               SELECT "projectId" FROM "SecurityCase"
               WHERE "aiHoldEndedAt" >= $1 AND "deletedAt" IS NULL
               UNION
               SELECT "projectId" FROM "SecurityCase"
               WHERE "containedAt" >= $1 AND "aiTookCaseAt" IS NOT NULL AND "deletedAt" IS NULL
           ) active
           ORDER BY "projectId" ASC"#,
    )
    .bind(week_start)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("could not list projects with AI security case activity: {e}"))
}

/// Queues one project's weekly digest for its security owners (`SecurityCaseAiWeeklyDigest.sendForProject`),
/// for all of them or, on an error, for none. Returns the number of emails.
pub async fn send_for_project(
    deps: &ExecutorDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let week_start = now - Duration::days(WEEKLY_DIGEST_DAYS);
    let digest = read_project_digest(&deps.pool, project_id, week_start, now).await?;
    if !digest.has_activity {
        return Ok(0);
    }

    let recipients = who_gets_digest(&deps.pool, project_id).await?;
    if recipients.is_empty() {
        tracing::warn!(
            %project_id,
            "SecurityCaseAiWeeklyDigest: project has no Project Owner or Security Admin who can read security cases, so nobody gets its digest."
        );
        return Ok(0);
    }

    let project_name: String = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|e| format!("could not read project name for weekly digest: {e}"))?
    .flatten()
    .unwrap_or_default();

    let product = deps
        .branding
        .product_name()
        .await
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "OneUptime".to_owned());
    let ai_name = format!("{product} AI");
    let dashboard = DashboardUrl::from_env(&deps.env);
    let overview_link = dashboard.add_route(&format!("/{project_id}/security-events/overview"));
    let subject = weekly_digest_subject(&ai_name);
    let message = weekly_digest_html(
        &project_name,
        &digest,
        (!overview_link.trim().is_empty()).then_some(overview_link.as_str()),
        &ai_name,
    );

    let emails: Vec<OwedEmail> = recipients
        .into_iter()
        .map(|recipient| {
            let envelope = EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_owned()),
                vars: Map::from_iter([
                    ("subject".to_owned(), Value::String(subject.clone())),
                    ("message".to_owned(), Value::String(message.clone())),
                ]),
                ..EmailEnvelope::default()
            };
            OwedEmail {
                project_id: Some(project_id.to_string()),
                user_id: Some(recipient.user_id.to_string()),
                ..OwedEmail::new(recipient.email, envelope)
            }
        })
        .collect();
    deps.effective_mail_service()
        .owe_all(&emails)
        .await
        .map_err(|e| format!("could not queue the emails of weekly digest: {e}"))?;
    Ok(count(emails.len()))
}

fn count(of: usize) -> u64 {
    u64::try_from(of).unwrap_or(u64::MAX)
}

/// Queues a job for the weekly digest of every project with activity
/// (`SecurityCaseAiWeeklyDigest.sendAll`), for all of them or, on an error, for none: one project
/// that cannot be read stops no other. Returns how many there are.
async fn queue_for_all_projects(deps: &ExecutorDeps, now: DateTime<Utc>) -> Result<u64, String> {
    let week_start = now - Duration::days(WEEKLY_DIGEST_DAYS);
    let projects = find_projects_with_activity(&deps.pool, week_start).await?;
    let failed = |e: sqlx::Error| format!("could not queue weekly digests: {e}");
    let mut write = deps.pool.begin().await.map_err(failed)?;
    for project_id in &projects {
        let job = JobWithRecord {
            queue: "Worker",
            idempotency_key: format!("{DIGEST_JOB}:{project_id}:{}", now.date_naive()),
            payload: json!({
                "jobName": DIGEST_JOB,
                "isScheduledRun": false,
                "data": { "projectId": project_id, "weekEndsAt": now.to_rfc3339() },
                "backoffDelayInMs": 120_000,
            }),
            held_for: std::time::Duration::ZERO,
        };
        job.queue_on(&mut write).await.map_err(failed)?;
    }
    write.commit().await.map_err(failed)?;
    Ok(count(projects.len()))
}

/// Runs the job: the weekly run, or the one it left for a project, whose week ends when that run
/// was. Returns how many it queued, projects or emails, and says so.
pub(crate) async fn run_job(
    deps: &ExecutorDeps,
    data: &Value,
    now: DateTime<Utc>,
) -> Result<(u64, String), String> {
    let text = |key: &str| data.get(key).and_then(Value::as_str).map(str::trim);
    let Some(project_id) = text("projectId").and_then(|id| Uuid::parse_str(id).ok()) else {
        let queued = queue_for_all_projects(deps, now).await?;
        return Ok((
            queued,
            format!("{DIGEST_JOB}: queued the digests of {queued} projects"),
        ));
    };
    let week_end = text("weekEndsAt")
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map_or(now, |at| at.with_timezone(&Utc));
    let queued = send_for_project(deps, project_id, week_end).await?;
    Ok((
        queued,
        format!("{DIGEST_JOB}: queued {queued} emails with the digest of project {project_id}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, min, 0)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn empty_week_has_no_activity_and_no_lines() {
        let start = utc(2026, 12, 13, 8, 0);
        let end = utc(2026, 12, 20, 8, 0);
        let digest = compute_weekly_digest(&[], &[], start, end);
        assert!(!digest.has_activity);
        assert!(weekly_digest_lines(&digest, "OneUptime AI").is_empty());
    }

    #[test]
    fn computes_all_five_sections_medians_and_html_as_node_writes_them() {
        let start = utc(2026, 12, 13, 8, 0);
        let end = utc(2026, 12, 20, 8, 0);
        let cases = vec![
            DigestCaseRow {
                created_at: utc(2026, 12, 14, 10, 0),
                contained_at: Some(utc(2026, 12, 14, 10, 4)),
                ai_took_case_at: Some(utc(2026, 12, 14, 10, 1)),
                ai_hold_outcome: Some("Resolved".to_owned()),
                ai_hold_ended_at: Some(utc(2026, 12, 14, 10, 5)),
            },
            DigestCaseRow {
                created_at: utc(2026, 12, 15, 10, 0),
                contained_at: Some(utc(2026, 12, 15, 10, 10)),
                ai_took_case_at: Some(utc(2026, 12, 15, 10, 1)),
                ai_hold_outcome: Some("NeedsApproval".to_owned()),
                ai_hold_ended_at: Some(utc(2026, 12, 15, 10, 2)),
            },
            DigestCaseRow {
                created_at: utc(2026, 12, 16, 10, 0),
                contained_at: None,
                ai_took_case_at: None,
                ai_hold_outcome: Some("PageNow".to_owned()),
                ai_hold_ended_at: Some(utc(2026, 12, 16, 10, 3)),
            },
        ];
        let actions = vec![
            DigestActionRow {
                kind: "BlockAddress".to_owned(),
                status: "Undone".to_owned(),
                asked_at: Some(utc(2026, 12, 15, 10, 1)),
                decided_at: Some(utc(2026, 12, 15, 10, 6)),
                done_at: Some(utc(2026, 12, 15, 10, 7)),
                undone_at: Some(utc(2026, 12, 15, 10, 20)),
            },
            DigestActionRow {
                kind: "LiftBlock".to_owned(),
                status: "Done".to_owned(),
                asked_at: Some(utc(2026, 12, 16, 10, 0)),
                decided_at: None,
                done_at: Some(utc(2026, 12, 16, 10, 5)),
                undone_at: None,
            },
            // HandToPeople undone is never counted in undoneByPeople.
            DigestActionRow {
                kind: "HandToPeople".to_owned(),
                status: "Done".to_owned(),
                asked_at: None,
                decided_at: None,
                done_at: Some(utc(2026, 12, 16, 10, 5)),
                undone_at: Some(utc(2026, 12, 16, 10, 6)),
            },
        ];

        let digest = compute_weekly_digest(&cases, &actions, start, end);
        assert!(digest.has_activity);
        assert_eq!(digest.cases_held, 3);
        assert_eq!(digest.cases_resolved_without_person, 1);
        assert_eq!(digest.cases_handed_to_people, 1);
        assert_eq!(digest.cases_stopped_by_person, 1);
        assert_eq!(digest.cases_contained, 2);
        assert_eq!(digest.median_time_to_contain_in_minutes, Some(7));
        assert_eq!(digest.blocks_made, 1);
        assert_eq!(digest.blocks_lifted, 2);
        assert_eq!(digest.approvals_asked, 2);
        assert_eq!(digest.approvals_answered, 1);
        assert_eq!(digest.median_approval_wait_in_minutes, Some(5));
        assert_eq!(digest.undone_by_people, 1);

        let lines = weekly_digest_lines(&digest, "OneUptime AI");
        assert_eq!(
            lines,
            vec![
                format!("Responded first to 3{NBSP}cases: 1 resolved with nobody alerted, 1 handed to people, 1 taken or paged by a person."),
                format!("Time to contain: 7{NBSP}minutes at the median, over the 2{NBSP}cases it worked that were contained."),
                format!("Blocks: 1{NBSP}address blocked, 2{NBSP}blocks lifted again."),
                format!("Approvals: 2{NBSP}steps asked of a person, 1 answered after 5{NBSP}minutes at the median."),
                format!("Undone by a person: 1{NBSP}step of OneUptime AI's."),
            ]
        );

        let html = weekly_digest_html(
            "Acme <Sec>",
            &digest,
            Some("https://oneuptime.example.com/dashboard/p/security-events/overview"),
            "OneUptime AI",
        );
        assert!(html.contains("Acme &lt;Sec&gt;"));
        assert!(html.contains("&bull; Responded first to"));
        assert!(html.contains(
            "<a href=\"https://oneuptime.example.com/dashboard/p/security-events/overview\">https://oneuptime.example.com/dashboard/p/security-events/overview</a>"
        ));
    }
}

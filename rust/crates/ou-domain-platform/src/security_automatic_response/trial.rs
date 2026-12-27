//! A policy's trial run, finished (Node's `Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponseTrial.ts`
//! and `Types/SecurityAutomaticResponse/SecurityAutomaticResponseSummary.ts`).
//!
//! Every minute each trial run whose week is up is written down as finished, and the project's
//! security owners are told what it would have done and asked to turn it on - once, as its
//! `trialFinishedAt` is set compare-and-set. While Security Events is switched off no policy
//! decides, so a trial run has nothing to count: its week stands still - each sweep that finds it
//! off ends every running trial one sweep later - and none finishes.

use super::decide::is_security_events_off;
use super::owners;
use super::policy::LIMIT_WINDOW_IN_MS;
use crate::security_data_hooks::security_automatic_response_policy::MODE_TRIAL_RUN;
use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::DashboardUrl;
use ou_runtime::job_failures::one_failed;
use ou_workers::ExecutorDeps;
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use uuid::Uuid;

/// How often the trial sweep runs, and so how much later a running trial ends for each sweep that
/// finds Security Events switched off (`SECURITY_AUTOMATIC_RESPONSE_TRIAL_SWEEP_INTERVAL_MS`).
pub const TRIAL_SWEEP_INTERVAL_MS: i64 = 60 * 1000;

/// The running trials one paused sweep moves at a time, page by page.
const PAUSE_PAGE_SIZE: i64 = 500;

/// The most trials one sweep finishes.
const DUE_LIMIT: i64 = 100;

/// The most actions one summary reads (`SECURITY_AUTOMATIC_RESPONSE_SUMMARY_ROWS`).
pub const SUMMARY_ROWS: i64 = 20_000;

/// What a trial run would have done, address by address (`SecurityAutomaticResponseTrialSummary`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrialSummary {
    /// The addresses it would have challenged or blocked.
    pub would_act_on: usize,
    /// ...and that a signed-in user was seen from after, so it would have lifted the block.
    pub would_have_lifted: usize,
    /// The addresses it left alone: a signed-in user had used them.
    pub spared_signed_in: usize,
    /// ...one of the project's own or protected addresses.
    pub spared_protected: usize,
    /// ...OneUptime could not tell whether a signed-in user had.
    pub spared_cannot_tell: usize,
    /// ...its requests came through a proxy nothing vouches for.
    pub spared_unvouched_proxy: usize,
    /// The times (hours) it would have stopped at the hourly limit, and paged.
    pub would_have_stopped: usize,
    /// The addresses it would have left alone past the hourly limit.
    pub would_have_stopped_addresses: usize,
}

/// An action as the summary reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SummaryRow {
    /// The address.
    pub value: Option<String>,
    /// What the policy did about it.
    pub outcome: Option<String>,
    /// Whether a signed-in user was seen from it after.
    pub has_doubt: bool,
    /// When the action was recorded.
    pub created_at: Option<DateTime<Utc>>,
}

/// How many hour windows the policy would have reached the hourly limit in, and paged security
/// owners once per window (`LIMIT_WINDOW_IN_MS`).
fn stopped_hours(rows: &[SummaryRow]) -> usize {
    let mut times: Vec<DateTime<Utc>> = Vec::new();
    let mut any_stopped = false;
    for row in rows {
        if row.outcome.as_deref() == Some("StoppedAtLimit") {
            any_stopped = true;
            if let Some(created_at) = row.created_at {
                times.push(created_at);
            }
        }
    }
    if !any_stopped {
        return 0;
    }
    if times.is_empty() {
        return 1;
    }
    times.sort_unstable();
    let mut hours = 0usize;
    let mut last_page: Option<DateTime<Utc>> = None;
    for at in times {
        let starts_new_hour = match last_page {
            None => true,
            Some(previous) => (at - previous).num_milliseconds() >= LIMIT_WINDOW_IN_MS,
        };
        if starts_new_hour {
            hours += 1;
            last_page = Some(at);
        }
    }
    hours
}

/// A trial run's actions, as its summary counts them: each address once
/// (`summarizeSecurityAutomaticResponseTrial`).
pub fn summarize_trial(rows: &[SummaryRow]) -> TrialSummary {
    let is_acted =
        |row: &SummaryRow| matches!(row.outcome.as_deref(), Some("Challenged" | "Blocked"));
    let distinct = |test: &dyn Fn(&SummaryRow) -> bool| -> usize {
        rows.iter()
            .filter(|row| test(row))
            .filter_map(|row| row.value.as_deref().filter(|value| !value.is_empty()))
            .collect::<BTreeSet<&str>>()
            .len()
    };
    let outcome_is =
        |outcome: &'static str| move |row: &SummaryRow| row.outcome.as_deref() == Some(outcome);
    TrialSummary {
        would_act_on: distinct(&is_acted),
        would_have_lifted: distinct(&|row: &SummaryRow| is_acted(row) && row.has_doubt),
        spared_signed_in: distinct(&outcome_is("SparedSignedIn")),
        spared_protected: distinct(&outcome_is("SparedProtected")),
        spared_cannot_tell: distinct(&outcome_is("SparedCannotTell")),
        spared_unvouched_proxy: distinct(&outcome_is("SparedUnvouchedProxy")),
        would_have_stopped: stopped_hours(rows),
        would_have_stopped_addresses: distinct(&outcome_is("StoppedAtLimit")),
    }
}

/// A count as `toLocaleString("en-US")` writes it: "1,283".
fn with_thousands(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// "1,283 addresses", "1 address".
fn addresses(count: usize) -> String {
    if count == 1 {
        "1 address".to_string()
    } else {
        format!("{} addresses", with_thousands(count))
    }
}

/// The Automatic Response page of the project (`getAutomaticResponsePageLink`).
pub fn automatic_response_page_link(dashboard: &DashboardUrl, project_id: Uuid) -> Option<String> {
    Some(dashboard.add_route(&format!("/{project_id}/security-events/automatic-response")))
}

/// What a finished trial run would have done, as its email says it (`describeTrialFinished`).
pub fn describe_trial_finished(
    policy_name: &str,
    block_action: Option<&str>,
    summary: &TrialSummary,
    link: Option<&str>,
) -> String {
    let verb = if block_action == Some("Challenge") {
        "challenged"
    } else {
        "blocked"
    };
    let mut lines = vec![format!(
        "Your {policy_name} policy has run its week of trial run. In 7 days it would have {verb} {}.",
        addresses(summary.would_act_on)
    )];
    let known_no_signed_in = summary.spared_signed_in == 0
        && summary.would_have_lifted == 0
        && summary.spared_cannot_tell == 0
        && summary.spared_unvouched_proxy == 0;
    if known_no_signed_in && summary.spared_protected == 0 {
        lines.push("None had signed-in users, and none were yours.".to_string());
    } else if summary.spared_signed_in > 0 {
        lines.push(format!(
            "It left {} alone because signed-in users had used them, and {} because they are yours.",
            addresses(summary.spared_signed_in),
            addresses(summary.spared_protected)
        ));
    } else if summary.spared_protected > 0 {
        if known_no_signed_in {
            lines.push(format!(
                "None had signed-in users. It left {} of your own addresses alone.",
                with_thousands(summary.spared_protected)
            ));
        } else {
            lines.push(format!(
                "It left {} of your own addresses alone.",
                with_thousands(summary.spared_protected)
            ));
        }
    } else {
        lines.push("None were yours.".to_string());
    }
    if summary.would_have_lifted > 0 {
        lines.push(format!(
            "A signed-in user was seen later from {} it would have {verb}, so it would have lifted {}.",
            addresses(summary.would_have_lifted),
            if summary.would_have_lifted == 1 {
                "that block"
            } else {
                "those blocks"
            }
        ));
    }
    if summary.spared_cannot_tell > 0 {
        lines.push(format!(
            "It could not tell whether signed-in users had used {}, so it left {} for a person.",
            addresses(summary.spared_cannot_tell),
            if summary.spared_cannot_tell == 1 {
                "it"
            } else {
                "them"
            }
        ));
    }
    if summary.spared_unvouched_proxy > 0 {
        lines.push(format!(
            "It left {} for a person: {} came through a private address you haven't listed as a proxy, which may have passed on what the client wrote.",
            addresses(summary.spared_unvouched_proxy),
            if summary.spared_unvouched_proxy == 1 { "it" } else { "they" }
        ));
    }
    if summary.would_have_stopped > 0 {
        let times = if summary.would_have_stopped == 1 {
            "once".to_string()
        } else {
            format!("{} times", with_thousands(summary.would_have_stopped))
        };
        let mut line = format!(
            "It would have reached the most automatic blocks your project makes in an hour {times}, and paged your security owners."
        );
        if summary.would_have_stopped_addresses > 0 {
            line.push_str(&format!(
                " It would have left {} alone past the hourly limit.",
                addresses(summary.would_have_stopped_addresses)
            ));
        }
        lines.push(line);
    }
    lines.push(match link {
        Some(link) => format!("Turn it on from the Automatic Response page: {link}"),
        None => "Turn it on from Security Events -> Playbooks -> Automatic Response.".to_string(),
    });
    lines.join("\n\n")
}

/// The actions of a trial run between two moments, as its summary reads them.
///
/// # Errors
///
/// The actions cannot be read.
pub async fn read_trial_rows(
    pool: &PgPool,
    policy_id: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<SummaryRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "value", "outcome", "doubtSeenAt", "createdAt" FROM "SecurityAutomaticResponseAction"
           WHERE "securityAutomaticResponsePolicyId" = $1 AND "isTrialRun" = TRUE
             AND "createdAt" >= $2 AND "createdAt" <= $3 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT $4"#,
    )
    .bind(policy_id)
    .bind(from)
    .bind(to)
    .bind(SUMMARY_ROWS)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(SummaryRow {
                value: row.try_get("value")?,
                outcome: row.try_get("outcome")?,
                has_doubt: row
                    .try_get::<Option<DateTime<Utc>>, _>("doubtSeenAt")?
                    .is_some(),
                created_at: row.try_get("createdAt")?,
            })
        })
        .collect()
}

/// Every running trial ends one sweep later, compare-and-set on its end so two sweeps never move
/// it twice for one minute. How many moved (`pauseRunningTrials`).
async fn pause_running_trials(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let mut moved = 0;
    let mut after: Option<Uuid> = None;
    loop {
        let running: Vec<(Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "_id", "trialEndsAt" FROM "SecurityAutomaticResponsePolicy"
               WHERE "mode" = $1 AND "trialFinishedAt" IS NULL AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2)
               ORDER BY "_id"
               LIMIT $3"#,
        )
        .bind(MODE_TRIAL_RUN)
        .bind(after)
        .bind(PAUSE_PAGE_SIZE)
        .fetch_all(pool)
        .await?;
        for (id, ends_at) in &running {
            let Some(ends_at) = ends_at else {
                continue;
            };
            let later = *ends_at + Duration::milliseconds(TRIAL_SWEEP_INTERVAL_MS);
            let held = sqlx::query(
                r#"UPDATE "SecurityAutomaticResponsePolicy" SET "trialEndsAt" = $2
                   WHERE "_id" = $1 AND "trialEndsAt" = $3 AND "mode" = $4"#,
            )
            .bind(id)
            .bind(later)
            .bind(ends_at)
            .bind(MODE_TRIAL_RUN)
            .execute(pool)
            .await;
            match held {
                Ok(done) => moved += done.rows_affected(),
                Err(error) => {
                    tracing::warn!(policy = %id, %error, "SecurityAutomaticResponseTrial: could not hold the policy's trial run while Security Events is off");
                    one_failed("trial runs", &error);
                }
            }
        }
        if (running.len() as i64) < PAUSE_PAGE_SIZE {
            return Ok(moved);
        }
        after = running.last().map(|(id, _)| *id);
    }
}

/// A trial run whose week is up.
struct DueTrial {
    id: Uuid,
    project_id: Uuid,
    name: Option<String>,
    block_action: Option<String>,
    trial_started_at: Option<DateTime<Utc>>,
    trial_ends_at: DateTime<Utc>,
}

/// Every minute: each trial run whose week is up is written down as finished, and the project's
/// security owners are told what it would have done - once. How many finished
/// (`SecurityAutomaticResponseTrial.finishDueTrials`).
///
/// # Errors
///
/// The trials due cannot be read.
pub async fn finish_due_trials(deps: &ExecutorDeps, now: DateTime<Utc>) -> Result<u64, String> {
    if is_security_events_off(deps).await {
        pause_running_trials(&deps.pool)
            .await
            .map_err(|error| error.to_string())?;
        return Ok(0);
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "blockAction", "trialStartedAt", "trialEndsAt"
           FROM "SecurityAutomaticResponsePolicy"
           WHERE "mode" = $1 AND "trialEndsAt" <= $2 AND "trialFinishedAt" IS NULL
             AND "deletedAt" IS NULL
           ORDER BY "trialEndsAt" ASC
           LIMIT $3"#,
    )
    .bind(MODE_TRIAL_RUN)
    .bind(now)
    .bind(DUE_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let due: Vec<DueTrial> = rows
        .iter()
        .filter_map(|row| {
            Some(DueTrial {
                id: row.try_get("_id").ok()?,
                project_id: row.try_get("projectId").ok()?,
                name: row.try_get("name").ok()?,
                block_action: row.try_get("blockAction").ok()?,
                trial_started_at: row.try_get("trialStartedAt").ok()?,
                trial_ends_at: row
                    .try_get::<Option<DateTime<Utc>>, _>("trialEndsAt")
                    .ok()??,
            })
        })
        .collect();
    let mut finished = 0;
    for trial in due {
        match finish_trial(deps, &trial).await {
            Ok(true) => finished += 1,
            Ok(false) => {}
            Err(error) => {
                tracing::error!(policy = %trial.id, %error, "SecurityAutomaticResponseTrial: could not finish the policy's trial run");
                one_failed("trial runs", &error);
            }
        }
    }
    Ok(finished)
}

/// Writes a trial run down as finished, and queues the owners' emails with that: what they say is
/// read before. False when another sweep had it first.
async fn finish_trial(deps: &ExecutorDeps, trial: &DueTrial) -> Result<bool, String> {
    let from = trial.trial_started_at.unwrap_or(trial.trial_ends_at);
    let rows = read_trial_rows(&deps.pool, trial.id, from, trial.trial_ends_at)
        .await
        .map_err(|error| error.to_string())?;
    let summary = summarize_trial(&rows);
    let name = trial
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("automatic response");
    let link = automatic_response_page_link(&DashboardUrl::from_env(&deps.env), trial.project_id);
    let letters = owners::letters(
        deps,
        trial.project_id,
        &format!("Your {name} policy finished its trial run"),
        &describe_trial_finished(
            name,
            trial.block_action.as_deref(),
            &summary,
            link.as_deref(),
        ),
    )
    .await?;
    let finished = async {
        let mut transaction = deps.pool.begin().await?;
        let claimed = sqlx::query(
            r#"UPDATE "SecurityAutomaticResponsePolicy" SET "trialFinishedAt" = $2
               WHERE "_id" = $1 AND "trialFinishedAt" IS NULL AND "mode" = $3"#,
        )
        .bind(trial.id)
        .bind(trial.trial_ends_at)
        .bind(MODE_TRIAL_RUN)
        .execute(&mut *transaction)
        .await?;
        if claimed.rows_affected() == 0 {
            return Ok(false);
        }
        for letter in &letters {
            letter.queue_on(&mut transaction).await?;
        }
        transaction.commit().await?;
        Ok::<_, sqlx::Error>(true)
    };
    finished.await.map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(hour: u32, minute: u32, second: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 22, hour, minute, second)
            .single()
            .unwrap_or_default()
    }

    fn row(value: &str, outcome: &str, has_doubt: bool) -> SummaryRow {
        SummaryRow {
            value: Some(value.to_string()),
            outcome: Some(outcome.to_string()),
            has_doubt,
            created_at: None,
        }
    }

    fn row_at(value: &str, outcome: &str, created_at: DateTime<Utc>) -> SummaryRow {
        SummaryRow {
            value: Some(value.to_string()),
            outcome: Some(outcome.to_string()),
            has_doubt: false,
            created_at: Some(created_at),
        }
    }

    #[test]
    fn a_trials_summary_counts_each_address_once() {
        let summary = summarize_trial(&[
            row("a", "Blocked", false),
            row("a", "Blocked", true),
            row("b", "Challenged", false),
            row("c", "SparedSignedIn", false),
            row("d", "SparedProtected", false),
            row_at("e", "StoppedAtLimit", at(10, 5, 0)),
            row_at("e", "StoppedAtLimit", at(10, 10, 0)),
            row_at("g", "StoppedAtLimit", at(12, 5, 0)),
            row("f", "SparedUnvouchedProxy", false),
        ]);
        assert_eq!(
            summary,
            TrialSummary {
                would_act_on: 2,
                would_have_lifted: 1,
                spared_signed_in: 1,
                spared_protected: 1,
                spared_cannot_tell: 0,
                spared_unvouched_proxy: 1,
                would_have_stopped: 2,
                would_have_stopped_addresses: 2,
            }
        );
    }

    #[test]
    fn a_trials_summary_counts_stopped_hours_and_addresses_separately() {
        let mut one_hour: Vec<SummaryRow> = (0..50)
            .map(|i| row_at(&format!("198.51.100.{i}"), "Blocked", at(10, 0, i % 60)))
            .collect();
        for i in 0..300 {
            one_hour.push(row_at(
                &format!("203.0.{}.{}", i / 256, i % 256),
                "StoppedAtLimit",
                at(10, 1 + (i / 60), i % 60),
            ));
        }
        let summary = summarize_trial(&one_hour);
        assert_eq!(summary.would_act_on, 50);
        assert_eq!(summary.would_have_stopped, 1);
        assert_eq!(summary.would_have_stopped_addresses, 300);
        let said = describe_trial_finished("Password Guessing", Some("Block"), &summary, None);
        assert!(
            said.contains("It would have reached the most automatic blocks your project makes in an hour once, and paged your security owners. It would have left 300 addresses alone past the hourly limit."),
            "{said}"
        );

        // Two such hours, one crossing the clock hour boundary within 10 minutes of the first
        // window's start still counts as that window, and a burst an hour later counts as a second.
        let mut two_hours = one_hour;
        two_hours.push(row_at("198.51.101.1", "StoppedAtLimit", at(10, 55, 0)));
        for i in 0..300 {
            two_hours.push(row_at(
                &format!("203.1.{}.{}", i / 256, i % 256),
                "StoppedAtLimit",
                at(11, 2 + (i / 60), i % 60),
            ));
        }
        let two = summarize_trial(&two_hours);
        assert_eq!(two.would_have_stopped, 2);
        assert_eq!(two.would_have_stopped_addresses, 601);
        let said_two = describe_trial_finished("Password Guessing", Some("Block"), &two, None);
        assert!(
            said_two.contains("It would have reached the most automatic blocks your project makes in an hour 2 times, and paged your security owners. It would have left 601 addresses alone past the hourly limit."),
            "{said_two}"
        );
    }

    #[test]
    fn a_finished_trial_says_none_had_signed_in_users_only_when_known_of_all() {
        let cannot_tell = TrialSummary {
            would_act_on: 10,
            spared_cannot_tell: 1,
            ..TrialSummary::default()
        };
        let said = describe_trial_finished("Scanners", Some("Challenge"), &cannot_tell, None);
        assert!(!said.contains("None had signed-in users"), "{said}");
        assert!(said.contains("None were yours."), "{said}");
        assert!(
            said.contains("It could not tell whether signed-in users had used 1 address, so it left it for a person."),
            "{said}"
        );

        let lifted = TrialSummary {
            would_act_on: 10,
            would_have_lifted: 1,
            ..TrialSummary::default()
        };
        let said = describe_trial_finished("Password Guessing", Some("Block"), &lifted, None);
        assert!(!said.contains("None had signed-in users"), "{said}");
        assert!(said.contains("None were yours."), "{said}");
        assert!(
            said.contains("A signed-in user was seen later from 1 address it would have blocked, so it would have lifted that block."),
            "{said}"
        );

        let protected_and_cannot_tell = TrialSummary {
            would_act_on: 10,
            spared_protected: 2,
            spared_cannot_tell: 1,
            ..TrialSummary::default()
        };
        let said = describe_trial_finished(
            "Password Guessing",
            Some("Block"),
            &protected_and_cannot_tell,
            None,
        );
        assert!(!said.contains("None had signed-in users"), "{said}");
        assert!(
            said.contains("It left 2 of your own addresses alone."),
            "{said}"
        );
    }

    #[test]
    fn a_finished_trial_says_what_it_would_have_done_and_asks_to_be_turned_on() {
        let summary = TrialSummary {
            would_act_on: 1283,
            ..TrialSummary::default()
        };
        assert_eq!(
            describe_trial_finished("Scanners", Some("Challenge"), &summary, Some("https://oneuptime.example.com/dashboard/p/security-events/automatic-response")),
            "Your Scanners policy has run its week of trial run. In 7 days it would have challenged 1,283 addresses.\n\nNone had signed-in users, and none were yours.\n\nTurn it on from the Automatic Response page: https://oneuptime.example.com/dashboard/p/security-events/automatic-response"
        );
        let summary = TrialSummary {
            would_act_on: 1,
            spared_signed_in: 2,
            would_have_stopped: 1,
            would_have_stopped_addresses: 4,
            spared_unvouched_proxy: 1,
            ..TrialSummary::default()
        };
        let said = describe_trial_finished("Password Guessing", Some("Block"), &summary, None);
        assert!(said.contains("it would have blocked 1 address."));
        assert!(said.contains("It left 2 addresses alone because signed-in users had used them, and 0 addresses because they are yours."));
        assert!(said.contains("It left 1 address for a person: it came through"));
        assert!(said.contains("in an hour once, and paged your security owners. It would have left 4 addresses alone past the hourly limit."));
        assert!(
            said.ends_with("Turn it on from Security Events -> Playbooks -> Automatic Response.")
        );
    }
}

//! The Automatic Response page, read (`POST /security-automatic-response-policy/overview`, Node's
//! `SecurityAutomaticResponsePolicyAPI` and `SecurityAutomaticResponseOverview`): every policy of
//! the project - the three ready ones first, made Off the first time they are read - with where
//! its trial run stands and what it would have done, its time to block (50th and 95th
//! percentiles, day by day, over 30 days), what it did in the last week, the rules it acts on and
//! whether each runs in real time; the destinations that enforce the blocklist and whether each
//! can challenge; and how many of the hour's automatic blocks are taken, of the project's own
//! hourly limit, and whether the security owners were paged about it this hour.

use super::decide::{count_blocks_this_hour, read_limit, was_paged_this_hour};
use super::policy::{ready_policy, PolicyMatch, ACTED_OUTCOMES, SPARED_OUTCOMES};
use super::trial::{read_trial_rows, summarize_trial, TrialSummary};
use crate::caller::RequestHeaders;
use crate::custom_domain_readiness::no_cache_json;
use crate::dashboards_integrations::dashboard_pg_service;
use crate::security_block_destinations::{find_for_project, Destination};
use crate::security_data_hooks::security_automatic_response_policy::READY_KINDS;
use crate::security_data_hooks::security_block_rules::is_for_destination;
use crate::state::PlatformDomainState;
use crate::unserved::{first_refusal, Check, Unserved};
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, NaiveTime, SecondsFormat, Utc};
use ou_db_pg::server_products::ProductKey;
use ou_model_hooks::js;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Who may read it, in Node's order and words: the permission to read the policies. A server
/// without the database to read them from says it does not serve the read.
pub(crate) static AUTOMATIC_RESPONSE_OVERVIEW: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Principal,
        Check::CanRead(
            "SecurityAutomaticResponsePolicy",
            "Reading automatic response policies takes a role that can read playbooks.",
        ),
    ],
    "Reading automatic response policies is not served by this OneUptime server yet.",
);

/// The window time to block is shown over (`SECURITY_AUTOMATIC_RESPONSE_TIME_TO_BLOCK_DAYS`).
pub const TIME_TO_BLOCK_DAYS: i64 = 30;

/// The most actions one summary reads (`SECURITY_AUTOMATIC_RESPONSE_SUMMARY_ROWS`).
const SUMMARY_ROWS: i64 = 20_000;

/// The most rows of a project one read takes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// A ready policy's description (`SECURITY_AUTOMATIC_RESPONSE_READY_POLICIES`).
fn ready_description(kind: &str) -> &'static str {
    match kind {
        "Scanners" => "Challenges an address that probes your app for weaknesses, such as /.env, /wp-admin or path traversal, while every request it sent was turned away.",
        "PasswordGuessing" => "Blocks an address that tries password after password against your sign-in: brute force and password spraying.",
        "KnownBadAddresses" => "Blocks an address your threat intel lists as malicious, as soon as a detection is about it.",
        _ => "",
    }
}

/// The library rules each ready policy acts on, by their Sigma ids, with their titles
/// (`SECURITY_AUTOMATIC_RESPONSE_LIBRARY_RULES`); Known-Bad Addresses acts on the project's threat
/// intel and has none of its own.
pub fn library_rules(kind: &str) -> &'static [(&'static str, &'static str)] {
    match kind {
        "Scanners" => &[
            (
                "cfdf6ad4-7138-4201-8a1c-6bf962335cee",
                "SQL injection attempts",
            ),
            (
                "68d61e5d-79d2-4f41-8c1b-c017f6d0bd52",
                "Path traversal attempts",
            ),
            (
                "866b7566-304e-442b-b1ad-ca08264af493",
                "Log4Shell exploit attempt",
            ),
            (
                "37aac329-ce8b-4ced-9255-4ae49d564451",
                "Scanning for sensitive files",
            ),
            (
                "00146e5e-0b2d-4e09-ad97-91f6f54715fc",
                "Many Cloudflare managed rule hits from one address",
            ),
        ],
        "PasswordGuessing" => &[
            (
                "acf2a37e-301a-46de-87c7-d4343f3a8445",
                "Brute force from one IP address",
            ),
            ("c6b500e1-8b3c-4be3-b303-ef90a0355345", "Password spraying"),
            (
                "1e112332-583d-4fd9-b688-9b5d715d5896",
                "Failed sign-ins, then a success from the same address",
            ),
        ],
        _ => &[],
    }
}

/// A detection rule of the project, as a policy's rules read it.
#[derive(Debug, Clone, Default)]
pub struct ProjectRule {
    /// Its ID.
    pub id: String,
    /// Its name.
    pub name: Option<String>,
    /// Its Sigma YAML.
    pub sigma_rule_yaml: Option<String>,
    /// Whether it is on.
    pub is_enabled: Option<bool>,
    /// Whether it runs in real time.
    pub is_real_time: Option<bool>,
}

/// Whether a project rule is a library rule: its Sigma YAML carries the library rule's id -
/// however the team renamed it - or it has the library rule's name, whatever its case or spacing
/// (`isRuleFromLibraryEntry`).
pub fn is_rule_from_library_entry(rule: &ProjectRule, (id, title): (&str, &str)) -> bool {
    if rule
        .sigma_rule_yaml
        .as_deref()
        .unwrap_or_default()
        .contains(&format!("id: {id}"))
    {
        return true;
    }
    let normalize = |name: &str| js::trim(name).to_lowercase();
    normalize(rule.name.as_deref().unwrap_or_default()) == normalize(title)
}

/// Where one of a policy's rules stands in the project (`getSecurityAutomaticResponseRuleState`).
pub fn rule_state(rule: Option<&ProjectRule>) -> &'static str {
    match rule {
        None => "Missing",
        Some(rule) if rule.is_enabled == Some(false) => "Off",
        Some(rule) if rule.is_real_time == Some(true) => "RealTime",
        Some(_) => "Scheduled",
    }
}

/// The rules a ready policy acts on, and where each stands in the project
/// (`SecurityAutomaticResponseRules.read`).
pub fn describe_rules(kind: &str, rules: &[ProjectRule]) -> Vec<Value> {
    library_rules(kind)
        .iter()
        .map(|entry| {
            let rule = rules
                .iter()
                .find(|rule| is_rule_from_library_entry(rule, *entry));
            json!({
                "libraryRuleId": entry.0,
                "title": rule
                    .and_then(|rule| rule.name.as_deref())
                    .filter(|name| !name.is_empty())
                    .unwrap_or(entry.1),
                "detectionRuleId": rule.map(|rule| rule.id.clone()),
                "state": rule_state(rule),
            })
        })
        .collect()
}

/// A policy as its trial reads it.
#[derive(Debug, Clone, Default)]
pub struct TrialShape {
    /// Off, TrialRun or On.
    pub mode: Option<String>,
    /// When its trial run started.
    pub trial_started_at: Option<DateTime<Utc>>,
    /// When its trial run ends.
    pub trial_ends_at: Option<DateTime<Utc>>,
    /// When its trial run finished.
    pub trial_finished_at: Option<DateTime<Utc>>,
}

/// Whether a policy has finished its trial run: a whole week of recording what it would have
/// done (`hasSecurityAutomaticResponseTrialFinished`).
fn has_trial_finished(policy: &TrialShape, now: DateTime<Utc>) -> bool {
    policy.trial_finished_at.is_some()
        || (policy.mode.as_deref() == Some("TrialRun")
            && policy.trial_ends_at.is_some_and(|ends| ends <= now))
}

/// Where a policy's trial run stands (`getSecurityAutomaticResponseTrialState`).
pub fn trial_state(policy: &TrialShape, now: DateTime<Utc>) -> &'static str {
    if has_trial_finished(policy, now) {
        return "Finished";
    }
    match policy.mode.as_deref() {
        Some("TrialRun") => "Running",
        Some("On") => "Skipped",
        _ if policy.trial_started_at.is_some() => "Stopped",
        _ => "NotStarted",
    }
}

/// The whole days left of a trial run still running: 0 once it is up
/// (`getSecurityAutomaticResponseTrialDaysLeft`).
pub fn trial_days_left(policy: &TrialShape, now: DateTime<Utc>) -> i64 {
    let Some(ends) = policy.trial_ends_at else {
        return 0;
    };
    let left_ms = (ends - now).num_milliseconds();
    if left_ms <= 0 {
        return 0;
    }
    let day_ms = Duration::days(1).num_milliseconds();
    left_ms.saturating_add(day_ms - 1) / day_ms
}

/// The value at a percentile of sorted values: the nearest rank (`getPercentile`).
fn percentile(sorted: &[i64], at: usize) -> Option<i64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (at * sorted.len()).div_ceil(100);
    sorted.get(rank.clamp(1, sorted.len()) - 1).copied()
}

/// The 50th and 95th percentiles of some times to block (`getTimeToBlockStats`).
fn time_to_block_stats(seconds: &[i64]) -> Value {
    let mut sorted: Vec<i64> = seconds
        .iter()
        .copied()
        .filter(|value| *value >= 0)
        .collect();
    sorted.sort_unstable();
    json!({
        "count": sorted.len(),
        "p50InSeconds": percentile(&sorted, 50),
        "p95InSeconds": percentile(&sorted, 95),
    })
}

/// Time to block over the `days` days to `now`, and day by day: each block that took hold counts
/// on the day it took hold (`summarizeTimeToBlock`).
pub fn summarize_time_to_block(
    rows: &[(DateTime<Utc>, i64)],
    now: DateTime<Utc>,
    days: i64,
) -> Value {
    let today = now.date_naive().and_time(NaiveTime::MIN).and_utc();
    let first_day = today - Duration::days(days.max(1) - 1);
    let mut by_day: HashMap<String, Vec<i64>> = HashMap::new();
    let mut all: Vec<i64> = Vec::new();
    for (applied_at, seconds) in rows {
        if *applied_at < first_day {
            continue;
        }
        by_day
            .entry(applied_at.format("%Y-%m-%d").to_string())
            .or_default()
            .push(*seconds);
        all.push(*seconds);
    }
    let mut day_rows: Vec<Value> = Vec::new();
    let mut day = first_day;
    while day <= today {
        let name = day.format("%Y-%m-%d").to_string();
        let mut stats =
            time_to_block_stats(by_day.get(&name).map(Vec::as_slice).unwrap_or_default());
        if let Some(object) = stats.as_object_mut() {
            object.insert("day".to_string(), json!(name));
        }
        day_rows.push(stats);
        day += Duration::days(1);
    }
    let mut summary = time_to_block_stats(&all);
    if let Some(object) = summary.as_object_mut() {
        object.insert("days".to_string(), json!(day_rows));
    }
    summary
}

/// The destinations that enforce a policy's blocks, and whether each can challenge: those that
/// hold an address blocked at the edge, as a policy blocks one. An endpoint product holds an
/// address only when it is blocked everywhere, which a policy never asks, so it is not one
/// (`describeSecurityAutomaticResponseDestinations`).
pub fn describe_destinations(destinations: &[Destination]) -> Vec<Value> {
    destinations
        .iter()
        .filter(|destination| {
            is_for_destination(
                destination.enforces_on_every_machine,
                Some("IpAddress"),
                Some("Edge"),
            )
        })
        .map(|destination| {
            json!({
                "name": destination.name,
                "provider": destination.provider.as_str(),
                "canChallenge": destination.can_challenge,
            })
        })
        .collect()
}

/// What a policy matches, as the page reads it (`readSecurityAutomaticResponseMatch`).
fn match_json(matches: &PolicyMatch) -> Value {
    json!({
        "mitreTechniques": matches.mitre_techniques,
        "detectionRuleIds": matches.detection_rule_ids,
        "requiresThreatIntel": matches.requires_threat_intel,
        "requiresEveryRequestTurnedAway": matches.requires_every_request_turned_away,
    })
}

/// What a trial run would have done, as the page reads it.
fn trial_summary_json(summary: &TrialSummary) -> Value {
    json!({
        "wouldActOn": summary.would_act_on,
        "wouldHaveLifted": summary.would_have_lifted,
        "sparedSignedIn": summary.spared_signed_in,
        "sparedProtected": summary.spared_protected,
        "sparedCannotTell": summary.spared_cannot_tell,
        "sparedUnvouchedProxy": summary.spared_unvouched_proxy,
        "wouldHaveStopped": summary.would_have_stopped,
    })
}

/// A time as the page reads it: ISO 8601 with milliseconds.
fn iso(at: Option<DateTime<Utc>>) -> Value {
    at.map_or(Value::Null, |at| {
        json!(at.to_rfc3339_opts(SecondsFormat::Millis, true))
    })
}

/// Makes the ready policies the project has not got, Off; one made by another reader at the same
/// moment, or that fails, is read again on the next look (`ensureReadyPolicies`).
async fn ensure_ready_policies(pool: &PgPool, project_id: Uuid) {
    for kind in READY_KINDS {
        let Some(ready) = ready_policy(kind) else {
            continue;
        };
        let made = sqlx::query(
            r#"INSERT INTO "SecurityAutomaticResponsePolicy" ("_id", "version", "projectId", "kind",
                   "name", "description", "mode", "blockAction", "duration", "matchConditions",
                   "createdAt", "updatedAt")
               SELECT $1, 1, $2, $3, $4, $5, 'Off', $6, $7, $8, NOW(), NOW()
               WHERE NOT EXISTS (SELECT 1 FROM "SecurityAutomaticResponsePolicy"
                                 WHERE "projectId" = $2 AND "kind" = $3 AND "deletedAt" IS NULL)
               ON CONFLICT DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(kind)
        .bind(&ready.name)
        .bind(ready_description(kind))
        .bind(ready.block_action)
        .bind(ready.duration.as_str())
        .bind(match_json(&ready.matches))
        .execute(pool)
        .await;
        if let Err(error) = made {
            tracing::debug!(%project_id, kind, %error, "SecurityAutomaticResponsePolicyService: a ready policy was not made just now");
        }
    }
}

/// A policy as the page reads it.
#[derive(Debug, Clone)]
struct PolicyRow {
    id: Uuid,
    kind: Option<String>,
    name: Option<String>,
    description: Option<String>,
    block_action: Option<String>,
    duration: Option<String>,
    match_conditions: Option<Value>,
    trial: TrialShape,
    trial_skipped_at: Option<DateTime<Utc>>,
    turned_on_at: Option<DateTime<Utc>>,
    turned_on_by: Option<String>,
    created_at: DateTime<Utc>,
}

/// The project's policies: the ready ones first, in their order, then the project's own, oldest
/// first (`sortSecurityAutomaticResponsePolicies`).
async fn read_policies(pool: &PgPool, project_id: Uuid) -> Result<Vec<PolicyRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT policy."_id", policy."kind", policy."name", policy."description", policy."mode",
                  policy."blockAction", policy."duration", policy."matchConditions",
                  policy."trialStartedAt", policy."trialEndsAt", policy."trialFinishedAt",
                  policy."trialSkippedAt", policy."turnedOnAt", policy."createdAt",
                  person."name" AS "turnedOnByName", person."email" AS "turnedOnByEmail"
           FROM "SecurityAutomaticResponsePolicy" policy
           LEFT JOIN "User" person ON person."_id" = policy."turnedOnByUserId"
           WHERE policy."projectId" = $1 AND policy."deletedAt" IS NULL
           ORDER BY policy."createdAt" DESC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    let mut policies = rows
        .iter()
        .map(|row| {
            let text = |column: &str| -> Result<Option<String>, sqlx::Error> {
                Ok(row
                    .try_get::<Option<String>, _>(column)?
                    .filter(|value| !value.is_empty()))
            };
            Ok(PolicyRow {
                id: row.try_get("_id")?,
                kind: text("kind")?,
                name: text("name")?,
                description: text("description")?,
                block_action: text("blockAction")?,
                duration: text("duration")?,
                match_conditions: row.try_get("matchConditions")?,
                trial: TrialShape {
                    mode: text("mode")?,
                    trial_started_at: row.try_get("trialStartedAt")?,
                    trial_ends_at: row.try_get("trialEndsAt")?,
                    trial_finished_at: row.try_get("trialFinishedAt")?,
                },
                trial_skipped_at: row.try_get("trialSkippedAt")?,
                turned_on_at: row.try_get("turnedOnAt")?,
                turned_on_by: text("turnedOnByName")?.or(text("turnedOnByEmail")?),
                created_at: row.try_get("createdAt")?,
            })
        })
        .collect::<Result<Vec<PolicyRow>, sqlx::Error>>()?;
    let rank = |policy: &PolicyRow| {
        READY_KINDS
            .iter()
            .position(|kind| policy.kind.as_deref() == Some(*kind))
            .unwrap_or(READY_KINDS.len())
    };
    policies.sort_by(|a, b| rank(a).cmp(&rank(b)).then(a.created_at.cmp(&b.created_at)));
    Ok(policies)
}

/// The project's detection rules, as a policy's rules read them.
async fn read_project_rules(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<ProjectRule>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "sigmaRuleYaml", "isEnabled", "isRealTime" FROM "DetectionRule"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(ProjectRule {
                id: row.try_get::<Uuid, _>("_id")?.to_string(),
                name: row.try_get("name")?,
                sigma_rule_yaml: row.try_get("sigmaRuleYaml")?,
                is_enabled: row.try_get("isEnabled")?,
                is_real_time: row.try_get("isRealTime")?,
            })
        })
        .collect()
}

/// Time to block of the policy's blocks that took hold in the last 30 days.
async fn read_time_to_block(
    pool: &PgPool,
    policy_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Value, sqlx::Error> {
    let rows: Vec<(DateTime<Utc>, i32)> = sqlx::query_as(
        r#"SELECT "appliedAt", "timeToBlockInSeconds" FROM "SecurityAutomaticResponseAction"
           WHERE "securityAutomaticResponsePolicyId" = $1 AND "isTrialRun" = FALSE
             AND "appliedAt" >= $2 AND "timeToBlockInSeconds" IS NOT NULL AND "deletedAt" IS NULL
           ORDER BY "appliedAt" ASC
           LIMIT $3"#,
    )
    .bind(policy_id)
    .bind(now - Duration::days(TIME_TO_BLOCK_DAYS))
    .bind(SUMMARY_ROWS)
    .fetch_all(pool)
    .await?;
    let rows: Vec<(DateTime<Utc>, i64)> = rows
        .into_iter()
        .map(|(at, seconds)| (at, i64::from(seconds)))
        .collect();
    Ok(summarize_time_to_block(&rows, now, TIME_TO_BLOCK_DAYS))
}

/// What the policy did in the last 7 days, on: blocks made, and addresses a guardrail spared.
async fn read_last_week(
    pool: &PgPool,
    policy_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Value, sqlx::Error> {
    let since = now - Duration::days(7);
    let mut counts = [0_i64; 2];
    for (count, outcomes) in counts
        .iter_mut()
        .zip([&ACTED_OUTCOMES[..], &SPARED_OUTCOMES[..]])
    {
        let outcomes: Vec<String> = outcomes
            .iter()
            .map(|outcome| (*outcome).to_string())
            .collect();
        *count = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "SecurityAutomaticResponseAction"
               WHERE "securityAutomaticResponsePolicyId" = $1 AND "isTrialRun" = FALSE
                 AND "outcome" = ANY($2) AND "createdAt" >= $3 AND "deletedAt" IS NULL"#,
        )
        .bind(policy_id)
        .bind(&outcomes)
        .bind(since)
        .fetch_one(pool)
        .await?;
    }
    Ok(json!({ "acted": counts[0], "spared": counts[1] }))
}

/// One policy, as the page draws it.
async fn read_policy(
    pool: &PgPool,
    policy: &PolicyRow,
    rules: &[ProjectRule],
    now: DateTime<Utc>,
) -> Result<Value, sqlx::Error> {
    // What its trial run would have done, over its week (or so far); null before it ever ran one.
    let trial_summary = match policy.trial.trial_started_at {
        None => Value::Null,
        Some(from) => {
            let end = policy
                .trial
                .trial_finished_at
                .or(policy.trial.trial_ends_at)
                .unwrap_or(now)
                + Duration::days(1);
            let rows = read_trial_rows(pool, policy.id, from, end.min(now)).await?;
            trial_summary_json(&summarize_trial(&rows))
        }
    };
    let kind = policy.kind.as_deref().unwrap_or_default();
    let rules = if library_rules(kind).is_empty() {
        Vec::new()
    } else {
        describe_rules(kind, rules)
    };
    Ok(json!({
        "_id": policy.id.to_string(),
        "kind": policy.kind,
        "name": policy.name.clone().unwrap_or_default(),
        "description": policy.description.clone().unwrap_or_default(),
        "mode": policy.trial.mode,
        "blockAction": policy.block_action,
        "duration": policy.duration,
        "matchConditions": match_json(&PolicyMatch::read(policy.match_conditions.as_ref())),
        "trialStartedAt": iso(policy.trial.trial_started_at),
        "trialEndsAt": iso(policy.trial.trial_ends_at),
        "trialFinishedAt": iso(policy.trial.trial_finished_at),
        "trialSkippedAt": iso(policy.trial_skipped_at),
        "turnedOnAt": iso(policy.turned_on_at),
        "turnedOnBy": policy.turned_on_by,
        "trialState": trial_state(&policy.trial, now),
        "trialDaysLeft": trial_days_left(&policy.trial, now),
        "trialSummary": trial_summary,
        "timeToBlock": read_time_to_block(pool, policy.id, now).await?,
        "lastWeek": read_last_week(pool, policy.id, now).await?,
        "rules": rules,
    }))
}

/// The page, read (`SecurityAutomaticResponseOverview.read`).
async fn read_overview(
    state: &PlatformDomainState,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Value, String> {
    let now = Utc::now();
    ensure_ready_policies(pool, project_id).await;
    let policies = read_policies(pool, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let rules = if policies
        .iter()
        .any(|policy| !library_rules(policy.kind.as_deref().unwrap_or_default()).is_empty())
    {
        read_project_rules(pool, project_id)
            .await
            .map_err(|error| error.to_string())?
    } else {
        Vec::new()
    };
    let mut policies_json: Vec<Value> = Vec::new();
    for policy in &policies {
        policies_json.push(
            read_policy(pool, policy, &rules, now)
                .await
                .map_err(|error| error.to_string())?,
        );
    }
    let found = find_for_project(&dashboard_pg_service(pool, state), project_id).await;
    let blocks_this_hour =
        count_blocks_this_hour(pool, project_id, Uuid::nil(), false, now).await?;
    let max_blocks_per_hour = read_limit(pool, project_id).await?;
    let paged_this_hour = was_paged_this_hour(pool, project_id, now).await?;
    Ok(json!({
        "policies": policies_json,
        "destinations": describe_destinations(&found.destinations),
        // A kind of destination could not be listed: the page cannot tell nothing enforces the
        // blocklist.
        "destinationsCannotTell": !found.failed_providers.is_empty(),
        "blocksThisHour": blocks_this_hour,
        "maxBlocksPerHour": max_blocks_per_hour,
        "pagedThisHour": paged_this_hour,
    }))
}

/// `POST /security-automatic-response-policy/overview`.
pub(crate) async fn post_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        AUTOMATIC_RESPONSE_OVERVIEW.checks,
        AUTOMATIC_RESPONSE_OVERVIEW.envelope,
        &state,
        &headers,
        &no_params,
        &body,
    )
    .await
    {
        return refused;
    }
    let project = match headers.props() {
        Ok(props) => props
            .normalized_tenant_id()
            .and_then(|id| Uuid::parse_str(&id).ok()),
        Err(refused) => return refused.into_response(),
    };
    let (Some(pool), Some(project)) = (state.store.pg_pool(), project) else {
        return AUTOMATIC_RESPONSE_OVERVIEW
            .answer_with_state(&state, &headers, &no_params, &body)
            .await;
    };
    match read_overview(&state, pool, project).await {
        Ok(overview) => no_cache_json(overview),
        Err(error) => PlatformError::Internal(format!(
            "Could not read the automatic response policies: {error}"
        ))
        .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(day: u32, hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, day, hour, 0, 0)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn a_trial_stands_where_its_dates_and_mode_put_it() {
        let now = at(20, 12);
        let running = TrialShape {
            mode: Some("TrialRun".to_string()),
            trial_started_at: Some(at(18, 12)),
            trial_ends_at: Some(at(25, 12)),
            trial_finished_at: None,
        };
        assert_eq!(trial_state(&running, now), "Running");
        assert_eq!(trial_days_left(&running, now), 5);
        assert_eq!(trial_days_left(&running, at(25, 11)), 1);
        assert_eq!(trial_state(&running, at(25, 12)), "Finished");
        let stopped = TrialShape {
            mode: Some("Off".to_string()),
            ..running.clone()
        };
        assert_eq!(trial_state(&stopped, now), "Stopped");
        let skipped = TrialShape {
            mode: Some("On".to_string()),
            ..running.clone()
        };
        assert_eq!(trial_state(&skipped, now), "Skipped");
        assert_eq!(trial_state(&TrialShape::default(), now), "NotStarted");
        assert_eq!(trial_days_left(&TrialShape::default(), now), 0);
    }

    #[test]
    fn time_to_block_is_read_day_by_day_at_its_percentiles() {
        let now = at(20, 12);
        let summary = summarize_time_to_block(
            &[
                (at(19, 1), 40),
                (at(19, 2), 10),
                (at(20, 3), 30),
                (at(1, 3), 99),
            ],
            now,
            3,
        );
        assert_eq!(summary["count"], 3);
        assert_eq!(summary["p50InSeconds"], 30);
        assert_eq!(summary["p95InSeconds"], 40);
        assert_eq!(
            summary["days"],
            json!([
                { "day": "2026-11-18", "count": 0, "p50InSeconds": null, "p95InSeconds": null },
                { "day": "2026-11-19", "count": 2, "p50InSeconds": 10, "p95InSeconds": 40 },
                { "day": "2026-11-20", "count": 1, "p50InSeconds": 30, "p95InSeconds": 30 },
            ])
        );
    }

    #[test]
    fn a_ready_policys_rules_are_the_projects_by_sigma_id_or_name() {
        let rules = [
            ProjectRule {
                id: "a".to_string(),
                name: Some("Our SQLi rule".to_string()),
                sigma_rule_yaml: Some(
                    "title: x\nid: cfdf6ad4-7138-4201-8a1c-6bf962335cee\n".to_string(),
                ),
                is_enabled: Some(true),
                is_real_time: Some(true),
            },
            ProjectRule {
                id: "b".to_string(),
                name: Some("  path TRAVERSAL attempts ".to_string()),
                sigma_rule_yaml: None,
                is_enabled: Some(false),
                is_real_time: None,
            },
            ProjectRule {
                id: "c".to_string(),
                name: Some("Log4Shell exploit attempt".to_string()),
                sigma_rule_yaml: None,
                is_enabled: Some(true),
                is_real_time: Some(false),
            },
        ];
        let described = describe_rules("Scanners", &rules);
        assert_eq!(described.len(), 5);
        assert_eq!(
            described[0],
            json!({ "libraryRuleId": "cfdf6ad4-7138-4201-8a1c-6bf962335cee", "title": "Our SQLi rule", "detectionRuleId": "a", "state": "RealTime" })
        );
        assert_eq!(described[1]["state"], "Off");
        assert_eq!(described[2]["state"], "Scheduled");
        assert_eq!(
            described[3],
            json!({ "libraryRuleId": "37aac329-ce8b-4ced-9255-4ae49d564451", "title": "Scanning for sensitive files", "detectionRuleId": null, "state": "Missing" })
        );
        assert!(describe_rules("KnownBadAddresses", &rules).is_empty());
    }
}

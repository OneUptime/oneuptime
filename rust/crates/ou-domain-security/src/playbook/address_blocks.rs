//! A playbook's blocks (`SecurityPlaybookAddressBlocks.ts`): each address put on the project's
//! blocklist for the case, and what became of it - where it is enforced, or that nothing
//! enforces it, which fails the step - and the blocks a step lifts.

use super::action::PlaybookAction;
use super::actions::{Outcome, StepContext};
use super::result::{StepStatus, Target, TargetState};
use super::step::read_block_settings;
use super::targets;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::{DbError, InteractionProps};
use ou_domain_platform::security_data_hooks::common::{id_of, object, table};
use ou_domain_platform::security_data_hooks::security_block_rules::{
    find_covering, is_in_force, read_value, Candidate, IndicatorValue, Reach, Source,
};
use ou_domain_platform::security_data_hooks::security_case_feed::EVENT_RESPONSE_ACTION;
use ou_domain_platform::security_detection::default_ssrf_policy;
use ou_domain_platform::security_playbook_blocklist::reconcile_project_blocklist;
use ou_domain_platform::security_protected_entities::protected_rules;
use ou_domain_platform::security_signals::entities::ENTITY_IP_ADDRESS;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::js;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use uuid::Uuid;

const REASON_MAX_LENGTH: usize = 500;
/// How lately a destination has to have confirmed a block for it to be said to hold it.
const CONFIRMATION_MAX_AGE_IN_MINUTES: i64 = 10;
/// Why a step that blocked fails where nothing enforces a blocklist.
const NOT_ENFORCED_ANYWHERE: &str =
    "Not enforced anywhere: connect Cloudflare, AWS WAF or a firewall.";

/// An active block of the project.
#[derive(Debug, Clone)]
struct ActiveBlock {
    id: Uuid,
    value: String,
}

/// The block that covers `value` at the edge, if any (`findCoveringBlock`).
async fn covering_block(
    deps: &ExecutorDeps,
    project_id: Uuid,
    value: &IndicatorValue,
) -> Result<Option<ActiveBlock>, String> {
    let rows: Vec<(Uuid, String, Option<String>, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "_id", "value", "reach", "expiresAt" FROM "SecurityBlock"
           WHERE "projectId" = $1 AND "state" = 'Active' AND "deletedAt" IS NULL
             AND ("value" = $2 OR "indicatorType" = 'IP Range')"#,
    )
    .bind(project_id)
    .bind(&value.value)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| format!("The project's blocks could not be read: {error}"))?;
    let now = Utc::now();
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|(_, _, _, expires_at)| is_in_force(Some("Active"), expires_at.map(Some), now))
        .collect();
    let candidates: Vec<Candidate> = rows
        .iter()
        .map(|(_, value, reach, _)| Candidate {
            value: value.clone(),
            reach: reach.clone(),
        })
        .collect();
    Ok(find_covering(value, &candidates, Reach::Edge)
        .and_then(|index| rows.get(index))
        .map(|(id, value, _, _)| ActiveBlock {
            id: *id,
            value: value.clone(),
        }))
}

/// When a block of `duration` ends (`getSecurityBlockExpiry`); none for one until it is lifted.
fn expiry(duration: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let days = match duration {
        "OneHour" => return Some(now + Duration::hours(1)),
        "SevenDays" => 7,
        "ThirtyDays" => 30,
        "UntilLifted" => return None,
        _ => 1,
    };
    Some(now + Duration::days(days))
}

fn names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// A block made, and what its destinations say of it.
#[derive(Debug, Clone, Default)]
struct Made {
    is_challenge: bool,
    expires_at: Option<DateTime<Utc>>,
    enforced_at: Vec<String>,
    pending_at: Vec<String>,
    refused_at: Vec<String>,
}

impl Made {
    /// What became of the block, and whether any destination holds it or is about to
    /// (`describeAddressBlockMade`).
    fn describe(&self, has_destinations: bool) -> (String, bool) {
        let verb = if self.is_challenge { "challenged" } else { "blocked" };
        let until = self.expires_at.map_or_else(
            || "until someone lifts it".to_string(),
            |at| format!("until {} UTC", at.format("%Y-%m-%d %H:%M")),
        );
        if !has_destinations {
            let nowhere = format!("{verb} {until}, but nothing enforces your blocklist");
            return (nowhere, false);
        }
        let (held, is_held) = if !self.enforced_at.is_empty() {
            (format!("enforced at {}", names(&self.enforced_at)), true)
        } else if !self.pending_at.is_empty() {
            (format!("being applied at {}", names(&self.pending_at)), true)
        } else if self.refused_at.is_empty() {
            ("but no destination holds it yet".to_string(), false)
        } else {
            return (
                format!("{verb} {until}, but {}", self.refused_at.join("; ")),
                false,
            );
        };
        let mut said = vec![format!("{verb} {until}, {held}")];
        said.extend(self.refused_at.iter().cloned());
        (said.join("; "), is_held)
    }
}

/// Whether the project has anywhere at the edge that enforces its blocklist
/// (`SecurityBlockDestinations.findForProject`).
async fn has_destinations(deps: &ExecutorDeps, project_id: Uuid) -> Result<bool, String> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "SecurityBlocklistFeed"
                          WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "revokedAt" IS NULL)
               OR EXISTS (SELECT 1 FROM "SecurityBlockCloudWaf"
                          WHERE "projectId" = $1 AND "deletedAt" IS NULL)
               OR EXISTS (SELECT 1 FROM "SecurityEventConnection"
                          WHERE "projectId" = $1 AND "deletedAt" IS NULL
                            AND "provider" IN ('cloudflare', 'crowdsec')
                            AND "blockingSettings"->>'isEnabled' = 'true')"#,
    )
    .bind(project_id)
    .fetch_one(&deps.pool)
    .await
    .map_err(|error| format!("Where the project's blocklist is enforced could not be read: {error}"))
}

/// What the destinations say of a block now (`getSecurityBlockEnforcementSummary`).
async fn read_enforcement(
    deps: &ExecutorDeps,
    block_id: Uuid,
    made: &mut Made,
) -> Result<(), String> {
    let rows: Vec<(String, Option<String>, Option<DateTime<Utc>>, Option<String>)> =
        sqlx::query_as(
            r#"SELECT "state", "destinationName", "lastConfirmedAt", "error"
               FROM "SecurityBlockEnforcement" WHERE "securityBlockId" = $1 AND "deletedAt" IS NULL
               ORDER BY "destinationName""#,
        )
        .bind(block_id)
        .fetch_all(&deps.pool)
        .await
        .map_err(|error| format!("Where the block is enforced could not be read: {error}"))?;
    let confirmed_since = Utc::now() - Duration::minutes(CONFIRMATION_MAX_AGE_IN_MINUTES);
    for (state, name, confirmed_at, error) in rows {
        let name = name.unwrap_or_default().trim().to_string();
        match state.as_str() {
            "Removed" | "Removing" => {}
            "Applied" if confirmed_at.is_some_and(|at| at >= confirmed_since) => {
                made.enforced_at.push(name);
            }
            "Pending" => made.pending_at.push(name),
            _ => made.refused_at.push(match error.filter(|error| !error.is_empty()) {
                Some(error) => {
                    let error = error.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
                    format!("not applied at {name}: {error}")
                }
                None => format!("not applied at {name}"),
            }),
        }
    }
    Ok(())
}

/// Puts each address the step acts on onto the blocklist (`block`).
///
/// # Errors
///
/// When what the project protects, or what enforces its blocklist, cannot be read.
pub async fn block(context: &StepContext<'_>) -> Result<Outcome, String> {
    let (deps, case) = (context.deps, context.case);
    let targets = protected_targets(context).await?;
    if !targets.iter().any(Target::is_proposed) {
        return Ok(nothing(targets));
    }
    let has_destinations = has_destinations(deps, case.project_id).await?;
    let (action, duration) = read_block_settings(&context.step.config);
    let mut blocked = Vec::new();
    let mut outcomes = Vec::new();
    for target in targets {
        if !target.is_proposed() {
            outcomes.push((target, None));
            continue;
        }
        match block_one(context, &target.value, action, duration).await {
            Ok(Blocked::Now(id, made)) => {
                blocked.push(id);
                outcomes.push((target, Some((id, made))));
            }
            Ok(Blocked::Already(detail)) => {
                outcomes.push((target.with(TargetState::AlreadyDone, detail), None));
            }
            Err(error) => outcomes.push((target.with(TargetState::Failed, error), None)),
        }
    }
    if !blocked.is_empty() && has_destinations {
        let policy = default_ssrf_policy(deps);
        if let Err(error) = reconcile_project_blocklist(deps, case.project_id, &policy).await {
            tracing::error!("SecurityPlaybookAddressBlocks: could not reconcile project {}'s blocklist after a block; the queued reconcile applies it: {error}", case.project_id);
        }
    }
    let mut targets = Vec::new();
    let mut not_enforced = Vec::new();
    for (target, made) in outcomes {
        let Some((id, mut made)) = made else {
            targets.push(target);
            continue;
        };
        if has_destinations {
            if let Err(error) = read_enforcement(deps, id, &mut made).await {
                tracing::error!("SecurityPlaybookAddressBlocks: {error}");
            }
        }
        let (detail, is_held) = made.describe(has_destinations);
        if !is_held {
            not_enforced.push(target.value.clone());
        }
        targets.push(target.with(TargetState::Done, detail));
    }
    Ok(summarize(
        PlaybookAction::BlockAddress,
        targets,
        &not_enforced,
        has_destinations,
    ))
}

/// What a block of one address came to.
enum Blocked {
    Now(Uuid, Made),
    Already(String),
}

async fn block_one(
    context: &StepContext<'_>,
    value: &str,
    action: &'static str,
    duration: &'static str,
) -> Result<Blocked, String> {
    let (deps, case, run) = (context.deps, context.case, context.run);
    let already = |read: &IndicatorValue, by: &str| {
        Blocked::Already(if by == read.value {
            "already blocked".to_string()
        } else {
            format!("already blocked (covered by {by})")
        })
    };
    let read = read_value(value).ok_or("not an address the blocklist holds")?;
    if let Some(by) = covering_block(deps, case.project_id, &read).await? {
        return Ok(already(&read, &by.value));
    }
    let expires_at = expiry(duration, Utc::now());
    let is_persons = run.is_one_step && run.triggered_by.is_some() && !run.is_ai();
    let source = if run.is_ai() {
        Source::OneUptimeAi
    } else if is_persons {
        Source::Person
    } else if run.policy_id.is_some() {
        Source::AutomaticResponse
    } else {
        Source::Playbook
    };
    let mut record = object([
        ("projectId", json!(case.project_id)),
        ("value", json!(value)),
        ("action", json!(action)),
        (
            "expiresAt",
            json!(expires_at.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))),
        ),
        ("securityCaseId", json!(case.id)),
        ("source", json!(source.as_str())),
        ("securityPlaybookRunId", json!(run.id)),
    ]);
    let reason = js::slice(case.title.trim(), REASON_MAX_LENGTH);
    if !reason.is_empty() {
        record.insert("reason".to_string(), json!(reason));
    }
    if let Some(policy_id) = run.policy_id {
        record.insert(
            "securityAutomaticResponsePolicyId".to_string(),
            json!(policy_id),
        );
        if action == "Challenge" {
            record.insert("challengeFallsBackToBlock".to_string(), Value::Bool(true));
        }
    }
    let props = InteractionProps {
        user_id: run
            .triggered_by
            .filter(|_| is_persons)
            .map(|id| id.to_string()),
        ..InteractionProps::root()
    };
    let blocks = table("SecurityBlock").map_err(|error| error.to_string())?;
    let created = deps.service.create(blocks, record, &props, Vec::new()).await;
    match created {
        Ok(created) => {
            let id = id_of(&created.record, "_id")
                .and_then(|id| Uuid::parse_str(&id).ok())
                .ok_or("The block was made with no id.")?;
            Ok(Blocked::Now(
                id,
                Made {
                    is_challenge: action == "Challenge",
                    expires_at,
                    ..Made::default()
                },
            ))
        }
        // Another block of it may have been made meanwhile.
        Err(error) => match covering_block(deps, case.project_id, &read).await {
            Ok(Some(by)) => Ok(already(&read, &by.value)),
            _ => Err(match error {
                DbError::BadData(message) => message,
                error => error.to_string(),
            }),
        },
    }
}

/// The step's targets with what the project protects now left alone.
async fn protected_targets(context: &StepContext<'_>) -> Result<Vec<Target>, String> {
    let Some(targets) = &context.targets else {
        return targets::select(context.deps, context.case, ENTITY_IP_ADDRESS).await;
    };
    let project_id = context.case.project_id.to_string();
    let rules = protected_rules(&context.deps.service, &project_id, ENTITY_IP_ADDRESS)
        .await
        .map_err(|error| format!("The project's protected list could not be read: {error}"))?;
    Ok(targets::protect(targets.clone(), &rules))
}

fn nothing(targets: Vec<Target>) -> Outcome {
    Outcome {
        status: StepStatus::Skipped,
        event_type: EVENT_RESPONSE_ACTION,
        targets: Some(targets.clone()),
        ..Outcome::succeeded(targets::nothing_to_act_on(ENTITY_IP_ADDRESS, &targets))
    }
}

/// Lifts the block of each address the step acts on (`lift`).
///
/// # Errors
///
/// When what the project protects cannot be read.
pub async fn lift(context: &StepContext<'_>) -> Result<Outcome, String> {
    let targets = protected_targets(context).await?;
    if !targets.iter().any(Target::is_proposed) {
        return Ok(nothing(targets));
    }
    let reason = if context.run.is_ai() {
        let ai = super::engine::ai_name(context.deps).await;
        format!("Lifted by {ai}, closing the case.")
    } else {
        format!("Lifted by playbook {}.", context.run.playbook_name)
    };
    let mut lifted = Vec::new();
    for target in targets {
        if !target.is_proposed() {
            lifted.push(target);
            continue;
        }
        let (state, detail) = lift_one(
            context.deps,
            context.case.project_id,
            &target.value,
            None,
            Some(&reason),
            &InteractionProps::root(),
        )
        .await
        .unwrap_or_else(|error| (TargetState::Failed, error));
        lifted.push(target.with(state, detail));
    }
    Ok(summarize(
        PlaybookAction::LiftAddressBlock,
        lifted,
        &[],
        true,
    ))
}

/// Lifts the block of one address - only the one `run_id` made, when it names a run - and says
/// what became of it (`liftOne`).
///
/// # Errors
///
/// When the block cannot be read or lifted.
pub async fn lift_one(
    deps: &ExecutorDeps,
    project_id: Uuid,
    value: &str,
    run_id: Option<Uuid>,
    reason: Option<&str>,
    props: &InteractionProps,
) -> Result<(TargetState, String), String> {
    let Some(read) = read_value(value) else {
        return Ok((
            TargetState::NotFound,
            "not an address the blocklist holds".to_string(),
        ));
    };
    let block: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityBlock"
           WHERE "projectId" = $1 AND "state" = 'Active' AND "value" = $2 AND "deletedAt" IS NULL
             AND ($3::uuid IS NULL OR "securityPlaybookRunId" = $3) LIMIT 1"#,
    )
    .bind(project_id)
    .bind(&read.value)
    .bind(run_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| format!("The project's blocks could not be read: {error}"))?;
    let Some(block) = block else {
        let covering = covering_block(deps, project_id, &read).await?;
        return Ok(match covering.filter(|by| by.value != read.value) {
            Some(by) => (
                TargetState::Failed,
                format!(
                    "blocked by the range {}, which this step leaves alone: lift it on the Blocklist",
                    by.value
                ),
            ),
            None => (TargetState::AlreadyDone, "not blocked".to_string()),
        });
    };
    let mut data = object([("state", json!("Lifted"))]);
    if let Some(reason) = reason {
        data.insert("liftReason".to_string(), json!(reason));
    }
    let blocks = table("SecurityBlock").map_err(|error| error.to_string())?;
    deps.service
        .update_one_by_id(blocks, block, data, None, props)
        .await
        .map_err(|error| error.to_string())?;
    Ok((TargetState::Done, "lifted".to_string()))
}

/// What a step that blocks or lifts did (`summarize`): it fails when an address could not be, or
/// when nothing holds what it blocked.
fn summarize(
    action: PlaybookAction,
    targets: Vec<Target>,
    not_enforced: &[String],
    has_destinations: bool,
) -> Outcome {
    let of = |states: &[TargetState]| -> Vec<&Target> {
        targets
            .iter()
            .filter(|target| states.contains(&target.state))
            .collect()
    };
    let acted_on: Vec<&str> = of(&[TargetState::Done, TargetState::AlreadyDone])
        .into_iter()
        .map(|target| target.value.as_str())
        .collect();
    let failures = of(&[TargetState::Failed, TargetState::NotFound]);
    let none = format!("{}: no address of the case could be acted on.", action.title());
    let summary = if acted_on.is_empty() {
        FeedMarkdown::builder().text(&none).build()
    } else {
        let failed = match failures.len() {
            0 => ".".to_string(),
            count => format!("; {count} could not be."),
        };
        FeedMarkdown::template(
            &["", ": done for ", "", ""],
            &[
                MarkdownArg::Text(action.title()),
                MarkdownArg::Markdown(&super::lines::value_list(&acted_on)),
                MarkdownArg::Text(&failed),
            ],
        )
    };
    let mut errors: Vec<String> = failures
        .iter()
        .map(|target| format!("{}: {}", target.value, targets::describe(target)))
        .collect();
    if !not_enforced.is_empty() {
        errors.push(if has_destinations {
            format!("Not enforced anywhere: {} is blocked on your blocklist, and no destination holds it yet.", not_enforced.join(", "))
        } else {
            NOT_ENFORCED_ANYWHERE.to_string()
        });
    }
    let has_failed = !errors.is_empty() || acted_on.is_empty();
    let error = if errors.is_empty() {
        none
    } else {
        errors.join(" ")
    };
    Outcome {
        status: if has_failed {
            StepStatus::Failed
        } else {
            StepStatus::Succeeded
        },
        details: Some(targets::details(&targets)),
        error: has_failed.then_some(error),
        event_type: EVENT_RESPONSE_ACTION,
        targets: Some(targets.clone()),
        ..Outcome::succeeded(summary)
    }
}

#[cfg(test)]
mod tests {
    use super::super::result::TargetReason;
    use super::*;

    fn at(text: &str) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|at| at.with_timezone(&Utc))
    }

    #[test]
    fn a_block_says_where_it_is_enforced() {
        let made = |enforced: &[&str], pending: &[&str], refused: &[&str]| {
            let texts = |texts: &[&str]| texts.iter().map(|text| (*text).to_string()).collect();
            Made {
                expires_at: at("2026-10-10T12:30:00Z"),
                enforced_at: texts(enforced),
                pending_at: texts(pending),
                refused_at: texts(refused),
                ..Made::default()
            }
        };
        assert_eq!(
            made(&["Cloudflare", "AWS WAF"], &[], &["not applied at Edge: full"]).describe(true),
            (
                "blocked until 2026-10-10 12:30 UTC, enforced at Cloudflare and AWS WAF; not applied at Edge: full".to_string(),
                true
            )
        );
        assert_eq!(
            made(&[], &["Edge"], &[]).describe(true),
            (
                "blocked until 2026-10-10 12:30 UTC, being applied at Edge".to_string(),
                true
            )
        );
        assert_eq!(
            made(&[], &[], &[]).describe(false),
            (
                "blocked until 2026-10-10 12:30 UTC, but nothing enforces your blocklist".to_string(),
                false
            )
        );
        let until_lifted = Made {
            is_challenge: true,
            ..Made::default()
        };
        assert_eq!(
            until_lifted.describe(true),
            (
                "challenged until someone lifts it, but no destination holds it yet".to_string(),
                false
            )
        );
    }

    #[test]
    fn a_step_whose_blocks_nothing_holds_fails() {
        let target = Target::proposed("IP Address", "203.0.113.9", TargetReason::GroupedOn);
        let done = target.with(TargetState::Done, "blocked");
        let block = PlaybookAction::BlockAddress;
        let held = summarize(block, vec![done.clone()], &[], true);
        assert_eq!(held.status, StepStatus::Succeeded);
        assert_eq!(
            held.summary.as_str(),
            "Block the address: done for `203.0.113.9`."
        );
        let nowhere = summarize(block, vec![done], &["203.0.113.9".to_string()], false);
        assert_eq!(nowhere.status, StepStatus::Failed);
        assert_eq!(nowhere.error.as_deref(), Some(NOT_ENFORCED_ANYWHERE));
        let refused = target.with(TargetState::Failed, "too wide");
        let refused = summarize(block, vec![refused], &[], true);
        assert_eq!(refused.error.as_deref(), Some("203.0.113.9: too wide"));
        assert_eq!(
            expiry("OneHour", Utc::now()).is_some(),
            expiry("UntilLifted", Utc::now()).is_none()
        );
    }
}

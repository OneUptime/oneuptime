//! Public route fix verification step check.

use super::*;
use crate::security_case_step_checks::helpers::{get_route_attack_scope, RouteAttackScope};
use crate::security_case_step_checks::response_plan::RESPONSE_STEP_KINDS;
use crate::security_case_step_checks::types::{
    evidence_of, get_done_since, is_still_regressed, iso_millis, plain_sentence,
    read_step_check_data_time, sentence, words, EvidenceBuilder, FixChangesReading, FixPullRequest,
    PluralTemplate, ResponseLink, RouteAttackCounts, RouteAttacksReading,
    SecurityCaseStepCheckSentence, SecurityCaseStepCheckState, SentenceExtras, StepCheck,
    StepCheckContext, StepCheckResult, StepCheckTarget, STEP_CHECK_DOCS_PATH,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_fix::fix_production::verdict::FIX_PRODUCTION_THRESHOLDS;
use ou_code_host::pull_request_state::PullRequestState;
use serde_json::{json, Value};
use std::collections::BTreeMap;

// ============================================================================
// 10. FixRouteStepCheck (`FixRouteStepCheck.ts`)
// ============================================================================

/// Watch window after a change ships (`FIX_ROUTE_WATCH_DAYS`).
pub const FIX_ROUTE_WATCH_DAYS: i64 = 7;
/// Rollout grace minutes (`FIX_ROUTE_ROLLOUT_GRACE_MINUTES`).
pub const FIX_ROUTE_ROLLOUT_GRACE_MINUTES: i64 = FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes;
/// Statistical confidence for route-fix proof (`FIX_ROUTE_PROOF_CONFIDENCE`).
pub const FIX_ROUTE_PROOF_CONFIDENCE: f64 = 0.95;
/// Minimum attacks turned away to verify (`FIX_ROUTE_MIN_PROOF`).
pub const FIX_ROUTE_MIN_PROOF: i64 = 3;
/// Maximum proof count above which attacks cannot prove the fix (`FIX_ROUTE_MAX_PROOF`).
pub const FIX_ROUTE_MAX_PROOF: i64 = 50;
/// Lead before first detection (`FIX_ROUTE_WINDOW_LEAD_MINUTES`).
pub const FIX_ROUTE_WINDOW_LEAD_MINUTES: i64 = 60;
/// Maximum route-attack lookback (`FIX_ROUTE_WINDOW_MAX_DAYS`).
pub const FIX_ROUTE_WINDOW_MAX_DAYS: i64 = 30;
/// Deploy grouping window (`FIX_ROUTE_CHANGE_GROUP_MINUTES`).
pub const FIX_ROUTE_CHANGE_GROUP_MINUTES: i64 = 10;

/// What counts as a fix working for this attack (`FixRouteCriterion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixRouteCriterion {
    /// Every attack request since the change is 4xx rejected.
    TurnedAway,
    /// Attack requests before reached the database; since the change none errored or reached DB.
    KeptOutOfDatabase,
}

impl FixRouteCriterion {
    /// Wire value stored in `evidence.data.criterion`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TurnedAway => "TurnedAway",
            Self::KeptOutOfDatabase => "KeptOutOfDatabase",
        }
    }
}

/// A shipped change grouped from deploys and pull requests (`ShippedChange`).
#[derive(Debug, Clone)]
pub struct ShippedChange {
    /// Deploy timestamp.
    pub time: DateTime<Utc>,
    /// Display label.
    pub label: String,
    /// Linked/AI pull request, if one shipped with this deploy.
    pub pull_request: Option<FixPullRequest>,
}

/// Short commit SHA (first 7 chars, matching `shortCommitSha`).
pub fn short_commit_sha(sha: &str) -> String {
    sha.trim().chars().take(7).collect()
}

/// Pull request display label (`getPullRequestLabel`).
pub fn get_pull_request_label(pr: &FixPullRequest) -> String {
    match pr.number {
        Some(n) => format!("#{n}"),
        None => pr.url.clone(),
    }
}

/// Groups shipped pull requests and service deploys oldest first (`getShippedChanges`).
pub fn get_shipped_changes(
    changes: &FixChangesReading,
    since: DateTime<Utc>,
) -> Vec<ShippedChange> {
    let mut all: Vec<ShippedChange> = Vec::new();
    for pr in &changes.pull_requests {
        if pr.state != PullRequestState::Merged.as_str() {
            continue;
        }
        let Some(deployed_at) = pr.deployed_at else {
            continue;
        };
        if deployed_at < since {
            continue;
        }
        let label = if !pr.deployed_version.is_empty() {
            pr.deployed_version.clone()
        } else {
            let pr_label = get_pull_request_label(pr);
            if !pr_label.is_empty() {
                pr_label
            } else {
                short_commit_sha(&pr.deployed_commit_sha)
            }
        };
        if !label.is_empty() {
            all.push(ShippedChange {
                time: deployed_at,
                label,
                pull_request: Some(pr.clone()),
            });
        }
    }
    for deploy in &changes.deploys {
        if deploy.time >= since {
            all.push(ShippedChange {
                time: deploy.time,
                label: deploy.label.clone(),
                pull_request: None,
            });
        }
    }
    all.sort_by_key(|c| c.time);

    let mut grouped: Vec<ShippedChange> = Vec::new();
    for change in all {
        let should_merge = grouped.last().is_some_and(|last| {
            (change.time - last.time).num_milliseconds()
                <= FIX_ROUTE_CHANGE_GROUP_MINUTES * 60 * 1000
        });
        if !should_merge {
            grouped.push(change);
            continue;
        }
        if let Some(last) = grouped.last_mut() {
            let (fix_pr, other_label, fix_label) = if let Some(pr) = last.pull_request.clone() {
                (Some(pr), change.label.clone(), last.label.clone())
            } else if let Some(pr) = change.pull_request.clone() {
                (Some(pr), last.label.clone(), change.label.clone())
            } else {
                (None, String::new(), String::new())
            };
            let label = if let Some(pr) = &fix_pr {
                if !pr.deployed_version.is_empty() {
                    pr.deployed_version.clone()
                } else if !other_label.is_empty() {
                    other_label
                } else {
                    fix_label
                }
            } else {
                last.label.clone()
            };
            last.label = label;
            last.pull_request = fix_pr;
        }
    }
    grouped
}

/// Number of stopped attacks needed to verify the fix (`getNeededProof`).
pub fn get_needed_proof(harmful: i64, followed: i64) -> Option<i64> {
    if followed <= 0 || harmful <= 0 {
        return None;
    }
    let rate = (harmful as f64 / followed as f64).min(1.0);
    if rate >= 1.0 {
        return Some(FIX_ROUTE_MIN_PROOF);
    }
    let raw = ((1.0 - FIX_ROUTE_PROOF_CONFIDENCE).ln() / (1.0 - rate).ln()).ceil() as i64;
    let needed = raw.max(FIX_ROUTE_MIN_PROOF);
    (needed <= FIX_ROUTE_MAX_PROOF).then_some(needed)
}

/// End of rollout grace for `change` (`getSettledAt`).
pub fn get_settled_at(change: &ShippedChange) -> DateTime<Utc> {
    change.time + Duration::minutes(FIX_ROUTE_ROLLOUT_GRACE_MINUTES)
}

/// Index of earliest change after which no harmful attack arrived (`pickFixingChange`).
pub fn pick_fixing_change(
    changes: &[ShippedChange],
    last_harm_at: Option<DateTime<Utc>>,
) -> Option<usize> {
    changes
        .iter()
        .position(|change| last_harm_at.is_none_or(|harm| harm < get_settled_at(change)))
}

/// Criterion based on whether attacks reached the database (`getFixCriterion`).
pub fn get_fix_criterion(reading: &RouteAttacksReading) -> FixRouteCriterion {
    let followed_before = reading.before.requests - reading.before.unknown;
    let reached_db = if followed_before > 0 {
        reading.before.reached_database
    } else {
        reading.all.reached_database
    };
    if reached_db > 0 {
        FixRouteCriterion::KeptOutOfDatabase
    } else {
        FixRouteCriterion::TurnedAway
    }
}

/// Harmful attack count under `criterion` (`countHarmful`).
pub fn count_harmful(counts: &RouteAttackCounts, criterion: FixRouteCriterion) -> i64 {
    match criterion {
        FixRouteCriterion::KeptOutOfDatabase => counts.errored + counts.reached_database,
        FixRouteCriterion::TurnedAway => {
            counts.reached_app + counts.errored + counts.reached_database
        }
    }
}

/// Stopped attack count under `criterion` (`countStopped`).
pub fn count_stopped(counts: &RouteAttackCounts, criterion: FixRouteCriterion) -> i64 {
    match criterion {
        FixRouteCriterion::KeptOutOfDatabase => counts.rejected + counts.reached_app,
        FixRouteCriterion::TurnedAway => counts.rejected,
    }
}

/// Route attack lookback window (`getFixRouteWindow`).
pub fn get_fix_route_window(
    first_detected_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let first = match first_detected_at {
        Some(fd) if fd < created_at => fd,
        _ => created_at,
    };
    let earliest = now - Duration::days(FIX_ROUTE_WINDOW_MAX_DAYS);
    let candidate = first - Duration::minutes(FIX_ROUTE_WINDOW_LEAD_MINUTES);
    (candidate.max(earliest), now)
}

pub(super) fn pr_link(pr: Option<&FixPullRequest>) -> Option<ResponseLink> {
    let pr = pr?;
    if pr.url.is_empty() {
        return None;
    }
    Some(ResponseLink::OpenProvider {
        provider: pr.host.clone(),
        url: pr.url.clone(),
    })
}

pub(super) fn route_through_traces_link(reading: &RouteAttacksReading) -> Option<ResponseLink> {
    if reading.through_after_trace_ids.is_empty() {
        return None;
    }
    Some(ResponseLink::OpenTraces {
        trace_ids: reading.through_after_trace_ids.clone(),
        start_time: Some(iso_millis(
            reading.settled_at.unwrap_or(reading.window_start),
        )),
        end_time: Some(iso_millis(reading.window_end)),
    })
}

/// Decision when no change has shipped since case opened (`decideNothingShipped`).
pub fn decide_nothing_shipped(
    scope: &RouteAttackScope,
    changes: &FixChangesReading,
) -> StepCheckResult {
    let merged = changes
        .pull_requests
        .iter()
        .filter(|pr| pr.state == PullRequestState::Merged.as_str() && pr.merged_at.is_some())
        .max_by_key(|pr| pr.merged_at);
    let open = changes
        .pull_requests
        .iter()
        .find(|pr| pr.state == PullRequestState::Open.as_str());
    let service_id = scope.service_ids.first().map(String::as_str).unwrap_or("");
    let service = changes
        .service_names
        .get(service_id)
        .map(String::as_str)
        .unwrap_or(service_id);
    let merged_facts: Vec<SecurityCaseStepCheckSentence> = merged
        .map(|m| {
            vec![sentence(
                words::CHECK_FIX_PULL_REQUEST_NOT_SHIPPED,
                [("pullRequest", get_pull_request_label(m))],
                SentenceExtras {
                    times: BTreeMap::from([("time".to_string(), m.merged_at)]),
                    ..SentenceExtras::default()
                },
            )]
        })
        .unwrap_or_default();
    let merged_links: Vec<Option<ResponseLink>> =
        merged.map(|m| vec![pr_link(Some(m))]).unwrap_or_default();

    if let Some(open) = open {
        if merged.is_none() {
            return StepCheckResult {
                state: SecurityCaseStepCheckState::NotDone,
                evidence: evidence_of(EvidenceBuilder {
                    sentence: plain_sentence(
                        if open.is_linked {
                            words::CHECK_FIX_LINKED_PULL_REQUEST_OPEN
                        } else {
                            words::CHECK_FIX_PULL_REQUEST_OPEN
                        },
                        [("pullRequest", get_pull_request_label(open))],
                    ),
                    facts: Vec::new(),
                    links: vec![pr_link(Some(open))],
                    docs_path: None,
                    data: data_map([("route", json!(scope.route))]),
                }),
                recheck_in_minutes: None,
            };
        }
    }

    if service_id.is_empty() {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_FIX_CANNOT_NO_SERVICE,
                    [("route", scope.route.as_str())],
                ),
                facts: merged_facts,
                links: merged_links,
                docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
                data: data_map([
                    ("route", json!(scope.route)),
                    ("reason", json!("NoService")),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    if !changes.has_deploy_data {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_FIX_CANNOT_NO_DEPLOYS,
                    [("service", service)],
                ),
                facts: merged_facts,
                links: merged_links,
                docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
                data: data_map([
                    ("route", json!(scope.route)),
                    ("reason", json!("NoDeploys")),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    if let Some(m) = merged {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: merged_facts[0].clone(),
                facts: Vec::new(),
                links: merged_links,
                docs_path: None,
                data: data_map([
                    ("route", json!(scope.route)),
                    ("mergedAt", opt_time_val(m.merged_at)),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    StepCheckResult {
        state: SecurityCaseStepCheckState::NotDone,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(words::CHECK_FIX_NOTHING_SHIPPED, [("service", service)]),
            facts: Vec::new(),
            links: Vec::new(),
            docs_path: None,
            data: data_map([("route", json!(scope.route))]),
        }),
        recheck_in_minutes: None,
    }
}

struct FixRouteContext<'a> {
    scope: &'a RouteAttackScope,
    now: DateTime<Utc>,
    target: &'a StepCheckTarget,
    change: &'a ShippedChange,
    is_kept_out: bool,
    harmful_before: i64,
    followed_before: i64,
    harmful_after: i64,
    stopped_after: i64,
    shipped: [(&'static str, &'a str); 2],
    stopped_template: PluralTemplate,
    reading: &'a RouteAttacksReading,
}

fn decide_harmful_after_change(
    ctx: &FixRouteContext<'_>,
    facts: Vec<SecurityCaseStepCheckSentence>,
    base_data: BTreeMap<String, Value>,
) -> StepCheckResult {
    let done_since = get_done_since(ctx.target);
    let last_harm_at = if ctx.is_kept_out {
        ctx.reading.last_harm_at
    } else {
        ctx.reading.last_through_at
    };
    let first_harm_after_at = if ctx.is_kept_out {
        ctx.reading.first_harm_after_at
    } else {
        ctx.reading.first_through_after_at
    };
    let is_new = matches!((done_since, last_harm_at), (Some(ds), Some(lh)) if lh > ds);
    if is_new || is_still_regressed(ctx.target) {
        let prev_regressed = if !is_new {
            ctx.target
                .previous
                .as_ref()
                .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "regressedAt"))
        } else {
            None
        };
        let after_done = match (done_since, first_harm_after_at) {
            (Some(ds), Some(fh)) if fh > ds => Some(fh),
            _ => last_harm_at,
        };
        let regressed_at = prev_regressed.or(after_done).unwrap_or(ctx.now);
        let mut data = base_data;
        data.insert("regressedAt".to_string(), json!(iso_millis(regressed_at)));
        return StepCheckResult {
            state: SecurityCaseStepCheckState::Regressed,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    if ctx.is_kept_out {
                        words::CHECK_FIX_ROUTE_REGRESSED_DATABASE
                    } else {
                        words::CHECK_FIX_ROUTE_REGRESSED
                    },
                    ctx.shipped,
                    SentenceExtras {
                        times: BTreeMap::from([("time".to_string(), Some(regressed_at))]),
                        ..SentenceExtras::default()
                    },
                ),
                facts,
                links: vec![
                    route_through_traces_link(ctx.reading),
                    pr_link(ctx.change.pull_request.as_ref()),
                ],
                docs_path: None,
                data,
            }),
            recheck_in_minutes: None,
        };
    }

    StepCheckResult {
        state: SecurityCaseStepCheckState::NotDone,
        evidence: evidence_of(EvidenceBuilder {
            sentence: sentence(
                if ctx.is_kept_out {
                    words::CHECK_FIX_ROUTE_STILL_DATABASE
                } else {
                    words::CHECK_FIX_ROUTE_STILL_THROUGH
                },
                ctx.shipped,
                SentenceExtras {
                    numbers: BTreeMap::from([("through".to_string(), ctx.harmful_after as f64)]),
                    times: BTreeMap::from([("time".to_string(), Some(ctx.change.time))]),
                    count: Some(ctx.reading.after.requests),
                    ..SentenceExtras::default()
                },
            ),
            facts,
            links: vec![
                route_through_traces_link(ctx.reading),
                pr_link(ctx.change.pull_request.as_ref()),
            ],
            docs_path: None,
            data: base_data,
        }),
        recheck_in_minutes: None,
    }
}

fn decide_holding_route_change(
    ctx: &FixRouteContext<'_>,
    facts: Vec<SecurityCaseStepCheckSentence>,
    mut holding: BTreeMap<String, Value>,
) -> StepCheckResult {
    let settled_at = get_settled_at(ctx.change);
    let needed = get_needed_proof(ctx.harmful_before, ctx.followed_before);
    let watch_until = ctx.change.time + Duration::days(FIX_ROUTE_WATCH_DAYS);
    let links = vec![pr_link(ctx.change.pull_request.as_ref())];
    holding.insert("doneSince".to_string(), json!(iso_millis(settled_at)));
    holding.insert(
        "needed".to_string(),
        needed.map(|n| json!(n)).unwrap_or(Value::Null),
    );
    holding.insert("watchUntil".to_string(), json!(iso_millis(watch_until)));

    let unfollowed = if ctx.reading.after.unknown > 0 {
        vec![sentence(
            words::CHECK_FIX_FACT_UNFOLLOWED,
            Vec::<(&str, &str)>::new(),
            SentenceExtras {
                count: Some(ctx.reading.after.unknown),
                ..SentenceExtras::default()
            },
        )]
    } else {
        Vec::new()
    };

    if needed.is_some_and(|n| ctx.stopped_after >= n) {
        let mut all_facts = facts;
        all_facts.extend(unfollowed);
        return StepCheckResult {
            state: SecurityCaseStepCheckState::Verified,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    ctx.stopped_template,
                    ctx.shipped,
                    SentenceExtras {
                        times: BTreeMap::from([("time".to_string(), Some(ctx.change.time))]),
                        count: Some(ctx.stopped_after),
                        ..SentenceExtras::default()
                    },
                ),
                facts: all_facts,
                links,
                docs_path: None,
                data: holding,
            }),
            recheck_in_minutes: None,
        };
    }

    let proof_fact = match needed {
        None => plain_sentence(
            if ctx.harmful_before > 0 {
                words::CHECK_FIX_FACT_TOO_FEW_BEFORE
            } else {
                words::CHECK_FIX_FACT_NONE_BEFORE
            },
            [("route", ctx.scope.route.as_str())],
        ),
        Some(n) if ctx.now < watch_until => sentence(
            if ctx.is_kept_out {
                words::CHECK_FIX_FACT_WATCHING_DATABASE
            } else {
                words::CHECK_FIX_FACT_WATCHING
            },
            [("route", ctx.scope.route.as_str())],
            SentenceExtras {
                times: BTreeMap::from([("until".to_string(), Some(watch_until))]),
                count: Some(n),
                ..SentenceExtras::default()
            },
        ),
        Some(_) => sentence(
            words::CHECK_FIX_FACT_WATCH_ENDED,
            [("route", ctx.scope.route.as_str())],
            SentenceExtras {
                times: BTreeMap::from([("until".to_string(), Some(watch_until))]),
                ..SentenceExtras::default()
            },
        ),
    };

    if ctx.stopped_after == 0 && ctx.reading.after.unknown > 0 {
        holding.insert("reason".to_string(), json!("NotFollowed"));
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    words::CHECK_FIX_CANNOT_NOT_FOLLOWED,
                    ctx.shipped,
                    SentenceExtras {
                        count: Some(ctx.reading.after.unknown),
                        ..SentenceExtras::default()
                    },
                ),
                facts,
                links,
                docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
                data: holding,
            }),
            recheck_in_minutes: None,
        };
    }

    let mut all_facts = vec![proof_fact];
    all_facts.extend(facts);
    if ctx.stopped_after > 0 {
        all_facts.extend(unfollowed);
    }
    let main_line = if ctx.stopped_after == 0 {
        sentence(
            words::CHECK_FIX_ROUTE_NO_ATTEMPTS,
            ctx.shipped,
            SentenceExtras {
                times: BTreeMap::from([("time".to_string(), Some(ctx.change.time))]),
                ..SentenceExtras::default()
            },
        )
    } else {
        sentence(
            ctx.stopped_template,
            ctx.shipped,
            SentenceExtras {
                times: BTreeMap::from([("time".to_string(), Some(ctx.change.time))]),
                count: Some(ctx.stopped_after),
                ..SentenceExtras::default()
            },
        )
    };
    StepCheckResult {
        state: SecurityCaseStepCheckState::LooksDone,
        evidence: evidence_of(EvidenceBuilder {
            sentence: main_line,
            facts: all_facts,
            links,
            docs_path: None,
            data: holding,
        }),
        recheck_in_minutes: None,
    }
}

/// Pure decision function for `fix:public-app` after a change shipped (`decideFixRoute`).
pub fn decide_fix_route(
    scope: &RouteAttackScope,
    now: DateTime<Utc>,
    target: &StepCheckTarget,
    change: &ShippedChange,
    is_holding: bool,
    criterion: FixRouteCriterion,
    reading: &RouteAttacksReading,
) -> StepCheckResult {
    let is_kept_out = criterion == FixRouteCriterion::KeptOutOfDatabase;
    let harmful_before = count_harmful(&reading.before, criterion);
    let followed_before = reading.before.requests - reading.before.unknown;
    let harmful_after = count_harmful(&reading.after, criterion);
    let stopped_after = count_stopped(&reading.after, criterion);
    let shipped = [
        ("route", scope.route.as_str()),
        ("change", change.label.as_str()),
    ];
    let stopped_template = if is_kept_out && reading.after.reached_app > 0 {
        words::CHECK_FIX_ROUTE_KEPT_OUT
    } else {
        words::CHECK_FIX_ROUTE_TURNED_AWAY
    };

    let mut facts: Vec<SecurityCaseStepCheckSentence> = Vec::new();
    if harmful_before > 0 {
        facts.push(sentence(
            if is_kept_out {
                words::CHECK_FIX_FACT_BEFORE_DATABASE
            } else {
                words::CHECK_FIX_FACT_BEFORE_THROUGH
            },
            Vec::<(&str, &str)>::new(),
            SentenceExtras {
                numbers: BTreeMap::from([("through".to_string(), harmful_before as f64)]),
                count: Some(followed_before),
                ..SentenceExtras::default()
            },
        ));
    }
    if reading.edge_stopped_after > 0 {
        facts.push(sentence(
            words::CHECK_FIX_FACT_EDGE_STOPPED,
            [("route", scope.route.as_str())],
            SentenceExtras {
                count: Some(reading.edge_stopped_after),
                ..SentenceExtras::default()
            },
        ));
    }

    let base_data = data_map([
        ("route", json!(scope.route)),
        ("change", json!(change.label)),
        ("shippedAt", json!(iso_millis(change.time))),
        ("criterion", json!(criterion.as_str())),
        ("harmfulBefore", json!(harmful_before)),
        ("followedBefore", json!(followed_before)),
        ("harmfulAfter", json!(harmful_after)),
        ("stoppedAfter", json!(stopped_after)),
        ("edgeStoppedAfter", json!(reading.edge_stopped_after)),
        (
            "pullRequestUrl",
            change
                .pull_request
                .as_ref()
                .filter(|p| !p.url.is_empty())
                .map(|p| json!(p.url))
                .unwrap_or(Value::Null),
        ),
    ]);

    let ctx = FixRouteContext {
        scope,
        now,
        target,
        change,
        is_kept_out,
        harmful_before,
        followed_before,
        harmful_after,
        stopped_after,
        shipped,
        stopped_template,
        reading,
    };

    if !is_holding && harmful_after > 0 {
        return decide_harmful_after_change(&ctx, facts, base_data);
    }

    decide_holding_route_change(&ctx, facts, base_data)
}

/// `fix:public-app` step check (`FixRouteStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct FixRouteStepCheck;

#[async_trait]
impl StepCheck for FixRouteStepCheck {
    fn kind(&self) -> &'static str {
        RESPONSE_STEP_KINDS.fix_public_app
    }

    fn interval_in_minutes(&self) -> i64 {
        15
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let route = context
            .target
            .step
            .text
            .values
            .get("route")
            .map(String::as_str)
            .unwrap_or("")
            .trim();
        let scope = get_route_attack_scope(context.security_case.matches.as_ref(), route)?;
        let since = context.security_case.created_at;
        let (start, end) = get_fix_route_window(
            context.security_case.first_detected_at,
            context.security_case.created_at,
            context.now,
        );

        let changes = match context
            .evidence
            .read_fix_changes(&scope.service_ids, since)
            .await
        {
            Ok(c) => c,
            Err(_) => return Some(read_failed(None)),
        };
        let shipped = get_shipped_changes(&changes, since);
        if shipped.is_empty() {
            return Some(decide_nothing_shipped(&scope, &changes));
        }

        let first = match context
            .evidence
            .read_route_attacks(
                &scope,
                start,
                end,
                Some(shipped[0].time),
                Some(get_settled_at(&shipped[0])),
            )
            .await
        {
            Ok(r) => r,
            Err(_) => return Some(read_failed(None)),
        };
        let criterion = get_fix_criterion(&first);
        let last_harm = if criterion == FixRouteCriterion::KeptOutOfDatabase {
            first.last_harm_at
        } else {
            first.last_through_at
        };
        let fixing = pick_fixing_change(&shipped, last_harm);
        let judged_idx = fixing.unwrap_or(shipped.len() - 1);
        let reading = if judged_idx == 0 {
            first
        } else {
            match context
                .evidence
                .read_route_attacks(
                    &scope,
                    start,
                    end,
                    Some(shipped[judged_idx].time),
                    Some(get_settled_at(&shipped[judged_idx])),
                )
                .await
            {
                Ok(r) => r,
                Err(_) => return Some(read_failed(None)),
            }
        };

        Some(decide_fix_route(
            &scope,
            context.now,
            context.target,
            &shipped[judged_idx],
            fixing.is_some(),
            criterion,
            &reading,
        ))
    }
}

//! User/host containment, indicator block, and linked incident step checks.

use super::*;
use crate::security_case_context::matches::SecurityCaseMatchesJson;
use crate::security_case_step_checks::response_plan::{
    get_request_outcome_summary, RequestOutcomeSummary, RESPONSE_STEP_KINDS,
};
use crate::security_case_step_checks::types::{
    evidence_of, is_still_regressed, iso_millis, plain_sentence, read_step_check_data_time,
    sentence, words, ContainmentProductAnswer, ContainmentStateReading, EvidenceBuilder,
    IndicatorBlock, IndicatorBlockDestination, IndicatorBlockReading, MonitorsDownReading,
    ProductContainment, ProductContainmentHow, ProductContainmentReading, ResponseLink,
    SecurityCaseStepCheckSentence, SecurityCaseStepCheckState, SentenceExtras, StepCheck,
    StepCheckContext, StepCheckResult, StepCheckTarget, STEP_CHECK_DOCS_PATH,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::json;
use std::collections::BTreeMap;

// ============================================================================
// 4 & 5. ContainUserStepCheck & ContainHostStepCheck (`ContainStepChecks.ts`)
// ============================================================================

/// Containment target kind (`ContainTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainTarget {
    /// Identity user.
    User,
    /// Host / endpoint.
    Host,
}

pub(super) fn containment_provider_link(
    reading: &ProductContainmentReading,
) -> Option<ResponseLink> {
    reading.url.as_ref().map(|url| ResponseLink::OpenProvider {
        provider: reading.provider.clone(),
        url: url.clone(),
    })
}

/// Whether a product reading holds the target back (`isHeldBack`).
pub fn is_held_back(reading: &ProductContainmentReading, case_opened_at: DateTime<Utc>) -> bool {
    if reading.containment != ProductContainment::Contained {
        return false;
    }
    if reading.how == Some(ProductContainmentHow::Disabled) {
        return reading
            .sessions_ended_at
            .is_some_and(|ended| ended >= case_opened_at);
    }
    true
}

pub(super) fn held_sentence(
    kind: ContainTarget,
    value: &str,
    reading: &ProductContainmentReading,
) -> SecurityCaseStepCheckSentence {
    let provider = reading.provider.as_str();
    if kind == ContainTarget::Host {
        let tmpl = if reading.how == Some(ProductContainmentHow::Isolated) {
            words::CHECK_HOST_ISOLATED
        } else {
            words::CHECK_HOST_CONTAINED
        };
        return plain_sentence(tmpl, [("host", value), ("provider", provider)]);
    }
    if reading.how == Some(ProductContainmentHow::Disabled) {
        return sentence(
            words::CHECK_USER_DISABLED_SIGNED_OUT,
            [("user", value), ("provider", provider)],
            SentenceExtras {
                times: BTreeMap::from([("time".to_string(), reading.sessions_ended_at)]),
                ..SentenceExtras::default()
            },
        );
    }
    if let Some(since) = reading.since {
        sentence(
            words::CHECK_USER_SUSPENDED_SINCE,
            [("user", value), ("provider", provider)],
            SentenceExtras {
                times: BTreeMap::from([("since".to_string(), Some(since))]),
                ..SentenceExtras::default()
            },
        )
    } else {
        plain_sentence(
            words::CHECK_USER_SUSPENDED,
            [("user", value), ("provider", provider)],
        )
    }
}

/// Pure decision function for `contain:user` and `contain:host` (`decideContain`).
pub fn decide_contain(
    kind: ContainTarget,
    value: &str,
    now: DateTime<Utc>,
    case_opened_at: DateTime<Utc>,
    target: &StepCheckTarget,
    reading: &ContainmentStateReading,
) -> StepCheckResult {
    let is_user = kind == ContainTarget::User;
    let value_key = if is_user { "user" } else { "host" };
    let answers = &reading.answers;

    if answers.is_empty() {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    if is_user {
                        words::CHECK_USER_NO_CONNECTION
                    } else {
                        words::CHECK_HOST_NO_CONNECTION
                    },
                    [(value_key, value)],
                ),
                facts: Vec::new(),
                links: Vec::new(),
                docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
                data: data_map([("reason", json!("NoConnection"))]),
            }),
            recheck_in_minutes: None,
        };
    }

    let failed: Vec<&ContainmentProductAnswer> =
        answers.iter().filter(|a| a.reading.is_none()).collect();
    let found: Vec<&ProductContainmentReading> = answers
        .iter()
        .filter_map(|a| a.reading.as_ref())
        .filter(|r| r.containment != ProductContainment::NotFound)
        .collect();
    let not_held: Vec<&ProductContainmentReading> = found
        .iter()
        .copied()
        .filter(|r| !is_held_back(r, case_opened_at))
        .collect();
    let links: Vec<Option<ResponseLink>> =
        found.iter().map(|r| containment_provider_link(r)).collect();

    if let Some(&first) = not_held.first() {
        let was_held = target
            .previous
            .as_ref()
            .is_some_and(|p| p.state.is_holding())
            || is_still_regressed(target);
        if was_held {
            let regressed_at = if is_still_regressed(target) {
                target
                    .previous
                    .as_ref()
                    .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "regressedAt"))
            } else {
                None
            }
            .unwrap_or(now);
            return StepCheckResult {
                state: SecurityCaseStepCheckState::Regressed,
                evidence: evidence_of(EvidenceBuilder {
                    sentence: plain_sentence(
                        if is_user {
                            words::CHECK_USER_ACTIVE_AGAIN
                        } else {
                            words::CHECK_HOST_RELEASED_AGAIN
                        },
                        [(value_key, value), ("provider", first.provider.as_str())],
                    ),
                    facts: Vec::new(),
                    links,
                    docs_path: None,
                    data: data_map([
                        ("regressedAt", json!(iso_millis(regressed_at))),
                        ("provider", json!(first.provider)),
                    ]),
                }),
                recheck_in_minutes: None,
            };
        }

        let line = if first.containment == ProductContainment::Pending {
            plain_sentence(
                words::CHECK_HOST_PENDING,
                [("host", value), ("provider", first.provider.as_str())],
            )
        } else if first.how == Some(ProductContainmentHow::Disabled) {
            plain_sentence(
                words::CHECK_USER_DISABLED_NOT_SIGNED_OUT,
                [("user", value), ("provider", first.provider.as_str())],
            )
        } else {
            plain_sentence(
                if is_user {
                    words::CHECK_USER_ACTIVE
                } else {
                    words::CHECK_HOST_NOT_CONTAINED
                },
                [(value_key, value), ("provider", first.provider.as_str())],
            )
        };
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: line,
                facts: Vec::new(),
                links,
                docs_path: None,
                data: data_map([("provider", json!(first.provider))]),
            }),
            recheck_in_minutes: None,
        };
    }

    if let Some(&first_fail) = failed.first() {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_PRODUCT_READ_FAILED,
                    [("value", value), ("provider", first_fail.provider.as_str())],
                ),
                facts: failed
                    .iter()
                    .map(|f| {
                        plain_sentence(
                            words::CHECK_PRODUCT_SAID,
                            [
                                ("provider", f.provider.as_str()),
                                ("error", f.error.as_deref().unwrap_or("")),
                            ],
                        )
                    })
                    .collect(),
                links: Vec::new(),
                docs_path: None,
                data: data_map([
                    ("readFailed", json!(true)),
                    ("provider", json!(first_fail.provider)),
                ]),
            }),
            recheck_in_minutes: Some(5),
        };
    }

    let Some(&first) = found.first() else {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    if is_user {
                        words::CHECK_USER_NOT_FOUND
                    } else {
                        words::CHECK_HOST_NOT_FOUND
                    },
                    [(value_key, value)],
                ),
                facts: answers
                    .iter()
                    .map(|a| {
                        plain_sentence(
                            if is_user {
                                words::CHECK_FACT_NO_ACCOUNT
                            } else {
                                words::CHECK_FACT_NO_DEVICE
                            },
                            [("provider", a.provider.as_str()), ("value", value)],
                        )
                    })
                    .collect(),
                links: Vec::new(),
                docs_path: None,
                data: data_map([("reason", json!("NotFound"))]),
            }),
            recheck_in_minutes: None,
        };
    };

    let done_since = target
        .previous
        .as_ref()
        .filter(|p| p.state.is_holding())
        .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "doneSince"))
        .or(first.since)
        .or(first.sessions_ended_at)
        .unwrap_or(now);

    StepCheckResult {
        state: SecurityCaseStepCheckState::Verified,
        evidence: evidence_of(EvidenceBuilder {
            sentence: held_sentence(kind, value, first),
            facts: found
                .iter()
                .skip(1)
                .map(|r| held_sentence(kind, value, r))
                .collect(),
            links,
            docs_path: None,
            data: data_map([
                ("doneSince", json!(iso_millis(done_since))),
                ("provider", json!(first.provider)),
            ]),
        }),
        recheck_in_minutes: None,
    }
}

/// `contain:user` and `contain:host` step check (`ContainUserStepCheck` / `ContainHostStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct ContainStepCheck {
    pub(super) kind: ContainTarget,
}

#[async_trait]
impl StepCheck for ContainStepCheck {
    fn kind(&self) -> &'static str {
        match self.kind {
            ContainTarget::User => RESPONSE_STEP_KINDS.user,
            ContainTarget::Host => RESPONSE_STEP_KINDS.host,
        }
    }

    fn interval_in_minutes(&self) -> i64 {
        15
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let value = context.target.value.as_str();
        if value.is_empty() {
            return None;
        }
        let reading = match self.kind {
            ContainTarget::User => context.evidence.read_user_state(value).await,
            ContainTarget::Host => context.evidence.read_host_state(value).await,
        };
        let reading = match reading {
            Ok(r) => r,
            Err(_) => {
                return Some(StepCheckResult {
                    state: SecurityCaseStepCheckState::CannotTell,
                    evidence: evidence_of(EvidenceBuilder {
                        sentence: plain_sentence(
                            words::CHECK_COULD_NOT_CHECK,
                            Vec::<(&str, &str)>::new(),
                        ),
                        facts: Vec::new(),
                        links: Vec::new(),
                        docs_path: None,
                        data: data_map([("readFailed", json!(true))]),
                    }),
                    recheck_in_minutes: Some(5),
                });
            }
        };
        Some(decide_contain(
            self.kind,
            value,
            context.now,
            context.security_case.created_at,
            context.target,
            &reading,
        ))
    }
}

// ============================================================================
// 6, 7, 8. IndicatorBlockStepChecks (`IndicatorBlockStepChecks.ts`)
// ============================================================================

pub(super) const EVERY_MACHINE_PROVIDERS: &[&str] = &["MicrosoftDefender", "CrowdStrike"];

pub(super) fn held_on_every_machine(block: &IndicatorBlock) -> Vec<&IndicatorBlockDestination> {
    let mut held: Vec<&IndicatorBlockDestination> = block
        .holding
        .iter()
        .filter(|h| EVERY_MACHINE_PROVIDERS.contains(&h.provider.as_str()))
        .collect();
    held.sort_by_key(|h| h.applied_at.map(|d| d.timestamp_millis()).unwrap_or(0));
    held
}

/// Pure decision function for every-machine indicator blocks (`decideIndicatorBlock`).
pub fn decide_indicator_block(
    value: &str,
    now: DateTime<Utc>,
    target: &StepCheckTarget,
    reading: &IndicatorBlockReading,
) -> Option<StepCheckResult> {
    let everywhere: Vec<&IndicatorBlock> = reading
        .blocks
        .iter()
        .filter(|b| b.reach == "Everywhere")
        .collect();

    for &block in &everywhere {
        let held = held_on_every_machine(block);
        let Some(&first) = held.first() else {
            continue;
        };
        let since = first.applied_at.unwrap_or(block.created_at);
        let done_since = target
            .previous
            .as_ref()
            .filter(|p| p.state.is_holding())
            .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "doneSince"))
            .unwrap_or(since);
        let make_line = |dest: &IndicatorBlockDestination| -> SecurityCaseStepCheckSentence {
            let dest_since = dest.applied_at.unwrap_or(block.created_at);
            if let Some(until) = block.expires_at {
                sentence(
                    words::CHECK_BLOCKED_EVERYWHERE,
                    [("value", value), ("destination", dest.destination.as_str())],
                    SentenceExtras {
                        times: BTreeMap::from([
                            ("since".to_string(), Some(dest_since)),
                            ("until".to_string(), Some(until)),
                        ]),
                        ..SentenceExtras::default()
                    },
                )
            } else {
                sentence(
                    words::CHECK_BLOCKED_EVERYWHERE_UNTIL_LIFTED,
                    [("value", value), ("destination", dest.destination.as_str())],
                    SentenceExtras {
                        times: BTreeMap::from([("since".to_string(), Some(dest_since))]),
                        ..SentenceExtras::default()
                    },
                )
            }
        };
        return Some(StepCheckResult {
            state: SecurityCaseStepCheckState::Verified,
            evidence: evidence_of(EvidenceBuilder {
                sentence: make_line(first),
                facts: held.iter().skip(1).map(|d| make_line(d)).collect(),
                links: Vec::new(),
                docs_path: None,
                data: data_map([
                    ("doneSince", json!(iso_millis(done_since))),
                    ("securityBlockId", json!(block.id)),
                    ("expiresAt", opt_time_val(block.expires_at)),
                ]),
            }),
            recheck_in_minutes: None,
        });
    }

    let was_held = target
        .previous
        .as_ref()
        .is_some_and(|p| p.state.is_holding())
        || is_still_regressed(target);
    if was_held {
        let regressed_at = if is_still_regressed(target) {
            target
                .previous
                .as_ref()
                .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "regressedAt"))
        } else {
            None
        }
        .or(reading.last_ended_at)
        .unwrap_or(now);
        return Some(StepCheckResult {
            state: SecurityCaseStepCheckState::Regressed,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    if !everywhere.is_empty() {
                        words::CHECK_BLOCK_NOT_HELD
                    } else {
                        words::CHECK_BLOCK_ENDED
                    },
                    [("value", value)],
                    SentenceExtras {
                        times: BTreeMap::from([("time".to_string(), Some(regressed_at))]),
                        ..SentenceExtras::default()
                    },
                ),
                facts: Vec::new(),
                links: Vec::new(),
                docs_path: None,
                data: data_map([("regressedAt", json!(iso_millis(regressed_at)))]),
            }),
            recheck_in_minutes: None,
        });
    }

    if let Some(&block) = everywhere.first() {
        return Some(StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(words::CHECK_BLOCK_NOT_HELD, [("value", value)]),
                facts: block
                    .not_holding
                    .iter()
                    .filter_map(|nh| {
                        nh.reason.as_deref().filter(|r| !r.is_empty()).map(|r| {
                            plain_sentence(
                                words::CHECK_BLOCK_NOT_HELD_AT,
                                [("destination", nh.destination.as_str()), ("reason", r)],
                            )
                        })
                    })
                    .collect(),
                links: Vec::new(),
                docs_path: None,
                data: data_map([("securityBlockId", json!(block.id))]),
            }),
            recheck_in_minutes: Some(1),
        });
    }

    if target.task.as_ref().is_some_and(|t| t.is_done) {
        return None;
    }

    Some(StepCheckResult {
        state: SecurityCaseStepCheckState::NotDone,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(words::CHECK_BLOCK_NONE, [("value", value)]),
            facts: Vec::new(),
            links: Vec::new(),
            docs_path: None,
            data: BTreeMap::new(),
        }),
        recheck_in_minutes: None,
    })
}

/// Every-machine indicator block step check (`BlockDomain`, `QuarantineFile`, `BlockAddressEverywhere`).
#[derive(Debug, Clone, Copy)]
pub struct IndicatorBlockStepCheck {
    pub(super) kind: &'static str,
}

#[async_trait]
impl StepCheck for IndicatorBlockStepCheck {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn interval_in_minutes(&self) -> i64 {
        5
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let value = context.target.value.as_str();
        if value.is_empty() {
            return None;
        }
        let reading = match context.evidence.read_indicator_blocks(value).await {
            Ok(r) => r,
            Err(_) => {
                return Some(StepCheckResult {
                    state: SecurityCaseStepCheckState::CannotTell,
                    evidence: evidence_of(EvidenceBuilder {
                        sentence: plain_sentence(
                            words::CHECK_COULD_NOT_CHECK,
                            Vec::<(&str, &str)>::new(),
                        ),
                        facts: Vec::new(),
                        links: Vec::new(),
                        docs_path: None,
                        data: data_map([("readFailed", json!(true))]),
                    }),
                    recheck_in_minutes: Some(5),
                });
            }
        };
        decide_indicator_block(value, context.now, context.target, &reading)
    }
}

// ============================================================================
// 9. IncidentStepCheck (`IncidentStepCheck.ts`)
// ============================================================================

/// Combined request outcome summary across all detections (`getCaseRequestOutcomes`).
pub fn get_case_request_outcomes(matches: &SecurityCaseMatchesJson) -> RequestOutcomeSummary {
    let mut combined: BTreeMap<String, u64> = BTreeMap::new();
    for detection in &matches.detections {
        for (outcome, &count) in &detection.outcomes {
            *combined.entry(outcome.clone()).or_insert(0) += count;
        }
    }
    get_request_outcome_summary(&combined)
}

/// Pure decision function for `contain:incident` (`decideIncident`).
pub fn decide_incident(
    matches: Option<&SecurityCaseMatchesJson>,
    monitors: Option<&MonitorsDownReading>,
) -> StepCheckResult {
    let Some(matches) = matches else {
        return read_failed(None);
    };
    if !matches.failed_sources.is_empty() {
        return read_failed(None);
    }
    let outcomes = get_case_request_outcomes(matches);
    if outcomes.followed == 0 {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_INCIDENT_NOT_FOLLOWED,
                    Vec::<(&str, &str)>::new(),
                ),
                facts: Vec::new(),
                links: Vec::new(),
                docs_path: None,
                data: data_map([("reason", json!("NotFollowed"))]),
            }),
            recheck_in_minutes: None,
        };
    }
    if outcomes.through > 0 {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    words::CHECK_INCIDENT_REQUESTS_THROUGH,
                    Vec::<(&str, &str)>::new(),
                    SentenceExtras {
                        count: Some(outcomes.through),
                        ..SentenceExtras::default()
                    },
                ),
                facts: Vec::new(),
                links: Vec::new(),
                docs_path: None,
                data: data_map([
                    ("through", json!(outcomes.through)),
                    ("followed", json!(outcomes.followed)),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }
    let Some(monitors) = monitors else {
        return read_failed(None);
    };
    if let Some((first, others)) = monitors.down.split_first() {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_INCIDENT_MONITOR_DOWN,
                    [("monitor", first.name.as_str())],
                ),
                facts: others
                    .iter()
                    .map(|m| {
                        plain_sentence(
                            words::CHECK_INCIDENT_MONITOR_DOWN,
                            [("monitor", m.name.as_str())],
                        )
                    })
                    .collect(),
                links: Vec::new(),
                docs_path: None,
                data: data_map([("monitorsDown", json!(monitors.down.len()))]),
            }),
            recheck_in_minutes: None,
        };
    }
    StepCheckResult {
        state: SecurityCaseStepCheckState::NotNeeded,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(
                if !monitors.monitors.is_empty() {
                    words::CHECK_INCIDENT_NOT_NEEDED
                } else {
                    words::CHECK_INCIDENT_NOT_NEEDED_NO_MONITORS
                },
                Vec::<(&str, &str)>::new(),
            ),
            facts: Vec::new(),
            links: Vec::new(),
            docs_path: None,
            data: data_map([
                ("followed", json!(outcomes.followed)),
                ("monitors", json!(monitors.monitors.len())),
            ]),
        }),
        recheck_in_minutes: None,
    }
}

/// `contain:incident` step check (`IncidentStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct IncidentStepCheck;

#[async_trait]
impl StepCheck for IncidentStepCheck {
    fn kind(&self) -> &'static str {
        RESPONSE_STEP_KINDS.incident
    }

    fn interval_in_minutes(&self) -> i64 {
        10
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        if context.security_case.has_incident {
            return None;
        }
        let monitors = context.evidence.read_monitors_down().await.ok();
        Some(decide_incident(
            context.security_case.matches.as_ref(),
            monitors.as_ref(),
        ))
    }
}

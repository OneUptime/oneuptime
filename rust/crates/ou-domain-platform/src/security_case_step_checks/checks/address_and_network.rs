//! Address blocking, request-volume, and false-positive step checks.

use super::*;
use crate::security_case_step_checks::helpers::get_opening_matched_detection_json;
use crate::security_case_step_checks::response_plan::RESPONSE_STEP_KINDS;
use crate::security_case_step_checks::types::{
    evidence_of, get_done_since, is_still_regressed, iso_millis, later_of, plain_sentence,
    read_step_check_data_time, sentence, words, AddressBlockEvidence, AddressCoverageReading,
    AddressFactsReading, AddressRequestsReading, EvidenceBuilder, SecurityCaseStepCheckSentence,
    SecurityCaseStepCheckState, SentenceExtras, StepCheck, StepCheckCase, StepCheckContext,
    StepCheckResult, StepCheckTarget,
};
use crate::security_signals::entities::ENTITY_IP_ADDRESS;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use serde_json::json;
use std::collections::BTreeMap;

// ============================================================================
// 1. BlockAddressStepCheck (`BlockAddressStepCheck.ts`)
// ============================================================================

/// Enforced blocks only (`getEnforcedAddressBlocks`).
pub fn get_enforced_address_blocks(blocks: &[AddressBlockEvidence]) -> Vec<&AddressBlockEvidence> {
    blocks.iter().filter(|b| !b.is_not_enforced).collect()
}

/// Latest enforced block (`getLatestBlock`).
pub fn get_latest_block(blocks: &[AddressBlockEvidence]) -> Option<&AddressBlockEvidence> {
    get_enforced_address_blocks(blocks)
        .into_iter()
        .max_by_key(|b| b.applied_at)
}

/// Moment from which requests indicate regression (`getBlockSince`).
pub fn get_block_since(
    target: &StepCheckTarget,
    blocks: &[AddressBlockEvidence],
) -> Option<DateTime<Utc>> {
    let done_or_blocked = later_of(
        get_done_since(target),
        get_latest_block(blocks).map(|b| b.applied_at),
    );
    if done_or_blocked.is_some() {
        return after_grace(done_or_blocked);
    }
    if is_still_regressed(target) {
        let regressed_at = target
            .previous
            .as_ref()
            .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "regressedAt"));
        return regressed_at.map(|dt| dt - Duration::milliseconds(1));
    }
    None
}

/// Input to [`decide_block_address`].
#[derive(Debug)]
pub struct BlockAddressInput<'a> {
    /// Address being blocked.
    pub address: &'a str,
    /// Current clock time.
    pub now: DateTime<Utc>,
    /// Target step.
    pub target: &'a StepCheckTarget,
    /// Enforced and recorded blocks.
    pub blocks: &'a [AddressBlockEvidence],
    /// Requests reading.
    pub reading: Option<&'a AddressRequestsReading>,
    /// Address coverage reading.
    pub coverage: Option<&'a AddressCoverageReading>,
    /// Request count in the hour before going quiet.
    pub hour_before: Option<i64>,
}

/// Prepends un-enforced blocklist facts unless already Verified (`withBlocksNotEnforced`).
pub fn with_blocks_not_enforced(
    mut result: StepCheckResult,
    blocks: &[AddressBlockEvidence],
) -> StepCheckResult {
    let recorded: Vec<&AddressBlockEvidence> =
        blocks.iter().filter(|b| b.is_not_enforced).collect();
    if recorded.is_empty() || result.state == SecurityCaseStepCheckState::Verified {
        return result;
    }
    let is_applying = recorded.iter().any(|b| b.is_applying);
    let mut facts: Vec<SecurityCaseStepCheckSentence> =
        recorded.iter().map(|b| b.sentence.clone()).collect();
    facts.extend(result.evidence.facts);
    result.evidence.facts = facts;
    for b in recorded {
        if let Some(link) = &b.link {
            result.evidence.links.push(link.clone());
        }
    }
    result
        .evidence
        .data
        .insert("isBlockNotEnforced".to_string(), json!(true));
    if is_applying {
        result.recheck_in_minutes = Some(
            result
                .recheck_in_minutes
                .map(|m| m.min(BLOCK_APPLYING_RECHECK_MINUTES))
                .unwrap_or(BLOCK_APPLYING_RECHECK_MINUTES),
        );
    }
    result
}

/// Pure decision function for `contain:block-ip` (`decideBlockAddress`).
pub fn decide_block_address(input: &BlockAddressInput<'_>) -> StepCheckResult {
    let base = decide_block_address_by_requests(input);
    with_blocks_not_enforced(base, input.blocks)
}

pub(super) fn block_regressed(
    input: &BlockAddressInput<'_>,
    reading: &AddressRequestsReading,
) -> StepCheckResult {
    let kept_at = if is_still_regressed(input.target) {
        input
            .target
            .previous
            .as_ref()
            .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "regressedAt"))
    } else {
        None
    };
    let regressed_at = kept_at
        .or(reading.first_after_since)
        .or(reading.last_seen_at)
        .unwrap_or(input.now);
    let count = if reading.after_since > 0 {
        reading.after_since
    } else {
        reading.recent
    }
    .max(1);
    StepCheckResult {
        state: SecurityCaseStepCheckState::Regressed,
        evidence: evidence_of(EvidenceBuilder {
            sentence: sentence(
                words::CHECK_BLOCK_REGRESSED,
                [("address", input.address)],
                SentenceExtras {
                    times: BTreeMap::from([("time".to_string(), Some(regressed_at))]),
                    ..SentenceExtras::default()
                },
            ),
            facts: vec![sentence(
                words::CHECK_BLOCK_SINCE_AGAIN,
                [("address", input.address)],
                SentenceExtras {
                    count: Some(count),
                    times: BTreeMap::from([("since".to_string(), Some(regressed_at))]),
                    ..SentenceExtras::default()
                },
            )],
            links: vec![address_traces_link(reading)],
            docs_path: None,
            data: data_map([
                ("regressedAt", json!(iso_millis(regressed_at))),
                ("lastSeenAt", opt_time_val(reading.last_seen_at)),
                ("requests", json!(reading.total)),
            ]),
        }),
        recheck_in_minutes: None,
    }
}

pub(super) fn block_quiet(
    input: &BlockAddressInput<'_>,
    reading: &AddressRequestsReading,
    done_since: DateTime<Utc>,
) -> StepCheckResult {
    let since = reading.last_seen_at.unwrap_or(done_since);
    let line = if let Some(hb) = input.hour_before.filter(|&n| n > 0) {
        sentence(
            words::CHECK_BLOCK_QUIET,
            [("address", input.address)],
            SentenceExtras {
                count: Some(hb),
                times: BTreeMap::from([("since".to_string(), Some(since))]),
                ..SentenceExtras::default()
            },
        )
    } else {
        sentence(
            words::CHECK_BLOCK_QUIET_SINCE,
            [("address", input.address)],
            SentenceExtras {
                times: BTreeMap::from([("since".to_string(), Some(since))]),
                ..SentenceExtras::default()
            },
        )
    };
    StepCheckResult {
        state: SecurityCaseStepCheckState::LooksDone,
        evidence: evidence_of(EvidenceBuilder {
            sentence: line,
            facts: vec![plain_sentence(
                words::CHECK_BLOCK_NOT_PROOF,
                Vec::<(&str, &str)>::new(),
            )],
            links: Vec::new(),
            docs_path: None,
            data: data_map([
                ("doneSince", json!(iso_millis(done_since))),
                ("lastSeenAt", opt_time_val(reading.last_seen_at)),
                ("requests", json!(reading.total)),
            ]),
        }),
        recheck_in_minutes: None,
    }
}

pub(super) fn decide_block_address_by_requests(input: &BlockAddressInput<'_>) -> StepCheckResult {
    if is_proxy_address(input.address) {
        return address_is_proxy(input.address);
    }
    let Some(reading) = input.reading else {
        return read_failed(None);
    };
    if let Some(block) = get_latest_block(input.blocks) {
        if reading.after_since > 0 {
            return block_regressed(input, reading);
        }
        let mut facts: Vec<SecurityCaseStepCheckSentence> =
            get_enforced_address_blocks(input.blocks)
                .into_iter()
                .flat_map(|held| held.facts.iter().cloned())
                .collect();
        if let Some(last_seen) = reading.last_seen_at {
            facts.push(sentence(
                words::CHECK_BLOCK_QUIET_SINCE,
                [("address", input.address)],
                SentenceExtras {
                    times: BTreeMap::from([("since".to_string(), Some(last_seen))]),
                    ..SentenceExtras::default()
                },
            ));
        }
        let done_since = later_of(get_done_since(input.target), Some(block.applied_at));
        return StepCheckResult {
            state: SecurityCaseStepCheckState::Verified,
            evidence: evidence_of(EvidenceBuilder {
                sentence: block.sentence.clone(),
                facts,
                links: vec![block.link.clone()],
                docs_path: None,
                data: data_map([
                    ("doneSince", opt_time_val(done_since)),
                    ("destination", json!(block.destination)),
                    ("lastSeenAt", opt_time_val(reading.last_seen_at)),
                    ("requests", json!(reading.total)),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    let Some(last_seen_at) = (reading.total > 0)
        .then_some(reading.last_seen_at)
        .flatten()
    else {
        let Some(coverage) = input.coverage else {
            return read_failed(None);
        };
        return cannot_see_address(input.address, coverage, words::CHECK_CANNOT_NO_TRAFFIC);
    };

    if let Some(done_since) = get_done_since(input.target) {
        return if reading.after_since > 0 {
            block_regressed(input, reading)
        } else {
            block_quiet(input, reading, done_since)
        };
    }

    let quiet_ms = (input.now - last_seen_at).num_milliseconds();
    if quiet_ms >= BLOCK_QUIET_MINUTES * 60 * 1000 {
        return block_quiet(input, reading, last_seen_at);
    }

    if is_still_regressed(input.target) {
        return block_regressed(input, reading);
    }

    StepCheckResult {
        state: SecurityCaseStepCheckState::NotDone,
        evidence: evidence_of(EvidenceBuilder {
            sentence: sentence(
                words::CHECK_BLOCK_STILL_REACHING,
                [("address", input.address)],
                SentenceExtras {
                    count: Some(reading.recent.max(1)),
                    times: BTreeMap::from([("latest".to_string(), Some(last_seen_at))]),
                    ..SentenceExtras::default()
                },
            ),
            facts: Vec::new(),
            links: vec![address_traces_link(reading)],
            docs_path: None,
            data: data_map([
                ("lastSeenAt", json!(iso_millis(last_seen_at))),
                ("requests", json!(reading.total)),
            ]),
        }),
        recheck_in_minutes: None,
    }
}

/// `contain:block-ip` step check (`BlockAddressStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct BlockAddressStepCheck;

#[async_trait]
impl StepCheck for BlockAddressStepCheck {
    fn kind(&self) -> &'static str {
        RESPONSE_STEP_KINDS.block_ip
    }

    fn interval_in_minutes(&self) -> i64 {
        5
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let address = context.target.value.as_str();
        if address.is_empty() {
            return None;
        }
        if is_proxy_address(address) {
            return Some(decide_block_address(&BlockAddressInput {
                address,
                now: context.now,
                target: context.target,
                blocks: &[],
                reading: None,
                coverage: None,
                hour_before: None,
            }));
        }
        let blocks = match context.evidence.read_address_blocks(address).await {
            Ok(b) => b,
            Err(_) => return Some(read_failed(None)),
        };
        let (start, end) = get_address_window(
            context.security_case.first_detected_at,
            context.security_case.created_at,
            context.now,
        );
        let since = get_block_since(context.target, &blocks);
        let reading = match context
            .evidence
            .read_address_requests(address, start, end, since)
            .await
        {
            Ok(r) => r,
            Err(err) => return Some(read_failed(Some(&err))),
        };

        let mut coverage: Option<AddressCoverageReading> = None;
        let mut hour_before: Option<i64> = None;
        if reading.total == 0 {
            match context.evidence.read_address_coverage().await {
                Ok(c) => coverage = Some(c),
                Err(err) => return Some(read_failed(Some(&err))),
            }
        } else if let Some(last_seen) = reading.last_seen_at {
            let quiet_ms = (context.now - last_seen).num_milliseconds();
            if (reading.since.is_none() || reading.after_since == 0)
                && quiet_ms >= BLOCK_QUIET_MINUTES * 60 * 1000
            {
                if let Ok(count) = context
                    .evidence
                    .count_address_requests(address, last_seen - Duration::minutes(60), last_seen)
                    .await
                {
                    hour_before = Some(count);
                }
            }
        }

        Some(decide_block_address(&BlockAddressInput {
            address,
            now: context.now,
            target: context.target,
            blocks: &blocks,
            reading: Some(&reading),
            coverage: coverage.as_ref(),
            hour_before,
        }))
    }
}

// ============================================================================
// 2. RequestsStepCheck (`RequestsStepCheck.ts`)
// ============================================================================

/// Picks the public IP address for `confirm:requests` (`getRequestsAddress`).
pub fn get_requests_address(security_case: &StepCheckCase, target: &StepCheckTarget) -> String {
    let opening_group = security_case
        .matches
        .as_ref()
        .and_then(get_opening_matched_detection_json)
        .map(|d| d.group_value.as_str())
        .unwrap_or("");
    let mut candidates: Vec<&str> = vec![target.value.as_str(), opening_group];
    for e in &security_case.entities {
        if e.entity_type == ENTITY_IP_ADDRESS {
            candidates.push(e.value.as_str());
        }
    }
    for value in candidates {
        let trimmed = value.trim();
        if get_security_address_scope(trimmed) == Some(SecurityAddressScope::Public) {
            return trimmed.to_string();
        }
    }
    String::new()
}

/// Pure decision function for `confirm:requests` (`decideRequests`).
pub fn decide_requests(
    address: &str,
    now: DateTime<Utc>,
    target: &StepCheckTarget,
    reading: Option<&AddressRequestsReading>,
    coverage: Option<&AddressCoverageReading>,
) -> StepCheckResult {
    if is_proxy_address(address) {
        return address_is_proxy(address);
    }
    let Some(reading) = reading else {
        return read_failed(None);
    };
    if reading.total == 0 {
        let Some(coverage) = coverage else {
            return read_failed(None);
        };
        return cannot_see_address(address, coverage, words::CHECK_CANNOT_NO_TRAFFIC_REQUESTS);
    }
    let since_facts = vec![sentence(
        words::CHECK_REQUESTS_SINCE,
        Vec::<(&str, &str)>::new(),
        SentenceExtras {
            times: BTreeMap::from([("since".to_string(), Some(reading.window_start))]),
            ..SentenceExtras::default()
        },
    )];
    let prev_done_since = target
        .previous
        .as_ref()
        .filter(|p| p.state.is_holding())
        .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "doneSince"));

    if reading.through == 0 {
        let every_one_read = reading.unknown == 0;
        let line = if every_one_read {
            sentence(
                words::CHECK_REQUESTS_ALL_TURNED_AWAY,
                [("address", address)],
                SentenceExtras {
                    count: Some(reading.total),
                    ..SentenceExtras::default()
                },
            )
        } else {
            sentence(
                words::CHECK_REQUESTS_SOME_UNREAD,
                [("address", address)],
                SentenceExtras {
                    numbers: BTreeMap::from([("rejected".to_string(), reading.rejected as f64)]),
                    count: Some(reading.total),
                    ..SentenceExtras::default()
                },
            )
        };
        return StepCheckResult {
            state: if every_one_read {
                SecurityCaseStepCheckState::Verified
            } else {
                SecurityCaseStepCheckState::LooksDone
            },
            evidence: evidence_of(EvidenceBuilder {
                sentence: line,
                facts: since_facts,
                links: Vec::new(),
                docs_path: None,
                data: data_map([
                    (
                        "doneSince",
                        json!(iso_millis(prev_done_since.unwrap_or(now))),
                    ),
                    ("requests", json!(reading.total)),
                    ("rejected", json!(reading.rejected)),
                    ("unknown", json!(reading.unknown)),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    let got_through = sentence(
        words::CHECK_REQUESTS_GOT_THROUGH,
        [("address", address)],
        SentenceExtras {
            numbers: BTreeMap::from([("through".to_string(), reading.through as f64)]),
            count: Some(reading.total),
            ..SentenceExtras::default()
        },
    );
    let done_since = get_done_since(target);
    let is_new = done_since.is_some() && reading.through_after_since > 0;
    if is_new || is_still_regressed(target) {
        let prev_regressed = if !is_new {
            target
                .previous
                .as_ref()
                .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "regressedAt"))
        } else {
            None
        };
        let regressed_at = prev_regressed
            .or(reading.first_through_after_since)
            .or(reading.last_seen_at)
            .unwrap_or(now);
        return StepCheckResult {
            state: SecurityCaseStepCheckState::Regressed,
            evidence: evidence_of(EvidenceBuilder {
                sentence: got_through,
                facts: since_facts,
                links: vec![address_traces_link(reading)],
                docs_path: None,
                data: data_map([
                    ("regressedAt", json!(iso_millis(regressed_at))),
                    ("requests", json!(reading.total)),
                    ("through", json!(reading.through)),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    StepCheckResult {
        state: SecurityCaseStepCheckState::NotDone,
        evidence: evidence_of(EvidenceBuilder {
            sentence: got_through,
            facts: since_facts,
            links: vec![address_traces_link(reading)],
            docs_path: None,
            data: data_map([
                ("requests", json!(reading.total)),
                ("through", json!(reading.through)),
            ]),
        }),
        recheck_in_minutes: None,
    }
}

/// `confirm:requests` step check (`RequestsStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct RequestsStepCheck;

#[async_trait]
impl StepCheck for RequestsStepCheck {
    fn kind(&self) -> &'static str {
        RESPONSE_STEP_KINDS.requests
    }

    fn interval_in_minutes(&self) -> i64 {
        5
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let address = get_requests_address(context.security_case, context.target);
        if address.is_empty() {
            return None;
        }
        if is_proxy_address(&address) {
            return Some(decide_requests(
                &address,
                context.now,
                context.target,
                None,
                None,
            ));
        }
        let (start, end) = get_address_window(
            context.security_case.first_detected_at,
            context.security_case.created_at,
            context.now,
        );
        let reading = match context
            .evidence
            .read_address_requests(
                &address,
                start,
                end,
                after_grace(get_done_since(context.target)),
            )
            .await
        {
            Ok(r) => r,
            Err(err) => return Some(read_failed(Some(&err))),
        };
        let coverage = if reading.total == 0 {
            match context.evidence.read_address_coverage().await {
                Ok(c) => Some(c),
                Err(err) => return Some(read_failed(Some(&err))),
            }
        } else {
            None
        };
        Some(decide_requests(
            &address,
            context.now,
            context.target,
            Some(&reading),
            coverage.as_ref(),
        ))
    }
}

// ============================================================================
// 3. FalsePositiveStepCheck (`FalsePositiveStepCheck.ts`)
// ============================================================================

/// Pure decision function for `confirm:false-positive` (`decideFalsePositive`).
pub fn decide_false_positive(facts: Option<&AddressFactsReading>) -> StepCheckResult {
    let Some(facts) = facts else {
        return read_failed(None);
    };
    let lines = vec![
        if !facts.record_name.is_empty() {
            plain_sentence(
                words::CHECK_FACT_OWN_ADDRESS,
                [("name", facts.record_name.as_str())],
            )
        } else {
            plain_sentence(
                words::CHECK_FACT_NOT_OWN_ADDRESS,
                Vec::<(&str, &str)>::new(),
            )
        },
        if facts.threat_intel_feeds > 0 {
            sentence(
                words::CHECK_FACT_THREAT_INTEL,
                Vec::<(&str, &str)>::new(),
                SentenceExtras {
                    count: Some(facts.threat_intel_feeds),
                    ..SentenceExtras::default()
                },
            )
        } else {
            plain_sentence(
                words::CHECK_FACT_NO_THREAT_INTEL,
                Vec::<(&str, &str)>::new(),
            )
        },
        if facts.signed_in_users > 0 && !facts.signed_in_user.is_empty() {
            sentence(
                words::CHECK_FACT_SIGNED_IN_USERS,
                [("user", facts.signed_in_user.as_str())],
                SentenceExtras {
                    count: Some(facts.signed_in_users),
                    ..SentenceExtras::default()
                },
            )
        } else {
            plain_sentence(
                words::CHECK_FACT_NO_SIGNED_IN_USERS,
                Vec::<(&str, &str)>::new(),
            )
        },
    ];
    StepCheckResult {
        state: SecurityCaseStepCheckState::CannotTell,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(
                words::CHECK_FALSE_POSITIVE_JUDGEMENT,
                Vec::<(&str, &str)>::new(),
            ),
            facts: lines,
            links: Vec::new(),
            docs_path: None,
            data: data_map([
                ("reason", json!("Judgement")),
                ("isOwnAddress", json!(!facts.record_name.is_empty())),
                ("threatIntelFeeds", json!(facts.threat_intel_feeds)),
                ("signedInUsers", json!(facts.signed_in_users)),
            ]),
        }),
        recheck_in_minutes: None,
    }
}

/// `confirm:false-positive` step check (`FalsePositiveStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct FalsePositiveStepCheck;

#[async_trait]
impl StepCheck for FalsePositiveStepCheck {
    fn kind(&self) -> &'static str {
        RESPONSE_STEP_KINDS.false_positive
    }

    fn interval_in_minutes(&self) -> i64 {
        60
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let address = canonical_address(&context.target.value)?;
        let facts = context.evidence.read_address_facts(&address).await.ok();
        Some(decide_false_positive(facts.as_ref()))
    }
}

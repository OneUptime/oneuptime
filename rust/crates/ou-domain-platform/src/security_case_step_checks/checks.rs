//! All 13 Response Plan step checks and their pure decision functions (`AddressStepChecks.ts`,
//! `BlockAddressStepCheck.ts`, `RequestsStepCheck.ts`, `FalsePositiveStepCheck.ts`,
//! `ContainStepChecks.ts`, `IndicatorBlockStepChecks.ts`, `IncidentStepCheck.ts`,
//! `FixRouteStepCheck.ts`, `FixAccountStepChecks.ts`, `FixAccountChangesStepCheck.ts`,
//! `StepCheckRegistry.ts`).

use crate::security_case_context::matches::SecurityCaseMatchesJson;
use crate::security_case_step_checks::helpers::{
    get_attack_account_changes, get_opening_matched_detection_json, get_proxy_kind,
    get_route_attack_scope, is_aws_identity_provider_open, AccountChange, AccountChangeKind,
    AccountChangeProvider, AccountChangeSubject, AwsIdentityProviderReach,
    AwsTrustedIdentityProvider, ProxyKind, RouteAttackScope, AWS_EVERY_ACCOUNT,
    AWS_IAM_INLINE_POLICY_CALLS,
};
use crate::security_case_step_checks::response_plan::{
    get_request_outcome_summary, is_response_step_of_kind, RequestOutcomeSummary,
    RESPONSE_STEP_KINDS,
};
use crate::security_case_step_checks::types::{
    evidence_of, get_done_since, is_step_check_fact_mark_under_line, is_still_regressed,
    iso_millis, later_of, plain_sentence, read_step_check_data_time, sentence, words,
    AccountChangeAnswer, AccountChangeFacts, AccountChangePolicyDocument, AccountChangeReader,
    AccountChangeState, AccountChangeUnknownReason, AccountChangesReading, AccountFixFacts,
    AccountFixReading, AccountProductAnswer, AddressBlockEvidence, AddressCoverage,
    AddressCoverageReading, AddressFactsReading, AddressRequestsReading, ContainmentProductAnswer,
    ContainmentStateReading, EvidenceBuilder, EvidenceReadError, FixChangesReading, FixPullRequest,
    IndicatorBlock, IndicatorBlockDestination, IndicatorBlockReading, MonitorsDownReading,
    ProductContainment, ProductContainmentHow, ProductContainmentReading, ResponseLink,
    RouteAttackCounts, RouteAttacksReading, SecurityCaseStepCheckSentence,
    SecurityCaseStepCheckState, SentenceExtras, StepCheck, StepCheckCase, StepCheckContext,
    StepCheckFactMark, StepCheckResult, StepCheckTarget, STEP_CHECK_DOCS_PATH,
    STEP_CHECK_MAX_FACTS,
};
use crate::security_signals::entities::{SecurityEntity, ENTITY_IP_ADDRESS, ENTITY_USER};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_fix::fix_production::verdict::FIX_PRODUCTION_THRESHOLDS;
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// Google Workspace group member readonly OAuth scope
/// (`GOOGLE_WORKSPACE_DIRECTORY_GROUP_MEMBER_SCOPE`).
pub const GOOGLE_WORKSPACE_DIRECTORY_GROUP_MEMBER_SCOPE: &str =
    "https://www.googleapis.com/auth/admin.directory.group.member.readonly";

// ============================================================================
// Shared address helpers (`AddressStepChecks.ts`)
// ============================================================================

/// Quiet window before an unconfirmed block looks done (`BLOCK_QUIET_MINUTES`).
pub const BLOCK_QUIET_MINUTES: i64 = 30;
/// Grace period after a step is ticked/blocked (`BLOCK_GRACE_MINUTES`).
pub const BLOCK_GRACE_MINUTES: i64 = 2;
/// Lead before first detection (`ADDRESS_WINDOW_LEAD_MINUTES`).
pub const ADDRESS_WINDOW_LEAD_MINUTES: i64 = 60;
/// Maximum address request lookback (`ADDRESS_WINDOW_MAX_DAYS`).
pub const ADDRESS_WINDOW_MAX_DAYS: i64 = 3;
/// First recheck interval after a read failure (`READ_FAILED_RECHECK_MINUTES`).
pub const READ_FAILED_RECHECK_MINUTES: i64 = 2;
/// Recheck interval while bucket catch-up is progressing (`STILL_READING_RECHECK_MINUTES`).
pub const STILL_READING_RECHECK_MINUTES: i64 = 1;
/// Recheck interval while a blocklist destination is applying (`BLOCK_APPLYING_RECHECK_MINUTES`).
pub const BLOCK_APPLYING_RECHECK_MINUTES: i64 = 1;

/// Whether `address` is a Cloudflare proxy address (`isProxyAddress`).
pub fn is_proxy_address(address: &str) -> bool {
    get_proxy_kind(address) == Some(ProxyKind::Cloudflare)
}

/// Request lookback window for an address check (`getAddressWindow`).
pub fn get_address_window(
    first_detected_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let first = first_detected_at.unwrap_or(created_at);
    let earliest = now - Duration::days(ADDRESS_WINDOW_MAX_DAYS);
    let candidate = first - Duration::minutes(ADDRESS_WINDOW_LEAD_MINUTES);
    (candidate.max(earliest), now)
}

/// Adds `BLOCK_GRACE_MINUTES` to a moment (`afterGrace`).
pub fn after_grace(moment: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    moment.map(|m| m + Duration::minutes(BLOCK_GRACE_MINUTES))
}

fn data_map(entries: impl IntoIterator<Item = (&'static str, Value)>) -> BTreeMap<String, Value> {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

fn opt_time_val(dt: Option<DateTime<Utc>>) -> Value {
    dt.map(iso_millis).map(Value::String).unwrap_or(Value::Null)
}

/// Check result when a read failed or is still counting buckets (`readFailed`).
pub fn read_failed(error: Option<&EvidenceReadError>) -> StepCheckResult {
    let is_still_reading = error.is_some_and(EvidenceReadError::is_still_reading_progressing);
    let mut data = data_map([("readFailed", json!(true))]);
    if is_still_reading {
        data.insert("isStillReading".to_string(), json!(true));
    }
    StepCheckResult {
        state: SecurityCaseStepCheckState::CannotTell,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(words::CHECK_CANNOT_READ_FAILED, Vec::<(&str, &str)>::new()),
            facts: Vec::new(),
            links: Vec::new(),
            docs_path: None,
            data,
        }),
        recheck_in_minutes: Some(if is_still_reading {
            STILL_READING_RECHECK_MINUTES
        } else {
            READ_FAILED_RECHECK_MINUTES
        }),
    }
}

/// Check result when the address is Cloudflare's own (`addressIsProxy`).
pub fn address_is_proxy(address: &str) -> StepCheckResult {
    StepCheckResult {
        state: SecurityCaseStepCheckState::CannotTell,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(words::CHECK_CANNOT_ADDRESS_IS_PROXY, [("address", address)]),
            facts: Vec::new(),
            links: Vec::new(),
            docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
            data: data_map([("reason", json!("AddressIsProxy"))]),
        }),
        recheck_in_minutes: None,
    }
}

/// Check result when no traffic from `address` was seen (`cannotSeeAddress`).
pub fn cannot_see_address(
    address: &str,
    coverage: &AddressCoverageReading,
    no_traffic: &'static str,
) -> StepCheckResult {
    let kind = coverage.kind();
    let facts = if kind == AddressCoverage::Sees || coverage.top_addresses.is_empty() {
        Vec::new()
    } else {
        vec![sentence(
            words::CHECK_FACT_SEEN_ADDRESSES,
            [("address", coverage.top_addresses[0].as_str())],
            SentenceExtras {
                count: Some(coverage.address_count.max(1)),
                ..SentenceExtras::default()
            },
        )]
    };
    let line = match kind {
        AddressCoverage::NoTelemetry => {
            plain_sentence(words::CHECK_CANNOT_NO_TELEMETRY, [("address", address)])
        }
        AddressCoverage::NoClientAddress => plain_sentence(
            words::CHECK_CANNOT_NO_CLIENT_ADDRESS,
            Vec::<(&str, &str)>::new(),
        ),
        AddressCoverage::ProxyAddresses => plain_sentence(
            words::CHECK_CANNOT_PROXY_ADDRESSES,
            Vec::<(&str, &str)>::new(),
        ),
        AddressCoverage::LoadBalancerAddresses => plain_sentence(
            words::CHECK_CANNOT_LOAD_BALANCER_ADDRESSES,
            Vec::<(&str, &str)>::new(),
        ),
        AddressCoverage::Sees => plain_sentence(no_traffic, [("address", address)]),
    };
    StepCheckResult {
        state: SecurityCaseStepCheckState::CannotTell,
        evidence: evidence_of(EvidenceBuilder {
            sentence: line,
            facts,
            links: Vec::new(),
            docs_path: (kind != AddressCoverage::Sees).then(|| STEP_CHECK_DOCS_PATH.to_string()),
            data: data_map([("reason", json!(kind.as_str()))]),
        }),
        recheck_in_minutes: None,
    }
}

fn address_traces_link(reading: &AddressRequestsReading) -> Option<ResponseLink> {
    if reading.through_trace_ids.is_empty() {
        return None;
    }
    Some(ResponseLink::OpenTraces {
        trace_ids: reading.through_trace_ids.clone(),
        start_time: Some(iso_millis(reading.window_start)),
        end_time: Some(iso_millis(reading.window_end)),
    })
}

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

fn block_regressed(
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

fn block_quiet(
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

fn decide_block_address_by_requests(input: &BlockAddressInput<'_>) -> StepCheckResult {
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

fn containment_provider_link(reading: &ProductContainmentReading) -> Option<ResponseLink> {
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

fn held_sentence(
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
    kind: ContainTarget,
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

const EVERY_MACHINE_PROVIDERS: &[&str] = &["MicrosoftDefender", "CrowdStrike"];

fn held_on_every_machine(block: &IndicatorBlock) -> Vec<&IndicatorBlockDestination> {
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
    kind: &'static str,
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
        if pr.state != "Merged" {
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

fn pr_link(pr: Option<&FixPullRequest>) -> Option<ResponseLink> {
    let pr = pr?;
    if pr.url.is_empty() {
        return None;
    }
    Some(ResponseLink::OpenProvider {
        provider: pr.host.clone(),
        url: pr.url.clone(),
    })
}

fn route_through_traces_link(reading: &RouteAttacksReading) -> Option<ResponseLink> {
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
        .filter(|pr| pr.state == "Merged" && pr.merged_at.is_some())
        .max_by_key(|pr| pr.merged_at);
    let open = changes.pull_requests.iter().find(|pr| pr.state == "Open");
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
    let settled_at = get_settled_at(change);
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

    if !is_holding && harmful_after > 0 {
        let done_since = get_done_since(target);
        let last_harm_at = if is_kept_out {
            reading.last_harm_at
        } else {
            reading.last_through_at
        };
        let first_harm_after_at = if is_kept_out {
            reading.first_harm_after_at
        } else {
            reading.first_through_after_at
        };
        let is_new = matches!((done_since, last_harm_at), (Some(ds), Some(lh)) if lh > ds);
        if is_new || is_still_regressed(target) {
            let prev_regressed = if !is_new {
                target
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
            let regressed_at = prev_regressed.or(after_done).unwrap_or(now);
            let mut data = base_data;
            data.insert("regressedAt".to_string(), json!(iso_millis(regressed_at)));
            return StepCheckResult {
                state: SecurityCaseStepCheckState::Regressed,
                evidence: evidence_of(EvidenceBuilder {
                    sentence: sentence(
                        if is_kept_out {
                            words::CHECK_FIX_ROUTE_REGRESSED_DATABASE
                        } else {
                            words::CHECK_FIX_ROUTE_REGRESSED
                        },
                        shipped,
                        SentenceExtras {
                            times: BTreeMap::from([("time".to_string(), Some(regressed_at))]),
                            ..SentenceExtras::default()
                        },
                    ),
                    facts,
                    links: vec![
                        route_through_traces_link(reading),
                        pr_link(change.pull_request.as_ref()),
                    ],
                    docs_path: None,
                    data,
                }),
                recheck_in_minutes: None,
            };
        }

        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    if is_kept_out {
                        words::CHECK_FIX_ROUTE_STILL_DATABASE
                    } else {
                        words::CHECK_FIX_ROUTE_STILL_THROUGH
                    },
                    shipped,
                    SentenceExtras {
                        numbers: BTreeMap::from([("through".to_string(), harmful_after as f64)]),
                        times: BTreeMap::from([("time".to_string(), Some(change.time))]),
                        count: Some(reading.after.requests),
                        ..SentenceExtras::default()
                    },
                ),
                facts,
                links: vec![
                    route_through_traces_link(reading),
                    pr_link(change.pull_request.as_ref()),
                ],
                docs_path: None,
                data: base_data,
            }),
            recheck_in_minutes: None,
        };
    }

    let needed = get_needed_proof(harmful_before, followed_before);
    let watch_until = change.time + Duration::days(FIX_ROUTE_WATCH_DAYS);
    let links = vec![pr_link(change.pull_request.as_ref())];
    let mut holding = base_data;
    holding.insert("doneSince".to_string(), json!(iso_millis(settled_at)));
    holding.insert(
        "needed".to_string(),
        needed.map(|n| json!(n)).unwrap_or(Value::Null),
    );
    holding.insert("watchUntil".to_string(), json!(iso_millis(watch_until)));

    let unfollowed = if reading.after.unknown > 0 {
        vec![sentence(
            words::CHECK_FIX_FACT_UNFOLLOWED,
            Vec::<(&str, &str)>::new(),
            SentenceExtras {
                count: Some(reading.after.unknown),
                ..SentenceExtras::default()
            },
        )]
    } else {
        Vec::new()
    };

    if needed.is_some_and(|n| stopped_after >= n) {
        let mut all_facts = facts;
        all_facts.extend(unfollowed);
        return StepCheckResult {
            state: SecurityCaseStepCheckState::Verified,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    stopped_template,
                    shipped,
                    SentenceExtras {
                        times: BTreeMap::from([("time".to_string(), Some(change.time))]),
                        count: Some(stopped_after),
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
            if harmful_before > 0 {
                words::CHECK_FIX_FACT_TOO_FEW_BEFORE
            } else {
                words::CHECK_FIX_FACT_NONE_BEFORE
            },
            [("route", scope.route.as_str())],
        ),
        Some(n) if now < watch_until => sentence(
            if is_kept_out {
                words::CHECK_FIX_FACT_WATCHING_DATABASE
            } else {
                words::CHECK_FIX_FACT_WATCHING
            },
            [("route", scope.route.as_str())],
            SentenceExtras {
                times: BTreeMap::from([("until".to_string(), Some(watch_until))]),
                count: Some(n),
                ..SentenceExtras::default()
            },
        ),
        Some(_) => sentence(
            words::CHECK_FIX_FACT_WATCH_ENDED,
            [("route", scope.route.as_str())],
            SentenceExtras {
                times: BTreeMap::from([("until".to_string(), Some(watch_until))]),
                ..SentenceExtras::default()
            },
        ),
    };

    if stopped_after == 0 && reading.after.unknown > 0 {
        holding.insert("reason".to_string(), json!("NotFollowed"));
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    words::CHECK_FIX_CANNOT_NOT_FOLLOWED,
                    shipped,
                    SentenceExtras {
                        count: Some(reading.after.unknown),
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
    if stopped_after > 0 {
        all_facts.extend(unfollowed);
    }
    let main_line = if stopped_after == 0 {
        sentence(
            words::CHECK_FIX_ROUTE_NO_ATTEMPTS,
            shipped,
            SentenceExtras {
                times: BTreeMap::from([("time".to_string(), Some(change.time))]),
                ..SentenceExtras::default()
            },
        )
    } else {
        sentence(
            stopped_template,
            shipped,
            SentenceExtras {
                times: BTreeMap::from([("time".to_string(), Some(change.time))]),
                count: Some(stopped_after),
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

// ============================================================================
// 11 & 12. FixCredentialsStepCheck & FixMfaStepCheck (`FixAccountStepChecks.ts`)
// ============================================================================

/// Maximum accounts read by `fix:brute-force` (`FIX_MFA_MAX_ACCOUNTS`).
pub const FIX_MFA_MAX_ACCOUNTS: usize = 10;

fn account_provider_link(facts: &AccountFixFacts) -> Option<ResponseLink> {
    facts.url.as_ref().map(|url| ResponseLink::OpenProvider {
        provider: facts.provider.clone(),
        url: url.clone(),
    })
}

fn account_read_failed(value: &str, failed: &[&AccountProductAnswer]) -> StepCheckResult {
    let provider = failed.first().map(|f| f.provider.as_str()).unwrap_or("");
    StepCheckResult {
        state: SecurityCaseStepCheckState::CannotTell,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(
                words::CHECK_PRODUCT_READ_FAILED,
                [("value", value), ("provider", provider)],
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
            data: data_map([("readFailed", json!(true)), ("provider", json!(provider))]),
        }),
        recheck_in_minutes: Some(5),
    }
}

fn account_no_connection(user: &str) -> StepCheckResult {
    StepCheckResult {
        state: SecurityCaseStepCheckState::CannotTell,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(words::CHECK_USER_NO_CONNECTION, [("user", user)]),
            facts: Vec::new(),
            links: Vec::new(),
            docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
            data: data_map([("reason", json!("NoConnection"))]),
        }),
        recheck_in_minutes: None,
    }
}

fn account_not_found(user: &str, answers: &[AccountProductAnswer]) -> StepCheckResult {
    StepCheckResult {
        state: SecurityCaseStepCheckState::CannotTell,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(words::CHECK_USER_NOT_FOUND, [("user", user)]),
            facts: answers
                .iter()
                .map(|a| {
                    plain_sentence(
                        words::CHECK_FACT_NO_ACCOUNT,
                        [("provider", a.provider.as_str()), ("value", user)],
                    )
                })
                .collect(),
            links: Vec::new(),
            docs_path: None,
            data: data_map([("reason", json!("NotFound"))]),
        }),
        recheck_in_minutes: None,
    }
}

/// Pure decision function for `fix:credentials` (`decideCredentials`).
pub fn decide_credentials(
    user: &str,
    case_opened_at: DateTime<Utc>,
    reading: &AccountFixReading,
) -> StepCheckResult {
    if reading.answers.is_empty() {
        return account_no_connection(user);
    }
    let found: Vec<&AccountFixFacts> = reading
        .answers
        .iter()
        .filter_map(|a| a.facts.as_ref())
        .collect();
    let tellable: Vec<&AccountFixFacts> = found
        .iter()
        .copied()
        .filter(|f| f.can_tell_password)
        .collect();
    let links: Vec<Option<ResponseLink>> = found.iter().map(|f| account_provider_link(f)).collect();

    if let Some(&not_reset) = tellable
        .iter()
        .find(|f| !f.password_changed_at.is_some_and(|t| t >= case_opened_at))
    {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_FIX_PASSWORD_NOT_RESET,
                    [("user", user), ("provider", not_reset.provider.as_str())],
                ),
                facts: Vec::new(),
                links,
                docs_path: None,
                data: data_map([
                    ("provider", json!(not_reset.provider)),
                    (
                        "passwordChangedAt",
                        opt_time_val(not_reset.password_changed_at),
                    ),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    if let Some(&sessions_open) = tellable
        .iter()
        .find(|f| !f.sessions_ended_at.is_some_and(|t| t >= case_opened_at))
    {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    words::CHECK_FIX_PASSWORD_SESSIONS_OPEN,
                    [
                        ("user", user),
                        ("provider", sessions_open.provider.as_str()),
                    ],
                    SentenceExtras {
                        times: BTreeMap::from([(
                            "time".to_string(),
                            sessions_open.password_changed_at,
                        )]),
                        ..SentenceExtras::default()
                    },
                ),
                facts: Vec::new(),
                links,
                docs_path: None,
                data: data_map([
                    ("provider", json!(sessions_open.provider)),
                    (
                        "passwordChangedAt",
                        opt_time_val(sessions_open.password_changed_at),
                    ),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    let failed: Vec<&AccountProductAnswer> = reading
        .answers
        .iter()
        .filter(|a| a.error.as_deref().is_some_and(|e| !e.is_empty()))
        .collect();
    if !failed.is_empty() {
        return account_read_failed(user, &failed);
    }

    let cannot_tell: Vec<&AccountFixFacts> = found
        .iter()
        .copied()
        .filter(|f| !f.can_tell_password)
        .collect();

    if let Some(&first) = tellable.first() {
        let make_reset = |f: &AccountFixFacts| -> SecurityCaseStepCheckSentence {
            sentence(
                words::CHECK_FIX_PASSWORD_RESET,
                [("user", user), ("provider", f.provider.as_str())],
                SentenceExtras {
                    times: BTreeMap::from([
                        ("time".to_string(), f.password_changed_at),
                        ("ended".to_string(), f.sessions_ended_at),
                    ]),
                    ..SentenceExtras::default()
                },
            )
        };
        let mut facts: Vec<SecurityCaseStepCheckSentence> =
            tellable.iter().skip(1).map(|f| make_reset(f)).collect();
        for _ in &cannot_tell {
            facts.push(plain_sentence(
                words::CHECK_FIX_PASSWORD_GOOGLE_CANNOT_TELL,
                [("user", user)],
            ));
        }
        return StepCheckResult {
            state: SecurityCaseStepCheckState::Verified,
            evidence: evidence_of(EvidenceBuilder {
                sentence: make_reset(first),
                facts,
                links,
                docs_path: None,
                data: data_map([
                    ("provider", json!(first.provider)),
                    ("passwordChangedAt", opt_time_val(first.password_changed_at)),
                    ("sessionsEndedAt", opt_time_val(first.sessions_ended_at)),
                    ("doneSince", opt_time_val(first.password_changed_at)),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    if !cannot_tell.is_empty() {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_FIX_PASSWORD_GOOGLE_CANNOT_TELL,
                    [("user", user)],
                ),
                facts: Vec::new(),
                links,
                docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
                data: data_map([("reason", json!("PasswordTimeUnknown"))]),
            }),
            recheck_in_minutes: None,
        };
    }

    account_not_found(user, &reading.answers)
}

/// `fix:credentials` step check (`FixCredentialsStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct FixCredentialsStepCheck;

#[async_trait]
impl StepCheck for FixCredentialsStepCheck {
    fn kind(&self) -> &'static str {
        RESPONSE_STEP_KINDS.fix_credentials
    }

    fn interval_in_minutes(&self) -> i64 {
        15
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let user = context.target.value.as_str();
        if user.is_empty() {
            return None;
        }
        let reading = match context
            .evidence
            .read_account_credentials(user, context.security_case.created_at)
            .await
        {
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
        Some(decide_credentials(
            user,
            context.security_case.created_at,
            &reading,
        ))
    }
}

/// Distinct user entities on the case, capped at [`FIX_MFA_MAX_ACCOUNTS`] (`getCaseAccounts`).
pub fn get_case_accounts(entities: &[SecurityEntity]) -> Vec<String> {
    let mut accounts: Vec<String> = Vec::new();
    for e in entities {
        let val = e.value.trim();
        if e.entity_type == ENTITY_USER
            && !val.is_empty()
            && !accounts.iter().any(|a| a.eq_ignore_ascii_case(val))
        {
            accounts.push(val.to_string());
            if accounts.len() >= FIX_MFA_MAX_ACCOUNTS {
                break;
            }
        }
    }
    accounts
}

/// One account's MFA input (`AccountMfaInput`).
#[derive(Debug, Clone)]
pub struct AccountMfaInput {
    /// Account name/email.
    pub user: String,
    /// Product readings (`None` if the read threw).
    pub reading: Option<AccountFixReading>,
}

/// Pure decision function for `fix:brute-force` (`decideMfa`).
pub fn decide_mfa(
    accounts: &[AccountMfaInput],
    now: DateTime<Utc>,
    target: &StepCheckTarget,
) -> StepCheckResult {
    let first_user = accounts.first().map(|a| a.user.as_str()).unwrap_or("");
    if accounts
        .iter()
        .all(|a| a.reading.as_ref().is_some_and(|r| r.answers.is_empty()))
    {
        return account_no_connection(first_user);
    }

    let mut with_mfa: Vec<(&str, &AccountFixFacts)> = Vec::new();
    let mut without: Vec<(&str, &AccountFixFacts)> = Vec::new();
    let mut failed: Vec<(&str, Vec<&AccountProductAnswer>)> = Vec::new();
    let mut links: Vec<Option<ResponseLink>> = Vec::new();

    for account in accounts {
        let Some(reading) = &account.reading else {
            failed.push((account.user.as_str(), Vec::new()));
            continue;
        };
        let found: Vec<&AccountFixFacts> = reading
            .answers
            .iter()
            .filter_map(|a| a.facts.as_ref())
            .collect();
        for f in &found {
            links.push(account_provider_link(f));
        }
        let off = found.iter().copied().find(|f| f.has_mfa == Some(false));
        let fail_ans: Vec<&AccountProductAnswer> = reading
            .answers
            .iter()
            .filter(|a| a.error.as_deref().is_some_and(|e| !e.is_empty()))
            .collect();
        if let Some(off_f) = off {
            without.push((account.user.as_str(), off_f));
        } else if !fail_ans.is_empty() {
            failed.push((account.user.as_str(), fail_ans));
        } else if let Some(&first_f) = found.first() {
            with_mfa.push((account.user.as_str(), first_f));
        }
    }

    let mut facts: Vec<SecurityCaseStepCheckSentence> = Vec::new();
    for &(user, f) in &without {
        facts.push(plain_sentence(
            words::CHECK_FIX_FACT_MFA_OFF,
            [("user", user), ("provider", f.provider.as_str())],
        ));
    }
    for &(user, f) in &with_mfa {
        facts.push(plain_sentence(
            words::CHECK_FIX_FACT_MFA_ON,
            [("user", user), ("provider", f.provider.as_str())],
        ));
    }

    if let Some(&(first_without_user, _)) = without.first() {
        let line = sentence(
            words::CHECK_FIX_MFA_MISSING,
            [("user", first_without_user)],
            SentenceExtras {
                numbers: BTreeMap::from([(
                    "total".to_string(),
                    (without.len() + with_mfa.len()) as f64,
                )]),
                count: Some(without.len() as i64),
                ..SentenceExtras::default()
            },
        );
        let was_holding = target
            .previous
            .as_ref()
            .is_some_and(|p| p.state.is_holding())
            || is_still_regressed(target);
        if was_holding {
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
                    sentence: line,
                    facts,
                    links,
                    docs_path: None,
                    data: data_map([
                        ("regressedAt", json!(iso_millis(regressed_at))),
                        ("without", json!(without.len())),
                    ]),
                }),
                recheck_in_minutes: None,
            };
        }
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: line,
                facts,
                links,
                docs_path: None,
                data: data_map([
                    ("without", json!(without.len())),
                    ("with", json!(with_mfa.len())),
                ]),
            }),
            recheck_in_minutes: None,
        };
    }

    if let Some(&(failed_user, _)) = failed.first() {
        let named_answers: Vec<&AccountProductAnswer> = failed
            .iter()
            .flat_map(|(_, ans)| ans.iter().copied())
            .filter(|a| !a.provider.is_empty())
            .collect();
        if named_answers.is_empty() {
            return StepCheckResult {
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
            };
        }
        return account_read_failed(failed_user, &named_answers);
    }

    if with_mfa.is_empty() {
        let answers = accounts
            .first()
            .and_then(|a| a.reading.as_ref())
            .map(|r| r.answers.as_slice())
            .unwrap_or(&[]);
        return account_not_found(first_user, answers);
    }

    let done_since = target
        .previous
        .as_ref()
        .filter(|p| p.state.is_holding())
        .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "doneSince"))
        .unwrap_or(now);

    StepCheckResult {
        state: SecurityCaseStepCheckState::LooksDone,
        evidence: evidence_of(EvidenceBuilder {
            sentence: sentence(
                words::CHECK_FIX_MFA_ALL,
                Vec::<(&str, &str)>::new(),
                SentenceExtras {
                    count: Some(with_mfa.len() as i64),
                    ..SentenceExtras::default()
                },
            ),
            facts,
            links,
            docs_path: None,
            data: data_map([
                ("with", json!(with_mfa.len())),
                ("doneSince", json!(iso_millis(done_since))),
            ]),
        }),
        recheck_in_minutes: None,
    }
}

/// `fix:brute-force` step check (`FixMfaStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct FixMfaStepCheck;

#[async_trait]
impl StepCheck for FixMfaStepCheck {
    fn kind(&self) -> &'static str {
        RESPONSE_STEP_KINDS.fix_brute_force
    }

    fn interval_in_minutes(&self) -> i64 {
        60
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let users = get_case_accounts(&context.security_case.entities);
        if users.is_empty() {
            return None;
        }
        let mut accounts = Vec::with_capacity(users.len());
        for user in users {
            let reading = context.evidence.read_account_mfa(&user).await.ok();
            accounts.push(AccountMfaInput { user, reading });
        }
        Some(decide_mfa(&accounts, context.now, context.target))
    }
}

// ============================================================================
// 13. FixAccountChangesStepCheck (`FixAccountChangesStepCheck.ts`)
// ============================================================================

/// Maximum identity providers named under one role (`ROLE_IDENTITY_PROVIDERS_MAX`).
pub const ROLE_IDENTITY_PROVIDERS_MAX: usize = 3;
const MAX_PROVIDER_LINKS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChangeOutcome {
    Still,
    Undone,
    Confirm,
    Failed,
}

struct ReadChange<'a> {
    change: &'a AccountChange,
    outcome: ChangeOutcome,
    facts: Option<&'a AccountChangeFacts>,
    error: &'a str,
    has_connection: bool,
    reader: Option<&'a AccountChangeReader>,
    connection_id: Option<&'a str>,
}

/// Whether `change` is an AWS IAM inline policy write (`isInlinePolicyChange`).
pub fn is_inline_policy_change(change: &AccountChange) -> bool {
    change.provider == AccountChangeProvider::Aws
        && change.kind == AccountChangeKind::Policy
        && AWS_IAM_INLINE_POLICY_CALLS.contains(&change.event_name.as_str())
}

fn inline_policy_sentence_of(
    change: &AccountChange,
    facts: Option<&AccountChangeFacts>,
    outcome: ChangeOutcome,
) -> Option<&'static str> {
    if !is_inline_policy_change(change) {
        return None;
    }
    if outcome == ChangeOutcome::Undone
        && facts.and_then(|f| f.policy_document) != Some(AccountChangePolicyDocument::Changed)
    {
        return None;
    }
    let is_role = change.subject == AccountChangeSubject::Role;
    Some(match (outcome, is_role) {
        (ChangeOutcome::Still, false) => words::CHECK_ACCOUNT_CHANGE_INLINE_POLICY_STILL,
        (ChangeOutcome::Still, true) => words::CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_STILL,
        (ChangeOutcome::Undone, false) => words::CHECK_ACCOUNT_CHANGE_INLINE_POLICY_CHANGED,
        (ChangeOutcome::Undone, true) => words::CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_CHANGED,
        (ChangeOutcome::Confirm, false) => words::CHECK_ACCOUNT_CHANGE_INLINE_POLICY_CONFIRM,
        (ChangeOutcome::Confirm, true) => words::CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_CONFIRM,
        (ChangeOutcome::Failed, _) => return None,
    })
}

fn account_change_sentence_of(change: &AccountChange, outcome: ChangeOutcome) -> &'static str {
    let is_role = change.subject == AccountChangeSubject::Role;
    if is_role {
        match (outcome, change.kind) {
            (ChangeOutcome::Still, AccountChangeKind::Account) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_MADE_STILL
            }
            (ChangeOutcome::Still, AccountChangeKind::Trust) => {
                return words::CHECK_ACCOUNT_CHANGE_TRUST_STILL
            }
            (ChangeOutcome::Still, AccountChangeKind::Policy) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_POLICY_STILL
            }
            (ChangeOutcome::Undone, AccountChangeKind::Account) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_MADE_UNDONE
            }
            (ChangeOutcome::Undone, AccountChangeKind::Trust) => {
                return words::CHECK_ACCOUNT_CHANGE_TRUST_UNDONE
            }
            (ChangeOutcome::Undone, AccountChangeKind::Policy) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_POLICY_UNDONE
            }
            (ChangeOutcome::Confirm, AccountChangeKind::Account) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_MADE_CONFIRM
            }
            (ChangeOutcome::Confirm, AccountChangeKind::Trust) => {
                return words::CHECK_ACCOUNT_CHANGE_TRUST_CONFIRM
            }
            (ChangeOutcome::Confirm, AccountChangeKind::Policy) => {
                return words::CHECK_ACCOUNT_CHANGE_ROLE_POLICY_CONFIRM
            }
            _ => {}
        }
    }
    match (outcome, change.kind) {
        (ChangeOutcome::Still, AccountChangeKind::AdminRole) => {
            words::CHECK_ACCOUNT_CHANGE_ROLE_STILL
        }
        (ChangeOutcome::Still, AccountChangeKind::Policy) => {
            words::CHECK_ACCOUNT_CHANGE_POLICY_STILL
        }
        (ChangeOutcome::Still, AccountChangeKind::Password) => {
            words::CHECK_ACCOUNT_CHANGE_PASSWORD_STILL
        }
        (ChangeOutcome::Still, AccountChangeKind::Group) => words::CHECK_ACCOUNT_CHANGE_GROUP_STILL,
        (ChangeOutcome::Still, AccountChangeKind::App) => words::CHECK_ACCOUNT_CHANGE_APP_STILL,
        (ChangeOutcome::Still, AccountChangeKind::MfaDevice) => {
            words::CHECK_ACCOUNT_CHANGE_MFA_STILL
        }
        (ChangeOutcome::Still, AccountChangeKind::Key) => words::CHECK_ACCOUNT_CHANGE_KEY_STILL,
        (ChangeOutcome::Still, AccountChangeKind::Account) => {
            words::CHECK_ACCOUNT_CHANGE_ACCOUNT_STILL
        }
        (ChangeOutcome::Still, AccountChangeKind::Trust) => words::CHECK_ACCOUNT_CHANGE_TRUST_STILL,
        (ChangeOutcome::Undone, AccountChangeKind::AdminRole) => {
            words::CHECK_ACCOUNT_CHANGE_ROLE_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::Policy) => {
            words::CHECK_ACCOUNT_CHANGE_POLICY_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::Password) => {
            words::CHECK_ACCOUNT_CHANGE_PASSWORD_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::Group) => {
            words::CHECK_ACCOUNT_CHANGE_GROUP_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::App) => words::CHECK_ACCOUNT_CHANGE_APP_UNDONE,
        (ChangeOutcome::Undone, AccountChangeKind::MfaDevice) => {
            words::CHECK_ACCOUNT_CHANGE_MFA_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::Key) => words::CHECK_ACCOUNT_CHANGE_KEY_UNDONE,
        (ChangeOutcome::Undone, AccountChangeKind::Account) => {
            words::CHECK_ACCOUNT_CHANGE_ACCOUNT_UNDONE
        }
        (ChangeOutcome::Undone, AccountChangeKind::Trust) => {
            words::CHECK_ACCOUNT_CHANGE_TRUST_UNDONE
        }
        (_, AccountChangeKind::AdminRole) => words::CHECK_ACCOUNT_CHANGE_ROLE_CONFIRM,
        (_, AccountChangeKind::Policy) => words::CHECK_ACCOUNT_CHANGE_POLICY_CONFIRM,
        (_, AccountChangeKind::Password) => words::CHECK_ACCOUNT_CHANGE_PASSWORD_CONFIRM,
        (_, AccountChangeKind::Group) => words::CHECK_ACCOUNT_CHANGE_GROUP_CONFIRM,
        (_, AccountChangeKind::App) => words::CHECK_ACCOUNT_CHANGE_APP_CONFIRM,
        (_, AccountChangeKind::MfaDevice) => words::CHECK_ACCOUNT_CHANGE_MFA_CONFIRM,
        (_, AccountChangeKind::Key) => words::CHECK_ACCOUNT_CHANGE_KEY_CONFIRM,
        (_, AccountChangeKind::Account) => words::CHECK_ACCOUNT_CHANGE_ACCOUNT_CONFIRM,
        (_, AccountChangeKind::Trust) => words::CHECK_ACCOUNT_CHANGE_TRUST_CONFIRM,
    }
}

fn describe_account_change(item: &ReadChange<'_>) -> SecurityCaseStepCheckSentence {
    let object = if !item.change.object_name.is_empty() {
        item.change.object_name.as_str()
    } else {
        item.change.object_id.as_str()
    };
    let vals = [
        ("account", item.change.account.as_str()),
        ("object", object),
        ("provider", item.change.provider.as_str()),
    ];
    match item.outcome {
        ChangeOutcome::Still => sentence(
            inline_policy_sentence_of(item.change, item.facts, ChangeOutcome::Still)
                .unwrap_or_else(|| account_change_sentence_of(item.change, ChangeOutcome::Still)),
            vals,
            SentenceExtras {
                mark: Some(StepCheckFactMark::NotDone),
                ..SentenceExtras::default()
            },
        ),
        ChangeOutcome::Undone => {
            let is_gone = item.facts.is_some_and(|f| f.is_account_gone)
                && item.change.kind != AccountChangeKind::Account;
            let tmpl = if is_gone {
                if item.change.subject == AccountChangeSubject::Role {
                    words::CHECK_ACCOUNT_CHANGE_ROLE_GONE
                } else {
                    words::CHECK_ACCOUNT_CHANGE_ACCOUNT_GONE
                }
            } else {
                inline_policy_sentence_of(item.change, item.facts, ChangeOutcome::Undone)
                    .unwrap_or_else(|| {
                        account_change_sentence_of(item.change, ChangeOutcome::Undone)
                    })
            };
            sentence(
                tmpl,
                vals,
                SentenceExtras {
                    mark: Some(StepCheckFactMark::Done),
                    ..SentenceExtras::default()
                },
            )
        }
        ChangeOutcome::Confirm | ChangeOutcome::Failed => sentence(
            inline_policy_sentence_of(item.change, item.facts, ChangeOutcome::Confirm)
                .unwrap_or_else(|| account_change_sentence_of(item.change, ChangeOutcome::Confirm)),
            vals,
            SentenceExtras {
                mark: Some(StepCheckFactMark::Confirm),
                ..SentenceExtras::default()
            },
        ),
    }
}

fn describe_role_trust(item: &ReadChange<'_>) -> Option<SecurityCaseStepCheckSentence> {
    let trusted = item.facts.map(|f| f.trusted.as_slice()).unwrap_or(&[]);
    if item.change.subject != AccountChangeSubject::Role
        || trusted.is_empty()
        || !matches!(item.outcome, ChangeOutcome::Still | ChangeOutcome::Confirm)
    {
        return None;
    }
    if trusted.iter().any(|a| a == AWS_EVERY_ACCOUNT) {
        return Some(sentence(
            words::CHECK_ACCOUNT_CHANGE_TRUSTS_EVERY_ACCOUNT,
            [("account", item.change.account.as_str())],
            SentenceExtras {
                mark: Some(StepCheckFactMark::Exposed),
                ..SentenceExtras::default()
            },
        ));
    }
    let vals = [
        ("account", item.change.account.as_str()),
        ("cloudAccount", item.change.cloud_account_id.as_str()),
        ("trusted", trusted[0].as_str()),
    ];
    if trusted.len() == 1 {
        Some(plain_sentence(
            words::CHECK_ACCOUNT_CHANGE_TRUSTS_ACCOUNT,
            vals,
        ))
    } else {
        Some(sentence(
            words::CHECK_ACCOUNT_CHANGE_TRUSTS_ACCOUNTS,
            vals,
            SentenceExtras {
                count: Some(trusted.len() as i64),
                ..SentenceExtras::default()
            },
        ))
    }
}

fn describe_role_identity_providers(item: &ReadChange<'_>) -> Vec<SecurityCaseStepCheckSentence> {
    let providers = item.facts.map(|f| f.providers.as_slice()).unwrap_or(&[]);
    if item.change.subject != AccountChangeSubject::Role
        || !matches!(item.outcome, ChangeOutcome::Still | ChangeOutcome::Confirm)
    {
        return Vec::new();
    }
    let ordered: Vec<&AwsTrustedIdentityProvider> = providers
        .iter()
        .filter(|p| is_aws_identity_provider_open(p.reach))
        .chain(
            providers
                .iter()
                .filter(|p| !is_aws_identity_provider_open(p.reach)),
        )
        .take(ROLE_IDENTITY_PROVIDERS_MAX)
        .collect();
    ordered
        .into_iter()
        .map(|provider| match provider.reach {
            AwsIdentityProviderReach::AnyOrganization => sentence(
                words::CHECK_ACCOUNT_CHANGE_PROVIDER_ANY_ORGANIZATION,
                [
                    ("account", item.change.account.as_str()),
                    ("provider", provider.name.as_str()),
                    ("claim", provider.claim.as_str()),
                ],
                SentenceExtras {
                    mark: Some(StepCheckFactMark::Exposed),
                    ..SentenceExtras::default()
                },
            ),
            AwsIdentityProviderReach::Anyone => sentence(
                words::CHECK_ACCOUNT_CHANGE_PROVIDER_ANYONE,
                [
                    ("account", item.change.account.as_str()),
                    ("provider", provider.name.as_str()),
                    ("claim", provider.claim.as_str()),
                ],
                SentenceExtras {
                    mark: Some(StepCheckFactMark::Exposed),
                    ..SentenceExtras::default()
                },
            ),
            AwsIdentityProviderReach::SignedIn => plain_sentence(
                words::CHECK_ACCOUNT_CHANGE_PROVIDER_SAML,
                [
                    ("account", item.change.account.as_str()),
                    ("provider", provider.name.as_str()),
                ],
            ),
            AwsIdentityProviderReach::Limited => {
                let first_val = provider.values.first().map(String::as_str).unwrap_or("");
                if provider.values.len() > 1 {
                    sentence(
                        words::CHECK_ACCOUNT_CHANGE_PROVIDER_HELD_TO_SEVERAL,
                        [
                            ("account", item.change.account.as_str()),
                            ("provider", provider.name.as_str()),
                            ("claim", provider.claim.as_str()),
                            ("value", first_val),
                        ],
                        SentenceExtras {
                            count: Some(provider.values.len() as i64),
                            ..SentenceExtras::default()
                        },
                    )
                } else {
                    plain_sentence(
                        words::CHECK_ACCOUNT_CHANGE_PROVIDER_HELD,
                        [
                            ("account", item.change.account.as_str()),
                            ("provider", provider.name.as_str()),
                            ("claim", provider.claim.as_str()),
                            ("value", first_val),
                        ],
                    )
                }
            }
        })
        .collect()
}

fn describe_account_change_lines(item: &ReadChange<'_>) -> Vec<SecurityCaseStepCheckSentence> {
    let mut lines = vec![describe_account_change(item)];
    if let Some(trust) = describe_role_trust(item) {
        lines.push(trust);
    }
    lines.extend(describe_role_identity_providers(item));
    lines
}

fn confirm_reasons(confirms: &[&ReadChange<'_>]) -> Vec<SecurityCaseStepCheckSentence> {
    let mut reasons = Vec::new();
    let mut said: HashSet<String> = HashSet::new();
    let mut once = |key: String,
                    template: &'static str,
                    vals: Vec<(&'static str, String)>,
                    link: Option<ResponseLink>| {
        if said.insert(key) {
            reasons.push(sentence(
                template,
                vals,
                SentenceExtras {
                    mark: Some(StepCheckFactMark::HowToCheck),
                    link,
                    ..SentenceExtras::default()
                },
            ));
        }
    };

    for &item in confirms {
        let provider = item.change.provider.as_str();
        let is_aws = item.change.provider == AccountChangeProvider::Aws;
        let cloud_account = item.change.cloud_account_id.as_str();

        if !item.has_connection {
            if is_aws && !cloud_account.is_empty() {
                once(
                    format!("aws-connection:{cloud_account}"),
                    words::CHECK_ACCOUNT_CHANGES_FACT_AWS_NO_CONNECTION,
                    vec![("cloudAccount", cloud_account.to_string())],
                    Some(ResponseLink::OpenCloudConnection {
                        connection_id: None,
                    }),
                );
            } else {
                once(
                    format!("connection:{provider}"),
                    words::CHECK_ACCOUNT_CHANGES_FACT_NO_CONNECTION,
                    vec![("provider", provider.to_string())],
                    Some(if is_aws {
                        ResponseLink::OpenCloudConnection {
                            connection_id: None,
                        }
                    } else {
                        ResponseLink::OpenSecurityEventConnection {
                            connection_id: None,
                        }
                    }),
                );
            }
        } else if item.facts.and_then(|f| f.reason) == Some(AccountChangeUnknownReason::NotGranted)
        {
            if is_aws {
                let link = ResponseLink::OpenCloudConnection {
                    connection_id: item.reader.map(|r| r.connection_id.clone()),
                };
                if item.reader.is_some_and(|r| r.is_checking) {
                    once(
                        format!("aws-run-again:{cloud_account}"),
                        words::CHECK_ACCOUNT_CHANGES_FACT_AWS_RUN_AGAIN,
                        vec![("cloudAccount", cloud_account.to_string())],
                        Some(link),
                    );
                } else {
                    once(
                        format!("aws-grant:{cloud_account}"),
                        words::CHECK_ACCOUNT_CHANGES_FACT_AWS_NOT_GRANTED,
                        vec![("cloudAccount", cloud_account.to_string())],
                        Some(link),
                    );
                }
            } else if item.change.provider == AccountChangeProvider::GoogleWorkspace {
                once(
                    "google-groups".to_string(),
                    words::CHECK_ACCOUNT_CHANGES_FACT_GOOGLE_GROUPS_SCOPE,
                    vec![(
                        "scope",
                        GOOGLE_WORKSPACE_DIRECTORY_GROUP_MEMBER_SCOPE.to_string(),
                    )],
                    Some(ResponseLink::OpenSecurityEventConnection {
                        connection_id: item.connection_id.map(str::to_string),
                    }),
                );
            }
        } else if item.facts.and_then(|f| f.reason)
            == Some(AccountChangeUnknownReason::CannotTellWhich)
            && item.change.kind != AccountChangeKind::Trust
            && !is_inline_policy_change(item.change)
        {
            once(
                format!(
                    "which:{}:{}:{}",
                    provider,
                    item.change.subject.as_str(),
                    item.change.account.to_lowercase()
                ),
                words::CHECK_ACCOUNT_CHANGES_FACT_CANNOT_TELL_WHICH,
                vec![
                    ("provider", provider.to_string()),
                    ("account", item.change.account.clone()),
                ],
                None,
            );
        }
    }
    reasons
}

fn lines_together(
    facts: Vec<SecurityCaseStepCheckSentence>,
) -> Vec<Vec<SecurityCaseStepCheckSentence>> {
    let mut together: Vec<Vec<SecurityCaseStepCheckSentence>> = Vec::new();
    for fact in facts {
        if is_step_check_fact_mark_under_line(fact.mark) {
            if let Some(last) = together.last_mut() {
                last.push(fact);
                continue;
            }
        }
        together.push(vec![fact]);
    }
    together
}

/// Orders and caps account-change fact lines, keeping role sub-lines together
/// (`orderAccountChangeFacts`).
pub fn order_account_change_facts(
    still: Vec<SecurityCaseStepCheckSentence>,
    confirm: Vec<SecurityCaseStepCheckSentence>,
    how_to_check: Vec<SecurityCaseStepCheckSentence>,
    undone: Vec<SecurityCaseStepCheckSentence>,
) -> Vec<SecurityCaseStepCheckSentence> {
    let mut room = STEP_CHECK_MAX_FACTS;
    let mut take =
        |group: Vec<SecurityCaseStepCheckSentence>| -> Vec<SecurityCaseStepCheckSentence> {
            let mut kept = Vec::new();
            for lines in lines_together(group) {
                if lines.len() > room {
                    break;
                }
                room -= lines.len();
                kept.extend(lines);
            }
            kept
        };
    let still = take(still);
    let how_to_check = take(how_to_check);
    let confirm = take(confirm);
    let undone = take(undone);
    let mut out =
        Vec::with_capacity(still.len() + confirm.len() + how_to_check.len() + undone.len());
    out.extend(still);
    out.extend(confirm);
    out.extend(how_to_check);
    out.extend(undone);
    out
}

fn account_change_provider_links(items: &[ReadChange<'_>]) -> Vec<Option<ResponseLink>> {
    let mut links: Vec<ResponseLink> = Vec::new();
    for item in items {
        let Some(facts) = item.facts else {
            continue;
        };
        let Some(url) = facts.url.as_deref().filter(|u| !u.is_empty()) else {
            continue;
        };
        if links.len() >= MAX_PROVIDER_LINKS {
            break;
        }
        let dup = links.iter().any(
            |l| matches!(l, ResponseLink::OpenProvider { url: existing, .. } if existing == url),
        );
        if !dup {
            links.push(ResponseLink::OpenProvider {
                provider: facts.provider.clone(),
                url: url.to_string(),
            });
        }
    }
    links.into_iter().map(Some).collect()
}

/// Pure decision function for `fix:account-changes` (`decideAccountChanges`).
pub fn decide_account_changes(
    changes: &[AccountChange],
    reading: &AccountChangesReading,
    now: DateTime<Utc>,
    target: &StepCheckTarget,
) -> StepCheckResult {
    if changes.is_empty() {
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_ACCOUNT_CHANGES_NONE_FOUND,
                    Vec::<(&str, &str)>::new(),
                ),
                facts: Vec::new(),
                links: Vec::new(),
                docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
                data: data_map([("reason", json!("NoChanges")), ("changes", json!(0))]),
            }),
            recheck_in_minutes: None,
        };
    }

    let read: Vec<ReadChange<'_>> = reading
        .answers
        .iter()
        .map(|a: &AccountChangeAnswer| {
            let outcome =
                if a.facts.as_ref().map(|f| f.state) == Some(AccountChangeState::StillThere) {
                    ChangeOutcome::Still
                } else if a.error.as_deref().is_some_and(|e| !e.is_empty()) {
                    ChangeOutcome::Failed
                } else if a.facts.as_ref().map(|f| f.state) == Some(AccountChangeState::Undone) {
                    ChangeOutcome::Undone
                } else {
                    ChangeOutcome::Confirm
                };
            ReadChange {
                change: &a.change,
                outcome,
                facts: a.facts.as_ref(),
                error: a.error.as_deref().unwrap_or(""),
                has_connection: a.has_connection,
                reader: a.reader.as_ref(),
                connection_id: a.connection_id.as_deref(),
            }
        })
        .collect();

    let still: Vec<&ReadChange<'_>> = read
        .iter()
        .filter(|r| r.outcome == ChangeOutcome::Still)
        .collect();
    let undone: Vec<&ReadChange<'_>> = read
        .iter()
        .filter(|r| r.outcome == ChangeOutcome::Undone)
        .collect();
    let confirm: Vec<&ReadChange<'_>> = read
        .iter()
        .filter(|r| r.outcome == ChangeOutcome::Confirm)
        .collect();
    let failed: Vec<&ReadChange<'_>> = read
        .iter()
        .filter(|r| r.outcome == ChangeOutcome::Failed)
        .collect();
    let links = account_change_provider_links(&read);
    let counts = data_map([
        ("changes", json!(read.len())),
        ("stillThere", json!(still.len())),
        ("undone", json!(undone.len())),
        ("toConfirm", json!(confirm.len())),
    ]);

    let confirm_lines: Vec<SecurityCaseStepCheckSentence> = confirm
        .iter()
        .flat_map(|item| describe_account_change_lines(item))
        .collect();
    let how_to_check = confirm_reasons(&confirm);
    let undone_lines: Vec<SecurityCaseStepCheckSentence> = undone
        .iter()
        .map(|item| describe_account_change(item))
        .collect();

    if !still.is_empty() {
        let still_lines: Vec<SecurityCaseStepCheckSentence> = still
            .iter()
            .flat_map(|item| describe_account_change_lines(item))
            .collect();
        let facts =
            order_account_change_facts(still_lines, confirm_lines, how_to_check, undone_lines);
        let was_holding = target
            .previous
            .as_ref()
            .is_some_and(|p| p.state.is_holding())
            || is_still_regressed(target);
        if was_holding {
            let regressed_at = if is_still_regressed(target) {
                target
                    .previous
                    .as_ref()
                    .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "regressedAt"))
            } else {
                None
            }
            .unwrap_or(now);
            let mut data = counts;
            data.insert("regressedAt".to_string(), json!(iso_millis(regressed_at)));
            return StepCheckResult {
                state: SecurityCaseStepCheckState::Regressed,
                evidence: evidence_of(EvidenceBuilder {
                    sentence: sentence(
                        words::CHECK_ACCOUNT_CHANGES_BACK,
                        Vec::<(&str, &str)>::new(),
                        SentenceExtras {
                            count: Some(still.len() as i64),
                            ..SentenceExtras::default()
                        },
                    ),
                    facts,
                    links,
                    docs_path: None,
                    data,
                }),
                recheck_in_minutes: None,
            };
        }
        return StepCheckResult {
            state: SecurityCaseStepCheckState::NotDone,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    words::CHECK_ACCOUNT_CHANGES_STILL_THERE,
                    Vec::<(&str, &str)>::new(),
                    SentenceExtras {
                        count: Some(still.len() as i64),
                        ..SentenceExtras::default()
                    },
                ),
                facts,
                links,
                docs_path: None,
                data: counts,
            }),
            recheck_in_minutes: None,
        };
    }

    if let Some(&first_fail) = failed.first() {
        let mut data = counts;
        data.insert("readFailed".to_string(), json!(true));
        data.insert(
            "provider".to_string(),
            json!(first_fail.change.provider.as_str()),
        );
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: plain_sentence(
                    words::CHECK_PRODUCT_READ_FAILED,
                    [
                        ("value", first_fail.change.account.as_str()),
                        ("provider", first_fail.change.provider.as_str()),
                    ],
                ),
                facts: failed
                    .iter()
                    .map(|item| {
                        plain_sentence(
                            words::CHECK_PRODUCT_SAID,
                            [
                                ("provider", item.change.provider.as_str()),
                                ("error", item.error),
                            ],
                        )
                    })
                    .collect(),
                links: Vec::new(),
                docs_path: None,
                data,
            }),
            recheck_in_minutes: Some(5),
        };
    }

    if undone.is_empty() {
        let mut data = counts;
        data.insert("reason".to_string(), json!("CannotReadBack"));
        return StepCheckResult {
            state: SecurityCaseStepCheckState::CannotTell,
            evidence: evidence_of(EvidenceBuilder {
                sentence: sentence(
                    words::CHECK_ACCOUNT_CHANGES_CANNOT_READ,
                    Vec::<(&str, &str)>::new(),
                    SentenceExtras {
                        count: Some(confirm.len() as i64),
                        ..SentenceExtras::default()
                    },
                ),
                facts: order_account_change_facts(
                    Vec::new(),
                    confirm_lines,
                    how_to_check,
                    Vec::new(),
                ),
                links,
                docs_path: Some(STEP_CHECK_DOCS_PATH.to_string()),
                data,
            }),
            recheck_in_minutes: None,
        };
    }

    let done_since = target
        .previous
        .as_ref()
        .filter(|p| p.state.is_holding())
        .and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "doneSince"))
        .unwrap_or(now);
    let mut data = counts;
    data.insert("doneSince".to_string(), json!(iso_millis(done_since)));
    StepCheckResult {
        state: SecurityCaseStepCheckState::LooksDone,
        evidence: evidence_of(EvidenceBuilder {
            sentence: if !confirm.is_empty() {
                sentence(
                    words::CHECK_ACCOUNT_CHANGES_CONFIRM_REST,
                    Vec::<(&str, &str)>::new(),
                    SentenceExtras {
                        count: Some(confirm.len() as i64),
                        ..SentenceExtras::default()
                    },
                )
            } else {
                sentence(
                    words::CHECK_ACCOUNT_CHANGES_ALL_UNDONE,
                    Vec::<(&str, &str)>::new(),
                    SentenceExtras {
                        count: Some(undone.len() as i64),
                        ..SentenceExtras::default()
                    },
                )
            },
            facts: order_account_change_facts(
                Vec::new(),
                confirm_lines,
                how_to_check,
                undone_lines,
            ),
            links,
            docs_path: (!confirm.is_empty()).then(|| STEP_CHECK_DOCS_PATH.to_string()),
            data,
        }),
        recheck_in_minutes: None,
    }
}

/// `fix:account-changes` step check (`FixAccountChangesStepCheck`).
#[derive(Debug, Clone, Copy)]
pub struct FixAccountChangesStepCheck;

#[async_trait]
impl StepCheck for FixAccountChangesStepCheck {
    fn kind(&self) -> &'static str {
        RESPONSE_STEP_KINDS.fix_account_changes
    }

    fn interval_in_minutes(&self) -> i64 {
        60
    }

    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult> {
        let Some(matches) = context.security_case.matches.as_ref() else {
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
        };
        let kept_events = match context.evidence.read_kept_events().await {
            Ok(e) => e,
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
        let changes = get_attack_account_changes(Some(matches), &kept_events);
        let reading = if changes.is_empty() {
            AccountChangesReading::default()
        } else {
            match context.evidence.read_account_changes(&changes).await {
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
            }
        };
        Some(decide_account_changes(
            &changes,
            &reading,
            context.now,
            context.target,
        ))
    }
}

// ============================================================================
// Registry (`StepCheckRegistry.ts`)
// ============================================================================

/// All 13 registered Response Plan step checks (`getStepChecks`).
pub fn get_step_checks() -> Vec<Arc<dyn StepCheck>> {
    vec![
        Arc::new(BlockAddressStepCheck),
        Arc::new(RequestsStepCheck),
        Arc::new(FalsePositiveStepCheck),
        Arc::new(ContainStepCheck {
            kind: ContainTarget::User,
        }),
        Arc::new(ContainStepCheck {
            kind: ContainTarget::Host,
        }),
        Arc::new(IndicatorBlockStepCheck {
            kind: RESPONSE_STEP_KINDS.block_domain,
        }),
        Arc::new(IndicatorBlockStepCheck {
            kind: RESPONSE_STEP_KINDS.quarantine_file,
        }),
        Arc::new(IndicatorBlockStepCheck {
            kind: RESPONSE_STEP_KINDS.block_ip_everywhere,
        }),
        Arc::new(IncidentStepCheck),
        Arc::new(FixRouteStepCheck),
        Arc::new(FixCredentialsStepCheck),
        Arc::new(FixMfaStepCheck),
        Arc::new(FixAccountChangesStepCheck),
    ]
}

/// Finds the step check matching `step_key`, if any (`getStepCheck`).
pub fn get_step_check<'a>(
    step_key: &str,
    checks: &'a [Arc<dyn StepCheck>],
) -> Option<&'a Arc<dyn StepCheck>> {
    checks
        .iter()
        .find(|c| is_response_step_of_kind(step_key, c.kind()))
}

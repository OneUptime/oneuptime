//! All 13 Response Plan step checks and their pure decision functions (`AddressStepChecks.ts`,
//! `BlockAddressStepCheck.ts`, `RequestsStepCheck.ts`, `FalsePositiveStepCheck.ts`,
//! `ContainStepChecks.ts`, `IndicatorBlockStepChecks.ts`, `IncidentStepCheck.ts`,
//! `FixRouteStepCheck.ts`, `FixAccountStepChecks.ts`, `FixAccountChangesStepCheck.ts`,
//! `StepCheckRegistry.ts`).

mod account_fixes;
mod address_and_network;
mod containment_and_incident;
mod fix_route;

pub use account_fixes::*;
pub use address_and_network::*;
pub use containment_and_incident::*;
pub use fix_route::*;

use crate::security_case_step_checks::helpers::{get_proxy_kind, ProxyKind};
use crate::security_case_step_checks::response_plan::{
    is_response_step_of_kind, RESPONSE_STEP_KINDS,
};
use crate::security_case_step_checks::types::{
    evidence_of, iso_millis, plain_sentence, sentence, words, AddressCoverage,
    AddressCoverageReading, AddressRequestsReading, EvidenceBuilder, EvidenceReadError,
    ResponseLink, SecurityCaseStepCheckState, SentenceExtras, StepCheck, StepCheckResult,
    STEP_CHECK_DOCS_PATH,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::collections::BTreeMap;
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

pub(super) fn data_map(
    entries: impl IntoIterator<Item = (&'static str, Value)>,
) -> BTreeMap<String, Value> {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

pub(super) fn opt_time_val(dt: Option<DateTime<Utc>>) -> Value {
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

pub(super) fn address_traces_link(reading: &AddressRequestsReading) -> Option<ResponseLink> {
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

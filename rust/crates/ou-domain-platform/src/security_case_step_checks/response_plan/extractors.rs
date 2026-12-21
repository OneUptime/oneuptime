//! Response plan entity, link, AI report, and rule-step extractors.

use super::*;
use crate::security_case_context::matches::{
    DetectionRuleResponseStepJson, SecurityCaseMatchedDetectionJson, SecurityCaseMatchesJson,
};
use crate::security_case_ingest::SOURCE_CONNECTED_PRODUCT;
use crate::security_case_step_checks::helpers::{
    event_attributes, event_field, get_event_request_path, get_opening_matched_detection_json,
    ROUTE_MAX_LENGTH,
};
use crate::security_case_step_checks::types::{ResponseLink, RESPONSE_LINK_MAX_TRACES};
use crate::security_connections::crowdsec_own_address::CROWDSEC_OWN_ADDRESS_RULE_NAME;
use crate::security_signals::entities::{
    can_act_on_security_entity, infer_security_entity_type, security_entity_type_for_field,
    SecurityEntity, ENTITY_DOMAIN, ENTITY_FILE_HASH, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_USER,
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, read_claimed_client_address,
    SecurityAddressScope,
};
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use ou_security::log_parsers::scrubbed::{
    get_scrub_placeholder_kind, read_hidden_address, read_hidden_event_user, HiddenAddress,
    HiddenEventUser, ScrubbedAddressRole, ScrubbedUserRole,
};
use ou_security_connectors::containment::ContainmentAction;
use std::collections::{HashMap, HashSet};

// ============================================================================
// 5. Companion helpers (Links, AI state, Claimed/Hidden, Triage lines)
// ============================================================================

/// Whether `aiResponseState` is active (`isSecurityCaseAiResponseActive`).
pub fn is_security_case_ai_response_active(state: Option<&str>) -> bool {
    matches!(state, Some("Working" | "WaitingForPeople"))
}

/// Whether the case is taken by a person or actively worked by AI (`isSecurityCaseTaken`).
pub fn is_security_case_taken(
    assigned_to_user_id: Option<uuid::Uuid>,
    ai_took_case_at: Option<DateTime<Utc>>,
    ai_response_state: Option<&str>,
) -> bool {
    assigned_to_user_id.is_some()
        || (ai_took_case_at.is_some() && is_security_case_ai_response_active(ai_response_state))
}

/// Maximum contain entities (`RESPONSE_MAX_CONTAIN_ENTITIES`).
pub const RESPONSE_MAX_CONTAIN_ENTITIES: usize = 4;
/// Maximum tactic fix steps (`RESPONSE_MAX_FIX_STEPS`).
pub const RESPONSE_MAX_FIX_STEPS: usize = 2;
/// Maximum AI-suggested steps (`RESPONSE_MAX_AI_STEPS`).
pub const RESPONSE_MAX_AI_STEPS: usize = 5;
/// Maximum length of an AI-suggested step (`RESPONSE_AI_STEP_MAX_LENGTH`).
pub const RESPONSE_AI_STEP_MAX_LENGTH: usize = 300;
/// Maximum rule-authored response steps (`RESPONSE_MAX_RULE_STEPS`).
pub const RESPONSE_MAX_RULE_STEPS: usize = 10;

/// User containment playbook actions (`USER_CONTAINMENT_ACTIONS`).
pub const USER_CONTAINMENT_ACTIONS: &[&str] = &[
    ContainmentAction::SuspendOktaUser.as_str(),
    ContainmentAction::EndOktaSessions.as_str(),
    ContainmentAction::DisableEntraIdUser.as_str(),
    ContainmentAction::SignOutEntraIdUser.as_str(),
    ContainmentAction::SuspendGoogleWorkspaceUser.as_str(),
    ContainmentAction::SignOutGoogleWorkspaceUser.as_str(),
];

/// Host containment playbook actions (`HOST_CONTAINMENT_ACTIONS`).
pub const HOST_CONTAINMENT_ACTIONS: &[&str] = &[
    ContainmentAction::ContainCrowdStrikeHost.as_str(),
    ContainmentAction::IsolateDefenderDevice.as_str(),
];

/// Stored `SecurityPlaybookRunStatus` wire values read by [`read_playbook_runs`].
const RUN_STATUS_SUCCEEDED: &str = "Succeeded";
const RUN_STATUS_WAITING_FOR_APPROVAL: &str = "Waiting for Approval";
const RUN_STATUS_QUEUED: &str = "Queued";
const RUN_STATUS_RUNNING: &str = "Running";
const RUN_STATUS_FAILED: &str = "Failed";

/// C2 ATT&CK IDs (`C2_ATTACK_IDS`).
pub const C2_ATTACK_IDS: &[&str] = &["TA0011", "T1095", "T1105"];

/// Extracts the entity a matched detection groups on (`getDetectionEntity`).
pub fn get_detection_entity_json(
    detection: &SecurityCaseMatchedDetectionJson,
) -> Option<SecurityEntity> {
    let value = detection.group_value.trim();
    if value.is_empty() || value.contains(" / ") {
        return None;
    }
    let group_by = detection
        .rule
        .as_ref()
        .map(|r| r.group_by_field.as_str())
        .filter(|s| !s.is_empty());
    let entity_type = security_entity_type_for_field(group_by)
        .unwrap_or_else(|| infer_security_entity_type(value));
    Some(SecurityEntity::new(entity_type, value))
}

/// Picks the entity for a detection rule exception (`getDetectionExceptionEntity`).
pub fn get_detection_exception_entity(
    group_value: &str,
    entities: &[SecurityEntity],
) -> Option<SecurityEntity> {
    let skippable: Vec<&SecurityEntity> = entities
        .iter()
        .filter(|e| {
            matches!(
                e.entity_type.as_str(),
                ENTITY_USER | ENTITY_HOST | ENTITY_IP_ADDRESS
            ) && !e.value.trim().is_empty()
        })
        .collect();
    let gv = group_value.trim().to_lowercase();
    if !gv.is_empty() {
        if let Some(found) = skippable
            .iter()
            .find(|e| e.value.trim().to_lowercase() == gv)
        {
            return Some((*found).clone());
        }
    }
    skippable.first().map(|e| (*e).clone())
}

/// Addresses only claimed by events and never verified as `principalIp`
/// (`getCaseClaimedOnlyAddresses`).
pub fn get_case_claimed_only_addresses(
    matches: Option<&SecurityCaseMatchesJson>,
) -> HashSet<String> {
    let mut claimed: HashSet<String> = HashSet::new();
    let mut named: HashSet<String> = HashSet::new();
    if let Some(m) = matches {
        for detection in &m.detections {
            for event in &detection.events {
                let principal_ip = event_field(event, "principalIp");
                if let Some(p) = canonical_address(&principal_ip) {
                    named.insert(p);
                }
                if let Some(attrs) = event_attributes(event) {
                    if let Some(claim) = read_claimed_client_address(&principal_ip, attrs) {
                        if let Some(addr) = canonical_address(&claim.address) {
                            claimed.insert(addr);
                        }
                    }
                }
            }
        }
    }
    for addr in named {
        claimed.remove(&addr);
    }
    claimed
}

/// Claimed client address when no event names a verified `principalIp`
/// (`getCaseClaimedClientAddress`).
pub fn get_case_claimed_client_address(
    matches: Option<&SecurityCaseMatchesJson>,
) -> Option<String> {
    let matches = matches?;
    let mut found: Option<String> = None;
    for detection in &matches.detections {
        for event in &detection.events {
            let principal_ip = event_field(event, "principalIp");
            if !principal_ip.is_empty() {
                return None;
            }
            if let Some(attrs) = event_attributes(event) {
                if let Some(claim) = read_claimed_client_address(&principal_ip, attrs) {
                    if found
                        .as_ref()
                        .is_none_or(|f| f.is_empty() && !claim.address.is_empty())
                    {
                        found = Some(claim.address);
                    }
                }
            }
        }
    }
    found
}

/// Hidden client address when every event of the case had its principal address hidden by a scrub
/// rule (`getCaseHiddenClientAddress`).
pub fn get_case_hidden_client_address(
    matches: Option<&SecurityCaseMatchesJson>,
) -> Option<HiddenAddress> {
    let matches = matches?;
    let mut found: Option<HiddenAddress> = None;
    for detection in &matches.detections {
        for event in &detection.events {
            let principal_ip = event_field(event, "principalIp");
            let attrs = event_attributes(event)?;
            let hidden = read_hidden_address(&principal_ip, attrs, ScrubbedAddressRole::Principal)?;
            if found
                .as_ref()
                .is_none_or(|f| f.rule_name.is_empty() && !hidden.rule_name.is_empty())
            {
                found = Some(hidden);
            }
        }
    }
    found
}

/// Hidden user when every event of the case had its principal user hidden by a scrub rule
/// (`getCaseHiddenUser`).
pub fn get_case_hidden_user(matches: Option<&SecurityCaseMatchesJson>) -> Option<HiddenEventUser> {
    let matches = matches?;
    let mut found: Option<HiddenEventUser> = None;
    for detection in &matches.detections {
        for event in &detection.events {
            let user = event_field(event, "principalUser");
            if !user.is_empty() && get_scrub_placeholder_kind(&user).is_none() {
                return None;
            }
            let attrs = event_attributes(event)?;
            let hidden = read_hidden_event_user(attrs, ScrubbedUserRole::Principal)?;
            if found
                .as_ref()
                .is_none_or(|f| f.signal.is_none() && hidden.signal.is_some())
            {
                found = Some(hidden);
            }
        }
    }
    found
}

pub(super) fn get_request_traces_link(
    detection: &SecurityCaseMatchedDetectionJson,
    only_through: bool,
) -> Option<ResponseLink> {
    let mut trace_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for event in &detection.events {
        if only_through {
            let outcome = event_field(event, "requestOutcome");
            if outcome.is_empty() || outcome == SecurityEventRequestOutcome::Rejected.as_str() {
                continue;
            }
        }
        let tid = event_field(event, "traceId");
        if !tid.is_empty() && seen.insert(tid.clone()) {
            trace_ids.push(tid);
            if trace_ids.len() >= RESPONSE_LINK_MAX_TRACES {
                break;
            }
        }
    }
    if trace_ids.is_empty() {
        return None;
    }
    let start = detection
        .window_start
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc));
    let end = detection
        .window_end
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc));
    let (start_time, end_time) = match (start, end) {
        (Some(s), Some(e)) => (
            Some(s.to_rfc3339_opts(SecondsFormat::Millis, true)),
            Some(e.to_rfc3339_opts(SecondsFormat::Millis, true)),
        ),
        _ => (None, None),
    };
    Some(ResponseLink::OpenTraces {
        trace_ids,
        start_time,
        end_time,
    })
}

pub(super) fn get_detection_events_link(
    detection: &SecurityCaseMatchedDetectionJson,
) -> Option<ResponseLink> {
    let value = detection.group_value.trim();
    if value.is_empty() {
        return None;
    }
    let first = detection
        .window_start
        .as_deref()
        .or(detection.first_seen_at.as_deref())?;
    let last = detection
        .window_end
        .as_deref()
        .or(detection.last_seen_at.as_deref())?;
    let start = DateTime::parse_from_rfc3339(first)
        .ok()?
        .with_timezone(&Utc)
        - Duration::minutes(5);
    let end = DateTime::parse_from_rfc3339(last).ok()?.with_timezone(&Utc) + Duration::minutes(5);
    Some(ResponseLink::OpenEvents {
        observable: value.to_string(),
        start_time: start.to_rfc3339_opts(SecondsFormat::Millis, true),
        end_time: end.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

/// Whether `line` is one of the triage decision lines (`isSecurityCaseTriageDecisionLine`).
pub fn is_security_case_triage_decision_line(line: &str) -> bool {
    let trimmed = line.trim_start_matches(|c: char| c.is_whitespace() || c == '*');
    let lower = trimmed.to_lowercase();
    for label in ["verdict", "priority", "playbook"] {
        if let Some(rest) = lower.strip_prefix(label) {
            let after = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '*');
            if after.starts_with(':') || after.starts_with('=') {
                return true;
            }
        }
    }
    false
}

pub(super) fn is_list_marker_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed
        .strip_prefix('-')
        .or_else(|| trimmed.strip_prefix('*'))
        .or_else(|| trimmed.strip_prefix('+'))
    {
        return rest.starts_with(char::is_whitespace);
    }
    let digits_len = trimmed
        .bytes()
        .take(2)
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits_len > 0 {
        let after = &trimmed[digits_len..];
        if let Some(rest) = after.strip_prefix('.').or_else(|| after.strip_prefix(')')) {
            return rest.starts_with(char::is_whitespace);
        }
    }
    false
}

pub(super) fn strip_list_marker(line: &str) -> &str {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed
        .strip_prefix('-')
        .or_else(|| trimmed.strip_prefix('*'))
        .or_else(|| trimmed.strip_prefix('+'))
    {
        if rest.starts_with(char::is_whitespace) {
            return rest.trim_start();
        }
    }
    let digits_len = trimmed
        .bytes()
        .take(2)
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits_len > 0 {
        let after = &trimmed[digits_len..];
        if let Some(rest) = after.strip_prefix('.').or_else(|| after.strip_prefix(')')) {
            if rest.starts_with(char::is_whitespace) {
                return rest.trim_start();
            }
        }
    }
    line
}

pub(super) fn strip_citations(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(rel_close) = text[i + 1..].find(']') {
                let inner = &text[i + 1..i + 1 + rel_close];
                let is_citation = !inner.is_empty()
                    && inner.split(',').all(|part| {
                        let p = part.trim();
                        p.starts_with('C')
                            && p.len() >= 2
                            && p.len() <= 4
                            && p[1..].bytes().all(|b| b.is_ascii_digit())
                    });
                if is_citation {
                    i += rel_close + 2;
                    continue;
                }
            }
        }
        if let Some(ch) = text[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub(super) fn strip_markdown_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open_br) = rest.find('[') {
        out.push_str(&rest[..open_br]);
        let after_br = &rest[open_br + 1..];
        if let Some(close_br) = after_br.find(']') {
            let label = &after_br[..close_br];
            let after_close = &after_br[close_br + 1..];
            if let Some(after_paren) = after_close.strip_prefix('(') {
                if let Some(close_paren) = after_paren.find(')') {
                    out.push_str(label);
                    rest = &after_paren[close_paren + 1..];
                    continue;
                }
            }
        }
        out.push('[');
        rest = after_br;
    }
    out.push_str(rest);
    out
}

/// Strips markdown list markers, citations, links, and emphasis (`toPlainStepText`).
pub fn to_plain_step_text(line: &str) -> String {
    let without_marker = strip_list_marker(line);
    let without_citations = strip_citations(without_marker);
    let without_links = strip_markdown_links(&without_citations);
    let without_emphasis = without_links
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let collapsed = without_emphasis
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // Remove space before punctuation left behind by stripped citations.
    let mut cleaned = String::with_capacity(collapsed.len());
    let chars: Vec<char> = collapsed.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        if ch == ' '
            && chars
                .get(idx + 1)
                .is_some_and(|next| matches!(next, '.' | ',' | ';' | ':' | '!' | '?'))
        {
            continue;
        }
        cleaned.push(ch);
    }
    let trimmed = cleaned.trim();
    if trimmed.chars().count() > RESPONSE_AI_STEP_MAX_LENGTH {
        let cut: String = trimmed
            .chars()
            .take(RESPONSE_AI_STEP_MAX_LENGTH - 1)
            .collect();
        format!("{cut}…")
    } else {
        trimmed.to_string()
    }
}

pub(super) fn match_next_steps_heading(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped_hashes = trimmed.trim_start_matches('#').trim_start();
    let is_hash_heading = stripped_hashes.len() < trimmed.len();
    let lower = stripped_hashes.to_lowercase();
    let labels = ["suggested next steps", "next steps"];
    for label in labels {
        if is_hash_heading {
            if let Some(rest) = lower.strip_prefix(label) {
                let after = stripped_hashes[label.len()..].trim();
                if rest.is_empty()
                    || rest.starts_with(':')
                    || rest.starts_with('—')
                    || rest.starts_with('-')
                {
                    let body = after
                        .trim_start_matches([':', '—', '–', '-'])
                        .trim()
                        .to_string();
                    return Some(body);
                }
            }
        }
        if let Some(after_open) = stripped_hashes.strip_prefix("**") {
            let after_open_lower = after_open.to_lowercase();
            if after_open_lower.starts_with(label) {
                let tail = &after_open[label.len()..];
                let after_close = tail.trim_start_matches([':', '—', '–', '-', ' ']);
                if let Some(rest) = after_close.strip_prefix("**") {
                    let body = rest
                        .trim_start_matches([':', '—', '–', '-', ' '])
                        .trim()
                        .to_string();
                    return Some(body);
                }
            }
        }
    }
    None
}

pub(super) fn is_other_report_section_heading(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.starts_with("---") || trimmed.starts_with("###") || trimmed.starts_with("##") {
        return true;
    }
    if let Some(after) = trimmed.strip_prefix("**") {
        let lower = after.to_lowercase();
        for heading in [
            "summary",
            "impact",
            "most likely root cause",
            "root cause",
            "evidence checked",
            "evidence",
            "ruled out",
        ] {
            if lower.starts_with(heading) {
                return true;
            }
        }
    }
    false
}

/// Extracts the "Suggested next steps" section from an investigation/triage report.
pub fn extract_report_next_steps(report: &str) -> Option<String> {
    let normalised = report.replace("\r\n", "\n");
    let mut collecting = false;
    let mut in_fence = false;
    let mut collected: Vec<String> = Vec::new();
    for line in normalised.split('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            if collecting && in_fence {
                break;
            }
            continue;
        }
        if in_fence {
            continue;
        }
        if !collecting {
            if let Some(inline_body) = match_next_steps_heading(line) {
                collecting = true;
                if !inline_body.is_empty() {
                    collected.push(inline_body);
                }
            }
        } else if is_other_report_section_heading(line) {
            break;
        } else {
            collected.push(line.to_string());
        }
    }
    let joined = collected.join("\n").trim().to_string();
    (!joined.is_empty()).then_some(joined)
}

/// Extracts AI-suggested steps from a triage report (`readAiSuggestedSteps`).
pub fn read_ai_suggested_steps(report: Option<&str>) -> Vec<String> {
    let Some(report) = report.filter(|r| !r.trim().is_empty()) else {
        return Vec::new();
    };
    let Some(next_steps) = extract_report_next_steps(report) else {
        return Vec::new();
    };
    let lines: Vec<&str> = next_steps.split('\n').collect();
    let is_list = lines.iter().any(|l| is_list_marker_line(l));
    let mut items: Vec<String> = Vec::new();
    if is_list {
        for line in lines {
            if is_list_marker_line(line) {
                items.push(line.to_string());
            } else if !line.trim().is_empty() {
                if let Some(last) = items.last_mut() {
                    last.push(' ');
                    last.push_str(line.trim());
                }
            }
        }
    } else {
        items.push(next_steps);
    }

    let mut steps: Vec<String> = Vec::new();
    for item in items {
        let text = to_plain_step_text(&item);
        if is_security_case_triage_decision_line(&text) {
            continue;
        }
        if !text.is_empty() && !steps.iter().any(|s| s.eq_ignore_ascii_case(&text)) {
            steps.push(text);
        }
        if steps.len() >= RESPONSE_MAX_AI_STEPS {
            break;
        }
    }
    steps
}

// ============================================================================
// 6. Plan builder (`ResponsePlanBuilder.ts`)
// ============================================================================

/// Rule-authored steps across the case's detections, opening first (`getRuleResponseSteps`).
pub fn get_rule_response_steps(
    matches: Option<&SecurityCaseMatchesJson>,
) -> Vec<DetectionRuleResponseStepJson> {
    let Some(matches) = matches else {
        return Vec::new();
    };
    let opening = get_opening_matched_detection_json(matches);
    let mut ordered: Vec<&SecurityCaseMatchedDetectionJson> = Vec::new();
    if let Some(op) = opening {
        ordered.push(op);
    }
    for d in &matches.detections {
        if opening.is_none_or(|op| op.id != d.id) {
            ordered.push(d);
        }
    }
    let mut steps = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for detection in ordered {
        if let Some(rule) = &detection.rule {
            for step in &rule.response_steps {
                if seen.contains(&step.id) || steps.len() >= RESPONSE_MAX_RULE_STEPS {
                    continue;
                }
                seen.insert(step.id.clone());
                steps.push(step.clone());
            }
        }
    }
    steps
}

/// CrowdSec own-address ban step descriptor (`CrowdSecOwnAddressBanStep`).
#[derive(Debug, Clone)]
pub struct CrowdSecOwnAddressBanStep {
    /// Address or range.
    pub value: String,
    /// Connection UUID.
    pub connection_id: String,
}

/// CrowdSec own-address bans in the case (`getCrowdSecOwnAddressBans`).
pub fn get_crowdsec_own_address_bans(
    matches: Option<&SecurityCaseMatchesJson>,
) -> Vec<CrowdSecOwnAddressBanStep> {
    let Some(matches) = matches else {
        return Vec::new();
    };
    let opening = get_opening_matched_detection_json(matches);
    let mut ordered: Vec<&SecurityCaseMatchedDetectionJson> = Vec::new();
    if let Some(op) = opening {
        ordered.push(op);
    }
    for d in &matches.detections {
        if opening.is_none_or(|op| op.id != d.id) {
            ordered.push(d);
        }
    }
    let mut bans = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for detection in ordered {
        let value = detection.group_value.trim();
        if detection.source != SOURCE_CONNECTED_PRODUCT
            || detection.rule_name != CROWDSEC_OWN_ADDRESS_RULE_NAME
            || value.is_empty()
            || !seen.insert(value.to_lowercase())
        {
            continue;
        }
        bans.push(CrowdSecOwnAddressBanStep {
            value: value.to_string(),
            connection_id: detection.security_event_connection_id.trim().to_string(),
        });
    }
    bans
}

/// Containable entities for the plan (`getContainEntities`).
pub fn get_contain_entities(
    opening: Option<&SecurityCaseMatchedDetectionJson>,
    entities: &[SecurityEntity],
) -> Vec<SecurityEntity> {
    let first = opening.and_then(get_detection_entity_json);
    let mut picked = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entity in first.iter().chain(entities.iter()) {
        let value = entity.value.trim();
        let key = value.to_lowercase();
        let is_containable = matches!(
            entity.entity_type.as_str(),
            ENTITY_IP_ADDRESS | ENTITY_USER | ENTITY_HOST | ENTITY_DOMAIN | ENTITY_FILE_HASH
        );
        let candidate = SecurityEntity::new(&entity.entity_type, value);
        if value.is_empty()
            || seen.contains(&key)
            || !is_containable
            || !can_act_on_security_entity(&candidate)
            || (entity.entity_type == ENTITY_IP_ADDRESS
                && get_security_address_scope(value) == Some(SecurityAddressScope::Local))
        {
            continue;
        }
        seen.insert(key);
        picked.push(candidate);
        if picked.len() >= RESPONSE_MAX_CONTAIN_ENTITIES {
            break;
        }
    }
    picked
}

/// First playbook doing one of `actions`, preferring `preferred_id` (`findPlaybookDoing`).
pub fn find_playbook_doing<'a>(
    playbooks: &'a [ResponsePlaybook],
    actions: &[&str],
    preferred_id: Option<&str>,
) -> Option<&'a ResponsePlaybook> {
    let doing: Vec<&ResponsePlaybook> = playbooks
        .iter()
        .filter(|p| p.actions.iter().any(|a| actions.contains(&a.as_str())))
        .collect();
    if let Some(pref) = preferred_id {
        if let Some(found) = doing.iter().find(|p| p.id == pref) {
            return Some(*found);
        }
    }
    doing.first().copied()
}

/// Most frequently requested route across `events` (`getRequestedRoute`).
pub fn get_requested_route(events: &[serde_json::Value]) -> String {
    let mut order: Vec<String> = Vec::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for event in events {
        let path = get_event_request_path(event);
        if !path.is_empty() {
            if !counts.contains_key(&path) {
                order.push(path.clone());
            }
            *counts.entry(path).or_insert(0) += 1;
        }
    }
    let mut best = String::new();
    let mut best_count = 0usize;
    for path in order {
        let count = counts.get(&path).copied().unwrap_or(0);
        if count > best_count {
            best = path;
            best_count = count;
        }
    }
    if best.chars().count() > ROUTE_MAX_LENGTH {
        let cut: String = best.chars().take(ROUTE_MAX_LENGTH - 1).collect();
        format!("{cut}…")
    } else {
        best
    }
}

pub(super) fn holds_attack_id(case_ids: &[String], wanted_ids: &[&str]) -> bool {
    case_ids.iter().any(|case_id| {
        let id = case_id.trim().to_uppercase();
        wanted_ids
            .iter()
            .any(|wanted| id == *wanted || id.starts_with(&format!("{wanted}.")))
    })
}

pub(super) fn first_actionable_user(entities: &[SecurityEntity]) -> String {
    entities
        .iter()
        .find(|e| e.entity_type == ENTITY_USER && can_act_on_security_entity(e))
        .map(|e| e.value.clone())
        .unwrap_or_default()
}

pub(super) struct StepToAdd {
    pub(super) key: String,
    pub(super) phase: ResponsePhase,
    pub(super) text: ResponseText,
    pub(super) ai_text: Option<String>,
    pub(super) rule_text: Option<String>,
    pub(super) detail: Option<ResponseText>,
    pub(super) is_detail_warning: bool,
    pub(super) quotes: Vec<String>,
    pub(super) is_outside_oneuptime: bool,
    pub(super) copy_value: Option<String>,
    pub(super) action: Option<ResponseAction>,
    pub(super) unvouched_forwarding: Option<ResponseUnvouchedForwarding>,
    pub(super) is_done_by_case: bool,
    pub(super) is_only_done_by_case: bool,
}

impl StepToAdd {
    pub(super) fn new(key: String, phase: ResponsePhase, text: ResponseText) -> Self {
        Self {
            key,
            phase,
            text,
            ai_text: None,
            rule_text: None,
            detail: None,
            is_detail_warning: false,
            quotes: Vec::new(),
            is_outside_oneuptime: false,
            copy_value: None,
            action: None,
            unvouched_forwarding: None,
            is_done_by_case: false,
            is_only_done_by_case: false,
        }
    }
}

/// Containment steps (excluding Mark Contained and Declare Incident; `getContainmentSteps`).
pub fn get_containment_steps(steps: &[ResponseStep]) -> Vec<&ResponseStep> {
    let mark_key = get_response_step_key(RESPONSE_STEP_KINDS.mark_contained, None);
    let incident_key = get_response_step_key(RESPONSE_STEP_KINDS.incident, None);
    steps
        .iter()
        .filter(|s| s.phase == ResponsePhase::Contain && s.key != mark_key && s.key != incident_key)
        .collect()
}

/// What a step is about (address, user, host, domain, hash; `getStepValue`).
pub fn get_step_value(step: &ResponseStep) -> String {
    step.text
        .values
        .get("value")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            step.copy_value
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("")
        .to_string()
}

/// Summarizes playbook runs (newest first) into succeeded IDs and latest active/failed states
/// (`readPlaybookRuns`).
pub fn read_playbook_runs(
    runs: &[(String, String)],
) -> (Vec<String>, HashMap<String, ResponsePlaybookRunState>) {
    let mut ran: Vec<String> = Vec::new();
    let mut ran_set: HashSet<String> = HashSet::new();
    let mut latest: HashMap<String, String> = HashMap::new();
    for (playbook_id, status) in runs {
        if playbook_id.is_empty() {
            continue;
        }
        if status == RUN_STATUS_SUCCEEDED && ran_set.insert(playbook_id.clone()) {
            ran.push(playbook_id.clone());
        }
        latest
            .entry(playbook_id.clone())
            .or_insert_with(|| status.clone());
    }
    let mut states = HashMap::new();
    for (playbook_id, status) in latest {
        if ran_set.contains(&playbook_id) {
            continue;
        }
        match status.as_str() {
            RUN_STATUS_WAITING_FOR_APPROVAL => {
                states.insert(playbook_id, ResponsePlaybookRunState::Waiting);
            }
            RUN_STATUS_QUEUED | RUN_STATUS_RUNNING => {
                states.insert(playbook_id, ResponsePlaybookRunState::Running);
            }
            RUN_STATUS_FAILED => {
                states.insert(playbook_id, ResponsePlaybookRunState::Failed);
            }
            _ => {}
        }
    }
    (ran, states)
}

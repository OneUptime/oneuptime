//! Pure entity risk scoring and 7-day rolling decay model (`#14474` Finding 7),
//! matching legacy `SecurityEntityRisk.ts` and `SecurityEntityRiskScore.ts`.
//!
//! Each finding source (`rule:<id>`, `intel:<feedId>`, `connection:<id>:<rule>`,
//! `data-security:<check>`) contributes at most once within the 7-day rolling window
//! at its maximum points. When a source's `lastSeenAt` falls outside the 7-day
//! window, [`prune_risk_contributions`] drops only that source and
//! [`compute_entity_risk`] recomputes the entity's remaining score, contributor
//! count, and next `expires_at_ms` without zeroing still-active contributors.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Rolling window for entity risk scoring in days (`ENTITY_RISK_WINDOW_IN_DAYS`).
pub const ENTITY_RISK_WINDOW_DAYS: i64 = 7;

/// Rolling window for entity risk scoring in milliseconds.
pub const ENTITY_RISK_WINDOW_MS: i64 = ENTITY_RISK_WINDOW_DAYS * 24 * 60 * 60 * 1000;

/// Retention period for quiet entities before pruning (`ENTITY_RISK_HISTORY_IN_DAYS`).
pub const ENTITY_RISK_HISTORY_DAYS: i64 = 30;

/// Maximum distinct sources kept per entity row (`ENTITY_RISK_CONTRIBUTION_LIMIT`).
pub const ENTITY_RISK_CONTRIBUTION_LIMIT: usize = 50;

/// Default project risk threshold that opens a case (`DEFAULT_ENTITY_RISK_CASE_THRESHOLD`).
pub const DEFAULT_ENTITY_RISK_CASE_THRESHOLD: i64 = 100;

/// Longest entity value kept verbatim in `entityKey` before SHA-256 hashing.
pub const ENTITY_RISK_KEY_VALUE_LIMIT: usize = 200;

const MITRE_ID_LIMIT: usize = 25;
const SOURCE_NAME_LIMIT: usize = 200;
const FIRING_KEYS_LIMIT: usize = 50;

/// One source's contribution to an entity's risk score, serialized inside
/// `"SecurityEntityRisk"."contributions"` JSONB.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityRiskContribution {
    /// Stable source key (`rule:<id>`, `intel:<feed>`, `connection:<id>:<rule>`, `data-security:<check>`).
    pub source_key: String,
    /// Detection source label (`Detection Rule`, `Threat Intel`, `Connected Product`, `Data Security`).
    pub source: String,
    /// Human-readable rule/feed/product name.
    pub source_name: String,
    /// Highest OCSF severity seen in the rolling window.
    pub severity: String,
    /// Maximum risk points contributed in the rolling window (`0..=100`).
    pub points: i64,
    /// Number of times this source fired on the entity in the rolling window.
    pub hits: u64,
    /// RFC3339 UTC timestamp when this source started counting.
    pub first_seen_at: String,
    /// RFC3339 UTC timestamp of the most recent firing.
    pub last_seen_at: String,
    /// Distinct MITRE ATT&CK tactic IDs observed.
    #[serde(default)]
    pub mitre_tactics: Vec<String>,
    /// Distinct MITRE ATT&CK technique IDs observed.
    #[serde(default)]
    pub mitre_techniques: Vec<String>,
    /// Optional detection rule UUID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detection_rule_id: Option<String>,
    /// Optional threat intel feed UUID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threat_intel_feed_id: Option<String>,
    /// Optional security event connection UUID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_event_connection_id: Option<String>,
    /// Deduplication keys for scheduled rule firings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firing_keys: Option<Vec<String>>,
}

/// One new finding observation to merge into an entity's risk contributions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityRiskObservation {
    /// Stable source key.
    pub source_key: String,
    /// Detection source label.
    pub source: String,
    /// Rule/feed/product display name.
    pub source_name: String,
    /// OCSF severity name.
    pub severity: String,
    /// Points to contribute (clamped to `0..=100`).
    pub points: i64,
    /// Observation timestamp in Unix epoch milliseconds.
    pub seen_at_ms: i64,
    /// MITRE ATT&CK tactics.
    pub mitre_tactics: Vec<String>,
    /// MITRE ATT&CK techniques.
    pub mitre_techniques: Vec<String>,
    /// Optional detection rule UUID.
    pub detection_rule_id: Option<String>,
    /// Optional threat intel feed UUID.
    pub threat_intel_feed_id: Option<String>,
    /// Optional security event connection UUID.
    pub security_event_connection_id: Option<String>,
    /// Optional idempotency firing key.
    pub firing_key: Option<String>,
}

/// Recomputed entity risk summary at `now_ms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityRiskSummary {
    /// Unweighted sum of active contributor points.
    pub base_score: i64,
    /// Criticality-weighted, rounded risk score.
    pub score: i64,
    /// Pruned, active contributors ordered by points desc, recency desc.
    pub contributors: Vec<EntityRiskContribution>,
    /// Distinct MITRE tactics across active contributors.
    pub mitre_tactics: Vec<String>,
    /// Distinct MITRE techniques across active contributors.
    pub mitre_techniques: Vec<String>,
    /// Earliest `firstSeenAt` among active contributors (epoch ms).
    pub first_risk_at_ms: Option<i64>,
    /// Latest `lastSeenAt` among active contributors (epoch ms).
    pub last_risk_at_ms: Option<i64>,
    /// Earliest instant (`min(lastSeenAt) + 7 days`) when the next active
    /// contributor will expire and the score will drop again.
    pub expires_at_ms: Option<i64>,
}

/// Normalizes an entity value into the canonical `entityKey`.
pub fn entity_risk_key(value: &str) -> String {
    let folded = value.trim().to_ascii_lowercase();
    if folded.len() > ENTITY_RISK_KEY_VALUE_LIMIT {
        let digest = Sha256::digest(folded.as_bytes());
        format!("sha256:{}", hex::encode(digest))
    } else {
        folded
    }
}

/// Returns the default risk points for an OCSF severity name (`ENTITY_RISK_POINTS_BY_SEVERITY`).
pub fn risk_points_for_severity(severity: &str) -> i64 {
    match severity.trim().to_ascii_lowercase().as_str() {
        "informational" | "info" => 0,
        "low" => 10,
        "medium" | "unknown" | "other" => 25,
        "high" => 50,
        "critical" => 75,
        "fatal" => 100,
        _ => 25,
    }
}

/// Returns the criticality weight multiplier (`SECURITY_ENTITY_CRITICALITY_WEIGHTS`).
pub fn criticality_weight(criticality: Option<&str>) -> f64 {
    match criticality
        .map(|c| c.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("low") => 0.5,
        Some("high") => 1.5,
        Some("extreme") => 2.0,
        _ => 1.0,
    }
}

/// Computes the weighted, rounded score (`weightRiskScore`).
pub fn weight_risk_score(base_score: i64, criticality: Option<&str>) -> i64 {
    ((base_score as f64) * criticality_weight(criticality)).round() as i64
}

fn severity_rank(severity: &str) -> u8 {
    match severity.trim().to_ascii_lowercase().as_str() {
        "informational" | "info" => 1,
        "low" => 2,
        "medium" => 3,
        "high" => 4,
        "critical" => 5,
        "fatal" => 6,
        _ => 0,
    }
}

fn worse_severity(a: &str, b: &str) -> String {
    if severity_rank(b) > severity_rank(a) {
        b.to_string()
    } else {
        a.to_string()
    }
}

fn clamp_source_name(name: &str) -> String {
    let trimmed = name.trim();
    let count = trimmed.chars().count();
    if count > SOURCE_NAME_LIMIT {
        let mut out: String = trimmed.chars().take(SOURCE_NAME_LIMIT - 1).collect();
        out.push('…');
        out
    } else {
        trimmed.to_string()
    }
}

fn union_ids(a: &[String], b: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in a.iter().chain(b.iter()) {
        let trimmed = item.trim();
        if trimmed.is_empty() || out.iter().any(|existing| existing == trimmed) {
            continue;
        }
        out.push(trimmed.to_string());
        if out.len() >= MITRE_ID_LIMIT {
            break;
        }
    }
    out
}

/// Parses a JSONB value from `"SecurityEntityRisk"."contributions"` into typed
/// contributions, skipping malformed entries rather than failing the refresh.
pub fn parse_risk_contributions(raw: &Value) -> Vec<EntityRiskContribution> {
    let Some(items) = raw.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(source_key) = obj
            .get("sourceKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(last_seen_raw) = obj.get("lastSeenAt").and_then(Value::as_str) else {
            continue;
        };
        let Some(last_seen_ms) = parse_iso8601_ms(last_seen_raw) else {
            continue;
        };
        let first_seen_ms = obj
            .get("firstSeenAt")
            .and_then(Value::as_str)
            .and_then(parse_iso8601_ms)
            .unwrap_or(last_seen_ms);
        let source = obj
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("Detection Rule")
            .to_string();
        let source_name = obj
            .get("sourceName")
            .and_then(Value::as_str)
            .map(clamp_source_name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| source_key.to_string());
        let severity = obj
            .get("severity")
            .and_then(Value::as_str)
            .unwrap_or("Medium")
            .to_string();
        let points = obj
            .get("points")
            .and_then(Value::as_i64)
            .or_else(|| {
                obj.get("points")
                    .and_then(Value::as_f64)
                    .map(|f| f.round() as i64)
            })
            .unwrap_or_else(|| risk_points_for_severity(&severity))
            .clamp(0, 100);
        let hits = obj.get("hits").and_then(Value::as_u64).unwrap_or(1).max(1);
        let read_str_list = |key: &str| -> Vec<String> {
            obj.get(key)
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .take(MITRE_ID_LIMIT)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };
        let firing_keys = obj.get("firingKeys").and_then(Value::as_array).map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(FIRING_KEYS_LIMIT)
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        });
        out.push(EntityRiskContribution {
            source_key: source_key.to_string(),
            source,
            source_name,
            severity,
            points,
            hits,
            first_seen_at: format_iso8601_ms(first_seen_ms),
            last_seen_at: format_iso8601_ms(last_seen_ms),
            mitre_tactics: read_str_list("mitreTactics"),
            mitre_techniques: read_str_list("mitreTechniques"),
            detection_rule_id: obj
                .get("detectionRuleId")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            threat_intel_feed_id: obj
                .get("threatIntelFeedId")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            security_event_connection_id: obj
                .get("securityEventConnectionId")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            firing_keys,
        });
    }
    out
}

/// Returns `true` if `contribution.last_seen_at` lies within the 7-day rolling
/// window ending at `now_ms`.
pub fn is_contribution_in_window(contribution: &EntityRiskContribution, now_ms: i64) -> bool {
    parse_iso8601_ms(&contribution.last_seen_at)
        .is_some_and(|last_ms| last_ms >= now_ms - ENTITY_RISK_WINDOW_MS)
}

/// Keeps only contributions still inside the 7-day window, sorted by points desc
/// then recency desc, capped at [`ENTITY_RISK_CONTRIBUTION_LIMIT`].
pub fn prune_risk_contributions(
    contributions: &[EntityRiskContribution],
    now_ms: i64,
) -> Vec<EntityRiskContribution> {
    let mut kept: Vec<EntityRiskContribution> = contributions
        .iter()
        .filter(|c| is_contribution_in_window(c, now_ms))
        .cloned()
        .collect();
    kept.sort_by(|a, b| {
        b.points.cmp(&a.points).then_with(|| {
            let b_ms = parse_iso8601_ms(&b.last_seen_at).unwrap_or(0);
            let a_ms = parse_iso8601_ms(&a.last_seen_at).unwrap_or(0);
            b_ms.cmp(&a_ms)
        })
    });
    kept.truncate(ENTITY_RISK_CONTRIBUTION_LIMIT);
    kept
}

/// Adds or merges `observation` into `contributions` and prunes expired sources.
pub fn add_risk_observation(
    contributions: &[EntityRiskContribution],
    observation: &EntityRiskObservation,
    now_ms: i64,
) -> Vec<EntityRiskContribution> {
    let existing = contributions
        .iter()
        .find(|c| c.source_key == observation.source_key);

    if let (Some(prev), Some(firing_key)) = (existing, observation.firing_key.as_deref()) {
        if is_contribution_in_window(prev, now_ms)
            && prev
                .firing_keys
                .as_ref()
                .is_some_and(|keys| keys.iter().any(|k| k == firing_key))
        {
            return contributions.to_vec();
        }
    }

    let seen_iso = format_iso8601_ms(observation.seen_at_ms);
    let points = observation.points.clamp(0, 100);
    let mut others: Vec<EntityRiskContribution> = contributions
        .iter()
        .filter(|c| c.source_key != observation.source_key)
        .cloned()
        .collect();

    let mut next = if let Some(prev) = existing.filter(|p| is_contribution_in_window(p, now_ms)) {
        let prev_last = parse_iso8601_ms(&prev.last_seen_at).unwrap_or(0);
        let is_later = observation.seen_at_ms >= prev_last;
        let next_name = if is_later {
            let clamped = clamp_source_name(&observation.source_name);
            if clamped.is_empty() {
                prev.source_name.clone()
            } else {
                clamped
            }
        } else {
            prev.source_name.clone()
        };
        EntityRiskContribution {
            source_key: prev.source_key.clone(),
            source: prev.source.clone(),
            source_name: next_name,
            severity: worse_severity(&prev.severity, &observation.severity),
            points: prev.points.max(points),
            hits: prev.hits.saturating_add(1),
            first_seen_at: prev.first_seen_at.clone(),
            last_seen_at: if is_later {
                seen_iso
            } else {
                prev.last_seen_at.clone()
            },
            mitre_tactics: union_ids(&prev.mitre_tactics, &observation.mitre_tactics),
            mitre_techniques: union_ids(&prev.mitre_techniques, &observation.mitre_techniques),
            detection_rule_id: observation
                .detection_rule_id
                .clone()
                .or_else(|| prev.detection_rule_id.clone()),
            threat_intel_feed_id: observation
                .threat_intel_feed_id
                .clone()
                .or_else(|| prev.threat_intel_feed_id.clone()),
            security_event_connection_id: observation
                .security_event_connection_id
                .clone()
                .or_else(|| prev.security_event_connection_id.clone()),
            firing_keys: prev.firing_keys.clone(),
        }
    } else {
        EntityRiskContribution {
            source_key: observation.source_key.clone(),
            source: observation.source.clone(),
            source_name: clamp_source_name(&observation.source_name),
            severity: observation.severity.clone(),
            points,
            hits: 1,
            first_seen_at: seen_iso.clone(),
            last_seen_at: seen_iso,
            mitre_tactics: observation
                .mitre_tactics
                .iter()
                .take(MITRE_ID_LIMIT)
                .cloned()
                .collect(),
            mitre_techniques: observation
                .mitre_techniques
                .iter()
                .take(MITRE_ID_LIMIT)
                .cloned()
                .collect(),
            detection_rule_id: observation.detection_rule_id.clone(),
            threat_intel_feed_id: observation.threat_intel_feed_id.clone(),
            security_event_connection_id: observation.security_event_connection_id.clone(),
            firing_keys: None,
        }
    };

    if let Some(fk) = observation.firing_key.as_deref() {
        let mut keys = next.firing_keys.take().unwrap_or_default();
        if !keys.iter().any(|k| k == fk) {
            keys.push(fk.to_string());
            if keys.len() > FIRING_KEYS_LIMIT {
                let drop_count = keys.len() - FIRING_KEYS_LIMIT;
                keys.drain(0..drop_count);
            }
        }
        next.firing_keys = Some(keys);
    }

    others.push(next);
    prune_risk_contributions(&others, now_ms)
}

/// Recomputes an entity's risk score, active contributors, MITRE coverage, and
/// next expiration timestamp (`min(lastSeenAt) + 7 days`) at `now_ms`.
pub fn compute_entity_risk(
    contributions: &[EntityRiskContribution],
    criticality: Option<&str>,
    now_ms: i64,
) -> EntityRiskSummary {
    let contributors = prune_risk_contributions(contributions, now_ms);
    let mut base_score: i64 = 0;
    let mut first_risk_at_ms: Option<i64> = None;
    let mut last_risk_at_ms: Option<i64> = None;
    let mut expires_at_ms: Option<i64> = None;
    let mut mitre_tactics: Vec<String> = Vec::new();
    let mut mitre_techniques: Vec<String> = Vec::new();

    for c in &contributors {
        base_score = base_score.saturating_add(c.points);
        if let Some(first) = parse_iso8601_ms(&c.first_seen_at) {
            first_risk_at_ms = Some(match first_risk_at_ms {
                Some(cur) => cur.min(first),
                None => first,
            });
        }
        if let Some(last) = parse_iso8601_ms(&c.last_seen_at) {
            last_risk_at_ms = Some(match last_risk_at_ms {
                Some(cur) => cur.max(last),
                None => last,
            });
            let exp = last.saturating_add(ENTITY_RISK_WINDOW_MS);
            expires_at_ms = Some(match expires_at_ms {
                Some(cur) => cur.min(exp),
                None => exp,
            });
        }
        mitre_tactics = union_ids(&mitre_tactics, &c.mitre_tactics);
        mitre_techniques = union_ids(&mitre_techniques, &c.mitre_techniques);
    }

    EntityRiskSummary {
        base_score,
        score: weight_risk_score(base_score, criticality),
        contributors,
        mitre_tactics,
        mitre_techniques,
        first_risk_at_ms,
        last_risk_at_ms,
        expires_at_ms,
    }
}

/// Parses an ISO-8601 / RFC-3339 timestamp string into Unix epoch milliseconds.
pub fn parse_iso8601_ms(input: &str) -> Option<i64> {
    let s = input.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let minute: u32 = s.get(14..16)?.parse().ok()?;
    let second: u32 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = s.get(19..)?;
    let mut millis: i64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits: String = after_dot.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty() {
            let mut padded = digits.chars().take(3).collect::<String>();
            while padded.len() < 3 {
                padded.push('0');
            }
            millis = padded.parse().ok()?;
            rest = &after_dot[digits.len()..];
        }
    }

    let tz_offset_secs: i64 = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else if rest.starts_with('+') || rest.starts_with('-') {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let tz = &rest[1..];
        let (tz_h, tz_m) = if let Some((h, m)) = tz.split_once(':') {
            (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?)
        } else if tz.len() == 4 {
            let (hours, minutes) = tz.split_at_checked(2)?;
            (hours.parse::<i64>().ok()?, minutes.parse::<i64>().ok()?)
        } else {
            return None;
        };
        sign * (tz_h * 3600 + tz_m * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
        - tz_offset_secs;
    Some(secs * 1000 + millis)
}

/// Formats Unix epoch milliseconds into canonical UTC RFC3339 (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
pub fn format_iso8601_ms(epoch_ms: i64) -> String {
    let secs = epoch_ms.div_euclid(1000);
    let millis = epoch_ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m_u64 = u64::from(m);
    let d_u64 = u64::from(d);
    let doy = (153 * (if m_u64 > 2 { m_u64 - 3 } else { m_u64 + 9 }) + 2) / 5 + d_u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decay_drops_expired_contributor_and_keeps_active_ones_with_next_expiry() {
        let now_ms = parse_iso8601_ms("2026-06-10T12:00:00.000Z").unwrap_or(0);
        let old_ms = now_ms - (8 * 24 * 60 * 60 * 1000); // 8 days ago -> expired
        let recent_ms = now_ms - (2 * 24 * 60 * 60 * 1000); // 2 days ago -> active

        let contributions = vec![
            EntityRiskContribution {
                source_key: "rule:old".to_string(),
                source: "Detection Rule".to_string(),
                source_name: "Old Rule".to_string(),
                severity: "High".to_string(),
                points: 50,
                hits: 1,
                first_seen_at: format_iso8601_ms(old_ms),
                last_seen_at: format_iso8601_ms(old_ms),
                mitre_tactics: vec!["TA0001".to_string()],
                mitre_techniques: vec![],
                detection_rule_id: None,
                threat_intel_feed_id: None,
                security_event_connection_id: None,
                firing_keys: None,
            },
            EntityRiskContribution {
                source_key: "rule:recent".to_string(),
                source: "Detection Rule".to_string(),
                source_name: "Recent Rule".to_string(),
                severity: "High".to_string(),
                points: 50,
                hits: 2,
                first_seen_at: format_iso8601_ms(recent_ms),
                last_seen_at: format_iso8601_ms(recent_ms),
                mitre_tactics: vec!["TA0006".to_string()],
                mitre_techniques: vec!["T1110".to_string()],
                detection_rule_id: None,
                threat_intel_feed_id: None,
                security_event_connection_id: None,
                firing_keys: None,
            },
        ];

        let summary = compute_entity_risk(&contributions, Some("High"), now_ms);
        assert_eq!(summary.contributors.len(), 1);
        assert_eq!(summary.contributors[0].source_key, "rule:recent");
        assert_eq!(summary.base_score, 50);
        // High criticality = 1.5x -> 75
        assert_eq!(summary.score, 75);
        assert_eq!(
            summary.expires_at_ms,
            Some(recent_ms + ENTITY_RISK_WINDOW_MS)
        );
    }

    #[test]
    fn adding_same_firing_key_is_idempotent() {
        let now_ms = parse_iso8601_ms("2026-06-10T12:00:00.000Z").unwrap_or(0);
        let obs = EntityRiskObservation {
            source_key: "rule:1".to_string(),
            source: "Detection Rule".to_string(),
            source_name: "Brute Force".to_string(),
            severity: "High".to_string(),
            points: 50,
            seen_at_ms: now_ms,
            mitre_tactics: vec!["TA0006".to_string()],
            mitre_techniques: vec!["T1110".to_string()],
            detection_rule_id: Some("rule-1".to_string()),
            threat_intel_feed_id: None,
            security_event_connection_id: None,
            firing_key: Some("firing-abc".to_string()),
        };
        let first = add_risk_observation(&[], &obs, now_ms);
        let second = add_risk_observation(&first, &obs, now_ms);
        assert_eq!(first.len(), 1);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].hits, 1);
    }

    #[test]
    fn a_time_with_other_letters_in_it_is_no_time() {
        for text in [
            "2026-06-10T12:00:00+1é2",
            "2026-06-10T12:00:00+é12",
            "2026-06-10T1é:00:00Z",
            "２０２６-06-10T12:00:00Z",
            "2026-06-10T12:00:0é",
        ] {
            assert_eq!(parse_iso8601_ms(text), None, "{text}");
        }
        assert_eq!(
            parse_iso8601_ms("2026-06-10T12:00:00+0130"),
            parse_iso8601_ms("2026-06-10T10:30:00Z")
        );
    }
}

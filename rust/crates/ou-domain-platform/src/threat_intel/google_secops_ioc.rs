//! One Google SecOps IOC match (`IoCDiscoveryInfo` from `legacySearchEnterpriseWideIoCs`) ->
//! the indicator OneUptime watches for (`GoogleSecOpsIocMatch.ts`).
//!
//! Reads the artifact Google SecOps's threat intelligence found in its events (domain, IPv4/IPv6
//! text or base64 bytes, SHA-256/SHA-1/MD5), how sure it is (score, bucket, priority floor),
//! whether an analyst muted it (`STATUS_MUTED`), its sighting/active times, and its categories,
//! associations and campaigns.

use super::indicator_list::classify_indicator_value;
use super::indicator_types::{
    DOMAIN_NAME, FILE_HASH_MD5, FILE_HASH_SHA1, FILE_HASH_SHA256, IPV4_ADDRESS, IPV6_ADDRESS,
};
use super::stix_pattern::ParsedIndicatorValue;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_security::log_parsers::js::{
    js_date_parse, js_len, js_prefix, js_string_to_number, js_trim,
};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// The most labels kept on one Google SecOps IOC (`GOOGLE_SECOPS_IOC_MAX_LABELS`).
pub const GOOGLE_SECOPS_IOC_MAX_LABELS: usize = 20;
/// The longest indicator name kept (`GOOGLE_SECOPS_IOC_MAX_NAME_LENGTH`).
pub const GOOGLE_SECOPS_IOC_MAX_NAME_LENGTH: usize = 200;
const MAX_LABEL_LENGTH: usize = 100;

/// One parsed Google SecOps IOC match (`GoogleSecOpsIoc`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleSecOpsIoc {
    /// STIX indicator type (`domain-name`, `ipv4-addr`, `ipv6-addr`, `file-hash-*`).
    pub indicator_type: &'static str,
    /// Normalized indicator value.
    pub value: String,
    /// 0-100; 0 when Google SecOps did not score it.
    pub confidence: i64,
    /// Short description: categories, associations and campaigns.
    pub name: String,
    /// Deduplicated labels, capped at [`GOOGLE_SECOPS_IOC_MAX_LABELS`].
    pub labels: Vec<String>,
    /// Earliest sighting (or ingest timestamp fallback).
    pub first_seen: Option<DateTime<Utc>>,
    /// Latest sighting.
    pub last_seen: Option<DateTime<Utc>>,
    /// When its feed says it stops being active, if provided.
    pub active_until: Option<DateTime<Utc>>,
    /// True when an analyst muted it in Google SecOps (`STATUS_MUTED`).
    pub muted: bool,
}

fn read_string<'a>(source: Option<&'a Map<String, Value>>, key: &str) -> &'a str {
    source
        .and_then(|obj| obj.get(key))
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or("")
}

fn read_object<'a>(
    source: Option<&'a Map<String, Value>>,
    key: &str,
) -> Option<&'a Map<String, Value>> {
    source
        .and_then(|obj| obj.get(key))
        .and_then(Value::as_object)
}

fn read_strings(source: &Map<String, Value>, key: &str) -> Vec<String> {
    let Some(items) = source.get(key).and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Value::as_str)
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .map(|text| js_prefix(text, MAX_LABEL_LENGTH).to_string())
        .collect()
}

fn read_date(value: &str) -> Option<DateTime<Utc>> {
    if value.is_empty() {
        return None;
    }
    js_date_parse(value)
}

/// Decodes a protobuf `bytes` IP address field (base64): 4 bytes -> IPv4, 16 bytes -> IPv6
/// (`decodeGoogleSecOpsIpAddress`).
pub fn decode_google_secops_ip_address(encoded: &str) -> String {
    if encoded.is_empty() || encoded.len() > 64 {
        return String::new();
    }
    let compact: String = encoded.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = STANDARD
        .decode(&compact)
        .or_else(|_| STANDARD_NO_PAD.decode(compact.trim_end_matches('=')));
    let Ok(bytes) = bytes else {
        return String::new();
    };
    if bytes.len() == 4 {
        return format!("{}.{}.{}.{}", bytes[0], bytes[1], bytes[2], bytes[3]);
    }
    if bytes.len() == 16 {
        let (chunks, _) = bytes.as_chunks::<2>();
        let mut groups = Vec::with_capacity(8);
        for chunk in chunks {
            let group = u16::from_be_bytes(*chunk);
            groups.push(format!("{group:x}"));
        }
        return groups.join(":");
    }
    String::new()
}

fn read_ip_address(value: &str) -> Option<ParsedIndicatorValue> {
    if let Some(written) = classify_indicator_value(value) {
        if matches!(written.indicator_type, IPV4_ADDRESS | IPV6_ADDRESS) {
            return Some(written);
        }
    }
    let decoded_str = decode_google_secops_ip_address(value);
    let decoded = classify_indicator_value(&decoded_str)?;
    matches!(decoded.indicator_type, IPV4_ADDRESS | IPV6_ADDRESS).then_some(decoded)
}

fn read_of_type(value: &str, expected: &'static str) -> Option<ParsedIndicatorValue> {
    let parsed = classify_indicator_value(value)?;
    (parsed.indicator_type == expected).then_some(parsed)
}

fn read_artifact(match_obj: &Map<String, Value>) -> Option<ParsedIndicatorValue> {
    let artifact = read_object(Some(match_obj), "artifactIndicator");
    read_of_type(read_string(artifact, "domain"), DOMAIN_NAME)
        .or_else(|| read_ip_address(read_string(artifact, "destinationIpAddress")))
        .or_else(|| read_of_type(read_string(artifact, "hashSha256"), FILE_HASH_SHA256))
        .or_else(|| read_of_type(read_string(artifact, "hashSha1"), FILE_HASH_SHA1))
        .or_else(|| read_of_type(read_string(artifact, "hashMd5"), FILE_HASH_MD5))
        .or_else(|| {
            read_ip_address(read_string(
                read_object(Some(match_obj), "ipAndPorts"),
                "ipAddress",
            ))
        })
        .or_else(|| {
            read_of_type(
                read_string(read_object(Some(match_obj), "domainAndPorts"), "domain"),
                DOMAIN_NAME,
            )
        })
}

/// Computes an IOC match's confidence (0-100) from `confidenceScore`, `confidenceBucket`, and
/// `priority` floor (`googleSecOpsIocConfidence`).
pub fn google_secops_ioc_confidence(match_obj: &Map<String, Value>) -> i64 {
    let score = match match_obj.get("confidenceScore") {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => js_string_to_number(text),
        _ => f64::NAN,
    };
    let mut confidence = if score.is_finite() && score > 0.0 {
        (score.trunc() as i64).min(100)
    } else {
        match read_string(Some(match_obj), "confidenceBucket")
            .to_lowercase()
            .as_str()
        {
            "low" => 20,
            "medium" => 50,
            "high" => 80,
            _ => 0,
        }
    };
    let floor = match read_string(Some(match_obj), "priority")
        .to_uppercase()
        .as_str()
    {
        "ACTIVE_BREACH" => 90,
        "HIGH" => 70,
        _ => 0,
    };
    if floor > confidence {
        confidence = floor;
    }
    confidence
}

fn unique_caseless<I, S>(values: I, limit: usize) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen: HashSet<String> = HashSet::new();
    let mut result = Vec::new();
    for value in values {
        let value = value.as_ref();
        let key = value.to_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.insert(key);
        result.push(value.to_string());
        if result.len() >= limit {
            break;
        }
    }
    result
}

fn describe_ioc(categories: &[String], associations: &[String], campaigns: &[String]) -> String {
    let about = categories
        .iter()
        .take(3)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let whom = unique_caseless(associations.iter().chain(campaigns.iter()), 5).join(", ");
    let name = match (!about.is_empty(), !whom.is_empty()) {
        (true, true) => format!("{about}: {whom}"),
        (true, false) => about,
        (false, true) => whom,
        (false, false) => String::new(),
    };
    if js_len(&name) > GOOGLE_SECOPS_IOC_MAX_NAME_LENGTH {
        format!(
            "{}…",
            js_prefix(&name, GOOGLE_SECOPS_IOC_MAX_NAME_LENGTH - 1)
        )
    } else {
        name
    }
}

/// Parses one `IoCDiscoveryInfo` object into a [`GoogleSecOpsIoc`], or `None` when it names no
/// indicator type OneUptime matches (`readGoogleSecOpsIocMatch`).
pub fn read_google_secops_ioc_match(match_obj: &Map<String, Value>) -> Option<GoogleSecOpsIoc> {
    let artifact = read_artifact(match_obj)?;
    let categorization = js_prefix(
        read_string(Some(match_obj), "categorization"),
        MAX_LABEL_LENGTH,
    );
    let mut raw_categories = Vec::new();
    if !categorization.is_empty() {
        raw_categories.push(categorization.to_string());
    }
    raw_categories.extend(read_strings(match_obj, "categories"));
    let categories = unique_caseless(&raw_categories, GOOGLE_SECOPS_IOC_MAX_LABELS);

    let associations: Vec<String> = match_obj
        .get("associationIdentifier")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_object)
                .map(|assoc| js_prefix(read_string(Some(assoc), "name"), MAX_LABEL_LENGTH))
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let campaigns = read_strings(match_obj, "campaigns");

    let name = describe_ioc(&categories, &associations, &campaigns);
    let labels = unique_caseless(
        categories
            .iter()
            .chain(associations.iter())
            .chain(campaigns.iter()),
        GOOGLE_SECOPS_IOC_MAX_LABELS,
    );

    Some(GoogleSecOpsIoc {
        indicator_type: artifact.indicator_type,
        value: artifact.value,
        confidence: google_secops_ioc_confidence(match_obj),
        name,
        labels,
        first_seen: read_date(read_string(Some(match_obj), "firstSeenTimestamp"))
            .or_else(|| read_date(read_string(Some(match_obj), "iocIngestTimestamp"))),
        last_seen: read_date(read_string(Some(match_obj), "lastSeenTimestamp")),
        active_until: read_date(read_string(
            read_object(Some(match_obj), "activeTimerange"),
            "endTime",
        )),
        muted: read_string(Some(match_obj), "iocState").to_uppercase() == "STATUS_MUTED",
    })
}

fn earlier(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn later(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// Merges duplicate matches of the same `(indicator_type, value)` in a poll window
/// (`mergeGoogleSecOpsIocs`), preserving first-seen order: surest confidence, every label,
/// earliest first sighting, latest last sighting, muted only when every match is muted.
pub fn merge_google_secops_iocs(iocs: Vec<GoogleSecOpsIoc>) -> Vec<GoogleSecOpsIoc> {
    let mut merged: Vec<GoogleSecOpsIoc> = Vec::new();
    let mut positions: HashMap<(&'static str, String), usize> = HashMap::new();
    for ioc in iocs {
        let key = (ioc.indicator_type, ioc.value.clone());
        let Some(&position) = positions.get(&key) else {
            positions.insert(key, merged.len());
            merged.push(ioc);
            continue;
        };
        if let Some(existing) = merged.get_mut(position) {
            let new_name = if ioc.confidence > existing.confidence && !ioc.name.is_empty() {
                ioc.name
            } else if !existing.name.is_empty() {
                existing.name.clone()
            } else {
                ioc.name
            };
            let labels = unique_caseless(
                existing.labels.iter().chain(ioc.labels.iter()),
                GOOGLE_SECOPS_IOC_MAX_LABELS,
            );
            existing.confidence = existing.confidence.max(ioc.confidence);
            existing.name = new_name;
            existing.labels = labels;
            existing.first_seen = earlier(existing.first_seen, ioc.first_seen);
            existing.last_seen = later(existing.last_seen, ioc.last_seen);
            existing.active_until = later(existing.active_until, ioc.active_until);
            existing.muted = existing.muted && ioc.muted;
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::SecondsFormat;
    use serde_json::json;

    const SHA256: &str = "275a021bbfb6489e54d471899f7db9d1663fc695ec2fe2a2c4538aabf651fd0f";

    fn obj(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn iso(dt: Option<DateTime<Utc>>) -> Option<String> {
        dt.map(|d| d.to_rfc3339_opts(SecondsFormat::Millis, true))
    }

    #[test]
    fn parses_all_supported_artifacts_and_base64_ips() {
        let domain_match = obj(json!({
            "artifactIndicator": { "domain": "C2.Evil.Example" },
            "categories": ["Malware Command and Control Server"],
            "confidenceScore": 95,
            "confidenceBucket": "High",
            "iocIngestTimestamp": "2026-10-01T08:00:00Z",
            "firstSeenTimestamp": "2026-10-18T10:00:00Z",
            "lastSeenTimestamp": "2026-10-20T12:30:00Z",
            "iocState": "STATUS_MATCHED",
            "priority": "HIGH",
            "associationIdentifier": [
                { "name": "APT29", "associationType": "THREAT_ACTOR" },
                { "name": "COBALT STRIKE", "associationType": "MALWARE" },
            ],
            "campaigns": ["Midnight Blizzard 2026"],
            "activeTimerange": { "endTime": "2026-11-01T00:00:00Z" },
        }));
        let ioc = read_google_secops_ioc_match(&domain_match);
        assert!(ioc.is_some());
        if let Some(ioc) = ioc {
            assert_eq!(ioc.indicator_type, DOMAIN_NAME);
            assert_eq!(ioc.value, "c2.evil.example");
            assert_eq!(ioc.confidence, 95);
            assert_eq!(
                ioc.name,
                "Malware Command and Control Server: APT29, COBALT STRIKE, Midnight Blizzard 2026"
            );
            assert_eq!(
                ioc.labels,
                vec![
                    "Malware Command and Control Server",
                    "APT29",
                    "COBALT STRIKE",
                    "Midnight Blizzard 2026",
                ]
            );
            assert_eq!(
                iso(ioc.first_seen).as_deref(),
                Some("2026-10-18T10:00:00.000Z")
            );
            assert_eq!(
                iso(ioc.last_seen).as_deref(),
                Some("2026-10-20T12:30:00.000Z")
            );
            assert_eq!(
                iso(ioc.active_until).as_deref(),
                Some("2026-11-01T00:00:00.000Z")
            );
            assert!(!ioc.muted);
        }

        // Base64 IPv4 (203.0.113.7) and IPv6 (2001:db8::7).
        let ipv4_b64 = STANDARD.encode([203u8, 0, 113, 7]);
        assert_eq!(decode_google_secops_ip_address(&ipv4_b64), "203.0.113.7");
        let parsed_v4 = read_google_secops_ioc_match(&obj(json!({
            "ipAndPorts": { "ipAddress": ipv4_b64, "ports": [443] }
        })));
        assert_eq!(
            parsed_v4.map(|i| (i.indicator_type, i.value)),
            Some((IPV4_ADDRESS, "203.0.113.7".to_string()))
        );

        let ipv6_bytes: [u8; 16] = [
            0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x07,
        ];
        let ipv6_b64 = STANDARD.encode(ipv6_bytes);
        assert_eq!(
            decode_google_secops_ip_address(&ipv6_b64),
            "2001:db8:0:0:0:0:0:7"
        );
        let parsed_v6 = read_google_secops_ioc_match(&obj(json!({
            "ipAndPorts": { "ipAddress": ipv6_b64 }
        })));
        assert_eq!(
            parsed_v6.map(|i| (i.indicator_type, i.value)),
            Some((IPV6_ADDRESS, "2001:db8::7".to_string()))
        );

        // Hashes, domainAndPorts, mismatched shapes.
        assert_eq!(
            read_google_secops_ioc_match(&obj(
                json!({ "artifactIndicator": { "hashSha256": SHA256 } })
            ))
            .map(|i| (i.indicator_type, i.value)),
            Some((FILE_HASH_SHA256, SHA256.to_string()))
        );
        assert_eq!(
            read_google_secops_ioc_match(&obj(
                json!({ "domainAndPorts": { "domain": "Phish.Example" } })
            ))
            .map(|i| (i.indicator_type, i.value)),
            Some((DOMAIN_NAME, "phish.example".to_string()))
        );
        assert!(read_google_secops_ioc_match(&obj(
            json!({ "artifactIndicator": { "hashSha256": "evil.example" } })
        ))
        .is_none());
        assert!(read_google_secops_ioc_match(&obj(
            json!({ "assetIndicators": [{ "hostname": "laptop-7" }] })
        ))
        .is_none());
    }

    #[test]
    fn computes_confidence_and_merges_duplicates() {
        assert_eq!(
            google_secops_ioc_confidence(&obj(json!({ "confidenceScore": "71" }))),
            71
        );
        assert_eq!(
            google_secops_ioc_confidence(&obj(json!({ "confidenceScore": 140 }))),
            100
        );
        assert_eq!(
            google_secops_ioc_confidence(&obj(json!({ "confidenceBucket": "High" }))),
            80
        );
        assert_eq!(
            google_secops_ioc_confidence(&obj(
                json!({ "confidenceScore": 30, "priority": "ACTIVE_BREACH" })
            )),
            90
        );
        assert_eq!(
            google_secops_ioc_confidence(&obj(
                json!({ "confidenceBucket": "low", "priority": "HIGH" })
            )),
            70
        );
        assert_eq!(
            google_secops_ioc_confidence(&obj(
                json!({ "confidenceBucket": "constructor", "priority": "__proto__" })
            )),
            0
        );

        let first = read_google_secops_ioc_match(&obj(json!({
            "artifactIndicator": { "domain": "evil.example" },
            "confidenceScore": 40,
            "categories": ["Phishing"],
            "firstSeenTimestamp": "2026-10-10T00:00:00Z",
            "lastSeenTimestamp": "2026-10-12T00:00:00Z",
            "iocState": "STATUS_MUTED",
        })));
        let second = read_google_secops_ioc_match(&obj(json!({
            "artifactIndicator": { "domain": "EVIL.example" },
            "confidenceScore": 85,
            "categories": ["Malware"],
            "firstSeenTimestamp": "2026-10-11T00:00:00Z",
            "lastSeenTimestamp": "2026-10-20T00:00:00Z",
        })));
        let merged = merge_google_secops_iocs(first.into_iter().chain(second).collect());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].confidence, 85);
        assert_eq!(merged[0].name, "Malware");
        assert_eq!(merged[0].labels, vec!["Phishing", "Malware"]);
        assert_eq!(
            iso(merged[0].first_seen).as_deref(),
            Some("2026-10-10T00:00:00.000Z")
        );
        assert_eq!(
            iso(merged[0].last_seen).as_deref(),
            Some("2026-10-20T00:00:00.000Z")
        );
        assert!(!merged[0].muted);
    }
}

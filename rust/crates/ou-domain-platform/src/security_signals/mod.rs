//! What every detection source shares on its way to a case, as Node's `Types/SecurityCase`,
//! `Types/SecurityEvent` and `Server/Utils/SecurityEvent/DetectionFingerprint.ts` have it: OCSF
//! severities, the entities a detection is about, its text cut short, the firings it took, the
//! key a case groups detections by, the project-keyed fingerprints and the events a detection
//! keeps.

pub mod entities;
pub mod imported_alerts;
pub mod matched_events;

use serde_json::{Map, Value};

/// `OcsfSeverity.Unknown`.
pub const SEVERITY_UNKNOWN: &str = "Unknown";
/// `OcsfSeverity.Informational`.
pub const SEVERITY_INFORMATIONAL: &str = "Informational";
/// `OcsfSeverity.Low`.
pub const SEVERITY_LOW: &str = "Low";
/// `OcsfSeverity.Medium`.
pub const SEVERITY_MEDIUM: &str = "Medium";
/// `OcsfSeverity.High`.
pub const SEVERITY_HIGH: &str = "High";
/// `OcsfSeverity.Critical`.
pub const SEVERITY_CRITICAL: &str = "Critical";
/// `OcsfSeverity.Fatal`.
pub const SEVERITY_FATAL: &str = "Fatal";
/// `OcsfSeverity.Other`.
pub const SEVERITY_OTHER: &str = "Other";

/// An OCSF severity's id (`OcsfSeverityId`); `None` for a name that is not one.
pub fn ocsf_severity_id(severity: &str) -> Option<i32> {
    match severity {
        SEVERITY_UNKNOWN => Some(0),
        SEVERITY_INFORMATIONAL => Some(1),
        SEVERITY_LOW => Some(2),
        SEVERITY_MEDIUM => Some(3),
        SEVERITY_HIGH => Some(4),
        SEVERITY_CRITICAL => Some(5),
        SEVERITY_FATAL => Some(6),
        SEVERITY_OTHER => Some(99),
        _ => None,
    }
}

/// The worse of two OCSF severities; `Other` ranks lowest (`worseSeverity`).
pub fn worse_severity(a: Option<&str>, b: &str) -> String {
    let rank = |severity: Option<&str>| -> i32 {
        match severity {
            None | Some(SEVERITY_OTHER) => 0,
            Some(name) => ocsf_severity_id(name).unwrap_or(0),
        }
    };
    if rank(Some(b)) > rank(a) {
        return b.to_string();
    }
    match a {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => b.to_string(),
    }
}

/// A Sigma level's OCSF severity (`SIGMA_LEVEL_TO_OCSF_SEVERITY`, Medium otherwise).
pub fn sigma_level_severity(level: &str) -> &'static str {
    match level {
        "informational" => SEVERITY_INFORMATIONAL,
        "low" => SEVERITY_LOW,
        "high" => SEVERITY_HIGH,
        "critical" => SEVERITY_CRITICAL,
        _ => SEVERITY_MEDIUM,
    }
}

/// Whether a Sigma level is high or critical (`isSevereSigmaLevel`).
pub fn is_severe_sigma_level(level: &str) -> bool {
    matches!(level, "high" | "critical")
}

/// The longest text a detection keeps in a column (`SECURITY_DETECTION_TEXT_LIMIT`).
pub const SECURITY_DETECTION_TEXT_LIMIT: usize = 480;

/// `text` cut to [`SECURITY_DETECTION_TEXT_LIMIT`] characters, an ellipsis last when cut
/// (`cutShortDetectionText`). Characters are counted as JavaScript counts UTF-16 units.
pub fn cut_short_detection_text(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= SECURITY_DETECTION_TEXT_LIMIT {
        return text.to_string();
    }
    let kept = String::from_utf16_lossy(&units[..SECURITY_DETECTION_TEXT_LIMIT - 1]);
    format!("{kept}…")
}

/// How many firings a detection keeps (`SECURITY_FIRING_KEYS_KEPT`).
pub const SECURITY_FIRING_KEYS_KEPT: usize = 32;
/// The longest firing name kept (`SECURITY_FIRING_KEY_MAX_LENGTH`).
pub const SECURITY_FIRING_KEY_MAX_LENGTH: usize = 200;

/// The firings a stored `recentFiringKeys` holds, each once, the latest kept (`readFiringKeys`).
pub fn read_firing_keys(kept: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = kept else {
        return Vec::new();
    };
    let mut keys: Vec<String> = Vec::new();
    for item in items {
        if let Some(key) = item.as_str() {
            if !key.is_empty()
                && key.encode_utf16().count() <= SECURITY_FIRING_KEY_MAX_LENGTH
                && !keys.iter().any(|k| k == key)
            {
                keys.push(key.to_string());
            }
        }
    }
    let start = keys.len().saturating_sub(SECURITY_FIRING_KEYS_KEPT);
    keys.split_off(start)
}

/// Whether `kept` took the firing `firing_key` already (`hasTakenFiring`).
pub fn has_taken_firing(kept: Option<&Value>, firing_key: Option<&str>) -> bool {
    match firing_key {
        Some(key) if !key.is_empty() => read_firing_keys(kept).iter().any(|k| k == key),
        _ => false,
    }
}

/// `kept` with `firing_key` taken, the latest last (`takeFiring`).
pub fn take_firing(kept: Option<&Value>, firing_key: Option<&str>) -> Vec<String> {
    let mut keys: Vec<String> = read_firing_keys(kept)
        .into_iter()
        .filter(|key| Some(key.as_str()) != firing_key)
        .collect();
    if let Some(key) = firing_key {
        if key.encode_utf16().count() <= SECURITY_FIRING_KEY_MAX_LENGTH {
            keys.push(key.to_string());
        }
    }
    let start = keys.len().saturating_sub(SECURITY_FIRING_KEYS_KEPT);
    keys.split_off(start)
}

/// `name` as a detection can keep it: a digest in place of one longer than
/// [`SECURITY_FIRING_KEY_MAX_LENGTH`]. Some products give their alerts ids of hundreds of
/// characters.
pub fn name_to_keep(name: String) -> String {
    if name.encode_utf16().count() <= SECURITY_FIRING_KEY_MAX_LENGTH {
        return name;
    }
    format!("sha256:{}", ou_crypto::sha256_hex(name.as_bytes()))
}

/// The key a case groups detections about `value` by (`getEntityCaseGroupingKey`).
pub fn entity_case_grouping_key(value: &str) -> String {
    format!(
        "entity:{}",
        crate::security_entity_risk::score::entity_risk_key(value)
    )
}

/// The key a signal joins an open case by: the entity it is about, or - a signal about no
/// particular entity - its own fingerprint (`securityCaseGroupingKey`).
pub fn security_case_grouping_key(group_value: Option<&str>, fingerprint: &str) -> String {
    let value = group_value.map(str::trim).unwrap_or("");
    if !value.is_empty() {
        return entity_case_grouping_key(value);
    }
    cut_short_detection_text(&format!("detection:{fingerprint}"))
}

/// The two sources whose fingerprints are of a value (`DetectionFingerprintKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectionFingerprintKind {
    /// A detection rule's group (`detection-rule`).
    DetectionRule,
    /// A threat-intel feed's indicator (`threat-intel`).
    ThreatIntel,
}

impl DetectionFingerprintKind {
    /// Its name, as fingerprints and firing keys carry it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DetectionRule => "detection-rule",
            Self::ThreatIntel => "threat-intel",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::DetectionRule => "groupValue",
            Self::ThreatIntel => "indicatorValue",
        }
    }
}

/// A source's fingerprints of a value: the one it is recorded under, and those it had before
/// (`DetectionFingerprints`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionFingerprints {
    /// The fingerprint signals are recorded under now.
    pub fingerprint: String,
    /// The unkeyed fingerprints of before #11130.
    pub former_fingerprints: Vec<String>,
}

const PROJECT_KEY_DERIVATION_LABEL: &str = "oneuptime-security-detection-fingerprint";
const DETECTION_FINGERPRINT_HEX_LENGTH: usize = 16;

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    ou_crypto::hmac_sha256_bytes(key, message)
}

/// The first 16 hex characters of `digest_hex` that are not all digits, so the fingerprint is
/// never read as a number (`fingerprintHexOf`).
fn fingerprint_hex_of(digest_hex: &str) -> String {
    let mut offset = 0;
    while offset + DETECTION_FINGERPRINT_HEX_LENGTH <= digest_hex.len() {
        let hex = &digest_hex[offset..offset + DETECTION_FINGERPRINT_HEX_LENGTH];
        if !hex.bytes().all(|b| b.is_ascii_digit()) {
            return hex.to_string();
        }
        offset += DETECTION_FINGERPRINT_HEX_LENGTH;
    }
    format!(
        "f{}",
        digest_hex
            .get(1..DETECTION_FINGERPRINT_HEX_LENGTH)
            .unwrap_or("")
    )
}

/// The fingerprint of `value` before #11130: unkeyed, as a metric series' (`legacyOf`).
pub fn legacy_detection_fingerprint(kind: DetectionFingerprintKind, value: &str) -> String {
    let mut labels = Map::new();
    labels.insert(kind.label().to_string(), Value::String(value.to_string()));
    ou_monitor::grouping::compute_series_fingerprint(&labels)
}

/// The fingerprint of `value` in its project: an HMAC keyed by the project's key, itself an HMAC
/// of the server's encryption secret, so the same value fingerprints apart in two projects and
/// nobody without the secret can tell what a fingerprint is of (`DetectionFingerprint.of`). An
/// empty value keeps its unkeyed fingerprint.
pub fn detection_fingerprint(
    encryption_secret: &str,
    project_id: &str,
    kind: DetectionFingerprintKind,
    value: &str,
) -> String {
    if value.is_empty() {
        return legacy_detection_fingerprint(kind, value);
    }
    let project = project_id.trim().to_lowercase();
    let project_key = hmac_sha256(
        encryption_secret.as_bytes(),
        format!("{PROJECT_KEY_DERIVATION_LABEL}:{project}").as_bytes(),
    );
    let digest = hmac_sha256(&project_key, format!("{}={value}", kind.label()).as_bytes());
    fingerprint_hex_of(&hex::encode(digest))
}

/// A source's fingerprints of `value`: `<kind>:<source>:<fingerprint>`, and the one it had
/// before (`DetectionFingerprint.ofSource`).
pub fn detection_fingerprints_of_source(
    encryption_secret: &str,
    project_id: &str,
    kind: DetectionFingerprintKind,
    source_id: &str,
    value: &str,
) -> DetectionFingerprints {
    let prefix = format!("{}:{source_id}:", kind.as_str());
    let current = detection_fingerprint(encryption_secret, project_id, kind, value);
    let legacy = legacy_detection_fingerprint(kind, value);
    DetectionFingerprints {
        fingerprint: format!("{prefix}{current}"),
        former_fingerprints: if legacy == current {
            Vec::new()
        } else {
            vec![format!("{prefix}{legacy}")]
        },
    }
}

/// `DETECTION_FINDING_CLASS_NAME`.
pub const DETECTION_FINDING_CLASS_NAME: &str = "Detection Finding";
/// `DETECTION_GROUP_VALUE_ATTRIBUTE`.
pub const DETECTION_GROUP_VALUE_ATTRIBUTE: &str = "oneuptime.detection.group_value";
/// `DETECTION_SUMMARY_ATTRIBUTE`.
pub const DETECTION_SUMMARY_ATTRIBUTE: &str = "oneuptime.detection.summary";

/// `THREAT_FEED_NAME_ATTRIBUTE`.
pub const THREAT_FEED_NAME_ATTRIBUTE: &str = "oneuptime.threat.feed_name";
/// `THREAT_INDICATOR_ID_ATTRIBUTE`.
pub const THREAT_INDICATOR_ID_ATTRIBUTE: &str = "oneuptime.threat.indicator_id";
/// `THREAT_INDICATOR_VALUE_ATTRIBUTE`.
pub const THREAT_INDICATOR_VALUE_ATTRIBUTE: &str = "oneuptime.threat.indicator_value";
/// `THREAT_CONFIDENCE_ATTRIBUTE`.
pub const THREAT_CONFIDENCE_ATTRIBUTE: &str = "oneuptime.threat.confidence";

/// `ENRICHMENT_INDICATOR_ID_ATTRIBUTE`.
pub const ENRICHMENT_INDICATOR_ID_ATTRIBUTE: &str = "threat.indicator_id";
/// `ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE`.
pub const ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE: &str = "threat.indicator_value";
/// `ENRICHMENT_CONFIDENCE_ATTRIBUTE`.
pub const ENRICHMENT_CONFIDENCE_ATTRIBUTE: &str = "threat.confidence";

/// All normalized STIX indicator types (`ThreatIntelIndicatorType`).
pub const THREAT_INTEL_INDICATOR_TYPES: [&str; 8] = [
    "ipv4-addr",
    "ipv6-addr",
    "domain-name",
    "url",
    "email-addr",
    "file-hash-sha256",
    "file-hash-sha1",
    "file-hash-md5",
];

/// Prefix of an erased indicator id (`ERASED_INDICATOR_ID_PREFIX`).
pub const ERASED_INDICATOR_ID_PREFIX: &str = "[INDICATOR:";
/// Suffix of an erased indicator id (`ERASED_INDICATOR_ID_SUFFIX`).
pub const ERASED_INDICATOR_ID_SUFFIX: &str = "]";

/// `ocsfSeverityForConfidence`: STIX confidence (0-100, 0 = unscored -> Medium) -> OCSF severity.
pub fn ocsf_severity_for_confidence(confidence: f64) -> &'static str {
    if !confidence.is_finite() || confidence <= 0.0 {
        return SEVERITY_MEDIUM;
    }
    if confidence >= 90.0 {
        return SEVERITY_CRITICAL;
    }
    if confidence >= 70.0 {
        return SEVERITY_HIGH;
    }
    if confidence >= 40.0 {
        return SEVERITY_MEDIUM;
    }
    SEVERITY_LOW
}

/// `ERASED_THREAT_INTEL_SEVERITY`: the severity an unscored/erased threat intel match reads (`Medium`).
pub const ERASED_THREAT_INTEL_SEVERITY: &str = SEVERITY_MEDIUM;

/// `toErasedIndicatorId`: `"[INDICATOR:<fingerprint>]"`.
pub fn to_erased_indicator_id(fingerprint: &str) -> String {
    format!("{ERASED_INDICATOR_ID_PREFIX}{fingerprint}{ERASED_INDICATOR_ID_SUFFIX}")
}

/// `isErasedIndicatorId`: `^\[INDICATOR:[0-9a-f]{16}\]$`.
pub fn is_erased_indicator_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix(ERASED_INDICATOR_ID_PREFIX) else {
        return false;
    };
    let Some(hex) = rest.strip_suffix(ERASED_INDICATOR_ID_SUFFIX) else {
        return false;
    };
    hex.len() == 16
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `DetectionFingerprint.erasedIndicatorIdOf`: `"[INDICATOR:<keyed threat-intel fingerprint>]"`.
pub fn erased_indicator_id_of(encryption_secret: &str, project_id: &str, value: &str) -> String {
    to_erased_indicator_id(&detection_fingerprint(
        encryption_secret,
        project_id,
        DetectionFingerprintKind::ThreatIntel,
        value,
    ))
}

/// Both fingerprint kinds (`DETECTION_FINGERPRINT_KINDS`).
pub const DETECTION_FINGERPRINT_KINDS: [DetectionFingerprintKind; 2] = [
    DetectionFingerprintKind::DetectionRule,
    DetectionFingerprintKind::ThreatIntel,
];

/// `getEntityRiskFingerprint`: `"entity-risk:<entity_risk_key(value)>"`.
pub fn entity_risk_fingerprint(value: &str) -> String {
    format!(
        "entity-risk:{}",
        crate::security_entity_risk::score::entity_risk_key(value)
    )
}

/// `DetectionFingerprint.allOf`: current keyed fingerprint and (if different) the legacy unkeyed one.
pub fn all_detection_fingerprints(
    encryption_secret: &str,
    project_id: &str,
    kind: DetectionFingerprintKind,
    value: &str,
) -> Vec<String> {
    let current = detection_fingerprint(encryption_secret, project_id, kind, value);
    let legacy = legacy_detection_fingerprint(kind, value);
    if legacy == current {
        vec![current]
    } else {
        vec![current, legacy]
    }
}

// ---------------------------------------------------------------------------
// DetectionFingerprintPlaces.ts
// ---------------------------------------------------------------------------

/// Separator between a fingerprinted text's places (`DETECTION_FINGERPRINT_TEXT_SEPARATOR`).
pub const DETECTION_FINGERPRINT_TEXT_SEPARATOR: &str = ":";

/// Where a text keeps the fingerprint, and whose fingerprint it is (`DetectionFingerprintPlaces`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionFingerprintPlaces {
    /// Which source owns the fingerprint.
    pub source: DetectionFingerprintKind,
    /// 1-based positions (as ClickHouse counts array elements).
    pub positions: Vec<usize>,
    /// What currently stands at those positions.
    pub fingerprint: String,
}

fn is_hex_fingerprint(part: &str) -> bool {
    part.len() == 16
        && part
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_ascii_digits(part: &str) -> bool {
    !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
}

fn source_of_name(name: &str) -> Option<DetectionFingerprintKind> {
    match name {
        "detection-rule" => Some(DetectionFingerprintKind::DetectionRule),
        "threat-intel" => Some(DetectionFingerprintKind::ThreatIntel),
        _ => None,
    }
}

fn finding_uid_head(source: DetectionFingerprintKind) -> &'static str {
    match source {
        DetectionFingerprintKind::DetectionRule => "detection",
        DetectionFingerprintKind::ThreatIntel => "threat-intel",
    }
}

/// `getSourceFingerprintPlaces`: `"detection-rule:<id>:<fp>"` or `"threat-intel:<id>:<fp>"`.
pub fn get_source_fingerprint_places(text: Option<&str>) -> Option<DetectionFingerprintPlaces> {
    let parts: Vec<&str> = text?.split(DETECTION_FINGERPRINT_TEXT_SEPARATOR).collect();
    if parts.len() != 3 {
        return None;
    }
    let source = source_of_name(parts[0])?;
    if parts[1].is_empty() || !is_hex_fingerprint(parts[2]) {
        return None;
    }
    Some(DetectionFingerprintPlaces {
        source,
        positions: vec![3],
        fingerprint: parts[2].to_string(),
    })
}

/// `getFindingUidPlaces`: a Detection Finding's `eventUid`.
pub fn get_finding_uid_places(event_uid: Option<&str>) -> Option<DetectionFingerprintPlaces> {
    let parts: Vec<&str> = event_uid?
        .split(DETECTION_FINGERPRINT_TEXT_SEPARATOR)
        .collect();
    if parts.len() < 6 {
        return None;
    }
    let source = source_of_name(parts[2])?;
    if parts[0] != finding_uid_head(source)
        || parts[1].is_empty()
        || parts[1] != parts[3]
        || !is_hex_fingerprint(parts[4])
    {
        return None;
    }
    if parts.len() == 6 && is_ascii_digits(parts[5]) {
        return Some(DetectionFingerprintPlaces {
            source,
            positions: vec![5],
            fingerprint: parts[4].to_string(),
        });
    }
    if source == DetectionFingerprintKind::DetectionRule
        && parts.len() == 9
        && parts[5] == "run"
        && is_ascii_digits(parts[6])
        && (parts[7] == "each" || is_ascii_digits(parts[7]))
        && parts[8] == parts[4]
    {
        return Some(DetectionFingerprintPlaces {
            source,
            positions: vec![5, 9],
            fingerprint: parts[4].to_string(),
        });
    }
    None
}

/// `getFiringKeyPlaces`: `"run:<ms>:<ms|each>:<fp>"`.
pub fn get_firing_key_places(firing_key: Option<&str>) -> Option<DetectionFingerprintPlaces> {
    let parts: Vec<&str> = firing_key?
        .split(DETECTION_FINGERPRINT_TEXT_SEPARATOR)
        .collect();
    if parts.len() != 4
        || parts[0] != "run"
        || !is_ascii_digits(parts[1])
        || !(parts[2] == "each" || is_ascii_digits(parts[2]))
        || !is_hex_fingerprint(parts[3])
    {
        return None;
    }
    Some(DetectionFingerprintPlaces {
        source: DetectionFingerprintKind::DetectionRule,
        positions: vec![4],
        fingerprint: parts[3].to_string(),
    })
}

/// `putFingerprintAt`: replaces 1-based positions in `places` with `fingerprint`.
pub fn put_fingerprint_at(
    text: &str,
    places: &DetectionFingerprintPlaces,
    fingerprint: &str,
) -> String {
    text.split(DETECTION_FINGERPRINT_TEXT_SEPARATOR)
        .enumerate()
        .map(|(idx, part)| {
            if places.positions.contains(&(idx + 1)) {
                fingerprint
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join(DETECTION_FINGERPRINT_TEXT_SEPARATOR)
}

/// `rewriteFingerprintIn`.
pub fn rewrite_fingerprint_in(
    text: &str,
    places_of: fn(Option<&str>) -> Option<DetectionFingerprintPlaces>,
    fingerprint: &str,
) -> String {
    match places_of(Some(text)) {
        Some(places) => put_fingerprint_at(text, &places, fingerprint),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worse_severity_wins_and_other_ranks_lowest() {
        assert_eq!(worse_severity(Some("Low"), "High"), "High");
        assert_eq!(worse_severity(Some("Critical"), "High"), "Critical");
        assert_eq!(worse_severity(Some("Other"), "Low"), "Low");
        assert_eq!(worse_severity(None, "Low"), "Low");
    }

    #[test]
    fn a_long_text_is_cut_with_an_ellipsis() {
        let long = "a".repeat(600);
        let cut = cut_short_detection_text(&long);
        assert_eq!(cut.encode_utf16().count(), SECURITY_DETECTION_TEXT_LIMIT);
        assert!(cut.ends_with('…'));
        assert_eq!(cut_short_detection_text("short"), "short");
    }

    #[test]
    fn a_firing_is_taken_once_and_the_latest_are_kept() {
        let kept = serde_json::json!(["a", "b", "a", 7]);
        assert_eq!(read_firing_keys(Some(&kept)), vec!["a", "b"]);
        assert!(has_taken_firing(Some(&kept), Some("b")));
        assert!(!has_taken_firing(Some(&kept), Some("c")));
        assert_eq!(take_firing(Some(&kept), Some("a")), vec!["b", "a"]);
        let many: Vec<String> = (0..40).map(|i| i.to_string()).collect();
        let taken = take_firing(Some(&serde_json::json!(many)), Some("new"));
        assert_eq!(taken.len(), SECURITY_FIRING_KEYS_KEPT);
        assert_eq!(taken.last().map(String::as_str), Some("new"));
    }

    #[test]
    fn a_name_longer_than_a_detection_keeps_is_kept_as_its_digest() {
        let longest = "a".repeat(SECURITY_FIRING_KEY_MAX_LENGTH);
        assert_eq!(name_to_keep(longest.clone()), longest);
        let [one, other] = ["b", "c"].map(|end| name_to_keep(format!("{longest}{end}")));
        assert_ne!(one, other);
        let taken = serde_json::json!(take_firing(None, Some(&one)));
        assert!(has_taken_firing(Some(&taken), Some(&one)));
        assert!(!has_taken_firing(Some(&taken), Some(&other)));
    }

    #[test]
    fn a_signal_groups_by_its_entity_or_its_fingerprint() {
        assert_eq!(
            security_case_grouping_key(Some(" 203.0.113.7 "), "fp"),
            "entity:203.0.113.7"
        );
        assert_eq!(security_case_grouping_key(None, "fp"), "detection:fp");
    }

    #[test]
    fn fingerprints_are_keyed_by_project_and_never_all_digits() {
        let a = detection_fingerprint("secret", "p1", DetectionFingerprintKind::DetectionRule, "x");
        let b = detection_fingerprint("secret", "p2", DetectionFingerprintKind::DetectionRule, "x");
        assert_ne!(a, b);
        assert_eq!(a.len(), 16);
        assert!(!a.bytes().all(|c| c.is_ascii_digit()));
        let of_source = detection_fingerprints_of_source(
            "secret",
            "p1",
            DetectionFingerprintKind::DetectionRule,
            "rule",
            "x",
        );
        assert_eq!(of_source.fingerprint, format!("detection-rule:rule:{a}"));
        assert_eq!(of_source.former_fingerprints.len(), 1);
        let empty = detection_fingerprints_of_source(
            "secret",
            "p1",
            DetectionFingerprintKind::DetectionRule,
            "rule",
            "",
        );
        assert!(empty.former_fingerprints.is_empty());
    }
}

//! How Node's network automation rules match what they look at: free-text patterns
//! (`RulePatternMatchUtil`: a case-insensitive regular expression first, a `*` wildcard as
//! well), wildcards (`CidrMatchUtil.hostnameMatchesWildcard`), SNMP object identifiers
//! (`matchesOidPattern`), discovery scan targets (`ScanTargetUtil.contains`), a rule's
//! structured conditions (`RuleCriteriaMatcher`), and which discovered hosts an auto import
//! rule set imports (`AutoImportRuleMatcher`).
//!
//! Free-text patterns are matched by the one matcher every rule of the server uses
//! (`ou_model_hooks::rule_patterns`, Node's `RulePatternMatchUtil`): JavaScript's regular
//! expression syntax, on a linear-time engine, as Node ran them - the people of a project write
//! them, and what they are matched against comes from outside - so a pattern means here what it
//! means in every other rule, and what it meant in Node.

use ou_model_hooks::rule_evaluation::{answered, RuleEvaluation};
use ou_model_hooks::rule_patterns;
use serde_json::{Map, Value};
use uuid::Uuid;

/// Longest subject a pattern is matched against (`MAX_PATTERN_SUBJECT_LENGTH`): SNMP display
/// strings top out at 255 octets.
pub const MAX_PATTERN_SUBJECT_LENGTH: usize = 500;

/// Longest wildcard a hostname is matched against (`MAX_HOSTNAME_PATTERN_LENGTH`).
pub const MAX_HOSTNAME_PATTERN_LENGTH: usize = 500;

/// The rule criteria's schema version (`RULE_CRITERIA_SCHEMA_VERSION`).
pub const RULE_CRITERIA_SCHEMA_VERSION: i64 = 1;

/// Filters one criteria may hold (`RULE_CRITERIA_MAX_FILTERS`).
pub const RULE_CRITERIA_MAX_FILTERS: usize = 50;

/// Longest text a criteria value may be (`RULE_CRITERIA_MAX_STRING_LENGTH`).
pub const RULE_CRITERIA_MAX_STRING_LENGTH: usize = 500;

/// Most ids a relation value may name (`RULE_CRITERIA_MAX_RELATION_VALUES`).
pub const RULE_CRITERIA_MAX_RELATION_VALUES: usize = 100;

/// Whether `pattern` is a regular expression the rule engines can run
/// (`RulePatternMatchUtil.isValidRegex`).
pub fn is_valid_rule_regex(pattern: &str) -> bool {
    rule_patterns::is_valid_regex(pattern)
}

/// Whether `pattern` is read as a `*` wildcard (`isGlobPattern`).
pub fn is_glob_pattern(pattern: &str) -> bool {
    rule_patterns::is_glob_pattern(pattern)
}

/// Whether a pattern is one the matcher can do something with: empty, a valid regular
/// expression, or a wildcard (`isSupportedPattern`). Anything else is a typo that can only
/// ever match nothing.
pub fn is_supported_pattern(pattern: &str) -> bool {
    rule_patterns::is_supported_pattern(pattern)
}

/// Whether `hostname` matches the `*` wildcard `pattern`, whole, without case
/// (`CidrMatchUtil.hostnameMatchesWildcard`): a greedy two-pointer match.
pub fn hostname_matches_wildcard(hostname: &str, pattern: &str) -> bool {
    let glob: Vec<char> = pattern.trim().to_lowercase().chars().collect();
    if glob.len() > MAX_HOSTNAME_PATTERN_LENGTH {
        return false;
    }
    let text: Vec<char> = hostname.trim().to_lowercase().chars().collect();
    let (mut ti, mut gi) = (0usize, 0usize);
    let mut last_star: Option<usize> = None;
    let mut text_at_star = 0usize;
    while ti < text.len() {
        if gi < glob.len() && glob[gi] == '*' {
            last_star = Some(gi);
            text_at_star = ti;
            gi += 1;
        } else if gi < glob.len() && glob[gi] == text[ti] {
            gi += 1;
            ti += 1;
        } else if let Some(star) = last_star {
            gi = star + 1;
            text_at_star += 1;
            ti = text_at_star;
        } else {
            return false;
        }
    }
    while gi < glob.len() && glob[gi] == '*' {
        gi += 1;
    }
    gi == glob.len()
}

/// Whether `value` satisfies `pattern` (`RulePatternMatchUtil.matches`): an empty pattern is no
/// condition and matches everything; a missing value never matches one. Tried as a
/// case-insensitive, unanchored regular expression first, then as a wildcard when it holds a
/// `*`.
pub fn rule_pattern_matches(value: Option<&str>, pattern: Option<&str>) -> bool {
    rule_patterns::matches(value, pattern)
}

fn clamp_subject(value: Option<&str>) -> Option<String> {
    value.map(|value| value.chars().take(MAX_PATTERN_SUBJECT_LENGTH).collect())
}

/// Whether an SNMP `sysObjectID` matches `pattern` (`matchesOidPattern`): with a `*`, a whole
/// wildcard with literal dots; without, an arc prefix on sub-identifier boundaries, so
/// `1.3.6.1.4.1.9` never matches enterprise 94.
pub fn matches_oid_pattern(value: Option<&str>, pattern: &str) -> bool {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return false;
    };
    let oid = value.strip_prefix('.').unwrap_or(value);
    let oid_pattern = pattern.strip_prefix('.').unwrap_or(pattern);
    if oid_pattern.contains('*') {
        return hostname_matches_wildcard(oid, oid_pattern);
    }
    oid == oid_pattern || oid.starts_with(&format!("{oid_pattern}."))
}

/// A parsed IPv4 discovery target (`ScanTarget`): a CIDR block, or an octet range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanTarget {
    Cidr { network: u32, block_size: u64 },
    Octets([(u8, u8); 4]),
}

fn is_octet_text(text: &str) -> bool {
    !text.is_empty() && text.len() <= 3 && text.bytes().all(|b| b.is_ascii_digit())
}

/// `ScanTargetUtil.parse`: `192.168.1.0/24`, or four octets each a number or an inclusive
/// `low-high` range (`10.16-22.0-255.51-66`).
fn parse_scan_target(raw: &str) -> Option<ScanTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1000 {
        return None;
    }
    if let Some((address, prefix)) = trimmed.split_once('/') {
        let parts: Vec<&str> = address.split('.').collect();
        if parts.len() != 4
            || !parts.iter().all(|part| is_octet_text(part))
            || !is_octet_text(prefix)
        {
            return None;
        }
        let mut base: u32 = 0;
        for part in parts {
            let octet: u32 = part.parse().ok()?;
            if octet > 255 {
                return None;
            }
            base = (base << 8) | octet;
        }
        let prefix: u32 = prefix.parse().ok()?;
        if prefix > 32 {
            return None;
        }
        let host_bits = 32 - prefix;
        let mask = if host_bits >= 32 {
            0
        } else {
            u32::MAX << host_bits
        };
        return Some(ScanTarget::Cidr {
            network: base & mask,
            block_size: 1u64 << host_bits,
        });
    }
    let terms: Vec<&str> = trimmed.split('.').collect();
    if terms.len() != 4 {
        return None;
    }
    let mut ranges = [(0u8, 0u8); 4];
    for (index, term) in terms.iter().enumerate() {
        let (start, end) = match term.split_once('-') {
            Some((start, end)) => (start, end),
            None => (*term, *term),
        };
        if !is_octet_text(start) || !is_octet_text(end) {
            return None;
        }
        let start: u8 = start.parse().ok()?;
        let end: u8 = end.parse().ok()?;
        if start > end {
            return None;
        }
        ranges[index] = (start, end);
    }
    Some(ScanTarget::Octets(ranges))
}

fn ipv4_octets(ip: &str) -> Option<[u8; 4]> {
    let parts: Vec<&str> = ip.trim().split('.').collect();
    if parts.len() != 4 || !parts.iter().all(|part| is_octet_text(part)) {
        return None;
    }
    let mut octets = [0u8; 4];
    for (index, part) in parts.iter().enumerate() {
        octets[index] = part.parse().ok()?;
    }
    Some(octets)
}

/// Whether IPv4 address `ip` is in the discovery target `target` (`ScanTargetUtil.contains`).
/// A malformed target or address matches nothing.
pub fn scan_target_contains(target: &str, ip: &str) -> bool {
    let (Some(target), Some(octets)) = (parse_scan_target(target), ipv4_octets(ip)) else {
        return false;
    };
    match target {
        ScanTarget::Cidr {
            network,
            block_size,
        } => {
            let address = u64::from(u32::from_be_bytes(octets));
            address >= u64::from(network) && address < u64::from(network) + block_size
        }
        ScanTarget::Octets(ranges) => ranges
            .iter()
            .zip(octets)
            .all(|((start, end), octet)| octet >= *start && octet <= *end),
    }
}

/// An operator of a rule's conditions (`RuleCriteriaOperator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleCriteriaOperator {
    /// `Equals`.
    Equals,
    /// `NotEquals`.
    NotEquals,
    /// `Contains`.
    Contains,
    /// `DoesNotContain`.
    DoesNotContain,
    /// `StartsWith`.
    StartsWith,
    /// `EndsWith`.
    EndsWith,
    /// `MatchesPattern`.
    MatchesPattern,
    /// `DoesNotMatchPattern`.
    DoesNotMatchPattern,
    /// `HasAnyOf`.
    HasAnyOf,
    /// `HasAllOf`.
    HasAllOf,
    /// `HasNoneOf`.
    HasNoneOf,
}

impl RuleCriteriaOperator {
    /// The operator named `name`.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "Equals" => Self::Equals,
            "NotEquals" => Self::NotEquals,
            "Contains" => Self::Contains,
            "DoesNotContain" => Self::DoesNotContain,
            "StartsWith" => Self::StartsWith,
            "EndsWith" => Self::EndsWith,
            "MatchesPattern" => Self::MatchesPattern,
            "DoesNotMatchPattern" => Self::DoesNotMatchPattern,
            "HasAnyOf" => Self::HasAnyOf,
            "HasAllOf" => Self::HasAllOf,
            "HasNoneOf" => Self::HasNoneOf,
            _ => return None,
        })
    }

    fn is_relation(self) -> bool {
        matches!(self, Self::HasAnyOf | Self::HasAllOf | Self::HasNoneOf)
    }
}

/// One condition of a rule (`RuleCriteriaFilter`).
#[derive(Debug, Clone, PartialEq)]
pub struct RuleCriteriaFilter {
    /// What it looks at.
    pub field: String,
    /// How.
    pub operator: RuleCriteriaOperator,
    /// Against what.
    pub value: Value,
}

impl RuleCriteriaFilter {
    /// The value as text, as JavaScript's `String(value)` writes a scalar.
    pub fn value_text(&self) -> String {
        match &self.value {
            Value::String(text) => text.clone(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => number.to_string(),
            other => other.to_string(),
        }
    }
}

/// A rule's conditions, checked (`RuleCriteria`).
#[derive(Debug, Clone, PartialEq)]
pub struct RuleCriteria {
    /// Whether every condition must hold (`All`) or one (`Any`).
    pub all: bool,
    /// The conditions.
    pub filters: Vec<RuleCriteriaFilter>,
}

fn is_criteria_value(value: &Value) -> bool {
    match value {
        Value::String(text) => {
            !text.trim().is_empty() && text.chars().count() <= RULE_CRITERIA_MAX_STRING_LENGTH
        }
        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
        Value::Bool(_) => true,
        Value::Array(items) => {
            !items.is_empty()
                && items.len() <= RULE_CRITERIA_MAX_RELATION_VALUES
                && items.iter().all(|item| {
                    item.as_str().is_some_and(|text| {
                        !text.trim().is_empty()
                            && text.chars().count() <= RULE_CRITERIA_MAX_STRING_LENGTH
                    })
                })
        }
        _ => false,
    }
}

fn parse_filter(value: &Value) -> Option<RuleCriteriaFilter> {
    let filter = value.as_object()?;
    if filter.len() != 3 {
        return None;
    }
    let field = filter.get("field")?.as_str()?;
    if field.trim().is_empty() || field.chars().count() > RULE_CRITERIA_MAX_STRING_LENGTH {
        return None;
    }
    let operator = RuleCriteriaOperator::parse(filter.get("operator")?.as_str()?)?;
    let value = filter.get("value")?;
    if !is_criteria_value(value) || operator.is_relation() != value.is_array() {
        return None;
    }
    if matches!(
        operator,
        RuleCriteriaOperator::MatchesPattern | RuleCriteriaOperator::DoesNotMatchPattern
    ) && !value.as_str().is_some_and(is_supported_pattern)
    {
        return None;
    }
    Some(RuleCriteriaFilter {
        field: field.to_string(),
        operator,
        value: value.clone(),
    })
}

/// `criteria` read as a rule's conditions, or `None` when it is not valid
/// (`isValidRuleCriteria`).
pub fn parse_rule_criteria(criteria: &Value) -> Option<RuleCriteria> {
    let object: &Map<String, Value> = criteria.as_object()?;
    if object.get("schemaVersion").and_then(Value::as_i64) != Some(RULE_CRITERIA_SCHEMA_VERSION) {
        return None;
    }
    let all = match object.get("filterCondition").and_then(Value::as_str) {
        Some("All") => true,
        Some("Any") => false,
        _ => return None,
    };
    let filters = object.get("filters")?.as_array()?;
    if filters.len() > RULE_CRITERIA_MAX_FILTERS {
        return None;
    }
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "schemaVersion" | "filterCondition" | "filters" | "isEnabled"
        )
    }) {
        return None;
    }
    if object
        .get("isEnabled")
        .is_some_and(|enabled| !enabled.is_boolean())
    {
        return None;
    }
    let filters: Option<Vec<RuleCriteriaFilter>> = filters.iter().map(parse_filter).collect();
    Some(RuleCriteria {
        all,
        filters: filters?,
    })
}

/// Whether `criteria` holds (`RuleCriteriaMatcher.matchesSync`): an invalid one never does,
/// one with no condition is `empty_result`.
pub fn criteria_matches(
    criteria: &Value,
    empty_result: bool,
    matches_filter: impl Fn(&RuleCriteriaFilter) -> bool,
) -> bool {
    let Some(criteria) = parse_rule_criteria(criteria) else {
        return false;
    };
    if criteria.filters.is_empty() {
        return empty_result;
    }
    if criteria.all {
        criteria.filters.iter().all(matches_filter)
    } else {
        criteria.filters.iter().any(matches_filter)
    }
}

/// A text condition (`matchesTextOperator`), compared without case; patterns by
/// `matches_pattern`. One whose pattern gave no answer holds neither way.
pub fn matches_text_operator(
    actual: Option<&str>,
    expected: &str,
    operator: RuleCriteriaOperator,
    matches_pattern: impl Fn(Option<&str>, &str) -> bool,
) -> bool {
    let actual_lower = actual.unwrap_or("").to_lowercase();
    let expected_lower = expected.to_lowercase();
    match operator {
        RuleCriteriaOperator::Equals => actual_lower == expected_lower,
        RuleCriteriaOperator::NotEquals => actual_lower != expected_lower,
        RuleCriteriaOperator::Contains => actual_lower.contains(&expected_lower),
        RuleCriteriaOperator::DoesNotContain => !actual_lower.contains(&expected_lower),
        RuleCriteriaOperator::StartsWith => actual_lower.starts_with(&expected_lower),
        RuleCriteriaOperator::EndsWith => actual_lower.ends_with(&expected_lower),
        RuleCriteriaOperator::MatchesPattern => matches_pattern(actual, expected),
        RuleCriteriaOperator::DoesNotMatchPattern => {
            answered(|| matches_pattern(actual, expected)) == Some(false)
        }
        _ => false,
    }
}

/// The columns of an auto import rule its matching reads (`AutoImportRuleCandidate`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutoImportRuleCandidate {
    /// Its structured conditions, when it has them.
    pub criteria: Option<Value>,
    /// The legacy address condition: a discovery target.
    pub ip_match_target: Option<String>,
    /// The legacy sysName pattern.
    pub sys_name_pattern: Option<String>,
    /// The legacy sysDescr pattern.
    pub sys_descr_pattern: Option<String>,
    /// The legacy sysObjectID pattern.
    pub sys_object_id_pattern: Option<String>,
    /// Whether hosts that answered ping alone are imported.
    pub include_ping_only_hosts: bool,
    /// Whether the rule vetoes instead of importing.
    pub is_exclusion: bool,
}

/// What a discovered host shows of itself to a rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveredHostFacts {
    /// Its address.
    pub ip_address: Option<String>,
    /// Its SNMP sysName.
    pub sys_name: Option<String>,
    /// Its SNMP sysDescr.
    pub sys_descr: Option<String>,
    /// Its SNMP sysObjectID.
    pub sys_object_id: Option<String>,
    /// Whether it answered SNMP; `None` on scans from before the field.
    pub snmp_reachable: Option<bool>,
}

impl DiscoveredHostFacts {
    /// A host as a scan stores it (`DiscoveredNetworkDevice`).
    pub fn of(host: &Value) -> Self {
        let text = |key: &str| host.get(key).and_then(Value::as_str).map(str::to_string);
        Self {
            ip_address: text("ipAddress"),
            sys_name: text("sysName"),
            sys_descr: text("sysDescr"),
            sys_object_id: text("sysObjectId"),
            snmp_reachable: host.get("snmpReachable").and_then(Value::as_bool),
        }
    }

    /// Whether it answered ping and not SNMP (`isPingOnlyDiscoveredHost`).
    pub fn is_ping_only(&self) -> bool {
        self.snmp_reachable == Some(false)
    }
}

fn configured(value: &Option<String>) -> &str {
    value.as_deref().map(str::trim).unwrap_or("")
}

impl AutoImportRuleCandidate {
    /// A rule's row as read with its matching columns (`criteria`, `ipMatchTarget`,
    /// `sysNamePattern`, `sysDescrPattern`, `sysObjectIdPattern`, `includePingOnlyHosts`,
    /// `isExclusion`); a column the row lacks reads as unset.
    pub fn of_row(row: &sqlx::postgres::PgRow) -> Self {
        use sqlx::Row;
        let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
        Self {
            criteria: row.try_get::<Option<Value>, _>("criteria").ok().flatten(),
            ip_match_target: text("ipMatchTarget"),
            sys_name_pattern: text("sysNamePattern"),
            sys_descr_pattern: text("sysDescrPattern"),
            sys_object_id_pattern: text("sysObjectIdPattern"),
            include_ping_only_hosts: row.try_get("includePingOnlyHosts").unwrap_or(false),
            is_exclusion: row.try_get("isExclusion").unwrap_or(false),
        }
    }
}

/// Whether `rule`'s conditions all match `host` (`AutoImportRuleMatcher.ruleMatchesHost`). An
/// import rule takes a host that answered ping alone only when it opted in; an exclusion vetoes
/// whatever the host answered. A rule with no condition matches nothing.
pub fn auto_import_rule_matches_host(
    rule: &AutoImportRuleCandidate,
    host: &DiscoveredHostFacts,
) -> bool {
    if !rule.is_exclusion && !rule.include_ping_only_hosts && host.is_ping_only() {
        return false;
    }
    if let Some(criteria) = rule
        .criteria
        .as_ref()
        .filter(|criteria| !criteria.is_null())
    {
        return criteria_matches(criteria, false, |filter| {
            auto_import_filter_matches(filter, host)
        });
    }
    let ip_target = configured(&rule.ip_match_target);
    let sys_name = configured(&rule.sys_name_pattern);
    let sys_descr = configured(&rule.sys_descr_pattern);
    let sys_object_id = configured(&rule.sys_object_id_pattern);
    if ip_target.is_empty()
        && sys_name.is_empty()
        && sys_descr.is_empty()
        && sys_object_id.is_empty()
    {
        return false;
    }
    if !ip_target.is_empty()
        && !host
            .ip_address
            .as_deref()
            .is_some_and(|ip| scan_target_contains(ip_target, ip))
    {
        return false;
    }
    if !sys_name.is_empty()
        && !rule_pattern_matches(
            clamp_subject(host.sys_name.as_deref()).as_deref(),
            Some(sys_name),
        )
    {
        return false;
    }
    if !sys_descr.is_empty()
        && !rule_pattern_matches(
            clamp_subject(host.sys_descr.as_deref()).as_deref(),
            Some(sys_descr),
        )
    {
        return false;
    }
    if !sys_object_id.is_empty()
        && !matches_oid_pattern(
            clamp_subject(host.sys_object_id.as_deref()).as_deref(),
            sys_object_id,
        )
    {
        return false;
    }
    true
}

/// One structured condition of an auto import rule (`matchesConfiguredFilter`).
fn auto_import_filter_matches(filter: &RuleCriteriaFilter, host: &DiscoveredHostFacts) -> bool {
    let expected = filter.value_text();
    match filter.field.as_str() {
        "ipMatchTarget" => matches_text_operator(
            host.ip_address.as_deref(),
            &expected,
            filter.operator,
            |actual, pattern| scan_target_contains(pattern, actual.unwrap_or("")),
        ),
        "sysNamePattern" => matches_text_operator(
            clamp_subject(host.sys_name.as_deref()).as_deref(),
            &expected,
            filter.operator,
            |actual, pattern| rule_pattern_matches(actual, Some(pattern)),
        ),
        "sysDescrPattern" => matches_text_operator(
            clamp_subject(host.sys_descr.as_deref()).as_deref(),
            &expected,
            filter.operator,
            |actual, pattern| rule_pattern_matches(actual, Some(pattern)),
        ),
        "sysObjectIdPattern" => matches_text_operator(
            clamp_subject(host.sys_object_id.as_deref()).as_deref(),
            &expected,
            filter.operator,
            matches_oid_pattern,
        ),
        _ => false,
    }
}

/// What a rule set says about one host (`AutoImportHostEvaluation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoImportHostEvaluation {
    /// An exclusion rule vetoed it: its index.
    Excluded(usize),
    /// Import rules matched it: their indexes.
    Imported(Vec<usize>),
    /// No import rule matched it.
    NotMatched,
}

/// `AutoImportRuleMatcher.evaluateHost`: exclusions first, then the import rules that match. An
/// exclusion that may match, as its pattern gave no answer, vetoes the host too: a later run can
/// still import it.
pub fn evaluate_auto_import_host(
    project_id: Uuid,
    rules: &[AutoImportRuleCandidate],
    host: &DiscoveredHostFacts,
) -> AutoImportHostEvaluation {
    let evaluation = RuleEvaluation::of("NetworkDeviceAutoImportRule", Some(project_id));
    evaluate_host(&evaluation, rules, host)
}

fn evaluate_host(
    evaluation: &RuleEvaluation<'_>,
    rules: &[AutoImportRuleCandidate],
    host: &DiscoveredHostFacts,
) -> AutoImportHostEvaluation {
    let matches = |rule: &AutoImportRuleCandidate| {
        evaluation.ask(|| answered(|| auto_import_rule_matches_host(rule, host)))
    };
    if let Some(index) = rules
        .iter()
        .position(|rule| rule.is_exclusion && matches(rule) != Some(false))
    {
        return AutoImportHostEvaluation::Excluded(index);
    }
    let matched: Vec<usize> = rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| !rule.is_exclusion && matches(rule) == Some(true))
        .map(|(index, _)| index)
        .collect();
    if matched.is_empty() {
        AutoImportHostEvaluation::NotMatched
    } else {
        AutoImportHostEvaluation::Imported(matched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn host(ip: &str, sys_name: Option<&str>, snmp: Option<bool>) -> DiscoveredHostFacts {
        DiscoveredHostFacts {
            ip_address: Some(ip.to_string()),
            sys_name: sys_name.map(str::to_string),
            sys_descr: None,
            sys_object_id: None,
            snmp_reachable: snmp,
        }
    }

    #[test]
    fn patterns_are_regular_expressions_first_and_wildcards_as_well() {
        assert!(rule_pattern_matches(Some("core-SW-01"), Some("sw-0")));
        assert!(rule_pattern_matches(Some("store-0664-ap"), Some("*0664*")));
        assert!(!rule_pattern_matches(Some("store-0665"), Some("*0664*")));
        assert!(rule_pattern_matches(Some("anything"), Some("  ")));
        assert!(rule_pattern_matches(None, None));
        assert!(!rule_pattern_matches(None, Some("x")));
        assert!(!rule_pattern_matches(
            Some("switch-(01"),
            Some("switch-(01")
        ));
        assert!(is_supported_pattern("*0664*"));
        assert!(!is_supported_pattern("switch-(01"));
        assert!(is_supported_pattern(""));
        // JavaScript's syntax, as Node and every other rule of the server read a pattern: an
        // inline flag is no regular expression, `[^]` is any character, and `\d` a digit.
        assert!(!is_valid_rule_regex("(?i)switch"));
        assert!(!rule_pattern_matches(
            Some("core-switch-01"),
            Some("(?i)switch")
        ));
        assert!(is_valid_rule_regex("sw[^]01"));
        assert!(rule_pattern_matches(Some("core-sw-01"), Some("sw[^]01")));
        assert!(rule_pattern_matches(Some("ap-0664"), Some("ap-\\d{4}")));
        assert!(hostname_matches_wildcard(
            "Core.Example.COM",
            "*.example.com"
        ));
        assert!(!hostname_matches_wildcard(
            "core.example.org",
            "*.example.com"
        ));
    }

    #[test]
    fn oid_patterns_match_arcs_not_prefixes_of_numbers() {
        assert!(matches_oid_pattern(
            Some("1.3.6.1.4.1.9.1.1"),
            "1.3.6.1.4.1.9"
        ));
        assert!(matches_oid_pattern(Some(".1.3.6.1.4.1.9"), "1.3.6.1.4.1.9"));
        assert!(!matches_oid_pattern(
            Some("1.3.6.1.4.1.94.1"),
            "1.3.6.1.4.1.9"
        ));
        assert!(matches_oid_pattern(
            Some("1.3.6.1.4.1.9.12"),
            "1.3.6.1.4.1.9.*"
        ));
        assert!(!matches_oid_pattern(
            Some("1.3.6.1.4.1.990"),
            "1.3.6.1.4.1.9.*"
        ));
        assert!(!matches_oid_pattern(None, "1.3"));
    }

    #[test]
    fn scan_targets_hold_cidr_blocks_and_octet_ranges() {
        assert!(scan_target_contains("10.0.0.0/24", "10.0.0.17"));
        assert!(!scan_target_contains("10.0.0.0/24", "10.0.1.17"));
        assert!(scan_target_contains("10.16-22.0-255.51-66", "10.20.4.60"));
        assert!(!scan_target_contains("10.16-22.0-255.51-66", "10.20.4.70"));
        assert!(scan_target_contains("192.168.1.5", "192.168.1.5"));
        assert!(scan_target_contains("0.0.0.0/0", "8.8.8.8"));
        assert!(!scan_target_contains("not a target", "10.0.0.1"));
        assert!(!scan_target_contains("10.0.0.0/24", "fe80::1"));
    }

    #[test]
    fn a_rule_with_no_condition_imports_nothing() {
        let empty = AutoImportRuleCandidate::default();
        assert!(!auto_import_rule_matches_host(
            &empty,
            &host("10.0.0.1", Some("sw"), Some(true))
        ));
        let empty_criteria = AutoImportRuleCandidate {
            criteria: Some(json!({"schemaVersion": 1, "filterCondition": "All", "filters": []})),
            ..AutoImportRuleCandidate::default()
        };
        assert!(!auto_import_rule_matches_host(
            &empty_criteria,
            &host("10.0.0.1", Some("sw"), Some(true))
        ));
    }

    #[test]
    fn an_exclusion_without_an_answer_vetoes_the_host() {
        let by_name = |pattern: &str, is_exclusion: bool| AutoImportRuleCandidate {
            sys_name_pattern: Some(pattern.to_string()),
            is_exclusion,
            ..AutoImportRuleCandidate::default()
        };
        let by_address = AutoImportRuleCandidate {
            ip_match_target: Some("10.0.0.0/24".to_string()),
            ..AutoImportRuleCandidate::default()
        };
        let rules = [by_address, by_name("^print", false), by_name("^core", true)];
        let printer = host("10.0.0.5", Some("printer-5"), Some(true));
        assert_eq!(
            evaluate_auto_import_host(Uuid::nil(), &rules, &printer),
            AutoImportHostEvaluation::Imported(vec![0, 1])
        );
        // No pattern has an answer any more: of the rules that import, only the address counts.
        let evaluation = RuleEvaluation::without_time();
        assert_eq!(
            evaluate_host(&evaluation, &rules, &printer),
            AutoImportHostEvaluation::Excluded(2)
        );
        assert_eq!(
            evaluate_host(&evaluation, &rules[..2], &printer),
            AutoImportHostEvaluation::Imported(vec![0])
        );
        for operator in [
            RuleCriteriaOperator::MatchesPattern,
            RuleCriteriaOperator::DoesNotMatchPattern,
        ] {
            let holds = |name: &str| {
                matches_text_operator(Some(name), "^core", operator, |actual, pattern| {
                    rule_pattern_matches(actual, Some(pattern))
                })
            };
            assert_ne!(holds("core-1"), holds("printer-5"));
            assert!(!evaluation.matches(|| holds("core-1")));
            assert!(!evaluation.matches(|| holds("printer-5")));
        }
    }

    #[test]
    fn exclusions_veto_ping_only_hosts_too() {
        let import = AutoImportRuleCandidate {
            ip_match_target: Some("10.0.0.0/24".to_string()),
            include_ping_only_hosts: true,
            ..AutoImportRuleCandidate::default()
        };
        let exclusion = AutoImportRuleCandidate {
            ip_match_target: Some("10.0.0.5".to_string()),
            is_exclusion: true,
            ..AutoImportRuleCandidate::default()
        };
        let rules = [import.clone(), exclusion];
        let printer = host("10.0.0.5", None, Some(false));
        assert_eq!(
            evaluate_auto_import_host(Uuid::nil(), &rules, &printer),
            AutoImportHostEvaluation::Excluded(1)
        );
        let phone = host("10.0.0.6", None, Some(false));
        assert_eq!(
            evaluate_auto_import_host(Uuid::nil(), &rules, &phone),
            AutoImportHostEvaluation::Imported(vec![0])
        );
        // Without the opt-in a ping-only host is not imported; an SNMP one, or one from an old
        // scan, is.
        let snmp_only = AutoImportRuleCandidate {
            include_ping_only_hosts: false,
            ..import
        };
        assert!(!auto_import_rule_matches_host(&snmp_only, &phone));
        assert!(auto_import_rule_matches_host(
            &snmp_only,
            &host("10.0.0.7", None, None)
        ));
    }

    #[test]
    fn structured_conditions_are_read_as_node_reads_them() {
        let rule = AutoImportRuleCandidate {
            criteria: Some(json!({
                "schemaVersion": 1,
                "filterCondition": "All",
                "filters": [
                    {"field": "ipMatchTarget", "operator": "MatchesPattern", "value": "10.1.0.0/16"},
                    {"field": "sysNamePattern", "operator": "StartsWith", "value": "Core"}
                ]
            })),
            ..AutoImportRuleCandidate::default()
        };
        assert!(auto_import_rule_matches_host(
            &rule,
            &host("10.1.2.3", Some("core-1"), Some(true))
        ));
        assert!(!auto_import_rule_matches_host(
            &rule,
            &host("10.2.2.3", Some("core-1"), Some(true))
        ));
        let any = AutoImportRuleCandidate {
            criteria: Some(json!({
                "schemaVersion": 1,
                "filterCondition": "Any",
                "filters": [
                    {"field": "sysNamePattern", "operator": "Equals", "value": "edge"},
                    {"field": "sysNamePattern", "operator": "Contains", "value": "core"}
                ]
            })),
            ..AutoImportRuleCandidate::default()
        };
        assert!(auto_import_rule_matches_host(
            &any,
            &host("10.1.2.3", Some("CORE-1"), None)
        ));
        // Invalid criteria match nothing, even with legacy fields set.
        let invalid = AutoImportRuleCandidate {
            criteria: Some(json!({"schemaVersion": 2, "filterCondition": "All", "filters": []})),
            ip_match_target: Some("10.0.0.0/8".to_string()),
            ..AutoImportRuleCandidate::default()
        };
        assert!(!auto_import_rule_matches_host(
            &invalid,
            &host("10.1.2.3", None, None)
        ));
    }

    #[test]
    fn rule_matching_patterns_cidrs_operators_and_validation_edge_cases() {
        assert!(is_valid_rule_regex("^core-[0-9]+$"));
        assert!(!is_valid_rule_regex("[unclosed"));
        assert!(is_glob_pattern("core-*"));
        assert!(is_supported_pattern(""));
        assert!(is_supported_pattern("core-*"));
        assert!(!is_supported_pattern("[unclosed"));

        // Wildcard edge cases: too long, trailing stars, backtracking
        let too_long = "a".repeat(MAX_HOSTNAME_PATTERN_LENGTH + 1);
        assert!(!hostname_matches_wildcard("a", &too_long));
        assert!(hostname_matches_wildcard("router-01", "router-*01***"));
        assert!(!hostname_matches_wildcard("router-02", "router-*01"));
        assert!(rule_pattern_matches(Some("Core-Switch"), Some("core*")));
        assert!(!rule_pattern_matches(None, Some("core*")));

        // OID patterns: None, leading dot, wildcard, boundary check
        assert!(!matches_oid_pattern(None, "1.3.6.1"));
        assert!(!matches_oid_pattern(Some("   "), "1.3.6.1"));
        assert!(matches_oid_pattern(
            Some(".1.3.6.1.4.1.9.1"),
            ".1.3.6.1.4.1.9"
        ));
        assert!(!matches_oid_pattern(
            Some("1.3.6.1.4.1.94.1"),
            "1.3.6.1.4.1.9"
        ));
        assert!(matches_oid_pattern(Some("1.3.6.1.4.1.9.9"), "1.3.6.*.9"));

        // scan_target_contains: /0, /32, octet ranges, malformed inputs
        assert!(scan_target_contains("0.0.0.0/0", "203.0.113.5"));
        assert!(scan_target_contains("10.16-22.0-255.51-66", "10.18.100.60"));
        assert!(!scan_target_contains(
            "10.16-22.0-255.51-66",
            "10.23.100.60"
        ));
        for bad_target in [
            "",
            &"1".repeat(1001),
            "10.0.0/24",
            "256.0.0.0/24",
            "10.0.0.0/33",
            "10.0.0",
            "10.20-10.0.1",
            "10.abc.0.1",
        ] {
            assert!(
                !scan_target_contains(bad_target, "10.0.0.1"),
                "{bad_target}"
            );
        }
        assert!(!scan_target_contains("10.0.0.0/24", "not-an-ip"));

        // RuleCriteriaOperator::parse all 11 + unknown
        for (name, op) in [
            ("Equals", RuleCriteriaOperator::Equals),
            ("NotEquals", RuleCriteriaOperator::NotEquals),
            ("Contains", RuleCriteriaOperator::Contains),
            ("DoesNotContain", RuleCriteriaOperator::DoesNotContain),
            ("StartsWith", RuleCriteriaOperator::StartsWith),
            ("EndsWith", RuleCriteriaOperator::EndsWith),
            ("MatchesPattern", RuleCriteriaOperator::MatchesPattern),
            (
                "DoesNotMatchPattern",
                RuleCriteriaOperator::DoesNotMatchPattern,
            ),
            ("HasAnyOf", RuleCriteriaOperator::HasAnyOf),
            ("HasAllOf", RuleCriteriaOperator::HasAllOf),
            ("HasNoneOf", RuleCriteriaOperator::HasNoneOf),
        ] {
            assert_eq!(RuleCriteriaOperator::parse(name), Some(op));
        }
        assert_eq!(RuleCriteriaOperator::parse("Unknown"), None);

        // RuleCriteriaFilter::value_text all types
        for (val, expected) in [
            (json!("hi"), "hi"),
            (json!(true), "true"),
            (json!(42), "42"),
            (json!(["a"]), "[\"a\"]"),
        ] {
            let f = RuleCriteriaFilter {
                field: "f".into(),
                operator: RuleCriteriaOperator::Equals,
                value: val,
            };
            assert_eq!(f.value_text(), expected);
        }

        // parse_rule_criteria rejections & empty_result
        for bad in [
            json!("not-obj"),
            json!({"schemaVersion": 1, "filterCondition": "Xor", "filters": []}),
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [], "extra": 1}),
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [], "isEnabled": "yes"}),
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [{"field": "a", "operator": "Equals"}]}),
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [{"field": "  ", "operator": "Equals", "value": "x"}]}),
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [{"field": "a", "operator": "Equals", "value": ["x"]}]}),
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [{"field": "a", "operator": "HasAnyOf", "value": "x"}]}),
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [{"field": "a", "operator": "HasAnyOf", "value": []}]}),
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [{"field": "a", "operator": "Equals", "value": null}]}),
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [{"field": "a", "operator": "MatchesPattern", "value": "[bad"}]}),
        ] {
            assert!(parse_rule_criteria(&bad).is_none(), "{bad}");
        }
        let many: Vec<Value> = (0..=RULE_CRITERIA_MAX_FILTERS)
            .map(|_| json!({"field": "a", "operator": "Equals", "value": "x"}))
            .collect();
        assert!(parse_rule_criteria(&json!({
            "schemaVersion": 1, "filterCondition": "All", "filters": many
        }))
        .is_none());

        let valid_empty =
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [], "isEnabled": true});
        assert!(criteria_matches(&valid_empty, true, |_| false));
        assert!(!criteria_matches(&valid_empty, false, |_| true));
        let valid_num_bool = json!({
            "schemaVersion": 1,
            "filterCondition": "All",
            "filters": [
                {"field": "n", "operator": "Equals", "value": 5},
                {"field": "b", "operator": "Equals", "value": true},
                {"field": "r", "operator": "HasAnyOf", "value": ["id-1"]}
            ]
        });
        assert!(parse_rule_criteria(&valid_num_bool).is_some());

        // matches_text_operator all text operators
        assert!(matches_text_operator(
            Some("Core-1"),
            "core-1",
            RuleCriteriaOperator::Equals,
            |_, _| false
        ));
        assert!(matches_text_operator(
            Some("Core-1"),
            "edge",
            RuleCriteriaOperator::NotEquals,
            |_, _| false
        ));
        assert!(matches_text_operator(
            Some("Core-1"),
            "ore",
            RuleCriteriaOperator::Contains,
            |_, _| false
        ));
        assert!(matches_text_operator(
            Some("Core-1"),
            "xyz",
            RuleCriteriaOperator::DoesNotContain,
            |_, _| false
        ));
        assert!(matches_text_operator(
            Some("Core-1"),
            "core",
            RuleCriteriaOperator::StartsWith,
            |_, _| false
        ));
        assert!(matches_text_operator(
            Some("Core-1"),
            "-1",
            RuleCriteriaOperator::EndsWith,
            |_, _| false
        ));
        assert!(matches_text_operator(
            Some("Core-1"),
            "core*",
            RuleCriteriaOperator::MatchesPattern,
            |a, p| rule_pattern_matches(a, Some(p))
        ));
        assert!(matches_text_operator(
            Some("Core-1"),
            "edge*",
            RuleCriteriaOperator::DoesNotMatchPattern,
            |a, p| rule_pattern_matches(a, Some(p))
        ));
        assert!(!matches_text_operator(
            Some("Core-1"),
            "x",
            RuleCriteriaOperator::HasAnyOf,
            |_, _| true
        ));

        // auto_import_filter_matches across all 4 fields + unknown + legacy sys_name/sys_descr/sys_object_id mismatches
        let host = DiscoveredHostFacts {
            ip_address: Some("10.20.0.5".into()),
            sys_name: Some("core-sw-1".into()),
            sys_descr: Some("Cisco IOS XE".into()),
            sys_object_id: Some("1.3.6.1.4.1.9.1.1".into()),
            ..DiscoveredHostFacts::default()
        };
        for (field, val, expected) in [
            ("ipMatchTarget", "10.20.0.0/24", true),
            ("sysNamePattern", "core-*", true),
            ("sysDescrPattern", "*Cisco*", true),
            ("sysObjectIdPattern", "1.3.6.1.4.1.9.*", true),
            ("unknownField", "x", false),
        ] {
            let filter = RuleCriteriaFilter {
                field: field.into(),
                operator: RuleCriteriaOperator::MatchesPattern,
                value: json!(val),
            };
            assert_eq!(
                auto_import_filter_matches(&filter, &host),
                expected,
                "{field}"
            );
        }
        let legacy_bad_name = AutoImportRuleCandidate {
            sys_name_pattern: Some("edge-*".into()),
            ..AutoImportRuleCandidate::default()
        };
        assert!(!auto_import_rule_matches_host(&legacy_bad_name, &host));
        let legacy_bad_descr = AutoImportRuleCandidate {
            sys_descr_pattern: Some("*Juniper*".into()),
            ..AutoImportRuleCandidate::default()
        };
        assert!(!auto_import_rule_matches_host(&legacy_bad_descr, &host));
        let legacy_bad_oid = AutoImportRuleCandidate {
            sys_object_id_pattern: Some("1.3.6.1.4.1.2636.*".into()),
            ..AutoImportRuleCandidate::default()
        };
        assert!(!auto_import_rule_matches_host(&legacy_bad_oid, &host));
    }
}

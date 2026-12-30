//! The watchlists a Sigma rule reads (`SigmaWatchlists.ts`, `SecurityWatchlist.ts`): a field with
//! `|expand` names a list between % signs, and matches when its value is on that list. A rule
//! names its lists; their values are bound to it before it is compiled, so a rule that names a
//! list the project does not have says so instead of matching nothing.

use super::{DetectionRuleDefinition, SigmaRule, SigmaValue};
use crate::log_parsers::js::js_trim;
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

/// The modifier of a field that reads a list (`SECURITY_WATCHLIST_MODIFIER`).
pub const WATCHLIST_MODIFIER: &str = "expand";
/// The type of a list of addresses and ranges of them (`SecurityEntityType.IpAddress`).
pub const IP_ADDRESS: &str = "IP Address";
/// The longest name a list has.
pub const WATCHLIST_NAME_MAX_LENGTH: usize = 50;

/// The feed whose live indicators are a list's values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchlistFeed {
    /// The project.
    pub project_id: String,
    /// The feed.
    pub feed_id: String,
    /// The kinds of its indicators the list reads.
    pub indicator_types: Vec<String>,
}

/// A watchlist as a read compares with it (`SigmaWatchlist`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SigmaWatchlist {
    /// Its name.
    pub name: String,
    /// What its values are.
    pub entity_type: String,
    /// Values compared whole, in lower case.
    pub exact_values: Vec<String>,
    /// Values holding `*`, in lower case.
    pub patterns: Vec<String>,
    /// Ranges of addresses.
    pub ranges: Vec<String>,
    /// The feed it follows, when it follows one.
    pub feed: Option<WatchlistFeed>,
}

/// Watchlists by the key of their name ([`name_key`]).
pub type SigmaWatchlists = BTreeMap<String, SigmaWatchlist>;

/// What two spellings of one list's name share.
pub fn name_key(name: &str) -> String {
    js_trim(name).to_lowercase()
}

/// Whether a list may have this name.
pub fn is_watchlist_name(name: &str) -> bool {
    let name = js_trim(name);
    name.len() <= WATCHLIST_NAME_MAX_LENGTH
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The name a rule's value writes between % signs (`readSecurityWatchlistPlaceholder`).
pub fn read_placeholder(value: &SigmaValue) -> Option<&str> {
    let SigmaValue::Text(text) = value else {
        return None;
    };
    js_trim(text)
        .strip_prefix('%')?
        .strip_suffix('%')
        .filter(|name| is_watchlist_name(name))
}

/// What a rule naming lists the project does not have says.
pub fn missing_message(names: &[String]) -> String {
    let list = names.join(", ");
    if names.len() > 1 {
        format!("There are no watchlists named {list} in this project. Create them under Security Events > Detections > Watchlists, or fix their names in the rule.")
    } else {
        format!("There is no watchlist named {list} in this project. Create it under Security Events > Detections > Watchlists, or fix its name in the rule.")
    }
}

/// The lists a rule names, each once: its key and the name as the rule first writes it.
pub fn rule_references(rule: &SigmaRule) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    rule.selections
        .iter()
        .flat_map(|selection| selection.field_maps.iter().flatten())
        .filter(|requirement| requirement.has(WATCHLIST_MODIFIER))
        .flat_map(|requirement| requirement.values.iter().filter_map(read_placeholder))
        .map(|name| (name_key(name), name.to_owned()))
        .filter(|(key, _)| seen.insert(key.clone()))
        .collect()
}

/// The lists every rule of a detection rule names, each once.
pub fn definition_references(definition: &DetectionRuleDefinition) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    definition
        .rules()
        .into_iter()
        .flat_map(rule_references)
        .filter(|(key, _)| seen.insert(key.clone()))
        .collect()
}

/// The lists a detection rule's YAML names; none when it is not read.
pub fn yaml_references(yaml: &str) -> Vec<(String, String)> {
    if !yaml.contains("|expand") {
        return Vec::new();
    }
    super::parse_definition(yaml, None)
        .map(|definition| definition_references(&definition))
        .unwrap_or_default()
}

fn bind_rule(rule: &mut SigmaRule, watchlists: &SigmaWatchlists) {
    let references = rule_references(rule);
    if !references.is_empty() {
        rule.watchlists = Some(
            references
                .into_iter()
                .filter_map(|(key, _)| Some((key.clone(), watchlists.get(&key)?.clone())))
                .collect(),
        );
    }
}

/// Gives each rule of a detection rule the values of the lists it names
/// (`SecurityWatchlistReader.bind`).
///
/// # Errors
///
/// When `watchlists` does not hold one of them, naming it.
pub fn bind(
    mut definition: DetectionRuleDefinition,
    watchlists: &SigmaWatchlists,
) -> Result<DetectionRuleDefinition, String> {
    let missing: Vec<String> = definition_references(&definition)
        .into_iter()
        .filter(|(key, _)| !watchlists.contains_key(key))
        .map(|(_, name)| name)
        .collect();
    if !missing.is_empty() {
        return Err(missing_message(&missing));
    }
    match &mut definition {
        DetectionRuleDefinition::Single { rule, .. } => bind_rule(rule, watchlists),
        DetectionRuleDefinition::Correlation { steps, .. } => {
            for step in steps {
                if let Some(rule) = &mut step.rule {
                    bind_rule(rule, watchlists);
                }
                if let Some(count) = &mut step.count {
                    for rule in &mut count.rules {
                        bind_rule(rule, watchlists);
                    }
                }
            }
        }
    }
    Ok(definition)
}

/// The kinds of indicators a list of `entity_type` reads from a feed
/// (`getSecurityWatchlistFeedIndicatorTypes`); none for a type no feed has.
pub fn feed_indicator_types(entity_type: &str) -> &'static [&'static str] {
    match entity_type {
        IP_ADDRESS => &["ipv4-addr", "ipv6-addr"],
        "File Hash" => &["file-hash-sha256", "file-hash-sha1", "file-hash-md5"],
        "Domain" => &["domain-name"],
        "URL" => &["url"],
        _ => &[],
    }
}

/// A value as a list keeps it: trimmed, each run of `*` one.
pub fn normalize_value(value: &str) -> String {
    let mut text = js_trim(value).to_owned();
    while text.contains("**") {
        text = text.replace("**", "*");
    }
    text
}

/// Whether a value is a range of addresses (`isDetectionRuleExceptionCidr`).
pub fn is_address_range(value: &str) -> bool {
    let Some((address, prefix)) = js_trim(value).split_once('/') else {
        return false;
    };
    let is_prefix = (1..=3).contains(&prefix.len()) && prefix.chars().all(|c| c.is_ascii_digit());
    let maximum = if address.contains(':') { 128 } else { 32 };
    is_prefix
        && address.parse::<IpAddr>().is_ok()
        && prefix.parse::<u16>().is_ok_and(|length| length <= maximum)
}

/// A list's values by how each is compared (`splitSecurityWatchlistValues`): whole, as a pattern,
/// or as a range of addresses. A bare `*` would match everything, and is left out.
pub fn split_values<'a>(
    values: impl IntoIterator<Item = &'a str>,
    entity_type: &str,
) -> SigmaWatchlist {
    let mut list = SigmaWatchlist {
        entity_type: entity_type.to_owned(),
        ..SigmaWatchlist::default()
    };
    let mut seen = BTreeSet::new();
    for value in values {
        let value = normalize_value(value);
        let key = value.to_lowercase();
        if value.is_empty() || value == "*" || !seen.insert(key.clone()) {
            continue;
        }
        if entity_type == IP_ADDRESS && is_address_range(&value) {
            list.ranges.push(value);
        } else if value.contains('*') {
            list.patterns.push(key);
        } else {
            list.exact_values.push(key);
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sigma::parse_definition;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const RULE: &str = "title: T\ndetection:\n  a:\n    principalUser|expand: ['%VIP_users%', '%admins%']\n  b:\n    principalIp|expand: '%vip_users%'\n  condition: a or b";

    #[test]
    fn a_rule_names_each_of_its_lists_once_whatever_their_case() {
        assert_eq!(
            yaml_references(RULE),
            [
                ("vip_users".to_owned(), "VIP_users".to_owned()),
                ("admins".to_owned(), "admins".to_owned())
            ]
        );
        assert!(yaml_references("title: |expand").is_empty());
        for (text, name) in [
            ("%vip_users%", Some("vip_users")),
            (" %A1% ", Some("A1")),
            ("%%", None),
            ("%1st%", None),
            ("%a%b%", None),
            ("vip_users", None),
        ] {
            assert_eq!(
                read_placeholder(&SigmaValue::Text(text.to_owned())),
                name,
                "{text}"
            );
        }
        assert_eq!(read_placeholder(&SigmaValue::Number(1.0)), None);
    }

    #[test]
    fn a_rule_is_given_its_lists_and_one_the_project_lacks_is_named() -> TestResult {
        let definition = parse_definition(RULE, None)?;
        let mut lists = SigmaWatchlists::new();
        lists.insert("vip_users".to_owned(), split_values(["Ana"], "User"));
        let refused = bind(definition.clone(), &lists).err().unwrap_or_default();
        assert!(refused.starts_with("There is no watchlist named admins in this project."));
        assert!(bind(definition.clone(), &SigmaWatchlists::new())
            .err()
            .unwrap_or_default()
            .starts_with("There are no watchlists named VIP_users, admins in this project."));
        lists.insert("admins".to_owned(), SigmaWatchlist::default());
        lists.insert("unread".to_owned(), SigmaWatchlist::default());
        let bound = bind(definition, &lists)?;
        let read = bound.rules()[0].watchlists.clone().ok_or("lists")?;
        assert_eq!(read.keys().collect::<Vec<_>>(), ["admins", "vip_users"]);
        assert_eq!(read["vip_users"].exact_values, ["ana"]);
        Ok(())
    }

    #[test]
    fn values_are_split_by_how_they_are_compared() {
        let list = split_values(
            [
                "10.0.0.0/8",
                " 10.0.0.1 ",
                "10.0.0.1",
                "10.1.**",
                "*",
                "",
                "2001:db8::/64",
                "2001:db8::/129",
                "10.0.0.0/33",
                "10.0.0.1/abc",
                "not-an-address/8",
            ],
            "IP Address",
        );
        assert_eq!(list.ranges, ["10.0.0.0/8", "2001:db8::/64"]);
        assert_eq!(list.patterns, ["10.1.*"]);
        assert_eq!(
            list.exact_values,
            [
                "10.0.0.1",
                "2001:db8::/129",
                "10.0.0.0/33",
                "10.0.0.1/abc",
                "not-an-address/8"
            ]
        );
        // A range is one only for a list of addresses.
        assert_eq!(
            split_values(["10.0.0.0/8"], "Host").exact_values,
            ["10.0.0.0/8"]
        );
    }
}

//! Whether a stored event may match a rule (`RealTimeEventScreen.ts`), read from its row before
//! it is queued for the rules that run as events arrive: `Yes` and `No` are what ClickHouse
//! answers, and `Maybe` whatever this reading cannot be sure of - a regular expression, a
//! watchlist, text ClickHouse folds its own way - so an event is never left out for a doubt.

use super::fields::{resolve_field, SigmaField};
use super::rule::matching_selections;
use super::watchlists::WATCHLIST_MODIFIER;
use super::{
    SigmaConditionNode, SigmaFieldRequirement, SigmaQuantifier, SigmaRule, SigmaSelection,
    SigmaValue,
};
use crate::log_parsers::js::{js_len, js_number_to_string};
use crate::log_parsers::NetworkAddressBlock;
use serde_json::Value;
use std::net::IpAddr;

/// The longest text that is read; longer may match.
const TEXT_LIMIT: usize = 65_536;

/// Whether an event matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenVerdict {
    /// It does.
    Yes,
    /// It does not.
    No,
    /// Only ClickHouse can say.
    Maybe,
}

use ScreenVerdict::{Maybe, No, Yes};

impl ScreenVerdict {
    fn of(holds: bool) -> Self {
        if holds {
            Yes
        } else {
            No
        }
    }

    fn not(self) -> Self {
        match self {
            Yes => No,
            No => Yes,
            Maybe => Maybe,
        }
    }

    /// Every one of them.
    fn all(verdicts: &[Self]) -> Self {
        if verdicts.contains(&No) {
            No
        } else if verdicts.contains(&Maybe) {
            Maybe
        } else {
            Yes
        }
    }

    /// Any of them.
    fn any(verdicts: &[Self]) -> Self {
        if verdicts.contains(&Yes) {
            Yes
        } else if verdicts.contains(&Maybe) {
            Maybe
        } else {
            No
        }
    }
}

/// What an event holds in a field.
enum Held<'a> {
    Text(&'a str),
    Number(f64),
    List(Vec<&'a str>),
    /// An attribute, when the event has it.
    Attribute(Option<&'a Value>),
}

impl<'a> Held<'a> {
    fn of(row: &'a Value, field: &str) -> Self {
        match resolve_field(field) {
            SigmaField::Text(column) => {
                Self::Text(row.get(column).and_then(Value::as_str).unwrap_or(""))
            }
            SigmaField::Number(column) => {
                Self::Number(row.get(column).and_then(Value::as_f64).unwrap_or(0.0))
            }
            SigmaField::Array(column) => Self::List(
                row.get(column)
                    .and_then(Value::as_array)
                    .map(|items| items.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default(),
            ),
            SigmaField::Attribute(key) => {
                Self::Attribute(row.get("attributes").and_then(|map| map.get(&key)))
            }
        }
    }

    /// As text, when that is sure.
    fn text(&self) -> Option<String> {
        match self {
            Self::Text(text) => Some((*text).to_owned()),
            Self::Number(number) => Some(js_number_to_string(*number)),
            Self::Attribute(None) => Some(String::new()),
            Self::Attribute(Some(Value::String(text))) => Some(text.clone()),
            Self::Attribute(Some(_)) | Self::List(_) => None,
        }
    }
}

/// A part of a pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Piece {
    Character(char),
    One,
    Any,
}

fn pieces_of(pattern: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut characters = pattern.chars().peekable();
    while let Some(character) = characters.next() {
        pieces.push(match character {
            '\\' => match characters.peek().copied() {
                Some(escaped @ ('*' | '?' | '\\')) => {
                    characters.next();
                    Piece::Character(escaped)
                }
                _ => Piece::Character('\\'),
            },
            '*' => Piece::Any,
            '?' => Piece::One,
            character => Piece::Character(character),
        });
    }
    pieces
}

/// Whether a text is a pattern, in time no worse than the two multiplied.
fn matches_pieces(text: &[char], pattern: &[Piece]) -> bool {
    let (mut at, mut piece) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while at < text.len() {
        match pattern.get(piece) {
            Some(Piece::Any) => {
                star = Some((piece, at));
                piece += 1;
            }
            Some(Piece::One) => (at, piece) = (at + 1, piece + 1),
            Some(Piece::Character(wanted)) if *wanted == text[at] => {
                (at, piece) = (at + 1, piece + 1);
            }
            _ => match star {
                Some((starred, from)) => {
                    star = Some((starred, from + 1));
                    (at, piece) = (from + 1, starred + 1);
                }
                None => return false,
            },
        }
    }
    pattern[piece..].iter().all(|piece| *piece == Piece::Any)
}

fn is_plain_ascii(text: &str) -> bool {
    text.bytes()
        .all(|byte| matches!(byte, b' '..=b'~' | b'\t' | b'\r' | b'\n'))
}

fn canonical_ip(text: &str) -> Option<String> {
    match text.trim().parse::<IpAddr>().ok()? {
        IpAddr::V4(v4) => Some(v4.to_string()),
        IpAddr::V6(v6) => Some(
            v6.to_ipv4_mapped()
                .map_or_else(|| v6.to_string(), |v4| v4.to_string()),
        ),
    }
}

fn screen_text(
    actual: Option<&str>,
    value: &str,
    requirement: &SigmaFieldRequirement,
) -> ScreenVerdict {
    let Some(actual) = actual.filter(|text| js_len(text) <= TEXT_LIMIT) else {
        return Maybe;
    };
    let is_cased = requirement.has("cased");
    // ClickHouse folds other letters its own way.
    if !is_cased && !(is_plain_ascii(actual) && is_plain_ascii(value)) {
        return Maybe;
    }
    let fold = |text: &str| {
        if is_cased {
            text.to_owned()
        } else {
            text.to_ascii_lowercase()
        }
    };
    let mut wanted = pieces_of(&fold(value));
    if !is_plain_ascii(actual) && wanted.contains(&Piece::One) {
        return Maybe;
    }
    let contains = requirement.has("contains");
    let is_partial = contains || requirement.has("startswith") || requirement.has("endswith");
    if !is_partial && !wanted.iter().any(|p| matches!(p, Piece::Any | Piece::One)) {
        let literal: String = wanted
            .iter()
            .filter_map(|p| match p {
                Piece::Character(c) => Some(*c),
                _ => None,
            })
            .collect();
        if let (Some(wanted_ip), Some(actual_ip)) = (canonical_ip(&literal), canonical_ip(actual)) {
            return ScreenVerdict::of(actual_ip == wanted_ip);
        }
    }
    if contains || (requirement.has("endswith") && !requirement.has("startswith")) {
        wanted.insert(0, Piece::Any);
    }
    if contains || requirement.has("startswith") {
        wanted.push(Piece::Any);
    }
    let text: Vec<char> = fold(actual).chars().collect();
    ScreenVerdict::of(matches_pieces(&text, &wanted))
}

fn is_plain_number(text: &str) -> bool {
    let digits = |part: &str| {
        (1..=15).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    match unsigned.split_once('.') {
        Some((whole, fraction)) => digits(whole) && digits(fraction),
        None => digits(unsigned),
    }
}

fn is_ipv4(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a text is surely neither an IPv4 nor an IPv6 address: a name, or nothing.
fn is_no_address(text: &str) -> bool {
    text.is_empty() || (!text.contains(':') && text.bytes().any(|byte| byte.is_ascii_alphabetic()))
}

fn screen_comparison(held: &Held<'_>, operator: &str, value: &SigmaValue) -> ScreenVerdict {
    let wanted = value.to_number();
    if !wanted.is_finite() {
        return Maybe;
    }
    let actual = match held {
        Held::Number(number) => *number,
        held => match held.text() {
            None => return Maybe,
            Some(text) if text.is_empty() => return No,
            Some(text) if !is_plain_number(&text) => return Maybe,
            Some(text) => match text.parse() {
                Ok(number) => number,
                Err(_) => return Maybe,
            },
        },
    };
    ScreenVerdict::of(match operator {
        "gt" => actual > wanted,
        "gte" => actual >= wanted,
        "lt" => actual < wanted,
        _ => actual <= wanted,
    })
}

fn screen_value(
    held: &Held<'_>,
    requirement: &SigmaFieldRequirement,
    value: &SigmaValue,
) -> ScreenVerdict {
    if *value == SigmaValue::Null {
        return match held {
            Held::Attribute(value) => ScreenVerdict::of(value.is_none()),
            Held::Number(number) => ScreenVerdict::of(*number == 0.0),
            Held::Text(text) => ScreenVerdict::of(text.is_empty()),
            Held::List(items) => ScreenVerdict::of(items.is_empty()),
        };
    }
    let written = value.to_text();
    if requirement.has("exists") {
        let wants_it =
            matches!(value, SigmaValue::Bool(_) | SigmaValue::Text(_)) && written == "true";
        return match held {
            Held::Attribute(value) => ScreenVerdict::of(value.is_some() == wants_it),
            Held::Number(number) => ScreenVerdict::of((*number != 0.0) == wants_it),
            Held::List(items) => ScreenVerdict::of((!items.is_empty()) == wants_it),
            Held::Text(text) => ScreenVerdict::of((!text.is_empty()) == wants_it),
        };
    }
    // A list is what any of its values is.
    if let Held::List(items) = held {
        let verdicts: Vec<ScreenVerdict> = items
            .iter()
            .map(|item| screen_value(&Held::Text(item), requirement, value))
            .collect();
        return ScreenVerdict::any(&verdicts);
    }
    if requirement.has("re") {
        return Maybe;
    }
    if requirement.has("cidr") {
        let range = written
            .contains('/')
            .then(|| NetworkAddressBlock::parse(&written))
            .flatten();
        return match (held.text(), range) {
            (Some(text), Some(_)) if is_no_address(&text) => No,
            (Some(text), Some(range)) if is_ipv4(&text) => ScreenVerdict::of(range.contains(&text)),
            (Some(text), Some(range)) => match canonical_ip(&text) {
                Some(ip) if is_ipv4(&ip) => ScreenVerdict::of(range.contains(&ip)),
                _ => Maybe,
            },
            _ => Maybe,
        };
    }
    if let Some(operator) = ["gt", "gte", "lt", "lte"]
        .into_iter()
        .find(|operator| requirement.has(operator))
    {
        return screen_comparison(held, operator, value);
    }
    let is_partial = ["contains", "startswith", "endswith"]
        .iter()
        .any(|modifier| requirement.has(modifier));
    match (held, value) {
        (Held::Number(number), SigmaValue::Number(wanted)) if !is_partial => {
            ScreenVerdict::of(number == wanted)
        }
        (held, _) => screen_text(held.text().as_deref(), &written, requirement),
    }
}

fn screen_requirement(row: &Value, requirement: &SigmaFieldRequirement) -> ScreenVerdict {
    if requirement.has(WATCHLIST_MODIFIER) {
        return Maybe;
    }
    let held = Held::of(row, &requirement.field);
    let is_windash = requirement.has("windash");
    let mut verdicts = Vec::with_capacity(requirement.values.len());
    for value in &requirement.values {
        if !is_windash {
            verdicts.push(screen_value(&held, requirement, value));
            continue;
        }
        let text = value.to_text();
        let original = screen_value(&held, requirement, &SigmaValue::Text(text.clone()));
        if text.contains('-') {
            let slashed = SigmaValue::Text(text.replace('-', "/"));
            let alt = screen_value(&held, requirement, &slashed);
            verdicts.push(ScreenVerdict::any(&[original, alt]));
        } else {
            verdicts.push(original);
        }
    }
    if requirement.has("all") {
        ScreenVerdict::all(&verdicts)
    } else {
        ScreenVerdict::any(&verdicts)
    }
}

fn screen_selection(row: &Value, selection: &SigmaSelection) -> ScreenVerdict {
    let verdicts: Vec<ScreenVerdict> = if selection.keywords.is_empty() {
        selection
            .field_maps
            .iter()
            .map(|requirements| {
                let verdicts: Vec<ScreenVerdict> = requirements
                    .iter()
                    .map(|requirement| screen_requirement(row, requirement))
                    .collect();
                ScreenVerdict::all(&verdicts)
            })
            .collect()
    } else {
        let message = row.get("message").and_then(Value::as_str).unwrap_or("");
        let contains = SigmaFieldRequirement {
            field: String::new(),
            modifiers: vec!["contains".to_owned()],
            values: Vec::new(),
        };
        selection
            .keywords
            .iter()
            .map(|keyword| screen_text(Some(message), keyword, &contains))
            .collect()
    };
    ScreenVerdict::any(&verdicts)
}

fn screen_node(row: &Value, rule: &SigmaRule, node: &SigmaConditionNode) -> ScreenVerdict {
    let each = |children: &[SigmaConditionNode]| -> Vec<ScreenVerdict> {
        children
            .iter()
            .map(|child| screen_node(row, rule, child))
            .collect()
    };
    match node {
        SigmaConditionNode::Selection(name) => rule
            .selections
            .iter()
            .find(|selection| selection.name == *name)
            .map_or(Maybe, |selection| screen_selection(row, selection)),
        SigmaConditionNode::And(children) => ScreenVerdict::all(&each(children)),
        SigmaConditionNode::Or(children) => ScreenVerdict::any(&each(children)),
        SigmaConditionNode::Not(child) => screen_node(row, rule, child).not(),
        SigmaConditionNode::Of {
            quantifier,
            pattern,
        } => {
            let verdicts: Vec<ScreenVerdict> = matching_selections(pattern, &rule.selections)
                .into_iter()
                .map(|selection| screen_selection(row, selection))
                .collect();
            if verdicts.is_empty() {
                return Maybe;
            }
            match quantifier {
                SigmaQuantifier::Any => ScreenVerdict::any(&verdicts),
                SigmaQuantifier::All => ScreenVerdict::all(&verdicts),
                SigmaQuantifier::Count(needed) => {
                    let count = |verdict| verdicts.iter().filter(|v| **v == verdict).count() as f64;
                    let sure = count(Yes);
                    if sure >= *needed {
                        Yes
                    } else if sure + count(Maybe) < *needed {
                        No
                    } else {
                        Maybe
                    }
                }
            }
        }
    }
}

/// Whether a security event's row, as it is stored, matches a rule.
pub fn screen_row(rule: &SigmaRule, row: &Value) -> ScreenVerdict {
    screen_node(row, rule, &rule.condition)
}

/// Whether a rule uses a regular expression, which only runs on a schedule.
pub fn uses_regular_expression(rule: &SigmaRule) -> bool {
    rule.selections
        .iter()
        .flat_map(|selection| selection.field_maps.iter().flatten())
        .any(|requirement| requirement.has("re"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sigma::parse_rule;
    use serde_json::json;

    fn verdict(detection: &str, row: &Value) -> Option<ScreenVerdict> {
        let rule = parse_rule(&format!("detection:\n{detection}")).ok()?;
        Some(screen_row(&rule, row))
    }

    fn field(line: &str, row: &Value) -> Option<ScreenVerdict> {
        verdict(&format!("  s:\n    {line}\n  condition: s"), row)
    }

    #[test]
    fn a_row_is_read_as_clickhouse_reads_it_or_left_to_it() {
        let row = json!({
            "message": "Failed password for Ana from 203.0.113.7",
            "principalUser": "Ana", "principalIp": "203.0.113.7", "targetHost": "bücher",
            "targetPort": 22, "observables": ["Ana", "203.0.113.7"],
            "attributes": { "EventID": "4625", "odd": 7 },
        });
        for (line, wanted) in [
            ("user: ana", Yes),
            ("user|cased: ana", No),
            ("user: 'a*'", Yes),
            ("user: 'a?a'", Yes),
            ("user: 'a?'", No),
            ("user: null", No),
            ("targetUser: null", Yes),
            ("message|contains: 'failed PASSWORD'", Yes),
            ("message|startswith: password", No),
            ("message|endswith: '.7'", Yes),
            ("message|contains|all: [ana, bob]", No),
            ("message|re: '.*'", Maybe),
            ("targetPort: 22", Yes),
            ("targetPort: '2*'", Yes),
            ("targetPort|gte: 23", No),
            ("EventID|lt: 5000", Yes),
            ("odd: 7", Maybe),
            ("missing|exists: true", No),
            ("missing: null", Yes),
            ("EventID|exists: false", No),
            ("src_ip|cidr: 203.0.113.0/24", Yes),
            ("src_ip|cidr: 10.0.0.0/8", No),
            ("src_ip|cidr: 203.0.113.7", Maybe),
            ("user|cidr: 10.0.0.0/8", No),
            ("targetIp|cidr: 10.0.0.0/8", No),
            ("observables: Ana", Yes),
            ("observables: ana", Yes),
            ("observables|cased: ana", No),
            ("observables: 'a?a'", Yes),
            ("observables: an", No),
            ("observables|contains: '.113.'", Yes),
            ("observables|contains|cased: AN", No),
            ("observables|startswith: '203.0.'", Yes),
            ("observables|endswith: 203", No),
            ("observables|cidr: 203.0.113.0/24", Yes),
            ("observables|cidr: 10.0.0.0/8", No),
            ("observables|re: ana", Maybe),
            ("observables|gt: 5", Maybe),
            ("observables|all: [ana, '203.*']", Yes),
            ("observables|all: [ana, bob]", No),
            ("mitreTactics|re: '.*'", No),
            ("targetHost: BÜCHER", Maybe),
            ("targetHost|cased: bücher", Yes),
            ("user|expand: '%vip%'", Maybe),
        ] {
            assert_eq!(field(line, &row), Some(wanted), "{line}");
        }
    }

    #[test]
    fn verdicts_go_together_as_the_condition_says() {
        let row = json!({ "message": "a b", "principalUser": "x" });
        let rule = "  yes: [a]\n  no: [z]\n  unsure: {message|re: a}\n  condition: ";
        for (condition, wanted) in [
            ("yes and not no", Yes),
            ("yes and unsure", Maybe),
            ("no and unsure", No),
            ("yes or unsure", Yes),
            ("no or unsure", Maybe),
            ("not unsure", Maybe),
            ("1 of them", Yes),
            ("2 of them", Maybe),
            ("3 of them", No),
            ("all of them", No),
        ] {
            assert_eq!(
                verdict(&format!("{rule}{condition}"), &row),
                Some(wanted),
                "{condition}"
            );
        }
    }

    #[test]
    fn a_pattern_of_many_stars_is_matched_in_good_time() {
        let text: Vec<char> = "a".repeat(5_000).chars().collect();
        let pattern = pieces_of(&format!("{}b", "a*".repeat(200)));
        let started = std::time::Instant::now();
        assert!(!matches_pieces(&text, &pattern));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(matches_pieces(&text, &pieces_of("a*a**")));
        assert!(matches_pieces(&[], &pieces_of("**")) && !matches_pieces(&[], &pieces_of("?")));
    }

    #[test]
    fn windash_all_exists_null_and_windows_paths_match_clickhouse() {
        // |windash|all: each value accepts dash OR slash, and all values must match.
        let mixed = json!({ "processCommandLine": "powershell.exe /enc AAAA -nop" });
        let missing_second = json!({ "processCommandLine": "powershell.exe /enc AAAA" });
        assert_eq!(
            field("cmdline|windash|contains|all: ['-enc', '-nop']", &mixed),
            Some(Yes)
        );
        assert_eq!(
            field(
                "cmdline|windash|contains|all: ['-enc', '-nop']",
                &missing_second
            ),
            Some(No)
        );
        // IPv4-mapped IPv6 addresses match plain IPv4 exact and CIDR rules.
        let mapped = json!({ "principalIp": "::ffff:45.62.9.9" });
        assert_eq!(field("principalIp: 45.62.9.9", &mapped), Some(Yes));
        assert_eq!(field("principalIp|cidr: 45.62.9.0/24", &mapped), Some(Yes));
        assert_eq!(field("principalIp|cidr: 10.0.0.0/8", &mapped), Some(No));
        assert_eq!(field("principalIp: 45.62.9.10", &mapped), Some(No));
        // Escaped wildcards match literal characters.
        let star_user = json!({ "principalUser": "adm*in" });
        assert_eq!(field("principalUser: 'adm\\*in'", &star_user), Some(Yes));
        assert_eq!(
            field(
                "principalUser: 'adm\\*in'",
                &json!({ "principalUser": "admxin" })
            ),
            Some(No)
        );

        // |exists and null on Number (0 = unset) and Array (empty = unset).
        let unset = json!({ "targetPort": 0, "observables": [] });
        let set = json!({ "targetPort": 443, "observables": ["198.51.100.1"] });
        assert_eq!(field("targetPort|exists: true", &unset), Some(No));
        assert_eq!(field("targetPort|exists: false", &unset), Some(Yes));
        assert_eq!(field("targetPort|exists: true", &set), Some(Yes));
        assert_eq!(field("targetPort|exists: false", &set), Some(No));
        assert_eq!(field("observables|exists: true", &unset), Some(No));
        assert_eq!(field("observables|exists: false", &unset), Some(Yes));
        assert_eq!(field("observables: null", &unset), Some(Yes));
        assert_eq!(field("observables|exists: true", &set), Some(Yes));
        assert_eq!(field("observables: null", &set), Some(No));

        // Windows path backslash before non-wildcard letters is preserved literally;
        // \* and \? and \\ still escape wildcards/backslash.
        let real_cmd = json!({ "processPath": r"C:\Windows\System32\cmd.exe" });
        let false_cmd = json!({ "processPath": r"C:\tools\mycmd.exe" });
        assert_eq!(field(r"Image|endswith: '\cmd.exe'", &real_cmd), Some(Yes));
        assert_eq!(field(r"Image|endswith: '\cmd.exe'", &false_cmd), Some(No));
        let literal_star = json!({ "message": "a*b" });
        let other_star = json!({ "message": "axxxb" });
        assert_eq!(field(r"message: 'a\*b'", &literal_star), Some(Yes));
        assert_eq!(field(r"message: 'a\*b'", &other_star), Some(No));
    }
}

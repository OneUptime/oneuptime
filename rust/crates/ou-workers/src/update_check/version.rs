//! Versions and the ranges security advisories write, as Node reads them
//! (`Common/Utils/VersionUtil.ts` and `Common/Utils/VersionRange.ts`).
//!
//! OneUptime releases are tagged `v11.5.13` on GitHub, `11.5.13` in the
//! `VERSION` file and in `APP_VERSION`: every spelling reads as one version
//! here. A published advisory names the versions it affects
//! (`vulnerable_version_range`) and the ones that fix it
//! (`patched_versions`); OneUptime's are written by hand, so a range is read
//! as GitHub documents it and as people type it (`<=11.0.1`, ` < 10.0.19`,
//! `10.0.23`, `>= 4.3.0, < 4.3.5`, npm's `||`, `1.2.3 - 1.4.0`, `1.x`, `*`),
//! and anything else is refused rather than guessed.
//!
//! Every entry point is total: anything that is no version yields `None` or
//! `false`, never a panic. Lengths are counted, and cut, in UTF-16 code
//! units, as JavaScript counts them.

use super::stable_sort_by;
use ou_config::js;
use std::cmp::Ordering;

/// The longest version read (Node's `maxVersionLength`, `ShortText`).
const MAX_VERSION_LENGTH: usize = 100;

/// Longer than any range GitHub's advisory form takes (`MAX_RANGE_LENGTH`).
pub const MAX_RANGE_LENGTH: usize = 256;

/// The most versions read from one `patched_versions` value
/// (`MAX_LISTED_VERSIONS`).
pub const MAX_LISTED_VERSIONS: usize = 20;

/// A version nothing is below: `< 0.0.0-0` takes no version at all.
const LOWEST_VERSION: &str = "0.0.0-0";

/// A version's parts (Node's `ParsedVersion`). Build metadata is left out:
/// it takes no part in precedence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedVersion {
    /// The major version.
    pub major: u64,
    /// The minor version.
    pub minor: u64,
    /// The patch version.
    pub patch: u64,
    /// The `rc.1` of `11.6.0-rc.1`; `None` for a release.
    pub prerelease: Option<String>,
}

/// `value` trimmed, cut at 100 characters and without one leading `v` or
/// `V` (`VersionUtil.normalize`).
pub fn normalize(value: &str) -> String {
    let trimmed = js::substring(js::trim(value), MAX_VERSION_LENGTH);
    match trimmed.strip_prefix(['v', 'V']) {
        Some(rest) => rest.to_string(),
        None => trimmed,
    }
}

/// `value` as a full `major.minor.patch` version, with an optional
/// pre-release and build (`VersionUtil.parse`); `None` for anything else.
pub fn parse(value: &str) -> Option<ParsedVersion> {
    let normalized = normalize(value);
    if normalized.is_empty() {
        return None;
    }
    let (major, rest) = leading_number(&normalized)?;
    let rest = rest.strip_prefix('.')?;
    let (minor, rest) = leading_number(rest)?;
    let rest = rest.strip_prefix('.')?;
    let (patch, rest) = leading_number(rest)?;
    let (prerelease, rest) = match rest.strip_prefix('-') {
        Some(after) => {
            let end = after.find('+').unwrap_or(after.len());
            let (text, rest) = after.split_at(end);
            if !are_identifiers(text) {
                return None;
            }
            (Some(text.to_string()), rest)
        }
        None => (None, rest),
    };
    if let Some(build) = rest.strip_prefix('+') {
        if !are_identifiers(build) {
            return None;
        }
    } else if !rest.is_empty() {
        return None;
    }
    Some(ParsedVersion {
        major,
        minor,
        patch,
        prerelease,
    })
}

/// Whether `value` is a version (`VersionUtil.isValid`).
pub fn is_valid(value: &str) -> bool {
    parse(value).is_some()
}

/// The version's canonical spelling, rebuilt from its parts, without build
/// metadata (`VersionUtil.canonicalize`): what is stored.
pub fn canonicalize(value: &str) -> Option<String> {
    parse(value).map(|parsed| spell(&parsed))
}

/// [`canonicalize`] of an optional value.
pub fn canonicalize_opt(value: Option<&str>) -> Option<String> {
    value.and_then(canonicalize)
}

/// `major.minor.patch[-prerelease]`.
fn spell(parsed: &ParsedVersion) -> String {
    match &parsed.prerelease {
        Some(prerelease) => format!(
            "{}.{}.{}-{prerelease}",
            parsed.major, parsed.minor, parsed.patch
        ),
        None => format!("{}.{}.{}", parsed.major, parsed.minor, parsed.patch),
    }
}

/// How `a` ranks against `b` (`VersionUtil.compare`): `None` when either is
/// no version, which is never "equal".
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    Some(compare_parsed(&parse(a)?, &parse(b)?))
}

/// [`compare`] of two parsed versions.
pub fn compare_parsed(a: &ParsedVersion, b: &ParsedVersion) -> Ordering {
    let by_release = (a.major, a.minor, a.patch).cmp(&(b.major, b.minor, b.patch));
    if by_release != Ordering::Equal {
        return by_release;
    }
    match (&a.prerelease, &b.prerelease) {
        (None, None) => Ordering::Equal,
        (Some(left), Some(right)) if left == right => Ordering::Equal,
        // A release always outranks a pre-release of the same triple.
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(left), Some(right)) => compare_prerelease(left, right),
    }
}

/// Semver precedence of two pre-release tags, as Node compares them:
/// numeric identifiers compare as numbers (JavaScript's) and rank below
/// alphanumeric ones, and the longer list wins when the rest is equal.
fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut left = a.split('.');
    let mut right = b.split('.');
    loop {
        let (a_part, b_part) = match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(a_part), Some(b_part)) => (a_part, b_part),
        };
        if a_part == b_part {
            continue;
        }
        let a_numeric = is_numeric_identifier(a_part);
        let b_numeric = is_numeric_identifier(b_part);
        if a_numeric && b_numeric {
            // `Number(a) < Number(b) ? -1 : 1`.
            let a_number = a_part.parse::<f64>().unwrap_or(f64::NAN);
            let b_number = b_part.parse::<f64>().unwrap_or(f64::NAN);
            return if a_number < b_number {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        if a_numeric != b_numeric {
            return if a_numeric {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        return if a_part < b_part {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
}

/// `/^\d+$/`.
fn is_numeric_identifier(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// Whether an installation running `current` should be told to upgrade to
/// `latest` (`VersionUtil.isUpdateAvailable`): never for a version that is
/// none, a pre-release as the latest, or one level with or behind it.
pub fn is_update_available(current: &str, latest: Option<&str>) -> bool {
    let Some(latest) = latest else {
        return false;
    };
    let Some(parsed_latest) = parse(latest) else {
        return false;
    };
    if parsed_latest.prerelease.is_some() {
        return false;
    }
    let Some(parsed_current) = parse(current) else {
        return false;
    };
    compare_parsed(&parsed_latest, &parsed_current) == Ordering::Greater
}

/// Whether taking the update crosses a major version
/// (`VersionUtil.isMajorUpgrade`).
pub fn is_major_upgrade(current: &str, latest: Option<&str>) -> bool {
    if !is_update_available(current, latest) {
        return false;
    }
    match (parse(current), latest.and_then(parse)) {
        (Some(current), Some(latest)) => latest.major > current.major,
        _ => false,
    }
}

/// `\d{1,10}` at the start of `text`, followed by what is not a digit: the
/// number and what follows it.
fn leading_number(text: &str) -> Option<(u64, &str)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=10).contains(&digits) {
        return None;
    }
    let (number, rest) = text.split_at(digits);
    Some((number.parse().ok()?, rest))
}

/// `[0-9a-z-]+(\.[0-9a-z-]+)*`, any case.
fn are_identifiers(text: &str) -> bool {
    !text.is_empty()
        && text
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(is_identifier_byte))
}

/// `[0-9A-Za-z-]`.
fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-'
}

/// `[0-9A-Za-z-]`, of a character.
fn is_identifier_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '-'
}

/// Versions lowest first, stably (`VersionRangeUtil.sortAscending`); two
/// that cannot be compared stay as they were.
pub fn sort_ascending(versions: &[String]) -> Vec<String> {
    let mut keyed: Vec<(Option<ParsedVersion>, String)> = versions
        .iter()
        .map(|version| (parse(version), version.clone()))
        .collect();
    stable_sort_by(&mut keyed, |(a, _), (b, _)| match (a, b) {
        (Some(a), Some(b)) => compare_parsed(a, b),
        _ => Ordering::Equal,
    });
    keyed.into_iter().map(|(_, version)| version).collect()
}

/// A comparator's operator (`VersionComparatorOperator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    /// `<`
    LessThan,
    /// `<=`
    LessThanOrEqual,
    /// `>`
    GreaterThan,
    /// `>=`
    GreaterThanOrEqual,
    /// `=`
    Equal,
}

/// One comparator of a range (`VersionComparator`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparator {
    /// How the version compares.
    pub operator: Operator,
    /// Canonical: `12.0.34`, `13.0.0-0`.
    pub version: String,
}

/// A range as an advisory writes it (`VersionRange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionRange {
    /// A version is in the range when it satisfies every comparator of any
    /// one alternative; an alternative with none takes every version.
    pub alternatives: Vec<Vec<Comparator>>,
    /// The version, when the whole range is one full version with no
    /// operator (`10.0.23`), which people write for the version they found
    /// the issue in.
    pub single_version: Option<String>,
}

/// The operators a comparator starts with, in the order Node's
/// `OPERATOR_TOKEN` tries them.
const OPERATORS: [&str; 8] = ["<=", ">=", "=<", "=>", "==", "<", ">", "="];

/// The range a `vulnerable_version_range` value writes, or `None` when it
/// is missing, empty, too long or says something this cannot read
/// (`VersionRangeUtil.parse`).
pub fn parse_range(value: Option<&str>) -> Option<VersionRange> {
    let text = read_text(value?)?;
    let mut alternatives = Vec::new();
    for alternative in text.split("||") {
        alternatives.push(parse_alternative(alternative)?);
    }
    Some(VersionRange {
        alternatives,
        single_version: single_version(&text),
    })
}

/// Whether the range takes `version`; `None` when it is no version
/// (`VersionRangeUtil.matches`).
pub fn matches(range: &VersionRange, version: &str) -> Option<bool> {
    let parsed = parse(version)?;
    Some(range.alternatives.iter().any(|alternative| {
        alternative
            .iter()
            .all(|comparator| satisfies(&parsed, comparator))
    }))
}

/// Whether `version` satisfies `comparator`.
fn satisfies(version: &ParsedVersion, comparator: &Comparator) -> bool {
    let Some(bound) = parse(&comparator.version) else {
        return false;
    };
    let comparison = compare_parsed(version, &bound);
    match comparator.operator {
        Operator::LessThan => comparison == Ordering::Less,
        Operator::LessThanOrEqual => comparison != Ordering::Greater,
        Operator::GreaterThan => comparison == Ordering::Greater,
        Operator::GreaterThanOrEqual => comparison != Ordering::Less,
        Operator::Equal => comparison == Ordering::Equal,
    }
}

/// Every full version a `patched_versions` value names, canonical, without
/// repeats, lowest first, at most 20 (`VersionRangeUtil.parseVersionList`):
/// `>= 12.0.14` names 12.0.14, `9.0.10, 10.0.5` both.
pub fn parse_version_list(value: Option<&str>) -> Vec<String> {
    let Some(text) = value.and_then(read_text) else {
        return Vec::new();
    };
    let mut versions: Vec<String> = Vec::new();
    for found in full_versions_in_text(&text) {
        if let Some(canonical) = canonicalize(&found) {
            if !versions.contains(&canonical) {
                versions.push(canonical);
            }
        }
        if versions.len() >= MAX_LISTED_VERSIONS {
            break;
        }
    }
    sort_ascending(&versions)
}

/// The lowest release the range's upper bound leaves out, when the range
/// has one alternative ending with `< X` (`getExclusiveUpperBound`):
/// `< 12.0` is 12.0.0, `<= 12.0` 12.1.0, as npm reads a partial version.
pub fn exclusive_upper_bound(range: &VersionRange) -> Option<String> {
    let [alternative] = range.alternatives.as_slice() else {
        return None;
    };
    let upper_bounds: Vec<&Comparator> = alternative
        .iter()
        .filter(|comparator| {
            matches!(
                comparator.operator,
                Operator::LessThan | Operator::LessThanOrEqual | Operator::Equal
            )
        })
        .collect();
    let [upper_bound] = upper_bounds.as_slice() else {
        return None;
    };
    if upper_bound.operator != Operator::LessThan {
        return None;
    }
    let parsed = parse(&upper_bound.version)?;
    // `< 13.0.0-0` is how a partial version's bound is written, so the
    // first release it leaves out is 13.0.0.
    if parsed.prerelease.as_deref() == Some("0") {
        return Some(format!(
            "{}.{}.{}",
            parsed.major, parsed.minor, parsed.patch
        ));
    }
    Some(upper_bound.version.clone())
}

/// The value as text to read: at most 256 characters, `≤` and `≥` as
/// `<=` and `>=`, trimmed; `None` when nothing is left.
fn read_text(value: &str) -> Option<String> {
    if js::utf16_len(value) > MAX_RANGE_LENGTH {
        return None;
    }
    let replaced = value.replace('≤', "<=").replace('≥', ">=");
    let text = js::trim(&replaced);
    (!text.is_empty()).then(|| text.to_string())
}

/// The operator `text` starts with, as Node's `OPERATOR_TOKEN` finds it.
fn leading_operator(text: &str) -> Option<&'static str> {
    OPERATORS
        .into_iter()
        .find(|operator| text.starts_with(operator))
}

/// `10.0.23`: the whole range is one full version with no operator.
fn single_version(text: &str) -> Option<String> {
    if leading_operator(text).is_some() || text.contains("||") {
        return None;
    }
    let partial = parse_partial_version(text)?;
    (partial.known == 3).then(|| partial.spell())
}

/// One alternative of a range: a hyphen range, or comparators.
fn parse_alternative(text: &str) -> Option<Vec<Comparator>> {
    let trimmed = js::trim(text);
    if trimmed.is_empty() {
        return None;
    }
    let words: Vec<&str> = trimmed
        .split(js::is_whitespace)
        .filter(|word| !word.is_empty())
        .collect();
    if let [lower, "-", upper] = words.as_slice() {
        let lower = parse_partial_version(lower)?;
        let upper = parse_partial_version(upper)?;
        let mut comparators = desugar(Operator::GreaterThanOrEqual, &lower);
        comparators.extend(desugar(Operator::LessThanOrEqual, &upper));
        return Some(comparators);
    }
    let joined = join_operators(trimmed);
    let tokens: Vec<&str> = joined
        .split(|ch: char| ch == ',' || js::is_whitespace(ch))
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let mut comparators = Vec::new();
    for token in tokens {
        comparators.extend(parse_comparator_token(token)?);
    }
    Some(comparators)
}

/// Node's `text.replace(OPERATOR_AND_SPACES, "$1")`: the spaces and tabs
/// people put between an operator and its version taken out.
fn join_operators(text: &str) -> String {
    let mut joined = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        let operator = OPERATORS.into_iter().find(|operator| {
            rest.strip_prefix(operator)
                .is_some_and(|after| after.starts_with([' ', '\t']))
        });
        if let Some(operator) = operator {
            joined.push_str(operator);
            rest = rest[operator.len()..].trim_start_matches([' ', '\t']);
        } else {
            joined.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    joined
}

/// One comparator token (`<=1.2.3`, `1.x`): its operator and version.
fn parse_comparator_token(token: &str) -> Option<Vec<Comparator>> {
    let operator_text = leading_operator(token).unwrap_or("");
    let partial = parse_partial_version(&token[operator_text.len()..])?;
    let operator = match operator_text {
        "<" => Operator::LessThan,
        "<=" | "=<" => Operator::LessThanOrEqual,
        ">" => Operator::GreaterThan,
        ">=" | "=>" => Operator::GreaterThanOrEqual,
        _ => Operator::Equal,
    };
    Some(desugar(operator, &partial))
}

/// A version as a range writes it: up to three numbers or wildcards.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PartialVersion {
    /// How many leading numbers were written: 3 for `1.2.3`, 2 for `1.2`
    /// and `1.2.x`, 1 for `1` and `1.x`, 0 for `*`.
    known: usize,
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<String>,
}

impl PartialVersion {
    /// `major.minor.patch[-prerelease]`.
    fn spell(&self) -> String {
        match &self.prerelease {
            Some(prerelease) => {
                format!("{}.{}.{}-{prerelease}", self.major, self.minor, self.patch)
            }
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

/// One part of a partial version: digits or a wildcard.
enum PartialPart {
    Number(u64),
    Wildcard,
}

/// `\d{1,10}|[xX*]` at the start of `text`: the part and what follows.
fn partial_part(text: &str) -> Option<(PartialPart, &str)> {
    if let Some((number, rest)) = leading_number(text) {
        return Some((PartialPart::Number(number), rest));
    }
    let rest = text.strip_prefix(['x', 'X', '*'])?;
    Some((PartialPart::Wildcard, rest))
}

/// Node's `PARTIAL_VERSION`: `[vV]?` and one to three numbers or
/// wildcards, then an optional pre-release and build.
fn parse_partial_version(text: &str) -> Option<PartialVersion> {
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let (first, mut rest) = partial_part(text)?;
    let mut parts = vec![first];
    while parts.len() < 3 {
        let Some((part, after)) = rest.strip_prefix('.').and_then(partial_part) else {
            break;
        };
        parts.push(part);
        rest = after;
    }
    let (prerelease, rest) = match rest.strip_prefix('-') {
        Some(after) => {
            let end = after.find('+').unwrap_or(after.len());
            let (text, rest) = after.split_at(end);
            if !are_identifiers(text) {
                return None;
            }
            (Some(text.to_string()), rest)
        }
        None => (None, rest),
    };
    if let Some(build) = rest.strip_prefix('+') {
        if !are_identifiers(build) {
            return None;
        }
    } else if !rest.is_empty() {
        return None;
    }
    let known = parts
        .iter()
        .position(|part| matches!(part, PartialPart::Wildcard))
        .unwrap_or(parts.len());
    // A number after a wildcard ("1.x.3") is no version.
    if parts[known..]
        .iter()
        .any(|part| matches!(part, PartialPart::Number(_)))
    {
        return None;
    }
    // A pre-release belongs to one release: "1.2-rc.1" is no version.
    if prerelease.is_some() && known != 3 {
        return None;
    }
    let number = |index: usize| match parts.get(index) {
        Some(PartialPart::Number(number)) if index < known => *number,
        _ => 0,
    };
    Some(PartialVersion {
        known,
        major: number(0),
        minor: number(1),
        patch: number(2),
        prerelease,
    })
}

/// A comparator on a partial version, as npm reads it (Node's `desugar`):
/// `1.2` is every 1.2.x, `>1.2` is `>= 1.3.0`, `<=1.2` is `< 1.3.0-0`, `*`
/// every version and `<*` none.
fn desugar(operator: Operator, partial: &PartialVersion) -> Vec<Comparator> {
    let comparator = |operator: Operator, version: String| Comparator { operator, version };
    if partial.known == 3 {
        return vec![comparator(operator, partial.spell())];
    }
    if partial.known == 0 {
        return if matches!(operator, Operator::LessThan | Operator::GreaterThan) {
            vec![comparator(Operator::LessThan, LOWEST_VERSION.to_string())]
        } else {
            Vec::new()
        };
    }
    let (lower, next) = if partial.known == 1 {
        (
            format!("{}.0.0", partial.major),
            format!("{}.0.0", partial.major.saturating_add(1)),
        )
    } else {
        (
            format!("{}.{}.0", partial.major, partial.minor),
            format!("{}.{}.0", partial.major, partial.minor.saturating_add(1)),
        )
    };
    match operator {
        Operator::GreaterThanOrEqual => vec![comparator(Operator::GreaterThanOrEqual, lower)],
        Operator::GreaterThan => vec![comparator(Operator::GreaterThanOrEqual, next)],
        Operator::LessThan => vec![comparator(Operator::LessThan, format!("{lower}-0"))],
        Operator::LessThanOrEqual => vec![comparator(Operator::LessThan, format!("{next}-0"))],
        Operator::Equal => vec![
            comparator(Operator::GreaterThanOrEqual, lower),
            comparator(Operator::LessThan, format!("{next}-0")),
        ],
    }
}

/// `[0-9A-Za-z.]`, what may not follow a version in text.
fn continues_version(ch: Option<char>) -> bool {
    ch.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '.')
}

/// Every version Node's `FULL_VERSION_IN_TEXT` finds in `text`, in order,
/// as its first group writes it: a full `major.minor.patch` with an
/// optional pre-release, after the start or a character that is no letter,
/// digit or dot, and before one that is none either (backtracking as the
/// expression does).
fn full_versions_in_text(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut from = 0usize;
    while from < chars.len() {
        let mut next_match = None;
        for start in from..chars.len() {
            let attempt = if start == 0 {
                version_at(&chars, 0)
            } else {
                None
            }
            .or_else(|| {
                let prefix = chars[start];
                if prefix.is_ascii_alphanumeric() || prefix == '.' {
                    None
                } else {
                    version_at(&chars, start + 1)
                }
            });
            if let Some(span) = attempt {
                next_match = Some(span);
                break;
            }
        }
        let Some((begin, end)) = next_match else {
            break;
        };
        found.push(chars[begin..end].iter().collect());
        from = end;
    }
    found
}

/// A version of `FULL_VERSION_IN_TEXT` starting at `at` (after an optional
/// `v`): where its first group begins and where the match ends.
fn version_at(chars: &[char], at: usize) -> Option<(usize, usize)> {
    let begin = if matches!(chars.get(at), Some('v' | 'V')) {
        at + 1
    } else {
        at
    };
    let digits_from = |index: usize| -> usize {
        chars[index.min(chars.len())..]
            .iter()
            .take_while(|ch| ch.is_ascii_digit())
            .count()
    };
    let mut position = begin;
    for _ in 0..2 {
        let digits = digits_from(position);
        if !(1..=10).contains(&digits) || chars.get(position + digits) != Some(&'.') {
            return None;
        }
        position += digits + 1;
    }
    let digits = digits_from(position);
    if !(1..=10).contains(&digits) {
        return None;
    }
    let patch_end = position + digits;
    // The pre-release, longest first, as the expression backtracks: every
    // end inside its identifiers, then none at all.
    if chars.get(patch_end) == Some(&'-')
        && chars
            .get(patch_end + 1)
            .copied()
            .is_some_and(is_identifier_char)
    {
        let mut chain_end = patch_end + 1;
        loop {
            chain_end += chars[chain_end..]
                .iter()
                .take_while(|ch| is_identifier_char(**ch))
                .count();
            if chars.get(chain_end) == Some(&'.')
                && chars
                    .get(chain_end + 1)
                    .copied()
                    .is_some_and(is_identifier_char)
            {
                chain_end += 1;
            } else {
                break;
            }
        }
        for end in (patch_end + 2..=chain_end).rev() {
            if chars[end - 1] != '.' && !continues_version(chars.get(end).copied()) {
                return Some((begin, end));
            }
        }
    }
    (!continues_version(chars.get(patch_end).copied())).then_some((begin, patch_end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_read_as_node_reads_them() {
        assert_eq!(canonicalize(" v11.5.13 ").as_deref(), Some("11.5.13"));
        assert_eq!(canonicalize("vv1.2.3"), None);
        assert_eq!(canonicalize("01.2.3+build.7").as_deref(), Some("1.2.3"));
        assert_eq!(canonicalize("1.2.3-RC.1").as_deref(), Some("1.2.3-RC.1"));
        for none in [
            "",
            "unknown",
            "1.2",
            "1.2.3.4",
            "1.2.3-",
            "1.2.3-a..b",
            "12345678901.0.0",
        ] {
            assert_eq!(parse(none), None, "{none}");
        }
        assert_eq!(
            compare("1.0.0-alpha", "1.0.0-alpha.1"),
            Some(Ordering::Less)
        );
        assert_eq!(compare("1.0.0-2", "1.0.0-10"), Some(Ordering::Less));
        assert_eq!(compare("1.0.0-rc", "1.0.0-1"), Some(Ordering::Greater));
        assert_eq!(compare("14.0.5-rc.1", "14.0.5"), Some(Ordering::Less));
        assert_eq!(compare("12.0.9", "12.0.10"), Some(Ordering::Less));
        // Node's numbers: two spellings of one are "after" each other.
        assert_eq!(compare("1.0.0-01", "1.0.0-1"), Some(Ordering::Greater));
        assert_eq!(compare("1.0.0-1", "1.0.0-01"), Some(Ordering::Greater));
        assert!(is_update_available("1.2.3", Some("v1.2.4")));
        assert!(!is_update_available("1.2.3", Some("1.2.4-rc.1")));
        assert!(!is_update_available("unknown", Some("1.2.4")));
        assert!(is_major_upgrade("1.9.9", Some("2.0.0")));
    }

    #[test]
    fn ranges_read_as_github_writes_them_and_people_type_them() {
        let takes = |range: &str, version: &str| {
            parse_range(Some(range)).and_then(|range| matches(&range, version))
        };
        assert_eq!(takes("= 0.2.0", "0.2.0"), Some(true));
        assert_eq!(takes("<= 1.0.8", "1.0.9"), Some(false));
        assert_eq!(takes(">= 4.3.0, < 4.3.5", "4.3.4"), Some(true));
        assert_eq!(takes("<=11.0.1", "11.0.1"), Some(true));
        assert_eq!(takes(" < 10.0.19", "10.0.19"), Some(false));
        assert_eq!(takes("1.2.3 - 1.4.0", "1.4.0"), Some(true));
        assert_eq!(takes("1.x", "1.9.9"), Some(true));
        assert_eq!(takes("1.x", "2.0.0-0"), Some(false));
        assert_eq!(takes("*", "99.0.0"), Some(true));
        assert_eq!(takes("<*", "0.0.0"), Some(false));
        assert_eq!(takes("< = 1.0.0", "1.0.0"), Some(true));
        assert_eq!(takes("≤ 2.0.0", "2.0.0"), Some(true));
        assert_eq!(takes("< 1.0.0 || > 2.0.0", "3.0.0"), Some(true));
        assert_eq!(parse_range(Some("All versions including 10.0.23")), None);
        assert_eq!(parse_range(Some("1.2.3 ||")), None);
        assert_eq!(parse_range(Some(&"1".repeat(257))), None);
        assert_eq!(
            parse_range(Some("10.0.23")).and_then(|range| range.single_version),
            Some("10.0.23".to_string())
        );
        assert_eq!(
            parse_range(Some("<= 12.x")).and_then(|range| exclusive_upper_bound(&range)),
            Some("13.0.0".to_string())
        );
        assert_eq!(
            parse_range(Some(">= 6.0.1, < 12.0.34"))
                .and_then(|range| exclusive_upper_bound(&range)),
            Some("12.0.34".to_string())
        );
    }

    #[test]
    fn version_lists_find_every_full_version() {
        assert_eq!(
            parse_version_list(Some("9.0.10, 10.0.5")),
            ["9.0.10", "10.0.5"]
        );
        assert_eq!(parse_version_list(Some(">= 12.0.14")), ["12.0.14"]);
        assert_eq!(
            parse_version_list(Some("10.0.5 9.0.10 10.0.5")),
            ["9.0.10", "10.0.5"]
        );
        assert_eq!(parse_version_list(Some("1.2.3.4")), Vec::<String>::new());
        assert_eq!(parse_version_list(Some("x1.2.3")), Vec::<String>::new());
        assert_eq!(parse_version_list(Some("v1.2.3-rc.1")), ["1.2.3-rc.1"]);
        // The expression backtracks to what may end a version.
        assert_eq!(parse_version_list(Some("1.2.3-rc.")), ["1.2.3"]);
        assert_eq!(parse_version_list(Some("1.2.3-rc-x.")), ["1.2.3-rc"]);
        assert_eq!(parse_version_list(Some("1.2.3+b")), ["1.2.3"]);
        assert_eq!(parse_version_list(Some("none")), Vec::<String>::new());
        assert_eq!(parse_version_list(None), Vec::<String>::new());
    }

    #[test]
    fn a_sort_never_panics_on_versions_node_cannot_order() {
        let sorted = sort_ascending(&[
            "1.0.0-01".to_string(),
            "1.0.0-1".to_string(),
            "0.9.0".to_string(),
            "not-a-version".to_string(),
        ]);
        assert_eq!(sorted.first().map(String::as_str), Some("0.9.0"));
    }

    #[test]
    fn version_and_range_edge_cases_cover_builds_prereleases_partials_and_caps() {
        // Parse edge cases: bad build metadata, trailing chars, prerelease precedence
        assert_eq!(parse("1.2.3+"), None);
        assert_eq!(parse("1.2.3+a..b"), None);
        assert_eq!(parse("1.2.3extra"), None);
        assert_eq!(compare("1.0.0", "1.0.0"), Some(Ordering::Equal));
        assert_eq!(compare("1.0.0-alpha", "1.0.0-alpha"), Some(Ordering::Equal));
        assert_eq!(compare("1.0.0", "1.0.0-rc.1"), Some(Ordering::Greater));
        assert_eq!(
            compare("1.0.0-alpha.1", "1.0.0-alpha"),
            Some(Ordering::Greater)
        );
        assert_eq!(compare("1.0.0-1", "1.0.0-rc"), Some(Ordering::Less));
        assert_eq!(compare("1.0.0-alpha", "1.0.0-beta"), Some(Ordering::Less));
        assert_eq!(
            compare("1.0.0-beta", "1.0.0-alpha"),
            Some(Ordering::Greater)
        );
        assert_eq!(compare("1.0.0-10", "1.0.0-2"), Some(Ordering::Greater));
        assert_eq!(compare("1.0.0", "bad"), None);

        // Update / major upgrade edge cases
        assert!(!is_update_available("1.0.0", None));
        assert!(!is_update_available("1.0.0", Some("bad")));
        assert!(!is_major_upgrade("1.0.0", None));
        assert!(!is_major_upgrade("1.0.0", Some("1.1.0")));
        assert_eq!(
            canonicalize_opt(Some("v2.3.4+meta")).as_deref(),
            Some("2.3.4")
        );
        assert_eq!(canonicalize_opt(None), None);

        // Partial versions & desugar across every operator and known count (0, 1, 2)
        let takes =
            |range: &str, ver: &str| parse_range(Some(range)).and_then(|r| matches(&r, ver));
        assert_eq!(takes(">= 1.2", "1.2.0"), Some(true));
        assert_eq!(takes("> 1.2", "1.3.0"), Some(true));
        assert_eq!(takes("> 1.2", "1.2.9"), Some(false));
        assert_eq!(takes("< 1.2", "1.1.9"), Some(true));
        assert_eq!(takes("< 1.2", "1.2.0-0"), Some(false));
        assert_eq!(takes("<= 1.2", "1.2.9"), Some(true));
        assert_eq!(takes("= 1.2", "1.2.5"), Some(true));
        assert_eq!(takes("> 1", "2.0.0"), Some(true));
        assert_eq!(takes("< 2", "1.9.9"), Some(true));
        assert_eq!(takes(">*", "99.0.0"), Some(false));
        assert_eq!(takes(">= *", "0.0.1"), Some(true));
        assert_eq!(takes("1.2 - 1.4", "1.4.9"), Some(true));
        assert_eq!(takes("v1.2.3+meta", "1.2.3"), Some(true));
        assert_eq!(parse_range(Some("1.x.3")), None);
        assert_eq!(parse_range(Some("1.2-rc.1")), None);
        assert_eq!(parse_range(Some("1.2.3-")), None);
        assert_eq!(parse_range(Some("1.2.3+")), None);
        assert_eq!(parse_range(Some("1.2.3extra")), None);
        assert_eq!(parse_range(Some("   ")), None);
        assert_eq!(parse_range(Some(",,,")), None);

        // satisfies with an unparseable comparator bound returns false
        let bad_range = VersionRange {
            alternatives: vec![vec![Comparator {
                operator: Operator::Equal,
                version: "not-a-version".into(),
            }]],
            single_version: None,
        };
        assert_eq!(matches(&bad_range, "1.0.0"), Some(false));
        assert_eq!(matches(&bad_range, "bad"), None);

        // exclusive_upper_bound edge cases: multiple alternatives, multiple upper bounds, <= instead of <
        if let Some(or_range) = parse_range(Some("< 1.0.0 || < 2.0.0")) {
            assert_eq!(exclusive_upper_bound(&or_range), None);
        }
        if let Some(two_upper) = parse_range(Some("< 2.0.0, < 3.0.0")) {
            assert_eq!(exclusive_upper_bound(&two_upper), None);
        }
        if let Some(lte) = parse_range(Some("<= 2.0.0")) {
            assert_eq!(exclusive_upper_bound(&lte), None);
        }

        // parse_version_list caps at MAX_LISTED_VERSIONS (20)
        let many = (1..=25)
            .map(|i| format!("1.0.{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        assert_eq!(parse_version_list(Some(&many)).len(), MAX_LISTED_VERSIONS);
        assert_eq!(parse_version_list(Some("1.2.3-alpha.1.2.")), ["1.2.3"]);
        assert_eq!(
            parse_version_list(Some("1.2.3-alpha.1.2 ")),
            ["1.2.3-alpha.1.2"]
        );
    }
}

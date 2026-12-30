//! Required tags, as Node's `Types/Cloud/CloudRequiredTags` reads them: the tag keys a
//! project's cloud resources must carry - for every account, or for one - the values each
//! allows, what a resource lacks of them, the value OneUptime suggests in its place and the
//! one command that applies it in the resource's cloud.
//!
//! - A key matches whatever its case: `Team`, `team` and `TEAM` are one key, and the value of
//!   the key spelled as required is read first.
//! - A value matches whatever its case too, and an empty value is no value.
//! - An allowed value with `*` or `?` in it is a wildcard - never a regular expression - read
//!   the same here as in ClickHouse's and PostgreSQL's LIKE ([`to_like_pattern`]).
//! - A required tag set for one account replaces the project's tag of the same key there, and
//!   can add a key of its own ([`rules_for_account`]).
//!
//! Pure: no database, no clock.

use ou_model_hooks::js;
use ou_model_hooks::required_tags::{normalize_cloud_tag_key, CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH};
use serde::Serialize;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// A resource's tags, as the watcher and the pages read them: only the values that are text.
pub type Tags = BTreeMap<String, String>;

/// Two texts in the order JavaScript's `sort()` puts them in: by their UTF-16 code units.
pub fn js_order(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `readTags`: a stored `cloudTags` value's text values; nothing for anything else.
pub fn read_tags(value: Option<&Value>) -> Tags {
    let mut tags = Tags::new();
    if let Some(Value::Object(object)) = value {
        for (key, entry) in object {
            if let Value::String(text) = entry {
                if !key.is_empty() {
                    tags.insert(key.clone(), text.clone());
                }
            }
        }
    }
    tags
}

/// A required tag, as the server and the pages read it (`CloudRequiredTagRule`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rule {
    /// Its `CloudRequiredTag` row.
    pub id: String,
    /// The key as the project wrote it: "team".
    pub key: String,
    /// The values and wildcard patterns it allows; none for any value at all.
    pub allowed_values: Vec<String>,
    /// The `CloudAccount` row it is for; `None` for every account.
    pub cloud_account_id: Option<String>,
    /// What the tag is for, as the project wrote it.
    pub description: Option<String>,
}

/// What a resource lacks of one required tag (`CloudTagProblem`): a wire value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Problem {
    /// It carries no value for the key, in any spelling.
    #[serde(rename = "missing")]
    Missing,
    /// It carries a value that is none of the allowed ones.
    #[serde(rename = "not-allowed")]
    NotAllowed,
}

impl Problem {
    /// The wire value read back.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "missing" => Some(Self::Missing),
            "not-allowed" => Some(Self::NotAllowed),
            _ => None,
        }
    }
}

/// What a resource lacks of one required tag (`CloudTagFinding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagFinding {
    /// The required key, as the project wrote it.
    pub key: String,
    /// What is wrong.
    pub problem: Problem,
    /// Not allowed: the key as the resource spells it.
    pub found_key: Option<String>,
    /// Not allowed: the value it carries.
    pub value: Option<String>,
}

/// `normalizeValue`: a value trimmed.
fn trimmed_value(tags: &Tags, key: &str) -> String {
    tags.get(key)
        .map(|value| js::trim(value).to_string())
        .unwrap_or_default()
}

/// `findCloudTagValue`: a resource's value for a key whatever the case it spells the key in -
/// the key spelled exactly as required first, then the first of the others in their order;
/// `None` when it carries none, or only empty ones.
pub fn find_tag_value(tags: &Tags, key: &str) -> Option<(String, String)> {
    let wanted = normalize_cloud_tag_key(key);
    if wanted.is_empty() {
        return None;
    }
    let exact = js::trim(key);
    let exact_value = trimmed_value(tags, exact);
    if !exact_value.is_empty() {
        return Some((exact.to_string(), exact_value));
    }
    let mut keys: Vec<&String> = tags.keys().collect();
    keys.sort_by(|a, b| js_order(a, b));
    for candidate in keys {
        if normalize_cloud_tag_key(candidate) != wanted {
            continue;
        }
        let value = trimmed_value(tags, candidate);
        if !value.is_empty() {
            return Some((candidate.clone(), value));
        }
    }
    None
}

/// `isCloudTagValuePattern`: whether an allowed value is a pattern - it holds `*` or `?`.
pub fn is_pattern(value: &str) -> bool {
    value.contains('*') || value.contains('?')
}

/// `matchesCloudTagPattern`: whether a value matches a wildcard pattern whatever their case -
/// `*` any run of characters (none too), `?` one, anything else itself. The greedy walk
/// backtracks only to the last `*` seen, so no pattern costs more than its length times the
/// value's.
pub fn matches_pattern(raw_value: &str, raw_pattern: &str) -> bool {
    let value: Vec<char> = raw_value.to_lowercase().chars().collect();
    let pattern: Vec<char> = raw_pattern.to_lowercase().chars().collect();
    let mut v = 0usize;
    let mut p = 0usize;
    let mut star_at: Option<usize> = None;
    let mut matched_from = 0usize;
    while let Some(character) = value.get(v) {
        let wanted = pattern.get(p);
        if wanted.is_some_and(|wanted| *wanted == '?' || wanted == character) {
            v += 1;
            p += 1;
        } else if wanted == Some(&'*') {
            star_at = Some(p);
            matched_from = v;
            p += 1;
        } else if let Some(star) = star_at {
            p = star + 1;
            matched_from += 1;
            v = matched_from;
        } else {
            return false;
        }
    }
    while pattern.get(p) == Some(&'*') {
        p += 1;
    }
    p == pattern.len()
}

/// `isCloudTagValueAllowed`: any value at all when the tag names none, else one of its values
/// or patterns, whatever the case. An empty value is never allowed.
pub fn is_value_allowed(raw_value: &str, allowed_values: &[String]) -> bool {
    let value = js::trim(raw_value);
    if value.is_empty() {
        return false;
    }
    let allowed: Vec<&str> = allowed_values
        .iter()
        .map(|entry| js::trim(entry))
        .filter(|entry| !entry.is_empty())
        .collect();
    if allowed.is_empty() {
        return true;
    }
    let lowered = value.to_lowercase();
    allowed.iter().any(|entry| {
        if is_pattern(entry) {
            matches_pattern(value, entry)
        } else {
            entry.to_lowercase() == lowered
        }
    })
}

/// `getCloudRequiredTagsForAccount`: the required tags of one account - the project's, each
/// replaced by the account's own tag of the same key, and the account's own keys added -
/// ordered by key, so every reader lists them alike.
pub fn rules_for_account(rules: &[Rule], cloud_account_id: Option<&str>) -> Vec<Rule> {
    let account = cloud_account_id.unwrap_or_default().to_lowercase();
    let mut by_key: Vec<(String, &Rule)> = Vec::new();
    for rule in rules {
        let key = normalize_cloud_tag_key(&rule.key);
        if key.is_empty() || rule.cloud_account_id.is_some() {
            continue;
        }
        if !by_key.iter().any(|(seen, _)| *seen == key) {
            by_key.push((key, rule));
        }
    }
    if !account.is_empty() {
        for rule in rules {
            let key = normalize_cloud_tag_key(&rule.key);
            let is_of_account = rule
                .cloud_account_id
                .as_deref()
                .is_some_and(|id| id.to_lowercase() == account);
            if key.is_empty() || !is_of_account {
                continue;
            }
            match by_key.iter_mut().find(|(seen, _)| *seen == key) {
                Some(entry) => entry.1 = rule,
                None => by_key.push((key, rule)),
            }
        }
    }
    by_key.sort_by(|a, b| js_order(&a.0, &b.0));
    by_key.into_iter().map(|(_, rule)| rule.clone()).collect()
}

/// `findAllowedCloudTagValue`: the value a resource carries for a required tag that the tag
/// allows, in any spelling of its key - the exact one first - or `None`. This is what "carries
/// the tag" means everywhere: here, and in the SQL that counts coverage
/// ([`super::conditions`]).
pub fn find_allowed_value(tags: &Tags, rule: &Rule) -> Option<(String, String)> {
    let wanted = normalize_cloud_tag_key(&rule.key);
    if wanted.is_empty() {
        return None;
    }
    let exact = js::trim(&rule.key).to_string();
    let mut others: Vec<&String> = tags.keys().filter(|key| **key != exact).collect();
    others.sort_by(|a, b| js_order(a, b));
    let keys = std::iter::once(&exact).chain(others);
    for key in keys {
        if normalize_cloud_tag_key(key) != wanted {
            continue;
        }
        let value = trimmed_value(tags, key);
        if !value.is_empty() && is_value_allowed(&value, &rule.allowed_values) {
            return Some((key.clone(), value));
        }
    }
    None
}

/// `evaluateCloudTags`: what a resource's tags lack of the required tags; nothing when it
/// carries every one.
pub fn evaluate(tags: &Tags, rules: &[Rule]) -> Vec<TagFinding> {
    let mut findings = Vec::new();
    for rule in rules {
        if find_allowed_value(tags, rule).is_some() {
            continue;
        }
        findings.push(match find_tag_value(tags, &rule.key) {
            Some((found_key, value)) => TagFinding {
                key: rule.key.clone(),
                problem: Problem::NotAllowed,
                found_key: Some(found_key),
                value: Some(value),
            },
            None => TagFinding {
                key: rule.key.clone(),
                problem: Problem::Missing,
                found_key: None,
                value: None,
            },
        });
    }
    findings
}

/// `toClickHouseLikePattern`: a pattern as a LIKE - `*` and `?` become `%` and `_`, and LIKE's
/// own `%`, `_` and `\` are escaped, so they match only themselves. PostgreSQL's ILIKE reads
/// it alike.
pub fn to_like_pattern(pattern: &str) -> String {
    let mut like = String::with_capacity(pattern.len());
    for character in pattern.chars() {
        match character {
            '*' => like.push('%'),
            '?' => like.push('_'),
            '%' | '_' | '\\' => {
                like.push('\\');
                like.push(character);
            }
            other => like.push(other),
        }
    }
    like
}

// ---------------------------------------------------------------------------------------
// Suggestions
// ---------------------------------------------------------------------------------------

/// What a required key is for, read from its name (`CloudTagKeyKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    /// team, owner, squad: who pays for it.
    Team,
    /// env, environment, stage: which environment it is.
    Environment,
    /// Anything else.
    Other,
}

const TEAM_KEY_WORDS: [&str; 8] = [
    "team",
    "owner",
    "owners",
    "squad",
    "group",
    "department",
    "dept",
    "tribe",
];

const ENVIRONMENT_KEY_WORDS: [&str; 4] = ["env", "environment", "stage", "tier"];

/// A key's words: "cost-center" is cost and center.
fn key_words(key: &str) -> Vec<String> {
    normalize_cloud_tag_key(key)
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// `getCloudTagKeyKind`.
pub fn key_kind(key: &str) -> KeyKind {
    let words = key_words(key);
    if words
        .iter()
        .any(|word| ENVIRONMENT_KEY_WORDS.contains(&word.as_str()))
    {
        return KeyKind::Environment;
    }
    if words
        .iter()
        .any(|word| TEAM_KEY_WORDS.contains(&word.as_str()))
    {
        return KeyKind::Team;
    }
    KeyKind::Other
}

/// Where a suggested value comes from (`CloudTagSuggestionSource`): a wire value, stored with
/// each finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SuggestionSource {
    /// The team that owns the resource.
    #[serde(rename = "owner-team")]
    OwnerTeam,
    /// The App Platforms environment the resource is part of.
    #[serde(rename = "environment")]
    Environment,
    /// The value the resources beside it agree on.
    #[serde(rename = "neighbours")]
    Neighbours,
    /// The only value the required tag allows.
    #[serde(rename = "only-allowed-value")]
    OnlyAllowedValue,
}

impl SuggestionSource {
    /// The wire value read back.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "owner-team" => Some(Self::OwnerTeam),
            "environment" => Some(Self::Environment),
            "neighbours" => Some(Self::Neighbours),
            "only-allowed-value" => Some(Self::OnlyAllowedValue),
            _ => None,
        }
    }

    /// Where it comes from, in an email's words (`SUGGESTION_SOURCE_WORDS`).
    pub fn words(self) -> &'static str {
        match self {
            Self::OwnerTeam => "its owner team",
            Self::Environment => "its environment",
            Self::Neighbours => "the resources beside it",
            Self::OnlyAllowedValue => "the only value allowed",
        }
    }
}

/// A value OneUptime suggests for a tag (`CloudTagSuggestion`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Suggestion {
    /// The required key.
    pub key: String,
    /// The value suggested.
    pub value: String,
    /// Where it comes from.
    pub source: SuggestionSource,
    /// What it was read from: the team's or environment's name, the stack, the name prefix.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// How many resources beside it carry the value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
}

/// How resources beside one are beside it (`CloudTagNeighbourRelation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeighbourRelation {
    /// The same CloudFormation stack.
    Stack,
    /// The same Azure resource group.
    ResourceGroup,
    /// The same name before its number.
    NamePrefix,
}

/// The resources beside one in one way (`CloudTagNeighbourGroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeighbourGroup {
    /// How they are beside it.
    pub relation: NeighbourRelation,
    /// The stack's, the group's or the prefix's name.
    pub name: String,
    /// The tags of each resource beside it (never its own).
    pub tags: Vec<Tags>,
}

/// At least this many resources beside one must agree on a value.
pub const NEIGHBOURS_MIN_AGREEING: u64 = 2;

/// `slugCloudTagValue`: a name the way a tag value often slugs it - lower case, words joined
/// by dashes.
pub fn slug(text: &str) -> String {
    let lowered = js::trim(text).to_lowercase();
    let mut slug = String::with_capacity(lowered.len());
    let mut in_gap = false;
    for character in lowered.chars() {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            if in_gap && !slug.is_empty() {
                slug.push('-');
            }
            in_gap = false;
            slug.push(character);
        } else {
            in_gap = true;
        }
    }
    slug
}

/// `fitCloudTagValue`: a name (a team's, an environment's) as the value a required tag would
/// take - one of its allowed values, matched whatever the case or as a slug, or, when it allows
/// any value, the name itself (as a slug on Google Cloud, whose labels hold only lower case
/// letters, digits, dashes and underscores). `None` when none fits.
pub fn fit_value(name: &str, allowed_values: &[String], provider: Option<&str>) -> Option<String> {
    let name = js::trim(name);
    if name.is_empty() {
        return None;
    }
    let allowed: Vec<String> = allowed_values
        .iter()
        .filter(|entry| !js::trim(entry).is_empty())
        .cloned()
        .collect();
    if allowed.is_empty() {
        let value = if provider.unwrap_or_default().to_lowercase() == "gcp" {
            slug(name)
        } else {
            name.to_string()
        };
        let value = js::slice(&value, CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH);
        return (!value.is_empty()).then(|| value.to_string());
    }
    let lowered = name.to_lowercase();
    let slugged = slug(name);
    for entry in &allowed {
        if is_pattern(entry) {
            continue;
        }
        let folded = js::trim(entry).to_lowercase();
        if folded == lowered || folded == slugged {
            return Some(js::trim(entry).to_string());
        }
    }
    [name.to_string(), slugged]
        .into_iter()
        .find(|candidate| !candidate.is_empty() && is_value_allowed(candidate, &allowed))
}

/// `suggestFromCloudTagNeighbours`: the value the resources beside one agree on for a key - of
/// each group in turn (its stack, its resource group, its name), the allowed value most of them
/// carry, when at least two do and more than half of those that carry the key do.
pub fn suggest_from_neighbours(rule: &Rule, groups: &[NeighbourGroup]) -> Option<Suggestion> {
    for relation in [
        NeighbourRelation::Stack,
        NeighbourRelation::ResourceGroup,
        NeighbourRelation::NamePrefix,
    ] {
        for group in groups.iter().filter(|group| group.relation == relation) {
            // Each value as carried, counted whatever its case, in the order first seen.
            let mut counts: Vec<(String, String, u64)> = Vec::new();
            let mut carrying = 0u64;
            for tags in &group.tags {
                let Some((_, value)) = find_allowed_value(tags, rule) else {
                    continue;
                };
                carrying += 1;
                let folded = value.to_lowercase();
                match counts.iter_mut().find(|(seen, _, _)| *seen == folded) {
                    Some(entry) => entry.2 += 1,
                    None => counts.push((folded, value, 1)),
                }
            }
            // The most carried; of a tie, the first seen (a stable sort).
            let best =
                counts
                    .iter()
                    .fold(None::<&(String, String, u64)>, |best, entry| match best {
                        Some(best) if best.2 >= entry.2 => Some(best),
                        _ => Some(entry),
                    });
            if let Some((_, value, count)) = best {
                if *count >= NEIGHBOURS_MIN_AGREEING && count * 2 > carrying {
                    return Some(Suggestion {
                        key: rule.key.clone(),
                        value: value.clone(),
                        source: SuggestionSource::Neighbours,
                        detail: Some(group.name.clone()),
                        count: Some(*count),
                    });
                }
            }
        }
    }
    None
}

/// `suggestCloudTagValue`: the value to suggest for a resource's missing or not allowed tag,
/// from what OneUptime knows of it, in this order - for a team-like key, the one team that
/// owns it; for an environment-like key, the environment it is part of; the value the
/// resources beside it agree on; the only value the tag allows. Each is offered only when it
/// is one of the allowed values.
pub fn suggest_value(
    rule: &Rule,
    provider: Option<&str>,
    owner_team_names: &[String],
    environment_name: Option<&str>,
    neighbours: &[NeighbourGroup],
) -> Option<Suggestion> {
    let kind = key_kind(&rule.key);
    // One owner team: more than one says nothing of which it is.
    if let (KeyKind::Team, [team]) = (kind, owner_team_names) {
        if let Some(value) = fit_value(team, &rule.allowed_values, provider) {
            return Some(Suggestion {
                key: rule.key.clone(),
                value,
                source: SuggestionSource::OwnerTeam,
                detail: Some(team.clone()),
                count: None,
            });
        }
    }
    if kind == KeyKind::Environment {
        if let Some(environment) = environment_name.filter(|name| !name.is_empty()) {
            if let Some(value) = fit_value(environment, &rule.allowed_values, provider) {
                return Some(Suggestion {
                    key: rule.key.clone(),
                    value,
                    source: SuggestionSource::Environment,
                    detail: Some(environment.to_string()),
                    count: None,
                });
            }
        }
    }
    if let Some(suggestion) = suggest_from_neighbours(rule, neighbours) {
        return Some(suggestion);
    }
    let exact: Vec<&str> = rule
        .allowed_values
        .iter()
        .map(|entry| js::trim(entry))
        .filter(|entry| !entry.is_empty() && !is_pattern(entry))
        .collect();
    let given = rule
        .allowed_values
        .iter()
        .filter(|entry| !js::trim(entry).is_empty())
        .count();
    match (exact.as_slice(), given) {
        ([only], 1) => Some(Suggestion {
            key: rule.key.clone(),
            value: (*only).to_string(),
            source: SuggestionSource::OnlyAllowedValue,
            detail: None,
            count: None,
        }),
        _ => None,
    }
}

/// Whether a character is one of `[a-z0-9-_.]`.
fn is_name_character(character: char) -> bool {
    character.is_ascii_lowercase()
        || character.is_ascii_digit()
        || matches!(character, '-' | '_' | '.')
}

/// Whether `rest` is `[-_.]?\d+`.
fn is_number_end(rest: &[char]) -> bool {
    let digits = match rest.first() {
        Some('-' | '_' | '.') => rest.get(1..).unwrap_or_default(),
        _ => rest,
    };
    !digits.is_empty() && digits.iter().all(char::is_ascii_digit)
}

/// Whether `head` is `.*?[a-z][a-z0-9-_.]*?`: a letter, and after its last letter only
/// `[0-9-_.]`.
fn is_name_head(head: &[char]) -> bool {
    match head.iter().rposition(char::is_ascii_lowercase) {
        Some(last_letter) => head
            .get(last_letter + 1..)
            .unwrap_or_default()
            .iter()
            .all(|character| is_name_character(*character)),
        None => false,
    }
}

/// `getCloudResourceNamePrefix`: a resource's name before its number - "web-1" and "web-12"
/// are "web" - what resources named alike are grouped by; `None` for a name with no number at
/// its end, or too short a prefix to say anything. Node's
/// `/^(.*?[a-z][a-z0-9-_.]*?)[-_.]?\d+$/`, matched by hand: the shortest head that ends where a
/// number does.
pub fn name_prefix(name: &str) -> Option<String> {
    let lowered: Vec<char> = js::trim(name).to_lowercase().chars().collect();
    // `.` matches no line terminator, and the rest of the pattern holds none.
    if lowered
        .iter()
        .any(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
    {
        return None;
    }
    let head = (1..lowered.len()).find_map(|cut| {
        let (head, rest) = lowered.split_at(cut);
        (is_name_head(head) && is_number_end(rest)).then_some(head)
    })?;
    let prefix: String = head.iter().collect();
    let prefix = prefix.trim_end_matches(['-', '_', '.']).to_string();
    (js::length(&prefix) >= 3).then_some(prefix)
}

// ---------------------------------------------------------------------------------------
// Applying a tag in the cloud: the one command that does it
// ---------------------------------------------------------------------------------------

/// Whether a word is one a shell takes as it is (`/^[A-Za-z0-9_./:=@+-]+$/`).
fn is_shell_safe(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | ':' | '=' | '@' | '+' | '-')
        })
}

/// `quoteForShell`: a word for a shell, quoted - what is inside single quotes is taken as it
/// is.
pub fn quote_for_shell(text: &str) -> String {
    if is_shell_safe(text) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The last part of an id: a name, after its last "/".
fn last_part(id: &str) -> &str {
    id.rsplit_once('/').map_or(id, |(_, last)| last)
}

/// The part of a Google Cloud full name after a word: "zones" -> "us-central1-a".
fn part_after<'a>(id: &'a str, word: &str) -> Option<&'a str> {
    let mut parts = id.split('/');
    parts.position(|part| part == word)?;
    parts.next().filter(|part| !part.is_empty())
}

/// What a tag command is asked for.
#[derive(Debug, Clone, Copy, Default)]
pub struct TagCommandInput<'a> {
    /// aws, azure or gcp.
    pub provider: &'a str,
    /// The resource's type as its cloud spells it.
    pub resource_type: &'a str,
    /// Its id in its cloud.
    pub provider_resource_id: &'a str,
    /// Its account's id in its cloud.
    pub account_id: &'a str,
    /// Its Region.
    pub region: &'a str,
    /// The key, as the resource spells it when it carries one.
    pub key: &'a str,
    /// The value to set.
    pub value: &'a str,
}

/// `getCloudTagCommand`: the command that tags a resource in its cloud, one line to paste in
/// its cloud's own shell; `None` where no one command does it.
pub fn tag_command(input: &TagCommandInput<'_>) -> Option<String> {
    let id = js::trim(input.provider_resource_id);
    let key = js::trim(input.key);
    let value = js::trim(input.value);
    if id.is_empty() || key.is_empty() || value.is_empty() {
        return None;
    }
    let tag = quote_for_shell(&format!("{key}={value}"));
    match input.provider.to_lowercase().as_str() {
        "aws" => {
            if !id.starts_with("arn:") {
                return None;
            }
            // An ARN names its Region; a global resource's ARN names none.
            let from_arn = id.split(':').nth(3).unwrap_or_default();
            let region = if from_arn.is_empty() {
                js::trim(input.region)
            } else {
                from_arn
            };
            let mut parts = vec!["aws resourcegroupstaggingapi tag-resources".to_string()];
            if !region.is_empty() {
                parts.push(format!("--region {}", quote_for_shell(region)));
            }
            parts.push(format!("--resource-arn-list {}", quote_for_shell(id)));
            parts.push(format!("--tags {tag}"));
            Some(parts.join(" "))
        }
        "azure" => id.starts_with("/subscriptions/").then(|| {
            format!(
                "az tag update --resource-id {} --operation Merge --tags {tag}",
                quote_for_shell(id)
            )
        }),
        "gcp" => {
            let account = js::trim(input.account_id);
            let project =
                part_after(id, "projects").or_else(|| (!account.is_empty()).then_some(account));
            let name = last_part(id);
            let project_flag = project
                .map(|project| format!(" --project {}", quote_for_shell(project)))
                .unwrap_or_default();
            let resource_type = js::trim(input.resource_type);
            if resource_type == "gce_instance" || id.contains("/instances/") {
                if id.contains("sqladmin.googleapis.com") || resource_type == "cloudsql_database" {
                    return Some(format!(
                        "gcloud sql instances patch {}{project_flag} --update-labels {tag}",
                        quote_for_shell(name)
                    ));
                }
                return part_after(id, "zones").map(|zone| {
                    format!(
                        "gcloud compute instances add-labels {}{project_flag} --zone {} --labels {tag}",
                        quote_for_shell(name),
                        quote_for_shell(zone)
                    )
                });
            }
            if resource_type == "gce_disk" || id.contains("/disks/") {
                return part_after(id, "zones").map(|zone| {
                    format!(
                        "gcloud compute disks add-labels {}{project_flag} --zone {} --labels {tag}",
                        quote_for_shell(name),
                        quote_for_shell(zone)
                    )
                });
            }
            if resource_type == "gcs_bucket" || id.starts_with("//storage.googleapis.com/") {
                return Some(format!(
                    "gcloud storage buckets update {} --update-labels {tag}",
                    quote_for_shell(&format!("gs://{name}"))
                ));
            }
            if resource_type == "cloudsql_database" {
                let instance = name
                    .rsplit(':')
                    .next()
                    .filter(|part| !part.is_empty())
                    .unwrap_or(name);
                return Some(format!(
                    "gcloud sql instances patch {}{project_flag} --update-labels {tag}",
                    quote_for_shell(instance)
                ));
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    fn rule(key: &str, allowed: &[&str], account: Option<&str>) -> Rule {
        Rule {
            id: format!("{key}-{}", account.unwrap_or("project")),
            key: key.to_string(),
            allowed_values: allowed.iter().map(|value| (*value).to_string()).collect(),
            cloud_account_id: account.map(str::to_string),
            description: None,
        }
    }

    #[test]
    fn a_key_matches_whatever_its_case_and_an_empty_value_is_none() {
        let carried = tags(&[("Team", " payments "), ("ENV", ""), ("env", "prod")]);
        assert_eq!(
            find_tag_value(&carried, "team"),
            Some(("Team".to_string(), "payments".to_string()))
        );
        assert_eq!(
            find_tag_value(&carried, "Env"),
            Some(("env".to_string(), "prod".to_string()))
        );
        assert_eq!(find_tag_value(&carried, "cost-center"), None);
        let team = rule("team", &["payments", "search"], None);
        assert!(evaluate(&carried, std::slice::from_ref(&team)).is_empty());
        let not_allowed = evaluate(&tags(&[("team", "Billing")]), &[team]);
        assert_eq!(
            not_allowed,
            vec![TagFinding {
                key: "team".to_string(),
                problem: Problem::NotAllowed,
                found_key: Some("team".to_string()),
                value: Some("Billing".to_string()),
            }]
        );
    }

    #[test]
    fn a_pattern_is_a_wildcard_that_never_spins() {
        assert!(matches_pattern("Prod-EU", "prod-*"));
        assert!(matches_pattern("prod", "pr?d"));
        assert!(!matches_pattern("prod-eu", "prod"));
        assert!(matches_pattern("", "*"));
        assert!(!matches_pattern(&"a".repeat(5000), "*a*a*a*a*a*b"));
        assert!(is_value_allowed("PROD-1", &["prod-*".to_string()]));
        assert!(is_value_allowed("anything", &[" ".to_string()]));
        assert!(!is_value_allowed("  ", &[]));
        assert_eq!(to_like_pattern("100%_*?\\"), "100\\%\\_%_\\\\");
    }

    #[test]
    fn a_pattern_stands_for_characters_and_anything_else_for_itself() {
        for (value, pattern, matches) in [
            ("prod-eu", "prod-*", true),
            ("prod-", "prod-*", true),
            ("staging", "prod-*", false),
            ("a-prod-eu", "prod-*", false),
            ("team-1", "team-?", true),
            ("team-12", "team-?", false),
            ("team-", "team-?", false),
            ("x", "", false),
            ("ac", "a*c", true),
            ("abcbc", "a*c", true),
            ("abcb", "a*c", false),
            ("eu-west-1", "*-west-?", true),
            ("eu-west-12", "*-west-?", false),
            ("100x", "100%", false),
            ("axb", "a_b", false),
            ("devxenv", "dev.env", false),
            ("Équipe-A", "équipe-*", true),
        ] {
            assert_eq!(
                matches_pattern(value, pattern),
                matches,
                "{value} against {pattern}"
            );
        }
    }

    #[test]
    fn an_accounts_own_tag_replaces_the_projects_of_its_key() {
        let rules = vec![
            rule("team", &["a"], None),
            rule("env", &[], None),
            rule("Team", &["b"], Some("ACC-1")),
            rule("cost-center", &[], Some("acc-1")),
            rule("owner", &[], Some("acc-2")),
        ];
        let keys =
            |list: Vec<Rule>| -> Vec<String> { list.iter().map(|rule| rule.key.clone()).collect() };
        assert_eq!(keys(rules_for_account(&rules, None)), ["env", "team"]);
        assert_eq!(
            keys(rules_for_account(&rules, Some("acc-1"))),
            ["cost-center", "env", "Team"]
        );
        // Of two of the project's with one key, the first is the one.
        let twice = [rule("team", &["a"], None), rule("TEAM", &["b"], None)];
        assert_eq!(keys(rules_for_account(&twice, None)), ["team"]);
    }

    #[test]
    fn a_key_is_for_a_team_or_an_environment_by_its_words() {
        for (key, kind) in [
            ("team", KeyKind::Team),
            ("Owner", KeyKind::Team),
            ("owning-squad", KeyKind::Team),
            ("department", KeyKind::Team),
            ("env", KeyKind::Environment),
            ("deployment.environment", KeyKind::Environment),
            ("Stage", KeyKind::Environment),
            ("team-env", KeyKind::Environment),
            ("cost-center", KeyKind::Other),
            ("teams", KeyKind::Other),
        ] {
            assert_eq!(key_kind(key), kind, "{key}");
        }
    }

    #[test]
    fn nothing_is_suggested_that_more_than_one_answer_would_fit() {
        let team = rule("team", &["payments", "search"], None);
        let beside = |values: &[&str]| {
            [NeighbourGroup {
                relation: NeighbourRelation::Stack,
                name: "checkout".to_string(),
                tags: values
                    .iter()
                    .map(|value| tags(&[("team", value)]))
                    .collect(),
            }]
        };
        for values in [
            &["payments"][..],
            &["payments", "payments", "search", "search"],
            &["unknown", "unknown", "unknown"],
        ] {
            let suggested = suggest_value(&team, None, &[], None, &beside(values));
            assert_eq!(suggested, None, "{values:?}");
        }
        let agreed = suggest_value(&team, None, &[], None, &beside(&["payments", "Payments"]));
        assert_eq!(agreed.and_then(|suggestion| suggestion.count), Some(2));
        let owners = ["Payments".to_string(), "Search".to_string()];
        assert_eq!(suggest_value(&team, None, &owners, None, &[]), None);
        // A pattern beside the one value takes others, too.
        let open = rule("cost-center", &["4711", "47*"], None);
        assert_eq!(suggest_value(&open, None, &[], None, &[]), None);
    }

    #[test]
    fn suggestions_come_from_the_owner_team_environment_neighbours_or_only_value() {
        let team = rule("team", &["payments-team", "search"], None);
        let suggested = suggest_value(
            &team,
            Some("aws"),
            &["Payments Team".to_string()],
            None,
            &[],
        );
        assert_eq!(
            suggested.map(|s| (s.value, s.source)),
            Some(("payments-team".to_string(), SuggestionSource::OwnerTeam))
        );
        let env = rule("deployment.environment", &[], None);
        let suggested = suggest_value(&env, Some("gcp"), &[], Some("Prod EU"), &[]);
        assert_eq!(suggested.map(|s| s.value), Some("prod-eu".to_string()));
        let cost = rule("cost-center", &[], None);
        let neighbours = vec![NeighbourGroup {
            relation: NeighbourRelation::NamePrefix,
            name: "web".to_string(),
            tags: vec![
                tags(&[("cost-center", "CC-1")]),
                tags(&[("Cost-Center", "cc-1")]),
                tags(&[("cost-center", "cc-2")]),
            ],
        }];
        let suggested = suggest_value(&cost, None, &[], None, &neighbours);
        assert_eq!(
            suggested.map(|s| (s.value, s.count, s.detail)),
            Some(("CC-1".to_string(), Some(2), Some("web".to_string())))
        );
        let only = rule("tier", &["gold"], None);
        assert_eq!(
            suggest_value(&only, None, &[], None, &[]).map(|s| s.source),
            Some(SuggestionSource::OnlyAllowedValue)
        );
        assert_eq!(
            suggest_value(&rule("x", &["a", "b"], None), None, &[], None, &[]),
            None
        );
        assert_eq!(key_kind("Cost-Center"), KeyKind::Other);
        assert_eq!(slug("  Payments  Team! "), "payments-team");
    }

    #[test]
    fn a_name_before_its_number_groups_resources_named_alike() {
        assert_eq!(name_prefix("web-1").as_deref(), Some("web"));
        assert_eq!(name_prefix("Web12").as_deref(), Some("web"));
        assert_eq!(name_prefix("web-1-2").as_deref(), Some("web-1"));
        assert_eq!(name_prefix("a1b2").as_deref(), Some("a1b"));
        assert_eq!(name_prefix("x-1"), None);
        assert_eq!(name_prefix("web"), None);
        assert_eq!(name_prefix("123"), None);
        assert_eq!(name_prefix("db.primary_07").as_deref(), Some("db.primary"));
        assert_eq!(name_prefix("web\n-1"), None);
    }

    #[test]
    fn a_tag_command_is_one_line_for_its_cloud() {
        let aws = tag_command(&TagCommandInput {
            provider: "aws",
            provider_resource_id: "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc",
            key: "team",
            value: "pay ments",
            ..TagCommandInput::default()
        });
        assert_eq!(
            aws.as_deref(),
            Some("aws resourcegroupstaggingapi tag-resources --region us-east-1 --resource-arn-list arn:aws:ec2:us-east-1:123456789012:instance/i-0abc --tags 'team=pay ments'")
        );
        let global = tag_command(&TagCommandInput {
            provider: "aws",
            provider_resource_id: "arn:aws:s3:::my-bucket",
            region: "eu-west-1",
            key: "team",
            value: "it's",
            ..TagCommandInput::default()
        });
        assert_eq!(
            global.as_deref(),
            Some("aws resourcegroupstaggingapi tag-resources --region eu-west-1 --resource-arn-list arn:aws:s3:::my-bucket --tags 'team=it'\\''s'")
        );
        let azure = tag_command(&TagCommandInput {
            provider: "azure",
            provider_resource_id:
                "/subscriptions/s/resourceGroups/g/providers/Microsoft.Compute/virtualMachines/vm",
            key: "env",
            value: "prod",
            ..TagCommandInput::default()
        });
        assert_eq!(
            azure.as_deref(),
            Some("az tag update --resource-id /subscriptions/s/resourceGroups/g/providers/Microsoft.Compute/virtualMachines/vm --operation Merge --tags env=prod")
        );
        let vm = tag_command(&TagCommandInput {
            provider: "gcp",
            resource_type: "gce_instance",
            provider_resource_id:
                "//compute.googleapis.com/projects/p1/zones/us-central1-a/instances/web-1",
            key: "env",
            value: "prod",
            ..TagCommandInput::default()
        });
        assert_eq!(
            vm.as_deref(),
            Some("gcloud compute instances add-labels web-1 --project p1 --zone us-central1-a --labels env=prod")
        );
        let bucket = tag_command(&TagCommandInput {
            provider: "gcp",
            provider_resource_id: "//storage.googleapis.com/assets",
            account_id: "p2",
            key: "env",
            value: "prod",
            ..TagCommandInput::default()
        });
        assert_eq!(
            bucket.as_deref(),
            Some("gcloud storage buckets update gs://assets --update-labels env=prod")
        );
        let unknown = tag_command(&TagCommandInput {
            provider: "gcp",
            resource_type: "pubsub_topic",
            provider_resource_id: "projects/p/topics/t",
            key: "env",
            value: "prod",
            ..TagCommandInput::default()
        });
        assert_eq!(unknown, None);

        // Cover gce_disk, sqladmin instance, and cloudsql_database with colon-qualified name (lines 759-796)
        let disk = tag_command(&TagCommandInput {
            provider: "gcp",
            resource_type: "gce_disk",
            provider_resource_id:
                "//compute.googleapis.com/projects/p1/zones/us-central1-a/disks/data-1",
            key: "env",
            value: "prod",
            ..TagCommandInput::default()
        });
        assert!(disk
            .as_deref()
            .is_some_and(|c| c.contains("gcloud compute disks add-labels data-1")));
        let sql_inst = tag_command(&TagCommandInput {
            provider: "gcp",
            resource_type: "cloudsql_database",
            provider_resource_id: "//sqladmin.googleapis.com/projects/p1/instances/pg-main",
            key: "env",
            value: "prod",
            ..TagCommandInput::default()
        });
        assert!(sql_inst
            .as_deref()
            .is_some_and(|c| c.contains("gcloud sql instances patch pg-main")));
        let sql_colon = tag_command(&TagCommandInput {
            provider: "gcp",
            resource_type: "cloudsql_database",
            provider_resource_id: "p1:us-central1:pg-db",
            account_id: "p1",
            key: "env",
            value: "prod",
            ..TagCommandInput::default()
        });
        assert!(sql_colon
            .as_deref()
            .is_some_and(|c| c.contains("gcloud sql instances patch pg-db")));
    }
}

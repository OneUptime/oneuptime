//! The name OneUptime AI gives a group of issues one mistake made, and what it may rest on (the
//! naming half of Node's `Types/DataSecurity/DataSecurityIssueGroup.ts` at `9d77202ce4e`): the
//! group's cause in OneUptime's own words, the facts the name is asked from - what made the
//! stores, what the check says is wrong, the code that declares them, and what they are, never a
//! store's name, a record or a value - what the name was written from, and the name held to those
//! facts. Pure.

use super::facts::sha256_hex;
use super::proposals::stable_json_text;
use crate::data_security::grouping::{Cause, GroupFacts, TagRole};
use ou_database_agent::js::js_trim;
use regex_automata::meta::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;

/// The longest name a group keeps (`MAX_ISSUE_GROUP_NAME_LENGTH`).
pub const MAX_ISSUE_GROUP_NAME_LENGTH: usize = 140;
/// The shortest name that says anything (`MIN_ISSUE_GROUP_NAME_LENGTH`).
pub const MIN_ISSUE_GROUP_NAME_LENGTH: usize = 8;

/// `ISSUE_GROUP_CAUSE_WORDS`: how a group's cause is said, as keys the Dashboard words.
pub mod cause_words {
    /// A module's.
    pub const MODULE: &str = "the {{module}} module";
    /// A stack's.
    pub const STACK: &str = "the {{stack}} stack";
    /// A CloudFormation stack's.
    pub const CLOUDFORMATION_STACK: &str = "the CloudFormation stack {{stack}}";
    /// A tag's.
    pub const TAG: &str = "stores tagged {{tag}}";
    /// A role's.
    pub const CREATOR_ROLE: &str = "stores the {{role}} role created";
    /// The root user's.
    pub const CREATOR_ROOT: &str = "stores the account's root user created";
    /// Another identity's.
    pub const CREATOR: &str = "stores {{identity}} created";
    /// A name pattern's.
    pub const PATTERN: &str = "stores named {{pattern}}";
    /// The code's.
    pub const CODE: &str = "the code in {{path}}";
}

/// `foldTagKey`: a tag key folded - lower case, "_" read as "-".
fn fold_tag_key(key: &str) -> String {
    js_trim(key).to_lowercase().replace('_', "-")
}

/// `describeCreatorIdentity`: an identity as a sentence names it - "the terraform-ci role".
pub fn describe_creator_identity(creator: &str) -> String {
    if let Some(role) = creator.strip_prefix("role/") {
        return format!("the {role} role");
    }
    if let Some(user) = creator.strip_prefix("user/") {
        return user.to_string();
    }
    if creator == "root" {
        return "the account's root user".to_string();
    }
    creator.to_string()
}

/// `getIssueGroupCauseWords`: the key and the values a group's cause is said with, for a reader's
/// language (the Dashboard words the key) or in English ([`fill_cause_words`]).
pub fn cause_words_of(facts: &GroupFacts) -> (&'static str, Vec<(&'static str, String)>) {
    let tag_of = |role: TagRole| {
        facts
            .tag
            .as_ref()
            .filter(|_| facts.tag_role == Some(role))
            .map(|(_, value)| value.clone())
    };
    if facts.cause != Cause::NamePattern {
        if let Some(module) = tag_of(TagRole::Module) {
            return (cause_words::MODULE, vec![("module", module)]);
        }
    }
    if let Some(stack) = &facts.stack_name {
        return (
            cause_words::CLOUDFORMATION_STACK,
            vec![("stack", stack.clone())],
        );
    }
    if let Some(stack) = tag_of(TagRole::Stack) {
        return (cause_words::STACK, vec![("stack", stack)]);
    }
    if facts.cause == Cause::DeclaredCode {
        if let Some(code) = &facts.code {
            let path = code
                .paths
                .first()
                .cloned()
                .unwrap_or_else(|| code.repository_name.clone());
            return (cause_words::CODE, vec![("path", path)]);
        }
    }
    if let Some((key, value)) = &facts.tag {
        return (cause_words::TAG, vec![("tag", format!("{key}={value}"))]);
    }
    if let Some(creator) = &facts.creator {
        if let Some(role) = creator.strip_prefix("role/") {
            return (cause_words::CREATOR_ROLE, vec![("role", role.to_string())]);
        }
        if creator == "root" {
            return (cause_words::CREATOR_ROOT, Vec::new());
        }
        return (
            cause_words::CREATOR,
            vec![("identity", describe_creator_identity(creator))],
        );
    }
    (
        cause_words::PATTERN,
        vec![("pattern", facts.pattern.clone().unwrap_or_default())],
    )
}

/// `{{ name }}` in a key.
static PLACEHOLDER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\{\{\s*([a-zA-Z]+)\s*\}\}").ok());

/// `fillCauseWords`: a key's English with its values filled in; a value it has none of stays as
/// written.
pub fn fill_cause_words(key: &str, values: &[(&str, String)]) -> String {
    let Some(regex) = PLACEHOLDER.as_ref() else {
        return key.to_string();
    };
    let mut out = String::with_capacity(key.len());
    let mut at = 0;
    for captures in regex.captures_iter(key) {
        let Some(whole) = captures.get_match() else {
            continue;
        };
        out.push_str(&key[at..whole.start()]);
        let name = captures.get_group(1).map(|span| &key[span.start..span.end]);
        match name.and_then(|name| values.iter().find(|(known, _)| *known == name)) {
            Some((_, value)) => out.push_str(value),
            None => out.push_str(&key[whole.start()..whole.end()]),
        }
        at = whole.end();
    }
    out.push_str(&key[at..]);
    out
}

/// `describeIssueGroupCause`: the group's cause in English, with none of OneUptime AI's words -
/// "the static-site module".
pub fn describe_issue_group_cause(facts: &GroupFacts) -> String {
    let (key, values) = cause_words_of(facts);
    fill_cause_words(key, &values)
}

/// What a fact a group's name may rest on is about (`DataSecurityIssueGroupNameFact.about`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameFactAbout {
    /// What made the stores.
    Cause,
    /// What the check says is wrong.
    Problem,
    /// The code that declares them.
    Code,
    /// What they are.
    Stores,
}

impl NameFactAbout {
    /// As OneUptime AI is told it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cause => "cause",
            Self::Problem => "problem",
            Self::Code => "code",
            Self::Stores => "stores",
        }
    }
}

/// One fact a group's name may rest on: an id the answer names it by, and its text
/// (`DataSecurityIssueGroupNameFact`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameFact {
    /// "F1".
    pub id: &'static str,
    /// What it is about.
    pub about: NameFactAbout,
    /// What it says.
    pub text: String,
}

/// `getIssueGroupNameFacts`: the facts OneUptime AI names a group from, each with an id - what
/// made the stores, what the check says is wrong, the code that declares them, and what they are.
/// Never a store's name, a record or a value.
pub fn issue_group_name_facts(
    facts: &GroupFacts,
    check_title: &str,
    check_description: &str,
    issue_count: i64,
) -> Vec<NameFact> {
    let mut cause = vec![describe_issue_group_cause(facts)];
    if let Some((key, value)) = &facts.tag {
        cause.push(format!("tag {key}={value}"));
    }
    for (key, value) in &facts.tags {
        let is_the_tag = facts.tag.as_ref().is_some_and(|(tag_key, tag_value)| {
            fold_tag_key(tag_key) == fold_tag_key(key) && tag_value == value
        });
        if !is_the_tag {
            cause.push(format!("tag {key}={value}"));
        }
    }
    if let Some(stack) = &facts.stack_name {
        cause.push(format!("CloudFormation stack {stack}"));
    }
    if let Some(creator) = &facts.creator {
        cause.push(format!("created by {}", describe_creator_identity(creator)));
    }
    if let Some(pattern) = &facts.pattern {
        cause.push(format!("every store's name matches {pattern}"));
    }
    let mut list = vec![
        NameFact {
            id: "F1",
            about: NameFactAbout::Cause,
            text: cause.join("; "),
        },
        NameFact {
            id: "F2",
            about: NameFactAbout::Problem,
            text: js_trim(&format!("{check_title}. {check_description}")).to_string(),
        },
    ];
    if let Some(code) = &facts.code {
        let paths = if code.paths.is_empty() {
            String::new()
        } else {
            format!(": {}", code.paths.join(", "))
        };
        list.push(NameFact {
            id: "F3",
            about: NameFactAbout::Code,
            text: format!(
                "declared in {} code in {}{paths}",
                code.code_kind, code.repository_name
            ),
        });
    }
    let mut stores = vec![format!(
        "{issue_count} {}",
        if issue_count == 1 { "store" } else { "stores" }
    )];
    if let Some(kind) = &facts.store_kind {
        stores.push(kind.clone());
    }
    if let Some(code) = &facts.managed_as_code {
        stores.push(format!("declared by {code}"));
    }
    if let Some(region) = &facts.region {
        stores.push(format!("in {region}"));
    }
    list.push(NameFact {
        id: if facts.code.is_some() { "F4" } else { "F3" },
        about: NameFactAbout::Stores,
        text: stores.join(", "),
    });
    list
}

/// `getIssueGroupNameFactsHash`: what the name a group was given rests on - its cause and the
/// value that makes it, the check, and what its stores all are. A name is written again only when
/// this changes, never as issues open and resolve.
pub fn issue_group_name_facts_hash(facts: &GroupFacts, language: &str) -> String {
    let text = |value: &Option<String>| value.as_ref().map_or(Value::Null, |value| json!(value));
    sha256_hex(&stable_json_text(&json!({
        "language": language,
        "cause": facts.cause.as_str(),
        "checkId": facts.check_id,
        "tag": facts.tag.as_ref().map_or(Value::Null, |(key, value)| json!([key, value])),
        "stackName": text(&facts.stack_name),
        "creator": text(&facts.creator),
        "pattern": text(&facts.pattern),
        "code": facts.code.as_ref().map_or(Value::Null, |code| json!({
            "repositoryName": code.repository_name,
            "paths": code.paths,
            "codeKind": code.code_kind,
        })),
        "storeKind": text(&facts.store_kind),
        "managedAsCode": text(&facts.managed_as_code),
    })))
}

/// OneUptime AI's answer, as read strictly: the name and the facts it rests on
/// (`DataSecurityIssueGroupNameAnswer`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameAnswer {
    /// The name.
    pub name: String,
    /// The ids of the facts it rests on.
    pub facts: Vec<String>,
}

/// `DISTINCTIVE_WORD`: a word of a name that must be one of its facts' own - a name, an id, a
/// path.
static DISTINCTIVE_WORD: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}_.\-/=*:@]+").ok());
/// `NAME_MARK`: a digit, or a mark a name, an id or a path is written with.
static NAME_MARK: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[\p{N}_.\-/=*:@]").ok());
/// `LETTER_OR_DIGIT`.
static LETTER_OR_DIGIT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]").ok());
/// `NOT_A_PLAIN_NAME`: what no name of a group says - a link, Markdown, code.
static NOT_A_PLAIN_NAME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)https?://|www\.|[`#<>\[\]{}|\\]|\*\*|__").ok());
/// JavaScript's `\s`, as a run.
static JS_SPACES: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]+").ok()
});

fn matches(regex: &LazyLock<Option<Regex>>, text: &str) -> bool {
    regex.as_ref().is_some_and(|regex| regex.is_match(text))
}

/// `isDistinctiveWord`.
fn is_distinctive_word(word: &str) -> bool {
    matches(&NAME_MARK, word) && matches(&LETTER_OR_DIGIT, word)
}

/// `text.replace(/\s+/g, " ").trim()`.
fn one_line(text: &str) -> String {
    let joined = match JS_SPACES.as_ref() {
        Some(regex) => {
            let mut out = String::with_capacity(text.len());
            let mut at = 0;
            for found in regex.find_iter(text) {
                out.push_str(&text[at..found.start()]);
                out.push(' ');
                at = found.end();
            }
            out.push_str(&text[at..]);
            out
        }
        None => text.to_string(),
    };
    js_trim(&joined).to_string()
}

/// `holdIssueGroupNameToFacts`: the name OneUptime AI gave a group, held to its facts, or none -
/// and the group goes by its cause's own words:
///
/// - one plain line, of a sensible length, with no link, no address and no Markdown;
/// - it names the cause's fact (F1) among those it rests on, and only facts it was given;
/// - every word in it that is a name, an id, a path or a pattern - a word with a digit or one of
///   `- _ . / = * : @` - is one of its facts' own: "static-site" from module=static-site, never a
///   store's name;
/// - it names none of the group's stores (`store_names`), which it was never told.
pub fn hold_name_to_facts(
    answer: Option<&NameAnswer>,
    facts: &[NameFact],
    store_names: &[String],
) -> Option<String> {
    let answer = answer?;
    let name = one_line(&answer.name);
    // A sentence's own full stop is no part of a name.
    let name = js_trim(name.trim_end_matches(['.', '。'])).to_string();
    let length = name.chars().count();
    if !(MIN_ISSUE_GROUP_NAME_LENGTH..=MAX_ISSUE_GROUP_NAME_LENGTH).contains(&length) {
        return None;
    }
    if matches(&NOT_A_PLAIN_NAME, &name) {
        return None;
    }
    let cited: Vec<String> = answer
        .facts
        .iter()
        .map(|id| js_trim(id).to_uppercase())
        .filter(|id| !id.is_empty())
        .collect();
    if !cited.iter().any(|id| id == "F1")
        || cited
            .iter()
            .any(|id| !facts.iter().any(|fact| fact.id == id))
    {
        return None;
    }
    let fact_text = facts
        .iter()
        .map(|fact| fact.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    if let Some(regex) = DISTINCTIVE_WORD.as_ref() {
        for found in regex.find_iter(&name) {
            // A word's own punctuation at its ends is no part of it.
            let word = name[found.start()..found.end()]
                .trim_matches(|c: char| matches!(c, '.' | ':' | ',' | ';' | '!' | '?' | '-'));
            if !word.is_empty()
                && is_distinctive_word(word)
                && !fact_text.contains(&word.to_lowercase())
            {
                return None;
            }
        }
    }
    let lowered = name.to_lowercase();
    for store_name in store_names {
        let store = js_trim(store_name).to_lowercase();
        if store.chars().count() < 3 || fact_text.contains(&store) {
            continue;
        }
        let pattern = format!(
            r"(^|[^\p{{L}}\p{{N}}]){}($|[^\p{{L}}\p{{N}}])",
            escape_regex(&store)
        );
        if Regex::new(&pattern).is_ok_and(|regex| regex.is_match(&lowered)) {
            return None;
        }
    }
    Some(name)
}

/// `escapeRegExp`: a text matched as it is written.
fn escape_regex(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for c in text.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::grouping::GroupCode;

    fn module_facts() -> GroupFacts {
        GroupFacts {
            tag: Some(("module".to_string(), "static-site".to_string())),
            tag_role: Some(TagRole::Module),
            tags: vec![
                ("Module".to_string(), "static-site".to_string()),
                ("owner_team".to_string(), "web".to_string()),
            ],
            store_kind: Some("AWS S3 Bucket".to_string()),
            region: Some("us-east-1".to_string()),
            ..GroupFacts::new(Cause::Tags, "access-logging-off")
        }
    }

    #[test]
    fn a_group_s_cause_is_said_in_oneuptime_s_words() {
        assert_eq!(
            describe_issue_group_cause(&module_facts()),
            "the static-site module"
        );
        let stack = GroupFacts {
            stack_name: Some("web".to_string()),
            ..GroupFacts::new(Cause::Stack, "public-read")
        };
        assert_eq!(
            describe_issue_group_cause(&stack),
            "the CloudFormation stack web"
        );
        let role = GroupFacts {
            creator: Some("role/terraform-ci".to_string()),
            ..GroupFacts::new(Cause::Creator, "public-read")
        };
        assert_eq!(
            describe_issue_group_cause(&role),
            "stores the terraform-ci role created"
        );
        let root = GroupFacts {
            creator: Some("root".to_string()),
            ..GroupFacts::new(Cause::Creator, "public-read")
        };
        assert_eq!(
            describe_issue_group_cause(&root),
            "stores the account's root user created"
        );
        let pattern = GroupFacts {
            pattern: Some("*-exports-*".to_string()),
            ..GroupFacts::new(Cause::NamePattern, "public-read")
        };
        assert_eq!(
            describe_issue_group_cause(&pattern),
            "stores named *-exports-*"
        );
        let code = GroupFacts {
            code: Some(GroupCode {
                repository_id: "r1".to_string(),
                repository_name: "example/infra".to_string(),
                paths: vec!["modules/static-site".to_string()],
                code_kind: "Terraform".to_string(),
                reason: "NamedAfter".to_string(),
            }),
            ..GroupFacts::new(Cause::DeclaredCode, "public-read")
        };
        assert_eq!(
            describe_issue_group_cause(&code),
            "the code in modules/static-site"
        );
        assert_eq!(
            fill_cause_words(
                "stores {{unknown}} and {{ tag }}",
                &[("tag", "a=b".to_string())]
            ),
            "stores {{unknown}} and a=b"
        );
        assert_eq!(describe_creator_identity("user/example"), "example");
    }

    #[test]
    fn the_name_is_asked_from_what_made_the_stores_the_check_and_what_they_are() {
        let facts = issue_group_name_facts(
            &module_facts(),
            "Access logs are off",
            "Reads are not logged.",
            40,
        );
        assert_eq!(
            facts,
            vec![
                NameFact {
                    id: "F1",
                    about: NameFactAbout::Cause,
                    // The tag the group is of once, the other tag they all carry too.
                    text: "the static-site module; tag module=static-site; tag owner_team=web"
                        .to_string(),
                },
                NameFact {
                    id: "F2",
                    about: NameFactAbout::Problem,
                    text: "Access logs are off. Reads are not logged.".to_string(),
                },
                NameFact {
                    id: "F3",
                    about: NameFactAbout::Stores,
                    text: "40 stores, AWS S3 Bucket, in us-east-1".to_string(),
                },
            ]
        );
        // The same facts in another language are named again; the counts never change it.
        let hash = issue_group_name_facts_hash(&module_facts(), "en");
        assert_eq!(hash.len(), 64);
        assert_ne!(hash, issue_group_name_facts_hash(&module_facts(), "de"));
        let mut regrouped = module_facts();
        regrouped.account_number = Some("000000000000".to_string());
        assert_eq!(hash, issue_group_name_facts_hash(&regrouped, "en"));
    }

    #[test]
    fn a_name_is_kept_only_when_it_says_what_its_facts_hold() {
        let facts = issue_group_name_facts(
            &module_facts(),
            "Access logs are off",
            "Reads are not logged.",
            40,
        );
        let answer = |name: &str, cited: &[&str]| NameAnswer {
            name: name.to_string(),
            facts: cited.iter().map(|id| (*id).to_string()).collect(),
        };
        let stores = vec!["example-store-logs".to_string(), "ab".to_string()];
        assert_eq!(
            hold_name_to_facts(
                Some(&answer(
                    "  the  static-site module turns off access logs. ",
                    &["f1", "F2"]
                )),
                &facts,
                &stores
            ),
            Some("the static-site module turns off access logs".to_string())
        );
        // No cause cited, a fact it was not given, too short, Markdown, a word no fact holds.
        assert_eq!(
            hold_name_to_facts(
                Some(&answer("the static-site module turns off logs", &["F2"])),
                &facts,
                &stores
            ),
            None
        );
        assert_eq!(
            hold_name_to_facts(
                Some(&answer(
                    "the static-site module turns off logs",
                    &["F1", "F9"]
                )),
                &facts,
                &stores
            ),
            None
        );
        assert_eq!(
            hold_name_to_facts(Some(&answer("logs", &["F1"])), &facts, &stores),
            None
        );
        assert_eq!(
            hold_name_to_facts(
                Some(&answer("the **static-site** module", &["F1"])),
                &facts,
                &stores
            ),
            None
        );
        assert_eq!(
            hold_name_to_facts(
                Some(&answer("the static-site-v2 module turns off logs", &["F1"])),
                &facts,
                &stores
            ),
            None
        );
        // A store's name it was never told.
        assert_eq!(
            hold_name_to_facts(
                Some(&answer(
                    "the static-site module and example-store-logs",
                    &["F1"]
                )),
                &facts,
                &stores
            ),
            None
        );
        assert_eq!(hold_name_to_facts(None, &facts, &stores), None);
    }
}

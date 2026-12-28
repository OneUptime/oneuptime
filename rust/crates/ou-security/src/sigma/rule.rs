//! One Sigma rule's YAML (`SigmaRuleParser.ts`): its selections, the condition over them and its
//! header, each wrong thing refused in the words the rule's form shows.

use super::watchlists::{read_placeholder, WATCHLIST_MODIFIER};
#[cfg(any(test, feature = "testkit"))]
use super::yaml::load_all;
use super::yaml::YamlValue;
use super::{
    SigmaConditionNode, SigmaFieldRequirement, SigmaLevel, SigmaQuantifier, SigmaRule,
    SigmaSelection, SigmaValue, SIGMA_SUPPORTED_MODIFIERS,
};
use crate::log_parsers::js::{is_js_whitespace, js_trim};
use crate::mitre::extract_mitre_from_sigma_tags;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Open,
    Close,
    Word(String),
}

impl Token {
    fn as_str(&self) -> &str {
        match self {
            Self::Open => "(",
            Self::Close => ")",
            Self::Word(word) => word,
        }
    }
}

fn tokens_of(condition: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    for character in condition.chars() {
        let token = match character {
            '(' => Some(Token::Open),
            ')' => Some(Token::Close),
            c if is_js_whitespace(c) => None,
            c => {
                word.push(c);
                continue;
            }
        };
        if !word.is_empty() {
            tokens.push(Token::Word(std::mem::take(&mut word)));
        }
        tokens.extend(token);
    }
    if !word.is_empty() {
        tokens.push(Token::Word(word));
    }
    tokens
}

/// How deep a condition's parentheses and `not`s may nest. Node read as deep as its stack went;
/// nothing a person writes comes near this.
const MAX_CONDITION_DEPTH: usize = 200;

struct ConditionParser {
    tokens: Vec<Token>,
    position: usize,
    depth: usize,
}

impl ConditionParser {
    fn is_word(&self, word: &str) -> bool {
        matches!(self.tokens.get(self.position), Some(Token::Word(w)) if w.to_lowercase() == word)
    }

    fn joined(
        &mut self,
        word: &str,
        next: fn(&mut Self) -> Result<SigmaConditionNode, String>,
    ) -> Result<Vec<SigmaConditionNode>, String> {
        let mut children = vec![next(self)?];
        while self.is_word(word) {
            self.position += 1;
            children.push(next(self)?);
        }
        Ok(children)
    }

    fn any(&mut self) -> Result<SigmaConditionNode, String> {
        let mut children = self.joined("or", Self::all)?;
        Ok(if children.len() == 1 {
            children.remove(0)
        } else {
            SigmaConditionNode::Or(children)
        })
    }

    fn all(&mut self) -> Result<SigmaConditionNode, String> {
        let mut children = self.joined("and", Self::not)?;
        Ok(if children.len() == 1 {
            children.remove(0)
        } else {
            SigmaConditionNode::And(children)
        })
    }

    fn not(&mut self) -> Result<SigmaConditionNode, String> {
        if !self.is_word("not") {
            return self.primary();
        }
        self.position += 1;
        self.deeper(Self::not)
            .map(|child| SigmaConditionNode::Not(Box::new(child)))
    }

    fn deeper(
        &mut self,
        read: fn(&mut Self) -> Result<SigmaConditionNode, String>,
    ) -> Result<SigmaConditionNode, String> {
        self.depth += 1;
        if self.depth > MAX_CONDITION_DEPTH {
            return Err("Sigma condition: it nests too deep.".to_owned());
        }
        let node = read(self)?;
        self.depth -= 1;
        Ok(node)
    }

    fn primary(&mut self) -> Result<SigmaConditionNode, String> {
        let word = match self.tokens.get(self.position) {
            None => return Err("Sigma condition: unexpected end of expression.".to_owned()),
            Some(Token::Close) => {
                return Err("Sigma condition: unexpected closing parenthesis.".to_owned())
            }
            Some(Token::Open) => {
                self.position += 1;
                let inner = self.deeper(Self::any)?;
                if self.tokens.get(self.position) != Some(&Token::Close) {
                    return Err("Sigma condition: missing closing parenthesis.".to_owned());
                }
                self.position += 1;
                return Ok(inner);
            }
            Some(Token::Word(word)) => word.clone(),
        };
        let is_count = word.chars().all(|c| c.is_ascii_digit());
        let lowered = word.to_lowercase();
        if is_count || lowered == "all" || lowered == "any" {
            let is_of = matches!(
                self.tokens.get(self.position + 1),
                Some(Token::Word(of)) if of.to_lowercase() == "of"
            );
            if is_of {
                let Some(Token::Word(pattern)) = self.tokens.get(self.position + 2) else {
                    return Err(format!(
                        "Sigma condition: \"{word} of\" must be followed by a selection pattern or \"them\"."
                    ));
                };
                let pattern = pattern.clone();
                self.position += 3;
                let quantifier = match lowered.as_str() {
                    "any" => SigmaQuantifier::Any,
                    "all" => SigmaQuantifier::All,
                    count => SigmaQuantifier::Count(count.parse().unwrap_or(f64::INFINITY)),
                };
                return Ok(SigmaConditionNode::Of {
                    quantifier,
                    pattern,
                });
            }
            if is_count {
                return Err(format!(
                    "Sigma condition: bare number \"{word}\" — expected \"{word} of <pattern>\"."
                ));
            }
        }
        self.position += 1;
        Ok(SigmaConditionNode::Selection(word))
    }
}

fn parse_condition(condition: &str) -> Result<SigmaConditionNode, String> {
    let mut parser = ConditionParser {
        tokens: tokens_of(condition),
        position: 0,
        depth: 0,
    };
    let node = parser.any()?;
    match parser.tokens.get(parser.position) {
        None => Ok(node),
        Some(token) => Err(format!(
            "Sigma condition: unexpected token after end of expression (near \"{}\").",
            token.as_str()
        )),
    }
}

/// A scalar of the YAML; `None` for a map, a list or a date, which is no scalar to JavaScript.
fn scalar(value: &YamlValue) -> Option<SigmaValue> {
    Some(match value {
        YamlValue::Null => SigmaValue::Null,
        YamlValue::Bool(value) => SigmaValue::Bool(*value),
        YamlValue::Number(value) => SigmaValue::Number(*value),
        YamlValue::Text(text) => SigmaValue::Text(text.clone()),
        YamlValue::Date(_) | YamlValue::List(_) | YamlValue::Map(_) => return None,
    })
}

/// A value as an error names it (`JSON.stringify`).
fn written(value: &SigmaValue) -> String {
    match value {
        SigmaValue::Text(text) => serde_json::Value::String(text.clone()).to_string(),
        value => value.to_text(),
    }
}

fn check_watchlist_requirement(
    key: &str,
    modifiers: &[String],
    values: &[SigmaValue],
) -> Result<(), String> {
    if modifiers.len() > 1 {
        return Err(format!(
            "Sigma detection: \"{key}\" reads a watchlist, and expand takes no other modifier. Write the field and |expand alone, such as principalUser|expand: '%vip_users%'; to match part of a value, put * in the watchlist's values."
        ));
    }
    match values.iter().find(|value| read_placeholder(value).is_none()) {
        None => Ok(()),
        Some(value) => Err(format!(
            "Sigma detection: \"{key}\" names a watchlist between % signs, such as '%vip_users%' (letters, digits and underscores, starting with a letter), not {}.",
            written(value)
        )),
    }
}

fn parse_requirement(key: &str, value: &YamlValue) -> Result<SigmaFieldRequirement, String> {
    let mut parts = key.split('|');
    let field = js_trim(parts.next().unwrap_or("")).to_owned();
    if field.is_empty() {
        return Err(format!("Sigma detection: empty field name in \"{key}\"."));
    }
    let modifiers: Vec<String> = parts.map(|part| js_trim(part).to_lowercase()).collect();
    if let Some(modifier) = modifiers
        .iter()
        .find(|modifier| !SIGMA_SUPPORTED_MODIFIERS.contains(&modifier.as_str()))
    {
        return Err(format!(
            "Sigma detection: unsupported field modifier \"{modifier}\" on \"{key}\". Supported: {}.",
            SIGMA_SUPPORTED_MODIFIERS.join(", ")
        ));
    }
    let given = match value {
        YamlValue::List(items) => items.as_slice(),
        value => std::slice::from_ref(value),
    };
    if given.is_empty() {
        return Err(format!(
            "Sigma detection: field \"{key}\" has an empty value list."
        ));
    }
    let values: Vec<SigmaValue> = given.iter().map(scalar).collect::<Option<_>>().ok_or_else(|| {
        format!(
            "Sigma detection: field \"{key}\" has a nested object value — only scalars, lists of scalars, and null are supported."
        )
    })?;
    if modifiers
        .iter()
        .any(|modifier| modifier == WATCHLIST_MODIFIER)
    {
        check_watchlist_requirement(key, &modifiers, &values)?;
    }
    Ok(SigmaFieldRequirement {
        field,
        modifiers,
        values,
    })
}

fn parse_fields(entries: &[(String, YamlValue)]) -> Result<Vec<SigmaFieldRequirement>, String> {
    entries
        .iter()
        .map(|(key, value)| parse_requirement(key, value))
        .collect()
}

fn parse_selection(name: &str, value: &YamlValue) -> Result<SigmaSelection, String> {
    let of_maps = |field_maps| SigmaSelection {
        name: name.to_owned(),
        field_maps,
        keywords: Vec::new(),
    };
    match value {
        YamlValue::Map(entries) => {
            let fields = parse_fields(entries)?;
            if fields.is_empty() {
                return Err(format!("Sigma detection: selection \"{name}\" is empty."));
            }
            Ok(of_maps(vec![fields]))
        }
        YamlValue::List(items) if items.is_empty() => Err(format!(
            "Sigma detection: selection \"{name}\" is an empty list."
        )),
        YamlValue::List(items) => {
            if let Some(maps) = items
                .iter()
                .map(YamlValue::entries)
                .collect::<Option<Vec<_>>>()
            {
                let mut field_maps = Vec::new();
                for entries in maps {
                    let fields = parse_fields(entries)?;
                    if !fields.is_empty() {
                        field_maps.push(fields);
                    }
                }
                if field_maps.is_empty() {
                    return Err(format!("Sigma detection: selection \"{name}\" is empty."));
                }
                return Ok(of_maps(field_maps));
            }
            match items.iter().map(scalar).collect::<Option<Vec<_>>>() {
                Some(words) => Ok(SigmaSelection {
                    name: name.to_owned(),
                    field_maps: Vec::new(),
                    keywords: words.iter().map(SigmaValue::to_text).collect(),
                }),
                None => Err(format!(
                    "Sigma detection: selection \"{name}\" mixes maps and scalars — use either a field map list or a keyword list."
                )),
            }
        }
        _ => Err(format!(
            "Sigma detection: selection \"{name}\" must be a map or a list."
        )),
    }
}

/// The selections a pattern of a condition names (`matchSelectionNames`).
pub fn matching_selections<'a>(
    pattern: &str,
    selections: &'a [SigmaSelection],
) -> Vec<&'a SigmaSelection> {
    let prefix = pattern.strip_suffix('*');
    selections
        .iter()
        .filter(|selection| match prefix {
            _ if pattern.to_lowercase() == "them" => true,
            Some(prefix) => selection.name.starts_with(prefix),
            None => selection.name == pattern,
        })
        .collect()
}

fn check_names(node: &SigmaConditionNode, selections: &[SigmaSelection]) -> Result<(), String> {
    let known = || {
        selections
            .iter()
            .map(|selection| selection.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match node {
        SigmaConditionNode::Selection(name) => {
            if selections.iter().any(|selection| selection.name == *name) {
                return Ok(());
            }
            Err(format!(
                "Sigma condition: unknown selection \"{name}\". Known selections: {}.",
                known()
            ))
        }
        SigmaConditionNode::Of { pattern, .. } => {
            if !matching_selections(pattern, selections).is_empty() {
                return Ok(());
            }
            Err(format!(
                "Sigma condition: pattern \"{pattern}\" matches no selection. Known selections: {}.",
                known()
            ))
        }
        SigmaConditionNode::Not(child) => check_names(child, selections),
        SigmaConditionNode::And(children) | SigmaConditionNode::Or(children) => children
            .iter()
            .try_for_each(|child| check_names(child, selections)),
    }
}

/// `String(value || "")`.
fn text_or_empty(value: Option<&YamlValue>) -> String {
    value
        .filter(|value| !value.is_falsy())
        .map(YamlValue::to_text)
        .unwrap_or_default()
}

/// A document's `tags`; none when it is no list.
pub(super) fn tags_of(document: &YamlValue) -> Vec<String> {
    match document.get("tags") {
        Some(YamlValue::List(tags)) => tags.iter().map(YamlValue::to_text).collect(),
        _ => Vec::new(),
    }
}

/// One rule's document (`parseDocument`).
pub(super) fn parse_document(document: &YamlValue) -> Result<SigmaRule, String> {
    let detection = document
        .get("detection")
        .and_then(YamlValue::entries)
        .ok_or("Sigma rule: a `detection` mapping is required.")?;
    let condition = match document.get("detection").and_then(|d| d.get("condition")) {
        Some(YamlValue::Text(condition)) if !js_trim(condition).is_empty() => condition,
        _ => {
            return Err("Sigma rule: `detection.condition` must be a non-empty string.".to_owned())
        }
    };
    if condition.contains('|') {
        return Err("Sigma rule: aggregation expressions (`| count() ...`) are not supported. Use a plain boolean condition.".to_owned());
    }
    let selections = detection
        .iter()
        .filter(|(key, _)| key != "condition" && key != "timeframe")
        .map(|(key, value)| parse_selection(key, value))
        .collect::<Result<Vec<_>, _>>()?;
    if selections.is_empty() {
        return Err("Sigma rule: `detection` must contain at least one selection.".to_owned());
    }
    let condition = parse_condition(condition)?;
    check_names(&condition, &selections)?;
    let tags = tags_of(document);
    let (mitre_tactics, mitre_techniques) = extract_mitre_from_sigma_tags(&tags);
    let title = text_or_empty(document.get("title"));
    let logsource: BTreeMap<String, String> = document
        .get("logsource")
        .and_then(YamlValue::entries)
        .unwrap_or_default()
        .iter()
        .map(|(key, value)| (key.clone(), value.to_text()))
        .collect();
    Ok(SigmaRule {
        title: if title.is_empty() {
            "Untitled Sigma Rule".to_owned()
        } else {
            title
        },
        id: text_or_empty(document.get("id")),
        description: text_or_empty(document.get("description")),
        level: SigmaLevel::of(&text_or_empty(document.get("level"))),
        status: text_or_empty(document.get("status")),
        tags,
        mitre_tactics,
        mitre_techniques,
        logsource,
        selections,
        condition,
        watchlists: None,
    })
}

/// One Sigma rule's YAML (`SigmaRuleParser.parse`).
///
/// # Errors
///
/// What is wrong with it, in the words the rule's form shows.
#[cfg(any(test, feature = "testkit"))]
pub fn parse_rule(yaml: &str) -> Result<SigmaRule, String> {
    if js_trim(yaml).is_empty() {
        return Err("Sigma rule: YAML is empty.".to_owned());
    }
    let invalid = |reason: String| format!("Sigma rule: invalid YAML — {reason}");
    let mut documents = load_all(yaml).map_err(invalid)?;
    if documents.len() > 1 {
        return Err(invalid(
            "expected a single document in the stream, but found more".to_owned(),
        ));
    }
    match documents.pop() {
        Some(document @ YamlValue::Map(_)) => parse_document(&document),
        _ => Err("Sigma rule: YAML must be a mapping.".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn with_detection(detection: &str) -> String {
        format!("title: T\ndetection:\n{detection}")
    }

    fn refusal(yaml: &str) -> String {
        parse_rule(yaml).err().unwrap_or_default()
    }

    fn selection(name: &str) -> SigmaConditionNode {
        SigmaConditionNode::Selection(name.to_owned())
    }

    #[test]
    fn a_rule_is_read_with_its_header_selections_and_condition() -> TestResult {
        let rule = parse_rule(
            r#"title: Suspicious PowerShell
id: 4b7a1c
status: test
level: HIGH
description: Encoded commands
tags:
  - attack.execution
  - attack.t1059.001
  - attack.ta0005
  - detection.emerging
logsource:
  product: windows
detection:
  selection:
    Image|endswith: '\powershell.exe'
    CommandLine|contains|all:
      - ' -enc'
      - 4104
  filter_admin:
    - user: admin
    - user|startswith: svc-
  words:
    - mimikatz
    - 42
  condition: (selection or words) and not 1 of filter_*"#,
        )?;
        assert_eq!(
            (rule.title.as_str(), rule.id.as_str()),
            ("Suspicious PowerShell", "4b7a1c")
        );
        assert_eq!(
            (rule.level, rule.status.as_str()),
            (SigmaLevel::High, "test")
        );
        assert_eq!(rule.mitre_tactics, ["TA0002", "TA0005"]);
        assert_eq!(rule.mitre_techniques, ["T1059.001"]);
        assert_eq!(
            rule.logsource.get("product").map(String::as_str),
            Some("windows")
        );
        assert_eq!(
            rule.selections[0].field_maps[0][1],
            SigmaFieldRequirement {
                field: "CommandLine".to_owned(),
                modifiers: vec!["contains".to_owned(), "all".to_owned()],
                values: vec![
                    SigmaValue::Text(" -enc".to_owned()),
                    SigmaValue::Number(4104.0)
                ],
            }
        );
        assert_eq!(rule.selections[1].field_maps.len(), 2);
        assert_eq!(rule.selections[2].keywords, ["mimikatz", "42"]);
        assert_eq!(
            rule.condition,
            SigmaConditionNode::And(vec![
                SigmaConditionNode::Or(vec![selection("selection"), selection("words")]),
                SigmaConditionNode::Not(Box::new(SigmaConditionNode::Of {
                    quantifier: SigmaQuantifier::Count(1.0),
                    pattern: "filter_*".to_owned(),
                })),
            ])
        );
        Ok(())
    }

    #[test]
    fn what_a_rule_leaves_out_has_its_default() -> TestResult {
        let rule = parse_rule(&with_detection("  s:\n    a: null\n  condition: s"))?;
        assert_eq!(
            (rule.level, rule.description.as_str()),
            (SigmaLevel::Medium, "")
        );
        assert_eq!(
            rule.selections[0].field_maps[0][0].values,
            [SigmaValue::Null]
        );
        let untitled = parse_rule("level: nonsense\ndetection:\n  s: [a]\n  condition: s")?;
        assert_eq!(untitled.title, "Untitled Sigma Rule");
        assert_eq!(untitled.level, SigmaLevel::Medium);
        Ok(())
    }

    #[test]
    fn what_is_wrong_with_a_rule_is_said_as_its_form_shows_it() {
        for (yaml, words) in [
            (String::new(), "Sigma rule: YAML is empty."),
            ("- a\n- b".to_owned(), "Sigma rule: YAML must be a mapping."),
            ("title: [unclosed".to_owned(), "Sigma rule: invalid YAML — "),
            ("title: T".to_owned(), "Sigma rule: a `detection` mapping is required."),
            (
                with_detection("  s: [a]"),
                "Sigma rule: `detection.condition` must be a non-empty string.",
            ),
            (
                with_detection("  s: [a]\n  condition: s | count() by user > 5"),
                "Sigma rule: aggregation expressions (`| count() ...`) are not supported. Use a plain boolean condition.",
            ),
            (
                with_detection("  timeframe: 5m\n  condition: s"),
                "Sigma rule: `detection` must contain at least one selection.",
            ),
            (
                with_detection("  s: [a]\n  condition: s and other"),
                "Sigma condition: unknown selection \"other\". Known selections: s.",
            ),
            (
                with_detection("  s: [a]\n  condition: 1 of filter*"),
                "Sigma condition: pattern \"filter*\" matches no selection. Known selections: s.",
            ),
            (
                with_detection("  s: [a]\n  condition: (s"),
                "Sigma condition: missing closing parenthesis.",
            ),
            (
                with_detection("  s: [a]\n  condition: s s"),
                "Sigma condition: unexpected token after end of expression (near \"s\").",
            ),
            (
                with_detection("  s: [a]\n  condition: 2"),
                "Sigma rule: `detection.condition` must be a non-empty string.",
            ),
            (
                with_detection("  s: [a]\n  condition: s and 2"),
                "Sigma condition: bare number \"2\" — expected \"2 of <pattern>\".",
            ),
            (
                with_detection("  s: [a]\n  condition: all of ("),
                "Sigma condition: \"all of\" must be followed by a selection pattern or \"them\".",
            ),
            (
                with_detection("  s:\n    user|base64: x\n  condition: s"),
                "Sigma detection: unsupported field modifier \"base64\" on \"user|base64\". Supported: contains, startswith, endswith, all, re, cased, gt, gte, lt, lte, cidr, exists, windash, expand.",
            ),
            (
                with_detection("  s:\n    user: []\n  condition: s"),
                "Sigma detection: field \"user\" has an empty value list.",
            ),
            (
                with_detection("  s:\n    user: {a: b}\n  condition: s"),
                "Sigma detection: field \"user\" has a nested object value — only scalars, lists of scalars, and null are supported.",
            ),
            (
                with_detection("  s: text\n  condition: s"),
                "Sigma detection: selection \"s\" must be a map or a list.",
            ),
            (
                with_detection("  s: [a, {b: c}]\n  condition: s"),
                "Sigma detection: selection \"s\" mixes maps and scalars — use either a field map list or a keyword list.",
            ),
            (
                with_detection("  s: [{}]\n  condition: s"),
                "Sigma detection: selection \"s\" is empty.",
            ),
            (
                with_detection("  s: [{}, {}]\n  condition: s"),
                "Sigma detection: selection \"s\" is empty.",
            ),
            (
                with_detection("  s:\n    user|expand: vip_users\n  condition: s"),
                "Sigma detection: \"user|expand\" names a watchlist between % signs, such as '%vip_users%' (letters, digits and underscores, starting with a letter), not \"vip_users\".",
            ),
            (
                with_detection("  s:\n    user|contains|expand: '%vip%'\n  condition: s"),
                "Sigma detection: \"user|contains|expand\" reads a watchlist, and expand takes no other modifier.",
            ),
        ] {
            let refused = refusal(&yaml);
            assert!(refused.starts_with(words), "{yaml}\n{refused}");
        }
        let nested = with_detection(&format!("  s: [a]\n  condition: {}s", "not ".repeat(5000)));
        assert_eq!(refusal(&nested), "Sigma condition: it nests too deep.");
    }

    #[test]
    fn a_condition_names_selections_whatever_the_case_of_its_words() -> TestResult {
        let refused = refusal(&with_detection(
            "  a: [x]\n  b: [y]\n  condition: A1 OR NOT all of them",
        ));
        assert!(refused.contains("unknown selection \"A1\""), "{refused}");
        let rule = parse_rule(&with_detection(
            "  a: [x]\n  b: [y]\n  condition: a AND NOT any of THEM",
        ))?;
        let SigmaConditionNode::And(children) = &rule.condition else {
            return Err(format!("{:?}", rule.condition).into());
        };
        assert_eq!(children[0], selection("a"));
        assert_eq!(matching_selections("Them", &rule.selections).len(), 2);
        assert_eq!(matching_selections("a", &rule.selections).len(), 1);
        assert!(matching_selections("c*", &rule.selections).is_empty());
        Ok(())
    }
}

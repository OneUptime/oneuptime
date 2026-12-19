//! An SLO's metric search read into its terms (Node's `parseSloMetricSearch`), in the
//! Metrics explorer's grammar (`TelemetrySearchQuery.parseSearchQuery`, with no fields it
//! knows): `@k:v`, `k:v`, a leading `-`, a glob, a list, a comparison. A move reads an SLO's
//! filter through it to find the one account the filter names ([`super::chart_moves`]).
//!
//! The grammar is the one `ou_domain_platform::slo_request_filter` ports for the SLOs'
//! counting; that crate depends on this one, so the part a move reads is ported here too.

use ou_model_hooks::js;

/// The longest metric search, in UTF-16 units (`SLO_METRIC_FILTER_MAX_LENGTH`).
pub const SLO_METRIC_FILTER_MAX_LENGTH: usize = 500;

/// The most terms a metric search may have (`SLO_METRIC_FILTER_MAX_TERMS`).
pub const SLO_METRIC_FILTER_MAX_TERMS: usize = 10;

/// What a search token is (`SearchTokenType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchTokenType {
    /// Words that are no filter.
    FreeText,
    /// `field:value`.
    Field,
    /// `@attribute:value`.
    Attribute,
}

/// What a value compares by (`SearchValueOperator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchValueOperator {
    Equals,
    NotEquals,
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    Wildcard,
    NotWildcard,
    GreaterThan,
    GreaterThanOrEqual,
    LessThan,
    LessThanOrEqual,
    In,
    NotIn,
    Exists,
    NotExists,
}

impl SearchValueOperator {
    /// The exact opposite (`negateOperator`): a leading `-` composes with every operator.
    pub const fn negated(self) -> Self {
        match self {
            Self::Equals => Self::NotEquals,
            Self::NotEquals => Self::Equals,
            Self::Contains => Self::NotContains,
            Self::NotContains => Self::Contains,
            Self::Wildcard => Self::NotWildcard,
            Self::NotWildcard => Self::Wildcard,
            Self::In => Self::NotIn,
            Self::NotIn => Self::In,
            Self::Exists => Self::NotExists,
            Self::NotExists => Self::Exists,
            Self::GreaterThan => Self::LessThanOrEqual,
            Self::GreaterThanOrEqual => Self::LessThan,
            Self::LessThan => Self::GreaterThanOrEqual,
            Self::LessThanOrEqual => Self::GreaterThan,
            Self::StartsWith => Self::StartsWith,
            Self::EndsWith => Self::EndsWith,
        }
    }
}

/// What a value means (`SearchValuePredicate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchValuePredicate {
    /// How it compares.
    pub operator: SearchValueOperator,
    /// The one literal it compares against: a glob as typed, anything else with its escapes
    /// resolved; empty for `Exists` and `NotExists`.
    pub value: String,
    /// A list's entries (`In`, `NotIn`) or globs (`Wildcard`, `NotWildcard`).
    pub values: Vec<String>,
}

/// One token of a search (`SearchToken`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchToken {
    /// What it is.
    pub token_type: SearchTokenType,
    /// The field's or the attribute's key, as typed; empty for free text.
    pub key: String,
    /// What its value means, already negated for a leading `-`.
    pub predicate: SearchValuePredicate,
    /// The token as typed.
    pub raw: String,
}

/// One term of a metric search (`SloMetricAttributeTerm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SloMetricAttributeTerm {
    /// The attribute's key.
    pub key: String,
    /// What it matches, already negated for a leading `-`.
    pub predicate: SearchValuePredicate,
}

/// A metric search read (`ParsedSloMetricSearch`): its terms, or that it has a problem - too
/// long, too many terms, or free text - and then no terms.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedSloMetricSearch {
    /// Its terms, every one of which must match.
    pub terms: Vec<SloMetricAttributeTerm>,
    /// Whether it cannot be read.
    pub has_problem: bool,
}

/// `value` without one layer of surrounding double quotes (`stripQuotes`).
fn strip_quotes(value: &str) -> &str {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        return &value[1..value.len() - 1];
    }
    value
}

/// Whether `value` holds a wildcard (`*`, `?`) no backslash escapes (`hasWildcard`).
fn has_wildcard(value: &str) -> bool {
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '*' | '?' => return true,
            _ => {}
        }
    }
    false
}

/// `value` with its escapes resolved: the literal text meant (`unescapeWildcards`).
fn unescape_wildcards(value: &str) -> String {
    let mut literal = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(escaped) = chars.next() {
                literal.push(escaped);
                continue;
            }
        }
        literal.push(c);
    }
    literal
}

/// A search split into its tokens (`tokenizeSearchQuery`) with no fields known: at each space
/// outside quotes and brackets, escapes kept as typed. A space after `@attribute:` is taken
/// into the token - the next word is its value.
fn tokenize_search_query(raw: &str) -> Vec<String> {
    let is_awaiting_value = |current: &str| {
        let Some(prefix) = current.strip_suffix(':') else {
            return false;
        };
        let prefix = prefix.strip_prefix('-').unwrap_or(prefix);
        prefix.starts_with('@') && prefix.len() > 1
    };
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut depth: usize = 0;
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                current.push(c);
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                }
            }
            '"' => {
                in_quotes = !in_quotes;
                current.push(c);
            }
            '(' | '[' if !in_quotes => {
                depth += 1;
                current.push(c);
            }
            ')' | ']' if !in_quotes => {
                depth = depth.saturating_sub(1);
                current.push(c);
            }
            ' ' if !in_quotes && depth == 0 => {
                if is_awaiting_value(&current) {
                    continue;
                }
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// A list's text cut at each separator - a `,`, or `OR` in any case between white space -
/// each run of white space read once (`splitOnListSeparators`).
fn split_on_list_separators(inner: &str) -> Vec<String> {
    let chars: Vec<char> = inner.chars().collect();
    let is_white_space = |at: usize| chars.get(at).is_some_and(|c| js::is_space(*c));
    let text = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    let mut entries = Vec::new();
    let mut entry_start = 0;
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == ',' {
            entries.push(text(entry_start, index));
            index += 1;
            entry_start = index;
            continue;
        }
        if !is_white_space(index) {
            index += 1;
            continue;
        }
        let mut run_end = index;
        while is_white_space(run_end) {
            run_end += 1;
        }
        let is_or = matches!(chars.get(run_end), Some('O' | 'o'))
            && matches!(chars.get(run_end + 1), Some('R' | 'r'))
            && is_white_space(run_end + 2);
        if !is_or {
            index = run_end;
            continue;
        }
        let mut separator_end = run_end + 2;
        while is_white_space(separator_end) {
            separator_end += 1;
        }
        entries.push(text(entry_start, index));
        index = separator_end;
        entry_start = index;
    }
    entries.push(text(entry_start, chars.len()));
    entries
}

/// A list's entries, quotes stripped and escapes kept (`splitList`).
fn split_list(inner: &str) -> Vec<String> {
    split_on_list_separators(inner)
        .iter()
        .map(|entry| strip_quotes(js::trim(entry)).to_string())
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// What the value half of `key:value` means (`parseSearchValue`), negated for a leading `-`.
fn parse_search_value(raw_value: &str, negated: bool) -> SearchValuePredicate {
    let build =
        |operator: SearchValueOperator, value: String, values: Vec<String>| SearchValuePredicate {
            operator: if negated {
                operator.negated()
            } else {
                operator
            },
            value,
            values,
        };
    let trimmed = js::trim(raw_value);
    if trimmed == "*" {
        return build(SearchValueOperator::Exists, String::new(), Vec::new());
    }
    let literal = |rest: &str| unescape_wildcards(strip_quotes(rest));
    if let Some(rest) = trimmed.strip_prefix('~') {
        return build(SearchValueOperator::Contains, literal(rest), Vec::new());
    }
    if let Some(rest) = trimmed.strip_prefix('!') {
        return build(SearchValueOperator::NotEquals, literal(rest), Vec::new());
    }
    for (prefix, operator) in [
        (">=", SearchValueOperator::GreaterThanOrEqual),
        ("<=", SearchValueOperator::LessThanOrEqual),
        (">", SearchValueOperator::GreaterThan),
        ("<", SearchValueOperator::LessThan),
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return build(operator, strip_quotes(rest).to_string(), Vec::new());
        }
    }
    let is_bracketed_list = (trimmed.starts_with('(') && trimmed.ends_with(')'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'));
    if is_bracketed_list && trimmed.len() >= 2 {
        let entries = split_list(&trimmed[1..trimmed.len() - 1]);
        let Some(first) = entries.first().cloned() else {
            return build(SearchValueOperator::Contains, String::new(), Vec::new());
        };
        if entries.iter().any(|entry| has_wildcard(entry)) {
            return build(SearchValueOperator::Wildcard, first, entries);
        }
        let literals: Vec<String> = entries.iter().map(|e| unescape_wildcards(e)).collect();
        if let [only] = literals.as_slice() {
            return build(SearchValueOperator::Equals, only.clone(), Vec::new());
        }
        let first_literal = literals.first().cloned().unwrap_or_default();
        return build(SearchValueOperator::In, first_literal, literals);
    }
    let unquoted = strip_quotes(trimmed);
    if has_wildcard(unquoted) {
        return build(
            SearchValueOperator::Wildcard,
            unquoted.to_string(),
            vec![unquoted.to_string()],
        );
    }
    build(
        SearchValueOperator::Equals,
        unescape_wildcards(unquoted),
        Vec::new(),
    )
}

/// Whether `key` may stand bare before `:value` as a field rather than be read as prose
/// (`BARE_FIELD_KEY_REGEX`, `^[A-Za-z_][A-Za-z0-9._\-/]*$`).
fn is_bare_field_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
}

/// A whole search read into tokens (`parseSearchQuery`), with no fields known and no field
/// aliases. `AND`, `OR` and `NOT` alone are no tokens, and words that are no filter, side by
/// side, are one free text token.
pub fn parse_search_query(raw: &str) -> Vec<SearchToken> {
    let trimmed = js::trim(raw);
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    let mut free_text: Vec<String> = Vec::new();
    let flush = |tokens: &mut Vec<SearchToken>, free_text: &mut Vec<String>| {
        if free_text.is_empty() {
            return;
        }
        let combined = free_text.join(" ");
        free_text.clear();
        tokens.push(SearchToken {
            token_type: SearchTokenType::FreeText,
            key: String::new(),
            predicate: SearchValuePredicate {
                operator: SearchValueOperator::Contains,
                value: combined.clone(),
                values: Vec::new(),
            },
            raw: combined,
        });
    };
    for raw_token in tokenize_search_query(trimmed) {
        if matches!(raw_token.as_str(), "AND" | "OR" | "NOT") {
            continue;
        }
        let mut working = raw_token.as_str();
        let mut negated = false;
        if working.len() > 1 {
            if let Some(rest) = working.strip_prefix('-') {
                negated = true;
                working = rest;
            }
        }
        let is_attribute = working.starts_with('@');
        if is_attribute {
            working = &working[1..];
        }
        // A quoted token is free text even with a colon in it.
        let colon = if working.starts_with('"') {
            None
        } else {
            working.find(':').filter(|at| *at > 0)
        };
        let Some(colon) = colon else {
            if !is_attribute {
                free_text.push(unescape_wildcards(strip_quotes(working)));
            }
            continue;
        };
        let raw_key = &working[..colon];
        let raw_value = &working[colon + 1..];
        if raw_value.is_empty() {
            continue;
        }
        // Prose with a colon in it stays prose: `12:30`, `https://example.com`.
        if !is_attribute && (!is_bare_field_key(raw_key) || raw_value.starts_with("//")) {
            free_text.push(unescape_wildcards(strip_quotes(&raw_token)));
            continue;
        }
        flush(&mut tokens, &mut free_text);
        tokens.push(SearchToken {
            token_type: if is_attribute {
                SearchTokenType::Attribute
            } else {
                SearchTokenType::Field
            },
            key: raw_key.to_string(),
            predicate: parse_search_value(raw_value, negated),
            raw: raw_token.clone(),
        });
    }
    flush(&mut tokens, &mut free_text);
    tokens
}

/// `parseSloMetricSearch`: a metric search - an SLO's good condition or its filter - read into
/// its terms. Every term is an attribute: `@k:v`, or `k:v`. One too long, of too many terms
/// or with free text has a problem, and no terms.
pub fn parse_slo_metric_search(raw: Option<&str>) -> ParsedSloMetricSearch {
    let Some(search) = raw.map(js::trim).filter(|search| !search.is_empty()) else {
        return ParsedSloMetricSearch::default();
    };
    let problem = ParsedSloMetricSearch {
        terms: Vec::new(),
        has_problem: true,
    };
    if js::length(search) > SLO_METRIC_FILTER_MAX_LENGTH {
        return problem;
    }
    let tokens = parse_search_query(search);
    if tokens.len() > SLO_METRIC_FILTER_MAX_TERMS {
        return problem;
    }
    let mut terms = Vec::with_capacity(tokens.len());
    for token in tokens {
        if token.token_type == SearchTokenType::FreeText {
            return problem;
        }
        terms.push(SloMetricAttributeTerm {
            key: token.key,
            predicate: token.predicate,
        });
    }
    ParsedSloMetricSearch {
        terms,
        has_problem: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn equals(key: &str, value: &str) -> SloMetricAttributeTerm {
        SloMetricAttributeTerm {
            key: key.to_string(),
            predicate: SearchValuePredicate {
                operator: SearchValueOperator::Equals,
                value: value.to_string(),
                values: Vec::new(),
            },
        }
    }

    #[test]
    fn a_search_of_attributes_reads_into_its_terms() {
        let id = "/subscriptions/s/resourceGroups/rg/providers/Microsoft.DocumentDB/databaseAccounts/orders-db";
        assert_eq!(
            parse_slo_metric_search(Some(&format!("@azuremonitor.resource_id:\"{id}\""))),
            ParsedSloMetricSearch {
                terms: vec![equals("azuremonitor.resource_id", id)],
                has_problem: false,
            }
        );
        // A bare key is an attribute here too; a space after "@key:" is no new token.
        assert_eq!(
            parse_slo_metric_search(Some("region:eu @tier: gold")).terms,
            vec![equals("region", "eu"), equals("tier", "gold")]
        );
        assert_eq!(
            parse_slo_metric_search(Some("@k:[only]")).terms,
            vec![equals("k", "only")]
        );
        // "-@k:!v" is "not not v": v.
        assert_eq!(
            parse_slo_metric_search(Some("-@k:!v")).terms,
            vec![equals("k", "v")]
        );
        assert_eq!(
            parse_slo_metric_search(Some("@k:a\\*b")).terms,
            vec![equals("k", "a*b")]
        );
    }

    #[test]
    fn what_is_not_an_equal_term_says_so() {
        let operator_of = |search: &str| {
            parse_slo_metric_search(Some(search))
                .terms
                .first()
                .map(|term| term.predicate.operator)
        };
        assert_eq!(operator_of("-@k:v"), Some(SearchValueOperator::NotEquals));
        assert_eq!(operator_of("@k:~v"), Some(SearchValueOperator::Contains));
        assert_eq!(operator_of("@k:v*"), Some(SearchValueOperator::Wildcard));
        assert_eq!(operator_of("@k:[a, b]"), Some(SearchValueOperator::In));
        assert_eq!(
            operator_of("@k:(a OR b*)"),
            Some(SearchValueOperator::Wildcard)
        );
        assert_eq!(
            operator_of("@k:>=5"),
            Some(SearchValueOperator::GreaterThanOrEqual)
        );
        assert_eq!(operator_of("@k:<5"), Some(SearchValueOperator::LessThan));
        assert_eq!(operator_of("@k:*"), Some(SearchValueOperator::Exists));
        assert_eq!(operator_of("@k:[]"), Some(SearchValueOperator::Contains));
    }

    #[test]
    fn a_search_that_cannot_be_read_has_a_problem_and_no_terms() {
        assert_eq!(
            parse_slo_metric_search(None),
            ParsedSloMetricSearch::default()
        );
        assert_eq!(
            parse_slo_metric_search(Some("   ")),
            ParsedSloMetricSearch::default()
        );
        for search in [
            "checkout".to_string(),
            "@k:v free words".to_string(),
            "\"@k:v\"".to_string(),
            format!("@k:{}", "v".repeat(SLO_METRIC_FILTER_MAX_LENGTH)),
            (0..=SLO_METRIC_FILTER_MAX_TERMS)
                .map(|n| format!("@k{n}:v"))
                .collect::<Vec<_>>()
                .join(" "),
        ] {
            assert_eq!(
                parse_slo_metric_search(Some(&search)),
                ParsedSloMetricSearch {
                    terms: Vec::new(),
                    has_problem: true,
                },
                "{search}"
            );
        }
        // "AND", "OR" and "NOT" alone are no terms; "@key" alone is none either.
        assert_eq!(
            parse_slo_metric_search(Some("@a:1 AND @b:2 OR NOT @c")).terms,
            vec![equals("a", "1"), equals("b", "2")]
        );
        // Prose with a colon stays prose; a bare key before a link is still a key.
        assert!(parse_slo_metric_search(Some("12:30")).has_problem);
        assert!(parse_slo_metric_search(Some("https://example.com")).has_problem);
        assert_eq!(
            parse_slo_metric_search(Some("url:https://example.com")).terms,
            vec![equals("url", "https://example.com")]
        );
    }
}

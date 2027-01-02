//! A Sigma rule as a condition of ClickHouse (`SigmaClickhouseCompiler.ts`): what its selections
//! ask of `SecurityEventItemV1`'s columns and attributes, every value of the rule bound as a
//! parameter.

use crate::security_value_match::{
    any_element, canonicalize_cidr_range, ip_in_any_range, searched_column, LIST_ELEMENT,
};
use ou_db_ch::value_match::{canonical_ip_literal, canonical_ip_or_lower_sql};
use ou_db_ch::{
    check_pattern_length, holds_security_scan_word, pattern_for_clickhouse, value_match,
    ChParamType, ParamOptions, Statement,
};
use ou_security::sigma::fields::{resolve_field, SigmaField};
use ou_security::sigma::rule::matching_selections;
use ou_security::sigma::watchlists::{
    missing_message, name_key, read_placeholder, SigmaWatchlist, SigmaWatchlists,
    WATCHLIST_MODIFIER,
};
use ou_security::sigma::{
    SigmaConditionNode, SigmaFieldRequirement, SigmaQuantifier, SigmaRule, SigmaSelection,
    SigmaValue,
};
use regex_automata::meta::Regex as AutomataRegex;

/// What a scrub rule leaves of a value every scrubbed value shares.
const SCRUB_REDACTED: &str = "[REDACTED]";
const SCRUB_MASK: &str = "***";

/// How a value is bound: one that reads like an attack stays out of ClickHouse's plans, so its
/// logs do not read as one.
fn options_of(value: &str) -> ParamOptions {
    if holds_security_scan_word(value) {
        ParamOptions::keep_out_of_plan()
    } else {
        ParamOptions::plain()
    }
}

/// Binds a value.
fn push_text(stmt: &mut Statement, value: &str) {
    stmt.push_text_param(value, options_of(value));
}

fn push_number(stmt: &mut Statement, value: f64) {
    stmt.push_param(ChParamType::Double, SigmaValue::Number(value).to_text());
}

fn sql(text: impl Into<String>) -> Statement {
    Statement::from_sql(text)
}

fn joined(parts: &[Statement], separator: &str) -> Statement {
    let mut stmt = Statement::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            stmt.push_sql(separator);
        }
        stmt.push_sql("(");
        stmt.append(part);
        stmt.push_sql(")");
    }
    stmt
}

/// That each of `parts` holds, in the order ClickHouse is to hold an event to them, whatever the
/// order the rule has them in. Those on its attributes come last, as they take the longest to read,
/// and what searches a text comes after what compares one: for that ClickHouse may ask an index,
/// and how long a search took would tell what it says of the events of others.
fn in_turn(mut parts: Vec<Statement>) -> Statement {
    parts.sort_by_key(|part| {
        let searches = part.sql.contains("LIKE ") || part.sql.contains("match(");
        (part.sql.contains("attributes"), searches)
    });
    joined(&parts, " AND ")
}

/// Unescapes Sigma wildcard escapes (`\*`, `\?`, `\\`) into the literal value compared when a
/// plain field value contains no unescaped wildcards. Before any other character (such as a
/// Windows path separator in `\cmd.exe`), `\` stays literal.
pub fn unescape_sigma_literal(value: &str) -> String {
    let mut literal = String::with_capacity(value.len());
    let mut characters = value.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\\' {
            if let Some(escaped @ ('*' | '?' | '\\')) = characters.peek().copied() {
                characters.next();
                literal.push(escaped);
                continue;
            }
        }
        literal.push(character);
    }
    literal
}

/// A rule's value as `ILIKE` reads it, and whether it holds a wildcard (`sigmaPatternToLike`):
/// `*` is any text, `?` one character, and a backslash escapes `*`, `?`, or `\`; before any
/// other character (such as a Windows path separator in `\cmd.exe`), `\` is literal.
pub fn pattern_to_like(value: &str) -> (String, bool) {
    let mut pattern = String::new();
    let mut has_wildcard = false;
    let push = |pattern: &mut String, character: char| {
        if matches!(character, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(character);
    };
    let mut characters = value.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\\' => match characters.peek().copied() {
                Some(escaped @ ('*' | '?' | '\\')) => {
                    characters.next();
                    push(&mut pattern, escaped);
                }
                _ => push(&mut pattern, '\\'),
            },
            '*' => {
                pattern.push('%');
                has_wildcard = true;
            }
            '?' => {
                pattern.push('_');
                has_wildcard = true;
            }
            character => push(&mut pattern, character),
        }
    }
    (pattern, has_wildcard)
}

/// Whether a column holds what a scrub rule leaves of every value it hides
/// (`buildHoldsSharedScrubPlaceholderSql`).
pub fn holds_shared_scrub_placeholder(column: &str) -> Statement {
    let mut stmt = sql(format!("(position({column}, "));
    stmt.push_text_param(SCRUB_REDACTED, ParamOptions::plain());
    stmt.push_sql(&format!(") > 0 OR position({column}, "));
    stmt.push_text_param(SCRUB_MASK, ParamOptions::plain());
    stmt.push_sql(") > 0)");
    stmt
}

fn is_user_column(column: &str) -> bool {
    matches!(column, "principalUser" | "targetUser")
}

fn attribute(key: &str) -> Statement {
    let mut stmt = sql("attributes[");
    push_text(&mut stmt, key);
    stmt.push_sql("]");
    stmt
}

/// A field as text, to group by (`buildSigmaFieldExpression`).
pub fn field_expression(field: &str) -> Statement {
    match resolve_field(field) {
        SigmaField::Attribute(key) => attribute(&key),
        SigmaField::Number(column) => sql(format!("toString({column})")),
        SigmaField::Array(column) => sql(format!("arrayStringConcat({column}, ',')")),
        SigmaField::Text(column) => sql(column),
    }
}

/// What a rule counts the different values of (`buildSigmaDistinctCountExpression`): a hidden
/// user is no value.
pub fn distinct_count_expression(field: &str) -> Statement {
    match resolve_field(field) {
        SigmaField::Number(column) => sql(format!("toString(nullIf({column}, 0))")),
        SigmaField::Text(column) if is_user_column(column) => {
            let mut stmt = sql("if(");
            stmt.append(&holds_shared_scrub_placeholder(column));
            stmt.push_sql(&format!(", '', {column})"));
            stmt
        }
        _ => field_expression(field),
    }
}

/// Whether an event has a value for a field (`buildSigmaFieldHasValue`).
pub fn field_has_value(field: &str) -> Statement {
    match resolve_field(field) {
        SigmaField::Attribute(key) => {
            let mut stmt = attribute(&key);
            stmt.push_sql(" != ''");
            stmt
        }
        SigmaField::Number(column) => sql(format!("{column} != 0")),
        SigmaField::Array(column) => sql(format!("notEmpty({column})")),
        SigmaField::Text(column) if is_user_column(column) => {
            let mut stmt = sql(format!("({column} != '' AND NOT "));
            stmt.append(&holds_shared_scrub_placeholder(column));
            stmt.push_sql(")");
            stmt
        }
        SigmaField::Text(column) => sql(format!("{column} != ''")),
    }
}

/// Whether `expression` is on a watchlist (`buildWatchlistTextMatch`), as the search on events
/// says it.
pub fn on_watchlist(expression: &Statement, watchlist: &SigmaWatchlist) -> Statement {
    let feed = watchlist.feed.as_ref();
    let watchlist = value_match::Watchlist {
        exact_values: &watchlist.exact_values,
        patterns: &watchlist.patterns,
        ranges: &watchlist.ranges,
        feed: feed.map(|feed| value_match::WatchlistFeed {
            project_id: &feed.project_id,
            feed_id: &feed.feed_id,
            indicator_types: &feed.indicator_types,
        }),
    };
    value_match::on_watchlist(expression, &watchlist)
}

/// The modifiers that ask something else of a text than to be the one that is written.
const NOT_THE_WHOLE_TEXT: [&str; 9] = [
    "contains",
    "startswith",
    "endswith",
    "re",
    "cidr",
    "gt",
    "gte",
    "lt",
    "lte",
];

/// Where a requirement's field is: the column or attribute itself, and the same as text.
struct Compared {
    field: SigmaField,
    raw: Statement,
    text: Statement,
}

impl Compared {
    fn of(field: &str) -> Self {
        let field = resolve_field(field);
        let raw = match &field {
            SigmaField::Attribute(key) => attribute(key),
            SigmaField::Text(column) | SigmaField::Number(column) | SigmaField::Array(column) => {
                sql(*column)
            }
        };
        let text = match &field {
            SigmaField::Number(column) => sql(format!("toString({column})")),
            _ => raw.clone(),
        };
        Self { field, raw, text }
    }

    /// One of the values of a list.
    fn element() -> Self {
        Self {
            field: SigmaField::Text(LIST_ELEMENT),
            raw: sql(LIST_ELEMENT),
            text: sql(LIST_ELEMENT),
        }
    }

    /// The field's text, to search it or hold it to a pattern or a range.
    fn searched(&self) -> Statement {
        match &self.field {
            SigmaField::Text(column) => searched_column(column),
            _ => self.text.clone(),
        }
    }

    /// Whether any value of the list `column` is what a field of one text would have to be.
    fn any_value(
        &self,
        column: &str,
        requirement: &SigmaFieldRequirement,
        value: &SigmaValue,
    ) -> Result<Statement, String> {
        let text = value.to_text();
        let is_whole_text = !NOT_THE_WHOLE_TEXT
            .iter()
            .any(|modifier| requirement.has(modifier))
            && !pattern_to_like(&text).1;
        let literal = unescape_sigma_literal(&text);
        // The list's index finds a text by how it is written: enough where the case counts, or
        // where there is none - except IP addresses, which also match their ::ffff: mapped form.
        if is_whole_text
            && canonical_ip_literal(&literal).is_none()
            && (requirement.has("cased") || !literal.chars().any(char::is_alphabetic))
        {
            let mut stmt = sql(format!("has({column}, "));
            push_text(&mut stmt, &literal);
            stmt.push_sql(")");
            return Ok(stmt);
        }
        let is_met = Self::element().value(requirement, value)?;
        Ok(any_element(&self.raw, |_| is_met))
    }

    /// Whether the event has the attribute.
    fn has_attribute(key: &str) -> Statement {
        let mut stmt = sql("mapContains(attributes, ");
        push_text(&mut stmt, key);
        stmt.push_sql(")");
        stmt
    }

    fn with(start: &Statement, rest: &str) -> Statement {
        let mut stmt = start.clone();
        stmt.push_sql(rest);
        stmt
    }

    fn value(
        &self,
        requirement: &SigmaFieldRequirement,
        value: &SigmaValue,
    ) -> Result<Statement, String> {
        if *value == SigmaValue::Null {
            return Ok(match &self.field {
                SigmaField::Attribute(key) => {
                    let mut stmt = sql("NOT ");
                    stmt.append(&Self::has_attribute(key));
                    stmt
                }
                SigmaField::Number(_) => Self::with(&self.raw, " = 0"),
                SigmaField::Array(column) => sql(format!("empty({column})")),
                SigmaField::Text(_) => Self::with(&self.raw, " = ''"),
            });
        }
        if requirement.has("exists") {
            let wants_it = matches!(value, SigmaValue::Bool(true))
                || *value == SigmaValue::Text("true".to_string());
            return Ok(match &self.field {
                SigmaField::Attribute(key) => {
                    let mut stmt = sql(if wants_it { "" } else { "NOT " });
                    stmt.append(&Self::has_attribute(key));
                    stmt
                }
                SigmaField::Number(_) => {
                    Self::with(&self.raw, if wants_it { " != 0" } else { " = 0" })
                }
                SigmaField::Array(column) => sql(format!(
                    "{}({column})",
                    if wants_it { "notEmpty" } else { "empty" }
                )),
                SigmaField::Text(_) => {
                    Self::with(&self.raw, if wants_it { " != ''" } else { " = ''" })
                }
            });
        }
        if let SigmaField::Array(column) = self.field {
            return self.any_value(column, requirement, value);
        }
        let text = value.to_text();
        if requirement.has("re") {
            let pattern = pattern_for_clickhouse(&text);
            if let Err(err) = AutomataRegex::new(&pattern) {
                return Err(format!(
                    "Sigma compiler: field \"{}\" has an invalid regular expression \"{text}\": {err}",
                    requirement.field
                ));
            }
            let mut stmt = sql("match(");
            stmt.append(&self.searched());
            stmt.push_sql(", ");
            stmt.push_regex_param(&pattern, options_of(&pattern));
            stmt.push_sql(")");
            return Ok(stmt);
        }
        if requirement.has("cidr") {
            let Some(canonical_range) = canonicalize_cidr_range(&text) else {
                return Err(format!(
                    "Sigma compiler: field \"{}\" has an invalid CIDR range \"{text}\".",
                    requirement.field
                ));
            };
            return Ok(ip_in_any_range(&self.searched(), &[canonical_range]));
        }
        let comparison = [("gt", ">"), ("gte", ">="), ("lt", "<"), ("lte", "<=")]
            .into_iter()
            .find(|(modifier, _)| requirement.has(modifier));
        if let Some((_, operator)) = comparison {
            let number = value.to_number();
            if !number.is_finite() {
                return Err(format!(
                    "Sigma compiler: field \"{}\" uses a numeric comparison with non-numeric value \"{text}\".",
                    requirement.field
                ));
            }
            return Ok(match self.field {
                SigmaField::Number(_) => {
                    let mut stmt = self.raw.clone();
                    stmt.push_sql(&format!(" {operator} "));
                    push_number(&mut stmt, number);
                    stmt
                }
                _ => {
                    // Wrap nullable toFloat64OrNull comparison so missing or non-numeric values
                    // evaluate to 0 (false) instead of NULL under `not` and `1 of`.
                    let mut stmt = sql("ifNull(toFloat64OrNull(");
                    stmt.append(&self.searched());
                    stmt.push_sql(&format!(") {operator} "));
                    push_number(&mut stmt, number);
                    stmt.push_sql(", 0)");
                    stmt
                }
            });
        }
        let contains = requirement.has("contains");
        let (starts_with, ends_with) = (requirement.has("startswith"), requirement.has("endswith"));
        let is_partial = contains || starts_with || ends_with;
        if let (SigmaField::Number(_), SigmaValue::Number(number), false) =
            (&self.field, value, is_partial)
        {
            let mut stmt = Self::with(&self.raw, " = ");
            push_number(&mut stmt, *number);
            return Ok(stmt);
        }
        let is_cased = requirement.has("cased");
        let (pattern, has_wildcard) = pattern_to_like(&text);
        if has_wildcard || starts_with || ends_with {
            check_pattern_length([text.as_str()]).map_err(|problem| {
                format!("Sigma compiler: field \"{}\": {problem}", requirement.field)
            })?;
        }
        let pattern = if contains {
            format!("%{pattern}%")
        } else if starts_with {
            format!("{pattern}%")
        } else if ends_with {
            format!("%{pattern}")
        } else if has_wildcard {
            pattern
        } else {
            let literal = unescape_sigma_literal(&text);
            if let Some(canon_ip) = canonical_ip_literal(&literal) {
                let mut stmt = canonical_ip_or_lower_sql(&self.text);
                stmt.push_sql(" = ");
                push_text(&mut stmt, &canon_ip);
                return Ok(stmt);
            }
            if is_cased {
                let mut stmt = Self::with(&self.text, " = ");
                push_text(&mut stmt, &literal);
                return Ok(stmt);
            }
            let mut stmt = sql("lowerUTF8(");
            stmt.append(&self.text);
            stmt.push_sql(") = ");
            push_text(&mut stmt, &literal.to_lowercase());
            return Ok(stmt);
        };
        let mut stmt = self.searched();
        stmt.push_sql(if is_cased { " LIKE " } else { " ILIKE " });
        push_text(&mut stmt, &pattern);
        Ok(stmt)
    }
}

/// A value and, when it contains dashes, the same with slashes: how a Windows command takes its
/// options either way.
fn windash_variants(value: &SigmaValue) -> Vec<SigmaValue> {
    let text = value.to_text();
    if text.contains('-') {
        let slashed = text.replace('-', "/");
        vec![SigmaValue::Text(text), SigmaValue::Text(slashed)]
    } else {
        vec![SigmaValue::Text(text)]
    }
}

struct Compiler<'a> {
    selections: &'a [SigmaSelection],
    watchlists: Option<&'a SigmaWatchlists>,
}

impl Compiler<'_> {
    fn watchlist_value(&self, field: &Compared, value: &SigmaValue) -> Result<Statement, String> {
        let name = read_placeholder(value).map_or_else(|| value.to_text(), str::to_string);
        let watchlist = self
            .watchlists
            .and_then(|watchlists| watchlists.get(&name_key(&name)))
            .ok_or_else(|| missing_message(&[name]))?;
        Ok(match field.field {
            SigmaField::Array(_) => {
                any_element(&field.raw, |element| on_watchlist(element, watchlist))
            }
            _ => on_watchlist(&field.searched(), watchlist),
        })
    }

    fn requirement(&self, requirement: &SigmaFieldRequirement) -> Result<Statement, String> {
        let field = Compared::of(&requirement.field);
        if requirement.has(WATCHLIST_MODIFIER) {
            let parts = requirement
                .values
                .iter()
                .map(|value| self.watchlist_value(&field, value))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(joined(&parts, " OR "));
        }
        let is_windash = requirement.has("windash");
        let mut parts = Vec::with_capacity(requirement.values.len());
        for value in &requirement.values {
            if !is_windash {
                parts.push(field.value(requirement, value)?);
                continue;
            }
            let variants = windash_variants(value);
            let variant_parts = variants
                .iter()
                .map(|variant| field.value(requirement, variant))
                .collect::<Result<Vec<_>, _>>()?;
            if variant_parts.len() == 1 {
                if let Some(only) = variant_parts.into_iter().next() {
                    parts.push(only);
                }
            } else {
                parts.push(joined(&variant_parts, " OR "));
            }
        }
        Ok(if requirement.has("all") {
            in_turn(parts)
        } else {
            joined(&parts, " OR ")
        })
    }

    fn selection(&self, selection: &SigmaSelection) -> Result<Statement, String> {
        if !selection.keywords.is_empty() {
            let parts = selection
                .keywords
                .iter()
                .map(|keyword| {
                    let (pattern, has_wildcard) = pattern_to_like(keyword);
                    if has_wildcard {
                        check_pattern_length([keyword.as_str()])
                            .map_err(|problem| format!("Sigma compiler: keywords: {problem}"))?;
                    }
                    let mut stmt = sql("message ILIKE ");
                    push_text(&mut stmt, &format!("%{pattern}%"));
                    Ok(stmt)
                })
                .collect::<Result<Vec<_>, String>>()?;
            return Ok(joined(&parts, " OR "));
        }
        let parts = selection
            .field_maps
            .iter()
            .map(|requirements| {
                requirements
                    .iter()
                    .map(|requirement| self.requirement(requirement))
                    .collect::<Result<Vec<_>, _>>()
                    .map(in_turn)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(joined(&parts, " OR "))
    }

    fn named(&self, selection: &SigmaSelection) -> Result<Statement, String> {
        Ok(joined(&[self.selection(selection)?], ""))
    }

    fn node(&self, node: &SigmaConditionNode) -> Result<Statement, String> {
        let each_of = |children: &[SigmaConditionNode]| {
            children
                .iter()
                .map(|child| self.node(child))
                .collect::<Result<Vec<_>, _>>()
        };
        match node {
            SigmaConditionNode::Selection(name) => self
                .selections
                .iter()
                .find(|selection| selection.name == *name)
                .ok_or_else(|| format!("Sigma compiler: unknown selection \"{name}\"."))
                .and_then(|selection| self.named(selection)),
            SigmaConditionNode::And(children) => each_of(children).map(in_turn),
            SigmaConditionNode::Or(children) => {
                each_of(children).map(|parts| joined(&parts, " OR "))
            }
            SigmaConditionNode::Not(child) => {
                let mut stmt = sql("NOT (");
                stmt.append(&self.node(child)?);
                stmt.push_sql(")");
                Ok(stmt)
            }
            SigmaConditionNode::Of {
                quantifier,
                pattern,
            } => {
                let parts = matching_selections(pattern, self.selections)
                    .into_iter()
                    .map(|selection| self.named(selection))
                    .collect::<Result<Vec<_>, _>>()?;
                if parts.is_empty() {
                    return Err(format!(
                        "Sigma compiler: pattern \"{pattern}\" matches no selection."
                    ));
                }
                Ok(match quantifier {
                    SigmaQuantifier::Any => joined(&parts, " OR "),
                    SigmaQuantifier::All => in_turn(parts),
                    SigmaQuantifier::Count(count) => {
                        let mut stmt = sql("(");
                        for (index, part) in parts.iter().enumerate() {
                            stmt.push_sql(if index > 0 {
                                " + toUInt8(("
                            } else {
                                "toUInt8(("
                            });
                            stmt.append(part);
                            stmt.push_sql("))");
                        }
                        stmt.push_sql(") >= ");
                        push_number(&mut stmt, *count);
                        stmt
                    }
                })
            }
        }
    }
}

/// The condition a rule is (`SigmaClickhouseCompiler.compile`), its watchlists bound.
///
/// # Errors
///
/// When it compares what cannot be compared, or reads a watchlist that is not bound.
pub fn compile(rule: &SigmaRule) -> Result<Statement, String> {
    Compiler {
        selections: &rule.selections,
        watchlists: rule.watchlists.as_ref(),
    }
    .node(&rule.condition)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_ch::MAX_PATTERN_CHARACTERS;
    use ou_security::sigma::parse_rule;
    use ou_security::sigma::watchlists::split_values;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A condition with its parameters written into it.
    fn written(stmt: &Statement) -> String {
        let mut text = stmt.sql.clone();
        for (name, value) in stmt.params.iter().rev() {
            for ty in ["String", "Double", "DateTime64(9)", "Array(String)"] {
                text = text.replace(&format!("{{{name}:{ty}}}"), &format!("'{value}'"));
            }
        }
        text
    }

    fn compiled(detection: &str) -> String {
        parse_rule(&format!("title: T\ndetection:\n{detection}"))
            .and_then(|rule| compile(&rule))
            .map_or_else(|error| error, |condition| written(&condition))
    }

    #[test]
    fn the_deepest_condition_that_is_read_is_compiled_on_a_servers_stack() -> std::io::Result<()> {
        let detection = format!(
            "  s: {{user: alice}}\n  condition: {}s{}",
            "not (".repeat(100),
            ")".repeat(100)
        );
        let written = ou_testkit::on_a_server_thread(move || compiled(&detection))?;
        assert_eq!(written.matches("NOT (").count(), 100, "{written}");
        Ok(())
    }

    fn field(line: &str) -> String {
        compiled(&format!("  s:\n    {line}\n  condition: s"))
            .trim_start_matches('(')
            .trim_end_matches(')')
            .to_string()
    }

    #[test]
    fn each_modifier_is_the_comparison_node_made() -> TestResult {
        for (line, condition) in [
            ("User: Ana", "lowerUTF8(principalUser) = 'ana'"),
            ("User|cased: Ana", "principalUser = 'Ana'"),
            ("User: a*_?", "principalUser ILIKE 'a%\\__'"),
            ("User|cased: A*", "principalUser LIKE 'A%'"),
            (
                "Image|endswith: '\\cmd.exe'",
                "processPath ILIKE '%\\\\cmd.exe'",
            ),
            ("message|contains: 50%", "message ILIKE '%50\\%%'"),
            ("host|startswith: web", "principalHost ILIKE 'web%'"),
            ("targetPort: 22", "targetPort = '22'"),
            ("targetPort: '22'", "lowerUTF8(toString(targetPort)) = '22'"),
            ("targetPort|gte: 1024", "targetPort >= '1024'"),
            (
                "EventID|lt: 10",
                "ifNull(toFloat64OrNull(attributes['EventID']) < '10', 0",
            ),
            (
                "observables: 10.0.0.1",
                "arrayExists(__element -> multiIf(isIPv6String(__element) AND IPv6CIDRToRange(toIPv6OrDefault(__element), 96).1 = toIPv6('::ffff:0.0.0.0'), substring(IPv6NumToString(toIPv6OrDefault(__element)), 8), isIPv6String(__element), IPv6NumToString(toIPv6OrDefault(__element)), lowerUTF8(__element)) = '10.0.0.1', observables",
            ),
            ("observables|cased: Ana", "has(observables, 'Ana'"),
            (
                "observables: Files.Example.com",
                "arrayExists(__element -> lowerUTF8(__element) = 'files.example.com', observables",
            ),
            (
                "observables: 10.0.*",
                "arrayExists(__element -> __element ILIKE '10.0.%', observables",
            ),
            (
                "observables|cased: Svc-*",
                "arrayExists(__element -> __element LIKE 'Svc-%', observables",
            ),
            (
                "observables|contains: evil",
                "arrayExists(__element -> __element ILIKE '%evil%', observables",
            ),
            (
                "mitreTechniques|startswith: T1110",
                "arrayExists(__element -> __element ILIKE 'T1110%', mitreTechniques",
            ),
            (
                "observables|endswith|cased: .Example.com",
                "arrayExists(__element -> __element LIKE '%.Example.com', observables",
            ),
            (
                "observables|re: '^svc-'",
                "arrayExists(__element -> match(__element, if(match('', '^svc-'), '^svc-', '^svc-')), observables",
            ),
            (
                "observables|gt: 5",
                "arrayExists(__element -> ifNull(toFloat64OrNull(__element) > '5', 0), observables",
            ),
            (
                // The range in hexadecimal, which keeps it out of the query's plan.
                "observables|cidr: 10.20.0.0/16",
                "arrayExists(__element -> ((isIPv4String(__element) OR isIPv6String(__element)) AND ((isIPAddressInRange(multiIf(isIPv6String(__element) AND IPv6CIDRToRange(toIPv6OrDefault(__element), 96).1 = toIPv6('::ffff:0.0.0.0'), substring(IPv6NumToString(toIPv6OrDefault(__element)), 8), (isIPv4String(__element) OR isIPv6String(__element)), __element, '::'), unhex(identity('31302e32302e302e302f3136')))))), observables",
            ),
            (
                "message|re: '^a.*b$'",
                "match(message, if(match('', '^a.*b$'), '^a.*b$', '^a.*b$'",
            ),
            (
                "message|re: '^caf\u{e9}?$'",
                "match(message, if(match('', '[^\\s\\S]|^caf\u{e9}?$'), '[^\\s\\S]|^caf\u{e9}?$', '[^\\s\\S]|^caf\u{e9}?$'",
            ),
            // Few vendors there are, and ClickHouse is not to search its list of them.
            (
                "vendorName|startswith: Forti",
                "if(ignore(projectId), '', CAST({p0:Identifier}, 'String')) ILIKE 'Forti%'",
            ),
            (
                "vendorName|re: '^Forti'",
                "match(if(ignore(projectId), '', CAST({p0:Identifier}, 'String')), if(match('', '^Forti'), '^Forti', '^Forti'",
            ),
            ("vendorName: Fortinet", "lowerUTF8(vendorName) = 'fortinet'"),
            ("User: null", "principalUser = ''"),
            ("targetPort: null", "targetPort = 0"),
            ("observables: null", "empty(observables"),
            ("EventID: null", "NOT mapContains(attributes, 'EventID'"),
            ("EventID|exists: true", "mapContains(attributes, 'EventID'"),
            ("User|exists: false", "principalUser = ''"),
            ("targetPort|exists: true", "targetPort != 0"),
            ("targetPort|exists: false", "targetPort = 0"),
            ("observables|exists: true", "notEmpty(observables"),
            ("observables|exists: false", "empty(observables"),
        ] {
            assert_eq!(field(line), condition, "{line}");
        }
        // Nor for a range of addresses or of numbers.
        for line in ["vendorName|cidr: 10.20.0.0/16", "vendorName|gt: 5"] {
            let asked = field(line);
            assert!(
                asked.contains("if(ignore(projectId), '', CAST({p")
                    && !asked.contains("vendorName"),
                "{asked}"
            );
        }
        let several = compiled("  s:\n    message|contains|all: [a, b]\n  condition: s");
        assert_eq!(
            several,
            "((((message ILIKE '%a%') AND (message ILIKE '%b%'))))"
        );
        let either = compiled("  s:\n    cmdline|windash|contains: ' -enc'\n  condition: s");
        assert!(
            either.contains("'% -enc%'") && either.contains("'% /enc%'"),
            "{either}"
        );
        let windash_all = compiled(
            "  s:\n    cmdline|windash|contains|all:\n      - '-enc'\n      - '-nop'\n  condition: s",
        );
        assert_eq!(
            windash_all,
            "(((((processCommandLine ILIKE '%-enc%') OR (processCommandLine ILIKE '%/enc%')) AND ((processCommandLine ILIKE '%-nop%') OR (processCommandLine ILIKE '%/nop%')))))"
        );
        assert_eq!(
            pattern_to_like(r"a\*b\?c\\d"),
            (r"a*b?c\\d".to_string(), false)
        );
        assert_eq!(
            pattern_to_like(r"\Windows\System32\cmd.exe"),
            (r"\\Windows\\System32\\cmd.exe".to_string(), false)
        );
        let wrong = parse_rule("detection:\n  s:\n    user|gt: ten\n  condition: s")?;
        assert!(compile(&wrong)
            .err()
            .unwrap_or_default()
            .contains("non-numeric value \"ten\""));
        Ok(())
    }

    #[test]
    fn selections_go_together_as_the_condition_says() {
        let rule = "  a: [x]\n  b1: {user: y}\n  b2: {user: z}\n  condition: ";
        assert_eq!(
            compiled(&format!("{rule}a and not b1")),
            "(NOT (((((lowerUTF8(principalUser) = 'y')))))) AND (((message ILIKE '%x%')))"
        );
        assert!(compiled(&format!("{rule}a or all of b*")).contains(") AND ("));
        let two = compiled(&format!("{rule}2 of them"));
        assert!(
            two.starts_with("(toUInt8((") && two.ends_with(" >= '2'"),
            "{two}"
        );
    }

    #[test]
    fn a_watchlist_is_matched_by_its_values_and_one_not_bound_is_refused() -> TestResult {
        let yaml = "detection:\n  s:\n    principalIp|expand: '%offices%'\n  condition: s";
        let mut rule = parse_rule(yaml)?;
        assert!(compile(&rule)
            .err()
            .unwrap_or_default()
            .starts_with("There is no watchlist named offices"));
        let list = split_values(["10.0.0.1", "10.1.*", "192.0.2.0/24"], "IP Address");
        rule.watchlists = Some([("offices".to_string(), list)].into());
        let condition = compile(&rule)?.sql;
        for part in [
            "IPv6CIDRToRange(toIPv6OrDefault(principalIp), 96).1 = toIPv6('::ffff:0.0.0.0')",
            " IN (SELECT arrayJoin(",
            " LIKE ",
            "isIPAddressInRange(multiIf(isIPv6String(principalIp)",
        ] {
            assert!(condition.contains(part), "{condition}");
        }
        rule.watchlists = Some([("offices".to_string(), SigmaWatchlist::default())].into());
        assert_eq!(compile(&rule)?.sql, "((((0))))");
        Ok(())
    }

    #[test]
    fn invalid_cidr_and_regex_are_rejected_and_escaped_wildcards_unescape() -> TestResult {
        for (line, needle) in [
            ("principalIp|cidr: '10.0.0.1'", "principalIp"),
            ("principalIp|cidr: '10.0.0.1/33'", "10.0.0.1/33"),
            ("principalIp|cidr: 'not-a-cidr/24'", "not-a-cidr/24"),
            ("message|re: '(unclosed'", "(unclosed"),
            ("principalUser|re: '^(?!admin).*$'", "^(?!admin).*$"),
        ] {
            let rule = parse_rule(&format!("detection:\n  s:\n    {line}\n  condition: s"))?;
            let err = compile(&rule).err().ok_or("expected compile error")?;
            assert!(err.contains(needle), "line={line} err={err}");
        }

        // Plain values with escaped `*`, `?`, or `\` unescape in both cased and uncased forms.
        assert_eq!(
            field("principalUser: 'adm\\*in'"),
            "lowerUTF8(principalUser) = 'adm*in'"
        );
        assert_eq!(
            field("principalUser|cased: 'Adm\\*In\\?\\\\x'"),
            "principalUser = 'Adm*In?\\x'"
        );
        assert_eq!(
            field("observables|cased: 'a\\*b'"),
            "has(observables, 'a*b'"
        );
        // Backslash before a non-wildcard character stays literal.
        assert_eq!(
            field("processPath: '\\Windows\\cmd.exe'"),
            "lowerUTF8(processPath) = '\\windows\\cmd.exe'"
        );
        // IPv4-mapped IPv6 literal compares canonically to IPv4.
        assert!(field("principalIp: '::ffff:45.62.9.9'").ends_with("= '45.62.9.9'"));
        assert!(field("principalIp: '45.62.9.9'").ends_with("= '45.62.9.9'"));
        Ok(())
    }

    #[test]
    fn a_value_with_more_patterns_than_clickhouse_is_sure_to_read_is_refused() {
        let long = "a".repeat(MAX_PATTERN_CHARACTERS);
        for (line, named) in [
            (format!("User: '{long}*'"), "field \"User\""),
            (
                format!("message|startswith: '{long}a'"),
                "field \"message\"",
            ),
            (
                format!("message|endswith: ['b', '{long}a']"),
                "field \"message\"",
            ),
            (format!("message|contains: 'a?{long}'"), "field \"message\""),
        ] {
            let said = compiled(&format!("  s:\n    {line}\n  condition: s"));
            let refused = format!(
                "Sigma compiler: {named}: The patterns of one filter cannot have more than 20,000 \
                 characters together. Use fewer or shorter ones."
            );
            assert_eq!(said, refused);
        }
        let of_keyword = |keyword: &str| compiled(&format!("  s: ['{keyword}']\n  condition: s"));
        assert!(
            of_keyword(&format!("*{long}")).starts_with("Sigma compiler: keywords: The patterns")
        );
        // A whole text is compared, and one that may stand anywhere is searched, at any length.
        for taken in [
            field(&format!("User: '{long}a'")),
            field(&format!("message|contains: '{long}a'")),
            field(&format!("message|startswith: '{long}'")),
            of_keyword(&format!("{long}a")),
        ] {
            assert!(!taken.contains("Sigma compiler"), "{}", &taken[..200]);
        }
    }

    #[test]
    fn a_hidden_user_is_no_value_to_count() {
        assert_eq!(
            written(&distinct_count_expression("user")),
            "if((position(principalUser, '[REDACTED]') > 0 OR position(principalUser, '***') > 0), '', principalUser)"
        );
        assert_eq!(
            written(&field_expression("targetPort")),
            "toString(targetPort)"
        );
        assert_eq!(
            written(&field_has_value("EventID")),
            "attributes['EventID'] != ''"
        );
        assert_eq!(
            written(&field_has_value("observables")),
            "notEmpty(observables)"
        );
    }
}

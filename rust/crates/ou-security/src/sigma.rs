//! Sigma YAML rule parser, parameterized ClickHouse SQL compiler, and
//! in-memory real-time matcher over `SecurityEventItemV1` (`#14474` Finding 1).
//!
//! Matches legacy `SigmaRuleParser.ts` + `SigmaClickhouseCompiler.ts`:
//! - Resolves common Sigma field aliases (`user`, `src_ip`, `dst_ip`,
//!   `CommandLine`, `Image`, `ParentImage`, `ParentCommandLine`, `status`,
//!   `severity`, etc.) onto `SecurityEventItemV1` columns, falling back to
//!   `attributes['<field>']` with parameterized keys.
//! - Supports Sigma modifiers: `contains`, `startswith`, `endswith`, `all`,
//!   `cased`, `cidr`, `re`, `gt`, `gte`, `lt`, `lte`, `exists`.
//! - Expands `{{watchlist:<slug>}}` placeholders using exact values, wildcards,
//!   and IPv4/IPv6 CIDR blocks.
//! - Parses boolean `condition` expressions (`and`, `or`, `not`, parentheses,
//!   `1 of <pattern>`, `all of <pattern>`, `1 of them`, `all of them`, and
//!   optional `| count(...) by ... > N` aggregation clauses).
//! - Emits **100% parameterized** ClickHouse predicates — zero rule values are
//!   ever concatenated into SQL.

use crate::event_normalizer::NormalizedSecurityEvent;
use crate::watchlist::{ip_in_cidr, matches_watchlist_pattern, parse_cidr};
use std::collections::BTreeMap;
use std::net::IpAddr;

/// Typed ClickHouse parameter produced by [`compile_sigma_to_clickhouse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledChParam {
    /// ClickHouse parameter type (`"String"`, `"Int64"`, `"Float64"`, `"Array(String)"`).
    pub ch_type: &'static str,
    /// Parameter value encoded for `ou_db_ch::Statement::push_param`.
    pub value: String,
}

/// Piece of a compiled ClickHouse SQL expression: either static SQL syntax or a
/// bound parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqlPart {
    /// Static SQL text (column name, operator, parentheses).
    Raw(String),
    /// Parameterized value.
    Param(CompiledChParam),
}

/// Compiled ClickHouse predicate and optional aggregation metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledSigmaQuery {
    /// Parameterized WHERE clause fragments (does NOT include leading `WHERE`).
    pub where_parts: Vec<SqlPart>,
    /// Optional aggregation parsed from `| count(...) by ... >= N` or rule metadata.
    pub aggregation: Option<SigmaAggregation>,
}

/// Optional aggregation clause in a Sigma condition (`selection | count(x) by y > 5`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigmaAggregation {
    /// Optional distinct count column (None means `count()`).
    pub distinct_field: Option<String>,
    /// Optional `GROUP BY` column.
    pub group_by_field: Option<String>,
    /// Comparison operator (`">"`, `">="`, `"<"`, `"<="`, `"=="`).
    pub op: String,
    /// Threshold count.
    pub threshold: i64,
}

/// Resolved watchlist values supplied to the Sigma compiler/evaluator.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SigmaWatchlistValues {
    /// Lowercased exact match values.
    pub exact_values: Vec<String>,
    /// Lowercased wildcard patterns containing `*`.
    pub patterns: Vec<String>,
    /// CIDR range strings (`198.51.100.0/24`, `2001:db8::/32`).
    pub ranges: Vec<String>,
}

/// Parsed Sigma rule ready for ClickHouse compilation or real-time evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSigmaRule {
    /// Rule title (optional).
    pub title: Option<String>,
    /// Named selection blocks from `detection:`.
    pub selections: BTreeMap<String, SigmaSelection>,
    /// Parsed condition AST.
    pub condition: SigmaCondition,
    /// Optional pipe aggregation (`| count(...) by ... >= N`).
    pub aggregation: Option<SigmaAggregation>,
}

/// A named selection inside `detection:` (list of OR'd branches, each branch
/// being AND'd field requirements, or a simple keyword list).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigmaSelection {
    /// One or more AND-maps that are OR'd together.
    Branches(Vec<Vec<SigmaFieldReq>>),
    /// Keyword match list (OR'd substring search across message/process/raw).
    Keywords(Vec<String>),
}

/// One field requirement inside a Sigma selection branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigmaFieldReq {
    /// Raw field name before alias resolution.
    pub field: String,
    /// Lowercased Sigma modifiers (`contains`, `startswith`, `endswith`, `all`, `cased`, `cidr`, `re`, `gt`, `gte`, `lt`, `lte`, `exists`).
    pub modifiers: Vec<String>,
    /// Candidate values (OR'd unless `all` modifier is present).
    pub values: Vec<SigmaValue>,
}

/// Single typed value in a Sigma selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigmaValue {
    /// String literal (may contain Sigma `*`/`?` wildcards or `{{watchlist:slug}}`).
    Str(String),
    /// Integer literal.
    Int(i64),
    /// Boolean literal.
    Bool(bool),
    /// Null literal.
    Null,
}

/// Boolean condition AST for Sigma `detection.condition`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigmaCondition {
    /// Reference to a single selection block name.
    Selection(String),
    /// Logical negation.
    Not(Box<SigmaCondition>),
    /// Logical conjunction.
    And(Vec<SigmaCondition>),
    /// Logical disjunction.
    Or(Vec<SigmaCondition>),
}

/// Compilation or parse error returned when a Sigma rule is invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigmaError(pub String);

impl std::fmt::Display for SigmaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SigmaError {}

/// Resolved `SecurityEventItemV1` column target for a Sigma field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedColumn {
    /// Standard string column on `SecurityEventItemV1`.
    Text(&'static str),
    /// Standard integer column on `SecurityEventItemV1`.
    Number(&'static str),
    /// Standard `Array(String)` column on `SecurityEventItemV1`.
    Array(&'static str),
    /// Fallback `attributes[<key>]` map entry.
    Attribute(String),
}

/// Maps a Sigma field name (or alias) to its `SecurityEventItemV1` column or
/// `attributes[...]` key (`SigmaClickhouseCompiler.ts`).
pub fn resolve_sigma_field(raw_field: &str) -> ResolvedColumn {
    let trimmed = raw_field.trim();
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "eventuid" | "event_uid" => ResolvedColumn::Text("eventUid"),
        "categoryname" | "category_name" | "category" => ResolvedColumn::Text("categoryName"),
        "classname" | "class_name" | "event_type" => ResolvedColumn::Text("className"),
        "activityname" | "activity_name" | "activity" | "action" => {
            ResolvedColumn::Text("activityName")
        }
        "severityname" | "severity_name" | "severity" | "level" => {
            ResolvedColumn::Text("severityName")
        }
        "statusname" | "status_name" | "status" | "outcome" => ResolvedColumn::Text("statusName"),
        "message" | "msg" | "description" => ResolvedColumn::Text("message"),
        "vendorname" | "vendor_name" | "vendor" => ResolvedColumn::Text("vendorName"),
        "productname" | "product_name" | "product" => ResolvedColumn::Text("productName"),
        "ruleid" | "rule_id" => ResolvedColumn::Text("ruleId"),
        "rulename" | "rule_name" => ResolvedColumn::Text("ruleName"),
        "principaluser" | "principal_user" | "user" | "username" | "user.name" | "actor" => {
            ResolvedColumn::Text("principalUser")
        }
        "targetuser" | "target_user" => ResolvedColumn::Text("targetUser"),
        "principalhost" | "principal_host" | "host" | "hostname" | "computer" | "computername"
        | "host.name" => ResolvedColumn::Text("principalHost"),
        "targethost" | "target_host" => ResolvedColumn::Text("targetHost"),
        "principalip" | "principal_ip" | "src_ip" | "source_ip" | "sourceip" | "sourceaddress"
        | "source.ip" | "client_ip" => ResolvedColumn::Text("principalIp"),
        "targetip" | "target_ip" | "dst_ip" | "destination_ip" | "destinationip"
        | "destinationaddress" | "destination.ip" => ResolvedColumn::Text("targetIp"),
        "principalprocess" | "principal_process" => ResolvedColumn::Text("principalProcess"),
        "processname" | "process_name" | "process.name" => ResolvedColumn::Text("processName"),
        "processpath" | "process_path" | "image" | "process.executable" => {
            ResolvedColumn::Text("processPath")
        }
        "processcommandline"
        | "process_command_line"
        | "commandline"
        | "command_line"
        | "cmdline"
        | "process.command_line" => ResolvedColumn::Text("processCommandLine"),
        "parentprocessname" | "parent_process_name" | "process.parent.name" => {
            ResolvedColumn::Text("parentProcessName")
        }
        "parentprocesspath"
        | "parent_process_path"
        | "parentimage"
        | "process.parent.executable" => ResolvedColumn::Text("parentProcessPath"),
        "parentprocesscommandline"
        | "parent_process_command_line"
        | "parentcommandline"
        | "parent_command_line"
        | "process.parent.command_line" => ResolvedColumn::Text("parentProcessCommandLine"),
        "targetresource" | "target_resource" | "resource" | "url" | "uri" => {
            ResolvedColumn::Text("targetResource")
        }
        "traceid" | "trace_id" => ResolvedColumn::Text("traceId"),
        "spanid" | "span_id" => ResolvedColumn::Text("spanId"),
        "sessionid" | "session_id" => ResolvedColumn::Text("sessionId"),
        "requestoutcome" | "request_outcome" => ResolvedColumn::Text("requestOutcome"),
        "categoryuid" | "category_uid" => ResolvedColumn::Number("categoryUid"),
        "classuid" | "class_uid" => ResolvedColumn::Number("classUid"),
        "severityid" | "severity_id" => ResolvedColumn::Number("severityId"),
        "targetport" | "target_port" | "dst_port" | "destination_port" | "destinationport" => {
            ResolvedColumn::Number("targetPort")
        }
        "mitretactics" | "mitre_tactics" => ResolvedColumn::Array("mitreTactics"),
        "mitretechniques" | "mitre_techniques" => ResolvedColumn::Array("mitreTechniques"),
        "observables" => ResolvedColumn::Array("observables"),
        _ => ResolvedColumn::Attribute(trimmed.to_string()),
    }
}

/// Extracts `slug` from a `{{watchlist:slug}}` placeholder if present.
pub fn parse_watchlist_placeholder(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let inner = trimmed.strip_prefix("{{")?.strip_suffix("}}")?.trim();
    let slug = inner.strip_prefix("watchlist:")?.trim();
    if slug.is_empty() {
        None
    } else {
        Some(slug)
    }
}

/// Parses a Sigma YAML rule document into a [`ParsedSigmaRule`].
pub fn parse_sigma_yaml(yaml: &str) -> Result<ParsedSigmaRule, SigmaError> {
    let trimmed = yaml.trim();
    if trimmed.is_empty() {
        return Err(SigmaError("Sigma YAML rule is empty.".to_string()));
    }
    let lines: Vec<(usize, String)> = trimmed
        .lines()
        .filter_map(|raw| {
            let no_cr = raw.trim_end_matches('\r');
            let stripped = strip_yaml_comment(no_cr);
            if stripped.trim().is_empty() || stripped.trim() == "---" {
                return None;
            }
            let indent = stripped.bytes().take_while(|b| *b == b' ').count();
            Some((indent, stripped[indent..].trim_end().to_string()))
        })
        .collect();

    let mut title: Option<String> = None;
    let mut detection_start: Option<(usize, usize)> = None;
    for (idx, (indent, text)) in lines.iter().enumerate() {
        if *indent == 0 {
            if let Some(rest) = text.strip_prefix("title:") {
                title = Some(unquote_yaml_scalar(rest.trim()));
            } else if text == "detection:" || text.starts_with("detection:") {
                detection_start = Some((idx + 1, *indent));
            }
        }
    }

    let Some((det_idx, det_indent)) = detection_start else {
        return Err(SigmaError(
            "Sigma rule is missing a top-level `detection:` section.".to_string(),
        ));
    };

    // Collect lines belonging to `detection:`
    let mut det_end = det_idx;
    while det_end < lines.len() && lines[det_end].0 > det_indent {
        det_end += 1;
    }
    let det_slice = &lines[det_idx..det_end];
    if det_slice.is_empty() {
        return Err(SigmaError(
            "Sigma `detection:` section is empty.".to_string(),
        ));
    }
    let child_indent = det_slice[0].0;

    let mut selections: BTreeMap<String, SigmaSelection> = BTreeMap::new();
    let mut condition_raw: Option<String> = None;
    let mut i = 0usize;
    while i < det_slice.len() {
        let (ind, ref line) = det_slice[i];
        if ind != child_indent {
            i += 1;
            continue;
        }
        let Some((key_raw, rest_raw)) = split_yaml_key_val(line) else {
            return Err(SigmaError(format!(
                "Invalid detection entry in Sigma YAML: `{line}`"
            )));
        };
        let key = key_raw.trim().to_string();
        let rest = rest_raw.trim();
        let mut block_end = i + 1;
        while block_end < det_slice.len() && det_slice[block_end].0 > child_indent {
            block_end += 1;
        }
        let sub = &det_slice[i + 1..block_end];

        if key == "condition" {
            let cond = if !rest.is_empty() && rest != "|" && rest != ">" {
                unquote_yaml_scalar(rest)
            } else {
                sub.iter()
                    .map(|(_, s)| s.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            condition_raw = Some(cond);
        } else if key == "timeframe" {
            // Optional timeframe metadata; parsed externally if needed.
        } else {
            let selection = parse_selection_block(rest, sub)?;
            selections.insert(key, selection);
        }
        i = block_end;
    }

    if selections.is_empty() {
        return Err(SigmaError(
            "Sigma `detection:` defines no selection blocks.".to_string(),
        ));
    }
    let cond_str = condition_raw.ok_or_else(|| {
        SigmaError("Sigma `detection:` is missing a `condition:` expression.".to_string())
    })?;

    let (bool_expr, aggregation) = split_condition_aggregation(&cond_str)?;
    let selection_names: Vec<String> = selections.keys().cloned().collect();
    let condition = parse_condition_expr(bool_expr.trim(), &selection_names)?;

    Ok(ParsedSigmaRule {
        title,
        selections,
        condition,
        aggregation,
    })
}

fn parse_selection_block(
    inline_rest: &str,
    sub: &[(usize, String)],
) -> Result<SigmaSelection, SigmaError> {
    if !inline_rest.is_empty() {
        if inline_rest.starts_with('[') && inline_rest.ends_with(']') {
            let vals = parse_inline_list(inline_rest)
                .into_iter()
                .filter_map(|v| match v {
                    SigmaValue::Str(s) => Some(s),
                    SigmaValue::Int(n) => Some(n.to_string()),
                    SigmaValue::Bool(b) => Some(b.to_string()),
                    SigmaValue::Null => None,
                })
                .collect();
            return Ok(SigmaSelection::Keywords(vals));
        }
        if inline_rest.starts_with('{') && inline_rest.ends_with('}') {
            let inner = &inline_rest[1..inline_rest.len() - 1];
            let mut reqs = Vec::new();
            for pair in split_top_level_commas(inner) {
                if let Some((k, v)) = split_yaml_key_val(&pair) {
                    reqs.push(make_field_req(k.trim(), vec![parse_scalar(v.trim())]));
                }
            }
            return Ok(SigmaSelection::Branches(vec![reqs]));
        }
        return Ok(SigmaSelection::Keywords(vec![unquote_yaml_scalar(
            inline_rest,
        )]));
    }

    if sub.is_empty() {
        return Err(SigmaError(
            "Empty selection block in Sigma YAML.".to_string(),
        ));
    }

    let base_indent = sub[0].0;
    if sub[0].1.starts_with("- ") || sub[0].1 == "-" {
        // List of keyword strings OR list of maps (OR'd branches)
        let mut is_map_list = false;
        for (ind, text) in sub {
            if *ind == base_indent {
                let after = text.strip_prefix('-').unwrap_or("").trim();
                if split_yaml_key_val(after).is_some() {
                    is_map_list = true;
                    break;
                }
            }
        }
        if !is_map_list {
            let mut keywords = Vec::new();
            for (ind, text) in sub {
                if *ind == base_indent {
                    if let Some(after) = text.strip_prefix('-') {
                        keywords.push(unquote_yaml_scalar(after.trim()));
                    }
                }
            }
            return Ok(SigmaSelection::Keywords(keywords));
        }

        // List of maps -> OR'd branches
        let mut branches = Vec::new();
        let mut idx = 0usize;
        while idx < sub.len() {
            let (ind, ref text) = sub[idx];
            if ind != base_indent || !text.starts_with('-') {
                idx += 1;
                continue;
            }
            let first_after = text.strip_prefix('-').unwrap_or("").trim();
            let mut branch_lines: Vec<(usize, String)> = Vec::new();
            if !first_after.is_empty() {
                branch_lines.push((base_indent + 2, first_after.to_string()));
            }
            let mut end = idx + 1;
            while end < sub.len() && sub[end].0 > base_indent {
                branch_lines.push(sub[end].clone());
                end += 1;
            }
            branches.push(parse_field_map(&branch_lines)?);
            idx = end;
        }
        return Ok(SigmaSelection::Branches(branches));
    }

    // Standard key-value field map
    let reqs = parse_field_map(sub)?;
    Ok(SigmaSelection::Branches(vec![reqs]))
}

fn parse_field_map(lines: &[(usize, String)]) -> Result<Vec<SigmaFieldReq>, SigmaError> {
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    let map_indent = lines[0].0;
    let mut reqs = Vec::new();
    let mut i = 0usize;
    while i < lines.len() {
        let (ind, ref text) = lines[i];
        if ind != map_indent {
            i += 1;
            continue;
        }
        let Some((key_raw, rest_raw)) = split_yaml_key_val(text) else {
            return Err(SigmaError(format!(
                "Invalid field requirement in Sigma selection: `{text}`"
            )));
        };
        let rest = rest_raw.trim();
        let mut end = i + 1;
        while end < lines.len() && lines[end].0 > map_indent {
            end += 1;
        }
        let values = if !rest.is_empty() {
            if rest.starts_with('[') && rest.ends_with(']') {
                parse_inline_list(rest)
            } else {
                vec![parse_scalar(rest)]
            }
        } else {
            let mut vals = Vec::new();
            for (_, item) in &lines[i + 1..end] {
                if let Some(after) = item.strip_prefix('-') {
                    vals.push(parse_scalar(after.trim()));
                }
            }
            vals
        };
        reqs.push(make_field_req(key_raw.trim(), values));
        i = end;
    }
    Ok(reqs)
}

fn make_field_req(raw_key: &str, values: Vec<SigmaValue>) -> SigmaFieldReq {
    let mut parts = raw_key.split('|');
    let field = parts.next().unwrap_or(raw_key).trim().to_string();
    let modifiers = parts
        .map(|m| m.trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty())
        .collect();
    SigmaFieldReq {
        field,
        modifiers,
        values,
    }
}

fn split_condition_aggregation(
    cond: &str,
) -> Result<(String, Option<SigmaAggregation>), SigmaError> {
    let Some((left, right)) = cond.split_once('|') else {
        return Ok((cond.to_string(), None));
    };
    let agg_raw = right.trim();
    // Parse e.g. `count() by principalUser >= 5` or `count(targetIp) > 10`
    let lower = agg_raw.to_ascii_lowercase();
    let Some(after_count) = lower.strip_prefix("count") else {
        return Err(SigmaError(format!(
            "Unsupported Sigma aggregation `{agg_raw}` (expected count(...) [by field] <op> <threshold>)."
        )));
    };
    let orig_after_count = &agg_raw[agg_raw.len() - after_count.len()..];
    let Some(open_idx) = orig_after_count.find('(') else {
        return Err(SigmaError(format!(
            "Malformed Sigma count aggregation: `{agg_raw}`"
        )));
    };
    let Some(close_idx) = orig_after_count[open_idx..].find(')') else {
        return Err(SigmaError(format!(
            "Malformed Sigma count aggregation: `{agg_raw}`"
        )));
    };
    let distinct_inner = orig_after_count[open_idx + 1..open_idx + close_idx].trim();
    let distinct_field = if distinct_inner.is_empty() || distinct_inner == "*" {
        None
    } else {
        Some(distinct_inner.to_string())
    };
    let remainder = orig_after_count[open_idx + close_idx + 1..].trim();
    let (group_by_field, cmp_part) = if let Some(after_by) = remainder
        .strip_prefix("by ")
        .or_else(|| remainder.strip_prefix("BY "))
    {
        let mut tokens = after_by.split_whitespace();
        let gb = tokens.next().map(ToString::to_string);
        let rest_tokens: Vec<&str> = tokens.collect();
        (gb, rest_tokens.join(" "))
    } else {
        (None, remainder.to_string())
    };

    let (op, num_str) = if let Some(r) = cmp_part.strip_prefix(">=") {
        (">=", r)
    } else if let Some(r) = cmp_part.strip_prefix("<=") {
        ("<=", r)
    } else if let Some(r) = cmp_part.strip_prefix("==") {
        ("==", r)
    } else if let Some(r) = cmp_part.strip_prefix('>') {
        (">", r)
    } else if let Some(r) = cmp_part.strip_prefix('<') {
        ("<", r)
    } else if let Some(r) = cmp_part.strip_prefix('=') {
        ("==", r)
    } else {
        return Err(SigmaError(format!(
            "Missing comparison operator in Sigma aggregation `{agg_raw}`"
        )));
    };
    let threshold: i64 = num_str.trim().parse().map_err(|_| {
        SigmaError(format!(
            "Invalid threshold `{}` in Sigma aggregation `{agg_raw}`",
            num_str.trim()
        ))
    })?;
    Ok((
        left.to_string(),
        Some(SigmaAggregation {
            distinct_field,
            group_by_field,
            op: op.to_string(),
            threshold,
        }),
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CondTok {
    LParen,
    RParen,
    And,
    Or,
    Not,
    OneOf(String),
    AllOf(String),
    Ident(String),
}

fn tokenize_condition(expr: &str) -> Result<Vec<CondTok>, SigmaError> {
    let mut raw_tokens = Vec::new();
    let mut cur = String::new();
    for ch in expr.chars() {
        match ch {
            '(' | ')' => {
                if !cur.is_empty() {
                    raw_tokens.push(std::mem::take(&mut cur));
                }
                raw_tokens.push(ch.to_string());
            }
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    raw_tokens.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        raw_tokens.push(cur);
    }

    let mut out = Vec::new();
    let mut i = 0usize;
    while i < raw_tokens.len() {
        let tok = &raw_tokens[i];
        let lower = tok.to_ascii_lowercase();
        if tok == "(" {
            out.push(CondTok::LParen);
            i += 1;
        } else if tok == ")" {
            out.push(CondTok::RParen);
            i += 1;
        } else if lower == "and" {
            out.push(CondTok::And);
            i += 1;
        } else if lower == "or" {
            out.push(CondTok::Or);
            i += 1;
        } else if lower == "not" {
            out.push(CondTok::Not);
            i += 1;
        } else if (lower == "1" || lower == "all")
            && raw_tokens
                .get(i + 1)
                .is_some_and(|t| t.eq_ignore_ascii_case("of"))
            && raw_tokens.get(i + 2).is_some()
        {
            let target = raw_tokens[i + 2].clone();
            if lower == "1" {
                out.push(CondTok::OneOf(target));
            } else {
                out.push(CondTok::AllOf(target));
            }
            i += 3;
        } else {
            out.push(CondTok::Ident(tok.clone()));
            i += 1;
        }
    }
    if out.is_empty() {
        return Err(SigmaError("Sigma condition is empty.".to_string()));
    }
    Ok(out)
}

fn parse_condition_expr(
    expr: &str,
    selection_names: &[String],
) -> Result<SigmaCondition, SigmaError> {
    let tokens = tokenize_condition(expr)?;
    let mut pos = 0usize;
    let node = parse_or(&tokens, &mut pos, selection_names)?;
    if pos != tokens.len() {
        return Err(SigmaError(format!(
            "Unexpected token in Sigma condition near `{:?}`",
            tokens.get(pos)
        )));
    }
    Ok(node)
}

fn parse_or(
    tokens: &[CondTok],
    pos: &mut usize,
    selection_names: &[String],
) -> Result<SigmaCondition, SigmaError> {
    let mut items = vec![parse_and(tokens, pos, selection_names)?];
    while matches!(tokens.get(*pos), Some(CondTok::Or)) {
        *pos += 1;
        items.push(parse_and(tokens, pos, selection_names)?);
    }
    if items.len() == 1 {
        Ok(items.remove(0))
    } else {
        Ok(SigmaCondition::Or(items))
    }
}

fn parse_and(
    tokens: &[CondTok],
    pos: &mut usize,
    selection_names: &[String],
) -> Result<SigmaCondition, SigmaError> {
    let mut items = vec![parse_unary(tokens, pos, selection_names)?];
    while matches!(tokens.get(*pos), Some(CondTok::And)) {
        *pos += 1;
        items.push(parse_unary(tokens, pos, selection_names)?);
    }
    if items.len() == 1 {
        Ok(items.remove(0))
    } else {
        Ok(SigmaCondition::And(items))
    }
}

fn parse_unary(
    tokens: &[CondTok],
    pos: &mut usize,
    selection_names: &[String],
) -> Result<SigmaCondition, SigmaError> {
    if matches!(tokens.get(*pos), Some(CondTok::Not)) {
        *pos += 1;
        return Ok(SigmaCondition::Not(Box::new(parse_unary(
            tokens,
            pos,
            selection_names,
        )?)));
    }
    match tokens.get(*pos) {
        Some(CondTok::LParen) => {
            *pos += 1;
            let inner = parse_or(tokens, pos, selection_names)?;
            if !matches!(tokens.get(*pos), Some(CondTok::RParen)) {
                return Err(SigmaError("Unclosed `(` in Sigma condition.".to_string()));
            }
            *pos += 1;
            Ok(inner)
        }
        Some(CondTok::OneOf(pattern)) => {
            *pos += 1;
            let matched = match_selection_names(pattern, selection_names)?;
            Ok(SigmaCondition::Or(
                matched.into_iter().map(SigmaCondition::Selection).collect(),
            ))
        }
        Some(CondTok::AllOf(pattern)) => {
            *pos += 1;
            let matched = match_selection_names(pattern, selection_names)?;
            Ok(SigmaCondition::And(
                matched.into_iter().map(SigmaCondition::Selection).collect(),
            ))
        }
        Some(CondTok::Ident(name)) => {
            *pos += 1;
            if !selection_names.iter().any(|s| s == name) {
                return Err(SigmaError(format!(
                    "Sigma condition references unknown selection `{name}`."
                )));
            }
            Ok(SigmaCondition::Selection(name.clone()))
        }
        other => Err(SigmaError(format!(
            "Unexpected token in Sigma condition: `{other:?}`"
        ))),
    }
}

fn match_selection_names(
    pattern: &str,
    selection_names: &[String],
) -> Result<Vec<String>, SigmaError> {
    let matched: Vec<String> = if pattern.eq_ignore_ascii_case("them") {
        selection_names.to_vec()
    } else {
        selection_names
            .iter()
            .filter(|name| matches_watchlist_pattern(pattern, name))
            .cloned()
            .collect()
    };
    if matched.is_empty() {
        return Err(SigmaError(format!(
            "Sigma condition selector `{pattern}` matches no selections."
        )));
    }
    Ok(matched)
}

/// Compiles a parsed Sigma rule into a parameterized ClickHouse WHERE predicate.
pub fn compile_sigma_to_clickhouse(
    rule: &ParsedSigmaRule,
    watchlists: &BTreeMap<String, SigmaWatchlistValues>,
) -> Result<CompiledSigmaQuery, SigmaError> {
    let mut parts = Vec::new();
    emit_condition_sql(&rule.condition, &rule.selections, watchlists, &mut parts)?;
    Ok(CompiledSigmaQuery {
        where_parts: parts,
        aggregation: rule.aggregation.clone(),
    })
}

fn emit_condition_sql(
    cond: &SigmaCondition,
    selections: &BTreeMap<String, SigmaSelection>,
    watchlists: &BTreeMap<String, SigmaWatchlistValues>,
    out: &mut Vec<SqlPart>,
) -> Result<(), SigmaError> {
    match cond {
        SigmaCondition::Selection(name) => {
            let sel = selections.get(name).ok_or_else(|| {
                SigmaError(format!("Selection `{name}` not found during compilation."))
            })?;
            emit_selection_sql(sel, watchlists, out)
        }
        SigmaCondition::Not(inner) => {
            out.push(SqlPart::Raw("(NOT ".to_string()));
            emit_condition_sql(inner, selections, watchlists, out)?;
            out.push(SqlPart::Raw(")".to_string()));
            Ok(())
        }
        SigmaCondition::And(items) => {
            out.push(SqlPart::Raw("(".to_string()));
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(SqlPart::Raw(" AND ".to_string()));
                }
                emit_condition_sql(item, selections, watchlists, out)?;
            }
            out.push(SqlPart::Raw(")".to_string()));
            Ok(())
        }
        SigmaCondition::Or(items) => {
            out.push(SqlPart::Raw("(".to_string()));
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(SqlPart::Raw(" OR ".to_string()));
                }
                emit_condition_sql(item, selections, watchlists, out)?;
            }
            out.push(SqlPart::Raw(")".to_string()));
            Ok(())
        }
    }
}

fn emit_selection_sql(
    sel: &SigmaSelection,
    watchlists: &BTreeMap<String, SigmaWatchlistValues>,
    out: &mut Vec<SqlPart>,
) -> Result<(), SigmaError> {
    match sel {
        SigmaSelection::Keywords(words) => {
            if words.is_empty() {
                out.push(SqlPart::Raw("0".to_string()));
                return Ok(());
            }
            out.push(SqlPart::Raw("(".to_string()));
            for (idx, word) in words.iter().enumerate() {
                if idx > 0 {
                    out.push(SqlPart::Raw(" OR ".to_string()));
                }
                let pat = format!("%{}%", escape_like_literal(word));
                out.push(SqlPart::Raw("(message ILIKE ".to_string()));
                out.push(SqlPart::Param(CompiledChParam {
                    ch_type: "String",
                    value: pat.clone(),
                }));
                out.push(SqlPart::Raw(" OR processCommandLine ILIKE ".to_string()));
                out.push(SqlPart::Param(CompiledChParam {
                    ch_type: "String",
                    value: pat.clone(),
                }));
                out.push(SqlPart::Raw(" OR targetResource ILIKE ".to_string()));
                out.push(SqlPart::Param(CompiledChParam {
                    ch_type: "String",
                    value: pat,
                }));
                out.push(SqlPart::Raw(")".to_string()));
            }
            out.push(SqlPart::Raw(")".to_string()));
            Ok(())
        }
        SigmaSelection::Branches(branches) => {
            if branches.is_empty() {
                out.push(SqlPart::Raw("0".to_string()));
                return Ok(());
            }
            out.push(SqlPart::Raw("(".to_string()));
            for (b_idx, branch) in branches.iter().enumerate() {
                if b_idx > 0 {
                    out.push(SqlPart::Raw(" OR ".to_string()));
                }
                if branch.is_empty() {
                    out.push(SqlPart::Raw("1".to_string()));
                    continue;
                }
                out.push(SqlPart::Raw("(".to_string()));
                for (r_idx, req) in branch.iter().enumerate() {
                    if r_idx > 0 {
                        out.push(SqlPart::Raw(" AND ".to_string()));
                    }
                    emit_field_req_sql(req, watchlists, out)?;
                }
                out.push(SqlPart::Raw(")".to_string()));
            }
            out.push(SqlPart::Raw(")".to_string()));
            Ok(())
        }
    }
}

fn emit_field_req_sql(
    req: &SigmaFieldReq,
    watchlists: &BTreeMap<String, SigmaWatchlistValues>,
    out: &mut Vec<SqlPart>,
) -> Result<(), SigmaError> {
    let col = resolve_sigma_field(&req.field);
    let has_mod = |m: &str| req.modifiers.iter().any(|x| x == m);
    let use_all = has_mod("all");
    let cased = has_mod("cased");
    let is_contains = has_mod("contains");
    let is_startswith = has_mod("startswith");
    let is_endswith = has_mod("endswith");
    let is_cidr = has_mod("cidr");
    let is_re = has_mod("re");
    let is_exists = has_mod("exists");
    let num_cmp = if has_mod("gte") {
        Some(">=")
    } else if has_mod("gt") {
        Some(">")
    } else if has_mod("lte") {
        Some("<=")
    } else if has_mod("lt") {
        Some("<")
    } else {
        None
    };

    if is_exists {
        let want_exists = matches!(req.values.first(), Some(SigmaValue::Bool(true)) | None);
        match &col {
            ResolvedColumn::Text(name) => {
                out.push(SqlPart::Raw(if want_exists {
                    format!("{name} != ''")
                } else {
                    format!("{name} = ''")
                }));
            }
            ResolvedColumn::Number(name) => {
                out.push(SqlPart::Raw(if want_exists {
                    format!("{name} != 0")
                } else {
                    format!("{name} = 0")
                }));
            }
            ResolvedColumn::Array(name) => {
                out.push(SqlPart::Raw(if want_exists {
                    format!("notEmpty({name})")
                } else {
                    format!("empty({name})")
                }));
            }
            ResolvedColumn::Attribute(key) => {
                out.push(SqlPart::Raw(if want_exists {
                    "mapContains(attributes, ".to_string()
                } else {
                    "NOT mapContains(attributes, ".to_string()
                }));
                out.push(SqlPart::Param(CompiledChParam {
                    ch_type: "String",
                    value: key.clone(),
                }));
                out.push(SqlPart::Raw(")".to_string()));
            }
        }
        return Ok(());
    }

    if req.values.is_empty() {
        out.push(SqlPart::Raw("0".to_string()));
        return Ok(());
    }

    let joiner = if use_all { " AND " } else { " OR " };
    out.push(SqlPart::Raw("(".to_string()));
    for (idx, val) in req.values.iter().enumerate() {
        if idx > 0 {
            out.push(SqlPart::Raw(joiner.to_string()));
        }
        // Watchlist placeholder expansion
        if let SigmaValue::Str(s) = val {
            if let Some(slug) = parse_watchlist_placeholder(s) {
                let wl = watchlists.get(slug).ok_or_else(|| {
                    SigmaError(format!(
                        "Sigma rule references missing security watchlist `{slug}`."
                    ))
                })?;
                emit_watchlist_match_sql(&col, wl, out);
                continue;
            }
        }

        match (&col, val) {
            (ResolvedColumn::Text(name), SigmaValue::Null) => {
                out.push(SqlPart::Raw(format!("{name} = ''")));
            }
            (ResolvedColumn::Attribute(key), SigmaValue::Null) => {
                out.push(SqlPart::Raw("NOT mapContains(attributes, ".to_string()));
                out.push(SqlPart::Param(CompiledChParam {
                    ch_type: "String",
                    value: key.clone(),
                }));
                out.push(SqlPart::Raw(")".to_string()));
            }
            (ResolvedColumn::Number(name), SigmaValue::Int(n)) => {
                let op = num_cmp.unwrap_or("=");
                out.push(SqlPart::Raw(format!("{name} {op} ")));
                out.push(SqlPart::Param(CompiledChParam {
                    ch_type: "Int64",
                    value: n.to_string(),
                }));
            }
            (ResolvedColumn::Number(name), SigmaValue::Str(s)) => {
                let parsed: i64 = s.trim().parse().map_err(|_| {
                    SigmaError(format!(
                        "Expected integer for numeric field `{name}`, got `{s}`."
                    ))
                })?;
                let op = num_cmp.unwrap_or("=");
                out.push(SqlPart::Raw(format!("{name} {op} ")));
                out.push(SqlPart::Param(CompiledChParam {
                    ch_type: "Int64",
                    value: parsed.to_string(),
                }));
            }
            (ResolvedColumn::Array(name), v) => {
                let text = sigma_value_as_str(v);
                out.push(SqlPart::Raw("arrayExists(x -> lowerUTF8(x) ".to_string()));
                if is_contains {
                    out.push(SqlPart::Raw("LIKE ".to_string()));
                    out.push(SqlPart::Param(CompiledChParam {
                        ch_type: "String",
                        value: format!("%{}%", escape_like_literal(&text.to_ascii_lowercase())),
                    }));
                } else {
                    out.push(SqlPart::Raw("= ".to_string()));
                    out.push(SqlPart::Param(CompiledChParam {
                        ch_type: "String",
                        value: text.to_ascii_lowercase(),
                    }));
                }
                out.push(SqlPart::Raw(format!(", {name})")));
            }
            (col_ref, v) => {
                let text = sigma_value_as_str(v);
                if is_cidr {
                    emit_cidr_sql(col_ref, &text, out)?;
                } else if is_re {
                    out.push(SqlPart::Raw("match(".to_string()));
                    emit_text_col_expr(col_ref, out);
                    out.push(SqlPart::Raw(", ".to_string()));
                    out.push(SqlPart::Param(CompiledChParam {
                        ch_type: "String",
                        value: text,
                    }));
                    out.push(SqlPart::Raw(")".to_string()));
                } else if let Some(op) = num_cmp {
                    let parsed: f64 = text.trim().parse().map_err(|_| {
                        SigmaError(format!(
                            "Numeric comparison modifier requires numeric value, got `{text}`."
                        ))
                    })?;
                    out.push(SqlPart::Raw("toFloat64OrZero(".to_string()));
                    emit_text_col_expr(col_ref, out);
                    out.push(SqlPart::Raw(format!(") {op} ")));
                    out.push(SqlPart::Param(CompiledChParam {
                        ch_type: "Float64",
                        value: parsed.to_string(),
                    }));
                } else if is_contains || is_startswith || is_endswith || has_sigma_wildcard(&text) {
                    let mut like_pattern = sigma_pattern_to_like(&text);
                    if is_contains {
                        like_pattern = format!("%{like_pattern}%");
                    } else if is_startswith {
                        like_pattern = format!("{like_pattern}%");
                    } else if is_endswith {
                        like_pattern = format!("%{like_pattern}");
                    }
                    emit_text_col_expr(col_ref, out);
                    out.push(SqlPart::Raw(if cased {
                        " LIKE ".to_string()
                    } else {
                        " ILIKE ".to_string()
                    }));
                    out.push(SqlPart::Param(CompiledChParam {
                        ch_type: "String",
                        value: like_pattern,
                    }));
                } else if cased {
                    emit_text_col_expr(col_ref, out);
                    out.push(SqlPart::Raw(" = ".to_string()));
                    out.push(SqlPart::Param(CompiledChParam {
                        ch_type: "String",
                        value: text,
                    }));
                } else {
                    out.push(SqlPart::Raw("lowerUTF8(".to_string()));
                    emit_text_col_expr(col_ref, out);
                    out.push(SqlPart::Raw(") = ".to_string()));
                    out.push(SqlPart::Param(CompiledChParam {
                        ch_type: "String",
                        value: text.to_ascii_lowercase(),
                    }));
                }
            }
        }
    }
    out.push(SqlPart::Raw(")".to_string()));
    Ok(())
}

fn emit_text_col_expr(col: &ResolvedColumn, out: &mut Vec<SqlPart>) {
    match col {
        ResolvedColumn::Text(name) => out.push(SqlPart::Raw((*name).to_string())),
        ResolvedColumn::Number(name) => out.push(SqlPart::Raw(format!("toString({name})"))),
        ResolvedColumn::Array(name) => {
            out.push(SqlPart::Raw(format!("arrayStringConcat({name}, ',')")))
        }
        ResolvedColumn::Attribute(key) => {
            out.push(SqlPart::Raw("attributes[".to_string()));
            out.push(SqlPart::Param(CompiledChParam {
                ch_type: "String",
                value: key.clone(),
            }));
            out.push(SqlPart::Raw("]".to_string()));
        }
    }
}

fn emit_cidr_sql(
    col: &ResolvedColumn,
    cidr: &str,
    out: &mut Vec<SqlPart>,
) -> Result<(), SigmaError> {
    let Some((ip, _prefix)) = parse_cidr(cidr) else {
        return Err(SigmaError(format!(
            "Invalid CIDR block in Sigma rule: `{cidr}`"
        )));
    };
    match ip {
        IpAddr::V4(_) => {
            out.push(SqlPart::Raw("(isIPv4String(".to_string()));
            emit_text_col_expr(col, out);
            out.push(SqlPart::Raw(") AND isIPAddressInRange(".to_string()));
            emit_text_col_expr(col, out);
            out.push(SqlPart::Raw(", ".to_string()));
            out.push(SqlPart::Param(CompiledChParam {
                ch_type: "String",
                value: cidr.trim().to_string(),
            }));
            out.push(SqlPart::Raw("))".to_string()));
        }
        IpAddr::V6(_) => {
            out.push(SqlPart::Raw("(isIPv6String(".to_string()));
            emit_text_col_expr(col, out);
            out.push(SqlPart::Raw(") AND isIPAddressInRange(".to_string()));
            emit_text_col_expr(col, out);
            out.push(SqlPart::Raw(", ".to_string()));
            out.push(SqlPart::Param(CompiledChParam {
                ch_type: "String",
                value: cidr.trim().to_string(),
            }));
            out.push(SqlPart::Raw("))".to_string()));
        }
    }
    Ok(())
}

fn emit_watchlist_match_sql(
    col: &ResolvedColumn,
    wl: &SigmaWatchlistValues,
    out: &mut Vec<SqlPart>,
) {
    let mut clauses = 0usize;
    out.push(SqlPart::Raw("(".to_string()));
    if !wl.exact_values.is_empty() {
        out.push(SqlPart::Raw("lowerUTF8(".to_string()));
        emit_text_col_expr(col, out);
        out.push(SqlPart::Raw(") IN (".to_string()));
        for (i, val) in wl.exact_values.iter().enumerate() {
            if i > 0 {
                out.push(SqlPart::Raw(", ".to_string()));
            }
            out.push(SqlPart::Param(CompiledChParam {
                ch_type: "String",
                value: val.to_ascii_lowercase(),
            }));
        }
        out.push(SqlPart::Raw(")".to_string()));
        clauses += 1;
    }
    for pat in &wl.patterns {
        if clauses > 0 {
            out.push(SqlPart::Raw(" OR ".to_string()));
        }
        emit_text_col_expr(col, out);
        out.push(SqlPart::Raw(" ILIKE ".to_string()));
        out.push(SqlPart::Param(CompiledChParam {
            ch_type: "String",
            value: sigma_pattern_to_like(pat),
        }));
        clauses += 1;
    }
    for cidr in &wl.ranges {
        if parse_cidr(cidr).is_some() {
            if clauses > 0 {
                out.push(SqlPart::Raw(" OR ".to_string()));
            }
            let _ = emit_cidr_sql(col, cidr, out);
            clauses += 1;
        }
    }
    if clauses == 0 {
        out.push(SqlPart::Raw("0".to_string()));
    }
    out.push(SqlPart::Raw(")".to_string()));
}

/// Evaluates a parsed Sigma rule in-memory against a [`NormalizedSecurityEvent`]
/// for real-time detection evaluation (`DetectionRules:EvaluateRealTime`).
pub fn matches_sigma_event(
    rule: &ParsedSigmaRule,
    event: &NormalizedSecurityEvent,
    watchlists: &BTreeMap<String, SigmaWatchlistValues>,
) -> bool {
    eval_condition_on_event(&rule.condition, &rule.selections, event, watchlists)
}

fn eval_condition_on_event(
    cond: &SigmaCondition,
    selections: &BTreeMap<String, SigmaSelection>,
    event: &NormalizedSecurityEvent,
    watchlists: &BTreeMap<String, SigmaWatchlistValues>,
) -> bool {
    match cond {
        SigmaCondition::Selection(name) => selections
            .get(name)
            .is_some_and(|sel| eval_selection_on_event(sel, event, watchlists)),
        SigmaCondition::Not(inner) => {
            !eval_condition_on_event(inner, selections, event, watchlists)
        }
        SigmaCondition::And(items) => items
            .iter()
            .all(|i| eval_condition_on_event(i, selections, event, watchlists)),
        SigmaCondition::Or(items) => items
            .iter()
            .any(|i| eval_condition_on_event(i, selections, event, watchlists)),
    }
}

fn eval_selection_on_event(
    sel: &SigmaSelection,
    event: &NormalizedSecurityEvent,
    watchlists: &BTreeMap<String, SigmaWatchlistValues>,
) -> bool {
    match sel {
        SigmaSelection::Keywords(words) => {
            let haystack = format!(
                "{}\n{}\n{}",
                event.message, event.process_command_line, event.target_resource
            )
            .to_ascii_lowercase();
            words
                .iter()
                .any(|w| haystack.contains(&w.to_ascii_lowercase()))
        }
        SigmaSelection::Branches(branches) => branches.iter().any(|branch| {
            branch
                .iter()
                .all(|req| eval_field_req_on_event(req, event, watchlists))
        }),
    }
}

fn eval_field_req_on_event(
    req: &SigmaFieldReq,
    event: &NormalizedSecurityEvent,
    watchlists: &BTreeMap<String, SigmaWatchlistValues>,
) -> bool {
    let col = resolve_sigma_field(&req.field);
    let has_mod = |m: &str| req.modifiers.iter().any(|x| x == m);
    let use_all = has_mod("all");
    let cased = has_mod("cased");
    let is_contains = has_mod("contains");
    let is_startswith = has_mod("startswith");
    let is_endswith = has_mod("endswith");
    let is_cidr = has_mod("cidr");
    let is_exists = has_mod("exists");

    let field_text = extract_event_field_text(&col, event);
    if is_exists {
        let want_exists = matches!(req.values.first(), Some(SigmaValue::Bool(true)) | None);
        return want_exists == !field_text.is_empty();
    }

    let check_one = |val: &SigmaValue| -> bool {
        if let SigmaValue::Str(s) = val {
            if let Some(slug) = parse_watchlist_placeholder(s) {
                let Some(wl) = watchlists.get(slug) else {
                    return false;
                };
                let cand_lower = field_text.to_ascii_lowercase();
                return wl.exact_values.iter().any(|v| v == &cand_lower)
                    || wl
                        .patterns
                        .iter()
                        .any(|p| matches_watchlist_pattern(p, &field_text))
                    || wl.ranges.iter().any(|c| ip_in_cidr(&field_text, c));
            }
        }
        if matches!(val, SigmaValue::Null) {
            return field_text.is_empty();
        }
        let target = sigma_value_as_str(val);
        if is_cidr {
            return ip_in_cidr(&field_text, &target);
        }
        if has_mod("gt") || has_mod("gte") || has_mod("lt") || has_mod("lte") {
            let Ok(lhs) = field_text.trim().parse::<f64>() else {
                return false;
            };
            let Ok(rhs) = target.trim().parse::<f64>() else {
                return false;
            };
            return if has_mod("gte") {
                lhs >= rhs
            } else if has_mod("gt") {
                lhs > rhs
            } else if has_mod("lte") {
                lhs <= rhs
            } else {
                lhs < rhs
            };
        }
        let (lhs, rhs) = if cased {
            (field_text.clone(), target)
        } else {
            (field_text.to_ascii_lowercase(), target.to_ascii_lowercase())
        };
        if is_contains {
            lhs.contains(&rhs)
        } else if is_startswith {
            lhs.starts_with(&rhs)
        } else if is_endswith {
            lhs.ends_with(&rhs)
        } else if rhs.contains('*') {
            matches_watchlist_pattern(&rhs, &lhs)
        } else {
            lhs == rhs
        }
    };

    if use_all {
        req.values.iter().all(check_one)
    } else {
        req.values.iter().any(check_one)
    }
}

fn extract_event_field_text(col: &ResolvedColumn, event: &NormalizedSecurityEvent) -> String {
    match col {
        ResolvedColumn::Text("eventUid") => event.event_uid.clone(),
        ResolvedColumn::Text("categoryName") => event.category_name.clone(),
        ResolvedColumn::Text("className") => event.class_name.clone(),
        ResolvedColumn::Text("activityName") => event.activity_name.clone(),
        ResolvedColumn::Text("severityName") => event.severity_name.clone(),
        ResolvedColumn::Text("statusName") => event.status_name.clone(),
        ResolvedColumn::Text("message") => event.message.clone(),
        ResolvedColumn::Text("vendorName") => event.vendor_name.clone(),
        ResolvedColumn::Text("productName") => event.product_name.clone(),
        ResolvedColumn::Text("ruleId") => event.rule_id.clone(),
        ResolvedColumn::Text("ruleName") => event.rule_name.clone(),
        ResolvedColumn::Text("principalUser") => event.principal_user.clone(),
        ResolvedColumn::Text("targetUser") => event.target_user.clone(),
        ResolvedColumn::Text("principalHost") => event.principal_host.clone(),
        ResolvedColumn::Text("targetHost") => event.target_host.clone(),
        ResolvedColumn::Text("principalIp") => event.principal_ip.clone(),
        ResolvedColumn::Text("targetIp") => event.target_ip.clone(),
        ResolvedColumn::Text("principalProcess") => event.principal_process.clone(),
        ResolvedColumn::Text("processName") => event.process_name.clone(),
        ResolvedColumn::Text("processPath") => event.process_path.clone(),
        ResolvedColumn::Text("processCommandLine") => event.process_command_line.clone(),
        ResolvedColumn::Text("parentProcessName") => event.parent_process_name.clone(),
        ResolvedColumn::Text("parentProcessPath") => event.parent_process_path.clone(),
        ResolvedColumn::Text("parentProcessCommandLine") => {
            event.parent_process_command_line.clone()
        }
        ResolvedColumn::Text("targetResource") => event.target_resource.clone(),
        ResolvedColumn::Text("traceId") => event.trace_id.clone(),
        ResolvedColumn::Text("spanId") => event.span_id.clone(),
        ResolvedColumn::Text("sessionId") => event.session_id.clone(),
        ResolvedColumn::Text("requestOutcome") => event.request_outcome.clone(),
        ResolvedColumn::Number("categoryUid") => event.category_uid.to_string(),
        ResolvedColumn::Number("classUid") => event.class_uid.to_string(),
        ResolvedColumn::Number("severityId") => event.severity_id.to_string(),
        ResolvedColumn::Number("targetPort") => event.target_port.to_string(),
        ResolvedColumn::Array("mitreTactics") => event.mitre_tactics.join(","),
        ResolvedColumn::Array("mitreTechniques") => event.mitre_techniques.join(","),
        ResolvedColumn::Array("observables") => event.observables.join(","),
        ResolvedColumn::Attribute(key) => event.attributes.get(key).cloned().unwrap_or_default(),
        _ => String::new(),
    }
}

fn sigma_value_as_str(v: &SigmaValue) -> String {
    match v {
        SigmaValue::Str(s) => s.clone(),
        SigmaValue::Int(n) => n.to_string(),
        SigmaValue::Bool(b) => b.to_string(),
        SigmaValue::Null => String::new(),
    }
}

fn has_sigma_wildcard(s: &str) -> bool {
    s.contains('*') || s.contains('?')
}

fn escape_like_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn sigma_pattern_to_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            if matches!(ch, '%' | '_' | '\\') {
                out.push('\\');
            }
            out.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '*' => out.push('%'),
            '?' => out.push('_'),
            '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    if escaped {
        out.push_str("\\\\");
    }
    out
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single
                && !in_double
                && (idx == 0 || line[..idx].ends_with(' ') || line[..idx].ends_with('\t')) =>
            {
                return &line[..idx];
            }
            _ => {}
        }
    }
    line
}

fn split_yaml_key_val(line: &str) -> Option<(&str, &str)> {
    let mut in_single = false;
    let mut in_double = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            ':' if !in_single && !in_double => {
                let after = &line[idx + 1..];
                if after.is_empty() || after.starts_with(' ') || after.starts_with('\t') {
                    return Some((&line[..idx], after));
                }
            }
            _ => {}
        }
    }
    None
}

fn unquote_yaml_scalar(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        return trimmed[1..trimmed.len() - 1].replace("''", "'");
    }
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        return trimmed[1..trimmed.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\");
    }
    trimmed.to_string()
}

fn parse_scalar(raw: &str) -> SigmaValue {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" || trimmed == "~" {
        return SigmaValue::Null;
    }
    if (trimmed.starts_with('\'') && trimmed.ends_with('\''))
        || (trimmed.starts_with('"') && trimmed.ends_with('"'))
    {
        return SigmaValue::Str(unquote_yaml_scalar(trimmed));
    }
    if trimmed.eq_ignore_ascii_case("true") {
        return SigmaValue::Bool(true);
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return SigmaValue::Bool(false);
    }
    if let Ok(n) = trimmed.parse::<i64>() {
        return SigmaValue::Int(n);
    }
    SigmaValue::Str(trimmed.to_string())
}

fn split_top_level_commas(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    for ch in input.chars() {
        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
                cur.push(ch);
            }
            '"' if !in_single => {
                in_double = !in_double;
                cur.push(ch);
            }
            ',' if !in_single && !in_double => {
                out.push(std::mem::take(&mut cur));
            }
            other => cur.push(other),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

fn parse_inline_list(raw: &str) -> Vec<SigmaValue> {
    let inner = raw
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or("");
    split_top_level_commas(inner)
        .into_iter()
        .map(|item| parse_scalar(&item))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_normalizer::normalize_security_event;
    use serde_json::json;

    #[test]
    fn parses_and_compiles_sigma_yaml_with_modifiers_and_cidr_and_aggregation(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let yaml = r#"
title: Suspicious SSH Brute Force
detection:
  selection_auth:
    status: Failure
    src_ip|cidr: 198.51.100.0/24
    message|contains:
      - failed password
      - invalid user
  filter_health:
    user: healthcheck
  condition: selection_auth and not filter_health | count() by principalIp >= 3
"#;
        let parsed = parse_sigma_yaml(yaml)?;
        assert_eq!(parsed.title.as_deref(), Some("Suspicious SSH Brute Force"));
        let agg = parsed
            .aggregation
            .as_ref()
            .ok_or("missing parsed aggregation")?;
        assert_eq!(agg.group_by_field.as_deref(), Some("principalIp"));
        assert_eq!(agg.op, ">=");
        assert_eq!(agg.threshold, 3);

        let compiled = compile_sigma_to_clickhouse(&parsed, &BTreeMap::new())?;
        let sql_text: String = compiled
            .where_parts
            .iter()
            .map(|p| match p {
                SqlPart::Raw(s) => s.as_str(),
                SqlPart::Param(_) => "?",
            })
            .collect();
        assert!(sql_text.contains("statusName"), "{sql_text}");
        assert!(
            sql_text.contains("isIPAddressInRange(principalIp, ?)"),
            "{sql_text}"
        );
        assert!(sql_text.contains("message ILIKE ?"), "{sql_text}");
        assert!(sql_text.contains("NOT"), "{sql_text}");

        // Real-time in-memory matching check
        let ev = normalize_security_event(
            "proj-1",
            "ent-1",
            &json!({
                "status": "Failure",
                "src_ip": "198.51.100.22",
                "user": "alice",
                "message": "Failed password for alice"
            }),
            None,
            90,
            Some(1_750_000_000_000),
        );
        assert!(matches_sigma_event(&parsed, &ev, &BTreeMap::new()));

        let filtered = normalize_security_event(
            "proj-1",
            "ent-1",
            &json!({
                "status": "Failure",
                "src_ip": "198.51.100.22",
                "user": "healthcheck",
                "message": "Failed password for healthcheck"
            }),
            None,
            90,
            Some(1_750_000_000_000),
        );
        assert!(!matches_sigma_event(&parsed, &filtered, &BTreeMap::new()));
        Ok(())
    }
}

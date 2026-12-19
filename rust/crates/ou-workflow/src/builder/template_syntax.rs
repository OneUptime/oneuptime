//! The `{{...}}` template syntax of a workflow's settings, read as the Builder reads it
//! (Node's `Types/Workflow/TemplateSyntax` and `Utils/TemplatePlaceholders`): the expressions
//! in a value, whether a JSON setting is JSON once they are accounted for, and the parts of a
//! reference the Builder checks against the graph.
//!
//! Positions are byte offsets into the text (Node counts UTF-16 units); every reader here
//! slices the same text with them.

use serde_json::Value;

/// What an expression is (`TemplateExpressionKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateExpressionKind {
    /// A value reference: `{{local.variables.apiKey}}`.
    Reference,
    /// A loop's opening tag: `{{#each ...}}`.
    EachOpen,
    /// A loop's closing tag: `{{/each}}`.
    EachClose,
    /// The loop's index: `{{@index}}`.
    LoopIndex,
    /// The loop's element: `{{this}}`.
    LoopThis,
}

/// One `{{...}}` of a value (`TemplateExpression`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateExpression {
    /// The whole of it, braces included.
    pub raw: String,
    /// What is between the braces, trimmed.
    pub inner: String,
    /// What is between the braces, as written.
    pub inner_raw: String,
    /// What it is.
    pub kind: TemplateExpressionKind,
    /// Where its first `{` is.
    pub start: usize,
    /// Just past its last `}`.
    pub end: usize,
    /// Whether it sits between an `{{#each}}` and its `{{/each}}`.
    pub is_inside_each_block: bool,
}

/// A line terminator, which JavaScript's `.` does not match.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Every placeholder of a text as `/{{(.*?)}}/g` finds them (`findTemplatePlaceholders`):
/// `{{`, the fewest characters other than a line break, `}}`. A `{{` with no `}}` after it on
/// its line takes the rest of that line, and is no placeholder. Each is `(start, end, inner)`.
pub fn find_template_placeholders(text: &str) -> Vec<(usize, usize, &str)> {
    let mut found = Vec::new();
    let mut position = 0;
    while let Some(offset) = text.get(position..).and_then(|rest| rest.find("{{")) {
        let start = position + offset;
        let after = start + 2;
        let rest = text.get(after..).unwrap_or_default();
        let line_end = rest.find(is_line_terminator).unwrap_or(rest.len());
        let line = rest.get(..line_end).unwrap_or_default();
        match line.find("}}") {
            Some(close) => {
                let inner = line.get(..close).unwrap_or_default();
                let end = after + close + 2;
                found.push((start, end, inner));
                position = end;
            }
            None => position = after + line_end,
        }
    }
    found
}

/// What an expression's trimmed inside makes it (`classifyExpression`).
fn classify(inner: &str) -> TemplateExpressionKind {
    if inner.starts_with("#each") {
        TemplateExpressionKind::EachOpen
    } else if inner == "/each" {
        TemplateExpressionKind::EachClose
    } else if inner == "@index" {
        TemplateExpressionKind::LoopIndex
    } else if inner == "this" {
        TemplateExpressionKind::LoopThis
    } else {
        TemplateExpressionKind::Reference
    }
}

/// Every `{{...}}` of a value, in order, each with what it is and whether it sits inside a
/// loop's body (`parseTemplateExpressions`).
pub fn parse_template_expressions(value: &str) -> Vec<TemplateExpression> {
    let mut expressions = Vec::new();
    let mut each_depth: usize = 0;
    for (start, end, inner_raw) in find_template_placeholders(value) {
        let inner = super::js_trim(inner_raw);
        let kind = classify(inner);
        // A closing tag is not inside the block it closes.
        if kind == TemplateExpressionKind::EachClose {
            each_depth = each_depth.saturating_sub(1);
        }
        expressions.push(TemplateExpression {
            raw: value.get(start..end).unwrap_or_default().to_string(),
            inner: inner.to_string(),
            inner_raw: inner_raw.to_string(),
            kind,
            start,
            end,
            is_inside_each_block: each_depth > 0,
        });
        if kind == TemplateExpressionKind::EachOpen {
            each_depth += 1;
        }
    }
    expressions
}

/// Whether a value holds a loop, whose text is known only once it ran (`hasEachBlock`).
pub fn has_each_block(value: &str) -> bool {
    value.contains("{{#each") || value.contains("{{/each}}")
}

/// What each `{{...}}` of a JSON document stands for while it is checked: legal as a value,
/// inside a string and as a key (`TEMPLATE_MASK_TOKEN`).
const TEMPLATE_MASK_TOKEN: &str = "1";

/// A value with every `{{...}}` replaced by a neutral literal (`maskTemplateExpressions`).
pub fn mask_template_expressions(value: &str) -> String {
    let mut masked = String::with_capacity(value.len());
    let mut position = 0;
    for (start, end, _) in find_template_placeholders(value) {
        masked.push_str(value.get(position..start).unwrap_or_default());
        masked.push_str(TEMPLATE_MASK_TOKEN);
        position = end;
    }
    masked.push_str(value.get(position..).unwrap_or_default());
    masked
}

/// Whether a value is a JSON document once its `{{...}}` are accounted for
/// (`checkJSONSyntax`): the parser's own words when it is not. Only text is checked, and not
/// while it is empty or holds a loop: a guess never fails a setting. The words are this
/// server's JSON parser's, where Node quoted V8's.
pub fn check_json_syntax(value: &Value, allow_json5: bool) -> Result<(), String> {
    let Value::String(text) = value else {
        return Ok(());
    };
    if super::js_trim(text).is_empty() || has_each_block(text) {
        return Ok(());
    }
    let masked = mask_template_expressions(text);
    if allow_json5 {
        crate::json_tolerant::parse_tolerant_json(&masked).map(|_| ())
    } else {
        serde_json::from_str::<Value>(&masked)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

/// What a reference starts from (`ReferenceRootType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceRootType {
    /// `local.variables.<name>`.
    LocalVariable,
    /// `global.variables.<name>`.
    GlobalVariable,
    /// `local.components.<step>.returnValues.<value>`.
    ComponentReturnValue,
    /// Anything else.
    Unknown,
}

/// A reference's parts the Builder checks (`ParsedReferencePath`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedReferencePath {
    /// What it starts from.
    pub root_type: ReferenceRootType,
    /// The variable it reads.
    pub variable_name: Option<String>,
    /// The step whose value it reads.
    pub component_id: Option<String>,
    /// The value of that step it reads.
    pub return_value_id: Option<String>,
    /// Why it is not a reference, in words a builder reads.
    pub reason: Option<String>,
}

impl ParsedReferencePath {
    fn unknown(reason: impl Into<String>) -> Self {
        Self {
            root_type: ReferenceRootType::Unknown,
            variable_name: None,
            component_id: None,
            return_value_id: None,
            reason: Some(reason.into()),
        }
    }

    fn variable(root_type: ReferenceRootType, name: &str) -> Self {
        Self {
            root_type,
            variable_name: Some(name.to_string()),
            component_id: None,
            return_value_id: None,
            reason: None,
        }
    }
}

/// `items[0]` read as `items` (`stripArrayAccessor`).
fn strip_array_accessor(segment: &str) -> &str {
    segment.split('[').next().unwrap_or(segment)
}

/// Characters of code that are never in a reference (`NON_REFERENCE_CHARACTERS`).
fn is_non_reference_character(c: char) -> bool {
    matches!(
        c,
        '{' | '}'
            | '('
            | ')'
            | '['
            | ']'
            | ';'
            | '='
            | '+'
            | '*'
            | '/'
            | '&'
            | '|'
            | '!'
            | '<'
            | '>'
            | '"'
            | '\''
            | '`'
            | ','
    )
}

/// `text.replace(/\[(\d+|last)\]/g, "")`.
fn without_array_accessors(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after = rest.get(open + 1..).unwrap_or_default();
        let index_length = match after.find(']') {
            Some(close) => {
                let index = after.get(..close).unwrap_or_default();
                let is_accessor = index == "last"
                    || (!index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit()));
                is_accessor.then_some(close)
            }
            None => None,
        };
        match index_length {
            Some(close) => {
                kept.push_str(rest.get(..open).unwrap_or_default());
                rest = after.get(close + 1..).unwrap_or_default();
            }
            None => {
                kept.push_str(rest.get(..=open).unwrap_or_default());
                rest = after;
            }
        }
    }
    kept.push_str(rest);
    kept
}

/// Whether a capture was plausibly meant to be a reference, and not code that happened to
/// match (`looksLikeReferencePath`).
pub fn looks_like_reference_path(capture: &str) -> bool {
    let trimmed = super::js_trim(capture);
    if trimmed.is_empty() {
        return false;
    }
    !without_array_accessors(trimmed)
        .chars()
        .any(is_non_reference_character)
}

/// What a path reads past the name at `name_segment` (`pathAfter`): for
/// `local.components.x.returnValues.body.title` past `body`, `title`; an index written on the
/// name comes with it: `[0].title`.
pub fn path_after(inner: &str, name_segment: usize) -> String {
    let segments: Vec<&str> = inner.split('.').collect();
    let name = segments.get(name_segment).copied().unwrap_or_default();
    let index = name
        .find('[')
        .map_or("", |bracket| name.get(bracket..).unwrap_or_default());
    let rest = segments
        .get(name_segment + 1..)
        .map(|rest| rest.join("."))
        .unwrap_or_default();
    if index.is_empty() {
        return rest;
    }
    if rest.is_empty() {
        index.to_string()
    } else {
        format!("{index}.{rest}")
    }
}

/// What a reference to a step's value reads inside that value (`pathPastReturnValue`).
pub fn path_past_return_value(inner: &str) -> String {
    path_after(inner, 4)
}

/// A reference broken into the parts the Builder checks against the graph
/// (`parseReferencePath`): `local.variables.<name>`, `global.variables.<name>` or
/// `local.components.<step>.returnValues.<value>[...]`.
pub fn parse_reference_path(path: &str) -> ParsedReferencePath {
    if super::js_trim(path).is_empty() {
        return ParsedReferencePath::unknown("the reference is empty");
    }
    let segments: Vec<&str> = path.split('.').map(super::js_trim).collect();
    if segments.iter().any(|segment| segment.is_empty()) {
        return ParsedReferencePath::unknown("it has an empty part between two dots");
    }
    let segment = |index: usize| segments.get(index).copied().unwrap_or_default();
    let root = strip_array_accessor(segment(0));
    if root == "global" {
        if strip_array_accessor(segment(1)) != "variables" {
            return ParsedReferencePath::unknown("\"global\" must be followed by \"variables\"");
        }
        if segment(2).is_empty() {
            return ParsedReferencePath::unknown("no global variable name was given");
        }
        return ParsedReferencePath::variable(
            ReferenceRootType::GlobalVariable,
            strip_array_accessor(segment(2)),
        );
    }
    if root != "local" {
        return ParsedReferencePath::unknown(format!(
            "\"{root}\" is not a thing a reference can start with — use \"local\" or \"global\""
        ));
    }
    let second = strip_array_accessor(segment(1));
    if second == "variables" {
        if segment(2).is_empty() {
            return ParsedReferencePath::unknown("no variable name was given");
        }
        return ParsedReferencePath::variable(
            ReferenceRootType::LocalVariable,
            strip_array_accessor(segment(2)),
        );
    }
    if second != "components" {
        return ParsedReferencePath::unknown(format!(
            "\"local.{second}\" is not valid — use \"local.variables\" or \"local.components\""
        ));
    }
    let component_id = strip_array_accessor(segment(2));
    if component_id.is_empty() {
        return ParsedReferencePath::unknown("no component id was given");
    }
    if strip_array_accessor(segment(3)) != "returnValues" {
        return ParsedReferencePath::unknown(format!(
            "\"local.components.{component_id}\" must be followed by \"returnValues\""
        ));
    }
    let return_value_id = strip_array_accessor(segment(4));
    if return_value_id.is_empty() {
        return ParsedReferencePath::unknown(format!(
            "no return value was named on \"{component_id}\""
        ));
    }
    ParsedReferencePath {
        root_type: ReferenceRootType::ComponentReturnValue,
        variable_name: None,
        component_id: Some(component_id.to_string()),
        return_value_id: Some(return_value_id.to_string()),
        reason: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn placeholders_are_found_as_the_runtime_finds_them() {
        let found = find_template_placeholders("{{a}} and {{b}}");
        assert_eq!(
            found.iter().map(|(_, _, inner)| *inner).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(
            find_template_placeholders("{{{a}}}")
                .iter()
                .map(|(_, _, inner)| *inner)
                .collect::<Vec<_>>(),
            ["{a"]
        );
        // A "{{" with no "}}" on its line takes the rest of the line.
        let found = find_template_placeholders("{{ broken\n{{ok}}");
        assert_eq!(
            found.iter().map(|(_, _, inner)| *inner).collect::<Vec<_>>(),
            ["ok"]
        );
        assert!(find_template_placeholders("{{open}\n}}").is_empty());
    }

    #[test]
    fn expressions_say_what_they_are_and_whether_a_loop_holds_them() {
        let expressions = parse_template_expressions(
            "{{#each local.variables.items}}{{ status }}{{/each}}{{@index}}",
        );
        let kinds: Vec<(TemplateExpressionKind, bool)> = expressions
            .iter()
            .map(|expression| (expression.kind, expression.is_inside_each_block))
            .collect();
        assert_eq!(
            kinds,
            [
                (TemplateExpressionKind::EachOpen, false),
                (TemplateExpressionKind::Reference, true),
                (TemplateExpressionKind::EachClose, false),
                (TemplateExpressionKind::LoopIndex, false),
            ]
        );
        assert_eq!(expressions[1].inner, "status");
        assert_eq!(expressions[1].inner_raw, " status ");
        assert_eq!(expressions[1].raw, "{{ status }}");
    }

    #[test]
    fn json_is_checked_with_its_references_masked() {
        assert!(check_json_syntax(&json!("{\"n\": {{local.variables.x}}}"), false).is_ok());
        assert!(check_json_syntax(&json!("{\"{{x}}\": 2}"), false).is_ok());
        assert!(check_json_syntax(&json!("{\"a\": }"), false).is_err());
        assert!(check_json_syntax(&json!("{a: 1,}"), false).is_err());
        assert!(check_json_syntax(&json!("{a: 1,}"), true).is_ok());
        assert!(check_json_syntax(&json!("{{#each x}}{{/each}} ["), false).is_ok());
        assert!(check_json_syntax(&json!({ "already": "parsed" }), false).is_ok());
        assert!(check_json_syntax(&json!("   "), false).is_ok());
    }

    #[test]
    fn references_are_broken_into_their_parts() {
        let parsed =
            parse_reference_path("local.components.api-get-1.returnValues.response-body.title");
        assert_eq!(parsed.root_type, ReferenceRootType::ComponentReturnValue);
        assert_eq!(parsed.component_id.as_deref(), Some("api-get-1"));
        assert_eq!(parsed.return_value_id.as_deref(), Some("response-body"));
        assert_eq!(
            parse_reference_path("local.variables.apiKey")
                .variable_name
                .as_deref(),
            Some("apiKey")
        );
        assert_eq!(
            parse_reference_path("global.variables").reason.as_deref(),
            Some("no global variable name was given")
        );
        assert_eq!(
            parse_reference_path("local..variables.x").reason.as_deref(),
            Some("it has an empty part between two dots")
        );
        assert_eq!(
            parse_reference_path("locals.x").reason.as_deref(),
            Some("\"locals\" is not a thing a reference can start with — use \"local\" or \"global\"")
        );
        assert_eq!(
            parse_reference_path("local.components.x.values.y")
                .reason
                .as_deref(),
            Some("\"local.components.x\" must be followed by \"returnValues\"")
        );
        assert_eq!(
            path_past_return_value("local.components.x.returnValues.body.title"),
            "title"
        );
        assert_eq!(
            path_past_return_value("local.components.x.returnValues.models[0].monitor.name"),
            "[0].monitor.name"
        );
        assert_eq!(
            path_past_return_value("local.components.x.returnValues.model"),
            ""
        );
    }

    #[test]
    fn code_is_not_taken_for_a_reference() {
        assert!(looks_like_reference_path(
            "local.components.x.returnValues.items[0]"
        ));
        assert!(looks_like_reference_path(
            "local.components.x.returnValues.items[last]"
        ));
        assert!(!looks_like_reference_path(" return 1; "));
        assert!(!looks_like_reference_path("a[b]"));
        assert!(!looks_like_reference_path("  "));
    }
}

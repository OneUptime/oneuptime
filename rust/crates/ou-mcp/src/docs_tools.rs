//! The docs tools of OneUptime's MCP server (Node's `DocsTools.ts`): `search_docs` and
//! `read_docs` search and read this server's own docs - the pages its docs site serves, in the
//! language asked for where a page is translated - without credentials.
//!
//! The docs are read through [`McpDocsReader`], which the app hands the backend
//! (`PgMcpBackend::with_docs_reader`): the docs reader of `ou-frontend-host`
//! (`docs::ai_reader::DocsAiReader`, a port of Node's `AIDocsReader.ts`). A server that has no
//! docs to read says so, and searches and reads nothing.
//!
//! Each answer is Node's, word for word. As in Node, an answer that says a query or a page is
//! missing, or that a page was not found, is the tool's answer (`success: false`), not a failed
//! call: the agent reads it and asks again.

use std::fmt;

use async_trait::async_trait;
use serde_json::{json, Map, Value};

use crate::catalog::{McpOperation, McpToolAccess, McpToolDescriptor, ToolAnnotations};

/// `search_docs`.
pub const SEARCH_DOCS_TOOL_NAME: &str = "search_docs";
/// `read_docs`.
pub const READ_DOCS_TOOL_NAME: &str = "read_docs";

/// The tools this module runs (`DOCS_TOOL_NAMES`).
pub const DOCS_TOOL_NAMES: &[&str] = &[SEARCH_DOCS_TOOL_NAME, READ_DOCS_TOOL_NAME];

/// How many pages `search_docs` answers with when it is not told (`DEFAULT_SEARCH_LIMIT`).
pub const DEFAULT_DOCS_SEARCH_LIMIT: usize = 5;
/// The most pages `search_docs` answers with (`MAX_SEARCH_LIMIT`).
pub const MAX_DOCS_SEARCH_LIMIT: usize = 10;

/// What a docs tool is told to try when this server has no docs to read.
pub const NO_DOCS_SUGGESTION: &str =
    "Read OneUptime's documentation at https://oneuptime.com/docs instead.";

/// Whether this module runs the tool `name` (`isDocsTool`).
pub fn is_docs_tool(name: &str) -> bool {
    DOCS_TOOL_NAMES.contains(&name)
}

/// A section of a docs page: its heading and its anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpDocsSection {
    /// The heading, as plain text.
    pub title: String,
    /// Its anchor on the page.
    pub anchor: String,
}

/// A page a docs search found (`AIDocsSearchHit`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpDocsHit {
    /// Its path under `/docs/`, e.g. `monitor/website-monitor`.
    pub page: String,
    /// Its title, in the language searched.
    pub title: String,
    /// Its nav group, in the language searched.
    pub group: String,
    /// Its first paragraph.
    pub summary: String,
    /// The section that matched best, when one did.
    pub section: Option<McpDocsSection>,
}

/// A docs page, read whole (`AIDocsPage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpDocsPage {
    /// Its path under `/docs/`.
    pub page: String,
    /// Its title, in the language asked for.
    pub title: String,
    /// Its nav group, in the language asked for.
    pub group: String,
    /// The language of the copy read: English for a page not translated yet.
    pub language: String,
    /// Its Markdown, without its title line, its placeholders filled in.
    pub markdown: String,
    /// Its h2 and h3 headings.
    pub sections: Vec<McpDocsSection>,
}

/// The docs the docs tools read (`AIDocsReader`).
#[async_trait]
pub trait McpDocsReader: Send + Sync + fmt::Debug {
    /// The pages of `language` (English for a language the docs do not have) that answer
    /// `query` best, at most `limit`; an error when the docs could not be read.
    async fn search(
        &self,
        query: &str,
        language: &str,
        limit: usize,
    ) -> Result<Vec<McpDocsHit>, String>;

    /// The page `page` names, in `language` where it is translated and in English where not;
    /// `None` for a page the docs' nav does not list.
    async fn read_page(&self, page: &str, language: &str) -> Result<Option<McpDocsPage>, String>;
}

fn tool(name: &str, title: &str, description: &str, input_schema: Value) -> McpToolDescriptor {
    McpToolDescriptor {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema,
        // readOnlyToolAnnotations(): it reads this server's own docs.
        annotations: ToolAnnotations {
            title: title.to_owned(),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: false,
            open_world_hint: false,
        },
        access: McpToolAccess::Public,
        operation: McpOperation::Custom,
        table_name: None,
        crud_api_path: None,
        required_permissions: Vec::new(),
        readable_columns: Vec::new(),
        is_analytics: false,
    }
}

const LANGUAGE_DESCRIPTION: &str = "Optional docs language code (default \"en\").";

/// The two tools, as Node's `generateDocsTools` describes them.
pub fn docs_tool_descriptors() -> Vec<McpToolDescriptor> {
    vec![
        tool(
            SEARCH_DOCS_TOOL_NAME,
            "Search Docs",
            "Search OneUptime's built-in documentation. Returns matching pages, summaries and section links. No authentication required. Follow up with read_docs using a result's page path.",
            json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query, e.g. \"how to set up on-call rotation\" or \"OpenTelemetry logs\".",
                    },
                    "limit": {
                        "type": "number",
                        "description": format!("Maximum results to return (default {DEFAULT_DOCS_SEARCH_LIMIT}, max {MAX_DOCS_SEARCH_LIMIT})."),
                        "minimum": 1,
                        "maximum": MAX_DOCS_SEARCH_LIMIT,
                    },
                    "language": {
                        "type": "string",
                        "description": LANGUAGE_DESCRIPTION,
                    },
                },
                "required": ["query"],
                "additionalProperties": false,
            }),
        ),
        tool(
            READ_DOCS_TOOL_NAME,
            "Read Docs Page",
            "Read a OneUptime documentation page in full Markdown. Pass the page path from search_docs, such as \"introduction/which-one\" or \"ai/mcp-server\". No authentication required.",
            json!({
                "type": "object",
                "properties": {
                    "page": {
                        "type": "string",
                        "description": "Docs page path without leading /docs/, e.g. \"introduction/which-one\" or \"monitor/website-monitor\".",
                    },
                    "language": {
                        "type": "string",
                        "description": LANGUAGE_DESCRIPTION,
                    },
                },
                "required": ["page"],
                "additionalProperties": false,
            }),
        ),
    ]
}

/// JavaScript's white space and line terminators, as `String.prototype.trim` removes them.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{A}' | '\u{B}' | '\u{C}' | '\u{D}' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// What JavaScript's `.` does not match.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `args[key]` when it is a string, trimmed as JavaScript trims; `""` otherwise.
fn trimmed_string<'a>(arguments: &'a Map<String, Value>, key: &str) -> &'a str {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map_or("", |value| value.trim_matches(is_js_space))
}

/// The page a `read_docs` call names, as Node cleaned it before reading it: without a `#`
/// anchor, the leading slashes, a leading `docs/` and a closing `.md`.
pub fn clean_docs_page_argument(raw: &str) -> String {
    // `.replace(/#.*$/, "")`: from the first `#` that no line's end follows.
    let without_anchor = raw
        .char_indices()
        .filter(|(_, c)| *c == '#')
        .map(|(at, _)| at)
        .find(|&at| !raw[at..].contains(is_line_terminator))
        .map_or(raw, |at| &raw[..at]);
    let page = without_anchor.trim_start_matches('/');
    let page = match page.get(..5) {
        Some(head) if head.eq_ignore_ascii_case("docs/") => &page[5..],
        _ => page,
    };
    let page = match page.len().checked_sub(3).and_then(|at| page.get(at..)) {
        Some(tail) if tail.eq_ignore_ascii_case(".md") => &page[..page.len() - 3],
        _ => page,
    };
    page.to_owned()
}

/// How many pages a `search_docs` call asks for, as Node read `limit`: a finite number, rounded
/// down, from 1 to [`MAX_DOCS_SEARCH_LIMIT`]; [`DEFAULT_DOCS_SEARCH_LIMIT`] otherwise.
pub fn docs_search_limit(arguments: &Map<String, Value>) -> usize {
    let requested = arguments
        .get("limit")
        .and_then(Value::as_f64)
        .filter(|limit| limit.is_finite())
        .map_or(DEFAULT_DOCS_SEARCH_LIMIT as f64, f64::floor);
    requested.clamp(1.0, MAX_DOCS_SEARCH_LIMIT as f64) as usize
}

fn section_json(section: &McpDocsSection) -> Value {
    json!({ "title": section.title, "anchor": section.anchor })
}

fn no_docs(name: &str) -> String {
    let done = if name == SEARCH_DOCS_TOOL_NAME {
        "Nothing was searched."
    } else {
        "Nothing was read."
    };
    format!("This OneUptime server has no docs to read: its docs were not found when it started. {done}")
}

/// Runs the docs tool `name` with `reader` (`handleDocsTool`): `None` for a tool of another
/// module. An answer Node gave as `success: false` - no query, no page, a page not found - is
/// the tool's answer; a server without docs, or docs that could not be read, fail the call.
pub async fn run_docs_tool(
    reader: Option<&dyn McpDocsReader>,
    name: &str,
    arguments: &Map<String, Value>,
) -> Option<Result<Value, String>> {
    if !is_docs_tool(name) {
        return None;
    }
    let Some(reader) = reader else {
        return Some(Err(no_docs(name)));
    };
    let language = match trimmed_string(arguments, "language") {
        "" => "en",
        language => language,
    };
    Some(if name == SEARCH_DOCS_TOOL_NAME {
        search(reader, arguments, language).await
    } else {
        read(reader, arguments, language).await
    })
}

async fn search(
    reader: &dyn McpDocsReader,
    arguments: &Map<String, Value>,
    language: &str,
) -> Result<Value, String> {
    let query = trimmed_string(arguments, "query");
    if query.is_empty() {
        return Ok(json!({
            "success": false,
            "error": "A non-empty query string is required.",
        }));
    }
    let hits = reader
        .search(query, language, docs_search_limit(arguments))
        .await?;
    let results: Vec<Value> = hits
        .iter()
        .map(|hit| {
            let mut result = json!({
                "page": hit.page,
                "url": match &hit.section {
                    Some(section) => format!("/docs/{}#{}", hit.page, section.anchor),
                    None => format!("/docs/{}", hit.page),
                },
                "title": hit.title,
                "group": hit.group,
                "summary": hit.summary,
            });
            if let (Some(section), Some(object)) = (&hit.section, result.as_object_mut()) {
                object.insert("section".to_owned(), section_json(section));
            }
            result
        })
        .collect();
    Ok(json!({
        "success": true,
        "query": query,
        "language": language,
        "count": results.len(),
        "results": results,
    }))
}

async fn read(
    reader: &dyn McpDocsReader,
    arguments: &Map<String, Value>,
    language: &str,
) -> Result<Value, String> {
    let raw_page = trimmed_string(arguments, "page");
    if raw_page.is_empty() {
        return Ok(json!({
            "success": false,
            "error": "A docs page path is required, e.g. \"introduction/which-one\". Use search_docs to find page paths.",
        }));
    }
    let page = clean_docs_page_argument(raw_page);
    let Some(doc) = reader.read_page(&page, language).await? else {
        return Ok(json!({
            "success": false,
            "error": format!("Documentation page \"{page}\" was not found. Use search_docs to find valid page paths."),
        }));
    };
    Ok(json!({
        "success": true,
        "page": doc.page,
        "url": format!("/docs/{}", doc.page),
        "title": doc.title,
        "group": doc.group,
        "language": doc.language,
        "sections": doc.sections.iter().map(section_json).collect::<Vec<Value>>(),
        "markdown": doc.markdown,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_cleaned_as_node_cleaned_it() {
        for (raw, page) in [
            ("introduction/which-one", "introduction/which-one"),
            ("/docs/ai/mcp-server.md", "ai/mcp-server"),
            ("//DOCS/ai/mcp-server.MD#tools", "ai/mcp-server"),
            ("ai/mcp-server#a#b", "ai/mcp-server"),
            ("ai/mcp#x\nserver", "ai/mcp#x\nserver"),
            ("docs/docs/x", "docs/x"),
            ("#only", ""),
            (".md", ""),
        ] {
            assert_eq!(clean_docs_page_argument(raw), page, "{raw:?}");
        }
    }

    #[test]
    fn the_limit_is_read_as_node_read_it() {
        let limit = |value: Value| {
            let arguments: Map<String, Value> = [("limit".to_owned(), value)].into_iter().collect();
            docs_search_limit(&arguments)
        };
        assert_eq!(limit(json!(3)), 3);
        assert_eq!(limit(json!(3.9)), 3);
        assert_eq!(limit(json!(0)), 1);
        assert_eq!(limit(json!(-4)), 1);
        assert_eq!(limit(json!(50)), 10);
        assert_eq!(limit(json!("7")), 5);
        assert_eq!(limit(Value::Null), 5);
        assert_eq!(docs_search_limit(&Map::new()), 5);
    }
}

//! `search_docs` and `read_docs`: OneUptime's own docs, as this server has them, for a question
//! about OneUptime itself (Node's `DocsTools.ts`, #6828). The citation of a page that was read
//! opens it, at the section.

use super::executor::{arg_limit, arg_str, json_outcome, PgClickHouseToolExecutor};
use crate::agentic::{ReadDetails, ToolExecutionOutcome};
use crate::ask_ai::page_context::utf16_prefix;
use crate::docs_tool_reads::{
    find_docs_section, installed_docs_tool_reader, normalize_docs_language, DocsSearchHit,
    DocsToolReader, DOCS_UNAVAILABLE_MESSAGE, MAX_DOCS_READ_CHARS,
};
use crate::setup_actions::words::{text as said, Sentence};
use serde_json::{json, Value};
use std::sync::Arc;

/// `outcome` with the words of its citation and what the citation opens.
fn cited(
    outcome: ToolExecutionOutcome,
    label: Sentence,
    target: Option<Value>,
) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        details: Some(ReadDetails::of(label, target)),
        ..outcome
    }
}

/// What the model is told when nothing was read.
fn nothing_read(text: impl Into<String>, label: Sentence) -> ToolExecutionOutcome {
    let outcome = ToolExecutionOutcome {
        success: true,
        text: text.into(),
        row_count: Some(0),
        error_message: None,
        details: None,
    };
    cited(outcome, label, None)
}

/// One page a search found, for the model.
fn found_page(hit: &DocsSearchHit, language: &str) -> Value {
    let mut page = json!({
        "page": hit.page,
        "title": hit.title,
        "group": hit.group,
        "summary": hit.summary,
    });
    if let Some(section) = &hit.section {
        page["bestSection"] = json!(section.title);
        page["anchor"] = json!(section.anchor);
    }
    if hit.language != language {
        page["writtenIn"] = json!(hit.language);
    }
    page
}

impl PgClickHouseToolExecutor {
    fn docs(&self) -> Option<Arc<dyn DocsToolReader>> {
        self.docs_tool_reader
            .clone()
            .or_else(installed_docs_tool_reader)
    }

    /// Finds the pages that fit `query`, each with its best section.
    pub(super) async fn search_docs(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let query = utf16_prefix(arg_str(args, "query").unwrap_or_default(), 300);
        let label = Sentence::of("Docs search: {{query}}", vec![("query", said(&query))]);
        let Some(reader) = self.docs() else {
            return Ok(nothing_read(DOCS_UNAVAILABLE_MESSAGE, label));
        };
        if query.is_empty() {
            return Err("query is required to search OneUptime docs.".to_string());
        }
        let language = normalize_docs_language(arg_str(args, "language"));
        let limit = usize::try_from(arg_limit(args, 6, 10)).unwrap_or(6);
        let hits = reader.search(&query, language, limit).await;
        if hits.is_empty() {
            return Ok(nothing_read(
                format!("No docs page matched \"{query}\". Try other words, or English words, once; if nothing matches, the docs do not cover this."),
                label,
            ));
        }
        let pages: Vec<Value> = hits.iter().map(|hit| found_page(hit, language)).collect();
        let outcome = json_outcome(
            json!({
                "pages": pages,
                "count": hits.len(),
                "next": "Read the page that fits with read_docs (page, and section for the best section) before answering from it.",
            }),
            hits.len(),
        );
        Ok(cited(outcome, label, None))
    }

    /// Reads a page, or one section of it.
    pub(super) async fn read_docs(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let wanted = arg_str(args, "page").unwrap_or_default();
        let label = Sentence::of("Docs: {{page}}", vec![("page", said(wanted))]);
        let Some(reader) = self.docs() else {
            return Ok(nothing_read(DOCS_UNAVAILABLE_MESSAGE, label));
        };
        if wanted.is_empty() {
            return Err("page is required (e.g. 'monitor/website-monitor').".to_string());
        }
        let language = normalize_docs_language(arg_str(args, "language"));
        let Some(page) = reader.read_page(wanted, language).await else {
            let message = format!("There is no docs page \"{wanted}\". Find the page with search_docs, and pass its page exactly as returned.");
            let outcome = json_outcome(
                json!({ "found": false, "page": wanted, "message": message }),
                0,
            );
            return Ok(cited(outcome, label, None));
        };
        let mut content = page.markdown.trim().to_string();
        let mut section = None;
        let mut note = None;
        if let Some(asked_for) = arg_str(args, "section") {
            match find_docs_section(&page, asked_for) {
                Some((found, markdown)) => {
                    section = Some(found);
                    content = markdown;
                }
                None => {
                    note = Some(format!(
                        "This page has no section \"{asked_for}\": the whole page follows."
                    ));
                }
            }
        }
        let read = utf16_prefix(&content, MAX_DOCS_READ_CHARS);
        let is_truncated = read.len() < content.len();
        if is_truncated {
            note = Some("The page is longer than one read: it is cut here. Read the section you need by passing section.".to_string());
        }
        let sections: Vec<Value> = page
            .sections
            .iter()
            .map(|section| json!({ "title": section.title, "anchor": section.anchor }))
            .collect();
        let mut opens = json!({ "page": page.page, "language": page.language });
        let title = ("page", said(&page.title));
        let label = match &section {
            Some(section) => {
                opens["anchor"] = json!(section.anchor);
                Sentence::of(
                    "Docs: {{page}} > {{section}}",
                    vec![title, ("section", said(&section.title))],
                )
            }
            None => Sentence::of("Docs: {{page}}", vec![title]),
        };
        let outcome = json_outcome(
            json!({
                "page": page.page,
                "title": page.title,
                "group": page.group,
                "writtenIn": page.language,
                "section": section.map(|section| section.title),
                "note": note,
                "isTruncated": is_truncated,
                "sections": sections,
                "markdown": read,
            }),
            1,
        );
        let target = json!({ "type": "DocsPage", "params": opens });
        Ok(cited(outcome, label, Some(target)))
    }
}

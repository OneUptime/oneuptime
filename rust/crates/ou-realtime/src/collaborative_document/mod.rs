//! Collaborative postmortem document model, Markdown <-> Document <-> Yjs conversion,
//! block-level three-way merge, and mention extraction.
//!
//! Direct Rust port of OneUptime's `packages/Common/Utils/CollaborativeDocument/`
//! (`DocumentJson.ts`, `MarkdownToDocument.ts`, `DocumentToMarkdown.ts`,
//! `MarkdownTableCell.ts`, `DocumentYjs.ts`) and `PostmortemCollaboration.ts`'s
//! mention attribution/context helpers.

use crate::rooms::{is_object_id, PostmortemDocumentRefusal};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number as JsonNumber, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex};
use uuid::Uuid;
use yrs::block::{
    ItemContent, BLOCK_GC_REF_NUMBER, BLOCK_SKIP_REF_NUMBER, HAS_ORIGIN, HAS_PARENT_SUB,
    HAS_RIGHT_ORIGIN,
};
use yrs::branch::{Branch, BranchPtr};
use yrs::types::text::YChange;
use yrs::types::{Attrs, Delta, TypeRef};
use yrs::updates::decoder::Decode as _;
use yrs::{
    merge_updates_v1, Any, Doc, IdSet, Map as _, MapRef, Number as YrsNumber, Out, ReadTxn,
    StateVector, Text as _, Transact as _, TransactionMut, Update, Xml as _, XmlElementPrelim,
    XmlElementRef, XmlFragment as _, XmlFragmentRef, XmlOut, XmlTextPrelim, XmlTextRef, ID,
};

/// The field of the Yjs document the dashboard's editor writes (`COLLABORATIVE_DOCUMENT_FIELD`).
pub const COLLABORATIVE_DOCUMENT_FIELD: &str = "default";

/// Minimum heading level offered by the editor.
pub const MIN_HEADING_LEVEL: u8 = 1;

/// Maximum heading level offered by the editor.
pub const MAX_HEADING_LEVEL: u8 = 6;

/// Past this many pairs of blocks to compare in LCS diff, the document is written whole.
pub const MAX_BLOCK_COMPARISONS: usize = 4_000_000;

/// How many elements around a quote or a list of a note it is still one in: past them, what is in
/// it stands in what is around it. A table in the last list, and what a page adds there, still
/// fits in `update_reader::MAX_NESTED_ELEMENTS`.
const MAX_ELEMENTS_AROUND: usize = 180;

/// Length of a hashed mark suffix (`"--AbCdEfGh"` = 10 chars).
const HASHED_MARK_SUFFIX_LENGTH: usize = 10;

/// ProseMirror / TipTap node type names used by the postmortem editor.
pub mod node_type {
    /// Root document container (`doc`).
    pub const DOC: &str = "doc";
    /// Paragraph block (`paragraph`).
    pub const PARAGRAPH: &str = "paragraph";
    /// Inline text node (`text`).
    pub const TEXT: &str = "text";
    /// Heading block (`heading`).
    pub const HEADING: &str = "heading";
    /// Blockquote block (`blockquote`).
    pub const BLOCKQUOTE: &str = "blockquote";
    /// Unordered list (`bulletList`).
    pub const BULLET_LIST: &str = "bulletList";
    /// Ordered list (`orderedList`).
    pub const ORDERED_LIST: &str = "orderedList";
    /// Item inside a bullet or ordered list (`listItem`).
    pub const LIST_ITEM: &str = "listItem";
    /// Checklist (`taskList`).
    pub const TASK_LIST: &str = "taskList";
    /// Checkbox item inside a checklist (`taskItem`).
    pub const TASK_ITEM: &str = "taskItem";
    /// Fenced/indented code block (`codeBlock`).
    pub const CODE_BLOCK: &str = "codeBlock";
    /// Horizontal rule (`horizontalRule`).
    pub const HORIZONTAL_RULE: &str = "horizontalRule";
    /// Hard line break (`hardBreak`).
    pub const HARD_BREAK: &str = "hardBreak";
    /// Inline or block image (`image`).
    pub const IMAGE: &str = "image";
    /// Table (`table`).
    pub const TABLE: &str = "table";
    /// Table row (`tableRow`).
    pub const TABLE_ROW: &str = "tableRow";
    /// Table header cell (`tableHeader`).
    pub const TABLE_HEADER: &str = "tableHeader";
    /// Table body cell (`tableCell`).
    pub const TABLE_CELL: &str = "tableCell";
    /// Inline user mention (`mention`).
    pub const MENTION: &str = "mention";
}

/// ProseMirror / TipTap mark type names used by the postmortem editor.
pub mod mark_type {
    /// Bold (`bold`).
    pub const BOLD: &str = "bold";
    /// Italic (`italic`).
    pub const ITALIC: &str = "italic";
    /// Strikethrough (`strike`).
    pub const STRIKE: &str = "strike";
    /// Inline code (`code`).
    pub const CODE: &str = "code";
    /// Hyperlink (`link`).
    pub const LINK: &str = "link";
    /// Underline (`underline`).
    pub const UNDERLINE: &str = "underline";
}

/// Marks published to Markdown, in canonical outermost-first order. The highlight of a comment
/// (`comment`) never is.
const PUBLISHED_MARKS: [&str; 6] = [
    mark_type::LINK,
    mark_type::BOLD,
    mark_type::ITALIC,
    mark_type::STRIKE,
    mark_type::UNDERLINE,
    mark_type::CODE,
];

/// Inline node types (all other node types are treated as block-like).
const INLINE_TYPES: [&str; 4] = [
    node_type::TEXT,
    node_type::HARD_BREAK,
    node_type::MENTION,
    node_type::IMAGE,
];

/// A formatting mark on a text node (`DocumentMark`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentMark {
    /// ProseMirror mark name (e.g. `"bold"`, `"link"`).
    #[serde(rename = "type")]
    pub kind: String,
    /// Optional mark attributes (e.g. `{ "href": "...", "title": "..." }`).
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub attrs: Map<String, Value>,
}

impl DocumentMark {
    /// Creates a mark with no attributes.
    pub fn simple(kind: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            attrs: Map::new(),
        }
    }

    /// Creates a mark with explicit attributes.
    pub fn with_attrs(kind: impl Into<String>, attrs: Map<String, Value>) -> Self {
        Self {
            kind: kind.into(),
            attrs,
        }
    }
}

/// A node in the collaborative rich-text tree (`DocumentNode`, ProseMirror JSON shape).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentNode {
    /// ProseMirror node name (e.g. `"doc"`, `"paragraph"`, `"text"`).
    #[serde(rename = "type")]
    pub kind: String,
    /// Optional node attributes.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub attrs: Map<String, Value>,
    /// Child nodes, if any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<DocumentNode>,
    /// Text payload for `"text"` nodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Formatting marks for `"text"` nodes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<DocumentMark>,
}

impl DocumentNode {
    /// Creates an empty node of `kind`.
    pub fn new(kind: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            attrs: Map::new(),
            content: Vec::new(),
            text: None,
            marks: Vec::new(),
        }
    }

    /// Creates a node of `kind` with children `content`.
    pub fn with_content(kind: impl Into<String>, content: Vec<DocumentNode>) -> Self {
        Self {
            kind: kind.into(),
            attrs: Map::new(),
            content,
            text: None,
            marks: Vec::new(),
        }
    }

    /// Creates a node of `kind` with `attrs` and children `content`.
    pub fn with_attrs_and_content(
        kind: impl Into<String>,
        attrs: Map<String, Value>,
        content: Vec<DocumentNode>,
    ) -> Self {
        Self {
            kind: kind.into(),
            attrs,
            content,
            text: None,
            marks: Vec::new(),
        }
    }
}

/// Creates a root `"doc"` node, ensuring at least one empty paragraph when `content` is empty.
pub fn create_document(content: Vec<DocumentNode>) -> DocumentNode {
    let blocks = if content.is_empty() {
        vec![DocumentNode::new(node_type::PARAGRAPH)]
    } else {
        content
    };
    DocumentNode::with_content(node_type::DOC, blocks)
}

/// Creates a `"text"` node with optional `marks`.
pub fn create_text_node(text: impl Into<String>, marks: Vec<DocumentMark>) -> DocumentNode {
    DocumentNode {
        kind: node_type::TEXT.to_string(),
        attrs: Map::new(),
        content: Vec::new(),
        text: Some(text.into()),
        marks,
    }
}

/// Reads a string attribute from `attrs` (converting JSON numbers to strings, as Node does).
pub fn get_string_attribute(attrs: &Map<String, Value>, name: &str) -> Option<String> {
    match attrs.get(name)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Reads a numeric attribute from `attrs` (parsing finite numeric strings, as Node does).
pub fn get_number_attribute(attrs: &Map<String, Value>, name: &str) -> Option<f64> {
    match attrs.get(name)? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
        }
        _ => None,
    }
}

/// Reads a boolean attribute from `attrs` (`true` or `"true"`).
pub fn get_boolean_attribute(attrs: &Map<String, Value>, name: &str) -> bool {
    match attrs.get(name) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        _ => false,
    }
}

/// Visits every node under (and including) `root` depth-first in document order.
pub fn walk_document<'a>(
    root: &'a DocumentNode,
    mut visit: impl FnMut(&'a DocumentNode, Option<&'a DocumentNode>),
) {
    let mut stack: Vec<(&'a DocumentNode, Option<&'a DocumentNode>)> = vec![(root, None)];
    while let Some((node, parent)) = stack.pop() {
        visit(node, parent);
        for child in node.content.iter().rev() {
            stack.push((child, Some(node)));
        }
    }
}

/// The document's words as plain text (`getDocumentPlainText`): blocks on lines of their own,
/// a mention as `"@Name"`, an image as its alt text.
pub fn get_document_plain_text(node: &DocumentNode) -> String {
    fn finish_line(lines: &mut Vec<String>, line: &mut String) {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            lines.push(trimmed.to_string());
        }
        line.clear();
    }

    fn read(current: &DocumentNode, lines: &mut Vec<String>, line: &mut String) {
        match current.kind.as_str() {
            node_type::TEXT => {
                if let Some(t) = &current.text {
                    line.push_str(t);
                }
                return;
            }
            node_type::HARD_BREAK => {
                finish_line(lines, line);
                return;
            }
            node_type::MENTION => {
                let label = get_string_attribute(&current.attrs, "label")
                    .filter(|s| !s.is_empty())
                    .or_else(|| get_string_attribute(&current.attrs, "id"))
                    .unwrap_or_default();
                if !label.is_empty() {
                    line.push('@');
                    line.push_str(&label);
                }
                return;
            }
            node_type::IMAGE => {
                if let Some(alt) = get_string_attribute(&current.attrs, "alt") {
                    line.push_str(&alt);
                }
                return;
            }
            _ => {}
        }

        let is_block = current.kind != node_type::DOC && current.kind != node_type::TEXT;
        for child in &current.content {
            read(child, lines, line);
        }
        if is_block {
            finish_line(lines, line);
        }
    }

    let mut lines = Vec::new();
    let mut line = String::new();
    read(node, &mut lines, &mut line);
    finish_line(&mut lines, &mut line);
    lines.join("\n")
}

/// Whether the document holds nothing a reader would see (`isDocumentEmpty`).
pub fn is_document_empty(node: &DocumentNode) -> bool {
    let mut has_content = false;
    walk_document(node, |current, _| {
        if has_content {
            return;
        }
        let is_non_empty_text = current.kind == node_type::TEXT
            && current
                .text
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty());
        if is_non_empty_text
            || matches!(
                current.kind.as_str(),
                node_type::IMAGE
                    | node_type::MENTION
                    | node_type::HORIZONTAL_RULE
                    | node_type::TABLE
            )
        {
            has_content = true;
        }
    });
    !has_content
}

// ============================================================================
// Markdown -> Document (`MarkdownToDocument.ts`)
// ============================================================================

fn mark_rank(mark: &DocumentMark) -> usize {
    PUBLISHED_MARKS
        .iter()
        .position(|&name| name == mark.kind)
        .unwrap_or(PUBLISHED_MARKS.len())
}

fn is_same_mark_exact(a: &DocumentMark, b: &DocumentMark) -> bool {
    a.kind == b.kind && a.attrs == b.attrs
}

fn is_same_mark_set(a: &[DocumentMark], b: &[DocumentMark]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(x, y)| is_same_mark_exact(x, y))
}

/// Adds `mark` once to `marks`, keeping canonical outermost-first order (`addMark`).
pub fn add_mark(marks: &[DocumentMark], mark: DocumentMark) -> Vec<DocumentMark> {
    if marks.iter().any(|existing| existing.kind == mark.kind) {
        return marks.to_vec();
    }
    let mut next = marks.to_vec();
    next.push(mark);
    next.sort_by_key(mark_rank);
    next
}

fn with_code_alone(marks: Vec<DocumentMark>) -> Vec<DocumentMark> {
    if marks.iter().any(|m| m.kind == mark_type::CODE) {
        vec![DocumentMark::simple(mark_type::CODE)]
    } else {
        marks
    }
}

/// Joins adjacent text nodes carrying identical marks into one, dropping empty text nodes.
fn join_text_nodes(nodes: Vec<DocumentNode>) -> Vec<DocumentNode> {
    let mut joined: Vec<DocumentNode> = Vec::with_capacity(nodes.len());
    for node in nodes {
        if node.kind == node_type::TEXT && node.text.as_deref().unwrap_or_default().is_empty() {
            continue;
        }
        if let Some(prev) = joined.last_mut() {
            if prev.kind == node_type::TEXT
                && node.kind == node_type::TEXT
                && is_same_mark_set(&prev.marks, &node.marks)
            {
                let prev_text = prev.text.get_or_insert_with(String::new);
                if let Some(next_text) = &node.text {
                    prev_text.push_str(next_text);
                }
                continue;
            }
        }
        joined.push(node);
    }
    joined
}

/// Turns soft line breaks inside a text span into single spaces, trimming surrounding spaces.
fn soft_breaks_as_spaces(text: &str) -> String {
    if !text.contains('\n') {
        return text.to_string();
    }
    let parts: Vec<&str> = text.split('\n').collect();
    let last = parts.len().saturating_sub(1);
    let mut out = String::with_capacity(text.len());
    for (index, part) in parts.iter().enumerate() {
        let mut slice = *part;
        if index > 0 {
            slice = slice.trim_start();
        }
        if index < last {
            slice = slice.trim_end();
        }
        if index > 0 {
            out.push(' ');
        }
        out.push_str(slice);
    }
    out
}

/// Splits plain text into plain runs and GFM bare-URL autolink runs (`http://` / `https://`)
/// in a single linear pass with no regular expressions.
fn emit_text_with_bare_urls(
    text: &str,
    marks: &[DocumentMark],
    in_link: bool,
    out: &mut Vec<DocumentNode>,
) {
    if text.is_empty() {
        return;
    }
    if in_link || (!text.contains("http://") && !text.contains("https://")) {
        out.push(create_text_node(text, marks.to_vec()));
        return;
    }

    let bytes = text.as_bytes();
    let mut cursor = 0usize;
    let mut scan = 0usize;

    while scan < bytes.len() {
        let rest = &text[scan..];
        let scheme_len = if rest.starts_with("https://") {
            8
        } else if rest.starts_with("http://") {
            7
        } else {
            let next_char_len = rest.chars().next().map_or(1, char::len_utf8);
            scan += next_char_len;
            continue;
        };

        // GFM autolink boundary: start of text, whitespace, or opening delimiter.
        let valid_before = scan == 0
            || text[..scan].chars().next_back().is_some_and(|ch| {
                ch.is_whitespace() || matches!(ch, '(' | '[' | '*' | '_' | '~' | '\'')
            });
        if !valid_before {
            scan += scheme_len;
            continue;
        }

        // Consume URL characters until whitespace or `<`.
        let mut end = scan + scheme_len;
        while end < bytes.len() {
            let Some(ch) = text[end..].chars().next() else {
                break;
            };
            if ch.is_whitespace() || ch == '<' {
                break;
            }
            end += ch.len_utf8();
        }

        // Strip trailing punctuation per GFM extended autolink rules.
        let mut url_end = end;
        loop {
            let candidate = &text[scan..url_end];
            let Some(last) = candidate.chars().next_back() else {
                break;
            };
            if matches!(
                last,
                '?' | '!' | '.' | ',' | ':' | '*' | '_' | '~' | '\'' | '"'
            ) {
                url_end -= last.len_utf8();
                continue;
            }
            if last == ')' {
                let opens = candidate.chars().filter(|&c| c == '(').count();
                let closes = candidate.chars().filter(|&c| c == ')').count();
                if closes > opens {
                    url_end -= 1;
                    continue;
                }
            }
            break;
        }

        // Must have at least a host after `http(s)://`.
        let host_part = &text[scan + scheme_len..url_end];
        if host_part.is_empty() || host_part.starts_with('/') {
            scan += scheme_len;
            continue;
        }

        if scan > cursor {
            out.push(create_text_node(&text[cursor..scan], marks.to_vec()));
        }

        let url = &text[scan..url_end];
        let mut attrs = Map::new();
        attrs.insert("href".to_string(), Value::String(url.to_string()));
        let link_marks = add_mark(marks, DocumentMark::with_attrs(mark_type::LINK, attrs));
        out.push(create_text_node(url, with_code_alone(link_marks)));

        cursor = url_end;
        scan = url_end;
    }

    if cursor < text.len() {
        out.push(create_text_node(&text[cursor..], marks.to_vec()));
    }
}

fn paragraph_node(content: Vec<DocumentNode>) -> DocumentNode {
    DocumentNode::with_content(node_type::PARAGRAPH, content)
}

fn text_paragraph(text: &str) -> DocumentNode {
    let content = if text.is_empty() {
        Vec::new()
    } else {
        vec![create_text_node(text, Vec::new())]
    };
    paragraph_node(content)
}

fn starting_with_paragraph(mut blocks: Vec<DocumentNode>) -> Vec<DocumentNode> {
    if blocks
        .first()
        .is_some_and(|block| block.kind == node_type::PARAGRAPH)
    {
        return blocks;
    }
    blocks.insert(0, paragraph_node(Vec::new()));
    blocks
}

fn at_least_one_block(blocks: Vec<DocumentNode>) -> Vec<DocumentNode> {
    if blocks.is_empty() {
        vec![paragraph_node(Vec::new())]
    } else {
        blocks
    }
}

fn with_checkbox_text(mut blocks: Vec<DocumentNode>, is_checked: bool) -> Vec<DocumentNode> {
    let prefix = if is_checked { "[x] " } else { "[ ] " };
    if let Some(first) = blocks.first_mut() {
        let mut content = Vec::with_capacity(first.content.len() + 1);
        content.push(create_text_node(prefix, Vec::new()));
        content.append(&mut first.content);
        first.content = join_text_nodes(content);
    }
    blocks
}

struct ParsedListItem {
    task: Option<bool>,
    blocks: Vec<DocumentNode>,
}

enum ParseFrame {
    Doc {
        blocks: Vec<DocumentNode>,
    },
    Paragraph {
        inlines: Vec<DocumentNode>,
    },
    Heading {
        level: u8,
        inlines: Vec<DocumentNode>,
    },
    Blockquote {
        blocks: Vec<DocumentNode>,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<ParsedListItem>,
    },
    ListItem {
        task: Option<bool>,
        blocks: Vec<DocumentNode>,
        pending_inlines: Vec<DocumentNode>,
    },
    CodeBlock {
        language: Option<String>,
        text: String,
    },
    HtmlBlock {
        raw: String,
    },
    Table {
        rows: Vec<DocumentNode>,
    },
    TableHead {
        cells: Vec<DocumentNode>,
    },
    TableRow {
        cells: Vec<DocumentNode>,
    },
    TableCell {
        is_header: bool,
        inlines: Vec<DocumentNode>,
    },
    Image {
        src: String,
        title: String,
        alt: String,
    },
}

struct MarkdownBuilder {
    /// The document, then every element around what is being read.
    stack: Vec<ParseFrame>,
    marks_stack: Vec<DocumentMark>,
    extra_marks: Vec<DocumentMark>,
}

impl MarkdownBuilder {
    fn new() -> Self {
        Self {
            stack: vec![ParseFrame::Doc { blocks: Vec::new() }],
            marks_stack: Vec::new(),
            extra_marks: Vec::new(),
        }
    }

    fn current_marks(&self) -> Vec<DocumentMark> {
        let mut result: Vec<DocumentMark> = Vec::new();
        for mark in &self.marks_stack {
            result = add_mark(&result, mark.clone());
        }
        for mark in &self.extra_marks {
            result = add_mark(&result, mark.clone());
        }
        with_code_alone(result)
    }

    fn in_link(&self) -> bool {
        self.marks_stack
            .iter()
            .any(|mark| mark.kind == mark_type::LINK)
    }

    fn flush_item_inlines_if_top(&mut self) {
        if let Some(ParseFrame::ListItem {
            blocks,
            pending_inlines,
            ..
        }) = self.stack.last_mut()
        {
            if !pending_inlines.is_empty() {
                let inlines = std::mem::take(pending_inlines);
                blocks.push(paragraph_node(join_text_nodes(inlines)));
            }
        }
    }

    fn push_block(&mut self, block: DocumentNode) {
        self.flush_item_inlines_if_top();
        if let Some(
            ParseFrame::Doc { blocks }
            | ParseFrame::Blockquote { blocks }
            | ParseFrame::ListItem { blocks, .. },
        ) = self.stack.last_mut()
        {
            blocks.push(block);
        }
    }

    /// Whether the quote or list that just ended is in as many elements as a document may nest:
    /// what is in it goes where it would stand.
    fn is_nested_too_deeply(&self) -> bool {
        self.stack.len() > MAX_ELEMENTS_AROUND
    }

    fn push_blocks(&mut self, blocks: Vec<DocumentNode>) {
        for block in blocks {
            self.push_block(block);
        }
    }

    fn push_inline(&mut self, node: DocumentNode) {
        if let Some(
            ParseFrame::Paragraph { inlines }
            | ParseFrame::Heading { inlines, .. }
            | ParseFrame::TableCell { inlines, .. }
            | ParseFrame::ListItem {
                pending_inlines: inlines,
                ..
            },
        ) = self.stack.last_mut()
        {
            inlines.push(node);
        }
    }

    fn push_text(&mut self, raw: &str) {
        if let Some(ParseFrame::CodeBlock { text, .. }) = self.stack.last_mut() {
            text.push_str(raw);
            return;
        }
        if let Some(ParseFrame::Image { alt, .. }) = self.stack.last_mut() {
            alt.push_str(raw);
            return;
        }
        if let Some(ParseFrame::HtmlBlock { raw: buf }) = self.stack.last_mut() {
            buf.push_str(raw);
            return;
        }
        let cleaned = soft_breaks_as_spaces(raw);
        let marks = self.current_marks();
        let in_link = self.in_link();
        let mut nodes = Vec::new();
        emit_text_with_bare_urls(&cleaned, &marks, in_link, &mut nodes);
        for node in nodes {
            self.push_inline(node);
        }
    }

    fn finish_list(ordered: bool, start: u64, items: Vec<ParsedListItem>) -> DocumentNode {
        let is_checklist = !items.is_empty() && items.iter().all(|item| item.task.is_some());
        if is_checklist {
            let content = items
                .into_iter()
                .map(|item| {
                    let mut attrs = Map::new();
                    attrs.insert(
                        "checked".to_string(),
                        Value::Bool(item.task.unwrap_or(false)),
                    );
                    DocumentNode::with_attrs_and_content(
                        node_type::TASK_ITEM,
                        attrs,
                        starting_with_paragraph(item.blocks),
                    )
                })
                .collect();
            return DocumentNode::with_content(node_type::TASK_LIST, content);
        }

        let content = items
            .into_iter()
            .map(|item| {
                let blocks = starting_with_paragraph(item.blocks);
                let blocks = match item.task {
                    Some(checked) => with_checkbox_text(blocks, checked),
                    None => blocks,
                };
                DocumentNode::with_content(node_type::LIST_ITEM, blocks)
            })
            .collect();

        if ordered {
            let mut attrs = Map::new();
            attrs.insert("start".to_string(), Value::Number(JsonNumber::from(start)));
            DocumentNode::with_attrs_and_content(node_type::ORDERED_LIST, attrs, content)
        } else {
            DocumentNode::with_content(node_type::BULLET_LIST, content)
        }
    }

    fn handle_event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.handle_start_tag(tag),
            Event::End(tag_end) => self.handle_end_tag(tag_end),
            Event::Text(s) => {
                self.push_text(s.as_ref());
            }
            Event::Code(s) => {
                if let Some(ParseFrame::Image { alt, .. }) = self.stack.last_mut() {
                    alt.push_str(s.as_ref());
                    return;
                }
                self.push_inline(create_text_node(
                    soft_breaks_as_spaces(s.as_ref()),
                    vec![DocumentMark::simple(mark_type::CODE)],
                ));
            }
            Event::SoftBreak => {
                if let Some(ParseFrame::Image { alt, .. }) = self.stack.last_mut() {
                    alt.push(' ');
                    return;
                }
                if let Some(ParseFrame::CodeBlock { text, .. }) = self.stack.last_mut() {
                    text.push('\n');
                    return;
                }
                let marks = self.current_marks();
                self.push_inline(create_text_node(" ", marks));
            }
            Event::HardBreak => {
                if let Some(ParseFrame::Image { alt, .. }) = self.stack.last_mut() {
                    alt.push(' ');
                    return;
                }
                self.push_inline(DocumentNode::new(node_type::HARD_BREAK));
            }
            Event::Rule => {
                self.push_block(DocumentNode::new(node_type::HORIZONTAL_RULE));
            }
            Event::TaskListMarker(checked) => {
                for frame in self.stack.iter_mut().rev() {
                    if let ParseFrame::ListItem { task, .. } = frame {
                        if task.is_none() {
                            *task = Some(checked);
                        }
                        break;
                    }
                }
            }
            Event::Html(raw) => {
                if let Some(ParseFrame::HtmlBlock { raw: buf }) = self.stack.last_mut() {
                    buf.push_str(raw.as_ref());
                } else {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        self.push_block(text_paragraph(trimmed));
                    }
                }
            }
            Event::InlineHtml(raw) => {
                if let Some(ParseFrame::Image { alt, .. }) = self.stack.last_mut() {
                    alt.push_str(raw.as_ref());
                    return;
                }
                let tag = raw.trim().to_ascii_lowercase();
                if tag == "<u>" {
                    self.extra_marks
                        .push(DocumentMark::simple(mark_type::UNDERLINE));
                } else if tag == "</u>" {
                    self.extra_marks
                        .retain(|mark| mark.kind != mark_type::UNDERLINE);
                } else if matches!(tag.as_str(), "<br>" | "<br/>" | "<br />") {
                    self.push_inline(DocumentNode::new(node_type::HARD_BREAK));
                } else {
                    let marks = self.current_marks();
                    self.push_inline(create_text_node(raw.as_ref(), marks));
                }
            }
            _ => {}
        }
    }

    fn handle_start_tag(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                self.flush_item_inlines_if_top();
                self.extra_marks.clear();
                self.stack.push(ParseFrame::Paragraph {
                    inlines: Vec::new(),
                });
            }
            Tag::Heading { level, .. } => {
                self.flush_item_inlines_if_top();
                self.extra_marks.clear();
                let depth = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                self.stack.push(ParseFrame::Heading {
                    level: depth,
                    inlines: Vec::new(),
                });
            }
            Tag::BlockQuote(_) => {
                self.flush_item_inlines_if_top();
                self.stack
                    .push(ParseFrame::Blockquote { blocks: Vec::new() });
            }
            Tag::List(start) => {
                self.flush_item_inlines_if_top();
                self.stack.push(ParseFrame::List {
                    ordered: start.is_some(),
                    start: start.unwrap_or(1),
                    items: Vec::new(),
                });
            }
            Tag::Item => {
                self.extra_marks.clear();
                self.stack.push(ParseFrame::ListItem {
                    task: None,
                    blocks: Vec::new(),
                    pending_inlines: Vec::new(),
                });
            }
            Tag::CodeBlock(kind) => {
                self.flush_item_inlines_if_top();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    CodeBlockKind::Indented => None,
                };
                self.stack.push(ParseFrame::CodeBlock {
                    language,
                    text: String::new(),
                });
            }
            Tag::HtmlBlock => {
                self.flush_item_inlines_if_top();
                self.stack
                    .push(ParseFrame::HtmlBlock { raw: String::new() });
            }
            Tag::Table(_) => {
                self.flush_item_inlines_if_top();
                self.stack.push(ParseFrame::Table { rows: Vec::new() });
            }
            Tag::TableHead => {
                self.stack.push(ParseFrame::TableHead { cells: Vec::new() });
            }
            Tag::TableRow => {
                self.stack.push(ParseFrame::TableRow { cells: Vec::new() });
            }
            Tag::TableCell => {
                self.extra_marks.clear();
                let is_header = matches!(self.stack.last(), Some(ParseFrame::TableHead { .. }));
                self.stack.push(ParseFrame::TableCell {
                    is_header,
                    inlines: Vec::new(),
                });
            }
            Tag::Strong => {
                self.marks_stack.push(DocumentMark::simple(mark_type::BOLD));
            }
            Tag::Emphasis => {
                self.marks_stack
                    .push(DocumentMark::simple(mark_type::ITALIC));
            }
            Tag::Strikethrough => {
                self.marks_stack
                    .push(DocumentMark::simple(mark_type::STRIKE));
            }
            Tag::Link {
                dest_url, title, ..
            } => {
                let mut attrs = Map::new();
                attrs.insert("href".to_string(), Value::String(dest_url.into_string()));
                if !title.is_empty() {
                    attrs.insert("title".to_string(), Value::String(title.into_string()));
                }
                self.marks_stack
                    .push(DocumentMark::with_attrs(mark_type::LINK, attrs));
            }
            Tag::Image {
                dest_url, title, ..
            } => {
                self.stack.push(ParseFrame::Image {
                    src: dest_url.into_string(),
                    title: title.into_string(),
                    alt: String::new(),
                });
            }
            _ => {}
        }
    }

    fn handle_end_tag(&mut self, tag_end: TagEnd) {
        match tag_end {
            TagEnd::Paragraph => {
                self.extra_marks.clear();
                if let Some(ParseFrame::Paragraph { inlines }) = self.stack.pop() {
                    self.push_block(paragraph_node(join_text_nodes(inlines)));
                }
            }
            TagEnd::Heading(_) => {
                self.extra_marks.clear();
                if let Some(ParseFrame::Heading { level, inlines }) = self.stack.pop() {
                    let clamped = level.clamp(MIN_HEADING_LEVEL, MAX_HEADING_LEVEL);
                    let mut attrs = Map::new();
                    attrs.insert(
                        "level".to_string(),
                        Value::Number(JsonNumber::from(clamped)),
                    );
                    self.push_block(DocumentNode::with_attrs_and_content(
                        node_type::HEADING,
                        attrs,
                        join_text_nodes(inlines),
                    ));
                }
            }
            TagEnd::BlockQuote(_) => {
                if let Some(ParseFrame::Blockquote { blocks }) = self.stack.pop() {
                    if self.is_nested_too_deeply() {
                        return self.push_blocks(blocks);
                    }
                    self.push_block(DocumentNode::with_content(
                        node_type::BLOCKQUOTE,
                        at_least_one_block(blocks),
                    ));
                }
            }
            TagEnd::List(_) => {
                if let Some(ParseFrame::List {
                    ordered,
                    start,
                    items,
                }) = self.stack.pop()
                {
                    if self.is_nested_too_deeply() {
                        for item in items {
                            self.push_blocks(match item.task {
                                Some(checked) => with_checkbox_text(
                                    starting_with_paragraph(item.blocks),
                                    checked,
                                ),
                                None => item.blocks,
                            });
                        }
                        return;
                    }
                    self.push_block(Self::finish_list(ordered, start, items));
                }
            }
            TagEnd::Item => {
                self.extra_marks.clear();
                if let Some(ParseFrame::ListItem {
                    task,
                    mut blocks,
                    pending_inlines,
                }) = self.stack.pop()
                {
                    if !pending_inlines.is_empty() {
                        blocks.push(paragraph_node(join_text_nodes(pending_inlines)));
                    }
                    if let Some(ParseFrame::List { items, .. }) = self.stack.last_mut() {
                        items.push(ParsedListItem { task, blocks });
                    }
                }
            }
            TagEnd::CodeBlock => {
                if let Some(ParseFrame::CodeBlock { language, mut text }) = self.stack.pop() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    let mut attrs = Map::new();
                    attrs.insert(
                        "language".to_string(),
                        language.map(Value::String).unwrap_or(Value::Null),
                    );
                    let content = if text.is_empty() {
                        Vec::new()
                    } else {
                        vec![create_text_node(text, Vec::new())]
                    };
                    self.push_block(DocumentNode::with_attrs_and_content(
                        node_type::CODE_BLOCK,
                        attrs,
                        content,
                    ));
                }
            }
            TagEnd::HtmlBlock => {
                if let Some(ParseFrame::HtmlBlock { raw }) = self.stack.pop() {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        self.push_block(text_paragraph(trimmed));
                    }
                }
            }
            TagEnd::Table => {
                if let Some(ParseFrame::Table { rows }) = self.stack.pop() {
                    self.push_block(DocumentNode::with_content(node_type::TABLE, rows));
                }
            }
            TagEnd::TableHead => {
                if let Some(ParseFrame::TableHead { cells }) = self.stack.pop() {
                    if let Some(ParseFrame::Table { rows }) = self.stack.last_mut() {
                        rows.push(DocumentNode::with_content(node_type::TABLE_ROW, cells));
                    }
                }
            }
            TagEnd::TableRow => {
                if let Some(ParseFrame::TableRow { cells }) = self.stack.pop() {
                    if let Some(ParseFrame::Table { rows }) = self.stack.last_mut() {
                        rows.push(DocumentNode::with_content(node_type::TABLE_ROW, cells));
                    }
                }
            }
            TagEnd::TableCell => {
                self.extra_marks.clear();
                if let Some(ParseFrame::TableCell { is_header, inlines }) = self.stack.pop() {
                    let kind = if is_header {
                        node_type::TABLE_HEADER
                    } else {
                        node_type::TABLE_CELL
                    };
                    let mut attrs = Map::new();
                    attrs.insert("colspan".to_string(), Value::Number(JsonNumber::from(1)));
                    attrs.insert("rowspan".to_string(), Value::Number(JsonNumber::from(1)));
                    let cell = DocumentNode::with_attrs_and_content(
                        kind,
                        attrs,
                        vec![paragraph_node(join_text_nodes(inlines))],
                    );
                    match self.stack.last_mut() {
                        Some(ParseFrame::TableHead { cells })
                        | Some(ParseFrame::TableRow { cells }) => cells.push(cell),
                        _ => {}
                    }
                }
            }
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link => {
                let _ = self.marks_stack.pop();
            }
            TagEnd::Image => {
                if let Some(ParseFrame::Image { src, title, alt }) = self.stack.pop() {
                    let mut attrs = Map::new();
                    attrs.insert("src".to_string(), Value::String(src));
                    attrs.insert("alt".to_string(), Value::String(alt));
                    if !title.is_empty() {
                        attrs.insert("title".to_string(), Value::String(title));
                    }
                    self.push_inline(DocumentNode::with_attrs_and_content(
                        node_type::IMAGE,
                        attrs,
                        Vec::new(),
                    ));
                }
            }
            _ => {}
        }
    }

    fn finish(self) -> DocumentNode {
        if let Some(ParseFrame::Doc { blocks }) = self.stack.into_iter().next() {
            create_document(blocks)
        } else {
            create_document(Vec::new())
        }
    }
}

/// Parses Markdown (CommonMark + GFM tables, strikethrough, tasklists, bare-URL autolinks)
/// into the collaborative editor's [`DocumentNode`] tree (`markdownToDocument`).
pub fn markdown_to_document(markdown: &str) -> DocumentNode {
    let normalized = normalize_line_endings(markdown);
    if normalized.trim().is_empty() {
        return create_document(Vec::new());
    }

    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(&normalized, options);
    let mut builder = MarkdownBuilder::new();
    for event in parser {
        builder.handle_event(event);
    }
    builder.finish()
}

fn normalize_line_endings(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

mod to_markdown;
mod update_reader;
mod ydoc_and_mentions;

pub use to_markdown::{
    document_to_markdown, escape_inline_text, escape_line_start, markdown_table_cell, write_inline,
    write_inline_code,
};
pub(crate) use update_reader::{check_document, check_state_vector, check_update};
#[cfg(any(test, feature = "testkit"))]
pub use ydoc_and_mentions::apply_markdown_to_ydoc;
pub use ydoc_and_mentions::{
    apply_document_to_y_fragment, create_ydoc_from_markdown, create_ydoc_from_state,
    encode_ydoc_state, get_mention_context, get_mentioned_ids, get_mentioned_ids_from_state,
    get_mentioned_ids_inserted_by, group_mentions_by_author, mark_name_from_attribute,
    merge_markdown_into_y_fragment, merge_note_into_state, rebase_editing_started_markdown,
    to_mentioned_by_user_ids_json, ydoc_to_document, ydoc_to_markdown, yfragment_to_document,
    MergedPostmortemNote, PostmortemMentionsByAuthor,
};

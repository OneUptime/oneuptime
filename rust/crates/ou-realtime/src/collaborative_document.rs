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
use yrs::encoding::read::Read as _;
use yrs::types::text::YChange;
use yrs::types::{Attrs, Delta, TypeRef};
use yrs::updates::decoder::{Decode as _, Decoder as _, DecoderV1};
use yrs::{
    merge_updates_v1, Any, Doc, IdSet, Number as YrsNumber, Out, ReadTxn, StateVector, Text as _,
    Transact as _, TransactionMut, Update, Xml as _, XmlElementPrelim, XmlElementRef,
    XmlFragment as _, XmlFragmentRef, XmlOut, XmlTextPrelim, XmlTextRef, ID,
};

/// The field of the Yjs document the dashboard's editor writes (`COLLABORATIVE_DOCUMENT_FIELD`).
pub const COLLABORATIVE_DOCUMENT_FIELD: &str = "default";

/// Minimum heading level offered by the editor.
pub const MIN_HEADING_LEVEL: u8 = 1;

/// Maximum heading level offered by the editor.
pub const MAX_HEADING_LEVEL: u8 = 6;

/// Past this many pairs of blocks to compare in LCS diff, the document is written whole.
pub const MAX_BLOCK_COMPARISONS: usize = 4_000_000;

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
    /// Comment highlight (`comment`), never serialized to Markdown.
    pub const COMMENT: &str = "comment";
}

/// Marks published to Markdown, in canonical outermost-first order.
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
            Event::Start(tag) => match tag {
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
            },
            Event::End(tag_end) => match tag_end {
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
            },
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

// ============================================================================
// Document -> Markdown (`DocumentToMarkdown.ts` + `MarkdownTableCell.ts`)
// ============================================================================

/// Escapes a Markdown string for placement inside one GitHub-style table cell
/// (`markdownTableCell`), linear time with no regular expressions.
pub fn markdown_table_cell(markdown: &str) -> String {
    let bytes = markdown.as_bytes();
    let mut written = String::with_capacity(markdown.len());
    let mut pending = 0usize;
    let mut backslashes = 0usize;
    let mut index = 0usize;

    while index < bytes.len() {
        match bytes[index] {
            b'\\' => {
                backslashes += 1;
                index += 1;
            }
            b'|' => {
                if backslashes.is_multiple_of(2) {
                    written.push_str(&markdown[pending..index]);
                    written.push_str("\\|");
                    pending = index + 1;
                }
                backslashes = 0;
                index += 1;
            }
            b'\n' | b'\r' => {
                written.push_str(&markdown[pending..index]);
                written.push(' ');
                if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
                    index += 2;
                } else {
                    index += 1;
                }
                pending = index;
                backslashes = 0;
            }
            _ => {
                backslashes = 0;
                index += 1;
            }
        }
    }

    written.push_str(&markdown[pending..]);
    if backslashes % 2 == 1 {
        written.push('\\');
    }
    written
}

fn is_same_published_mark(a: &DocumentMark, b: &DocumentMark) -> bool {
    if a.kind != b.kind {
        return false;
    }
    if a.kind != mark_type::LINK {
        return true;
    }
    get_string_attribute(&a.attrs, "href") == get_string_attribute(&b.attrs, "href")
        && get_string_attribute(&a.attrs, "title").unwrap_or_default()
            == get_string_attribute(&b.attrs, "title").unwrap_or_default()
}

fn has_published_mark(marks: &[DocumentMark], mark: &DocumentMark) -> bool {
    marks
        .iter()
        .any(|candidate| is_same_published_mark(candidate, mark))
}

fn published_marks(node: &DocumentNode) -> Vec<DocumentMark> {
    let marks: Vec<DocumentMark> = node
        .marks
        .iter()
        .filter(|mark| {
            if !PUBLISHED_MARKS.contains(&mark.kind.as_str()) {
                return false;
            }
            mark.kind != mark_type::LINK
                || get_string_attribute(&mark.attrs, "href").is_some_and(|href| !href.is_empty())
        })
        .cloned()
        .collect();

    if marks.iter().any(|mark| mark.kind == mark_type::CODE) {
        return vec![DocumentMark::simple(mark_type::CODE)];
    }
    marks
}

fn is_word_char(ch: Option<char>) -> bool {
    ch.is_some_and(|c| c.is_ascii_alphanumeric() || !c.is_ascii())
}

fn is_entity_start(after_amp: &str) -> bool {
    for (offset, ch) in after_amp.chars().take(33).enumerate() {
        if ch == ';' {
            return offset > 0;
        }
        if !(is_word_char(Some(ch)) || ch == '#') {
            return false;
        }
    }
    false
}

fn is_tag_start(ch: Option<char>) -> bool {
    ch.is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'))
}

/// Escapes inline Markdown syntax characters in `text` (`escapeInlineText`).
pub fn escape_inline_text(text: &str, is_in_link: bool) -> String {
    let mut escaped = String::with_capacity(text.len());
    let mut prev: Option<char> = None;
    let mut iter = text.char_indices().peekable();

    while let Some((byte_idx, ch)) = iter.next() {
        let next = iter.peek().map(|&(_, c)| c);
        match ch {
            '\\' | '*' | '`' | '[' | '~' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            ']' => {
                if is_in_link {
                    escaped.push('\\');
                }
                escaped.push(']');
            }
            '_' => {
                if is_word_char(prev) && is_word_char(next) {
                    escaped.push('_');
                } else {
                    escaped.push_str("\\_");
                }
            }
            '<' => {
                if is_tag_start(next) {
                    escaped.push_str("\\<");
                } else {
                    escaped.push('<');
                }
            }
            '&' => {
                if is_entity_start(&text[byte_idx + 1..]) {
                    escaped.push_str("&amp;");
                } else {
                    escaped.push('&');
                }
            }
            _ => escaped.push(ch),
        }
        prev = Some(ch);
    }

    escaped
}

fn is_all_same_char_or_space(text: &str, target: char) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty() && trimmed.chars().all(|c| c == target || c == ' ')
}

/// Escapes characters at the beginning of a line that Markdown would otherwise parse as block
/// syntax (`escapeLineStart`). Input `escaped_text` is already escaped by [`escape_inline_text`].
pub fn escape_line_start(escaped_text: &str) -> String {
    let text = escaped_text.trim_start_matches([' ', '\t']);
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let second = chars.next();

    if first == '#' {
        let level = text.chars().take_while(|&c| c == '#').count();
        let after = text.chars().nth(level);
        if level <= 6 && matches!(after, None | Some(' ') | Some('\t')) {
            return format!("\\{text}");
        }
        return text.to_string();
    }

    if first == '>' {
        return format!("\\{text}");
    }

    if matches!(first, '-' | '+') && matches!(second, None | Some(' ') | Some('\t')) {
        return format!("\\{text}");
    }

    if is_all_same_char_or_space(text, '-') || is_all_same_char_or_space(text, '=') {
        return format!("\\{text}");
    }

    let digits = text
        .bytes()
        .take(10)
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits > 0 && digits < 10 {
        let marker = text.as_bytes().get(digits).copied();
        let after = text.as_bytes().get(digits + 1).copied();
        if matches!(marker, Some(b'.') | Some(b')'))
            && matches!(after, None | Some(b' ') | Some(b'\t'))
        {
            return format!("{}\\{}", &text[..digits], &text[digits..]);
        }
    }

    text.to_string()
}

/// Formats inline code fenced by more backticks than it contains (`writeInlineCode`).
pub fn write_inline_code(text: &str) -> String {
    let mut longest_run = 0usize;
    let mut run = 0usize;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest_run = longest_run.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat(longest_run + 1);
    let needs_padding = text.starts_with('`')
        || text.ends_with('`')
        || (text.len() > 1
            && text.starts_with(' ')
            && text.ends_with(' ')
            && !text.trim().is_empty());
    if needs_padding {
        format!("{fence} {text} {fence}")
    } else {
        format!("{fence}{text}{fence}")
    }
}

fn write_destination(url: &str) -> String {
    let needs_brackets = url.is_empty()
        || url
            .chars()
            .any(|c| matches!(c, ' ' | '(' | ')' | '<' | '>'));
    if needs_brackets {
        let mut inner = String::with_capacity(url.len());
        for ch in url.chars() {
            match ch {
                '<' => inner.push_str("%3C"),
                '>' => inner.push_str("%3E"),
                _ => inner.push(ch),
            }
        }
        format!("<{inner}>")
    } else {
        url.to_string()
    }
}

fn write_title(title: Option<&str>) -> String {
    let Some(title) = title.filter(|t| !t.is_empty()) else {
        return String::new();
    };
    let escaped = title.replace('\\', "\\\\").replace('"', "\\\"");
    format!(" \"{escaped}\"")
}

fn opening_marker(mark: &DocumentMark) -> &'static str {
    match mark.kind.as_str() {
        mark_type::LINK => "[",
        mark_type::BOLD => "**",
        mark_type::ITALIC => "*",
        mark_type::STRIKE => "~~",
        mark_type::UNDERLINE => "<u>",
        _ => "",
    }
}

fn closing_marker(mark: &DocumentMark) -> String {
    match mark.kind.as_str() {
        mark_type::LINK => {
            let href = get_string_attribute(&mark.attrs, "href").unwrap_or_default();
            let title = get_string_attribute(&mark.attrs, "title");
            format!(
                "]({}{})",
                write_destination(&href),
                write_title(title.as_deref())
            )
        }
        mark_type::BOLD => "**".to_string(),
        mark_type::ITALIC => "*".to_string(),
        mark_type::STRIKE => "~~".to_string(),
        mark_type::UNDERLINE => "</u>".to_string(),
        _ => String::new(),
    }
}

fn leading_whitespace_bytes(text: &str) -> usize {
    text.bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count()
}

fn trailing_whitespace_bytes(text: &str) -> usize {
    text.bytes()
        .rev()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count()
}

/// Serializes a block's inline content as one Markdown span (`writeInline`).
pub fn write_inline(content: &[DocumentNode], is_single_line: bool) -> String {
    let mut end = content.len();
    while end > 0 && content[end - 1].kind == node_type::HARD_BREAK {
        end -= 1;
    }
    let nodes = &content[..end];

    let node_marks: Vec<Vec<DocumentMark>> = nodes
        .iter()
        .map(|node| {
            if node.kind != node_type::TEXT {
                return Vec::new();
            }
            if node.text.as_deref().unwrap_or_default().trim().is_empty() {
                return Vec::new();
            }
            published_marks(node)
        })
        .collect();

    let run_length = |mark: &DocumentMark, from: usize| -> usize {
        let mut idx = from;
        while idx < nodes.len() && has_published_mark(&node_marks[idx], mark) {
            idx += 1;
        }
        idx - from
    };

    let mut written = String::new();
    let mut line_start = 0usize;
    let mut active: Vec<DocumentMark> = Vec::new();
    let mut pending_whitespace = String::new();

    let close_to = |keep: usize, active: &mut Vec<DocumentMark>, written: &mut String| {
        while active.len() > keep {
            if let Some(mark) = active.pop() {
                written.push_str(&closing_marker(&mark));
            }
        }
    };

    let write_text = |text: &str, is_in_link: bool, line_start: usize, written: &mut String| {
        let mut escaped = escape_inline_text(text, is_in_link);
        if written.len() == line_start {
            escaped = escape_line_start(&escaped);
        }
        written.push_str(&escaped);
    };

    for (index, node) in nodes.iter().enumerate() {
        let marks = &node_marks[index];

        let mut keep = 0usize;
        while keep < active.len() && has_published_mark(marks, &active[keep]) {
            keep += 1;
        }
        if keep < active.len() {
            close_to(keep, &mut active, &mut written);
        }

        if !pending_whitespace.is_empty() {
            if written.len() != line_start {
                written.push_str(&pending_whitespace);
            }
            pending_whitespace.clear();
        }

        match node.kind.as_str() {
            node_type::HARD_BREAK => {
                close_to(0, &mut active, &mut written);
                if is_single_line {
                    written.push(' ');
                } else {
                    written.push_str("  \n");
                    line_start = written.len();
                }
                continue;
            }
            node_type::MENTION => {
                close_to(0, &mut active, &mut written);
                let label = get_string_attribute(&node.attrs, "label")
                    .filter(|s| !s.is_empty())
                    .or_else(|| get_string_attribute(&node.attrs, "id"))
                    .unwrap_or_default();
                written.push('@');
                written.push_str(&escape_inline_text(&label, false));
                continue;
            }
            node_type::IMAGE => {
                close_to(0, &mut active, &mut written);
                let alt = get_string_attribute(&node.attrs, "alt").unwrap_or_default();
                let src = get_string_attribute(&node.attrs, "src").unwrap_or_default();
                let title = get_string_attribute(&node.attrs, "title");
                written.push_str("![");
                written.push_str(&escape_inline_text(&alt, true));
                written.push_str("](");
                written.push_str(&write_destination(&src));
                written.push_str(&write_title(title.as_deref()));
                written.push(')');
                continue;
            }
            node_type::TEXT => {}
            _ => {
                close_to(0, &mut active, &mut written);
                let fallback: String = node
                    .content
                    .iter()
                    .filter_map(|child| child.text.as_deref())
                    .collect();
                write_text(&fallback, false, line_start, &mut written);
                continue;
            }
        }

        let raw_text = node.text.as_deref().unwrap_or_default();
        let text = if raw_text.contains('\n') {
            raw_text.replace('\n', " ")
        } else {
            raw_text.to_string()
        };

        if marks.iter().any(|mark| mark.kind == mark_type::CODE) {
            close_to(0, &mut active, &mut written);
            written.push_str(&write_inline_code(&text));
            continue;
        }

        let mut to_open: Vec<DocumentMark> = marks
            .iter()
            .filter(|mark| !has_published_mark(&active, mark))
            .cloned()
            .collect();
        to_open.sort_by(|a, b| {
            run_length(b, index)
                .cmp(&run_length(a, index))
                .then_with(|| mark_rank(a).cmp(&mark_rank(b)))
        });

        let is_in_link = marks.iter().any(|mark| mark.kind == mark_type::LINK);

        if !marks.is_empty() {
            let lead = leading_whitespace_bytes(&text);
            let trail = trailing_whitespace_bytes(&text);
            let core_end = text.len().saturating_sub(trail);
            let core = if lead <= core_end {
                &text[lead..core_end]
            } else {
                ""
            };

            if !to_open.is_empty() && lead > 0 {
                if written.len() != line_start {
                    written.push_str(&text[..lead]);
                }
            } else if lead > 0 {
                written.push_str(&text[..lead]);
            }

            for mark in to_open {
                written.push_str(opening_marker(&mark));
                active.push(mark);
            }

            write_text(core, is_in_link, line_start, &mut written);
            pending_whitespace = text[core_end..].to_string();
            continue;
        }

        write_text(&text, false, line_start, &mut written);
    }

    close_to(0, &mut active, &mut written);
    written.trim_end_matches([' ', '\t']).to_string()
}

fn indent_lines(text: &str, indent: &str) -> String {
    text.split('\n')
        .enumerate()
        .map(|(index, line)| {
            if index == 0 || line.is_empty() {
                line.to_string()
            } else {
                format!("{indent}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_list_node(node: &DocumentNode) -> bool {
    matches!(
        node.kind.as_str(),
        node_type::BULLET_LIST | node_type::ORDERED_LIST | node_type::TASK_LIST
    )
}

fn is_block_like(node: &DocumentNode) -> bool {
    !INLINE_TYPES.contains(&node.kind.as_str())
}

fn write_item_blocks(blocks: &[DocumentNode]) -> String {
    let mut written = String::new();
    let mut previous: Option<&DocumentNode> = None;

    for block in blocks {
        let text = write_block(block, false);
        if text.is_empty() && block.kind == node_type::PARAGRAPH {
            continue;
        }
        if !written.is_empty() {
            let is_tight = previous.is_some_and(|prev| prev.kind == node_type::PARAGRAPH)
                && (is_list_node(block) || block.kind == node_type::CODE_BLOCK);
            written.push_str(if is_tight { "\n" } else { "\n\n" });
        }
        written.push_str(&text);
        previous = Some(block);
    }

    written
}

fn write_list(list: &DocumentNode) -> String {
    let start: i64 = if list.kind == node_type::ORDERED_LIST {
        get_number_attribute(&list.attrs, "start")
            .map(|n| n.floor().max(0.0) as i64)
            .unwrap_or(1)
    } else {
        1
    };

    list.content
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let body = write_item_blocks(&item.content);
            if list.kind == node_type::TASK_LIST {
                let box_str = if get_boolean_attribute(&item.attrs, "checked") {
                    "[x]"
                } else {
                    "[ ]"
                };
                return if body.is_empty() {
                    format!("- {box_str}")
                } else {
                    format!("- {box_str} {}", indent_lines(&body, "  "))
                };
            }

            let marker = if list.kind == node_type::ORDERED_LIST {
                format!(
                    "{}.",
                    start.saturating_add(i64::try_from(index).unwrap_or(0))
                )
            } else {
                "-".to_string()
            };
            let indent = " ".repeat(marker.len() + 1);
            if body.is_empty() {
                marker
            } else {
                format!("{marker} {}", indent_lines(&body, &indent))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn write_code_block(node: &DocumentNode) -> String {
    let code: String = node
        .content
        .iter()
        .filter_map(|child| child.text.as_deref())
        .collect();

    let mut longest_fence = 0usize;
    for line in code.split('\n') {
        let run = line.trim_start().chars().take_while(|&c| c == '`').count();
        longest_fence = longest_fence.max(run);
    }

    let fence = "`".repeat(longest_fence.saturating_add(1).max(3));
    let language: String = get_string_attribute(&node.attrs, "language")
        .unwrap_or_default()
        .chars()
        .filter(|c| *c != '`' && !c.is_whitespace())
        .collect();

    if code.is_empty() {
        format!("{fence}{language}\n{fence}")
    } else {
        format!("{fence}{language}\n{code}\n{fence}")
    }
}

fn write_cell(cell: &DocumentNode) -> String {
    let parts: Vec<String> = cell
        .content
        .iter()
        .map(|block| write_block(block, true))
        .filter(|part| !part.trim().is_empty())
        .collect();
    markdown_table_cell(&parts.join(" ")).trim().to_string()
}

fn write_table(table: &DocumentNode) -> String {
    let rows: Vec<Vec<String>> = table
        .content
        .iter()
        .map(|row| row.content.iter().map(write_cell).collect())
        .collect();

    if rows.is_empty() {
        return String::new();
    }

    let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);

    let write_row = |row: &[String]| -> String {
        let mut cells = Vec::with_capacity(columns);
        for idx in 0..columns {
            cells.push(row.get(idx).map_or("", String::as_str));
        }
        format!("| {} |", cells.join(" | "))
    };

    let delimiter = format!(
        "| {} |",
        std::iter::repeat_n("---", columns)
            .collect::<Vec<_>>()
            .join(" | ")
    );

    let mut out = Vec::with_capacity(rows.len() + 1);
    out.push(write_row(&rows[0]));
    out.push(delimiter);
    for row in rows.iter().skip(1) {
        out.push(write_row(row));
    }
    out.join("\n")
}

fn write_block(node: &DocumentNode, is_in_table_cell: bool) -> String {
    match node.kind.as_str() {
        node_type::PARAGRAPH => write_inline(&node.content, is_in_table_cell),
        node_type::HEADING => {
            let level = get_number_attribute(&node.attrs, "level")
                .map(|n| {
                    n.floor()
                        .clamp(f64::from(MIN_HEADING_LEVEL), f64::from(MAX_HEADING_LEVEL))
                        as usize
                })
                .unwrap_or(1);
            let text = write_inline(&node.content, true);
            if is_in_table_cell {
                return text;
            }
            if text.is_empty() {
                String::new()
            } else {
                format!("{} {text}", "#".repeat(level))
            }
        }
        node_type::BLOCKQUOTE => {
            let inner = write_blocks(&node.content);
            inner
                .split('\n')
                .map(|line| {
                    if line.is_empty() {
                        ">".to_string()
                    } else {
                        format!("> {line}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        node_type::BULLET_LIST | node_type::ORDERED_LIST | node_type::TASK_LIST => write_list(node),
        node_type::CODE_BLOCK => write_code_block(node),
        node_type::HORIZONTAL_RULE => "---".to_string(),
        node_type::TABLE => write_table(node),
        node_type::IMAGE | node_type::MENTION | node_type::TEXT | node_type::HARD_BREAK => {
            write_inline(std::slice::from_ref(node), is_in_table_cell)
        }
        _ => {
            if node.content.iter().any(is_block_like) {
                write_blocks(&node.content)
            } else {
                write_inline(&node.content, is_in_table_cell)
            }
        }
    }
}

fn write_blocks(blocks: &[DocumentNode]) -> String {
    blocks
        .iter()
        .map(|block| write_block(block, false))
        .filter(|text| !text.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Serializes a [`DocumentNode`] to CommonMark + GFM Markdown (`documentToMarkdown`).
pub fn document_to_markdown(document: &DocumentNode) -> String {
    let blocks = if document.kind == node_type::DOC {
        document.content.as_slice()
    } else {
        std::slice::from_ref(document)
    };
    write_blocks(blocks).trim().to_string()
}

// ============================================================================
// Document <-> Yjs (`DocumentYjs.ts`)
// ============================================================================

/// Strips a hashed overlapping-mark suffix (`"comment--AbCdEfGh"` -> `"comment"`).
pub fn mark_name_from_attribute(attribute: &str) -> &str {
    if let Some(separator) = attribute.rfind("--") {
        if separator > 0 && attribute.len() - separator == HASHED_MARK_SUFFIX_LENGTH {
            return &attribute[..separator];
        }
    }
    attribute
}

fn yrs_any_to_json(any: &Any) -> Option<Value> {
    match any {
        Any::Null | Any::Undefined => None,
        Any::Bool(b) => Some(Value::Bool(*b)),
        Any::Number(YrsNumber::Int(i)) => Some(Value::Number(JsonNumber::from(*i))),
        Any::Number(YrsNumber::Float(f)) => JsonNumber::from_f64(*f).map(Value::Number),
        Any::String(s) => Some(Value::String(s.to_string())),
        Any::Array(arr) => Some(Value::Array(
            arr.iter()
                .map(|v| yrs_any_to_json(v).unwrap_or(Value::Null))
                .collect(),
        )),
        Any::Map(map) => {
            let mut sorted: BTreeMap<&str, Value> = BTreeMap::new();
            for (k, v) in map.iter() {
                if let Some(json_v) = yrs_any_to_json(v) {
                    sorted.insert(k.as_str(), json_v);
                }
            }
            let out: Map<String, Value> = sorted
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect();
            Some(Value::Object(out))
        }
        Any::Buffer(_) => None,
    }
}

fn json_to_yrs_any(value: &Value) -> Option<Any> {
    match value {
        Value::Null => None,
        Value::Bool(b) => Some(Any::Bool(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(Any::Number(YrsNumber::Int(i)))
            } else if let Some(u) = n.as_u64() {
                match i64::try_from(u) {
                    Ok(i) => Some(Any::Number(YrsNumber::Int(i))),
                    Err(_) => Some(Any::Number(YrsNumber::Float(u as f64))),
                }
            } else {
                n.as_f64().map(|f| Any::Number(YrsNumber::Float(f)))
            }
        }
        Value::String(s) => Some(Any::String(Arc::from(s.as_str()))),
        Value::Array(arr) => Some(Any::Array(Arc::from(
            arr.iter()
                .map(|v| json_to_yrs_any(v).unwrap_or(Any::Null))
                .collect::<Vec<_>>(),
        ))),
        Value::Object(map) => {
            let mut out = HashMap::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), json_to_yrs_any(v).unwrap_or(Any::Null));
            }
            Some(Any::Map(Arc::new(out)))
        }
    }
}

fn attributes_to_marks(attributes: Option<&Attrs>) -> Vec<DocumentMark> {
    let Some(attributes) = attributes else {
        return Vec::new();
    };
    let mut keys: Vec<&str> = attributes.keys().map(AsRef::as_ref).collect();
    keys.sort_unstable();

    let mut marks = Vec::new();
    for key in keys {
        let Some(value) = attributes.get(key) else {
            continue;
        };
        if matches!(value, Any::Null | Any::Undefined | Any::Bool(false)) {
            continue;
        }
        let kind = mark_name_from_attribute(key).to_string();
        let attrs = match value {
            Any::Map(map) => {
                let mut sorted: BTreeMap<&str, Value> = BTreeMap::new();
                for (k, v) in map.iter() {
                    if let Some(json_v) = yrs_any_to_json(v) {
                        sorted.insert(k.as_str(), json_v);
                    }
                }
                sorted
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect()
            }
            _ => Map::new(),
        };
        marks.push(DocumentMark { kind, attrs });
    }
    marks.sort_by_key(mark_rank);
    marks
}

fn marks_to_yrs_attrs(marks: &[DocumentMark]) -> Option<Box<Attrs>> {
    if marks.is_empty() {
        return None;
    }
    let mut attrs = Attrs::with_capacity(marks.len());
    for mark in marks {
        let mut inner = HashMap::with_capacity(mark.attrs.len());
        for (k, v) in &mark.attrs {
            if let Some(any) = json_to_yrs_any(v) {
                inner.insert(k.clone(), any);
            }
        }
        attrs.insert(Arc::from(mark.kind.as_str()), Any::Map(Arc::new(inner)));
    }
    Some(Box::new(attrs))
}

fn read_y_text<T: ReadTxn>(text: &XmlTextRef, txn: &T) -> Vec<DocumentNode> {
    let mut nodes = Vec::new();
    for diff in text.diff(txn, YChange::identity) {
        let Out::Any(Any::String(s)) = diff.insert else {
            continue;
        };
        if s.is_empty() {
            continue;
        }
        nodes.push(create_text_node(
            s.as_ref(),
            attributes_to_marks(diff.attributes.as_deref()),
        ));
    }
    nodes
}

fn read_y_element<T: ReadTxn>(element: &XmlElementRef, txn: &T) -> DocumentNode {
    let mut sorted_attrs: BTreeMap<String, Value> = BTreeMap::new();
    for (key, value) in element.attributes(txn) {
        if key == "ychange" {
            continue;
        }
        if let Out::Any(any) = value {
            if let Some(json_val) = yrs_any_to_json(&any) {
                sorted_attrs.insert(key.to_string(), json_val);
            }
        }
    }
    let attrs: Map<String, Value> = sorted_attrs.into_iter().collect();
    let content = read_y_children(element, txn);
    DocumentNode::with_attrs_and_content(element.tag().as_ref(), attrs, content)
}

fn read_y_children<F: yrs::XmlFragment, T: ReadTxn>(parent: &F, txn: &T) -> Vec<DocumentNode> {
    let mut nodes = Vec::new();
    for child in parent.children(txn) {
        match child {
            XmlOut::Element(el) => nodes.push(read_y_element(&el, txn)),
            XmlOut::Text(text) => nodes.extend(read_y_text(&text, txn)),
            XmlOut::Fragment(_) => {}
        }
    }
    nodes
}

fn read_top_level_child<T: ReadTxn>(child: XmlOut, txn: &T) -> DocumentNode {
    match child {
        XmlOut::Element(el) => read_y_element(&el, txn),
        XmlOut::Text(text) => paragraph_node(read_y_text(&text, txn)),
        XmlOut::Fragment(_) => paragraph_node(Vec::new()),
    }
}

/// Reads the shared XML fragment as a [`DocumentNode`] (`yFragmentToDocument`).
pub fn yfragment_to_document<T: ReadTxn>(fragment: &XmlFragmentRef, txn: &T) -> DocumentNode {
    let content = fragment
        .children(txn)
        .map(|child| read_top_level_child(child, txn))
        .collect();
    DocumentNode::with_content(node_type::DOC, content)
}

/// Reads the collaborative postmortem field (`"default"`) of a Yjs `Doc` as a [`DocumentNode`]
/// (`yDocToDocument`).
pub fn ydoc_to_document(doc: &Doc) -> DocumentNode {
    let fragment = doc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    let txn = doc.transact();
    yfragment_to_document(&fragment, &txn)
}

/// Serializes a Yjs `Doc` to its published Markdown (`yDocToMarkdown`).
pub fn ydoc_to_markdown(doc: &Doc) -> String {
    document_to_markdown(&ydoc_to_document(doc))
}

/// Creates a Yjs `Doc` initialized from a v1 state update (`createYDocFromState`).
pub fn create_ydoc_from_state(state: &[u8]) -> Result<Doc, PostmortemDocumentRefusal> {
    let doc = Doc::new();
    if !state.is_empty() {
        let update = Update::decode_v1(state).map_err(|_| PostmortemDocumentRefusal::Failed)?;
        doc.transact_mut()
            .apply_update(update)
            .map_err(|_| PostmortemDocumentRefusal::Failed)?;
    }
    Ok(doc)
}

/// Encodes a Yjs `Doc`'s full state as a v1 update (`encodeYDocState` bytes).
pub fn encode_ydoc_state(doc: &Doc) -> Vec<u8> {
    doc.transact()
        .encode_state_as_update_v1(&StateVector::default())
}

fn write_y_text_run<F: yrs::XmlFragment>(
    parent: &F,
    txn: &mut TransactionMut<'_>,
    index: u32,
    run: &[&DocumentNode],
) {
    let text_ref = parent.insert(txn, index, XmlTextPrelim::new(""));
    let deltas: Vec<Delta<Any>> = run
        .iter()
        .map(|node| {
            let s = node.text.as_deref().unwrap_or_default();
            Delta::Inserted(Any::String(Arc::from(s)), marks_to_yrs_attrs(&node.marks))
        })
        .collect();
    text_ref.apply_delta(txn, deltas);
}

fn write_y_children<F: yrs::XmlFragment>(
    parent: &F,
    txn: &mut TransactionMut<'_>,
    nodes: &[DocumentNode],
) {
    let mut child_idx = 0u32;
    let mut text_run: Vec<&DocumentNode> = Vec::new();

    for node in nodes {
        if node.kind == node_type::TEXT {
            if node.text.as_deref().is_some_and(|t| !t.is_empty()) {
                text_run.push(node);
            }
            continue;
        }
        if !text_run.is_empty() {
            write_y_text_run(parent, txn, child_idx, &text_run);
            child_idx += 1;
            text_run.clear();
        }
        write_y_element(parent, txn, child_idx, node);
        child_idx += 1;
    }

    if !text_run.is_empty() {
        write_y_text_run(parent, txn, child_idx, &text_run);
    }
}

fn write_y_element<F: yrs::XmlFragment>(
    parent: &F,
    txn: &mut TransactionMut<'_>,
    index: u32,
    node: &DocumentNode,
) {
    let element = parent.insert(txn, index, XmlElementPrelim::empty(node.kind.as_str()));
    for (key, value) in &node.attrs {
        if let Some(any) = json_to_yrs_any(value) {
            element.insert_attribute(txn, key.as_str(), any);
        }
    }
    write_y_children(&element, txn, &node.content);
}

fn block_key(block: &DocumentNode) -> String {
    let md = document_to_markdown(&create_document(vec![block.clone()]));
    format!("{}\0{md}", block.kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockChange {
    Keep,
    Delete,
    Insert,
}

struct BlockStep<'a> {
    change: BlockChange,
    block: Option<&'a DocumentNode>,
}

/// Computes minimal edit steps (LCS) transforming `current` keys into `target` blocks.
/// Returns `None` if `(rows + 1) * (cols + 1) > MAX_BLOCK_COMPARISONS`.
fn get_block_steps<'a>(
    current: &[String],
    target: &'a [DocumentNode],
    target_keys: &[String],
) -> Option<Vec<BlockStep<'a>>> {
    let rows = current.len();
    let cols = target.len();
    let table_len = rows.checked_add(1)?.checked_mul(cols.checked_add(1)?)?;
    if table_len > MAX_BLOCK_COMPARISONS {
        return None;
    }

    let width = cols + 1;
    let mut lengths = vec![0u32; table_len];

    for row in (0..rows).rev() {
        for col in (0..cols).rev() {
            lengths[row * width + col] = if current[row] == target_keys[col] {
                lengths[(row + 1) * width + col + 1] + 1
            } else {
                lengths[(row + 1) * width + col].max(lengths[row * width + col + 1])
            };
        }
    }

    let mut steps = Vec::new();
    let mut row = 0usize;
    let mut col = 0usize;
    while row < rows && col < cols {
        if current[row] == target_keys[col] {
            steps.push(BlockStep {
                change: BlockChange::Keep,
                block: None,
            });
            row += 1;
            col += 1;
        } else if lengths[(row + 1) * width + col] >= lengths[row * width + col + 1] {
            steps.push(BlockStep {
                change: BlockChange::Delete,
                block: None,
            });
            row += 1;
        } else {
            steps.push(BlockStep {
                change: BlockChange::Insert,
                block: Some(&target[col]),
            });
            col += 1;
        }
    }
    while row < rows {
        steps.push(BlockStep {
            change: BlockChange::Delete,
            block: None,
        });
        row += 1;
    }
    while col < cols {
        steps.push(BlockStep {
            change: BlockChange::Insert,
            block: Some(&target[col]),
        });
        col += 1;
    }

    Some(steps)
}

/// Applies `document` to `doc`'s collaborative fragment, touching only top-level blocks that
/// read differently (`applyDocumentToYFragment`). Returns whether anything changed.
pub fn apply_document_to_y_fragment(doc: &Doc, document: &DocumentNode) -> bool {
    let fragment = doc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    let empty_fallback = vec![DocumentNode::new(node_type::PARAGRAPH)];
    let target_blocks: &[DocumentNode] = if document.kind == node_type::DOC {
        if document.content.is_empty() {
            &empty_fallback
        } else {
            &document.content
        }
    } else {
        std::slice::from_ref(document)
    };

    let current_keys: Vec<String> = {
        let txn = doc.transact();
        fragment
            .children(&txn)
            .map(|child| block_key(&read_top_level_child(child, &txn)))
            .collect()
    };
    let target_keys: Vec<String> = target_blocks.iter().map(block_key).collect();

    let steps = get_block_steps(&current_keys, target_blocks, &target_keys);
    let is_unchanged = steps
        .as_ref()
        .is_some_and(|s| s.iter().all(|step| step.change == BlockChange::Keep));
    if is_unchanged {
        return false;
    }

    let mut txn = doc.transact_mut();
    match steps {
        None => {
            let len = fragment.len(&txn);
            if len > 0 {
                fragment.remove_range(&mut txn, 0, len);
            }
            for (idx, block) in target_blocks.iter().enumerate() {
                if let Ok(pos) = u32::try_from(idx) {
                    write_y_element(&fragment, &mut txn, pos, block);
                }
            }
        }
        Some(steps) => {
            let mut position = 0u32;
            for step in steps {
                match step.change {
                    BlockChange::Keep => {
                        position += 1;
                    }
                    BlockChange::Delete => {
                        fragment.remove_range(&mut txn, position, 1);
                    }
                    BlockChange::Insert => {
                        if let Some(block) = step.block {
                            write_y_element(&fragment, &mut txn, position, block);
                            position += 1;
                        }
                    }
                }
            }
        }
    }

    true
}

fn top_level_blocks(document: &DocumentNode) -> Vec<DocumentNode> {
    let empty_para_key = block_key(&DocumentNode::new(node_type::PARAGRAPH));
    let source: &[DocumentNode] = if document.kind == node_type::DOC {
        &document.content
    } else {
        std::slice::from_ref(document)
    };
    source
        .iter()
        .filter(|block| block_key(block) != empty_para_key)
        .cloned()
        .collect()
}

/// Three-way block-level merge of an external Markdown edit (`base` -> `theirs`) into `doc`'s
/// collaborative fragment (`mergeMarkdownIntoYFragment`). Preserves concurrent unsaved edits
/// and comment marks on untouched blocks. Returns whether the fragment changed.
pub fn merge_markdown_into_y_fragment(doc: &Doc, base: Option<&str>, theirs: Option<&str>) -> bool {
    let fragment = doc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    let base_blocks = top_level_blocks(&markdown_to_document(base.unwrap_or_default()));
    let their_blocks = top_level_blocks(&markdown_to_document(theirs.unwrap_or_default()));
    let base_keys: Vec<String> = base_blocks.iter().map(block_key).collect();
    let their_keys: Vec<String> = their_blocks.iter().map(block_key).collect();
    let current_keys: Vec<String> = {
        let txn = doc.transact();
        fragment
            .children(&txn)
            .map(|child| block_key(&read_top_level_child(child, &txn)))
            .collect()
    };

    let placeholder_current: Vec<DocumentNode> = current_keys
        .iter()
        .map(|key| DocumentNode::new(key.as_str()))
        .collect();

    let Some(their_steps) = get_block_steps(&base_keys, &their_blocks, &their_keys) else {
        return apply_document_to_y_fragment(doc, &create_document(their_blocks));
    };
    let Some(our_steps) = get_block_steps(&base_keys, &placeholder_current, &current_keys) else {
        return apply_document_to_y_fragment(doc, &create_document(their_blocks));
    };

    let mut base_to_current: Vec<Option<usize>> = vec![None; base_blocks.len()];
    let mut base_index = 0usize;
    let mut current_index = 0usize;
    for step in our_steps {
        match step.change {
            BlockChange::Keep => {
                if base_index < base_to_current.len() {
                    base_to_current[base_index] = Some(current_index);
                }
                base_index += 1;
                current_index += 1;
            }
            BlockChange::Delete => {
                base_index += 1;
            }
            BlockChange::Insert => {
                current_index += 1;
            }
        }
    }

    let mut deleted: HashSet<usize> = HashSet::new();
    let mut inserted_after: HashMap<isize, Vec<&DocumentNode>> = HashMap::new();
    let mut anchor: isize = -1;
    base_index = 0;

    for step in their_steps {
        match step.change {
            BlockChange::Keep => {
                if let Some(Some(here)) = base_to_current.get(base_index) {
                    anchor = isize::try_from(*here).unwrap_or(anchor);
                }
                base_index += 1;
            }
            BlockChange::Delete => {
                if let Some(Some(here)) = base_to_current.get(base_index) {
                    deleted.insert(*here);
                    anchor = isize::try_from(*here).unwrap_or(anchor);
                } else {
                    let mut next_kept = isize::try_from(current_keys.len()).unwrap_or(0);
                    for mapped in base_to_current.iter().flatten() {
                        let mapped_i = isize::try_from(*mapped).unwrap_or(0);
                        if mapped_i > anchor && mapped_i < next_kept {
                            next_kept = mapped_i;
                        }
                    }
                    anchor = anchor.max(next_kept - 1);
                }
                base_index += 1;
            }
            BlockChange::Insert => {
                if let Some(block) = step.block {
                    inserted_after.entry(anchor).or_default().push(block);
                }
            }
        }
    }

    if deleted.is_empty() && inserted_after.is_empty() {
        return false;
    }

    let mut txn = doc.transact_mut();
    let len_isize = isize::try_from(current_keys.len()).unwrap_or(0);
    for index in (-1..len_isize).rev() {
        if let Some(to_insert) = inserted_after.get(&index) {
            if let Ok(base_pos) = u32::try_from(index + 1) {
                for (offset, block) in to_insert.iter().enumerate() {
                    if let Ok(offset_u32) = u32::try_from(offset) {
                        write_y_element(&fragment, &mut txn, base_pos + offset_u32, block);
                    }
                }
            }
        }
        if index >= 0 {
            if let Ok(idx_usize) = usize::try_from(index) {
                if deleted.contains(&idx_usize) {
                    if let Ok(idx_u32) = u32::try_from(idx_usize) {
                        fragment.remove_range(&mut txn, idx_u32, 1);
                    }
                }
            }
        }
    }

    if fragment.len(&txn) == 0 {
        let empty = DocumentNode::new(node_type::PARAGRAPH);
        write_y_element(&fragment, &mut txn, 0, &empty);
    }

    true
}

/// Builds a fresh Yjs `Doc` holding `markdown` (`createYDocFromMarkdown`).
pub fn create_ydoc_from_markdown(markdown: &str) -> Doc {
    let doc = Doc::new();
    apply_document_to_y_fragment(&doc, &markdown_to_document(markdown));
    doc
}

/// Applies `markdown` to an existing Yjs `Doc`, returning whether anything changed
/// (`applyMarkdownToYDoc`).
pub fn apply_markdown_to_ydoc(doc: &Doc, markdown: &str) -> bool {
    apply_document_to_y_fragment(doc, &markdown_to_document(markdown))
}

/// Result of merging an external note into an existing Yjs state (`MergedPostmortemNote`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPostmortemNote {
    /// Full compacted Yjs v1 state after merging.
    pub state: Vec<u8>,
    /// Incremental Yjs v1 update emitted by the merge, or `None` if nothing changed.
    pub update: Option<Vec<u8>>,
}

/// Merges `note` (written elsewhere) into `state` when `note != written_markdown.unwrap_or("")`
/// (`mergeNoteIntoState`). Returns `Ok(None)` when `note` already matches `written_markdown`.
pub fn merge_note_into_state(
    state: &[u8],
    written_markdown: Option<&str>,
    note: &str,
) -> Result<Option<MergedPostmortemNote>, PostmortemDocumentRefusal> {
    if written_markdown.unwrap_or_default() == note {
        return Ok(None);
    }

    let doc = create_ydoc_from_state(state)?;
    let updates: Arc<StdMutex<Vec<Vec<u8>>>> = Arc::new(StdMutex::new(Vec::new()));
    let captured = updates.clone();
    doc.observe_update_v1("merge-note", move |_, event| {
        if let Ok(mut list) = captured.lock() {
            list.push(event.update.clone());
        }
    })
    .map_err(|_| PostmortemDocumentRefusal::Failed)?;

    merge_markdown_into_y_fragment(&doc, written_markdown, Some(note));
    let _ = doc.unobserve_update_v1("merge-note");

    let captured_updates = updates
        .lock()
        .map(|mut list| std::mem::take(&mut *list))
        .unwrap_or_default();

    let update = if captured_updates.is_empty() {
        None
    } else if captured_updates.len() == 1 {
        captured_updates.into_iter().next()
    } else {
        Some(
            merge_updates_v1(captured_updates.iter().map(Vec::as_slice))
                .map_err(|_| PostmortemDocumentRefusal::Failed)?,
        )
    };

    Ok(Some(MergedPostmortemNote {
        state: encode_ydoc_state(&doc),
        update,
    }))
}

/// Rebases `editing_started_markdown` when an external note change (`written_markdown` -> `note`)
/// lands during an open editing session (`rebaseEditingStartedMarkdown`).
pub fn rebase_editing_started_markdown(
    editing_started_markdown: Option<&str>,
    written_markdown: Option<&str>,
    note: &str,
) -> Option<String> {
    let started = editing_started_markdown?;
    let doc = create_ydoc_from_markdown(started);
    merge_markdown_into_y_fragment(&doc, written_markdown, Some(note));
    Some(ydoc_to_markdown(&doc))
}

// ============================================================================
// Mentions extraction & attribution (`DocumentYjs.ts` + `PostmortemCollaboration.ts`)
// ============================================================================

/// Returns distinct lowercased UUIDs of people mentioned in `document`, in order of first
/// appearance (`getMentionedIds`). Non-UUIDs are ignored.
pub fn get_mentioned_ids(document: &DocumentNode) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    walk_document(document, |node, _| {
        if node.kind != node_type::MENTION {
            return;
        }
        let Some(raw_id) = node.attrs.get("id").and_then(Value::as_str) else {
            return;
        };
        let trimmed = raw_id.trim();
        if !is_object_id(trimmed) {
            return;
        }
        let normalized = trimmed.to_ascii_lowercase();
        if seen.insert(normalized.clone()) {
            ids.push(normalized);
        }
    });

    ids
}

/// Returns distinct lowercased UUIDs of people mentioned in a Yjs v1 `state`.
pub fn get_mentioned_ids_from_state(
    state: &[u8],
) -> Result<Vec<String>, PostmortemDocumentRefusal> {
    let doc = create_ydoc_from_state(state)?;
    Ok(get_mentioned_ids(&ydoc_to_document(&doc)))
}

struct DecodedUpdateItem {
    id: ID,
    parent_id: Option<ID>,
    parent_sub: Option<Arc<str>>,
    content: ItemContent,
}

/// Extracts the lowercased UUIDs of people newly mentioned by a single Yjs v1 `update` alone,
/// without needing the document (`getMentionedIdsInsertedBy`, #13703 / #14116).
///
/// Matches Node's exact rules:
/// - Finds live (not deleted in `update`'s delete set) `XmlElement("mention")` items inserted
///   by this update.
/// - Finds live `ItemContent::Any` items in the same update whose `parent` is one of those
///   mention element IDs and whose `parent_sub == Some("id")`, taking the first string value
///   if it is a valid UUID.
/// - Returns each unique lowercased UUID once in order; returns empty for malformed bytes.
pub fn get_mentioned_ids_inserted_by(update: &[u8]) -> Vec<String> {
    let Ok((items, delete_set)) = decode_update_v1_items(update) else {
        return Vec::new();
    };

    let mut mention_elements: HashSet<ID> = HashSet::new();
    for item in &items {
        if let ItemContent::Type(branch) = &item.content {
            if matches!(branch.type_ref(), TypeRef::XmlElement(name) if name.as_ref() == node_type::MENTION)
                && !delete_set.contains(&item.id)
            {
                mention_elements.insert(item.id);
            }
        }
    }

    if mention_elements.is_empty() {
        return Vec::new();
    }

    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for item in &items {
        if item.parent_sub.as_deref() != Some("id") {
            continue;
        }
        let Some(parent_id) = item.parent_id else {
            continue;
        };
        if !mention_elements.contains(&parent_id) || delete_set.contains(&item.id) {
            continue;
        }
        let ItemContent::Any(values) = &item.content else {
            continue;
        };
        let Some(Any::String(raw_id)) = values.first() else {
            continue;
        };
        let trimmed = raw_id.trim();
        if !is_object_id(trimmed) {
            continue;
        }
        let normalized = trimmed.to_ascii_lowercase();
        if seen.insert(normalized.clone()) {
            ids.push(normalized);
        }
    }

    ids
}

fn decode_update_v1_items(
    data: &[u8],
) -> Result<(Vec<DecodedUpdateItem>, IdSet), yrs::encoding::read::Error> {
    let mut decoder = DecoderV1::from(data);
    let clients_len: u32 = decoder.read_var()?;
    let mut items = Vec::new();

    for _ in 0..clients_len {
        let blocks_len: u32 = decoder.read_var()?;
        let client = decoder.read_client()?;
        let mut clock: u32 = decoder.read_var()?;

        for _ in 0..blocks_len {
            let id = ID::new(client, clock);
            let info = decoder.read_info()?;
            match info {
                BLOCK_SKIP_REF_NUMBER => {
                    let len: u32 = decoder.read_var()?;
                    if len == 0 {
                        return Err(yrs::encoding::read::Error::UnexpectedValue);
                    }
                    clock = clock.saturating_add(len);
                }
                BLOCK_GC_REF_NUMBER => {
                    let len: u32 = decoder.read_len()?;
                    if len == 0 {
                        return Err(yrs::encoding::read::Error::UnexpectedValue);
                    }
                    clock = clock.saturating_add(len);
                }
                info => {
                    let cant_copy_parent_info = info & (HAS_ORIGIN | HAS_RIGHT_ORIGIN) == 0;
                    if info & HAS_ORIGIN != 0 {
                        let _ = decoder.read_left_id()?;
                    }
                    if info & HAS_RIGHT_ORIGIN != 0 {
                        let _ = decoder.read_right_id()?;
                    }
                    let parent_id = if cant_copy_parent_info {
                        if decoder.read_parent_info()? {
                            let _ = decoder.read_string()?;
                            None
                        } else {
                            Some(decoder.read_left_id()?)
                        }
                    } else {
                        None
                    };
                    let parent_sub = if cant_copy_parent_info && (info & HAS_PARENT_SUB != 0) {
                        Some(Arc::from(decoder.read_string()?))
                    } else {
                        None
                    };
                    let content = ItemContent::decode(&mut decoder, info)?;
                    let len = content.len_utf16();
                    if len > 0 {
                        clock = clock.saturating_add(len);
                        items.push(DecodedUpdateItem {
                            id,
                            parent_id,
                            parent_sub,
                            content,
                        });
                    }
                }
            }
        }
    }

    let delete_set = IdSet::decode(&mut decoder)?;
    Ok((items, delete_set))
}

/// Builds the JSONB payload mapping `{ mentionedUserId: editorUserId }` for an edit's newly
/// introduced mentions (`toMentionedByUserIdsJson`), or `None` if there is no editor or no
/// mentions.
pub fn to_mentioned_by_user_ids_json(
    mentioned_user_ids: &[String],
    editor_user_id: Option<Uuid>,
) -> Option<String> {
    let editor = editor_user_id?.to_string().to_ascii_lowercase();
    if mentioned_user_ids.is_empty() {
        return None;
    }
    let mut map: Map<String, Value> = Map::with_capacity(mentioned_user_ids.len());
    for id in mentioned_user_ids {
        map.insert(id.to_ascii_lowercase(), Value::String(editor.clone()));
    }
    serde_json::to_string(&Value::Object(map)).ok()
}

/// A group of newly mentioned users attributed to a single author (`PostmortemMentionsByAuthor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostmortemMentionsByAuthor {
    /// Who mentioned them, or `None` when no single author can be named.
    pub mentioned_by_user_id: Option<String>,
    /// Mentioned user IDs in the order they appeared.
    pub user_ids: Vec<String>,
}

/// Groups newly mentioned users by the editor who first mentioned them (`groupMentionsByAuthor`).
///
/// Only credits a `mentioned_by_user_ids` entry if that user actually edited in the session;
/// falls back to the session's sole editor if there was only one, or `None` otherwise.
pub fn group_mentions_by_author(
    user_ids: &[String],
    mentioned_by_user_ids: &HashMap<String, String>,
    editor_user_ids: &[String],
) -> Vec<PostmortemMentionsByAuthor> {
    let editors: HashSet<String> = editor_user_ids
        .iter()
        .map(|id| id.to_ascii_lowercase())
        .collect();
    let sole_editor: Option<String> = if editors.len() == 1 {
        editors.iter().next().cloned()
    } else {
        None
    };

    let mut groups: Vec<PostmortemMentionsByAuthor> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    for user_id in user_ids {
        let lower = user_id.to_ascii_lowercase();
        let said = mentioned_by_user_ids
            .get(&lower)
            .map(|s| s.to_ascii_lowercase());
        let author = match said {
            Some(ref s) if editors.contains(s) => Some(s.clone()),
            _ => sole_editor.clone(),
        };
        let key = author.clone().unwrap_or_default();
        if let Some(&idx) = index_by_key.get(&key) {
            groups[idx].user_ids.push(user_id.clone());
        } else {
            let idx = groups.len();
            index_by_key.insert(key, idx);
            groups.push(PostmortemMentionsByAuthor {
                mentioned_by_user_id: author,
                user_ids: vec![user_id.clone()],
            });
        }
    }

    groups
}

/// Extracts plain-text context around the first block mentioning any of `user_ids`
/// (`getMentionContext`).
pub fn get_mention_context(state: &[u8], user_ids: &[String]) -> String {
    let Ok(doc) = create_ydoc_from_state(state) else {
        return String::new();
    };
    let document = ydoc_to_document(&doc);
    let wanted: HashSet<String> = user_ids.iter().map(|id| id.to_ascii_lowercase()).collect();

    for block in &document.content {
        let mentions = get_mentioned_ids(&DocumentNode::with_content(
            node_type::DOC,
            vec![block.clone()],
        ));
        if mentions.iter().any(|id| wanted.contains(id)) {
            return get_document_plain_text(block);
        }
    }

    String::new()
}

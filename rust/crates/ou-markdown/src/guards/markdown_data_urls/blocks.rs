//! CommonMark + GFM block parser, HTML matcher, link label/destination/title
//! scanners, and `LeafText` for `MarkdownDataUrls`.

use super::{is_data_url, LinkDefinition};
use std::collections::HashMap;

const TAB_STOP: usize = 4;
const CODE_INDENT: usize = 4;
pub(super) const MAX_LINK_LABEL_LENGTH: usize = 999;
pub(super) const MAX_DESTINATION_PARENTHESIS_DEPTH: usize = 32;

pub(super) const fn is_space_or_tab(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

pub(super) const fn is_line_ending(b: u8) -> bool {
    b == b'\n' || b == b'\r'
}

pub(super) const fn is_whitespace(b: u8) -> bool {
    is_space_or_tab(b) || is_line_ending(b)
}

pub(super) const fn is_ascii_punctuation(b: u8) -> bool {
    b.is_ascii_punctuation()
}

pub(super) fn unescape_backslashes(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && is_ascii_punctuation(bytes[i + 1]) {
            out.push(char::from(bytes[i + 1]));
            i += 2;
        } else {
            let ch = text[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

pub(super) fn normalize_label(label: &str) -> String {
    let trimmed = label.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
    let mut collapsed = String::with_capacity(trimmed.len());
    let mut in_ws = false;
    for ch in trimmed.chars() {
        if matches!(ch, ' ' | '\t' | '\r' | '\n') {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            collapsed.push(ch);
        }
    }
    collapsed.to_lowercase().to_uppercase()
}

#[derive(Debug, Clone, Copy)]
struct SourceLine {
    start: usize,
    end: usize,
}

fn split_lines(source: &str) -> Vec<SourceLine> {
    let bytes = source.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            lines.push(SourceLine { start, end: i });
            i += if bytes.get(i + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
            start = i;
        } else if bytes[i] == b'\n' {
            lines.push(SourceLine { start, end: i });
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    lines.push(SourceLine {
        start,
        end: bytes.len(),
    });
    lines
}

/// Forward-only cached substring search (`ForwardSearch` in Node).
struct ForwardSearch<'a> {
    text: &'a str,
    needle: &'static str,
    searched_from: Option<usize>,
    found: Option<usize>,
}

impl<'a> ForwardSearch<'a> {
    const fn new(text: &'a str, needle: &'static str) -> Self {
        Self {
            text,
            needle,
            searched_from: None,
            found: None,
        }
    }

    fn next(&mut self, from: usize) -> Option<usize> {
        if let Some(sf) = self.searched_from {
            if from >= sf && self.found.is_none_or(|f| from <= f) {
                return self.found;
            }
        }
        self.searched_from = Some(from);
        self.found = self
            .text
            .get(from..)
            .and_then(|s| s.find(self.needle).map(|rel| from + rel));
        self.found
    }
}

/// Linear-time CommonMark raw HTML tag/comment/PI/declaration/CDATA matcher.
pub(super) struct HtmlMatcher<'a> {
    text: &'a str,
    limit: usize,
    comment_end: ForwardSearch<'a>,
    instruction_end: ForwardSearch<'a>,
    declaration_end: ForwardSearch<'a>,
    cdata_end: ForwardSearch<'a>,
    closing_quotes: HashMap<usize, Option<usize>>,
}

impl<'a> HtmlMatcher<'a> {
    pub(super) fn new(text: &'a str, limit: usize) -> Self {
        Self {
            text,
            limit,
            comment_end: ForwardSearch::new(text, "-->"),
            instruction_end: ForwardSearch::new(text, "?>"),
            declaration_end: ForwardSearch::new(text, ">"),
            cdata_end: ForwardSearch::new(text, "]]>"),
            closing_quotes: HashMap::new(),
        }
    }

    fn byte(&self, pos: usize) -> Option<u8> {
        (pos < self.limit).then(|| self.text.as_bytes()[pos])
    }

    fn within(&self, found: Option<usize>, len: usize) -> Option<usize> {
        found.filter(|&f| f + len <= self.limit).map(|f| f + len)
    }

    pub(super) fn match_at(&mut self, pos: usize) -> Option<usize> {
        let next = self.byte(pos + 1)?;
        if next.is_ascii_alphabetic() {
            return self.match_open_tag(pos);
        }
        if next == b'/' {
            return self.match_closing_tag(pos);
        }
        if next == b'?' {
            let found = self.instruction_end.next(pos + 2);
            return self.within(found, 2);
        }
        if next != b'!' {
            return None;
        }
        let rest = &self.text[pos..self.limit];
        if rest.starts_with("<!--") {
            if rest.starts_with("<!-->") {
                return self.within(Some(pos + 4), 1);
            }
            if rest.starts_with("<!--->") {
                return self.within(Some(pos + 5), 1);
            }
            let found = self.comment_end.next(pos + 4);
            return self.within(found, 3);
        }
        if rest.starts_with("<![CDATA[") {
            let found = self.cdata_end.next(pos + 9);
            return self.within(found, 3);
        }
        if self.byte(pos + 2).is_some_and(|b| b.is_ascii_alphabetic()) {
            let found = self.declaration_end.next(pos + 2);
            return self.within(found, 1);
        }
        None
    }

    fn match_open_tag(&mut self, pos: usize) -> Option<usize> {
        let mut idx = self.skip_tag_name(pos + 1);
        if idx == pos + 1 {
            return None;
        }
        loop {
            let after_ws = self.skip_whitespace(idx);
            if after_ws == idx
                || !self
                    .byte(after_ws)
                    .is_some_and(Self::is_attribute_name_start)
            {
                idx = after_ws;
                break;
            }
            idx = self.skip_attribute_name(after_ws);
            let before_eq = self.skip_whitespace(idx);
            if self.byte(before_eq) != Some(b'=') {
                continue;
            }
            let val_start = self.skip_whitespace(before_eq + 1);
            idx = self.skip_attribute_value(val_start)?;
        }
        if self.byte(idx) == Some(b'/') {
            idx += 1;
        }
        (self.byte(idx) == Some(b'>')).then_some(idx + 1)
    }

    fn match_closing_tag(&self, pos: usize) -> Option<usize> {
        let name_end = self.skip_tag_name(pos + 2);
        if name_end == pos + 2 {
            return None;
        }
        let idx = self.skip_whitespace(name_end);
        (self.byte(idx) == Some(b'>')).then_some(idx + 1)
    }

    fn tag_name_end(&self, pos: usize) -> usize {
        self.skip_tag_name(pos)
    }

    fn skip_tag_name(&self, pos: usize) -> usize {
        if !self.byte(pos).is_some_and(|b| b.is_ascii_alphabetic()) {
            return pos;
        }
        let mut idx = pos + 1;
        while self
            .byte(idx)
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            idx += 1;
        }
        idx
    }

    const fn is_attribute_name_start(b: u8) -> bool {
        b.is_ascii_alphabetic() || b == b'_' || b == b':'
    }

    fn skip_attribute_name(&self, pos: usize) -> usize {
        let mut idx = pos + 1;
        while self
            .byte(idx)
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
        {
            idx += 1;
        }
        idx
    }

    fn skip_attribute_value(&mut self, pos: usize) -> Option<usize> {
        let quote = self.byte(pos)?;
        if quote == b'"' || quote == b'\'' {
            let closing = if let Some(&cached) = self.closing_quotes.get(&pos) {
                cached
            } else {
                let found = self
                    .text
                    .get(pos + 1..)
                    .and_then(|s| s.find(char::from(quote)).map(|rel| pos + 1 + rel));
                self.closing_quotes.insert(pos, found);
                found
            };
            return closing.filter(|&c| c < self.limit).map(|c| c + 1);
        }

        let mut idx = pos;
        while let Some(b) = self.byte(idx) {
            if is_whitespace(b) || matches!(b, b'"' | b'\'' | b'=' | b'<' | b'>' | b'`') {
                break;
            }
            idx += 1;
        }
        (idx > pos).then_some(idx)
    }

    fn skip_whitespace(&self, mut pos: usize) -> usize {
        while self.byte(pos).is_some_and(is_whitespace) {
            pos += 1;
        }
        pos
    }
}

// ---------------------------------------------------------------------------
// Blocks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Document,
    BlockQuote,
    List,
    Item,
    Paragraph,
    Heading,
    FencedCode,
    IndentedCode,
    HtmlBlock,
    ThematicBreak,
    Table,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ListMarker {
    is_ordered: bool,
    character: u8,
    marker_offset: usize,
    padding: usize,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ContentLine {
    pub(super) start: usize,
    pub(super) end: usize,
}

struct Block {
    kind: BlockKind,
    parent: Option<usize>,
    top_level_id: usize,
    is_open: bool,
    last_child: Option<usize>,
    child_count: usize,
    list_marker: Option<ListMarker>,
    fence_char: u8,
    fence_len: usize,
    html_block_type: u8,
    lines: Vec<ContentLine>,
    is_first_child_of_item: bool,
    are_definitions_read: bool,
}

pub(super) struct InlineLeaf {
    pub(super) lines: Vec<ContentLine>,
    pub(super) top_level_id: usize,
    pub(super) is_top_level_paragraph: bool,
    pub(super) starts_with_task_marker: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Definition {
    pub(super) url: String,
}

pub(super) struct DataDefinitionRecord {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) url: String,
    pub(super) top_level_id: usize,
}

const HTML_BLOCK_TYPE6_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "base",
    "basefont",
    "blockquote",
    "body",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hr",
    "html",
    "iframe",
    "legend",
    "li",
    "link",
    "main",
    "menu",
    "menuitem",
    "nav",
    "noframes",
    "ol",
    "optgroup",
    "option",
    "p",
    "param",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "ul",
];

#[derive(Debug, Clone, Copy)]
struct ThematicTail {
    start: usize,
    character: u8,
}

fn get_thematic_tail(bytes: &[u8], line_start: usize, line_end: usize) -> ThematicTail {
    let mut start = line_end;
    let mut character = 0u8;
    while start > line_start {
        let b = bytes[start - 1];
        if is_space_or_tab(b) || (character != 0 && b == character) {
            start -= 1;
            continue;
        }
        if character == 0 && matches!(b, b'*' | b'-' | b'_') {
            character = b;
            start -= 1;
            continue;
        }
        break;
    }
    ThematicTail { start, character }
}

fn is_thematic_break_at(bytes: &[u8], pos: usize, line_end: usize, tail: ThematicTail) -> bool {
    if pos >= line_end || tail.character == 0 || bytes[pos] != tail.character || pos < tail.start {
        return false;
    }
    let mut markers = 0usize;
    for &b in &bytes[pos..line_end] {
        if b == tail.character {
            markers += 1;
            if markers >= 3 {
                return true;
            }
        }
    }
    false
}

fn is_blank_rest(bytes: &[u8], pos: usize, line_end: usize) -> bool {
    bytes[pos..line_end].iter().all(|&b| is_space_or_tab(b))
}

fn matches_atx_heading(bytes: &[u8], pos: usize, line_end: usize) -> bool {
    let mut cur = pos;
    while cur < line_end && cur - pos < 6 && bytes[cur] == b'#' {
        cur += 1;
    }
    cur > pos && (cur == line_end || is_space_or_tab(bytes[cur]))
}

fn matches_setext_underline(bytes: &[u8], pos: usize, line_end: usize) -> bool {
    if pos >= line_end {
        return false;
    }
    let ch = bytes[pos];
    if ch != b'=' && ch != b'-' {
        return false;
    }
    let mut cur = pos;
    while cur < line_end && bytes[cur] == ch {
        cur += 1;
    }
    is_blank_rest(bytes, cur, line_end)
}

fn matches_html_block_end(html_type: u8, slice: &str) -> bool {
    match html_type {
        1 => {
            let lower = slice.to_ascii_lowercase();
            lower.contains("</script>")
                || lower.contains("</pre>")
                || lower.contains("</textarea>")
                || lower.contains("</style>")
        }
        2 => slice.contains("-->"),
        3 => slice.contains("?>"),
        4 => slice.contains('>'),
        5 => slice.contains("]]>"),
        _ => false,
    }
}

fn split_table_row(bytes: &[u8], start: usize, end: usize) -> Vec<ContentLine> {
    let mut cells = Vec::new();
    let mut cell_start = start;
    let mut i = start;
    while i < end {
        if bytes[i] == b'\\' {
            i = (i + 2).min(end);
            continue;
        }
        if bytes[i] == b'|' {
            cells.push(ContentLine {
                start: cell_start,
                end: i,
            });
            cell_start = i + 1;
        }
        i += 1;
    }
    cells.push(ContentLine {
        start: cell_start,
        end,
    });

    let mut trimmed: Vec<ContentLine> = cells
        .into_iter()
        .map(|cell| {
            let mut s = cell.start;
            let mut e = cell.end.min(end);
            while s < e && is_space_or_tab(bytes[s]) {
                s += 1;
            }
            while e > s && is_space_or_tab(bytes[e - 1]) {
                e -= 1;
            }
            ContentLine { start: s, end: e }
        })
        .collect();

    if trimmed.len() > 1 && trimmed[0].start == trimmed[0].end {
        trimmed.remove(0);
    }
    if trimmed.len() > 1 && trimmed[trimmed.len() - 1].start == trimmed[trimmed.len() - 1].end {
        trimmed.pop();
    }
    trimmed
}

fn is_table_delimiter_cell(bytes: &[u8], start: usize, end: usize) -> bool {
    let mut s = start;
    let mut e = end;
    while s < e && is_space_or_tab(bytes[s]) {
        s += 1;
    }
    while e > s && is_space_or_tab(bytes[e - 1]) {
        e -= 1;
    }
    if s < e && bytes[s] == b':' {
        s += 1;
    }
    if e > s && bytes[e - 1] == b':' {
        e -= 1;
    }
    e > s && bytes[s..e].iter().all(|&b| b == b'-')
}

pub(super) struct BlockParser<'a> {
    source: &'a str,
    blocks: Vec<Block>,
    top_levels: Vec<usize>,
    pub(super) leaves: Vec<InlineLeaf>,
    pub(super) definitions: HashMap<String, Definition>,
    pub(super) data_definitions: Vec<DataDefinitionRecord>,
    pub(super) other_definitions: Vec<LinkDefinition>,

    tip: usize,
    old_tip: usize,
    last_matched_container: usize,
    all_closed: bool,
    interrupts_paragraph: bool,

    line: SourceLine,
    offset: usize,
    column: usize,
    next_nonspace: usize,
    next_nonspace_column: usize,
    indent: usize,
    indented: bool,
    blank: bool,
    partially_consumed_tab: bool,
    thematic_tail: Option<ThematicTail>,
}

impl<'a> BlockParser<'a> {
    pub(super) fn new(source: &'a str) -> Self {
        let doc = Block {
            kind: BlockKind::Document,
            parent: None,
            top_level_id: 0,
            is_open: true,
            last_child: None,
            child_count: 0,
            list_marker: None,
            fence_char: 0,
            fence_len: 0,
            html_block_type: 0,
            lines: Vec::new(),
            is_first_child_of_item: false,
            are_definitions_read: false,
        };
        Self {
            source,
            blocks: vec![doc],
            top_levels: vec![0],
            leaves: Vec::new(),
            definitions: HashMap::new(),
            data_definitions: Vec::new(),
            other_definitions: Vec::new(),
            tip: 0,
            old_tip: 0,
            last_matched_container: 0,
            all_closed: true,
            interrupts_paragraph: false,
            line: SourceLine { start: 0, end: 0 },
            offset: 0,
            column: 0,
            next_nonspace: 0,
            next_nonspace_column: 0,
            indent: 0,
            indented: false,
            blank: false,
            partially_consumed_tab: false,
            thematic_tail: None,
        }
    }

    pub(super) fn top_level_end(&self, id: usize) -> usize {
        self.top_levels[id]
    }

    pub(super) fn parse(&mut self) {
        for line in split_lines(self.source) {
            self.incorporate_line(line);
        }
        while self.tip != 0 {
            let tip = self.tip;
            self.finalize(tip);
        }
    }

    fn incorporate_line(&mut self, line: SourceLine) {
        self.line = line;
        self.offset = line.start;
        self.column = 0;
        self.blank = false;
        self.partially_consumed_tab = false;
        self.thematic_tail = None;
        self.old_tip = self.tip;

        let mut container = 0usize;
        while let Some(last_child) = self.blocks[container].last_child {
            if !self.blocks[last_child].is_open {
                break;
            }
            container = last_child;
            self.find_next_nonspace();
            match self.continue_block(container) {
                0 => {}
                1 => {
                    container = self.blocks[container].parent.unwrap_or(0);
                    break;
                }
                _ => {
                    self.mark_line_in_top_level(container);
                    return;
                }
            }
        }

        self.all_closed = container == self.old_tip;
        self.last_matched_container = container;
        self.interrupts_paragraph = self.blocks[container].kind == BlockKind::Paragraph
            || self.blocks[self.old_tip].kind == BlockKind::IndentedCode;

        let mut matched_leaf = matches!(
            self.blocks[container].kind,
            BlockKind::FencedCode | BlockKind::IndentedCode | BlockKind::HtmlBlock
        );

        while !matched_leaf {
            self.find_next_nonspace();
            if !self.indented && !self.may_start_block(self.next_nonspace) {
                self.advance_next_nonspace();
                break;
            }
            match self.try_block_starts(container) {
                0 => {
                    self.advance_next_nonspace();
                    break;
                }
                1 => {
                    container = self.tip;
                }
                _ => {
                    container = self.tip;
                    matched_leaf = true;
                }
            }
        }

        if !self.all_closed && !self.blank && self.blocks[self.tip].kind == BlockKind::Paragraph {
            let tip = self.tip;
            self.add_line(tip);
        } else {
            self.close_unmatched_blocks();
            let kind = self.blocks[container].kind;
            if kind == BlockKind::Paragraph && self.becomes_table(container) {
                // Converted to Table.
            } else if matches!(
                kind,
                BlockKind::Paragraph
                    | BlockKind::Table
                    | BlockKind::FencedCode
                    | BlockKind::IndentedCode
                    | BlockKind::HtmlBlock
            ) {
                self.add_line(container);
                let html_type = self.blocks[container].html_block_type;
                if kind == BlockKind::HtmlBlock
                    && (1..=5).contains(&html_type)
                    && matches_html_block_end(html_type, &self.source[self.offset..self.line.end])
                {
                    self.mark_line_in_top_level(container);
                    self.finalize(container);
                    return;
                }
            } else if self.offset < self.line.end && !self.blank {
                container = self.add_child(BlockKind::Paragraph);
                self.advance_next_nonspace();
                self.add_line(container);
            }
        }

        let tip = self.tip;
        self.mark_line_in_top_level(tip);
    }

    fn mark_line_in_top_level(&mut self, block_id: usize) {
        if block_id == 0 {
            return;
        }
        if !is_blank_rest(self.source.as_bytes(), self.line.start, self.line.end) {
            let tl = self.blocks[block_id].top_level_id;
            self.top_levels[tl] = self.line.end;
        }
    }

    fn continue_block(&mut self, block_id: usize) -> u8 {
        match self.blocks[block_id].kind {
            BlockKind::BlockQuote => {
                if !self.indented && self.peek(self.next_nonspace) == Some(b'>') {
                    self.advance_next_nonspace();
                    self.advance_offset(1, false);
                    if self.peek(self.offset).is_some_and(is_space_or_tab) {
                        self.advance_offset(1, true);
                    }
                    0
                } else {
                    1
                }
            }
            BlockKind::Item => {
                let Some(marker) = self.blocks[block_id].list_marker else {
                    return 1;
                };
                if self.blank {
                    if self.blocks[block_id].child_count == 0 {
                        return 1;
                    }
                    self.advance_next_nonspace();
                } else if self.indent >= marker.marker_offset + marker.padding {
                    self.advance_offset(marker.marker_offset + marker.padding, true);
                } else {
                    return 1;
                }
                0
            }
            BlockKind::List => 0,
            BlockKind::FencedCode => {
                let fch = self.blocks[block_id].fence_char;
                let flen = self.blocks[block_id].fence_len;
                if self.indent <= 3
                    && self.peek(self.next_nonspace) == Some(fch)
                    && self.closes_fence(fch, flen)
                {
                    self.finalize(block_id);
                    2
                } else {
                    0
                }
            }
            BlockKind::IndentedCode => {
                if self.indent >= CODE_INDENT {
                    self.advance_offset(CODE_INDENT, true);
                    0
                } else if self.blank {
                    self.advance_next_nonspace();
                    0
                } else {
                    1
                }
            }
            BlockKind::HtmlBlock => {
                let ht = self.blocks[block_id].html_block_type;
                if self.blank && (ht == 6 || ht == 7) {
                    1
                } else {
                    0
                }
            }
            BlockKind::Paragraph | BlockKind::Table => u8::from(self.blank),
            _ => 1,
        }
    }

    fn closes_fence(&self, fch: u8, flen: usize) -> bool {
        let bytes = self.source.as_bytes();
        let mut idx = self.next_nonspace;
        while idx < self.line.end && bytes[idx] == fch {
            idx += 1;
        }
        idx - self.next_nonspace >= flen && is_blank_rest(bytes, idx, self.line.end)
    }

    fn try_block_starts(&mut self, container: usize) -> u8 {
        let pos = self.next_nonspace;
        let code = self.peek(pos);
        let bytes = self.source.as_bytes();

        if !self.indented && code == Some(b'>') {
            self.advance_next_nonspace();
            self.advance_offset(1, false);
            if self.peek(self.offset).is_some_and(is_space_or_tab) {
                self.advance_offset(1, true);
            }
            self.close_unmatched_blocks();
            self.add_child(BlockKind::BlockQuote);
            return 1;
        }

        if !self.indented && matches_atx_heading(bytes, pos, self.line.end) {
            self.close_unmatched_blocks();
            let heading = self.add_child(BlockKind::Heading);
            let content = self.get_heading_content(pos);
            self.blocks[heading].lines.push(content);
            self.offset = self.line.end;
            return 2;
        }

        if !self.indented {
            let flen = self.get_opening_fence_length(pos);
            if flen > 0 {
                self.close_unmatched_blocks();
                let fence = self.add_child(BlockKind::FencedCode);
                self.blocks[fence].fence_char = code.unwrap_or(0);
                self.blocks[fence].fence_len = flen;
                self.offset = self.line.end;
                return 2;
            }
        }

        if !self.indented && code == Some(b'<') {
            let html_type = self.get_html_block_start(pos, container);
            if html_type == 7
                && !self.all_closed
                && self.blocks[self.tip].kind == BlockKind::Paragraph
            {
                let tip = self.tip;
                self.finalize(tip);
                self.all_closed = true;
                let html = self.add_child(BlockKind::HtmlBlock);
                self.blocks[html].html_block_type = html_type;
                return 2;
            }
            if html_type > 0 {
                self.close_unmatched_blocks();
                let html = self.add_child(BlockKind::HtmlBlock);
                self.blocks[html].html_block_type = html_type;
                return 2;
            }
        }

        if !self.indented
            && self.blocks[container].kind == BlockKind::Paragraph
            && matches_setext_underline(bytes, pos, self.line.end)
        {
            self.close_unmatched_blocks();
            self.read_definitions(container);
            if !self.blocks[container].lines.is_empty() {
                self.blocks[container].kind = BlockKind::Heading;
                self.offset = self.line.end;
                return 2;
            }
        }

        if !self.indented && self.is_thematic_break(pos) {
            self.close_unmatched_blocks();
            self.add_child(BlockKind::ThematicBreak);
            self.offset = self.line.end;
            return 2;
        }

        if !self.indented || self.blocks[container].kind == BlockKind::List {
            if let Some(marker) = self.parse_list_marker(container) {
                self.close_unmatched_blocks();
                let container_marker = self.blocks[container].list_marker;
                if self.blocks[self.tip].kind != BlockKind::List
                    || !lists_match(container_marker, marker)
                {
                    let list = self.add_child(BlockKind::List);
                    self.blocks[list].list_marker = Some(marker);
                }
                let item = self.add_child(BlockKind::Item);
                self.blocks[item].list_marker = Some(marker);
                return 1;
            }
        }

        if self.indented
            && !matches!(
                self.blocks[self.tip].kind,
                BlockKind::Paragraph | BlockKind::Table
            )
            && !self.blank
        {
            self.advance_offset(CODE_INDENT, true);
            self.close_unmatched_blocks();
            self.add_child(BlockKind::IndentedCode);
            return 2;
        }

        0
    }

    fn is_thematic_break(&mut self, pos: usize) -> bool {
        let tail = *self.thematic_tail.get_or_insert_with(|| {
            get_thematic_tail(self.source.as_bytes(), self.line.start, self.line.end)
        });
        is_thematic_break_at(self.source.as_bytes(), pos, self.line.end, tail)
    }

    fn may_start_block(&self, pos: usize) -> bool {
        let Some(b) = self.peek(pos) else {
            return false;
        };
        matches!(
            b,
            b'#' | b'`' | b'~' | b'*' | b'+' | b'_' | b'=' | b'<' | b'>' | b'-'
        ) || b.is_ascii_digit()
    }

    fn get_heading_content(&self, pos: usize) -> ContentLine {
        let bytes = self.source.as_bytes();
        let mut start = pos;
        while start < self.line.end && bytes[start] == b'#' {
            start += 1;
        }
        while start < self.line.end && is_space_or_tab(bytes[start]) {
            start += 1;
        }
        let mut end = self.line.end;
        while end > start && is_space_or_tab(bytes[end - 1]) {
            end -= 1;
        }
        let mut closing_start = end;
        while closing_start > start && bytes[closing_start - 1] == b'#' {
            closing_start -= 1;
        }
        if closing_start == start {
            end = start;
        } else if closing_start < end && is_space_or_tab(bytes[closing_start - 1]) {
            end = closing_start;
            while end > start && is_space_or_tab(bytes[end - 1]) {
                end -= 1;
            }
        }
        ContentLine { start, end }
    }

    fn get_opening_fence_length(&self, pos: usize) -> usize {
        let bytes = self.source.as_bytes();
        let Some(ch) = self.peek(pos) else {
            return 0;
        };
        if ch != b'`' && ch != b'~' {
            return 0;
        }
        let mut idx = pos;
        while idx < self.line.end && bytes[idx] == ch {
            idx += 1;
        }
        let len = idx - pos;
        if len < 3 {
            return 0;
        }
        if ch == b'`' && bytes[idx..self.line.end].contains(&b'`') {
            return 0;
        }
        len
    }

    fn get_html_block_start(&self, pos: usize, container: usize) -> u8 {
        let rest = &self.source[pos..self.line.end];
        let rb = rest.as_bytes();

        // Type 1: <script, <pre, <textarea, <style
        for kw in ["<script", "<pre", "<textarea", "<style"] {
            if rb.len() >= kw.len()
                && rb[..kw.len()].eq_ignore_ascii_case(kw.as_bytes())
                && rb
                    .get(kw.len())
                    .is_none_or(|&b| is_space_or_tab(b) || b == b'>')
            {
                return 1;
            }
        }
        if rest.starts_with("<!--") {
            return 2;
        }
        if rest.starts_with("<?") {
            return 3;
        }
        if rb.len() >= 3 && rb[0] == b'<' && rb[1] == b'!' && rb[2].is_ascii_alphabetic() {
            return 4;
        }
        if rest.starts_with("<![CDATA[") {
            return 5;
        }

        // Type 6: block-level HTML tags
        let is_closing = rb.get(1) == Some(&b'/');
        let name_start = if is_closing { 2 } else { 1 };
        let mut name_end = name_start;
        while rb.get(name_end).is_some_and(u8::is_ascii_alphanumeric) {
            name_end += 1;
        }
        if name_end > name_start {
            let tag_lower = rest[name_start..name_end].to_ascii_lowercase();
            let after = rb.get(name_end).copied();
            let valid_after = match after {
                None => true,
                Some(b) if is_space_or_tab(b) || b == b'>' => true,
                Some(b'/') => rb.get(name_end + 1) == Some(&b'>'),
                _ => false,
            };
            if valid_after && HTML_BLOCK_TYPE6_TAGS.contains(&tag_lower.as_str()) {
                return 6;
            }
        }

        if self.blocks[container].kind == BlockKind::Paragraph {
            return 0;
        }

        let mut matcher = HtmlMatcher::new(self.source, self.line.end);
        let tag_start = pos + if is_closing { 2 } else { 1 };
        let tag_end = matcher.tag_name_end(tag_start);
        let name = &self.source[tag_start..tag_end];
        if name.is_empty()
            || (!is_closing
                && matches!(
                    name.to_ascii_lowercase().as_str(),
                    "script" | "style" | "pre" | "textarea"
                ))
        {
            return 0;
        }
        let end = if is_closing {
            matcher.match_closing_tag(pos)
        } else {
            matcher.match_open_tag(pos)
        };
        match end {
            Some(end_pos) if is_blank_rest(self.source.as_bytes(), end_pos, self.line.end) => 7,
            _ => 0,
        }
    }

    fn parse_list_marker(&mut self, container: usize) -> Option<ListMarker> {
        if self.indent >= CODE_INDENT {
            return None;
        }
        let interrupts =
            self.blocks[container].kind == BlockKind::Paragraph || self.interrupts_paragraph;
        let pos = self.next_nonspace;
        let bytes = self.source.as_bytes();
        let b = self.peek(pos)?;

        let (marker_len, mut marker) = if matches!(b, b'*' | b'+' | b'-') {
            (
                1usize,
                ListMarker {
                    is_ordered: false,
                    character: b,
                    marker_offset: self.indent,
                    padding: 0,
                },
            )
        } else if b.is_ascii_digit() {
            let mut cur = pos;
            while cur < self.line.end && cur - pos < 9 && bytes[cur].is_ascii_digit() {
                cur += 1;
            }
            let delim = *bytes.get(cur)?;
            if cur >= self.line.end || !matches!(delim, b'.' | b')') {
                return None;
            }
            let num: usize = self.source[pos..cur].parse().ok()?;
            if interrupts && num != 1 {
                return None;
            }
            (
                cur - pos + 1,
                ListMarker {
                    is_ordered: true,
                    character: delim,
                    marker_offset: self.indent,
                    padding: 0,
                },
            )
        } else {
            return None;
        };

        if let Some(next) = self.peek(pos + marker_len) {
            if !is_space_or_tab(next) {
                return None;
            }
        }

        if interrupts && is_blank_rest(bytes, pos + marker_len, self.line.end) {
            return None;
        }

        self.advance_next_nonspace();
        self.advance_offset(marker_len, true);

        let spaces_start_col = self.column;
        let spaces_start_off = self.offset;
        loop {
            self.advance_offset(1, true);
            if !(self.column - spaces_start_col < 5
                && self.peek(self.offset).is_some_and(is_space_or_tab))
            {
                break;
            }
        }

        let is_blank_item = self.peek(self.offset).is_none();
        let spaces_after = self.column - spaces_start_col;
        if !(1..5).contains(&spaces_after) || is_blank_item {
            marker.padding = marker_len + 1;
            self.column = spaces_start_col;
            self.offset = spaces_start_off;
            if self.peek(self.offset).is_some_and(is_space_or_tab) {
                self.advance_offset(1, true);
            }
        } else {
            marker.padding = marker_len + spaces_after;
        }

        Some(marker)
    }

    fn becomes_table(&mut self, paragraph: usize) -> bool {
        if self.blocks[paragraph].lines.len() != 1 {
            return false;
        }
        let header = self.blocks[paragraph].lines[0];
        let bytes = self.source.as_bytes();

        let mut has_pipe = false;
        for &b in &bytes[self.offset..self.line.end] {
            if b == b'|' {
                has_pipe = true;
            } else if b != b':' && b != b'-' && !is_space_or_tab(b) {
                return false;
            }
        }
        if !has_pipe || !bytes[header.start..header.end].contains(&b'|') {
            return false;
        }

        let delim_cells = split_table_row(bytes, self.offset, self.line.end);
        if !delim_cells
            .iter()
            .all(|c| is_table_delimiter_cell(bytes, c.start, c.end))
        {
            return false;
        }
        if delim_cells.len() != split_table_row(bytes, header.start, header.end).len() {
            return false;
        }

        self.blocks[paragraph].kind = BlockKind::Table;
        true
    }

    fn add_line(&mut self, block_id: usize) {
        if matches!(
            self.blocks[block_id].kind,
            BlockKind::Paragraph | BlockKind::Table
        ) {
            let start = if self.partially_consumed_tab {
                (self.offset + 1).min(self.line.end)
            } else {
                self.offset
            };
            self.blocks[block_id].lines.push(ContentLine {
                start,
                end: self.line.end,
            });
        }
    }

    fn add_child(&mut self, kind: BlockKind) -> usize {
        while !can_contain(self.blocks[self.tip].kind, kind) {
            let tip = self.tip;
            self.finalize(tip);
        }
        let parent = self.tip;
        let top_level_id = if parent == 0 {
            let id = self.top_levels.len();
            self.top_levels.push(self.line.end);
            id
        } else {
            self.blocks[parent].top_level_id
        };
        let is_first_child_of_item =
            self.blocks[parent].kind == BlockKind::Item && self.blocks[parent].child_count == 0;
        let child_id = self.blocks.len();
        self.blocks.push(Block {
            kind,
            parent: Some(parent),
            top_level_id,
            is_open: true,
            last_child: None,
            child_count: 0,
            list_marker: None,
            fence_char: 0,
            fence_len: 0,
            html_block_type: 0,
            lines: Vec::new(),
            is_first_child_of_item,
            are_definitions_read: false,
        });
        self.blocks[parent].last_child = Some(child_id);
        self.blocks[parent].child_count += 1;
        self.tip = child_id;
        child_id
    }

    fn close_unmatched_blocks(&mut self) {
        if self.all_closed {
            return;
        }
        while self.old_tip != self.last_matched_container {
            let old = self.old_tip;
            let parent = self.blocks[old].parent.unwrap_or(0);
            self.finalize(old);
            self.old_tip = parent;
        }
        self.all_closed = true;
    }

    fn finalize(&mut self, block_id: usize) {
        self.blocks[block_id].is_open = false;
        if self.blocks[block_id].kind == BlockKind::Paragraph {
            self.read_definitions(block_id);
        }

        let kind = self.blocks[block_id].kind;
        let top_level_id = self.blocks[block_id].top_level_id;
        let parent = self.blocks[block_id].parent;
        let is_first_child_of_item = self.blocks[block_id].is_first_child_of_item;

        if matches!(kind, BlockKind::Paragraph | BlockKind::Heading)
            && !self.blocks[block_id].lines.is_empty()
        {
            let lines = std::mem::take(&mut self.blocks[block_id].lines);
            self.leaves.push(InlineLeaf {
                lines,
                top_level_id,
                is_top_level_paragraph: kind == BlockKind::Paragraph && parent == Some(0),
                starts_with_task_marker: kind == BlockKind::Paragraph && is_first_child_of_item,
            });
        } else if kind == BlockKind::Table {
            let rows = std::mem::take(&mut self.blocks[block_id].lines);
            let bytes = self.source.as_bytes();
            for row in rows {
                for cell in split_table_row(bytes, row.start, row.end) {
                    self.leaves.push(InlineLeaf {
                        lines: vec![cell],
                        top_level_id,
                        is_top_level_paragraph: false,
                        starts_with_task_marker: false,
                    });
                }
            }
        }

        if self.tip == block_id {
            self.tip = parent.unwrap_or(0);
        }
    }

    fn read_definitions(&mut self, paragraph: usize) {
        if self.blocks[paragraph].are_definitions_read
            || self.blocks[paragraph].lines.is_empty()
            || self
                .source
                .as_bytes()
                .get(self.blocks[paragraph].lines[0].start)
                != Some(&b'[')
        {
            self.blocks[paragraph].are_definitions_read = true;
            return;
        }
        self.blocks[paragraph].are_definitions_read = true;

        let content = LeafText::new(self.source, &self.blocks[paragraph].lines);
        let top_level_id = self.blocks[paragraph].top_level_id;
        let mut pos = 0usize;

        while content.text.as_bytes().get(pos) == Some(&b'[') {
            let Some(def) = parse_definition(&content.text, pos) else {
                break;
            };
            let label = content.text[def.label_start..def.label_end].to_owned();
            let destination = content.text[def.destination_start..def.destination_end].to_owned();
            let start = content.to_source(pos);
            let end = content.to_source(def.last_line_end);

            if is_data_url(&def.url) {
                self.data_definitions.push(DataDefinitionRecord {
                    start,
                    end,
                    url: def.url.clone(),
                    top_level_id,
                });
            } else {
                self.other_definitions.push(LinkDefinition {
                    start,
                    end,
                    label: label.clone(),
                    destination,
                });
            }

            let normalized = normalize_label(&label);
            self.definitions
                .entry(normalized)
                .or_insert(Definition { url: def.url });
            pos = def.end;
        }

        if pos > 0 {
            self.blocks[paragraph].lines = content.lines_from(pos);
        }
    }

    fn peek(&self, pos: usize) -> Option<u8> {
        (pos < self.line.end).then(|| self.source.as_bytes()[pos])
    }

    fn find_next_nonspace(&mut self) {
        let bytes = self.source.as_bytes();
        let mut idx = self.offset;
        let mut col = self.column;
        while idx < self.line.end {
            match bytes[idx] {
                b' ' => {
                    idx += 1;
                    col += 1;
                }
                b'\t' => {
                    idx += 1;
                    col += TAB_STOP - (col % TAB_STOP);
                }
                _ => break,
            }
        }
        self.blank = idx >= self.line.end;
        self.next_nonspace = idx;
        self.next_nonspace_column = col;
        self.indent = col - self.column;
        self.indented = self.indent >= CODE_INDENT;
    }

    fn advance_next_nonspace(&mut self) {
        self.offset = self.next_nonspace;
        self.column = self.next_nonspace_column;
        self.partially_consumed_tab = false;
    }

    fn advance_offset(&mut self, count: usize, columns: bool) {
        let bytes = self.source.as_bytes();
        let mut remaining = count;
        while remaining > 0 && self.offset < self.line.end {
            if bytes[self.offset] == b'\t' {
                let chars_to_tab = TAB_STOP - (self.column % TAB_STOP);
                if columns {
                    self.partially_consumed_tab = chars_to_tab > remaining;
                    let advance = chars_to_tab.min(remaining);
                    self.column += advance;
                    if !self.partially_consumed_tab {
                        self.offset += 1;
                    }
                    remaining -= advance;
                } else {
                    self.partially_consumed_tab = false;
                    self.column += chars_to_tab;
                    self.offset += 1;
                    remaining -= 1;
                }
            } else {
                self.partially_consumed_tab = false;
                self.offset += 1;
                self.column += 1;
                remaining -= 1;
            }
        }
    }
}

const fn can_contain(parent: BlockKind, child: BlockKind) -> bool {
    match parent {
        BlockKind::Document | BlockKind::BlockQuote | BlockKind::Item => {
            !matches!(child, BlockKind::Item)
        }
        BlockKind::List => matches!(child, BlockKind::Item),
        _ => false,
    }
}

fn lists_match(a: Option<ListMarker>, b: ListMarker) -> bool {
    a.is_some_and(|lm| lm.is_ordered == b.is_ordered && lm.character == b.character)
}

// ---------------------------------------------------------------------------
// LeafText
// ---------------------------------------------------------------------------

pub(super) struct LeafText {
    pub(super) text: String,
    lines: Vec<ContentLine>,
    line_starts: Vec<usize>,
}

impl LeafText {
    pub(super) fn new(source: &str, lines: &[ContentLine]) -> Self {
        let mut line_starts = Vec::with_capacity(lines.len());
        let mut text = String::new();
        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            line_starts.push(text.len());
            text.push_str(&source[line.start..line.end]);
        }
        Self {
            text,
            lines: lines.to_vec(),
            line_starts,
        }
    }

    pub(super) fn to_source(&self, pos: usize) -> usize {
        let idx = self.line_index_of(pos);
        let line = self.lines[idx];
        (line.start + (pos - self.line_starts[idx])).min(line.end)
    }

    fn lines_from(&self, pos: usize) -> Vec<ContentLine> {
        if pos >= self.text.len() {
            return Vec::new();
        }
        self.lines[self.line_index_of(pos)..].to_vec()
    }

    pub(super) fn line_index_of(&self, pos: usize) -> usize {
        let mut low = 0usize;
        let mut high = self.line_starts.len().saturating_sub(1);
        while low < high {
            let mid = (low + high + 1) >> 1;
            if self.line_starts[mid] <= pos {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        low
    }
}

// ---------------------------------------------------------------------------
// Link labels, destinations, titles, definitions
// ---------------------------------------------------------------------------

pub(super) struct ScannedLabel {
    pub(super) content_start: usize,
    pub(super) content_end: usize,
    pub(super) end: usize,
}

pub(super) fn scan_link_label(text: &str, pos: usize) -> Option<ScannedLabel> {
    let bytes = text.as_bytes();
    let mut idx = pos + 1;
    let mut units = 0usize;

    while idx < bytes.len() && units <= MAX_LINK_LABEL_LENGTH {
        let b = bytes[idx];
        if b == b'\\' && idx + 1 < bytes.len() {
            if is_ascii_punctuation(bytes[idx + 1]) {
                units += 2;
                idx += 2;
            } else {
                units += 1;
                idx += 1;
            }
            continue;
        }
        if b == b'[' {
            return None;
        }
        if b == b']' {
            return Some(ScannedLabel {
                content_start: pos + 1,
                content_end: idx,
                end: idx + 1,
            });
        }
        let ch = text[idx..].chars().next().unwrap_or('\0');
        units += ch.len_utf16();
        idx += ch.len_utf8();
    }

    None
}

pub(super) fn is_valid_label(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    let mut has_content = false;
    let mut units = 0usize;
    let mut idx = start;

    while idx < end {
        let b = bytes[idx];
        if b == b'\\' {
            has_content = true;
            if idx + 1 < end {
                let next_ch = text[idx + 1..end].chars().next().unwrap_or('\0');
                units += 1 + next_ch.len_utf16();
                idx += 1 + next_ch.len_utf8();
            } else {
                units += 1;
                idx += 1;
            }
            if units > MAX_LINK_LABEL_LENGTH {
                return false;
            }
            continue;
        }
        if b == b'[' || b == b']' {
            return false;
        }
        if !is_whitespace(b) {
            has_content = true;
        }
        let ch = text[idx..end].chars().next().unwrap_or('\0');
        units += ch.len_utf16();
        if units > MAX_LINK_LABEL_LENGTH {
            return false;
        }
        idx += ch.len_utf8();
    }

    has_content
}

pub(super) fn skip_spaces_and_tabs(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && is_space_or_tab(bytes[pos]) {
        pos += 1;
    }
    pos
}

pub(super) fn skip_spaces_tabs_and_one_lf(bytes: &[u8], pos: usize) -> usize {
    let mut idx = skip_spaces_and_tabs(bytes, pos);
    if idx < bytes.len() && bytes[idx] == b'\n' {
        idx = skip_spaces_and_tabs(bytes, idx + 1);
    }
    idx
}

pub(super) struct ScannedDestination {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) url: String,
}

pub(super) fn scan_destination(text: &str, pos: usize) -> Option<ScannedDestination> {
    let bytes = text.as_bytes();
    if bytes.get(pos) == Some(&b'<') {
        let mut idx = pos + 1;
        while idx < bytes.len() {
            let b = bytes[idx];
            if b == b'\\' && idx + 1 < bytes.len() {
                idx += if is_ascii_punctuation(bytes[idx + 1]) {
                    2
                } else {
                    1
                };
                continue;
            }
            if b == b'>' {
                return Some(ScannedDestination {
                    start: pos,
                    end: idx + 1,
                    url: unescape_backslashes(&text[pos + 1..idx]),
                });
            }
            if b == b'<' || is_line_ending(b) {
                return None;
            }
            idx += 1;
        }
        return None;
    }

    let mut idx = pos;
    let mut depth = 0usize;
    while idx < bytes.len() {
        let b = bytes[idx];
        if b == b'\\' && idx + 1 < bytes.len() && is_ascii_punctuation(bytes[idx + 1]) {
            idx += 2;
            continue;
        }
        if b == b'(' {
            depth += 1;
            if depth > MAX_DESTINATION_PARENTHESIS_DEPTH {
                return None;
            }
        } else if b == b')' {
            if depth == 0 {
                break;
            }
            depth -= 1;
        } else if b <= b' ' || b == 0x7f {
            break;
        }
        idx += 1;
    }

    if idx == pos || depth != 0 {
        return None;
    }
    Some(ScannedDestination {
        start: pos,
        end: idx,
        url: unescape_backslashes(&text[pos..idx]),
    })
}

pub(super) struct TitleScanner<'a> {
    text: &'a str,
    closers: HashMap<usize, Option<usize>>,
}

impl<'a> TitleScanner<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self {
            text,
            closers: HashMap::new(),
        }
    }

    pub(super) fn scan(&mut self, pos: usize) -> Option<usize> {
        let bytes = self.text.as_bytes();
        let opener = *bytes.get(pos)?;
        if !matches!(opener, b'"' | b'\'' | b'(') {
            return None;
        }
        if let Some(&remembered) = self.closers.get(&pos) {
            return remembered;
        }
        let closer = if opener == b'(' { b')' } else { opener };
        let mut end = None;
        let mut idx = pos + 1;
        while idx < bytes.len() {
            let b = bytes[idx];
            if b == b'\\' && idx + 1 < bytes.len() {
                idx += if is_ascii_punctuation(bytes[idx + 1]) {
                    2
                } else {
                    1
                };
                continue;
            }
            if b == closer {
                end = Some(idx + 1);
                break;
            }
            idx += 1;
        }
        self.closers.insert(pos, end);
        end
    }
}

struct ParsedDefinition {
    label_start: usize,
    label_end: usize,
    destination_start: usize,
    destination_end: usize,
    url: String,
    last_line_end: usize,
    end: usize,
}

fn parse_definition(text: &str, pos: usize) -> Option<ParsedDefinition> {
    let bytes = text.as_bytes();
    let label = scan_link_label(text, pos)?;
    if !is_valid_label(text, label.content_start, label.content_end)
        || bytes.get(label.end) != Some(&b':')
    {
        return None;
    }

    let dest_start = skip_spaces_tabs_and_one_lf(bytes, label.end + 1);
    let dest = scan_destination(text, dest_start)?;

    let line_end_after = |from: usize| -> Option<usize> {
        let e = skip_spaces_and_tabs(bytes, from);
        (e >= bytes.len() || bytes[e] == b'\n').then_some(e)
    };

    let title_start = skip_spaces_tabs_and_one_lf(bytes, dest.end);
    let mut last_line_end = None;
    if title_start > dest.end {
        if let Some(title_end) = TitleScanner::new(text).scan(title_start) {
            last_line_end = line_end_after(title_end);
        }
    }
    if last_line_end.is_none() {
        last_line_end = line_end_after(dest.end);
    }
    let last_line_end = last_line_end?;

    Some(ParsedDefinition {
        label_start: label.content_start,
        label_end: label.content_end,
        destination_start: dest.start,
        destination_end: dest.end,
        url: dest.url,
        last_line_end,
        end: (last_line_end + 1).min(text.len()),
    })
}

/// Whether `source[start..end]`, if placed at the start of a text, could start
/// a non-paragraph block (`startsBlockOnItsOwn` in Node).
pub(super) fn starts_block_on_its_own(source: &str, start: usize, end: usize) -> bool {
    let bytes = source.as_bytes();
    if start >= end {
        return false;
    }
    let b = bytes[start];
    if matches!(b, b'>' | b'#' | b'`' | b'~' | b'<') {
        return true;
    }
    if matches!(b, b'*' | b'+' | b'-') && (start + 1 >= end || is_space_or_tab(bytes[start + 1])) {
        return true;
    }
    if b.is_ascii_digit() {
        let mut cur = start;
        while cur < end && cur - start < 9 && bytes[cur].is_ascii_digit() {
            cur += 1;
        }
        if cur < end
            && matches!(bytes[cur], b'.' | b')')
            && (cur + 1 >= end || is_space_or_tab(bytes[cur + 1]))
        {
            return true;
        }
    }
    if is_thematic_break_at(bytes, start, end, get_thematic_tail(bytes, start, end)) {
        return true;
    }
    bytes[start..end].contains(&b'|')
}

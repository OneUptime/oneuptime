//! CommonMark + GFM block parser for `MarkdownDataUrls`.

use super::super::{contains_data_scheme, is_data_url, LinkDefinition};
use super::scanners::parse_definition;
use super::{
    is_space_or_tab, normalize_label, split_lines, HtmlMatcher, LeafText, SourceLine, TitleScanner,
    CODE_INDENT, TAB_STOP,
};
use std::collections::HashMap;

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
pub(in super::super) struct ContentLine {
    pub(in super::super) start: usize,
    pub(in super::super) end: usize,
}

struct Block {
    kind: BlockKind,
    parent: Option<usize>,
    top_level_id: usize,
    child_count: usize,
    list_marker: Option<ListMarker>,
    fence_char: u8,
    fence_len: usize,
    html_block_type: u8,
    lines: Vec<ContentLine>,
    is_first_child_of_item: bool,
    are_definitions_read: bool,
}

pub(in super::super) struct InlineLeaf {
    pub(in super::super) lines: Vec<ContentLine>,
    pub(in super::super) top_level_id: usize,
    pub(in super::super) is_top_level_paragraph: bool,
    pub(in super::super) starts_with_task_marker: bool,
}

impl InlineLeaf {
    pub(in super::super) fn has_data_scheme(&self, source: &str) -> bool {
        let mut lines = self.lines.iter();
        lines.any(|line| contains_data_scheme(&source[line.start..line.end]))
    }
}

#[derive(Debug, Clone)]
pub(in super::super) struct Definition {
    pub(in super::super) url: String,
}

pub(in super::super) struct DataDefinitionRecord {
    pub(in super::super) start: usize,
    pub(in super::super) end: usize,
    pub(in super::super) url: String,
    pub(in super::super) top_level_id: usize,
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
pub(super) struct ThematicTail {
    start: usize,
    character: u8,
}

pub(super) fn get_thematic_tail(bytes: &[u8], line_start: usize, line_end: usize) -> ThematicTail {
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

pub(super) fn is_thematic_break_at(
    bytes: &[u8],
    pos: usize,
    line_end: usize,
    tail: ThematicTail,
) -> bool {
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

pub(in super::super) struct BlockParser<'a> {
    source: &'a str,
    blocks: Vec<Block>,
    top_levels: Vec<usize>,
    pub(in super::super) leaves: Vec<InlineLeaf>,
    pub(in super::super) definitions: HashMap<String, Definition>,
    pub(in super::super) data_definitions: Vec<DataDefinitionRecord>,
    pub(in super::super) other_definitions: Vec<LinkDefinition>,

    /// The open blocks, each the parent of the next: the document first, the tip last.
    open_blocks: Vec<usize>,
    /// Where in `open_blocks` the blocks are that are no lists and no items of one.
    open_besides_lists: Vec<usize>,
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
    pub(in super::super) fn new(source: &'a str) -> Self {
        let doc = Block {
            kind: BlockKind::Document,
            parent: None,
            top_level_id: 0,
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
            open_blocks: vec![0],
            open_besides_lists: vec![0],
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

    pub(in super::super) fn top_level_end(&self, id: usize) -> usize {
        self.top_levels[id]
    }

    pub(in super::super) fn parse(&mut self) {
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
        let mut depth = 1usize;
        while let Some(&open) = self.open_blocks.get(depth) {
            self.find_next_nonspace();
            let passed = if self.blank {
                self.lists_from(depth)
            } else {
                0
            };
            if passed > 0 {
                container = self.open_blocks[depth + passed - 1];
                depth += passed;
                self.advance_next_nonspace();
                continue;
            }
            container = open;
            depth += 1;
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

    /// How many lists, and items with something in them, the open blocks from `depth` on begin
    /// with. A line with nothing more on it goes on in all of them: they are passed at once, as a
    /// text can have as many such lines as it has levels.
    fn lists_from(&self, depth: usize) -> usize {
        let next = (self.open_besides_lists).partition_point(|&place| place < depth);
        let open = self.open_blocks.len();
        let end = self.open_besides_lists.get(next).copied().unwrap_or(open);
        // Only the last open block can be an item with nothing in it.
        let is_empty_item = end == open
            && self.blocks[self.tip].kind == BlockKind::Item
            && self.blocks[self.tip].child_count == 0;
        (end - depth).saturating_sub(usize::from(is_empty_item))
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
            child_count: 0,
            list_marker: None,
            fence_char: 0,
            fence_len: 0,
            html_block_type: 0,
            lines: Vec::new(),
            is_first_child_of_item,
            are_definitions_read: false,
        });
        self.blocks[parent].child_count += 1;
        if !matches!(kind, BlockKind::List | BlockKind::Item) {
            self.open_besides_lists.push(self.open_blocks.len());
        }
        self.open_blocks.push(child_id);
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
            self.open_blocks.pop();
            if self.open_besides_lists.last() == Some(&self.open_blocks.len()) {
                self.open_besides_lists.pop();
            }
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
        let mut titles = TitleScanner::new(&content.text);
        let mut pos = 0usize;

        while content.text.as_bytes().get(pos) == Some(&b'[') {
            let Some(def) = parse_definition(&content.text, &mut titles, pos) else {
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
        // Found before on this line: each block that the line goes on in asks again.
        if self.offset < self.next_nonspace {
            self.indent = self.next_nonspace_column - self.column;
            self.indented = self.indent >= CODE_INDENT;
            return;
        }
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

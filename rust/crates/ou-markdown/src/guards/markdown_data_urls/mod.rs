//! Full linear-time CommonMark + GFM scanner for `data:` URLs in Markdown,
//! matching Node's `Common/Utils/Markdown/MarkdownDataUrls.ts`.

mod blocks;
mod inline;

use crate::guards::{parse_inline_image_data_uri, InlineImageDataUri};
use blocks::{BlockParser, ContentLine, InlineLeaf, LeafText};
use inline::{AtomKind, InlineScanner, PlainText};

/// Maximum plain text length (in UTF-16 code units) kept for an image alt text
/// or link text (`MAX_DATA_URL_USE_TEXT_LENGTH` in Node).
pub const MAX_DATA_URL_USE_TEXT_LENGTH: usize = 2_000;

/// What the `data:` URLs of definitions may come to, in bytes, where the text uses them, beside the
/// text's own length: each use has a copy, and a few letters are a use of an image of megabytes.
/// Each image used once fits, and a message shows less than this of them.
const MAX_REPEATED_DATA_URLS_LENGTH: usize = 16 * 1024 * 1024;

/// Kind of Markdown construct using a `data:` URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataUrlUseKind {
    /// `![alt](data:...)` or reference image resolving to a `data:` URL.
    Image,
    /// `[text](data:...)` or reference link resolving to a `data:` URL.
    Link,
    /// `<data:...>` autolink.
    Autolink,
    /// `[label]: data:...` link reference definition.
    Definition,
}

/// Line metadata for a `data:` URL use inside a top-level paragraph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParagraphLine {
    /// Byte offset of the line's first non-space/tab character.
    pub start: usize,
    /// Byte offset where the line ends (before its line ending).
    pub end: usize,
    /// End of the paragraph's previous line, or `None` on the first line.
    pub previous_line_end: Option<usize>,
    /// Start of the paragraph's next line (first non-space/tab), or `None` on the last line.
    pub next_line_start: Option<usize>,
    /// Whether the next line, read at top level, would start a non-paragraph block.
    pub next_line_starts_block: bool,
}

/// One recognized `data:` URL construct in Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataUrlUse {
    /// Construct kind.
    pub kind: DataUrlUseKind,
    /// Start byte offset in source (`!`, `[`, or `<`).
    pub start: usize,
    /// End byte offset in source (past `)`, `]`, `>`, or definition's last line).
    pub end: usize,
    /// Unescaped URL address.
    pub url: String,
    /// Validated inline raster image when `url` carries one.
    pub image: Option<InlineImageDataUri>,
    /// Extracted plain alt/link text (empty for autolinks and definitions).
    pub text: String,
    /// End byte offset of the enclosing top-level block's last non-blank line.
    pub top_level_block_end: usize,
    /// Line metadata when the use is inside a top-level paragraph.
    pub paragraph_line: Option<ParagraphLine>,
}

/// A non-`data:` link reference definition preserved for split chat pieces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkDefinition {
    /// Start byte offset (`[`).
    pub start: usize,
    /// End byte offset (end of definition's last line).
    pub end: usize,
    /// Raw label text between `[` and `]`.
    pub label: String,
    /// Raw destination text as written (including angle brackets if present).
    pub destination: String,
}

/// Result of [`MarkdownDataUrls::find`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MarkdownDataUrlUses {
    /// Every `data:` URL use in start order (outermost first on equal start).
    pub uses: Vec<DataUrlUse>,
    /// All other (non-`data:`) link reference definitions in start order.
    pub link_definitions: Vec<LinkDefinition>,
}

/// Whether `url` starts with `data:` (ASCII case-insensitive).
pub fn is_data_url(url: &str) -> bool {
    url.len() >= 5 && url.as_bytes()[..5].eq_ignore_ascii_case(b"data:")
}

pub(super) fn contains_data_scheme(haystack: &str) -> bool {
    let bytes = haystack.as_bytes();
    if bytes.len() < 5 {
        return false;
    }
    bytes.windows(5).any(|w| w.eq_ignore_ascii_case(b"data:"))
}

/// Linear-time CommonMark + GFM finder for `data:` URLs in Markdown.
#[derive(Debug)]
pub struct MarkdownDataUrls;

impl MarkdownDataUrls {
    /// Quick check whether `markdown` contains ASCII case-insensitive `data:`.
    pub fn may_have_data_url(markdown: &str) -> bool {
        !markdown.is_empty() && contains_data_scheme(markdown)
    }

    /// Finds every `data:` image, link, autolink, and link reference definition
    /// (plus all non-`data:` link definitions) in `markdown`.
    pub fn find(markdown: &str) -> MarkdownDataUrlUses {
        if !Self::may_have_data_url(markdown) {
            return MarkdownDataUrlUses::default();
        }

        let mut parser = BlockParser::new(markdown);
        parser.parse();

        let mut uses: Vec<DataUrlUse> = Vec::new();
        for def in &parser.data_definitions {
            uses.push(DataUrlUse {
                kind: DataUrlUseKind::Definition,
                start: def.start,
                end: def.end,
                url: def.url.clone(),
                image: parse_inline_image_data_uri(&def.url),
                text: String::new(),
                top_level_block_end: parser.top_level_end(def.top_level_id),
                paragraph_line: None,
            });
        }

        let has_data_def = !parser.data_definitions.is_empty();
        let mut room = markdown.len() + MAX_REPEATED_DATA_URLS_LENGTH;
        for leaf in &parser.leaves {
            if !has_data_def && !leaf.has_data_scheme(markdown) {
                continue;
            }
            find_in_leaf(
                markdown,
                leaf,
                parser.top_level_end(leaf.top_level_id),
                &parser.definitions,
                &mut room,
                &mut uses,
            );
        }

        uses.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| b.end.cmp(&a.end)));

        let mut link_definitions = parser.other_definitions;
        link_definitions.sort_by_key(|d| d.start);

        MarkdownDataUrlUses {
            uses,
            link_definitions,
        }
    }
}

fn find_in_leaf(
    source: &str,
    leaf: &InlineLeaf,
    top_level_end: usize,
    definitions: &std::collections::HashMap<String, blocks::Definition>,
    room: &mut usize,
    uses: &mut Vec<DataUrlUse>,
) {
    let content = LeafText::new(source, &leaf.lines);
    let mut scanner = InlineScanner::new(&content.text, definitions, room);
    let start_offset = if leaf.starts_with_task_marker && starts_with_task_marker(&content.text) {
        3
    } else {
        0
    };
    scanner.scan(start_offset);

    let mut plain_text = PlainText::new(&content.text, &mut scanner.atoms);
    let atom_count = plain_text.len();
    // Many uses can be on one line: what the next one starts is looked at once.
    let mut line_of_last: Option<(usize, ParagraphLine)> = None;

    for idx in 0..atom_count {
        let (kind, start, end, url) = plain_text.atom_summary(idx);
        if !matches!(kind, AtomKind::Image | AtomKind::Link | AtomKind::Autolink)
            || !is_data_url(url)
        {
            continue;
        }

        let url_owned = url.to_owned();
        let text = if kind == AtomKind::Autolink {
            String::new()
        } else {
            plain_text.of(idx)
        };
        let src_start = content.to_source(start);
        let src_end = content.to_source(end);
        let paragraph_line = leaf.is_top_level_paragraph.then(|| {
            let index = content.line_index_of(start);
            let line = line_of_last.filter(|(last, _)| *last == index).map_or_else(
                || get_paragraph_line(source, &leaf.lines, index),
                |(_, line)| line,
            );
            line_of_last = Some((index, line));
            line
        });

        uses.push(DataUrlUse {
            kind: match kind {
                AtomKind::Image => DataUrlUseKind::Image,
                AtomKind::Link => DataUrlUseKind::Link,
                _ => DataUrlUseKind::Autolink,
            },
            start: src_start,
            end: src_end,
            image: parse_inline_image_data_uri(&url_owned),
            url: url_owned,
            text,
            top_level_block_end: top_level_end,
            paragraph_line,
        });
    }
}

fn starts_with_task_marker(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 3
        && b[0] == b'['
        && matches!(b[1], b' ' | b'\t' | b'x' | b'X')
        && b[2] == b']'
        && matches!(b.get(3), None | Some(b' ' | b'\t' | b'\n'))
}

fn get_paragraph_line(source: &str, lines: &[ContentLine], line_index: usize) -> ParagraphLine {
    let line = lines[line_index];
    let previous_line_end = line_index.checked_sub(1).map(|i| lines[i].end);
    let next = lines.get(line_index + 1).copied();
    ParagraphLine {
        start: line.start,
        end: line.end,
        previous_line_end,
        next_line_start: next.map(|n| n.start),
        next_line_starts_block: next
            .is_some_and(|n| blocks::starts_block_on_its_own(source, n.start, n.end)),
    }
}

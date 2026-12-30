use super::*;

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

pub(super) fn is_same_published_mark(a: &DocumentMark, b: &DocumentMark) -> bool {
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

pub(super) fn has_published_mark(marks: &[DocumentMark], mark: &DocumentMark) -> bool {
    marks
        .iter()
        .any(|candidate| is_same_published_mark(candidate, mark))
}

pub(super) fn published_marks(node: &DocumentNode) -> Vec<DocumentMark> {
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

pub(super) fn is_word_char(ch: Option<char>) -> bool {
    ch.is_some_and(|c| c.is_ascii_alphanumeric() || !c.is_ascii())
}

pub(super) fn is_entity_start(after_amp: &str) -> bool {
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

pub(super) fn is_tag_start(ch: Option<char>) -> bool {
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

pub(super) fn is_all_same_char_or_space(text: &str, target: char) -> bool {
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

pub(super) fn write_destination(url: &str) -> String {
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

pub(super) fn write_title(title: Option<&str>) -> String {
    let Some(title) = title.filter(|t| !t.is_empty()) else {
        return String::new();
    };
    let escaped = title.replace('\\', "\\\\").replace('"', "\\\"");
    format!(" \"{escaped}\"")
}

pub(super) fn opening_marker(mark: &DocumentMark) -> &'static str {
    match mark.kind.as_str() {
        mark_type::LINK => "[",
        mark_type::BOLD => "**",
        mark_type::ITALIC => "*",
        mark_type::STRIKE => "~~",
        mark_type::UNDERLINE => "<u>",
        _ => "",
    }
}

pub(super) fn closing_marker(mark: &DocumentMark) -> String {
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

pub(super) fn leading_whitespace_bytes(text: &str) -> usize {
    text.bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count()
}

pub(super) fn trailing_whitespace_bytes(text: &str) -> usize {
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

pub(super) fn indent_lines(text: &str, indent: &str) -> String {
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

pub(super) fn is_list_node(node: &DocumentNode) -> bool {
    matches!(
        node.kind.as_str(),
        node_type::BULLET_LIST | node_type::ORDERED_LIST | node_type::TASK_LIST
    )
}

pub(super) fn is_block_like(node: &DocumentNode) -> bool {
    !INLINE_TYPES.contains(&node.kind.as_str())
}

pub(super) fn write_item_blocks(blocks: &[DocumentNode]) -> String {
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

pub(super) fn write_list(list: &DocumentNode) -> String {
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

pub(super) fn write_code_block(node: &DocumentNode) -> String {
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

pub(super) fn write_cell(cell: &DocumentNode) -> String {
    let parts: Vec<String> = cell
        .content
        .iter()
        .map(|block| write_block(block, true))
        .filter(|part| !part.trim().is_empty())
        .collect();
    markdown_table_cell(&parts.join(" ")).trim().to_string()
}

pub(super) fn write_table(table: &DocumentNode) -> String {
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

pub(super) fn write_block(node: &DocumentNode, is_in_table_cell: bool) -> String {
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

pub(super) fn write_blocks(blocks: &[DocumentNode]) -> String {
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

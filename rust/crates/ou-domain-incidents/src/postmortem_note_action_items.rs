//! Action items parsed from a postmortem Markdown note (`PostmortemNoteActionItems.ts`) and
//! feed entry sentences (`PostmortemActionItemMarkdown.ts`, `#6801`, `A5-T2-09`, `A5-T2-22`).
//!
//! Pure, linear-time, zero-regex parsing:
//! - Only scans sections whose heading names action items, follow-ups, next steps, or corrective
//!   and preventive actions across all Dashboard languages.
//! - Supports ATX (`#`..`######`) and bold-line (`**Action Items:**`) headings, sub-headings
//!   within the action items section, fenced code blocks, Markdown tables (with Action / Owner /
//!   Due Date / Status columns), and outermost list items (`-`, `*`, `+`, `1.`, `1)`) with
//!   optional `[ ]` / `[x]` / `[X]` checkboxes (skipping nested sub-items).
//! - Extracts inline `(Owner: ..., due YYYY-MM-DD)` metadata (supporting Persian and
//!   Arabic-Indic digits) and converts `YYYY-MM-DD` due days to midnight UTC in the caller's
//!   IANA timezone (`ou_tz::Tz`).

use chrono::{DateTime, LocalResult, NaiveDate, NaiveTime, TimeZone, Utc};
use ou_markdown::escape_markdown_inline;
use ou_tz::Tz;
use std::collections::HashSet;

/// Longest action item title kept (`MAX_ACTION_ITEM_TITLE_LENGTH`).
pub const MAX_ACTION_ITEM_TITLE_LENGTH: usize = 500;

/// Most action items read from a single postmortem note (`MAX_NOTE_ACTION_ITEMS`).
pub const MAX_NOTE_ACTION_ITEMS: usize = 50;

/// Most action item titles named explicitly in a bulk-tracked feed line
/// (`MAX_TITLES_IN_TRACKED_LINE`).
pub const MAX_TITLES_IN_TRACKED_LINE: usize = 3;

/// One action item parsed from a postmortem note (`PostmortemNoteActionItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostmortemNoteActionItem {
    /// Plain-text action item title.
    pub title: String,
    /// Checked off in the note (`[x]` / `[X]`) or a Status column saying done.
    pub is_done: bool,
    /// Optional owner text from an Owner column or inline `Owner: ...`.
    pub owner_text: Option<String>,
    /// Optional calendar day `YYYY-MM-DD` from a Due column or inline `due ...`.
    pub due_day: Option<String>,
}

/// Whole-word phrases that name an action items section across all supported languages
/// (`ACTION_ITEM_HEADING_WORDS`).
const ACTION_ITEM_HEADING_WORDS: &[&str] = &[
    // English
    "action items",
    "action item",
    "follow ups",
    "follow up",
    "followups",
    "followup",
    "next steps",
    "corrective actions",
    "preventive actions",
    "preventative actions",
    "prevention actions",
    "how we prevent it",
    "remediation items",
    "to dos",
    "todos",
    "todo",
    // German
    "aktionspunkte",
    "maßnahmenplan",
    "nächste schritte",
    "folgemaßnahmen",
    "korrekturmaßnahmen",
    // French
    "points d action",
    "plan d action",
    "actions correctives",
    "actions préventives",
    "prochaines étapes",
    // Spanish
    "elementos de acción",
    "acciones correctivas",
    "acciones preventivas",
    "próximos pasos",
    // Italian
    "azioni correttive",
    "azioni preventive",
    "prossimi passi",
    // Portuguese
    "itens de ação",
    "ações corretivas",
    "ações preventivas",
    "próximos passos",
    // Dutch
    "actiepunten",
    "vervolgacties",
    "vervolgstappen",
    "volgende stappen",
    // Danish
    "handlingspunkter",
    "opfølgningspunkter",
    "næste skridt",
    // Norwegian
    "tiltakspunkter",
    "oppfølgingspunkter",
    "neste steg",
    // Swedish
    "åtgärdspunkter",
    "uppföljningspunkter",
    "nästa steg",
    // Russian
    "план действий",
    "корректирующие действия",
    "превентивные меры",
    "следующие шаги",
    // Hindi
    "कार्य आइटम",
    "कार्रवाई आइटम",
    "सुधारात्मक कार्रवाई",
    "अगले कदम",
    // Persian
    "موارد اقدام",
    "اقدامات اصلاحی",
    "اقدامات پیشگیرانه",
    "گام های بعدی",
    // Arabic
    "بنود العمل",
    "الإجراءات التصحيحية",
    "الإجراءات الوقائية",
    "الخطوات التالية",
];

/// Headings that name action items only when they are the whole heading
/// (`ACTION_ITEM_WHOLE_HEADINGS`).
const ACTION_ITEM_WHOLE_HEADINGS: &[&str] = &["to do", "tasks"];

/// Substring headings in languages written without spaces (`ACTION_ITEM_HEADING_SUBSTRINGS`).
const ACTION_ITEM_HEADING_SUBSTRINGS: &[&str] = &[
    // Japanese
    "アクションアイテム",
    "対応事項",
    "再発防止策",
    "今後の対応",
    // Korean
    "조치 사항",
    "조치사항",
    "액션 아이템",
    "후속 조치",
    "재발 방지",
    // Chinese (simplified, then traditional)
    "行动项",
    "后续行动",
    "改进措施",
    "待办事项",
    "行動項目",
    "後續行動",
    "改善措施",
    "待辦事項",
];

const ACTION_COLUMN_WORDS: &[&str] = &[
    "action",
    "action item",
    "item",
    "task",
    "what",
    "description",
    "title",
    "follow up",
];
const OWNER_COLUMN_WORDS: &[&str] = &[
    "owner",
    "owners",
    "assignee",
    "assigned to",
    "who",
    "responsible",
];
const DUE_COLUMN_WORDS: &[&str] = &["due", "due date", "deadline", "by when", "target date"];
const STATUS_COLUMN_WORDS: &[&str] = &["status", "state", "done"];

const DONE_STATUS_WORDS: &[&str] = &[
    "done",
    "complete",
    "completed",
    "closed",
    "fixed",
    "resolved",
    "yes",
    "x",
    "✅",
    "✔",
    "✓",
];

const EMPTY_ITEM_WORDS: &[&str] = &[
    "none",
    "n a",
    "na",
    "tbd",
    "nothing",
    "no action items",
    "not available in the incident record",
    "no data available",
];

struct Heading<'a> {
    level: u8,
    text: &'a str,
}

/// Reads the action items listed in `note`'s Action Items section(s), in order, capped at
/// [`MAX_NOTE_ACTION_ITEMS`] (`PostmortemNoteActionItems.read`).
pub fn read_action_items_from_postmortem_note(note: &str) -> Vec<PostmortemNoteActionItem> {
    if note.trim().is_empty() {
        return Vec::new();
    }

    let normalized = note.replace("\r\n", "\n").replace('\r', "\n");
    let mut items: Vec<PostmortemNoteActionItem> = Vec::new();
    let mut section_level: Option<u8> = None;
    let mut fence_marker: Option<&'static str> = None;
    let mut list_indent: Option<usize> = None;
    let mut table_lines: Vec<&str> = Vec::new();

    let flush_table = |table_lines: &mut Vec<&str>, items: &mut Vec<PostmortemNoteActionItem>| {
        if !table_lines.is_empty() {
            items.extend(read_table(table_lines));
            table_lines.clear();
        }
    };

    for line in normalized.split('\n') {
        if let Some(marker) = parse_fence(line) {
            match fence_marker {
                None => {
                    flush_table(&mut table_lines, &mut items);
                    fence_marker = Some(marker);
                }
                Some(open_marker) if line.trim().starts_with(open_marker) => {
                    fence_marker = None;
                }
                Some(_) => {}
            }
            continue;
        }
        if fence_marker.is_some() {
            continue;
        }

        if let Some(heading) = read_heading(line) {
            flush_table(&mut table_lines, &mut items);
            if let Some(level) = section_level {
                if heading.level > level {
                    // A sub-heading stays inside the action items section.
                    list_indent = None;
                    continue;
                }
            }
            section_level = is_action_item_heading(heading.text).then_some(heading.level);
            list_indent = None;
            continue;
        }

        if section_level.is_none() {
            continue;
        }

        if is_table_row(line) {
            table_lines.push(line);
            continue;
        }

        flush_table(&mut table_lines, &mut items);

        let Some((indent, is_checked, text)) = parse_list_item(line) else {
            continue;
        };

        if list_indent.is_none_or(|outer| indent < outer) {
            list_indent = Some(indent);
        }
        if list_indent.is_some_and(|outer| indent > outer) {
            // Nested item: detail of the outermost item above it.
            continue;
        }

        if let Some(item) = to_item(text, is_checked, None, None) {
            items.push(item);
        }
    }

    flush_table(&mut table_lines, &mut items);
    items.truncate(MAX_NOTE_ACTION_ITEMS);
    items
}

/// Filters `items` to those not yet tracked, comparing titles by [`to_comparable_title`] and
/// deduplicating duplicates within `items` (`PostmortemNoteActionItems.getUntracked`).
pub fn filter_untracked_action_items<'a, S: AsRef<str>>(
    items: &'a [PostmortemNoteActionItem],
    tracked_titles: &[S],
) -> Vec<&'a PostmortemNoteActionItem> {
    let mut seen: HashSet<String> = tracked_titles
        .iter()
        .map(|title| to_comparable_title(title.as_ref()))
        .collect();
    let mut untracked = Vec::new();
    for item in items {
        let comparable = to_comparable_title(&item.title);
        if comparable.is_empty() || !seen.insert(comparable) {
            continue;
        }
        untracked.push(item);
    }
    untracked
}

/// A title normalized for deduplication: lowercased with punctuation collapsed to spaces
/// (`PostmortemNoteActionItems.toComparableTitle`).
pub fn to_comparable_title(title: &str) -> String {
    to_words(title)
}

/// Whether a Markdown heading names an action items section
/// (`PostmortemNoteActionItems.isActionItemHeading`).
pub fn is_action_item_heading(heading_text: &str) -> bool {
    let words = to_words(heading_text);
    if words.is_empty() {
        return false;
    }
    if ACTION_ITEM_WHOLE_HEADINGS.contains(&words.as_str()) {
        return true;
    }
    let padded = format!(" {words} ");
    for phrase in ACTION_ITEM_HEADING_WORDS {
        let phrase_words = to_words(phrase);
        if padded.contains(&format!(" {phrase_words} ")) {
            return true;
        }
    }
    for phrase in ACTION_ITEM_HEADING_SUBSTRINGS {
        if heading_text.contains(phrase) {
            return true;
        }
    }
    false
}

/// Converts a `YYYY-MM-DD` due day to start-of-day UTC in `timezone` (falling back to UTC when
/// `timezone` is unknown or empty), matching `PostmortemNoteActionItems.toDueDate`.
pub fn due_day_to_utc(due_day: &str, timezone: &str) -> Option<DateTime<Utc>> {
    let day_str = extract_iso_day(due_day)?;
    let date = NaiveDate::parse_from_str(&day_str, "%Y-%m-%d").ok()?;
    let zone: Tz = timezone.trim().parse::<Tz>().unwrap_or(Tz::UTC);
    let midnight = date.and_time(NaiveTime::MIN);
    match zone.from_local_datetime(&midnight) {
        LocalResult::Single(dt) => Some(dt.with_timezone(&Utc)),
        LocalResult::Ambiguous(earlier, _) => Some(earlier.with_timezone(&Utc)),
        LocalResult::None => {
            // Midnight skipped by a DST transition: match moment-timezone by finding the first
            // valid local minute of that calendar day.
            for minutes in 1..=(24 * 60) {
                let Some(t) = NaiveTime::from_num_seconds_from_midnight_opt(minutes * 60, 0) else {
                    break;
                };
                match zone.from_local_datetime(&date.and_time(t)) {
                    LocalResult::Single(dt) => return Some(dt.with_timezone(&Utc)),
                    LocalResult::Ambiguous(earlier, _) => return Some(earlier.with_timezone(&Utc)),
                    LocalResult::None => continue,
                }
            }
            Some(midnight.and_utc())
        }
    }
}

/// Consolidated `IncidentFeed` summary line for action items tracked from a postmortem note
/// (`actionItemsTrackedMarkdown`).
pub fn action_items_tracked_markdown(titles: &[String]) -> String {
    let named: Vec<String> = titles
        .iter()
        .take(MAX_TITLES_IN_TRACKED_LINE)
        .map(|title| format!("**{}**", escape_markdown_inline(title)))
        .collect();
    let list = named.join("; ");
    if titles.len() == 1 {
        return format!("📝 Tracked the action item {list} from the postmortem.");
    }
    let more = titles.len().saturating_sub(named.len());
    if more > 0 {
        return format!(
            "📝 Tracked {} action items from the postmortem: {list} and {more} more.",
            titles.len()
        );
    }
    format!(
        "📝 Tracked {} action items from the postmortem: {list}.",
        titles.len()
    )
}

/// `IncidentFeed` line recorded when a postmortem action item is deleted
/// (`actionItemDeletedMarkdown`).
pub fn action_item_deleted_markdown(title: &str) -> String {
    format!(
        "🗑️ Deleted the action item **{}**.",
        escape_markdown_inline(title)
    )
}

fn parse_fence(line: &str) -> Option<&'static str> {
    let rest = strip_up_to_3_spaces(line)?;
    if rest.starts_with("```") {
        Some("```")
    } else if rest.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

fn strip_up_to_3_spaces(line: &str) -> Option<&str> {
    let spaces = line.bytes().take_while(|&b| b == b' ').count();
    (spaces <= 3).then(|| &line[spaces..])
}

fn read_heading(line: &str) -> Option<Heading<'_>> {
    let rest = strip_up_to_3_spaces(line)?;

    // ATX heading: `#{1,6}` followed by end-of-line or space/tab.
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let after = &rest[hashes..];
        if after.is_empty() || after.starts_with([' ', '\t']) {
            let trimmed_right = after.trim_end_matches([' ', '\t']);
            // Strip optional closing `###` sequence preceded by space/tab (or all hashes).
            let without_closing = {
                let body = trimmed_right.trim_end_matches('#');
                if body.len() < trimmed_right.len()
                    && (body.is_empty() || body.ends_with([' ', '\t']))
                {
                    body
                } else {
                    trimmed_right
                }
            };
            let text = without_closing.trim_matches([' ', '\t']);
            return Some(Heading {
                level: u8::try_from(hashes).unwrap_or(6),
                text,
            });
        }
    }

    // Bold-line heading: `**Action Items**` or `**Action Items:**` or `__Action Items__`.
    for delim in ["**", "__"] {
        if let Some(after_open) = rest.strip_prefix(delim) {
            let mut trimmed_end = after_open.trim_end_matches([' ', '\t']);
            if let Some(before_colon) = trimmed_end.strip_suffix(':') {
                trimmed_end = before_colon.trim_end_matches([' ', '\t']);
            }
            if let Some(inner) = trimmed_end.strip_suffix(delim) {
                // Ensure the closing delimiter is the first closing match (non-empty inner, no nested same delim).
                if !inner.is_empty() && !inner.contains(delim) {
                    return Some(Heading {
                        level: 7,
                        text: inner,
                    });
                }
            }
        }
    }

    None
}

fn is_table_row(line: &str) -> bool {
    let trimmed = line.trim_matches([' ', '\t']);
    trimmed.len() >= 2 && trimmed.starts_with('|') && trimmed.ends_with('|')
}

fn is_table_separator(line: &str) -> bool {
    let mut trimmed = line.trim_matches([' ', '\t']);
    if let Some(stripped) = trimmed.strip_prefix('|') {
        trimmed = stripped;
    }
    if let Some(stripped) = trimmed.strip_suffix('|') {
        trimmed = stripped;
    }
    let cells: Vec<&str> = trimmed.split('|').collect();
    if cells.len() < 2 {
        return false;
    }
    let mut has_dash = false;
    for cell in cells {
        let mut c = cell.trim_matches([' ', '\t']);
        if let Some(stripped) = c.strip_prefix(':') {
            c = stripped;
        }
        if let Some(stripped) = c.strip_suffix(':') {
            c = stripped;
        }
        if !c.bytes().all(|b| b == b'-') {
            return false;
        }
        if !c.is_empty() {
            has_dash = true;
        }
    }
    has_dash
}

fn read_table(lines: &[&str]) -> Vec<PostmortemNoteActionItem> {
    if lines.len() < 3 || !is_table_separator(lines[1]) {
        return Vec::new();
    }
    let header: Vec<String> = split_table_cells(lines[0])
        .into_iter()
        .map(|cell| to_words(&cell))
        .collect();
    let column_of = |words: &[&str]| -> Option<usize> {
        header
            .iter()
            .position(|cell| words.contains(&cell.as_str()))
    };
    let action_col = column_of(ACTION_COLUMN_WORDS).unwrap_or(0);
    let owner_col = column_of(OWNER_COLUMN_WORDS);
    let due_col = column_of(DUE_COLUMN_WORDS);
    let status_col = column_of(STATUS_COLUMN_WORDS);

    let mut items = Vec::new();
    for &row in &lines[2..] {
        let cells = split_table_cells(row);
        let status_raw = status_col
            .and_then(|idx| cells.get(idx))
            .map(String::as_str)
            .unwrap_or("");
        let status_words = to_words(status_raw);
        let status_key = if status_words.is_empty() {
            status_raw.trim()
        } else {
            status_words.as_str()
        };
        let is_checked = DONE_STATUS_WORDS.contains(&status_key);
        let action_text = cells.get(action_col).map(String::as_str).unwrap_or("");
        let owner_text = owner_col.and_then(|idx| cells.get(idx)).map(String::as_str);
        let due_text = due_col.and_then(|idx| cells.get(idx)).map(String::as_str);
        if let Some(item) = to_item(action_text, is_checked, owner_text, due_text) {
            items.push(item);
        }
    }
    items
}

fn split_table_cells(row: &str) -> Vec<String> {
    let mut trimmed = row.trim();
    if let Some(stripped) = trimmed.strip_prefix('|') {
        trimmed = stripped;
    }
    if trimmed.ends_with('|') && !trimmed.ends_with("\\|") {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'|') {
            chars.next();
            current.push('|');
        } else if c == '|' {
            cells.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(c);
        }
    }
    cells.push(current.trim().to_string());
    cells
}

/// Parses an unordered (`-`, `*`, `+`) or ordered (`1.`, `1)`) list item, returning
/// `(indent_spaces, is_checked, rest_of_line)`.
fn parse_list_item(line: &str) -> Option<(usize, bool, &str)> {
    let mut indent = 0usize;
    let mut idx = 0usize;
    for (pos, ch) in line.char_indices() {
        match ch {
            ' ' => {
                indent += 1;
                idx = pos + 1;
            }
            '\t' => {
                indent += 4;
                idx = pos + 1;
            }
            _ => {
                idx = pos;
                break;
            }
        }
    }
    let rest = &line[idx..];
    let after_marker = if let Some(r) = rest.strip_prefix(['-', '*', '+']) {
        r
    } else {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits > 9 {
            return None;
        }
        let tail = &rest[digits..];
        tail.strip_prefix(['.', ')'])?
    };

    let ws_len = after_marker
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    if ws_len == 0 {
        return None;
    }
    let mut content = &after_marker[ws_len..];
    let mut is_checked = false;

    if content.len() >= 4 && content.as_bytes()[0] == b'[' && content.as_bytes()[2] == b']' {
        let mark = content.as_bytes()[1];
        if matches!(mark, b' ' | b'x' | b'X') {
            let after_box = &content[3..];
            let box_ws = after_box
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            if box_ws > 0 {
                is_checked = matches!(mark, b'x' | b'X');
                content = &after_box[box_ws..];
            }
        }
    }

    Some((indent, is_checked, content))
}

fn to_item(
    text: &str,
    is_checked: bool,
    owner_text: Option<&str>,
    due_text: Option<&str>,
) -> Option<PostmortemNoteActionItem> {
    let mut title = to_plain_text(text);
    let mut owner = to_plain_text(owner_text.unwrap_or(""));
    let mut due = due_text.unwrap_or("").to_string();

    if let Some((extracted_owner, cleaned)) = extract_inline_owner(&title) {
        if owner.is_empty() {
            owner = extracted_owner;
            title = cleaned;
        }
    }

    if let Some((extracted_due, cleaned)) = extract_inline_due(&title) {
        if due.is_empty() {
            due = extracted_due;
            title = cleaned;
        }
    }

    title = strip_trailing_empty_parens(&title)
        .trim_end_matches([' ', '\t', ',', ';', '-'])
        .trim()
        .to_string();

    if title.is_empty()
        || is_placeholder(&title)
        || EMPTY_ITEM_WORDS.contains(&to_words(&title).as_str())
    {
        return None;
    }

    if title.chars().count() > MAX_ACTION_ITEM_TITLE_LENGTH {
        let kept: String = title
            .chars()
            .take(MAX_ACTION_ITEM_TITLE_LENGTH - 1)
            .collect();
        title = format!("{}…", kept.trim_end());
    }

    let owner_opt = (!owner.is_empty() && !is_placeholder(&owner)).then_some(owner);
    let due_day = extract_iso_day(&due);

    Some(PostmortemNoteActionItem {
        title,
        is_done: is_checked,
        owner_text: owner_opt,
        due_day,
    })
}

fn strip_trailing_empty_parens(text: &str) -> &str {
    let trimmed = text.trim_end_matches([' ', '\t']);
    if let Some(before_close) = trimmed.strip_suffix(')') {
        let inside = before_close.trim_end();
        if let Some(before_open) = inside.strip_suffix('(') {
            return before_open.trim_end_matches([' ', '\t']);
        }
    }
    text
}

fn is_placeholder(text: &str) -> bool {
    text.starts_with('[') && text.ends_with(']') && !text[1..text.len() - 1].contains(']')
}

fn is_inline_prefix_delim(ch: char) -> bool {
    matches!(ch, '(' | '[' | ',' | ';' | '-' | ' ' | '\t') || ch.is_whitespace()
}

/// Extracts `(Owner: Ana)` / `, assignee: Bob` from `title`, returning `(owner, remaining_title)`.
fn extract_inline_owner(title: &str) -> Option<(String, String)> {
    let lower = title.to_ascii_lowercase();
    let labels = ["assigned to", "assignee", "owner"];
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = title[i..].chars().next()?;
        if !is_inline_prefix_delim(ch) {
            i += ch.len_utf8();
            continue;
        }
        let match_start = i;
        let mut cursor = i + ch.len_utf8();
        while cursor < title.len() {
            let next_ch = title[cursor..].chars().next()?;
            if is_inline_prefix_delim(next_ch) {
                cursor += next_ch.len_utf8();
            } else {
                break;
            }
        }
        let tail_lower = &lower[cursor..];
        for label in labels {
            if let Some(after_label) = tail_lower.strip_prefix(label) {
                let ws_len = after_label
                    .bytes()
                    .take_while(|&b| b == b' ' || b == b'\t')
                    .count();
                let after_ws = &after_label[ws_len..];
                if after_ws.starts_with(':') || after_ws.starts_with('=') {
                    let val_start = cursor + label.len() + ws_len + 1;
                    let after_sep = &title[val_start..];
                    let val_ws = after_sep
                        .bytes()
                        .take_while(|&b| b == b' ' || b == b'\t')
                        .count();
                    let val_body = &after_sep[val_ws..];
                    let val_len = val_body
                        .find([',', ';', ')', ']'])
                        .unwrap_or(val_body.len());
                    if val_len > 0 {
                        let owner = val_body[..val_len].trim().to_string();
                        if !owner.is_empty() {
                            let mut match_end = val_start + val_ws + val_len;
                            if title[match_end..].starts_with([')', ']']) {
                                match_end += 1;
                            }
                            let cleaned =
                                format!("{}{}", &title[..match_start], &title[match_end..])
                                    .trim()
                                    .to_string();
                            return Some((owner, cleaned));
                        }
                    }
                }
            }
        }
        i += ch.len_utf8();
    }
    None
}

/// Extracts `(due 2026-11-20)` / `, due date: 2026-11-20` / `by ۲۰۲۶-۱۱-۲۰` from `title`.
fn extract_inline_due(title: &str) -> Option<(String, String)> {
    let lower = title.to_ascii_lowercase();
    let labels = ["due date", "deadline", "due", "by"];
    let mut i = 0usize;
    while i < title.len() {
        let ch = title[i..].chars().next()?;
        if !is_inline_prefix_delim(ch) {
            i += ch.len_utf8();
            continue;
        }
        let match_start = i;
        let mut cursor = i + ch.len_utf8();
        while cursor < title.len() {
            let next_ch = title[cursor..].chars().next()?;
            if is_inline_prefix_delim(next_ch) {
                cursor += next_ch.len_utf8();
            } else {
                break;
            }
        }
        let tail_lower = &lower[cursor..];
        for label in labels {
            if tail_lower.starts_with(label) {
                let mut pos = cursor + label.len();
                let mut saw_sep_or_ws = false;
                while pos < title.len() && matches!(title.as_bytes()[pos], b' ' | b'\t') {
                    pos += 1;
                    saw_sep_or_ws = true;
                }
                if pos < title.len() && matches!(title.as_bytes()[pos], b':' | b'=') {
                    pos += 1;
                    saw_sep_or_ws = true;
                    while pos < title.len() && matches!(title.as_bytes()[pos], b' ' | b'\t') {
                        pos += 1;
                    }
                }
                if !saw_sep_or_ws {
                    continue;
                }
                if let Some((latin_date, consumed_bytes)) = read_date_prefix(&title[pos..]) {
                    let mut match_end = pos + consumed_bytes;
                    if title[match_end..].starts_with([')', ']']) {
                        match_end += 1;
                    }
                    let cleaned = format!("{}{}", &title[..match_start], &title[match_end..])
                        .trim()
                        .to_string();
                    return Some((latin_date, cleaned));
                }
            }
        }
        i += ch.len_utf8();
    }
    None
}

fn to_latin_digit(ch: char) -> Option<char> {
    if ch.is_ascii_digit() {
        return Some(ch);
    }
    let code = u32::from(ch);
    if (0x0660..=0x0669).contains(&code) {
        return char::from_u32(u32::from(b'0') + (code - 0x0660));
    }
    if (0x06F0..=0x06F9).contains(&code) {
        return char::from_u32(u32::from(b'0') + (code - 0x06F0));
    }
    None
}

/// Reads a `DDDD-DD-DD` date (Latin, Persian, or Arabic-Indic digits) at the start of `text`.
fn read_date_prefix(text: &str) -> Option<(String, usize)> {
    let mut out = String::with_capacity(10);
    let mut bytes = 0usize;
    let mut chars = text.chars();
    for slot in 0..10 {
        let ch = chars.next()?;
        if slot == 4 || slot == 7 {
            if ch != '-' {
                return None;
            }
            out.push('-');
        } else {
            out.push(to_latin_digit(ch)?);
        }
        bytes += ch.len_utf8();
    }
    Some((out, bytes))
}

fn to_latin_digits(text: &str) -> String {
    text.chars()
        .map(|ch| to_latin_digit(ch).unwrap_or(ch))
        .collect()
}

/// Extracts a valid `YYYY-MM-DD` calendar date (including Persian/Arabic-Indic digits) at word
/// boundaries (`PostmortemNoteActionItems.toDay`).
fn extract_iso_day(text: &str) -> Option<String> {
    let latin = to_latin_digits(text);
    let bytes = latin.as_bytes();
    if bytes.len() < 10 {
        return None;
    }
    for i in 0..=(bytes.len() - 10) {
        if i > 0 && is_word_byte(bytes[i - 1]) {
            continue;
        }
        if i + 10 < bytes.len() && is_word_byte(bytes[i + 10]) {
            continue;
        }
        let slice = &bytes[i..i + 10];
        if slice[4] == b'-'
            && slice[7] == b'-'
            && slice[0..4].iter().all(u8::is_ascii_digit)
            && slice[5..7].iter().all(u8::is_ascii_digit)
            && slice[8..10].iter().all(u8::is_ascii_digit)
        {
            let candidate = &latin[i..i + 10];
            if NaiveDate::parse_from_str(candidate, "%Y-%m-%d").is_ok() {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn is_unicode_mark(ch: char) -> bool {
    let cp = u32::from(ch);
    matches!(
        cp,
        0x0300..=0x036F
            | 0x0591..=0x05BD
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06ED
            | 0x0900..=0x0903
            | 0x093A..=0x094F
            | 0x0951..=0x0957
            | 0x0962..=0x0963
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

/// Lowercased words: non-letter/number/mark runs become single spaces, trimmed.
fn to_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_was_space = true;
    for ch in text.to_lowercase().chars() {
        if ch.is_alphanumeric() || is_unicode_mark(ch) {
            out.push(ch);
            last_was_space = false;
        } else if !last_was_space {
            out.push(' ');
            last_was_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Strips inline Markdown formatting to plain text while preserving underscores inside
/// identifiers like `db_pool_wait` (`PostmortemNoteActionItems.toPlainText`).
fn to_plain_text(markdown: &str) -> String {
    let s = strip_inline_code(markdown);
    let s = strip_markdown_links_and_images(&s);
    let s = strip_html_tags(&s);
    let s = strip_paired_delim(&s, "**", false);
    let s = strip_paired_delim(&s, "__", true);
    let s = strip_single_emphasis(&s, '*', false);
    let s = strip_single_emphasis(&s, '_', true);
    let s = strip_paired_delim(&s, "~~", false);
    let mut collapsed = String::with_capacity(s.len());
    let mut in_ws = false;
    for ch in s.chars() {
        if ch == ' ' || ch == '\t' {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            collapsed.push(ch);
            in_ws = false;
        }
    }
    collapsed.trim().to_string()
}

fn strip_inline_code(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('`') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('`') {
            out.push_str(&after[..end]);
            rest = &after[end + 1..];
        } else {
            out.push('`');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn strip_markdown_links_and_images(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let is_image = bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[';
        if is_image || bytes[i] == b'[' {
            let open_bracket = if is_image { i + 1 } else { i };
            if let Some(rel_close) = input[open_bracket + 1..].find(']') {
                let close_bracket = open_bracket + 1 + rel_close;
                let label = &input[open_bracket + 1..close_bracket];
                if (is_image || !label.is_empty())
                    && close_bracket + 1 < bytes.len()
                    && bytes[close_bracket + 1] == b'('
                {
                    if let Some(rel_paren) = input[close_bracket + 2..].find(')') {
                        out.push_str(label);
                        i = close_bracket + 2 + rel_paren + 1;
                        continue;
                    }
                }
            }
        }
        let Some(ch) = input[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('>') {
            if end > 0 {
                rest = &after[end + 1..];
                continue;
            }
        }
        out.push('<');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn strip_paired_delim(input: &str, delim: &str, word_bounded: bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let dlen = delim.len();
    while i < input.len() {
        if input[i..].starts_with(delim) {
            let prev_ok = !word_bounded
                || input[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !is_word_char(c));
            if prev_ok {
                let search_from = i + dlen;
                let mut cursor = search_from;
                let mut matched = None;
                while let Some(rel) = input[cursor..].find(delim) {
                    let end_pos = cursor + rel;
                    if end_pos > search_from {
                        let next_ok = !word_bounded
                            || input[end_pos + dlen..]
                                .chars()
                                .next()
                                .is_none_or(|c| !is_word_char(c));
                        if next_ok {
                            matched = Some(end_pos);
                            break;
                        }
                    }
                    cursor = end_pos + dlen;
                }
                if let Some(end_pos) = matched {
                    out.push_str(&input[search_from..end_pos]);
                    i = end_pos + dlen;
                    continue;
                }
            }
        }
        let Some(ch) = input[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn strip_single_emphasis(input: &str, marker: char, word_bounded: bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mlen = marker.len_utf8();
    while i < input.len() {
        if input[i..].starts_with(marker) {
            let prev_ok = !word_bounded
                || input[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !is_word_char(c));
            let after_start = i + mlen;
            let first_non_ws = input[after_start..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace() && c != marker);
            if prev_ok && first_non_ws {
                let mut cursor = after_start;
                let mut matched = None;
                while let Some(rel) = input[cursor..].find(marker) {
                    let end_pos = cursor + rel;
                    let inner = &input[after_start..end_pos];
                    let last_non_ws = inner
                        .chars()
                        .next_back()
                        .is_some_and(|c| !c.is_whitespace());
                    let next_ok = !word_bounded
                        || input[end_pos + mlen..]
                            .chars()
                            .next()
                            .is_none_or(|c| !is_word_char(c));
                    if !inner.is_empty() && last_non_ws && next_ok {
                        matched = Some(end_pos);
                        break;
                    }
                    cursor = end_pos + mlen;
                }
                if let Some(end_pos) = matched {
                    out.push_str(&input[after_start..end_pos]);
                    i = end_pos + mlen;
                    continue;
                }
            }
        }
        let Some(ch) = input[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_to_action_items_section_and_ignores_other_sections_fences_and_nested() {
        let note = "\
## Summary
- [ ] Not an action item (in summary)

## Prevention
- [ ] What went well (not action items)

## Action Items
- [ ] Add alert on `db_pool_wait` (Owner: Ana, due 2026-11-20)
  - [ ] Nested detail should be skipped
* [x] Rotate signing keys
* [X] Verify failover drill
- [ ] [Placeholder item]
- [ ] None

### This week
1. Update runbook (by 2026-12-01)

```markdown
- [ ] Inside code fence
```

## Timeline
- [ ] Incident detected
";
        let items = read_action_items_from_postmortem_note(note);
        assert_eq!(
            items,
            vec![
                PostmortemNoteActionItem {
                    title: "Add alert on db_pool_wait".to_string(),
                    is_done: false,
                    owner_text: Some("Ana".to_string()),
                    due_day: Some("2026-11-20".to_string()),
                },
                PostmortemNoteActionItem {
                    title: "Rotate signing keys".to_string(),
                    is_done: true,
                    owner_text: None,
                    due_day: None,
                },
                PostmortemNoteActionItem {
                    title: "Verify failover drill".to_string(),
                    is_done: true,
                    owner_text: None,
                    due_day: None,
                },
                PostmortemNoteActionItem {
                    title: "Update runbook".to_string(),
                    is_done: false,
                    owner_text: None,
                    due_day: Some("2026-12-01".to_string()),
                },
            ]
        );
    }

    #[test]
    fn parses_markdown_table_bold_heading_and_persian_digits() {
        let note = "\
**Follow-Up Actions:**

| Action Item | Owner | Due Date | Status |
| --- | --- | --- | --- |
| **Increase** pool cap | Bob | ٢٠٢٦-١١-٢٠ | Done |
| Add [alert](https://example.com) | Carol | 2026-12-05 | Open |
| TBD | - | - | Open |
";
        let items = read_action_items_from_postmortem_note(note);
        assert_eq!(
            items,
            vec![
                PostmortemNoteActionItem {
                    title: "Increase pool cap".to_string(),
                    is_done: true,
                    owner_text: Some("Bob".to_string()),
                    due_day: Some("2026-11-20".to_string()),
                },
                PostmortemNoteActionItem {
                    title: "Add alert".to_string(),
                    is_done: false,
                    owner_text: Some("Carol".to_string()),
                    due_day: Some("2026-12-05".to_string()),
                },
            ]
        );
    }

    #[test]
    fn converts_due_day_in_caller_timezone_and_falls_back_to_utc() {
        // 2026-11-20 00:00 in Europe/Berlin (CET, UTC+1) is 2026-11-19T23:00:00Z.
        let berlin = due_day_to_utc("2026-11-20", "Europe/Berlin");
        assert_eq!(
            berlin.map(|d| d.to_rfc3339()),
            Some("2026-11-19T23:00:00+00:00".to_string())
        );
        // 2026-07-15 00:00 in America/New_York (EDT, UTC-4) is 2026-07-15T04:00:00Z.
        let ny = due_day_to_utc("2026-07-15", "America/New_York");
        assert_eq!(
            ny.map(|d| d.to_rfc3339()),
            Some("2026-07-15T04:00:00+00:00".to_string())
        );
        // Unknown timezone falls back to UTC.
        let fallback = due_day_to_utc("2026-11-20", "Mars/Olympus");
        assert_eq!(
            fallback.map(|d| d.to_rfc3339()),
            Some("2026-11-20T00:00:00+00:00".to_string())
        );
        // Invalid calendar date returns None.
        assert_eq!(due_day_to_utc("2026-02-30", "UTC"), None);
    }

    #[test]
    fn formats_tracked_and_deleted_feed_markdown_matching_node() {
        assert_eq!(
            action_items_tracked_markdown(&["Add alert".to_string()]),
            "📝 Tracked the action item **Add alert** from the postmortem."
        );
        assert_eq!(
            action_items_tracked_markdown(&["One".to_string(), "Two".to_string()]),
            "📝 Tracked 2 action items from the postmortem: **One**; **Two**."
        );
        assert_eq!(
            action_items_tracked_markdown(&[
                "One".to_string(),
                "Two".to_string(),
                "Three".to_string(),
                "Four".to_string(),
                "Five".to_string(),
            ]),
            "📝 Tracked 5 action items from the postmortem: **One**; **Two**; **Three** and 2 more."
        );
        assert_eq!(
            action_item_deleted_markdown("Rotate keys"),
            "🗑️ Deleted the action item **Rotate keys**."
        );
    }

    #[test]
    fn recognizes_multilingual_headings_and_deduplicates_untracked() {
        assert!(is_action_item_heading("Action Items"));
        assert!(is_action_item_heading("How We Prevent It"));
        assert!(is_action_item_heading("To Do"));
        assert!(!is_action_item_heading("How to do a rollback"));
        assert!(is_action_item_heading("Nächste Schritte"));
        assert!(is_action_item_heading("アクションアイテム"));
        assert!(is_action_item_heading("行动项"));
        assert!(!is_action_item_heading("Prevention"));

        let items = vec![
            PostmortemNoteActionItem {
                title: "Add alerts!".to_string(),
                is_done: false,
                owner_text: None,
                due_day: None,
            },
            PostmortemNoteActionItem {
                title: "Rotate keys".to_string(),
                is_done: true,
                owner_text: None,
                due_day: None,
            },
            PostmortemNoteActionItem {
                title: "rotate   keys".to_string(),
                is_done: false,
                owner_text: None,
                due_day: None,
            },
        ];
        let untracked = filter_untracked_action_items(&items, &["add alerts"]);
        assert_eq!(untracked.len(), 1);
        assert_eq!(untracked[0].title, "Rotate keys");
    }
}

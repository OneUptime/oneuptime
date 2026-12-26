//! Per-channel message fit budgets (`MessageFit`, `TelegramMessageFit`,
//! `WhatsAppTemplateFit`, `SlackFit`, and `MicrosoftTeamsMessageSize`).

use crate::code_fence::CodeFence;
use crate::guards::{cut_to_length, InlineImageDataUri, InlineImageMimeType};
use serde_json::Value;
use std::collections::HashMap;

// ============================================================================
// 1. Core MessageFit Constants & Multi-Field Water-Level Fitter
// ============================================================================

/// Standard Unicode truncation note.
pub const TRUNCATED_TEXT_NOTE: &str = "… (truncated — see OneUptime for the full text)";
/// GSM-7 safe truncation note for SMS and Voice (avoids UCS-2 70-char SMS splitting).
pub const TRUNCATED_TEXT_NOTE_PLAIN: &str = "... (truncated - see OneUptime for the full text)";
/// Compact truncation note for short labels, titles, and WhatsApp template params.
pub const TRUNCATED_NAME_NOTE: &str = "…";

/// Twilio SMS body character cap (`1,600`).
pub const MAX_SMS_LENGTH: usize = 1_600;
/// Twilio TwiML response character cap (`4,000`).
pub const MAX_CALL_TWIML_LENGTH: usize = 4_000;
/// Meta WhatsApp template rendered text cap (`1,024`).
pub const MAX_WHATSAPP_TEMPLATE_TEXT_LENGTH: usize = 1_024;
/// Telegram message rendered text cap (`4,096`).
pub const MAX_TELEGRAM_MESSAGE_LENGTH: usize = 4_096;
/// Discord webhook message content cap (`2,000`).
pub const MAX_DISCORD_MESSAGE_LENGTH: usize = 2_000;
/// Expo / Web Push UTF-8 JSON payload text budget (`3,072` bytes).
pub const MAX_PUSH_TEXT_BYTES: usize = 3_072;
/// Call & SMS Gateway message cap (`16,384` chars).
pub const MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH: usize = 16_384;

/// Maximum iterative water-level fitting passes.
pub const MAX_FIT_ATTEMPTS: usize = 5;
/// Safety margin applied per fitting pass (`0.9`).
pub const FIT_MARGIN: f64 = 0.9;

/// UTF-16 code unit count (matches JavaScript `String.length` used by Twilio/Telegram/Teams).
#[inline]
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Fits a single string to `max_length` UTF-16 code units, appending `note` when truncated.
pub fn fit_text_to_length(text: &str, max_length: usize, note: &str) -> String {
    if utf16_len(text) <= max_length {
        return text.to_owned();
    }
    let note_len = utf16_len(note);
    if note_len >= max_length {
        return cut_to_length(text, max_length).to_owned();
    }
    let kept = cut_to_length(text, max_length - note_len).trim_end();
    format!("{kept}{note}")
}

/// Computes the water-filling threshold so that clamping every entry of `sizes`
/// to `level` sums to `<= available` while keeping short fields completely intact.
/// Returns `f64::INFINITY` when the sum already fits.
pub fn get_water_level(sizes: &[usize], available: f64) -> f64 {
    let mut ascending: Vec<f64> = sizes.iter().map(|&s| s as f64).collect();
    ascending.sort_by(|a, b| a.total_cmp(b));
    let mut remaining = available.max(0.0);

    for (idx, &sz) in ascending.iter().enumerate() {
        let share = remaining / (ascending.len() - idx) as f64;
        if sz > share {
            return share;
        }
        remaining -= sz;
    }
    f64::INFINITY
}

/// Fits multiple fields together within `budget` using iterative water-level clamping
/// (`MAX_FIT_ATTEMPTS = 5`, `FIT_MARGIN = 0.9`). Short fields stay uncut.
pub fn fit_texts_to_budget<FM, FN>(
    texts: &[String],
    budget: usize,
    mut measure: FM,
    mut get_note: FN,
) -> Vec<String>
where
    FM: FnMut(&str, usize) -> usize,
    FN: FnMut(usize) -> &'static str,
{
    fit_texts_to_budget_with(texts, budget, &mut measure, &mut get_note)
}

fn fit_texts_to_budget_with(
    texts: &[String],
    budget: usize,
    measure: &mut dyn FnMut(&str, usize) -> usize,
    get_note: &mut dyn FnMut(usize) -> &'static str,
) -> Vec<String> {
    let sizes: Vec<usize> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| measure(t, i))
        .collect();
    let initial_sum: usize = sizes.iter().copied().fold(0usize, usize::saturating_add);
    if initial_sum <= budget {
        return texts.to_vec();
    }

    let mut available = (budget as f64) * FIT_MARGIN;
    let mut fitted = texts.to_vec();

    for _ in 0..MAX_FIT_ATTEMPTS {
        let level = get_water_level(&sizes, available);
        fitted = texts
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let sz = sizes[i];
                if (sz as f64) <= level {
                    return t.clone();
                }
                // `level` is finite and not negative here, so the cast floors it.
                let max_len = (((utf16_len(t) as f64) * level) / (sz as f64)) as usize;
                fit_text_to_length(t, max_len, get_note(i))
            })
            .collect();

        let total: usize = fitted
            .iter()
            .enumerate()
            .map(|(i, t)| measure(t, i))
            .fold(0usize, usize::saturating_add);
        if total <= budget || available <= 0.0 {
            break;
        }
        available = available * ((budget as f64) / (total as f64)) * FIT_MARGIN;
    }

    fitted
}

fn is_push_address(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("//")
        || value.starts_with('/')
}

fn json_string_utf8_bytes(s: &str) -> usize {
    serde_json::to_string(s).map_or(s.len() + 2, |encoded| encoded.len())
}

/// Fits push notification fields to `budget_bytes` UTF-8 JSON bytes, as Node's
/// `PushNotificationService.fitMessage` does: `fields[0]` is the title and
/// `fields[1]` the body, both always cut to fit; the rest are the texts of its
/// data, of which an address (`https://`, `//`, `/...`) is never cut. The body
/// ends with [`TRUNCATED_TEXT_NOTE`] when cut, every other text with
/// [`TRUNCATED_NAME_NOTE`].
pub fn fit_push_texts(fields: &[String], budget_bytes: usize) -> Vec<String> {
    let mut fixed_bytes = 0usize;
    let mut cuttable_indices = Vec::new();
    let mut cuttable_texts = Vec::new();

    for (idx, val) in fields.iter().enumerate() {
        if idx >= 2 && is_push_address(val) {
            fixed_bytes = fixed_bytes.saturating_add(json_string_utf8_bytes(val));
        } else {
            cuttable_indices.push(idx);
            cuttable_texts.push(val.clone());
        }
    }

    let remaining = budget_bytes.saturating_sub(fixed_bytes);
    // The title and the body are never left out, so they are the first two texts.
    let fitted = fit_texts_to_budget(
        &cuttable_texts,
        remaining,
        |s, _| json_string_utf8_bytes(s),
        |i| {
            if i == 1 {
                TRUNCATED_TEXT_NOTE
            } else {
                TRUNCATED_NAME_NOTE
            }
        },
    );

    let mut out = fields.to_vec();
    for (pos, orig_idx) in cuttable_indices.into_iter().enumerate() {
        out[orig_idx] = fitted[pos].clone();
    }
    out
}

// ============================================================================
// 2. TelegramMessageFit
// ============================================================================

/// Telegram message text + optional parse mode returned by [`fit_telegram_message`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramMessageText {
    /// Fitted message text.
    pub text: String,
    /// Preserved parse mode (`Some("HTML")`), or `None` when Markdown fell back to plain text.
    pub parse_mode: Option<String>,
}

const TELEGRAM_NOTE: &str = "\n\n… (truncated — see OneUptime for the full text)";

fn telegram_tag_name(tag: &str) -> String {
    let inner = tag
        .strip_prefix("</")
        .or_else(|| tag.strip_prefix('<'))
        .unwrap_or("")
        .trim_start();
    inner
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The bytes the character reference at the start of `rest` (which starts with
/// `&`) takes: through the `;` that ends it when that `;` is at most 32 UTF-16
/// units after the `&` (Node: `referenceEnd - index <= 32`), else the `&` alone.
fn telegram_reference_len(rest: &str) -> usize {
    let mut units = 0usize;
    for (pos, ch) in rest.char_indices() {
        if ch == ';' {
            return pos + 1;
        }
        units += ch.len_utf16();
        if units > 32 {
            break;
        }
    }
    1
}

/// Fits Telegram HTML to `max_length` visible characters (UTF-16 units as Telegram
/// counts them): tags take 0 characters, entities (`&amp;`, `&#...;`) count as 1,
/// never splits tags/entities/emojis, and closes every still-open tag before the note.
pub fn fit_telegram_html(html: &str, max_length: usize) -> String {
    if utf16_len(html) <= max_length {
        return html.to_owned();
    }
    let note_len = utf16_len(TELEGRAM_NOTE);
    let budget = max_length.saturating_sub(note_len);
    let mut open_tags: Vec<String> = Vec::new();
    let mut text_len = 0usize;
    let mut cut = 0usize;
    let mut tags_open_at_cut: Vec<String> = Vec::new();
    let mut cut_found = false;

    let mut idx = 0usize;

    while text_len <= max_length {
        let Some(ch) = html[idx..].chars().next() else {
            break;
        };
        if ch == '<' {
            let Some(rel_gt) = html[idx..].find('>') else {
                text_len += utf16_len(&html[idx..]);
                break;
            };
            let tag_end = idx + rel_gt;
            let tag = &html[idx..=tag_end];
            let name = telegram_tag_name(tag);
            if tag.starts_with("</") {
                if let Some(pos) = open_tags.iter().rposition(|t| t == &name) {
                    open_tags.remove(pos);
                }
            } else if !name.is_empty() && !tag.ends_with("/>") {
                open_tags.push(name);
            }
            idx = tag_end + 1;
            if !cut_found {
                cut = idx;
                tags_open_at_cut = open_tags.clone();
            }
            continue;
        }

        // A character reference is one character; anything else is itself.
        let (next, units) = if ch == '&' {
            (idx + telegram_reference_len(&html[idx..]), 1)
        } else {
            (idx + ch.len_utf8(), ch.len_utf16())
        };

        if !cut_found && text_len + units > budget {
            cut_found = true;
        }
        text_len += units;
        idx = next;
        if !cut_found {
            cut = idx;
        }
    }

    if text_len <= max_length {
        return html.to_owned();
    }

    let mut out = html[..cut].trim_end().to_owned();
    for tag in tags_open_at_cut.into_iter().rev() {
        out.push_str(&format!("</{tag}>"));
    }
    out.push_str(TELEGRAM_NOTE);
    out
}

/// Fits a Telegram message to `MAX_TELEGRAM_MESSAGE_LENGTH` (`4,096`):
/// - `"HTML"` preserves valid closed HTML tags via [`fit_telegram_html`].
/// - `"Markdown"` / `"MarkdownV2"` (or plain) falls back to plain text (`parse_mode: None`) when cut.
pub fn fit_telegram_message(text: &str, parse_mode: Option<&str>) -> TelegramMessageText {
    if utf16_len(text) <= MAX_TELEGRAM_MESSAGE_LENGTH {
        return TelegramMessageText {
            text: text.to_owned(),
            parse_mode: parse_mode.map(str::to_owned),
        };
    }
    if parse_mode == Some("HTML") {
        return TelegramMessageText {
            text: fit_telegram_html(text, MAX_TELEGRAM_MESSAGE_LENGTH),
            parse_mode: Some("HTML".to_owned()),
        };
    }
    TelegramMessageText {
        text: fit_text_to_length(text, MAX_TELEGRAM_MESSAGE_LENGTH, TELEGRAM_NOTE),
        parse_mode: None,
    }
}

// ============================================================================
// 3. WhatsAppTemplateFit
// ============================================================================

fn is_http_link(val: &str) -> bool {
    let lower = val.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Fits WhatsApp template variables so the rendered `template_text` stays within
/// `MAX_WHATSAPP_TEMPLATE_TEXT_LENGTH` (`1,024`). Never truncates `http(s)://` links.
pub fn fit_whatsapp_template_variables(
    template_text: &str,
    variables: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut occurrences: HashMap<String, usize> = HashMap::new();
    let mut fixed_len = utf16_len(template_text);

    // Scan `{{ var_name }}` placeholders linearly without regexes.
    let mut pos = 0usize;
    while let Some(rel) = template_text[pos..].find("{{") {
        let open = pos + rel;
        let Some(rel_close) = template_text[open + 2..].find("}}") else {
            break;
        };
        let close = open + 2 + rel_close;
        let inner = template_text[open + 2..close].trim();
        if !inner.is_empty()
            && inner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            fixed_len = fixed_len.saturating_sub(utf16_len(&template_text[open..close + 2]));
            *occurrences.entry(inner.to_owned()).or_insert(0) += 1;
            pos = close + 2;
        } else {
            // Node's pattern is tried again from the next character: "{{{a}}"
            // holds "{{a}}".
            pos = open + 1;
        }
    }

    let mut cuttable_names: Vec<String> = Vec::new();
    let mut sorted_keys: Vec<(&String, &usize)> = occurrences.iter().collect();
    sorted_keys.sort_by_key(|(k, _)| k.as_str());

    for (name, &count) in sorted_keys {
        let Some(val) = variables.get(name) else {
            continue;
        };
        if is_http_link(val) {
            fixed_len = fixed_len.saturating_add(utf16_len(val).saturating_mul(count));
        } else {
            cuttable_names.push(name.clone());
        }
    }

    let values: Vec<String> = cuttable_names
        .iter()
        .map(|n| variables.get(n).cloned().unwrap_or_default())
        .collect();
    let budget = MAX_WHATSAPP_TEMPLATE_TEXT_LENGTH.saturating_sub(fixed_len);
    let fitted = fit_texts_to_budget(
        &values,
        budget,
        |text, idx| {
            let count = occurrences.get(&cuttable_names[idx]).copied().unwrap_or(1);
            utf16_len(text).saturating_mul(count)
        },
        |_| TRUNCATED_NAME_NOTE,
    );

    let mut result = variables.clone();
    for (idx, name) in cuttable_names.into_iter().enumerate() {
        result.insert(name, fitted[idx].clone());
    }
    result
}

// ============================================================================
// 4. Slack Budgets, Pipe-Table Converter & Inline Image Policy
// ============================================================================

/// Maximum characters in one Slack Block Kit `section.text`.
pub const SLACK_SECTION_TEXT_MAX_LENGTH: usize = 3_000;
/// Maximum characters in one Slack Block Kit `header.text`.
pub const SLACK_HEADER_TEXT_MAX_LENGTH: usize = 150;
/// Maximum Block Kit blocks per Slack message.
pub const SLACK_MAX_BLOCKS_PER_MESSAGE: usize = 50;
/// Maximum Block Kit blocks per Slack modal.
pub const SLACK_MAX_BLOCKS_PER_MODAL: usize = 100;
/// Maximum Markdown characters prepared for a single Slack Markdown block (`11 * 3,000`).
pub const SLACK_MARKDOWN_MAX_LENGTH: usize = 33_000;
/// Maximum inline images uploaded per Slack message.
pub const SLACK_MAX_IMAGES_PER_MESSAGE: usize = 10;
/// Maximum combined decoded bytes across all uploaded images in one Slack message (`10 MiB`).
pub const SLACK_MAX_IMAGE_BYTES_PER_MESSAGE: usize = 10 * 1024 * 1024;

/// Returns `true` if Slack can render this inline image from an uploaded file (PNG, JPEG, GIF only).
pub const fn is_slack_inline_image_supported(image: &InlineImageDataUri) -> bool {
    matches!(
        image.mime_type,
        InlineImageMimeType::Png | InlineImageMimeType::Jpeg | InlineImageMimeType::Gif
    )
}

fn split_table_cells(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for ch in inner.chars() {
        if escaped {
            // Only `|` is escaped for the table's sake. What is escaped for Markdown stays so.
            if ch != '|' {
                current.push('\\');
            }
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '|' {
            cells.push(current.trim().to_owned());
            current.clear();
            continue;
        }
        current.push(ch);
    }
    if escaped {
        current.push('\\');
    }
    cells.push(current.trim().to_owned());
    cells
}

fn is_table_separator_line(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains('-') {
        return false;
    }
    let cells = split_table_cells(trimmed);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim();
            !t.is_empty()
                && t.bytes().all(|b| matches!(b, b'-' | b':'))
                && t.bytes().filter(|&b| b == b'-').count() >= 1
        })
}

/// A row of a table as a line for each cell that says something, after the row's `number`; none
/// when no cell does.
fn table_row_for_slack(headers: &[String], row: &str, number: Option<usize>) -> Option<String> {
    let cells = split_table_cells(row).into_iter().enumerate();
    let mut lines: Vec<String> = cells
        .filter(|(_, value)| !value.is_empty())
        .map(|(column, value)| {
            // The header is bold as a whole, and bold of its own would end that.
            let header = headers.get(column).map(|header| header.replace("**", ""));
            match header.filter(|header| !header.is_empty()) {
                Some(header) => format!("**{header}:** {value}"),
                None => value,
            }
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    if let Some(number) = number {
        lines.insert(0, format!("_{number}._"));
    }
    Some(lines.join("\n"))
}

/// Writes GFM pipe tables, which Slack does not draw, as `**Header:** value` lines: an empty
/// cell is left out, and each of several rows begins with its number. Code blocks stay as they
/// are.
pub fn convert_markdown_tables_for_slack(markdown: &str) -> String {
    let lines: Vec<&str> = markdown.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut fence: Option<CodeFence> = None;
    let mut i = 0usize;

    while let Some(&line) = lines.get(i) {
        fence = match fence {
            Some(open) if open.is_closed_by(line) => None,
            Some(open) => Some(open),
            None => CodeFence::opened_by(line),
        };
        let next = lines.get(i + 1).copied().unwrap_or_default();
        if fence.is_some() || !line.contains('|') || !is_table_separator_line(next) {
            out.push(line.to_owned());
            i += 1;
            continue;
        }
        let headers = split_table_cells(line);
        let is_row = |line: &&&str| line.contains('|') && !line.trim().is_empty();
        let rows: Vec<&str> = lines[i + 2..].iter().take_while(is_row).copied().collect();
        let written: Vec<String> = rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let number = (rows.len() > 1).then_some(index + 1);
                table_row_for_slack(&headers, row, number)
            })
            .collect();
        if !written.is_empty() {
            out.push(written.join("\n\n"));
        }
        i += 2 + rows.len();
    }

    out.join("\n")
}

/// Most section blocks one Markdown payload is split into (Node's
/// `SlackUtil.MAX_SECTIONS_PER_MARKDOWN_BLOCK`).
pub const SLACK_MAX_SECTIONS_PER_MARKDOWN_BLOCK: usize = 10;
/// Ends the last section of a payload that did not fit in
/// [`SLACK_MAX_SECTIONS_PER_MARKDOWN_BLOCK`] sections (Node's
/// `SlackUtil.TRUNCATED_SECTION_NOTE`).
pub const SLACK_TRUNCATED_SECTION_NOTE: &str =
    "\n\n_\u{2026} (truncated \u{2014} see OneUptime for the full text)_";

const SLACK_CODE_FENCE: &str = "```";
const SLACK_CODE_FENCE_CLOSE: &str = "\n```";
const SLACK_CODE_FENCE_REOPEN: &str = "```\n";

/// Splits Slack `mrkdwn` text into section texts of at most `max_len` UTF-16
/// units, as Node's `SlackUtil.splitSectionText` (Server/Utils/Workspace/
/// Slack/Slack.ts) does with `max_len` as its section length: between
/// paragraphs where it can, else between groups of indented lines, else
/// between lines, else in a line at its last space in the second half, but
/// not within a link or marked text (`*bold*`) that fits in a section. A
/// ``` code block that a section boundary cuts through is closed and opened
/// again. Text that needs more than [`SLACK_MAX_SECTIONS_PER_MARKDOWN_BLOCK`]
/// sections keeps that many, the last ending with
/// [`SLACK_TRUNCATED_SECTION_NOTE`]. Text that fits is returned as it is; empty
/// text gives no section.
pub fn chunk_slack_section_text(text: &str, max_len: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    split_section_text(text, max_len, SLACK_MAX_SECTIONS_PER_MARKDOWN_BLOCK, false)
}

/// Splits Slack `mrkdwn` text into at most `max_sections` section texts (never
/// fewer than one) of at most [`SLACK_SECTION_TEXT_MAX_LENGTH`] UTF-16 units,
/// as Node's `SlackUtil.splitSectionText` does with its `maxSections` and
/// `isCutShort`, at the places [`chunk_slack_section_text`] splits at. The last
/// section ends with [`SLACK_TRUNCATED_SECTION_NOTE`] when the text needs more
/// sections, or when it was cut short before it got here (`is_cut_short`) even
/// though the rest fits: the note comes after the split, so no cap cuts it off.
/// Text that fits and was not cut short is one section as it is, empty text
/// included.
pub fn split_slack_section_text(
    text: &str,
    max_sections: usize,
    is_cut_short: bool,
) -> Vec<String> {
    split_section_text(
        text,
        SLACK_SECTION_TEXT_MAX_LENGTH,
        max_sections,
        is_cut_short,
    )
}

/// Node's `splitSectionText` with `max_len` as its section length.
fn split_section_text(
    text: &str,
    max_len: usize,
    max_sections: usize,
    is_cut_short: bool,
) -> Vec<String> {
    if utf16_len(text) <= max_len && !is_cut_short {
        return vec![text.to_owned()];
    }

    let piece_max_len = if text.contains(SLACK_CODE_FENCE) {
        max_len.saturating_sub(SLACK_CODE_FENCE_REOPEN.len() + SLACK_CODE_FENCE_CLOSE.len())
    } else {
        max_len
    };
    let mut pieces = split_slack_text_at_boundaries(text, piece_max_len);
    if pieces.is_empty() {
        // Nothing but white space: there is nothing to show.
        return vec![String::new()];
    }

    let max_sections = max_sections.max(1);
    let is_truncated = pieces.len() > max_sections || is_cut_short;
    if is_truncated {
        // The last section shown keeps what fits before the note.
        pieces.truncate(max_sections);
        let last = pieces.pop().unwrap_or_default();
        let note_len = utf16_len(SLACK_TRUNCATED_SECTION_NOTE);
        pieces.push(
            split_slack_text_at_boundaries(&last, piece_max_len.saturating_sub(note_len))
                .into_iter()
                .next()
                .unwrap_or_default(),
        );
    }

    let count = pieces.len();
    let mut is_inside_code_block = false;
    pieces
        .into_iter()
        .enumerate()
        .map(|(index, piece)| {
            let is_last = index + 1 == count;
            let mut section = if is_inside_code_block {
                format!("{SLACK_CODE_FENCE_REOPEN}{piece}")
            } else {
                piece.clone()
            };
            // An odd number of fences opens or closes a code block.
            if piece.matches(SLACK_CODE_FENCE).count() % 2 == 1 {
                is_inside_code_block = !is_inside_code_block;
            }
            if is_inside_code_block && (!is_last || is_truncated) {
                section.push_str(SLACK_CODE_FENCE_CLOSE);
            }
            if is_last && is_truncated {
                section.push_str(SLACK_TRUNCATED_SECTION_NOTE);
            }
            section
        })
        .collect()
}

/// Node's `splitTextAtBoundaries`: paragraphs, then groups of indented lines,
/// then lines, then cuts in a line, packed into pieces of at most `max_len`
/// UTF-16 units, without the line breaks around them and leaving out pieces
/// of nothing but white space.
fn split_slack_text_at_boundaries(text: &str, max_len: usize) -> Vec<String> {
    let mut cut_line = |line: &str| hard_cut_slack_line(line, max_len);
    let mut split_group =
        |group: &str| pack_slack_section_pieces(group.split('\n'), "\n", max_len, &mut cut_line);
    let mut split_paragraph = |paragraph: &str| {
        let groups = group_indented_slack_lines(paragraph);
        pack_slack_section_pieces(
            groups.iter().map(String::as_str),
            "\n",
            max_len,
            &mut split_group,
        )
    };
    pack_slack_section_pieces(text.split("\n\n"), "\n\n", max_len, &mut split_paragraph)
        .into_iter()
        .map(|piece| piece.trim_matches(['\n', '\r']).to_owned())
        .filter(|piece| !piece.trim().is_empty())
        .collect()
}

/// Node's `packSectionPieces`: joins units with `separator` while they fit in
/// `max_len` UTF-16 units, and splits a unit that is longer on its own.
fn pack_slack_section_pieces<'a>(
    units: impl Iterator<Item = &'a str>,
    separator: &str,
    max_len: usize,
    split_oversized_unit: &mut dyn FnMut(&str) -> Vec<String>,
) -> Vec<String> {
    let separator_len = utf16_len(separator);
    let mut pieces = Vec::new();
    // The piece being packed and its length; none until the first unit, so
    // an empty unit still keeps its separator.
    let mut current: Option<(String, usize)> = None;

    for unit in units {
        let unit_len = utf16_len(unit);
        if let Some((mut piece, piece_len)) = current.take() {
            if piece_len + separator_len + unit_len <= max_len {
                piece.push_str(separator);
                piece.push_str(unit);
                current = Some((piece, piece_len + separator_len + unit_len));
                continue;
            }
            pieces.push(piece);
        }
        if unit_len <= max_len {
            current = Some((unit.to_owned(), unit_len));
            continue;
        }
        let mut parts = split_oversized_unit(unit);
        let last = parts.pop();
        pieces.extend(parts);
        current = last.map(|part| {
            let part_len = utf16_len(&part);
            (part, part_len)
        });
    }

    pieces.extend(current.map(|(piece, _)| piece));
    pieces
}

/// Node's `groupIndentedLines`: a line starting with a space or a tab goes
/// with the line before it.
fn group_indented_slack_lines(paragraph: &str) -> Vec<String> {
    let mut groups: Vec<String> = Vec::new();
    for line in paragraph.split('\n') {
        if line.starts_with([' ', '\t']) {
            if let Some(group) = groups.last_mut() {
                group.push('\n');
                group.push_str(line);
                continue;
            }
        }
        groups.push(line.to_owned());
    }
    groups
}

/// Cuts a line into pieces of at most `max_len` UTF-16 units, as Node's `hardCutLine` does, but
/// where it would cut a link or marked text apart ([`slack_cut_at`]).
fn hard_cut_slack_line(line: &str, max_len: usize) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut rest = line;

    while utf16_len(rest) > max_len {
        let (piece, after) = rest.split_at(slack_cut_at(rest, max_len));
        pieces.push(piece.to_owned());
        rest = after;
    }

    pieces.push(rest.to_owned());
    pieces
}

/// Where to cut the first piece off a line of more than `max_len` UTF-16 units: after its last
/// space when that is in the second half, else between whole characters, and before what Slack
/// reads as one ([`slack_spans`]) where that fits in the next piece. A character wider than
/// `max_len` is taken whole, so every cut moves on.
fn slack_cut_at(line: &str, max_len: usize) -> usize {
    let mut units = 0usize;
    let mut longest = 0usize;
    // How far what begins in this piece may go on: one that fits in a piece ends before.
    let mut reach = line.len();
    let mut spaces = Vec::new();
    for (at, ch) in line.char_indices() {
        units += ch.len_utf16();
        let end = at + ch.len_utf8();
        if units <= max_len {
            longest = end;
            if ch == ' ' && units >= max_len.div_ceil(2) {
                spaces.push(end);
            }
        } else if units > max_len.saturating_mul(2) {
            reach = at;
            break;
        }
    }
    if longest == 0 {
        return line.chars().next().map_or(line.len(), char::len_utf8);
    }

    let mut spans = slack_spans(&line[..reach]);
    spans.retain(|&(start, end)| utf16_len(&line[start..end]) <= max_len);
    spans.sort_unstable();
    // Those that overlap are one.
    spans.dedup_by(|next, span| {
        let overlaps = next.0 < span.1;
        if overlaps {
            span.1 = span.1.max(next.1);
        }
        overlaps
    });
    // Where the one that goes on past `at` begins.
    let cut_apart = |at: usize| {
        let before = spans.partition_point(|&(start, _)| start < at);
        let (start, end) = spans[..before].last()?;
        (at < *end).then_some(*start)
    };

    let last_space = spaces.iter().rfind(|&&space| cut_apart(space).is_none());
    match (last_space, cut_apart(longest)) {
        (Some(&space), _) => space,
        (None, None) => longest,
        (None, Some(start)) if start > 0 => start,
        // Nothing but parts that overlap: one of them has to be cut.
        (None, Some(_)) => spaces.last().copied().unwrap_or(longest),
    }
}

/// What Slack reads as one in a line of its `mrkdwn`: a link or a mention (`<...>`), an address
/// on its own, and what stands between two marks (`*bold*`, `_italic_`, `~strike~`, `` `code` ``).
/// Each is where it begins, and where the text after it does.
fn slack_spans(line: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0usize;
    for word in line.split_inclusive(' ') {
        if word.contains("://") {
            spans.push((start, start + word.trim_end().len()));
        }
        start += word.len();
    }

    let mut link = None;
    let mut marks = [('*', None), ('_', None), ('~', None), ('`', None)];
    let mut before = ' ';
    let mut chars = line.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        let after = chars.peek().map_or(' ', |(_, next)| *next);
        let end = at + ch.len_utf8();
        if ch == '<' {
            link = Some(at);
        } else if ch == '>' {
            spans.extend(link.take().map(|start| (start, end)));
        } else if let Some((_, open)) = marks.iter_mut().find(|(mark, _)| *mark == ch) {
            let ends = !before.is_whitespace() && !after.is_alphanumeric();
            let begins = !before.is_alphanumeric() && !after.is_whitespace();
            if let Some(start) = open.take_if(|_| ends) {
                spans.push((start, end));
            } else if begins {
                *open = Some(at);
            }
        }
        before = ch;
    }
    spans
}

// ============================================================================
// 5. MicrosoftTeamsMessageSize & Teams Inline Images
// ============================================================================

/// Adaptive card UTF-16 size retry ladder (`[40 KiB, 20 KiB, 0]`).
pub const MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES: [usize; 3] = [40 * 1024, 20 * 1024, 0];
/// Plain text reply UTF-16 byte budget (`40 KiB`).
pub const MICROSOFT_TEAMS_TEXT_MESSAGE_BUDGET_IN_BYTES: usize = 40 * 1024;
/// Single Markdown block UTF-16 byte budget (`80 KiB`).
pub const MICROSOFT_TEAMS_MARKDOWN_TEXT_BUDGET_IN_BYTES: usize = 80 * 1024;
/// Incoming Webhook `MessageCard` strict byte budget (`24 KiB`, `max(utf16, utf8)`).
pub const MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES: usize = 24 * 1024;
/// Truncation note appended to shortened Teams Markdown blocks.
pub const MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE: &str =
    "\n\n_… (truncated — see OneUptime for the full text)_";
const TEAMS_DEFAULT_TEXT_NOTE: &str =
    "…\n\n_This reply was shortened to fit in Microsoft Teams. Open OneUptime to see everything._";

/// Maximum single inline image bytes in a Teams Adaptive Card (`1 MiB`).
pub const TEAMS_MAX_IMAGE_BYTES: usize = 1024 * 1024;
/// Maximum inline images in one Teams Adaptive Card (`10`).
pub const TEAMS_MAX_IMAGES_PER_CARD: usize = 10;
/// Maximum combined inline image bytes in one Teams Adaptive Card (`2 MiB`).
pub const TEAMS_MAX_IMAGE_BYTES_PER_CARD: usize = 2 * 1024 * 1024;

/// Returns `true` if Teams supports embedding this inline raster image in an Adaptive Card
/// (PNG, JPEG, GIF only and `<= 1 MiB`).
pub const fn is_teams_inline_image_supported(image: &InlineImageDataUri) -> bool {
    matches!(
        image.mime_type,
        InlineImageMimeType::Png | InlineImageMimeType::Jpeg | InlineImageMimeType::Gif
    ) && image.byte_length <= TEAMS_MAX_IMAGE_BYTES
}

/// Microsoft Teams UTF-16/UTF-8 message size measurement and fitting utilities.
#[derive(Debug)]
pub struct MicrosoftTeamsMessageSize;

impl MicrosoftTeamsMessageSize {
    /// UTF-16 byte count (`s.encode_utf16().count() * 2`) as Bot Framework measures it.
    #[inline]
    pub fn get_size_in_bytes(text: &str) -> usize {
        text.encode_utf16().count() * 2
    }

    /// UTF-16 byte count of serialized JSON.
    pub fn get_json_size_in_bytes(value: &Value) -> usize {
        let text = serde_json::to_string(value).unwrap_or_default();
        Self::get_size_in_bytes(&text)
    }

    /// Stricter incoming webhook size: `max(utf16_bytes, utf8_bytes)`.
    pub fn get_incoming_webhook_size_in_bytes(text: &str) -> usize {
        Self::get_size_in_bytes(text).max(text.len())
    }

    /// Stricter incoming webhook size for a serialized JSON card: `max(utf16_bytes, utf8_bytes)`.
    pub fn get_incoming_webhook_json_size_in_bytes(value: &Value) -> usize {
        let text = serde_json::to_string(value).unwrap_or_default();
        Self::get_incoming_webhook_size_in_bytes(&text)
    }

    /// Fits Markdown text into `budget_in_bytes` using a custom byte measurer
    /// (defaulting to serialized JSON UTF-16 byte length).
    pub fn fit_markdown_text<F>(text: &str, mut measure_bytes: F, budget_in_bytes: usize) -> String
    where
        F: FnMut(&str) -> usize,
    {
        Self::fit_markdown_text_with(text, &mut measure_bytes, budget_in_bytes)
    }

    fn fit_markdown_text_with(
        text: &str,
        measure_bytes: &mut dyn FnMut(&str) -> usize,
        budget_in_bytes: usize,
    ) -> String {
        let max_units = budget_in_bytes / 2;
        let note_units = utf16_len(MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE);
        let text_units = utf16_len(text);
        let cut = |length: usize| {
            format!(
                "{}{MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE}",
                cut_to_length(text, length).trim_end()
            )
        };
        // What fits of `length` characters that measured `size` bytes.
        let shorter_length = |length: usize, size: usize| {
            ((((length as f64) * (budget_in_bytes as f64)) / (size as f64) * FIT_MARGIN) as usize)
                .max(1)
        };

        let mut length = if text_units <= max_units {
            let sz = measure_bytes(text);
            if sz <= budget_in_bytes {
                return text.to_owned();
            }
            shorter_length(text_units, sz)
                .saturating_sub(note_units)
                .max(1)
        } else {
            max_units.saturating_sub(note_units).max(1)
        };

        let mut fitted = cut(length);

        for _ in 0..MAX_FIT_ATTEMPTS {
            let sz = measure_bytes(&fitted);
            if sz <= budget_in_bytes || length <= 1 {
                break;
            }
            length = shorter_length(length, sz);
            fitted = cut(length);
        }

        fitted
    }

    /// Fits an Adaptive Card JSON payload to `budget_in_bytes` (excluding `Image`
    /// elements from the UTF-16 budget, as Teams exempts base64 data URI images),
    /// clamping the longest `TextBlock` elements via water-level fitting.
    pub fn fit_adaptive_card(card: &Value, budget_in_bytes: usize) -> Value {
        let Some(body_arr) = card.get("body").and_then(Value::as_array) else {
            return card.clone();
        };

        // The card with `body` as its body: as Teams counts it, without its images.
        let with_body = |body: &[Value], keep_images: bool| -> Value {
            let mut copy = card.clone();
            copy["body"] = body
                .iter()
                .filter(|el| keep_images || el.get("type").and_then(Value::as_str) != Some("Image"))
                .cloned()
                .collect();
            copy
        };

        let mut size_in_bytes = Self::get_json_size_in_bytes(&with_body(body_arr, false));
        let text_indices: Vec<usize> = body_arr
            .iter()
            .enumerate()
            .filter_map(|(i, el)| {
                if el.get("type").and_then(Value::as_str) == Some("TextBlock")
                    && el.get("text").and_then(Value::as_str).is_some()
                {
                    Some(i)
                } else {
                    None
                }
            })
            .collect();

        if size_in_bytes <= budget_in_bytes || text_indices.is_empty() {
            return card.clone();
        }

        let texts: Vec<String> = text_indices
            .iter()
            .map(|&i| {
                body_arr[i]
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            })
            .collect();
        let text_sizes: Vec<usize> = texts
            .iter()
            .map(|t| {
                let encoded = serde_json::to_string(t).unwrap_or_default();
                Self::get_size_in_bytes(&encoded)
            })
            .collect();
        let sum_text: usize = text_sizes.iter().sum();
        let other_bytes = size_in_bytes.saturating_sub(sum_text);

        let mut text_budget = (budget_in_bytes as f64) * FIT_MARGIN - (other_bytes as f64);
        let mut fitted = card.clone();
        let note_units = utf16_len(MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE);

        for _ in 0..MAX_FIT_ATTEMPTS {
            let level = get_water_level(&text_sizes, text_budget);
            let mut next_body = body_arr.clone();
            for (t_idx, &body_idx) in text_indices.iter().enumerate() {
                let sz = text_sizes[t_idx];
                if (sz as f64) <= level {
                    continue;
                }
                let orig = &texts[t_idx];
                let orig_units = utf16_len(orig);
                let scaled = (((orig_units as f64) * level) / (sz as f64)) as usize;
                let cut_units = scaled.saturating_sub(note_units).max(1);
                let cut_text = format!(
                    "{}{MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE}",
                    cut_to_length(orig, cut_units).trim_end()
                );
                // A text block is an object: `type` was read from it.
                if utf16_len(&cut_text) < orig_units {
                    next_body[body_idx]["text"] = Value::String(cut_text);
                }
            }
            fitted = with_body(&next_body, true);
            size_in_bytes = Self::get_json_size_in_bytes(&with_body(&next_body, false));
            if size_in_bytes <= budget_in_bytes {
                break;
            }
            text_budget =
                text_budget * ((budget_in_bytes as f64) / (size_in_bytes as f64)) * FIT_MARGIN;
        }

        fitted
    }

    /// Fits a plain-text Teams reply to `budget_in_bytes` UTF-16 bytes, as Node's
    /// `MicrosoftTeamsMessageSize.fitTextToBudget`: cut at the last line break
    /// that fits (anywhere after the first character), else mid-line - never
    /// inside a surrogate pair - and followed by the note when the note fits.
    pub fn fit_text_to_budget(
        text: &str,
        budget_in_bytes: usize,
        truncation_note: Option<&str>,
    ) -> String {
        if Self::get_size_in_bytes(text) <= budget_in_bytes {
            return text.to_owned();
        }
        let max_units = budget_in_bytes / 2;
        let requested_note = truncation_note.unwrap_or(TEAMS_DEFAULT_TEXT_NOTE);
        let note = if utf16_len(requested_note) <= max_units {
            requested_note
        } else {
            ""
        };
        let max_len = max_units.saturating_sub(utf16_len(note));
        // The last line break at or before `max_len` (Node:
        // `text.lastIndexOf("\n", maxLength)`, used when it is past 0), and
        // where the first character that does not fit starts. The text is
        // longer than `max_len`, so the loop always stops at that character.
        let mut units = 0usize;
        let mut last_line_break = 0usize;
        let mut end = text.len();
        for (idx, ch) in text.char_indices() {
            if ch == '\n' {
                last_line_break = idx;
            }
            units += ch.len_utf16();
            if units > max_len {
                end = idx;
                break;
            }
        }
        let kept = if last_line_break > 0 {
            &text[..last_line_break]
        } else {
            &text[..end]
        };
        format!("{}{note}", kept.trim_end())
    }
}

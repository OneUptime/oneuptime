use super::*;
use crate::slack::trim_trailing_blank_lines_outside_fence;

// ============================================================================
// 4. Adaptive Card v1.5 Builder + Token Exchange + Proactive & Incoming Webhook Client
// ============================================================================

/// Action button inside a Teams Adaptive Card v1.5.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsCardButton {
    /// Button display label.
    pub title: String,
    /// Optional open-URL destination (renders `Action.OpenUrl`).
    pub url: Option<String>,
    /// Optional action payload data (renders `Action.Submit`).
    pub data: Option<Value>,
}

/// Builds a Microsoft Teams Adaptive Card v1.5 JSON object with inline images
/// (`<= 1 MiB` each, `<= 10` images, `<= 2 MiB` total, PNG/JPEG/GIF only) and
/// UTF-16 budget fitting (`budget_bytes = 0` strips optional lists/actions).
pub fn build_adaptive_card_v15(
    title: &str,
    markdown: &str,
    buttons: &[TeamsCardButton],
    budget_bytes: usize,
    include_images: bool,
) -> Value {
    let mut body: Vec<Value> = Vec::new();
    if !title.trim().is_empty() {
        body.push(json!({
            "type": "TextBlock",
            "text": title,
            "weight": "Bolder",
            "size": "Medium",
            "wrap": true
        }));
    }

    if include_images {
        let split = ChatInlineImages::split(markdown);
        let mut img_count = 0usize;
        let mut img_bytes = 0usize;
        for piece in split.pieces {
            match piece {
                ChatMarkdownPiece::Markdown(text) => {
                    body.push(json!({
                        "type": "TextBlock",
                        "text": trim_trailing_blank_lines_outside_fence(&text),
                        "wrap": true
                    }));
                }
                ChatMarkdownPiece::Image(img) => {
                    if is_teams_inline_image_supported(&img.image)
                        && img_count < TEAMS_MAX_IMAGES_PER_CARD
                        && img_bytes.saturating_add(img.image.byte_length)
                            <= TEAMS_MAX_IMAGE_BYTES_PER_CARD
                    {
                        img_count += 1;
                        img_bytes += img.image.byte_length;
                        body.push(json!({
                            "type": "Image",
                            "url": img.image.data_uri,
                            "altText": if img.alt_text.is_empty() { "Image" } else { img.alt_text.as_str() },
                            "msTeams": { "allowExpand": true }
                        }));
                    } else if !img.fallback_markdown.is_empty() {
                        body.push(json!({
                            "type": "TextBlock",
                            "text": img.fallback_markdown,
                            "wrap": true
                        }));
                    }
                }
            }
        }
    } else {
        let plain_md = ChatInlineImages::to_text(markdown);
        if !plain_md.trim().is_empty() {
            body.push(json!({
                "type": "TextBlock",
                "text": plain_md,
                "wrap": true
            }));
        }
    }

    let mut actions: Vec<Value> = Vec::new();
    if budget_bytes > 0 {
        for btn in buttons {
            if let Some(url) = &btn.url {
                actions.push(json!({
                    "type": "Action.OpenUrl",
                    "title": btn.title,
                    "url": url
                }));
            } else {
                actions.push(json!({
                    "type": "Action.Submit",
                    "title": btn.title,
                    "data": btn.data.clone().unwrap_or(Value::Null)
                }));
            }
        }
    }

    let mut card = Map::new();
    card.insert(
        "$schema".to_owned(),
        json!("http://adaptivecards.io/schemas/adaptive-card.json"),
    );
    card.insert("type".to_owned(), json!("AdaptiveCard"));
    card.insert("version".to_owned(), json!("1.5"));
    card.insert("body".to_owned(), Value::Array(body));
    if !actions.is_empty() {
        card.insert("actions".to_owned(), Value::Array(actions));
    }
    let card = Value::Object(card);

    if budget_bytes > 0 {
        MicrosoftTeamsMessageSize::fit_adaptive_card(&card, budget_bytes)
    } else {
        // Minimal 0-budget fallback: cap text blocks conservatively to 4 KiB.
        MicrosoftTeamsMessageSize::fit_adaptive_card(&card, 4 * 1024)
    }
}

/// Default number of retries for transient Teams / Entra ID 429 / 5xx / transport failures.
pub(super) const DEFAULT_TEAMS_RETRY_MAX_ATTEMPTS: usize = 2;

/// Default base backoff delay for Teams retries.
pub(super) const DEFAULT_TEAMS_RETRY_BASE_DELAY: Duration = Duration::from_millis(500);

/// Upper bound on any single Teams retry delay (including `Retry-After`).
pub(super) const DEFAULT_TEAMS_RETRY_MAX_DELAY: Duration = Duration::from_secs(30);

pub(super) fn is_retryable_teams_status(status: reqwest::StatusCode) -> bool {
    let code = status.as_u16();
    code == 408 || code == 425 || code == 429 || (500..=599).contains(&code)
}

pub(super) fn teams_retry_delay(
    headers: Option<&reqwest::header::HeaderMap>,
    attempt: usize,
    base: Duration,
    max_delay: Duration,
) -> Duration {
    if let Some(secs) = headers
        .and_then(|h| h.get(reqwest::header::RETRY_AFTER))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        return Duration::from_secs(secs).min(max_delay);
    }
    let factor = 1u32.checked_shl(attempt.min(10) as u32).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(max_delay)
}

pub(super) const FULL_WIDTH_COLON: char = '\u{FF1A}';

pub(super) fn is_markdown_escapable_punct(ch: char) -> bool {
    matches!(
        ch,
        '\\' | '`'
            | '*'
            | '_'
            | '{'
            | '}'
            | '['
            | ']'
            | '('
            | ')'
            | '#'
            | '+'
            | '-'
            | '.'
            | '!'
            | '|'
            | '~'
            | '>'
            | '<'
            | ':'
            | '/'
            | '&'
            | '"'
            | '\''
    )
}

pub(super) fn unescape_markdown_backslashes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(&next) = chars.peek() {
                if is_markdown_escapable_punct(next) {
                    out.push(next);
                    chars.next();
                    continue;
                }
            }
        }
        out.push(ch);
    }
    out
}

pub(super) fn escape_message_card_code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

pub(super) fn escape_message_card_cell(cell: &str) -> String {
    escape_message_card_code(&unescape_markdown_backslashes(cell))
}

pub(super) fn split_unescaped_pipes(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut prev_backslash = false;
    for ch in line.chars() {
        if ch == '|' && !prev_backslash {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                cells.push(trimmed.to_owned());
            }
            current.clear();
            prev_backslash = false;
        } else {
            prev_backslash = ch == '\\' && !prev_backslash;
            current.push(ch);
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        cells.push(trimmed.to_owned());
    }
    cells
}

pub(super) fn is_pipe_row(line: &str) -> bool {
    line.len() >= 3 && line.starts_with('|') && line.ends_with('|')
}

pub(super) fn is_delimiter_row(line: &str) -> bool {
    if !is_pipe_row(line) {
        return false;
    }
    let inner = &line[1..line.len() - 1];
    inner
        .chars()
        .all(|c| c == '-' || c == ':' || c == '|' || c.is_whitespace())
}

pub(super) fn format_pipe_table_as_html(lines: &[&str]) -> String {
    let header_line = lines.first().copied().unwrap_or_default();
    let headers = split_unescaped_pipes(header_line);
    let data_rows = lines.get(2..).unwrap_or_default();

    let mut html = String::from(r#"<table style="border-collapse: collapse; width: 100%;"><tr>"#);
    for header in &headers {
        html.push_str(r#"<th style="border: 1px solid #ddd; padding: 8px; background-color: #f2f2f2; text-align: left;"><strong>"#);
        html.push_str(&escape_message_card_cell(header));
        html.push_str("</strong></th>");
    }
    html.push_str("</tr>");

    for row in data_rows {
        let cells = split_unescaped_pipes(row);
        if cells.is_empty() {
            continue;
        }
        html.push_str("<tr>");
        for cell in &cells {
            html.push_str(r#"<td style="border: 1px solid #ddd; padding: 8px;">"#);
            html.push_str(&escape_message_card_cell(cell));
            html.push_str("</td>");
        }
        html.push_str("</tr>");
    }
    html.push_str("</table>");
    html
}

/// Converts Markdown pipe tables to HTML tables for Teams `MessageCard`
/// (`MicrosoftTeams.convertMarkdownTablesToHtml` / `PipeTables.replacePipeTables`).
pub(super) fn convert_markdown_tables_to_html(markdown: &str) -> String {
    if !markdown.contains('|') {
        return markdown.to_owned();
    }
    let lines: Vec<&str> = markdown.split('\n').collect();
    let mut output: Vec<String> = Vec::with_capacity(lines.len());
    let mut index = 0usize;
    while index < lines.len() {
        if !is_pipe_row(lines[index]) {
            output.push(lines[index].to_owned());
            index += 1;
            continue;
        }
        let mut run_end = index + 1;
        while run_end < lines.len() && is_pipe_row(lines[run_end]) {
            run_end += 1;
        }
        let has_delimiter =
            (index + 1..run_end.saturating_sub(1)).any(|r| is_delimiter_row(lines[r]));
        if !has_delimiter {
            for row in &lines[index..run_end] {
                output.push((*row).to_owned());
            }
            index = run_end;
            continue;
        }
        let mut formatted = format_pipe_table_as_html(&lines[index..run_end]);
        if index == 0 {
            formatted.insert(0, '\n');
        }
        if run_end == lines.len() {
            formatted.push('\n');
        }
        output.push(formatted);
        index = run_end;
    }
    output.join("\n")
}

#[derive(Debug, Clone)]
pub(super) struct MessageCardLink {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) text: String,
    pub(super) url: String,
}

pub(super) fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

pub(super) fn find_message_card_links(line: &str) -> Vec<MessageCardLink> {
    if !line.contains('[') {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let len = chars.len();
    let mut text_end = vec![None::<usize>; len + 2];
    let mut next_rparen = vec![None::<usize>; len + 2];

    for i in (0..len).rev() {
        let ch = chars[i].1;
        next_rparen[i] = if ch == ')' {
            Some(i)
        } else {
            next_rparen[i + 1]
        };
        if ch == ']' {
            text_end[i] = Some(i);
        } else if ch == '\\' {
            text_end[i] = if i + 1 < len && !is_line_terminator(chars[i + 1].1) {
                text_end[i + 2]
            } else {
                None
            };
        } else {
            text_end[i] = text_end[i + 1];
        }
    }

    let mut links = Vec::new();
    let mut backslashes = 0usize;
    let mut i = 0usize;
    while i < len {
        let (byte_idx, ch) = chars[i];
        if ch != '[' {
            backslashes = if ch == '\\' { backslashes + 1 } else { 0 };
            i += 1;
            continue;
        }
        let is_escaped = backslashes % 2 == 1;
        backslashes = 0;

        let Some(close) = text_end[i + 1] else {
            i += 1;
            continue;
        };
        if is_escaped || close <= i + 1 || close + 1 >= len || chars[close + 1].1 != '(' {
            i += 1;
            continue;
        }
        let Some(url_end) = next_rparen[close + 2] else {
            break;
        };
        if url_end == close + 2 {
            i += 1;
            continue;
        }
        let text_start_byte = chars[i + 1].0;
        let text_end_byte = chars[close].0;
        let url_start_byte = chars[close + 2].0;
        let url_end_byte = chars[url_end].0;
        let end_byte = url_end_byte + ')'.len_utf8();
        links.push(MessageCardLink {
            start: byte_idx,
            end: end_byte,
            text: line[text_start_byte..text_end_byte].to_owned(),
            url: line[url_start_byte..url_end_byte].to_owned(),
        });
        i = url_end + 1;
        backslashes = 0;
    }
    links
}

pub(super) fn with_links_as_text(line: &str, links: &[MessageCardLink]) -> String {
    if links.is_empty() {
        return line.to_owned();
    }
    let mut out = String::with_capacity(line.len());
    let mut copied_up_to = 0usize;
    for link in links {
        out.push_str(&line[copied_up_to..link.start]);
        out.push_str(&link.text);
        copied_up_to = link.end;
    }
    out.push_str(&line[copied_up_to..]);
    out
}

pub(super) fn is_only_links(line: &str, links: &[MessageCardLink]) -> bool {
    if links.is_empty() {
        return false;
    }
    let is_sep = |s: &str| {
        s.chars().all(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '|' | '\u{00B7}' | '\u{2022}' | '-' | '\u{2013}' | '\u{2014}' | '/' | ','
                )
        })
    };
    let mut copied_up_to = 0usize;
    for link in links {
        if !is_sep(&line[copied_up_to..link.start]) {
            return false;
        }
        copied_up_to = link.end;
    }
    is_sep(&line[copied_up_to..])
}

pub(super) fn fence_run(line: &str) -> Option<&str> {
    let first = line.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = line.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    Some(&line[..count * first.len_utf8()])
}

pub(super) fn get_message_card_fence_opening(line: &str) -> Option<&str> {
    let run = fence_run(line)?;
    if run.starts_with('`') && line[run.len()..].contains('`') {
        return None;
    }
    Some(run)
}

pub(super) fn to_label_key(label: &str) -> String {
    let trimmed =
        label.trim_end_matches(|c: char| c == ':' || c == FULL_WIDTH_COLON || c.is_whitespace());
    trimmed.trim().to_lowercase()
}

pub(super) fn is_text_label_key(key: &str) -> bool {
    matches!(
        key,
        "description"
            | "note"
            | "beschreibung"
            | "notiz"
            | "descripción"
            | "nota"
            | "descrição"
            | "описание"
            | "заметка"
            | "説明"
            | "メモ"
            | "描述"
            | "备注"
            | "설명"
            | "메모"
    )
}

pub(super) struct MessageCardFact {
    pub(super) name: String,
    pub(super) value: String,
    pub(super) is_full_width_colon: bool,
}

pub(super) fn find_fact(line: &str) -> Option<MessageCardFact> {
    let open = line.find("**")?;
    let after_open = open + 2;
    let ascii_close = line[after_open..]
        .find(":**")
        .map(|i| (after_open + i, false, 3));
    let fw_pattern = "\u{FF1A}**";
    let fw_close = line[after_open..]
        .find(fw_pattern)
        .map(|i| (after_open + i, true, fw_pattern.len()));
    let (close, is_fw, marker_len) = match (ascii_close, fw_close) {
        (Some(a), Some(b)) => {
            if a.0 <= b.0 {
                a
            } else {
                b
            }
        }
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    let name = &line[after_open..close];
    if name.chars().any(is_line_terminator) {
        return None;
    }
    let rest = line[close + marker_len..].trim_start();
    let value_end = rest
        .char_indices()
        .find(|(_, c)| is_line_terminator(*c))
        .map_or(rest.len(), |(idx, _)| idx);
    Some(MessageCardFact {
        name: name.to_owned(),
        value: rest[..value_end].to_owned(),
        is_full_width_colon: is_fw,
    })
}

pub(super) enum MessageCardPart {
    Text(String),
    Fact { name: String, value: String },
}

pub(super) fn sanitize_markdown_text(text: &str) -> String {
    let bold_count = text.matches("**").count();
    let cleaned = if !bold_count.is_multiple_of(2) {
        text.replace("**", "")
    } else {
        text.to_owned()
    };
    let mut out = String::with_capacity(cleaned.len());
    let mut prev_ws = false;
    for ch in cleaned.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
            }
            prev_ws = true;
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

pub(super) fn sanitize_card_title(raw: &str) -> String {
    let stripped = raw.trim_start_matches('#').trim();
    let stripped = stripped
        .strip_prefix("**")
        .unwrap_or(stripped)
        .strip_suffix("**")
        .unwrap_or(stripped)
        .trim();
    let links = find_message_card_links(stripped);
    let mut title = with_links_as_text(stripped, &links);
    if !title.matches("**").count().is_multiple_of(2) {
        title = title.replace("**", "");
    }
    title
}

pub(super) fn to_message_card_sections(parts: &[MessageCardPart]) -> Vec<Value> {
    let mut sections: Vec<Value> = Vec::new();
    let mut texts: Vec<&str> = Vec::new();
    let mut facts: Vec<Value> = Vec::new();

    let flush = |sections: &mut Vec<Value>, texts: &mut Vec<&str>, facts: &mut Vec<Value>| {
        if texts.is_empty() && facts.is_empty() {
            return;
        }
        let mut section = Map::new();
        section.insert("markdown".to_owned(), Value::Bool(true));
        if !texts.is_empty() {
            section.insert("text".to_owned(), Value::String(texts.join("\n\n")));
        }
        if !facts.is_empty() {
            section.insert("facts".to_owned(), Value::Array(std::mem::take(facts)));
        }
        texts.clear();
        sections.push(Value::Object(section));
    };

    for part in parts {
        match part {
            MessageCardPart::Fact { name, value } => {
                facts.push(json!({ "name": name, "value": value }));
            }
            MessageCardPart::Text(text) => {
                if !facts.is_empty() {
                    flush(&mut sections, &mut texts, &mut facts);
                }
                texts.push(text.as_str());
            }
        }
    }
    flush(&mut sections, &mut texts, &mut facts);
    sections
}

pub(super) fn build_message_card_from_fitted_parts(
    explicit_title: Option<&str>,
    fitted_markdown: &str,
) -> Value {
    let with_tables = convert_markdown_tables_to_html(fitted_markdown);
    let mut lines: Vec<&str> = with_tables
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    let title = match explicit_title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => sanitize_card_title(t),
        None => {
            if let Some(&first) = lines.first() {
                if get_message_card_fence_opening(first).is_none() {
                    lines.remove(0);
                    sanitize_card_title(first)
                } else {
                    String::new()
                }
            } else {
                String::new()
            }
        }
    };

    let mut actions: Vec<Value> = Vec::new();
    let mut card_parts: Vec<MessageCardPart> = Vec::new();
    let mut open_fence: Option<String> = None;

    for line in lines {
        let fence = fence_run(line);
        let after_fence = fence.map_or("", |run| &line[run.len()..]);

        if let Some(open_run) = &open_fence {
            if let Some(run) = fence {
                if run.chars().next() == open_run.chars().next()
                    && run.len() >= open_run.len()
                    && after_fence.trim().is_empty()
                {
                    open_fence = None;
                }
            }
            card_parts.push(MessageCardPart::Text(escape_message_card_code(line)));
            continue;
        }

        if let Some(opening) = get_message_card_fence_opening(line) {
            open_fence = Some(opening.to_owned());
            card_parts.push(MessageCardPart::Text(escape_message_card_code(line)));
            continue;
        }

        let links = find_message_card_links(line);
        for link in &links {
            let name = unescape_markdown_backslashes(&link.text);
            actions.push(json!({
                "@type": "OpenUri",
                "name": name,
                "targets": [{ "os": "default", "uri": link.url }]
            }));
        }

        if is_only_links(line, &links) {
            continue;
        }

        let line_without_links = with_links_as_text(line, &links).trim().to_owned();
        if let Some(fact) = find_fact(&line_without_links) {
            let name = fact.name.trim();
            let value = fact.value.trim();
            if is_text_label_key(&to_label_key(name)) || value.is_empty() {
                let colon = if fact.is_full_width_colon {
                    FULL_WIDTH_COLON.to_string()
                } else {
                    ":".to_owned()
                };
                card_parts.push(MessageCardPart::Text(format!("**{name}{colon}** {value}")));
            } else {
                card_parts.push(MessageCardPart::Fact {
                    name: name.to_owned(),
                    value: value.to_owned(),
                });
            }
        } else if !line_without_links.is_empty() {
            card_parts.push(MessageCardPart::Text(sanitize_markdown_text(
                &line_without_links,
            )));
        }
    }

    let summary = unescape_markdown_backslashes(&title);
    let mut payload = Map::new();
    payload.insert("@type".to_owned(), json!("MessageCard"));
    payload.insert(
        "@context".to_owned(),
        json!("https://schema.org/extensions"),
    );
    payload.insert("title".to_owned(), json!(title));
    payload.insert("summary".to_owned(), json!(summary));

    let sections = to_message_card_sections(&card_parts);
    if !sections.is_empty() {
        payload.insert("sections".to_owned(), Value::Array(sections));
    }
    if !actions.is_empty() {
        payload.insert("potentialAction".to_owned(), Value::Array(actions));
    }
    Value::Object(payload)
}

/// Builds a legacy Teams Incoming Webhook `MessageCard` directly from a single
/// Markdown document (first non-fence line becomes `title`, pipe tables become HTML
/// tables, `**Label:** value` lines become section `facts`, and `[text](url)` links
/// become `potentialAction` `OpenUri` buttons), fitted strictly within
/// `MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES` (`24 KiB`, `max(utf16, utf8)`),
/// matching Node's `MicrosoftTeamsUtil.buildMessageCardFromMarkdown`.
pub fn build_incoming_webhook_message_card_from_markdown(markdown: &str) -> Value {
    let text_no_data = ChatInlineImages::to_text(markdown);
    let fitted_text = MicrosoftTeamsMessageSize::fit_markdown_text(
        &text_no_data,
        |candidate| {
            let card = build_message_card_from_fitted_parts(None, candidate);
            MicrosoftTeamsMessageSize::get_incoming_webhook_json_size_in_bytes(&card)
        },
        MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES,
    );
    build_message_card_from_fitted_parts(None, &fitted_text)
}

/// Builds a legacy Teams Incoming Webhook `MessageCard` with `sections`, `facts`,
/// `potentialAction` buttons, and Markdown-table HTML conversion, fitted strictly within
/// `MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES` (`24 KiB`, `max(utf16, utf8)`).
///
/// When `title` is non-empty, it is used as the card title/summary and `markdown`
/// populates `sections` and `potentialAction`. When `title` is empty, the first
/// non-fence line of `markdown` becomes the title, matching Node's
/// `buildMessageCardFromMarkdown`.
pub fn build_incoming_webhook_message_card(title: &str, markdown: &str) -> Value {
    let explicit_title = (!title.trim().is_empty()).then_some(title);
    let text_no_data = ChatInlineImages::to_text(markdown);
    let fitted_text = MicrosoftTeamsMessageSize::fit_markdown_text(
        &text_no_data,
        |candidate| {
            let card = build_message_card_from_fitted_parts(explicit_title, candidate);
            MicrosoftTeamsMessageSize::get_incoming_webhook_json_size_in_bytes(&card)
        },
        MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES,
    );
    build_message_card_from_fitted_parts(explicit_title, &fitted_text)
}

#[cfg(test)]
mod teams_cards_unit_tests {
    use super::*;

    #[test]
    fn cards_cover_escaped_punct_tables_inline_links_and_full_width_colons() {
        assert!(is_markdown_escapable_punct('*'));
        assert!(is_markdown_escapable_punct('\\'));
        assert!(!is_markdown_escapable_punct('a'));

        // Markdown with escaped punctuation, non-table pipe lines, real table, inline links,
        // full-width colon bold facts, and empty-value text labels!
        let md = concat!(
            "**Alert \\*Title\\* \\[1\\]**\n",
            "| Col A | Col B |\n",
            "| not-a-separator | nope |\n",
            "| K | V |\n",
            "| --- | --- |\n",
            "| a | b |\n",
            "See [Runbook](https://example.test/rb) and [Logs](https://example.test/logs) now.\n",
            "**Description：** Empty value check\n",
            "**Summary:**\n",
            "**Severity：** High\n",
            "**Bold** and **Owner**：Alice\n",
        );
        let card = build_incoming_webhook_message_card("", md);
        assert_eq!(card["@type"], "MessageCard");
        assert!(card["sections"].is_array());
        assert!(card["potentialAction"].is_array());
    }
}

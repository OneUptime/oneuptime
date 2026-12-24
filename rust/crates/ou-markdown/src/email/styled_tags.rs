//! The tags of tables, lists and code in an email, with the styles Node's email renderer gives
//! them (`getEmailRenderer`, packages/Common/Server/Types/Markdown.ts). They are inline because
//! many mail clients drop a message's style sheet. For the clients that keep it, the templates'
//! own (ou-notifications, `templates/Partials/Style.hbs`) holds the colours of a dark screen.

use pulldown_cmark::Alignment;

/// As wide as the card it is in: Outlook cannot scroll a table, so its cells break long words.
pub(super) const TABLE: &str = r#"<table cellpadding="0" cellspacing="0" border="0" width="100%" style="border-collapse:collapse;width:100%;table-layout:auto;margin:12px 0;border:1px solid #e2e8f0;">"#;

pub(super) const LIST_ITEM: &str = r#"<li style="margin:0 0 4px;padding:0;">"#;

pub(super) const CODE_SPAN: &str = r#"<code style="background-color:#f1f5f9;color:#0f172a;padding:1px 5px;border-radius:4px;font-family:'SFMono-Regular', Consolas, 'Liberation Mono', Menlo, monospace;font-size:12px;">"#;

const CELL_FONT: &str = "font-family:'Inter', -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, 'Helvetica Neue', sans-serif;font-size:13px;line-height:20px;";

/// The start tag of a table's cell, in the header or below `rows_above` other rows. A line
/// between two rows is the lower one's: under the last row it would hide the table's own.
pub(super) fn table_cell(is_header: bool, align: Alignment, rows_above: usize) -> String {
    let (tag, tone) = match (is_header, rows_above) {
        (true, _) => (
            "th",
            "background-color:#f8fafc;color:#475569;font-weight:600;",
        ),
        (false, 0) => (
            "td",
            "color:#1e293b;font-weight:400;border-top:1px solid #cbd5e1;",
        ),
        (false, _) => (
            "td",
            "color:#1e293b;font-weight:400;border-top:1px solid #f1f5f9;",
        ),
    };
    let align = match align {
        Alignment::Left => "text-align:left;",
        Alignment::Center => "text-align:center;",
        Alignment::Right => "text-align:right;",
        // Where the text starts, which is on the right in an Arabic email, and on the left for a
        // client that does not know `start`.
        Alignment::None => "text-align:left;text-align:start;",
    };
    format!(r#"<{tag} style="padding:8px 10px;{CELL_FONT}{tone}word-break:break-word;{align}">"#)
}

/// The start tag of a list, numbered from `start` or with bullets. Outlook keeps a margin where
/// it ignores padding, so the indent is a margin: on the left, and on the side the text starts
/// for the clients that know one.
pub(super) fn list(start: Option<u64>) -> String {
    let (tag, indent) = if start.is_some() {
        ("ol", "32px")
    } else {
        ("ul", "24px")
    };
    let number = match start {
        Some(number) if number != 1 => format!(r#" start="{number}""#),
        _ => String::new(),
    };
    format!(
        r#"<{tag}{number} style="margin:6px 0 12px 0;margin-left:{indent};margin-inline-start:{indent};margin-inline-end:0;padding:0;">"#
    )
}

/// The end tags of what `html` leaves open. It is what the email's renderer wrote: every `<` in
/// it starts a tag, for texts and attributes are escaped.
pub(super) fn end_tags(html: &str) -> String {
    let mut open: Vec<&str> = Vec::new();
    for tag in html.split('<').skip(1) {
        let name_length = tag
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(tag.len());
        if tag.starts_with('/') {
            open.pop();
        } else if !matches!(&tag[..name_length], "br" | "hr" | "img") {
            open.push(&tag[..name_length]);
        }
    }
    open.iter().rev().map(|name| format!("</{name}>")).collect()
}

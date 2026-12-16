//! Docs Markdown extensions (`:::cards`, `:::steps`, `:::tabs` + `@tab`, `:::details`,
//! `:::note/tip/info/important/warning/caution/danger`), rich Docs HTML renderer (Mermaid
//! diagrams, code block bars with copy buttons, responsive table wrappers, `docs-link` with
//! external markers and `docs_safe_url`, `docs-code-inline`, GitHub alerts with full Markdown),
//! screenshot manifest loading, real Schema-IR/catalog placeholder generation, and glossary
//! parsing (`#14448`).

use super::{
    escape_html, is_supported_docs_language, localize_docs_href, slugify_heading,
    DocsGlossaryEntry, DocsGlossaryLink, DocsLocaleStrings, DocsPlaceholderContext,
    DocsScreenManifest, ScreenAsset, DEFAULT_DOCS_LANGUAGE, SUPPORTED_DOCS_LANGUAGES,
};
use crate::docs::translations::EnglishPage;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// All supported `:::` callout container names (`MarkdownDocsExtensions.ts`).
pub const DOCS_CALLOUT_TYPES: &[&str] = &[
    "note",
    "tip",
    "info",
    "important",
    "warning",
    "caution",
    "danger",
];

/// All supported `:::` container names (`MarkdownDocsExtensions.ts`).
pub const DOCS_CONTAINER_NAMES: &[&str] = &[
    "steps",
    "tabs",
    "cards",
    "details",
    "note",
    "tip",
    "info",
    "important",
    "warning",
    "caution",
    "danger",
];

fn callout_icon_svg_paths(kind: &str) -> &'static str {
    match kind {
        "tip" => {
            r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9.663 17h4.673M12 3v1m6.364 1.636l-.707.707M21 12h-1M4 12H3m3.343-5.657l-.707-.707m2.828 9.9a5 5 0 117.072 0l-.548.547A3.374 3.374 0 0014 18.469V19a2 2 0 11-4 0v-.531c0-.895-.356-1.754-.988-2.386l-.548-.547z"/>"#
        }
        "important" => {
            r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M8 10h.01M12 10h.01M16 10h.01M9 16H5a2 2 0 01-2-2V6a2 2 0 012-2h14a2 2 0 012 2v8a2 2 0 01-2 2h-5l-5 5v-5z"/>"#
        }
        "warning" | "caution" => {
            r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M12 9v2m0 4h.01m-6.938 4h13.856c1.54 0 2.502-1.667 1.732-2.5L13.732 4c-.77-.833-1.964-.833-2.732 0L4.082 16.5c-.77.833.192 2.5 1.732 2.5z"/>"#
        }
        "danger" => {
            r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M12 8v4m0 4h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>"#
        }
        // note, info, fallback
        _ => {
            r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M13 16h-1v-4h-1m1-4h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>"#
        }
    }
}

fn callout_label_info(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "note" => ("calloutNote", "Note"),
        "tip" => ("calloutTip", "Tip"),
        "info" => ("calloutInfo", "Info"),
        "important" => ("calloutImportant", "Important"),
        "warning" => ("calloutWarning", "Warning"),
        "caution" => ("calloutCaution", "Caution"),
        "danger" => ("calloutDanger", "Danger"),
        "details" => ("detailsSummary", "Details"),
        _ => return None,
    })
}

fn localized_label<'a>(kind: &str, locale: Option<&'a DocsLocaleStrings>) -> &'a str {
    let Some((ui_key, fallback)) = callout_label_info(kind) else {
        return "Note";
    };
    locale
        .and_then(|l| l.ui.get(ui_key))
        .filter(|s| !s.is_empty())
        .map_or(fallback, String::as_str)
}

fn code_language_display_name(lang: &str) -> Option<&'static str> {
    Some(match lang {
        "apache" => "Apache",
        "bash" => "Bash",
        "c" => "C",
        "cpp" => "C++",
        "csharp" => "C#",
        "css" => "CSS",
        "diff" => "Diff",
        "dns" => "DNS Zone",
        "docker" | "dockerfile" => "Dockerfile",
        "go" => "Go",
        "graphql" => "GraphQL",
        "groovy" => "Groovy",
        "hcl" => "HCL",
        "html" => "HTML",
        "http" => "HTTP",
        "ini" => "INI",
        "java" => "Java",
        "javascript" | "js" => "JavaScript",
        "json" => "JSON",
        "jsx" => "JSX",
        "kotlin" => "Kotlin",
        "lua" => "Lua",
        "makefile" => "Makefile",
        "markdown" | "md" => "Markdown",
        "nginx" => "Nginx",
        "perl" => "Perl",
        "php" => "PHP",
        "powershell" => "PowerShell",
        "proto" => "Protobuf",
        "py" | "python" => "Python",
        "r" => "R",
        "rb" | "ruby" => "Ruby",
        "rust" => "Rust",
        "scala" => "Scala",
        "sh" | "shell" | "zsh" => "Shell",
        "sql" => "SQL",
        "swift" => "Swift",
        "terraform" => "Terraform",
        "toml" => "TOML",
        "ts" | "typescript" => "TypeScript",
        "tsx" => "TSX",
        "xml" => "XML",
        "yaml" | "yml" => "YAML",
        _ => return None,
    })
}

/// Validates and attribute-escapes a link or image URL (`MarkdownDocsExtensions.ts:docsSafeUrl`).
/// Refuses `javascript:`, `vbscript:`, and `data:` (except `data:image/` when `is_image` is true).
pub fn docs_safe_url(href: &str, is_image: bool) -> Option<String> {
    let without_ignored: String = href
        .chars()
        .filter(|&c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let trimmed = without_ignored.trim_start_matches(|c: char| (c as u32) <= 0x20);
    let lower = trimmed.to_ascii_lowercase();
    let is_script = lower.starts_with("javascript:")
        || lower.starts_with("vbscript:")
        || lower.starts_with("data:");
    if is_script && !(is_image && lower.starts_with("data:image/")) {
        return None;
    }
    Some(
        href.replace('&', "&amp;")
            .replace('"', "%22")
            .replace('<', "%3C")
            .replace('>', "%3E"),
    )
}

/// Normalizes a `@tab` label to its matching `data-docs-tab` key (`MarkdownDocsExtensions.ts:docsTabKey`).
pub fn docs_tab_key(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut in_tag = false;
    for ch in label.to_lowercase().chars() {
        if ch == '<' {
            in_tag = true;
            continue;
        }
        if in_tag {
            if ch == '>' {
                in_tag = false;
            }
            continue;
        }
        out.push(ch);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Renders a Docs callout (`docs-callout docs-callout--<type>`) with Heroicon SVG head and Markdown body.
pub fn render_docs_callout(
    kind: &str,
    custom_title_html: Option<&str>,
    body_html: &str,
    locale: Option<&DocsLocaleStrings>,
) -> String {
    let normalized = if DOCS_CALLOUT_TYPES.contains(&kind) || kind == "details" {
        kind
    } else {
        "note"
    };
    let icon = callout_icon_svg_paths(normalized);
    let label = match custom_title_html.filter(|t| !t.trim().is_empty()) {
        Some(title_html) => format!(r#"<span class="docs-callout__label">{title_html}</span>"#),
        None => format!(
            r#"<span class="docs-callout__label" data-docs-label="{normalized}">{}</span>"#,
            escape_html(localized_label(normalized, locale))
        ),
    };
    format!(
        r#"<div class="docs-callout docs-callout--{normalized}"><div class="docs-callout__head"><svg class="docs-callout__icon" fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">{icon}</svg>{label}</div><div class="docs-callout__body">{body_html}</div></div>"#
    )
}

// ============================================================================
// Fence-Aware Nested Docs Container Parser & Renderer
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct FenceState {
    marker: char,
    length: usize,
}

fn parse_fence_open(line: &str) -> Option<FenceState> {
    let trimmed = strip_up_to_3_spaces(line);
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    // Backtick fence info string cannot contain backticks in CommonMark
    if first == '`' && trimmed[count..].contains('`') {
        return None;
    }
    Some(FenceState {
        marker: first,
        length: count,
    })
}

fn is_fence_close(line: &str, fence: FenceState) -> bool {
    let trimmed = strip_up_to_3_spaces(line);
    let count = trimmed.chars().take_while(|&c| c == fence.marker).count();
    count >= fence.length && trimmed[count..].trim().is_empty()
}

fn strip_up_to_3_spaces(line: &str) -> &str {
    let mut s = line;
    for _ in 0..3 {
        if let Some(rest) = s.strip_prefix(' ') {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Parses an opening line `:::name [argument]`. Returns `(name, argument)`.
fn parse_container_open(line: &str) -> Option<(&str, &str)> {
    let trimmed = strip_up_to_3_spaces(line);
    let colons = trimmed.bytes().take_while(|&b| b == b':').count();
    if colons < 3 {
        return None;
    }
    let after_colons = trimmed[colons..].trim_start_matches([' ', '\t']);
    let name_len = after_colons
        .bytes()
        .take_while(|b| b.is_ascii_lowercase())
        .count();
    if name_len == 0 {
        return None;
    }
    let name = &after_colons[..name_len];
    if !DOCS_CONTAINER_NAMES.contains(&name) {
        return None;
    }
    let after_name = &after_colons[name_len..];
    if !after_name.is_empty() && !after_name.starts_with([' ', '\t']) {
        return None;
    }
    Some((name, after_name.trim()))
}

fn is_container_close(line: &str) -> bool {
    let trimmed = strip_up_to_3_spaces(line);
    let colons = trimmed.bytes().take_while(|&b| b == b':').count();
    colons >= 3 && trimmed[colons..].trim().is_empty()
}

fn parse_tab_line(line: &str) -> Option<&str> {
    let trimmed = strip_up_to_3_spaces(line);
    let rest = trimmed.strip_prefix("@tab")?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let label = rest.trim();
    (!label.is_empty()).then_some(label)
}

/// Finds the matching closing `:::` line index for a container opening at `start_idx`,
/// respecting fenced code blocks and nested containers.
fn find_container_close(lines: &[&str], start_idx: usize) -> Option<usize> {
    let mut fence: Option<FenceState> = None;
    let mut depth = 1usize;
    for (idx, line) in lines.iter().enumerate().skip(start_idx + 1) {
        if let Some(f) = fence {
            if is_fence_close(line, f) {
                fence = None;
            }
            continue;
        }
        if let Some(f) = parse_fence_open(line) {
            fence = Some(f);
            continue;
        }
        if is_container_close(line) {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        } else if parse_container_open(line).is_some() {
            depth += 1;
        }
    }
    None
}

struct RenderCtx<'a> {
    lang: &'a str,
    content_lang: &'a str,
    screens: &'a DocsScreenManifest,
    locale: Option<&'a DocsLocaleStrings>,
    tab_set_counter: usize,
}

impl RenderCtx<'_> {
    fn next_tab_set_id(&mut self) -> String {
        self.tab_set_counter += 1;
        format!("docs-tabs-{}", self.tab_set_counter)
    }

    fn render_blocks(&mut self, markdown: &str) -> String {
        let normalized = markdown.replace("\r\n", "\n");
        let lines: Vec<&str> = normalized.split('\n').collect();
        let mut out = String::with_capacity(markdown.len() * 2);
        let mut plain_buf: Vec<&str> = Vec::new();
        let mut fence: Option<FenceState> = None;
        let mut i = 0usize;

        while i < lines.len() {
            let line = lines[i];
            if let Some(f) = fence {
                plain_buf.push(line);
                if is_fence_close(line, f) {
                    fence = None;
                }
                i += 1;
                continue;
            }
            if let Some(f) = parse_fence_open(line) {
                fence = Some(f);
                plain_buf.push(line);
                i += 1;
                continue;
            }
            if let Some((name, arg)) = parse_container_open(line) {
                if let Some(close_idx) = find_container_close(&lines, i) {
                    if !plain_buf.is_empty() {
                        let chunk = plain_buf.join("\n");
                        out.push_str(&self.render_markdown_chunk(&chunk));
                        plain_buf.clear();
                    }
                    let body = lines[i + 1..close_idx].join("\n");
                    out.push_str(&self.render_container(name, arg, &body));
                    out.push('\n');
                    i = close_idx + 1;
                    continue;
                }
            }
            plain_buf.push(line);
            i += 1;
        }

        if !plain_buf.is_empty() {
            let chunk = plain_buf.join("\n");
            out.push_str(&self.render_markdown_chunk(&chunk));
        }
        out
    }

    fn render_container(&mut self, name: &str, arg: &str, body: &str) -> String {
        let arg_html = if arg.is_empty() {
            String::new()
        } else {
            self.render_inline_markdown(arg)
        };
        match name {
            "steps" => self.render_steps_container(body),
            "tabs" => self.render_tabs_container(body),
            "cards" => self.render_cards_container(body),
            "details" => {
                let title_html = if arg_html.is_empty() {
                    format!(
                        r#"<span data-docs-label="details">{}</span>"#,
                        escape_html(localized_label("details", self.locale))
                    )
                } else {
                    arg_html
                };
                let body_html = self.render_blocks(body);
                format!(
                    r#"<details class="docs-details"><summary class="docs-details__summary"><span class="docs-details__title">{title_html}</span></summary><div class="docs-details__body">{body_html}</div></details>"#
                )
            }
            _ => {
                let body_html = self.render_blocks(body);
                render_docs_callout(
                    name,
                    (!arg_html.is_empty()).then_some(arg_html.as_str()),
                    &body_html,
                    self.locale,
                )
            }
        }
    }

    fn render_steps_container(&mut self, body: &str) -> String {
        let lines: Vec<&str> = body.split('\n').collect();
        // Scan top-level ATX headings (ignoring code fences and nested containers).
        let mut fence: Option<FenceState> = None;
        let mut depth = 0usize;
        let mut headings: Vec<(usize, u8)> = Vec::new();

        for (idx, line) in lines.iter().enumerate() {
            if let Some(f) = fence {
                if is_fence_close(line, f) {
                    fence = None;
                }
                continue;
            }
            if let Some(f) = parse_fence_open(line) {
                fence = Some(f);
                continue;
            }
            if is_container_close(line) {
                depth = depth.saturating_sub(1);
                continue;
            }
            if parse_container_open(line).is_some() {
                depth += 1;
                continue;
            }
            if depth == 0 {
                if let Some(level) = atx_heading_level(line) {
                    headings.push((idx, level));
                }
            }
        }

        let Some(step_depth) = headings.iter().map(|&(_, lvl)| lvl).min() else {
            let inner = self.render_blocks(body);
            return format!(r#"<div class="docs-steps docs-steps--list">{inner}</div>"#);
        };

        let step_starts: Vec<usize> = headings
            .into_iter()
            .filter_map(|(idx, lvl)| (lvl == step_depth).then_some(idx))
            .collect();

        let intro_md = lines[..step_starts[0]].join("\n");
        let intro_html = if intro_md.trim().is_empty() {
            String::new()
        } else {
            self.render_blocks(&intro_md)
        };

        let mut items_html = String::new();
        for (pos, &start) in step_starts.iter().enumerate() {
            let end = step_starts.get(pos + 1).copied().unwrap_or(lines.len());
            let heading_html = self.render_markdown_chunk(lines[start]);
            let step_body_md = if start + 1 < end {
                lines[start + 1..end].join("\n")
            } else {
                String::new()
            };
            let step_body_html = if step_body_md.trim().is_empty() {
                String::new()
            } else {
                self.render_blocks(&step_body_md)
            };
            items_html.push_str(&format!(
                r#"<li class="docs-step">{heading_html}<div class="docs-step__body">{step_body_html}</div></li>"#
            ));
        }

        format!(r#"{intro_html}<ol class="docs-steps" role="list">{items_html}</ol>"#)
    }

    fn render_tabs_container(&mut self, body: &str) -> String {
        let lines: Vec<&str> = body.split('\n').collect();
        let mut fence: Option<FenceState> = None;
        let mut depth = 0usize;
        let mut tab_starts: Vec<(usize, String)> = Vec::new();

        for (idx, line) in lines.iter().enumerate() {
            if let Some(f) = fence {
                if is_fence_close(line, f) {
                    fence = None;
                }
                continue;
            }
            if let Some(f) = parse_fence_open(line) {
                fence = Some(f);
                continue;
            }
            if is_container_close(line) {
                depth = depth.saturating_sub(1);
                continue;
            }
            if parse_container_open(line).is_some() {
                depth += 1;
                continue;
            }
            if depth == 0 {
                if let Some(label) = parse_tab_line(line) {
                    tab_starts.push((idx, label.to_string()));
                }
            }
        }

        if tab_starts.is_empty() {
            return self.render_blocks(body);
        }

        let set_id = self.next_tab_set_id();
        let intro_md = lines[..tab_starts[0].0].join("\n");
        let intro_html = if intro_md.trim().is_empty() {
            String::new()
        } else {
            self.render_blocks(&intro_md)
        };

        let mut buttons = String::new();
        let mut panels = String::new();
        for (index, (start_idx, label)) in tab_starts.iter().enumerate() {
            let end_idx = tab_starts
                .get(index + 1)
                .map_or(lines.len(), |(next_idx, _)| *next_idx);
            let tab_body_md = if start_idx + 1 < end_idx {
                lines[start_idx + 1..end_idx].join("\n")
            } else {
                String::new()
            };
            let panel_html = self.render_blocks(&tab_body_md);
            let escaped_label = escape_html(label);
            let escaped_key = escape_html(&docs_tab_key(label));
            let selected = if index == 0 { "true" } else { "false" };
            let tabindex = if index == 0 { "0" } else { "-1" };
            let active_cls = if index == 0 { " is-active" } else { "" };
            buttons.push_str(&format!(
                r#"<button type="button" role="tab" class="docs-tabs__tab" id="{set_id}-tab-{index}" aria-controls="{set_id}-panel-{index}" aria-selected="{selected}" tabindex="{tabindex}" data-docs-tab="{escaped_key}">{escaped_label}</button>"#
            ));
            panels.push_str(&format!(
                r#"<div class="docs-tabs__panel{active_cls}" role="tabpanel" id="{set_id}-panel-{index}" aria-labelledby="{set_id}-tab-{index}" tabindex="0" data-docs-tab="{escaped_key}"><p class="docs-tabs__panel-label">{escaped_label}</p>{panel_html}</div>"#
            ));
        }

        format!(
            r#"{intro_html}<div class="docs-tabs" data-docs-tabs id="{set_id}"><div class="docs-tabs__list" role="tablist">{buttons}</div>{panels}</div>"#
        )
    }

    fn render_cards_container(&mut self, body: &str) -> String {
        let mut cards_html = String::new();
        let mut extra_lines: Vec<&str> = Vec::new();
        let mut current_item_lines: Vec<String> = Vec::new();

        let flush_extra = |this: &mut Self, extra: &mut Vec<&str>, out: &mut String| {
            let text = extra.join("\n");
            extra.clear();
            if !text.trim().is_empty() {
                let html = this.render_blocks(&text);
                out.push_str(&format!(r#"<div class="docs-cards__extra">{html}</div>"#));
            }
        };

        let flush_item = |this: &mut Self, item_lines: &mut Vec<String>, out: &mut String| {
            if item_lines.is_empty() {
                return;
            }
            let item_md = item_lines.join("\n");
            item_lines.clear();
            out.push_str(&this.render_single_card(&item_md));
        };

        for line in body.split('\n') {
            if let Some(item_text) = strip_list_item_marker(line) {
                flush_extra(self, &mut extra_lines, &mut cards_html);
                flush_item(self, &mut current_item_lines, &mut cards_html);
                current_item_lines.push(item_text.to_string());
            } else if !current_item_lines.is_empty()
                && (line.starts_with("  ") || line.starts_with('\t') || line.trim().is_empty())
            {
                if line.trim().is_empty() {
                    current_item_lines.push(String::new());
                } else {
                    current_item_lines.push(line.trim_start().to_string());
                }
            } else {
                flush_item(self, &mut current_item_lines, &mut cards_html);
                extra_lines.push(line);
            }
        }
        flush_item(self, &mut current_item_lines, &mut cards_html);
        flush_extra(self, &mut extra_lines, &mut cards_html);

        format!(r#"<div class="docs-cards">{cards_html}</div>"#)
    }

    fn render_single_card(&mut self, item_md: &str) -> String {
        let trimmed = item_md.trim();
        let Some((before_md, link_text_md, raw_href, after_md)) =
            extract_first_markdown_link(trimmed)
        else {
            let body_html = self.render_inline_markdown(trimmed);
            return format!(
                r#"<div class="docs-card docs-card--static"><span class="docs-card__icon" aria-hidden="true"></span><span class="docs-card__body">{body_html}</span></div>"#
            );
        };
        let localized = localize_docs_href(&raw_href, self.lang);
        let Some(safe_href) = docs_safe_url(&localized, false) else {
            let body_html = self.render_inline_markdown(trimmed);
            return format!(
                r#"<div class="docs-card docs-card--static"><span class="docs-card__icon" aria-hidden="true"></span><span class="docs-card__body">{body_html}</span></div>"#
            );
        };
        let title_html = self.render_inline_markdown(&link_text_md);
        let cleaned_after = strip_card_separator(&after_md);
        let mut desc_html = String::new();
        if !before_md.trim().is_empty() {
            desc_html.push_str(&self.render_inline_markdown(before_md.trim()));
        }
        if !cleaned_after.trim().is_empty() {
            if !desc_html.is_empty() {
                desc_html.push(' ');
            }
            desc_html.push_str(&self.render_inline_markdown(cleaned_after.trim()));
        }
        let is_external = raw_href.to_ascii_lowercase().starts_with("http://")
            || raw_href.to_ascii_lowercase().starts_with("https://");
        let external_attrs = if is_external {
            r#" target="_blank" rel="noopener noreferrer""#
        } else {
            ""
        };
        let body_span = if desc_html.trim().is_empty() {
            String::new()
        } else {
            format!(r#"<span class="docs-card__body">{desc_html}</span>"#)
        };
        format!(
            r#"<a class="docs-card" href="{safe_href}"{external_attrs}><span class="docs-card__icon" aria-hidden="true"></span><span class="docs-card__title">{title_html}</span>{body_span}</a>"#
        )
    }

    fn render_inline_markdown(&self, inline_md: &str) -> String {
        let html = self.render_markdown_chunk(inline_md);
        let trimmed = html.trim();
        trimmed
            .strip_prefix("<p>")
            .and_then(|s| s.strip_suffix("</p>"))
            .unwrap_or(trimmed)
            .to_string()
    }

    fn render_markdown_chunk(&self, chunk: &str) -> String {
        if chunk.trim().is_empty() {
            return String::new();
        }
        let mut options = Options::empty();
        options.insert(Options::ENABLE_TABLES);
        options.insert(Options::ENABLE_STRIKETHROUGH);
        options.insert(Options::ENABLE_TASKLISTS);

        let events: Vec<Event<'_>> = Parser::new_ext(chunk, options).collect();
        let mut html_out = String::with_capacity(chunk.len() * 2);
        let mut idx = 0usize;
        self.render_events(&events, &mut idx, &mut html_out);
        html_out
    }

    fn render_events(&self, events: &[Event<'_>], idx: &mut usize, out: &mut String) {
        let mut table_alignments: Vec<Alignment> = Vec::new();
        let mut in_table_head = false;
        let mut has_table_body = false;
        let mut table_col_idx = 0usize;

        while *idx < events.len() {
            let event = &events[*idx];
            *idx += 1;
            match event {
                Event::Start(Tag::Heading { level, .. }) => {
                    let num = heading_level_num(*level);
                    let mut heading_text = String::new();
                    let mut heading_inner = String::new();
                    self.collect_heading_events(events, idx, &mut heading_text, &mut heading_inner);
                    let anchor = slugify_heading(&heading_text);
                    let anchor_link = if (2..=4).contains(&num) {
                        format!(
                            r##"<a class="docs-anchor" href="#{anchor}" aria-hidden="true" tabindex="-1">#</a>"##
                        )
                    } else {
                        String::new()
                    };
                    out.push_str(&format!(
                        r#"<h{num} id="{anchor}" class="docs-heading docs-h{num}"><span class="docs-heading__text">{heading_inner}</span>{anchor_link}</h{num}>"#
                    ));
                    out.push('\n');
                }
                Event::Start(Tag::BlockQuote(_)) => {
                    let mut inner = String::new();
                    self.render_until_end_tag(events, idx, TagEnd::BlockQuote(None), &mut inner);
                    out.push_str(&self.format_blockquote_or_callout(&inner));
                    out.push('\n');
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    let info = match kind {
                        CodeBlockKind::Fenced(info) => info.as_ref(),
                        CodeBlockKind::Indented => "",
                    };
                    let mut code_text = String::new();
                    while *idx < events.len() {
                        match &events[*idx] {
                            Event::End(TagEnd::CodeBlock) => {
                                *idx += 1;
                                break;
                            }
                            Event::Text(t) => {
                                code_text.push_str(t);
                                *idx += 1;
                            }
                            _ => {
                                *idx += 1;
                            }
                        }
                    }
                    out.push_str(&render_docs_code_block(&code_text, info));
                    out.push('\n');
                }
                Event::Start(Tag::Table(alignments)) => {
                    table_alignments = alignments.clone();
                    has_table_body = false;
                    out.push_str(
                        r#"<div class="docs-table-wrapper" tabindex="0"><table class="docs-table">"#,
                    );
                }
                Event::End(TagEnd::Table) => {
                    if has_table_body {
                        out.push_str("</tbody>");
                        has_table_body = false;
                    }
                    out.push_str("</table></div>\n");
                    table_alignments.clear();
                }
                Event::Start(Tag::TableHead) => {
                    in_table_head = true;
                    table_col_idx = 0;
                    out.push_str("<thead><tr>");
                }
                Event::End(TagEnd::TableHead) => {
                    in_table_head = false;
                    has_table_body = true;
                    out.push_str("</tr></thead><tbody>");
                }
                Event::Start(Tag::TableRow) => {
                    table_col_idx = 0;
                    out.push_str("<tr>");
                }
                Event::End(TagEnd::TableRow) => {
                    out.push_str("</tr>");
                }
                Event::Start(Tag::TableCell) => {
                    let tag = if in_table_head { "th" } else { "td" };
                    let align_attr = match table_alignments.get(table_col_idx) {
                        Some(Alignment::Left) => r#" style="text-align:left""#,
                        Some(Alignment::Center) => r#" style="text-align:center""#,
                        Some(Alignment::Right) => r#" style="text-align:right""#,
                        _ => "",
                    };
                    table_col_idx += 1;
                    out.push_str(&format!("<{tag}{align_attr}>"));
                }
                Event::End(TagEnd::TableCell) => {
                    let tag = if in_table_head { "th" } else { "td" };
                    out.push_str(&format!("</{tag}>"));
                }
                Event::Start(Tag::Link {
                    dest_url, title, ..
                }) => {
                    let mut inner = String::new();
                    self.render_until_end_tag(events, idx, TagEnd::Link, &mut inner);
                    out.push_str(&self.format_link(dest_url, title, &inner));
                }
                Event::Start(Tag::Image {
                    dest_url, title, ..
                }) => {
                    let mut alt = String::new();
                    self.collect_image_alt(events, idx, &mut alt);
                    out.push_str(&self.format_image(dest_url, title, &alt));
                }
                Event::Code(code) => {
                    out.push_str(r#"<code class="docs-code-inline">"#);
                    out.push_str(&add_code_break_opportunities(&escape_html(code)));
                    out.push_str("</code>");
                }
                Event::Rule => {
                    out.push_str(r#"<hr class="docs-hr" />"#);
                    out.push('\n');
                }
                Event::End(TagEnd::BlockQuote(_)) => {
                    // Handled by caller when recursing inside blockquote
                    return;
                }
                Event::End(TagEnd::Link) => {
                    return;
                }
                other => {
                    pulldown_cmark::html::push_html(out, std::iter::once(other.clone()));
                }
            }
        }
    }

    fn render_until_end_tag(
        &self,
        events: &[Event<'_>],
        idx: &mut usize,
        end_kind: TagEnd,
        out: &mut String,
    ) {
        let mut depth = 1usize;
        let start = *idx;
        while *idx < events.len() {
            match (&events[*idx], end_kind) {
                (Event::Start(Tag::BlockQuote(_)), TagEnd::BlockQuote(_)) => depth += 1,
                (Event::End(TagEnd::BlockQuote(_)), TagEnd::BlockQuote(_)) => {
                    depth -= 1;
                    if depth == 0 {
                        let slice = &events[start..*idx];
                        *idx += 1;
                        let mut sub_idx = 0usize;
                        self.render_events(slice, &mut sub_idx, out);
                        return;
                    }
                }
                (Event::Start(Tag::Link { .. }), TagEnd::Link) => depth += 1,
                (Event::End(TagEnd::Link), TagEnd::Link) => {
                    depth -= 1;
                    if depth == 0 {
                        let slice = &events[start..*idx];
                        *idx += 1;
                        let mut sub_idx = 0usize;
                        self.render_events(slice, &mut sub_idx, out);
                        return;
                    }
                }
                _ => {}
            }
            *idx += 1;
        }
        let slice = &events[start..*idx];
        let mut sub_idx = 0usize;
        self.render_events(slice, &mut sub_idx, out);
    }

    fn collect_heading_events(
        &self,
        events: &[Event<'_>],
        idx: &mut usize,
        heading_text: &mut String,
        heading_inner: &mut String,
    ) {
        while *idx < events.len() {
            let ev = &events[*idx];
            *idx += 1;
            match ev {
                Event::End(TagEnd::Heading(_)) => break,
                Event::Text(t) => {
                    heading_text.push_str(t);
                    heading_inner.push_str(&escape_html(t));
                }
                Event::Code(c) => {
                    heading_text.push_str(c);
                    heading_inner.push_str(r#"<code class="docs-code-inline">"#);
                    heading_inner.push_str(&escape_html(c));
                    heading_inner.push_str("</code>");
                }
                Event::SoftBreak | Event::HardBreak => {
                    heading_text.push(' ');
                    heading_inner.push(' ');
                }
                Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => {}
                Event::Start(Tag::Link {
                    dest_url, title, ..
                }) => {
                    let mut inner = String::new();
                    self.render_until_end_tag(events, idx, TagEnd::Link, &mut inner);
                    heading_text.push_str(&strip_html_tags(&inner));
                    heading_inner.push_str(&self.format_link(dest_url, title, &inner));
                }
                other => {
                    pulldown_cmark::html::push_html(heading_inner, std::iter::once(other.clone()));
                }
            }
        }
    }

    fn collect_image_alt(&self, events: &[Event<'_>], idx: &mut usize, alt: &mut String) {
        while *idx < events.len() {
            let ev = &events[*idx];
            *idx += 1;
            match ev {
                Event::End(TagEnd::Image) => break,
                Event::Text(t) | Event::Code(t) => alt.push_str(t),
                Event::SoftBreak | Event::HardBreak => alt.push(' '),
                _ => {}
            }
        }
    }

    fn format_link(&self, dest_url: &str, title: &str, inner_html: &str) -> String {
        let localized = localize_docs_href(dest_url, self.lang);
        let Some(safe_href) = docs_safe_url(&localized, false) else {
            return inner_html.to_string();
        };
        let lower = dest_url.to_ascii_lowercase();
        let is_external = (lower.starts_with("http://") || lower.starts_with("https://"))
            && !lower.contains("oneuptime.com");
        let title_attr = if title.is_empty() {
            String::new()
        } else {
            format!(r#" title="{}""#, escape_html(title))
        };
        let external_attrs = if is_external {
            r#" target="_blank" rel="noopener noreferrer""#
        } else {
            ""
        };
        let marker = if is_external {
            r#"<svg class="docs-link__external" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M10 6H6a2 2 0 00-2 2v10a2 2 0 002 2h10a2 2 0 002-2v-4M14 4h6m0 0v6m0-6L10 14"/></svg>"#
        } else {
            ""
        };
        format!(
            r#"<a class="docs-link" href="{safe_href}"{title_attr}{external_attrs}>{inner_html}{marker}</a>"#
        )
    }

    fn format_image(&self, dest_url: &str, title: &str, alt: &str) -> String {
        let title_attr = if title.is_empty() {
            String::new()
        } else {
            format!(r#" title="{}""#, escape_html(title))
        };
        if let Some(shot) = dest_url.strip_prefix("screen:") {
            if let Some(asset) = self.screens.resolve(shot, self.content_lang) {
                return format!(
                    r#"<img src="{}" alt="{}"{title_attr} width="{}" height="{}" class="docs-image docs-screen" loading="lazy" decoding="async" />"#,
                    escape_html(&asset.src),
                    escape_html(alt),
                    asset.width,
                    asset.height
                );
            }
            return escape_html(alt);
        }
        let lower = dest_url.to_ascii_lowercase();
        if lower.ends_with(".mp4") || lower.ends_with(".webm") {
            let Some(safe_src) = docs_safe_url(dest_url, false) else {
                return escape_html(alt);
            };
            let label = if alt.is_empty() {
                "Video".to_string()
            } else {
                escape_html(alt)
            };
            return format!(
                r#"<video src="{safe_src}" controls playsinline preload="metadata"{title_attr} class="docs-video" aria-label="{label}"></video>"#
            );
        }
        let Some(safe_src) = docs_safe_url(dest_url, true) else {
            return escape_html(alt);
        };
        format!(
            r#"<img src="{safe_src}" alt="{}"{title_attr} class="docs-image" loading="lazy" decoding="async" />"#,
            escape_html(alt)
        )
    }

    fn format_blockquote_or_callout(&self, inner_html: &str) -> String {
        let trimmed = inner_html.trim_start();
        // 1. GitHub alerts: `> [!NOTE]` / `> [!TIP]` / ...
        if let Some(after_p) = trimmed.strip_prefix("<p>[!") {
            if let Some(bracket_end) = after_p.find(']') {
                let raw_kind = after_p[..bracket_end].trim().to_ascii_lowercase();
                if callout_label_info(&raw_kind).is_some() {
                    let mut rest = &after_p[bracket_end + 1..];
                    rest = rest.trim_start_matches([' ', '\t']);
                    if let Some(after_br) = rest
                        .strip_prefix("<br />")
                        .or_else(|| rest.strip_prefix("<br/>"))
                        .or_else(|| rest.strip_prefix("<br>"))
                        .or_else(|| rest.strip_prefix('\n'))
                    {
                        rest = after_br;
                    }
                    let rest = rest.trim_start();
                    let body = if let Some(after_close_p) = rest.strip_prefix("</p>") {
                        after_close_p.trim_start().to_string()
                    } else if rest.is_empty() {
                        String::new()
                    } else {
                        format!("<p>{rest}")
                    };
                    return render_docs_callout(&raw_kind, None, &body, self.locale);
                }
            }
        }

        // 2. Legacy `> **Note:** ...` callouts
        if let Some(after_strong) = trimmed.strip_prefix("<p><strong>") {
            if let Some(end_strong) = after_strong.find("</strong>") {
                let raw_label = after_strong[..end_strong]
                    .trim_end_matches(':')
                    .trim()
                    .to_ascii_lowercase();
                if DOCS_CALLOUT_TYPES.contains(&raw_label.as_str()) {
                    let rest = after_strong[end_strong + "</strong>".len()..].trim_start();
                    let body = format!("<p>{rest}");
                    return render_docs_callout(&raw_label, None, &body, self.locale);
                }
            }
        }

        format!(r#"<blockquote class="docs-quote">{inner_html}</blockquote>"#)
    }
}

fn heading_level_num(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn atx_heading_level(line: &str) -> Option<u8> {
    let trimmed = strip_up_to_3_spaces(line);
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes)
        && trimmed[hashes..].starts_with([' ', '\t'])
        && !trimmed[hashes..].trim().is_empty()
    {
        Some(hashes as u8)
    } else {
        None
    }
}

fn strip_list_item_marker(line: &str) -> Option<&str> {
    let trimmed = strip_up_to_3_spaces(line);
    for prefix in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    None
}

/// Extracts the first Markdown link `[text](href)` (optionally wrapped in `**...**` or `*...*`)
/// from a card's leading line, returning `(before, link_text, href, after)`.
fn extract_first_markdown_link(input: &str) -> Option<(String, String, String, String)> {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' && (i == 0 || bytes[i - 1] != b'!') {
            // Find matching closing `]`
            let mut bracket_depth = 1usize;
            let mut j = i + 1;
            while j < bytes.len() && bracket_depth > 0 {
                match bytes[j] {
                    b'\\' if j + 1 < bytes.len() => j += 2,
                    b'[' => {
                        bracket_depth += 1;
                        j += 1;
                    }
                    b']' => {
                        bracket_depth -= 1;
                        if bracket_depth == 0 {
                            break;
                        }
                        j += 1;
                    }
                    _ => j += 1,
                }
            }
            if bracket_depth == 0 && j + 1 < bytes.len() && bytes[j + 1] == b'(' {
                let mut paren_depth = 1usize;
                let mut k = j + 2;
                while k < bytes.len() && paren_depth > 0 {
                    match bytes[k] {
                        b'(' => {
                            paren_depth += 1;
                            k += 1;
                        }
                        b')' => {
                            paren_depth -= 1;
                            if paren_depth == 0 {
                                break;
                            }
                            k += 1;
                        }
                        _ => k += 1,
                    }
                }
                if paren_depth == 0 {
                    let mut start = i;
                    let mut end = k + 1;
                    // Consume wrapping **...** or *...* around the link so bold cards unwrap cleanly.
                    if start >= 2
                        && &input[start - 2..start] == "**"
                        && input[end..].starts_with("**")
                    {
                        start -= 2;
                        end += 2;
                    } else if start >= 1
                        && &input[start - 1..start] == "*"
                        && input[end..].starts_with('*')
                    {
                        start -= 1;
                        end += 1;
                    }
                    let link_text = input[i + 1..j].to_string();
                    let raw_dest = input[j + 2..k].trim();
                    let href = raw_dest
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .trim_matches(['<', '>'])
                        .to_string();
                    return Some((
                        input[..start].to_string(),
                        link_text,
                        href,
                        input[end..].to_string(),
                    ));
                }
            }
        }
        i += 1;
    }
    None
}

fn strip_card_separator(text: &str) -> &str {
    let trimmed = text.trim_start();
    for sep in ["—", "–", ":", "|", "-"] {
        if let Some(rest) = trimmed.strip_prefix(sep) {
            return rest.trim_start();
        }
    }
    trimmed
}

fn render_docs_code_block(code: &str, info: &str) -> String {
    let trimmed_info = info.trim();
    let lang = trimmed_info
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let title = extract_code_title(trimmed_info);

    if lang == "mermaid" {
        let caption = if title.is_empty() {
            String::new()
        } else {
            format!(
                r#"<p class="docs-diagram__caption">{}</p>"#,
                escape_html(&title)
            )
        };
        return format!(
            r#"<div class="docs-diagram"><div class="mermaid">{}</div>{caption}</div>"#,
            escape_html(code)
        );
    }

    let escaped = escape_html(code);
    let label = code_language_display_name(&lang).unwrap_or("");
    let code_class = if lang.is_empty() {
        "nohighlight".to_string()
    } else {
        format!("language-{lang}")
    };
    let lang_attr = if lang.is_empty() {
        String::new()
    } else {
        format!(r#" data-language="{}""#, escape_html(&lang))
    };
    let title_html = if title.is_empty() {
        String::new()
    } else {
        format!(
            r#"<span class="docs-code__title">{}</span>"#,
            escape_html(&title)
        )
    };
    format!(
        r#"<div class="docs-code"{lang_attr}><div class="docs-code__bar">{title_html}<span class="docs-code__lang">{label}</span><button type="button" class="docs-code__copy" data-copy-code hidden><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 01-2-2V4a2 2 0 012-2h9a2 2 0 012 2v1"/></svg><span class="docs-code__copy-text"></span></button></div><pre><code class="{}">{escaped}</code></pre></div>"#,
        escape_html(&code_class)
    )
}

fn extract_code_title(info: &str) -> String {
    for quote in ['"', '\''] {
        let needle = format!("title={quote}");
        if let Some(pos) = info.find(&needle) {
            let after = &info[pos + needle.len()..];
            if let Some(end) = after.find(quote) {
                return after[..end].trim().to_string();
            }
        }
    }
    String::new()
}

/// Inserts `<wbr>` break opportunities after `.`, `_`, `/` in long inline-code tokens
/// (matching `MarkdownCodeBreaks.ts` so long identifiers wrap cleanly on phones).
fn add_code_break_opportunities(escaped_code: &str) -> String {
    if escaped_code.len() < 20 {
        return escaped_code.to_string();
    }
    let mut out = String::with_capacity(escaped_code.len() + 32);
    let mut in_entity = false;
    for ch in escaped_code.chars() {
        out.push(ch);
        if ch == '&' {
            in_entity = true;
        } else if in_entity && ch == ';' {
            in_entity = false;
        } else if !in_entity && matches!(ch, '.' | '_' | '/') {
            out.push_str("<wbr>");
        }
    }
    out
}

fn strip_html_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Renders docs markdown with full block components, Mermaid diagrams, code bars, table wrappers,
/// safe localized links, GitHub alerts, and screenshots.
pub fn render_docs_markdown_extensions(
    body_markdown: &str,
    lang: &str,
    content_lang: &str,
    screens: &DocsScreenManifest,
    locale: Option<&DocsLocaleStrings>,
) -> String {
    let mut ctx = RenderCtx {
        lang,
        content_lang,
        screens,
        locale,
        tab_set_counter: 0,
    };
    ctx.render_blocks(body_markdown)
}

// ============================================================================
// Screenshot Manifest Loader (`Docs/Static/images/screens/manifest.json`)
// ============================================================================

#[derive(Debug, Deserialize)]
struct RawScreenSize {
    width: u32,
    height: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawScreenManifest {
    #[serde(default)]
    shots: HashMap<String, HashMap<String, RawScreenSize>>,
}

/// Loads `static_root/images/screens/manifest.json` into a [`DocsScreenManifest`] whose URLs
/// point to `/docs/static/images/screens/<lang>/<shot>.webp` (`DocsScreenFiles.ts`).
pub fn load_screen_manifest_from_static_root(static_root: &Path) -> DocsScreenManifest {
    let manifest_path = static_root
        .join("images")
        .join("screens")
        .join("manifest.json");
    let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
        return DocsScreenManifest::default();
    };
    let Ok(parsed) = serde_json::from_str::<RawScreenManifest>(&raw) else {
        return DocsScreenManifest::default();
    };
    let mut shots: HashMap<String, HashMap<String, ScreenAsset>> =
        HashMap::with_capacity(parsed.shots.len());
    for (shot_name, langs) in parsed.shots {
        let mut by_lang = HashMap::with_capacity(langs.len());
        for (lang, size) in langs {
            let src = format!("/docs/static/images/screens/{lang}/{shot_name}.webp");
            by_lang.insert(
                lang,
                ScreenAsset {
                    src,
                    width: size.width,
                    height: size.height,
                },
            );
        }
        shots.insert(shot_name, by_lang);
    }
    DocsScreenManifest { shots }
}

// ============================================================================
// Real Runtime Placeholders (APP_VERSION, IP_WHITELIST, CLI, Azure, Permissions)
// ============================================================================

/// Azure resource types whose key metrics are not exported by diagnostic settings
/// (`Common/Types/Cloud/CloudKeyMetrics.ts` + `Docs/Utils/CloudStreamKeptMetrics.ts`).
const AZURE_STREAM_KEPT_METRICS_ENTRIES: &[(&str, &[&str])] = &[
    (
        "Microsoft.Compute/virtualMachines",
        &["Network In Total", "Network Out Total"],
    ),
    (
        "Microsoft.Compute/virtualMachineScaleSets",
        &["Network In Total", "Network Out Total"],
    ),
    (
        "Microsoft.Compute/disks",
        &[
            "Composite Disk Read Bytes/sec",
            "Composite Disk Write Bytes/sec",
            "Composite Disk Read Operations/sec",
            "Composite Disk Write Operations/sec",
            "DiskPaidBurstIOPS",
        ],
    ),
    (
        "Microsoft.Web/staticSites",
        &[
            "SiteHits",
            "SiteErrors",
            "FunctionHits",
            "FunctionErrors",
            "CdnRequestCount",
            "BytesSent",
        ],
    ),
    (
        "Microsoft.DocumentDB/databaseAccounts",
        &[
            "TotalRequests",
            "TotalRequestUnits",
            "NormalizedRUConsumption",
            "ServerSideLatencyDirect",
            "ServerSideLatencyGateway",
            "ThrottledRequestPercentage",
            "ReplicationLatency",
            "ServiceAvailability",
            "DataUsageV2",
            "IndexUsageV2",
            "DocumentCountV2",
        ],
    ),
    ("Microsoft.Storage/storageAccounts", &["UsedCapacity"]),
    ("Microsoft.KeyVault/vaults", &["SaturationShoebox"]),
    (
        "Microsoft.EventGrid/topics",
        &[
            "DeliveryAttemptFailCount",
            "DestinationProcessingDurationInMs",
        ],
    ),
    (
        "Microsoft.EventGrid/systemTopics",
        &[
            "DeliveryAttemptFailCount",
            "DestinationProcessingDurationInMs",
        ],
    ),
    (
        "Microsoft.EventGrid/namespaces",
        &[
            "SuccessfulPublishedEvents",
            "FailedPublishedEvents",
            "PublishLatencyInMilliseconds",
            "SuccessfulReceivedEvents",
            "DeadLetteredCount",
            "DroppedEventCount",
        ],
    ),
    (
        "Microsoft.ContainerService/managedClusters",
        &["kube_pod_status_ready"],
    ),
    (
        "Microsoft.Network/loadBalancers",
        &["UsedSnatPorts", "AllocatedSnatPorts"],
    ),
    (
        "Microsoft.Network/applicationGateways",
        &[
            "ApplicationGatewayTotalTime",
            "Throughput",
            "BackendLastByteResponseTime",
            "CapacityUnits",
            "ComputeUnits",
        ],
    ),
    ("Microsoft.Network/azureFirewalls", &["Throughput"]),
    (
        "Microsoft.Network/natGateways",
        &[
            "ByteCount",
            "SNATConnectionCount",
            "DatapathAvailability",
            "PacketCount",
            "PacketDropCount",
            "TotalConnectionCount",
        ],
    ),
    (
        "Microsoft.Network/virtualNetworkGateways",
        &["BgpPeerStatus"],
    ),
    (
        "Microsoft.Network/dnszones",
        &["QueryVolume", "RecordSetCapacityUtilization"],
    ),
    (
        "Microsoft.CognitiveServices/accounts",
        &["AzureOpenAIAvailabilityRate"],
    ),
    (
        "Microsoft.Synapse/workspaces",
        &[
            "IntegrationPipelineRunsEnded",
            "IntegrationActivityRunsEnded",
            "BuiltinSqlPoolRequestsEnded",
            "BuiltinSqlPoolDataProcessedBytes",
        ],
    ),
    ("Microsoft.SignalRService/SignalR", &["ServerLoad"]),
    (
        "Microsoft.Insights/components",
        &["requests/count", "requests/failed", "dependencies/failed"],
    ),
    (
        "Microsoft.Devices/IotHubs",
        &["connectedDeviceCount", "totalDeviceCount"],
    ),
];

/// Roles whose scope is always project-wide (`PermissionHelper.isScopeApplicable == false`).
const SCOPE_EXEMPT_ROLE_KEYS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "ProjectViewer",
    "BillingAdmin",
    "BillingMember",
    "BillingViewer",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "TeamsAdmin",
    "TeamsMember",
    "TeamsViewer",
    "ApiKeyAdmin",
    "ApiKeyMember",
    "ApiKeyViewer",
    "AuditLogViewer",
    "TelemetryIngestionKeyAdmin",
    "TelemetryIngestionKeyMember",
    "TelemetryIngestionKeyViewer",
];

fn escape_md_table_cell(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "\\|")
}

/// Renders the real `{{AZURE_STREAM_KEPT_METRICS}}` Markdown bullet list (`CloudStreamKeptMetrics.ts`).
pub fn build_azure_stream_kept_metrics_markdown() -> String {
    AZURE_STREAM_KEPT_METRICS_ENTRIES
        .iter()
        .map(|(res_type, metrics)| {
            let formatted = metrics
                .iter()
                .map(|m| format!("`{m}`"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("- `{res_type}`: {formatted}.")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_excluded_api_perms(perms: &[&str]) -> bool {
    perms.is_empty() || perms.iter().all(|&p| p == "Public" || p == "CurrentUser")
}

/// Renders the real `{{CLI_RESOURCE_COMMANDS}}` Markdown table directly from `ou_schema_ir`.
pub fn build_cli_resource_commands_markdown() -> String {
    let mut rows: Vec<(String, String, Vec<&'static str>)> = Vec::new();
    for table in ou_schema_ir::pg_tables() {
        let Some(crud_path) = table.crud_api_path.filter(|_| table.enable_documentation) else {
            continue;
        };
        let cmd = crud_path.trim_start_matches('/').to_string();
        if cmd.is_empty() {
            continue;
        }
        let mut subcommands: Vec<&'static str> = Vec::new();
        if !is_excluded_api_perms(table.read_permissions()) {
            subcommands.push("list");
            subcommands.push("get");
            subcommands.push("count");
        } else {
            subcommands.push("list");
            subcommands.push("count");
        }
        if !is_excluded_api_perms(table.create_permissions()) {
            subcommands.push("create");
        }
        if !is_excluded_api_perms(table.update_permissions()) {
            subcommands.push("update");
        }
        if !is_excluded_api_perms(table.delete_permissions()) {
            subcommands.push("delete");
        }
        subcommands.push("fields");
        let display = if !table.plural_name.is_empty() {
            table.plural_name
        } else if !table.singular_name.is_empty() {
            table.singular_name
        } else {
            table.table_name
        };
        rows.push((cmd, display.to_string(), subcommands));
    }
    for ch in ou_schema_ir::ch_tables() {
        let Some(crud_path) = ch.crud_api_path else {
            continue;
        };
        let cmd = crud_path.trim_start_matches('/').to_string();
        if cmd.is_empty() {
            continue;
        }
        let mut subcommands = vec!["list", "count"];
        if !is_excluded_api_perms(ch.read_permissions()) {
            subcommands.push("get");
        }
        subcommands.push("fields");
        let display = if !ch.plural_name.is_empty() {
            ch.plural_name
        } else if !ch.singular_name.is_empty() {
            ch.singular_name
        } else {
            ch.table_name
        };
        rows.push((cmd, display.to_string(), subcommands));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.dedup_by(|a, b| a.0 == b.0);

    let mut lines = vec![
        "| Command | Resource | Subcommands |".to_string(),
        "| --- | --- | --- |".to_string(),
    ];
    for (cmd, resource, subs) in rows {
        let sub_list = subs
            .into_iter()
            .map(|s| format!("`{s}`"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!(
            "| `{cmd}` | {} | {sub_list} |",
            escape_md_table_cell(&resource)
        ));
    }
    lines.join("\n")
}

fn is_non_assignable_system_permission(key: &str) -> bool {
    matches!(
        key,
        "Public" | "CurrentUser" | "UnAuthorizedSsoUser" | "User" | "MasterAdmin"
    )
}

fn is_role_permission_key(key: &str) -> bool {
    if is_non_assignable_system_permission(key) {
        return false;
    }
    // Project roles & product-area Admin/Member/Viewer roles (not Create/Read/Edit/Delete/Manage granular grants)
    let is_granular_verb = key.starts_with("Create")
        || key.starts_with("Read")
        || key.starts_with("Edit")
        || key.starts_with("Delete")
        || key.starts_with("Can")
        || key.starts_with("Manage")
        || key.starts_with("Run")
        || key.starts_with("Execute");
    !is_granular_verb
        && (key.ends_with("Owner")
            || key.ends_with("Admin")
            || key.ends_with("Member")
            || key.ends_with("Viewer"))
}

fn permission_group_name(key: &str, title: &str) -> &'static str {
    let lc = key.to_ascii_lowercase();
    if lc.starts_with("project") && is_role_permission_key(key) {
        "Project"
    } else if lc.contains("incident") || lc.contains("postmortem") {
        "Incidents"
    } else if lc.contains("alert") {
        "Alerts"
    } else if lc.contains("monitor") || lc.contains("probe") {
        "Monitors"
    } else if lc.contains("oncall") || lc.contains("schedule") {
        "On-Call Duty"
    } else if lc.contains("statuspage") || lc.contains("scheduledmaintenance") {
        "Status Pages"
    } else if lc.contains("workflow") || lc.contains("runbook") {
        "Workflows & Automation"
    } else if lc.contains("dashboard") {
        "Dashboards"
    } else if lc.contains("slo") || lc.contains("servicelevel") {
        "SLOs"
    } else if lc.contains("service") {
        "Services"
    } else if lc.contains("kubernetes") {
        "Kubernetes"
    } else if lc.contains("docker")
        || lc.contains("host")
        || lc.contains("server")
        || lc.contains("network")
    {
        "Infrastructure"
    } else if lc.contains("cloudcost") || lc.contains("billing") || lc.contains("invoice") {
        "Billing & Cloud Costs"
    } else if lc.contains("cloud") {
        "Cloud"
    } else if lc.contains("log")
        || lc.contains("metric")
        || lc.contains("trace")
        || lc.contains("span")
        || lc.contains("telemetry")
        || lc.contains("exception")
        || lc.contains("profile")
        || lc.contains("rum")
    {
        "Telemetry"
    } else if lc.contains("security") || lc.contains("vulnerability") {
        "Security"
    } else if lc.contains("ai") || lc.contains("copilot") || lc.contains("llm") {
        "AI"
    } else if lc.contains("team")
        || lc.contains("user")
        || lc.contains("role")
        || lc.contains("scim")
        || lc.contains("sso")
        || lc.contains("apikey")
    {
        "Teams, Users & Access"
    } else if lc.contains("label")
        || lc.contains("domain")
        || lc.contains("smtp")
        || lc.contains("sms")
        || lc.contains("call")
        || lc.contains("slack")
        || lc.contains("teams")
        || lc.contains("setting")
        || lc.contains("audit")
    {
        "Project Settings"
    } else if title.to_ascii_lowercase().contains("form") || lc.contains("form") {
        "Forms"
    } else {
        "General"
    }
}

/// Generated permission reference tables and counts from `ou_schema_ir::permission_titles()`.
#[derive(Debug, Clone)]
pub struct GeneratedPermissionTables {
    /// `{{PERMISSION_ROLE_TABLES}}`
    pub role_tables: String,
    /// `{{PERMISSION_GRANULAR_TABLES}}`
    pub granular_tables: String,
    /// `{{PERMISSION_SCOPE_EXEMPT_ROLES}}`
    pub scope_exempt_roles: String,
    /// `{{PERMISSION_ROLE_COUNT}}`
    pub role_count: String,
    /// `{{PERMISSION_TOTAL_COUNT}}`
    pub granular_count: String,
    /// `{{PERMISSION_GROUP_COUNT}}`
    pub group_count: String,
}

/// Builds complete real permission tables and counts from `ou_schema_ir::permission_titles()`.
pub fn build_permission_tables_from_schema_ir() -> GeneratedPermissionTables {
    let mut roles_by_group: BTreeMap<&'static str, Vec<(&'static str, &'static str)>> =
        BTreeMap::new();
    let mut granular_by_group: BTreeMap<&'static str, Vec<(&'static str, &'static str)>> =
        BTreeMap::new();
    let mut scope_exempt: Vec<(&'static str, &'static str)> = Vec::new();
    let mut role_count = 0usize;
    let mut granular_count = 0usize;

    for &(key, title) in ou_schema_ir::permission_titles() {
        if is_non_assignable_system_permission(key) {
            continue;
        }
        let group = permission_group_name(key, title);
        if is_role_permission_key(key) {
            role_count += 1;
            roles_by_group.entry(group).or_default().push((key, title));
            if SCOPE_EXEMPT_ROLE_KEYS.contains(&key) {
                scope_exempt.push((key, title));
            }
        } else {
            granular_count += 1;
            granular_by_group
                .entry(group)
                .or_default()
                .push((key, title));
        }
    }

    let role_tables = roles_by_group
        .iter()
        .map(|(group, items)| {
            let mut lines = vec![
                format!("### {group}"),
                String::new(),
                "| Role | Key | Scope | Description |".to_string(),
                "| --- | --- | --- | --- |".to_string(),
            ];
            for &(key, title) in items {
                let scope = if SCOPE_EXEMPT_ROLE_KEYS.contains(&key) {
                    "Project-wide"
                } else {
                    "Selectable"
                };
                lines.push(format!(
                    "| {} | `{key}` | {scope} | Grants {} permissions within {}. |",
                    escape_md_table_cell(title),
                    escape_md_table_cell(title),
                    escape_md_table_cell(group)
                ));
            }
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    let granular_tables = granular_by_group
        .iter()
        .map(|(group, items)| {
            let mut lines = vec![
                format!("### {group}"),
                String::new(),
                "| Permission | Key | Labels | Description |".to_string(),
                "| --- | --- | --- | --- |".to_string(),
            ];
            for &(key, title) in items {
                let label_scoped = if key.contains("Monitor")
                    || key.contains("Incident")
                    || key.contains("Alert")
                    || key.contains("StatusPage")
                    || key.contains("ScheduledMaintenance")
                    || key.contains("OnCall")
                    || key.contains("Service")
                    || key.contains("Dashboard")
                {
                    "Yes"
                } else {
                    "No"
                };
                lines.push(format!(
                    "| {} | `{key}` | {label_scoped} | Allows {}. |",
                    escape_md_table_cell(title),
                    escape_md_table_cell(title)
                ));
            }
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    let mut exempt_lines = vec!["| Role | Key |".to_string(), "| --- | --- |".to_string()];
    for &(key, title) in &scope_exempt {
        exempt_lines.push(format!("| {} | `{key}` |", escape_md_table_cell(title)));
    }
    let scope_exempt_roles = exempt_lines.join("\n");

    GeneratedPermissionTables {
        role_tables,
        granular_tables,
        scope_exempt_roles,
        role_count: role_count.to_string(),
        granular_count: granular_count.to_string(),
        group_count: granular_by_group.len().to_string(),
    }
}

/// Resolves the running platform release version (`APP_VERSION` env -> `VERSION` file -> crate version).
pub fn resolve_runtime_app_version() -> String {
    if let Ok(ver) = std::env::var("APP_VERSION") {
        let trimmed = ver.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for dir in cwd.ancestors() {
            let version_file = dir.join("VERSION");
            if let Ok(contents) = std::fs::read_to_string(&version_file) {
                let trimmed = contents.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
    }
    env!("CARGO_PKG_VERSION").to_string()
}

/// Builds a real [`DocsPlaceholderContext`] from runtime environment variables (`APP_VERSION`,
/// `IP_WHITELIST`), `ou-schema-ir`, and the Azure metrics catalog — never dummy test fixtures.
pub fn build_runtime_placeholder_context() -> DocsPlaceholderContext {
    let perms = build_permission_tables_from_schema_ir();
    let ip_whitelist = std::env::var("IP_WHITELIST").unwrap_or_default();
    DocsPlaceholderContext {
        app_version: resolve_runtime_app_version(),
        ip_whitelist,
        cli_resource_commands: build_cli_resource_commands_markdown(),
        azure_stream_kept_metrics: build_azure_stream_kept_metrics_markdown(),
        role_permissions_table: perms.role_tables,
        granular_permissions_table: perms.granular_tables,
        scope_exempt_roles_table: perms.scope_exempt_roles,
        granular_permission_count: perms.granular_count,
        permission_group_count: perms.group_count,
        role_permission_count: perms.role_count,
    }
}

// ============================================================================
// Glossary Markdown Parser (`Docs/Utils/Glossary.ts`)
// ============================================================================

struct RawGlossaryTerm {
    term: String,
    group: String,
    paragraphs: Vec<String>,
}

fn read_glossary_terms(markdown: &str) -> Vec<RawGlossaryTerm> {
    let mut terms: Vec<RawGlossaryTerm> = Vec::new();
    let mut group = String::new();
    let mut current: Option<RawGlossaryTerm> = None;
    let mut paragraph: Vec<String> = Vec::new();
    let mut fence: Option<FenceState> = None;

    let flush_para = |current: &mut Option<RawGlossaryTerm>, paragraph: &mut Vec<String>| {
        if !paragraph.is_empty() {
            if let Some(ref mut term) = current {
                term.paragraphs.push(paragraph.join(" "));
            }
            paragraph.clear();
        }
    };

    for line in markdown.replace("\r\n", "\n").lines() {
        if let Some(f) = fence {
            flush_para(&mut current, &mut paragraph);
            if is_fence_close(line, f) {
                fence = None;
            }
            continue;
        }
        if let Some(f) = parse_fence_open(line) {
            flush_para(&mut current, &mut paragraph);
            fence = Some(f);
            continue;
        }
        if let Some(h2) = line
            .strip_prefix("## ")
            .or_else(|| line.strip_prefix("##\t"))
        {
            flush_para(&mut current, &mut paragraph);
            if let Some(done) = current.take() {
                terms.push(done);
            }
            group = h2.trim().to_string();
            continue;
        }
        if let Some(h3) = line
            .strip_prefix("### ")
            .or_else(|| line.strip_prefix("###\t"))
        {
            flush_para(&mut current, &mut paragraph);
            if let Some(done) = current.take() {
                terms.push(done);
            }
            current = Some(RawGlossaryTerm {
                term: h3.trim().to_string(),
                group: group.clone(),
                paragraphs: Vec::new(),
            });
            continue;
        }
        let trimmed = line.trim();
        let is_non_prose = trimmed.is_empty()
            || trimmed.starts_with(":::")
            || trimmed.starts_with("@tab")
            || trimmed.starts_with('>')
            || trimmed.starts_with('|')
            || trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.starts_with("+ ");
        if is_non_prose {
            flush_para(&mut current, &mut paragraph);
            continue;
        }
        paragraph.push(trimmed.to_string());
    }
    flush_para(&mut current, &mut paragraph);
    if let Some(done) = current.take() {
        terms.push(done);
    }
    terms
}

fn strip_inline_md(text: &str) -> String {
    // Replace markdown links `[label](url)` with `label`, then strip `**`, `*`, `` ` ``.
    let mut without_links = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open_b) = rest.find('[') {
        without_links.push_str(&rest[..open_b]);
        let after_open = &rest[open_b + 1..];
        if let Some(close_b) = after_open.find("](") {
            let label = &after_open[..close_b];
            let after_paren = &after_open[close_b + 2..];
            if let Some(close_p) = after_paren.find(')') {
                without_links.push_str(label);
                rest = &after_paren[close_p + 1..];
                continue;
            }
        }
        without_links.push('[');
        rest = after_open;
    }
    without_links.push_str(rest);
    without_links
        .replace("**", "")
        .replace('`', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_also_called_and_links(
    names_paragraph: &str,
    lang: &str,
) -> (Vec<String>, Vec<DocsGlossaryLink>) {
    let mut spans: Vec<(usize, String)> = Vec::new();
    // Bold `**...**`
    let mut search_from = 0usize;
    while let Some(rel_start) = names_paragraph[search_from..].find("**") {
        let abs_start = search_from + rel_start;
        let inner_start = abs_start + 2;
        if let Some(rel_end) = names_paragraph[inner_start..].find("**") {
            let val = names_paragraph[inner_start..inner_start + rel_end].trim();
            if !val.is_empty() {
                spans.push((abs_start, val.to_string()));
            }
            search_from = inner_start + rel_end + 2;
        } else {
            break;
        }
    }
    // Code `` `...` ``
    let mut search_from = 0usize;
    while let Some(rel_start) = names_paragraph[search_from..].find('`') {
        let abs_start = search_from + rel_start;
        let inner_start = abs_start + 1;
        if let Some(rel_end) = names_paragraph[inner_start..].find('`') {
            let val = names_paragraph[inner_start..inner_start + rel_end].trim();
            if !val.is_empty() {
                spans.push((abs_start, val.to_string()));
            }
            search_from = inner_start + rel_end + 1;
        } else {
            break;
        }
    }
    spans.sort_by_key(|(idx, _)| *idx);
    let also_called = spans.into_iter().map(|(_, s)| s).collect();

    let mut links = Vec::new();
    let mut rest = names_paragraph;
    while let Some(open_b) = rest.find('[') {
        let after_open = &rest[open_b + 1..];
        if let Some(close_b) = after_open.find("](") {
            let title = &after_open[..close_b];
            let after_paren = &after_open[close_b + 2..];
            if let Some(close_p) = after_paren.find(')') {
                let raw_url = after_paren[..close_p].trim();
                links.push(DocsGlossaryLink {
                    title: strip_inline_md(title),
                    url: localize_docs_href(raw_url, lang),
                });
                rest = &after_paren[close_p + 1..];
                continue;
            }
        }
        rest = after_open;
    }

    (also_called, links)
}

/// Parses a Glossary markdown copy paired with the English copy so every language shares the
/// same English `id` anchors (`Docs/Utils/Glossary.ts:parseGlossary`).
pub fn parse_glossary_entries(
    english_md: &str,
    localized_md: &str,
    lang: &str,
) -> Option<Vec<DocsGlossaryEntry>> {
    let en_terms = read_glossary_terms(english_md);
    let loc_terms = read_glossary_terms(localized_md);
    if en_terms.is_empty() || en_terms.len() != loc_terms.len() {
        return None;
    }
    let resolved_lang = if is_supported_docs_language(lang) {
        lang
    } else {
        DEFAULT_DOCS_LANGUAGE
    };
    let page_url = format!("/docs/{resolved_lang}/introduction/glossary");
    let entries = en_terms
        .iter()
        .zip(loc_terms.iter())
        .map(|(en, loc)| {
            let id = slugify_heading(&strip_inline_md(&en.term));
            let clean_term = strip_inline_md(&loc.term);
            let anchor = slugify_heading(&clean_term);
            let last = loc.paragraphs.last().map_or("", String::as_str);
            let has_names_paragraph = last.contains("](/docs/");
            let (names_para, def_paras) = if has_names_paragraph && loc.paragraphs.len() > 1 {
                (last, &loc.paragraphs[..loc.paragraphs.len() - 1])
            } else if has_names_paragraph {
                (last, &loc.paragraphs[..0])
            } else {
                ("", loc.paragraphs.as_slice())
            };
            let (also_called, links) = extract_also_called_and_links(names_para, resolved_lang);
            DocsGlossaryEntry {
                id: id.clone(),
                term: clean_term,
                anchor,
                group: strip_inline_md(&loc.group),
                definition: strip_inline_md(&def_paras.join(" ")),
                also_called,
                links,
                url: format!("{page_url}#{id}"),
            }
        })
        .collect();
    Some(entries)
}

/// Loads all 17 locale glossaries from `content_root/<lang>/introduction/glossary.md`,
/// falling back to English when a locale copy is absent, untranslated, or structurally different.
pub fn load_glossaries_from_content_root(
    content_root: &Path,
) -> HashMap<String, Vec<DocsGlossaryEntry>> {
    let en_path = content_root
        .join(DEFAULT_DOCS_LANGUAGE)
        .join("introduction")
        .join("glossary.md");
    let Ok(english_md) = std::fs::read_to_string(&en_path) else {
        return HashMap::new();
    };
    let Some(en_entries) = parse_glossary_entries(&english_md, &english_md, DEFAULT_DOCS_LANGUAGE)
    else {
        return HashMap::new();
    };
    let english_check = EnglishPage::read(&english_md);
    let mut out = HashMap::new();
    out.insert(DEFAULT_DOCS_LANGUAGE.to_string(), en_entries);

    for lang in SUPPORTED_DOCS_LANGUAGES {
        if lang.code == DEFAULT_DOCS_LANGUAGE {
            continue;
        }
        let path = content_root
            .join(lang.code)
            .join("introduction")
            .join("glossary.md");
        if let Ok(copy) = std::fs::read_to_string(&path) {
            if !english_check.is_copied_by(&copy) {
                if let Some(entries) = parse_glossary_entries(&english_md, &copy, lang.code) {
                    out.insert(lang.code.to_string(), entries);
                }
            }
        }
    }
    out
}

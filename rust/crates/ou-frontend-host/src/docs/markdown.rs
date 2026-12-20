//! Markdown heading extraction, English anchor aliases, French NBSP, link localization, and permanent redirects.

use std::collections::HashSet;

use super::*;

// ============================================================================
// Markdown Rendering, Callouts, Anchor Aliases, French NBSP & Link Localization
// ============================================================================

/// A heading extracted from markdown (`level`, `text`, `anchor`), as MarkdownHeadings.ts
/// reads it, with the languages of the code samples under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedHeading {
    /// Heading depth (`1..=6`).
    pub level: u8,
    /// The heading as written, trimmed.
    pub text: String,
    /// Its anchor ([`slugify_markdown_heading`]).
    pub anchor: String,
    /// The languages of the code samples between this heading and the next, lower-cased.
    pub code: Vec<String>,
}

/// Unicode's alphabetic symbols that are no letters (General_Category `So`): the circled
/// and squared Latin letters, which `char::is_alphabetic` takes and `\p{L}` does not.
fn is_lettered_symbol(c: char) -> bool {
    matches!(
        c,
        '\u{24B6}'..='\u{24E9}'
            | '\u{1F130}'..='\u{1F149}'
            | '\u{1F150}'..='\u{1F169}'
            | '\u{1F170}'..='\u{1F189}'
    )
}

/// A heading's anchor from its text, as MarkdownSlugify.ts makes it: lower-cased, its
/// variation selectors dropped, its letters, numbers and marks of any script (`\p{L}`,
/// `\p{N}`, `\p{M}`: a Devanagari virama stays) and `_` kept, each run of white space
/// and `-` one `-` with none at either end, and everything else (a `/` too) dropped.
/// Two headings with the same words share one anchor, as they do in Node.
pub fn slugify_heading(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut dash = false;
    for ch in text.to_lowercase().chars() {
        if matches!(ch, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}') {
            continue;
        }
        if is_js_space(ch) || ch == '-' {
            dash = true;
        } else if ch == '_'
            || unicode_normalization::char::is_combining_mark(ch)
            || ch.is_numeric()
            || (ch.is_alphabetic() && !is_lettered_symbol(ch))
        {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(ch);
        }
    }
    out
}

/// A heading's text with each Markdown link and image as its text, as
/// MarkdownSlugify.ts's `/!?\[([^\]]*)\]\([^)]*\)/g` leaves it.
pub(super) fn links_as_text(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find(']').and_then(|close| {
            let paren = after[close + 1..].strip_prefix('(')?.find(')')?;
            Some((close, close + 2 + paren + 1))
        });
        match link {
            Some((close, end)) => {
                let start = if rest[..open].ends_with('!') {
                    open - 1
                } else {
                    open
                };
                out.push_str(&rest[..start]);
                out.push_str(&after[..close]);
                rest = &after[end..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Where the code span that opens at the start of `text` (a run of backticks) ends, as
/// marked reads one: at the next run of exactly as many backticks, after at least one
/// other character; else the run of backticks alone.
fn code_span_end(text: &str) -> usize {
    let run = text.bytes().take_while(|&b| b == b'`').count();
    let mut at = run + text[run..].chars().next().map_or(1, char::len_utf8);
    while let Some(found) = text.get(at..).and_then(|t| t.find('`')) {
        let start = at + found;
        let length = text[start..].bytes().take_while(|&b| b == b'`').count();
        if length == run {
            return start + length;
        }
        at = start + length;
    }
    run
}

/// A heading as written, without the HTML comments the docs renderer shows nothing of,
/// read as MarkdownSlugify.ts's withoutHtmlComments reads it: a comment in a code span
/// or after a backslash is text, as are marked's `<!-->` and `<!--->`.
pub(super) fn without_html_comments(heading: &str) -> String {
    let mut out = String::with_capacity(heading.len());
    let mut at = 0;
    while let Some(ch) = heading[at..].chars().next() {
        let rest = &heading[at..];
        let end = match ch {
            '\\' => at + 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            '`' => at + code_span_end(rest),
            '<' if rest.starts_with("<!-->") => at + 5,
            '<' if rest.starts_with("<!--->") => at + 6,
            '<' if rest.starts_with("<!--") => match rest[4..].find("-->") {
                Some(close) => {
                    at += 4 + close + 3;
                    continue;
                }
                None => at + 1,
            },
            _ => at + ch.len_utf8(),
        };
        out.push_str(&heading[at..end]);
        at = end;
    }
    out
}

/// A heading's anchor from the heading as written in Markdown, as MarkdownSlugify.ts's
/// slugifyMarkdownHeading makes it: a link is its text, an HTML comment and an entity
/// (`&copy;`) are nothing, then [`slugify_heading`].
pub fn slugify_markdown_heading(heading: &str) -> String {
    let text = without_html_comments(&links_as_text(heading));
    let mut kept = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(amp) = rest.find('&') {
        kept.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let name = after.strip_prefix('#').unwrap_or(after);
        let word = name
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        rest = if word > 0 && name[word..].starts_with(';') {
            &name[word + 1..]
        } else {
            after
        };
    }
    kept.push_str(rest);
    slugify_heading(&kept)
}

/// A fence line as MarkdownHeadings.ts's FENCE reads it, `^ {0,3}(`{3,}|~{3,})(.*)$`:
/// its character, the length of its run and the rest of the line.
pub(super) fn fence_of(line: &str) -> Option<(u8, usize, &str)> {
    let indent = line.bytes().take_while(|&b| b == b' ').count();
    let rest = &line[indent..];
    let marker = *rest
        .as_bytes()
        .first()
        .filter(|&&b| b == b'`' || b == b'~')?;
    let run = rest.bytes().take_while(|&b| b == marker).count();
    let info = &rest[run..];
    (indent <= 3 && run >= 3 && !info.contains(['\r', '\u{2028}', '\u{2029}']))
        .then_some((marker, run, info))
}

/// A heading line as MarkdownHeadings.ts's HEADING reads it, `^(#{1,6})[ \t](.+)$`: its
/// level and its text.
pub(super) fn heading_of(line: &str) -> Option<(usize, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    let text = line[hashes..].strip_prefix([' ', '\t'])?;
    ((1..=6).contains(&hashes)
        && !text.is_empty()
        && !text.contains(['\r', '\u{2028}', '\u{2029}']))
    .then_some((hashes, text))
}

/// A page's headings, in order, outside fenced code, as MarkdownHeadings.ts's
/// readMarkdownHeadings reads them: a heading starts its line; a fence closes only with
/// its own character, at least as long as it opened; and each fence that opens after a
/// heading adds its language to that heading's `code`.
pub fn read_markdown_headings(markdown: &str) -> Vec<ExtractedHeading> {
    let mut headings: Vec<ExtractedHeading> = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    for line in markdown.split('\n') {
        if let Some((marker, run, info)) = fence_of(line) {
            match fence {
                None => {
                    fence = Some((marker, run));
                    let language = info
                        .trim_matches(is_js_space)
                        .split(is_js_space)
                        .next()
                        .unwrap_or("")
                        .to_lowercase();
                    if let Some(last) = headings.last_mut() {
                        last.code.push(language);
                    }
                }
                Some((open, length)) if open == marker && run >= length => fence = None,
                Some(_) => {}
            }
            continue;
        }
        if fence.is_some() {
            continue;
        }
        if let Some((level, text)) = heading_of(line) {
            let text = text.trim_matches(is_js_space);
            headings.push(ExtractedHeading {
                level: level as u8,
                text: text.to_string(),
                anchor: slugify_markdown_heading(text),
                code: Vec::new(),
            });
        }
    }
    headings
}

/// Pair mapping a translated heading's anchor to its English counterpart's anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsAnchorAlias {
    /// Anchor of the heading in the translated markdown.
    pub anchor: String,
    /// Anchor of the English heading at the same structural position.
    pub english_anchor: String,
}

/// Computes English anchor aliases when the translated page has the exact same heading shape
/// as the English page (MarkdownHeadings.ts getMarkdownHeadingShape: each heading's level
/// with the languages of its code samples). Returns empty vec on shape mismatch.
pub fn get_english_anchor_aliases(
    english_markdown: &str,
    translated_markdown: &str,
) -> Vec<DocsAnchorAlias> {
    let english = read_markdown_headings(english_markdown);
    let translated = read_markdown_headings(translated_markdown);
    if english.is_empty() || english.len() != translated.len() {
        return Vec::new();
    }
    let same_shape = english
        .iter()
        .zip(translated.iter())
        .all(|(e, t)| e.level == t.level && e.code == t.code);
    if !same_shape {
        return Vec::new();
    }
    translated
        .into_iter()
        .zip(english)
        .map(|(t, e)| DocsAnchorAlias {
            anchor: t.anchor,
            english_anchor: e.anchor,
        })
        .collect()
}

/// Injects `data-english-anchor="..."` and `<span id="<english>" class="docs-heading__alias" aria-hidden="true"></span>`
/// onto rendered headings in `html`, avoiding duplicate IDs.
pub fn add_english_anchor_aliases(html: &str, aliases: &[DocsAnchorAlias]) -> String {
    if aliases.is_empty() {
        return html.to_string();
    }
    // RENDERED_ID, /\sid="([^"]*)"/g: every id after white space is the page's.
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut scan = html;
    while let Some(idx) = scan.find("id=\"") {
        let after = &scan[idx + 4..];
        let Some(end) = after.find('"') else {
            break;
        };
        if scan[..idx].chars().next_back().is_some_and(is_js_space) {
            used_ids.insert(after[..end].to_string());
            scan = &after[end + 1..];
        } else {
            scan = &scan[idx + 1..];
        }
    }

    let mut out = String::with_capacity(html.len() + aliases.len() * 64);
    let mut rest = html;
    let mut next_alias = 0usize;

    while let Some(pos) = rest.find("<h") {
        out.push_str(&rest[..pos]);
        let after_h = &rest[pos + 2..];
        let Some(level_ch) = after_h.chars().next().filter(|c| ('1'..='6').contains(c)) else {
            out.push_str("<h");
            rest = after_h;
            continue;
        };
        let expected_prefix = format!("<h{level_ch} id=\"");
        if !rest[pos..].starts_with(&expected_prefix) {
            out.push_str("<h");
            rest = after_h;
            continue;
        }
        let after_id = &rest[pos + expected_prefix.len()..];
        let Some(id_end) = after_id.find('"') else {
            out.push_str(&rest[pos..]);
            return out;
        };
        let anchor = &after_id[..id_end];
        let expected_tail = format!("\" class=\"docs-heading docs-h{level_ch}\">");
        if !after_id[id_end..].starts_with(&expected_tail) {
            out.push_str("<h");
            rest = after_h;
            continue;
        }
        let full_tag_len = expected_prefix.len() + id_end + expected_tail.len();
        let original_tag = &rest[pos..pos + full_tag_len];

        let mut at = next_alias;
        while at < aliases.len() && aliases[at].anchor != anchor {
            at += 1;
        }
        if at >= aliases.len() {
            out.push_str(original_tag);
            rest = &rest[pos + full_tag_len..];
            continue;
        }
        // AnchorAliases.ts: the pair is taken, whether or not it has an English anchor.
        next_alias = at + 1;
        if aliases[at].english_anchor.is_empty() {
            out.push_str(original_tag);
            rest = &rest[pos + full_tag_len..];
            continue;
        }
        let english_anchor = &aliases[at].english_anchor;
        out.push_str(&format!(
            "<h{level_ch} id=\"{anchor}\" data-english-anchor=\"{english_anchor}\" class=\"docs-heading docs-h{level_ch}\">"
        ));
        if english_anchor != anchor && !used_ids.contains(english_anchor) {
            used_ids.insert(english_anchor.clone());
            out.push_str(&format!(
                "<span id=\"{english_anchor}\" class=\"docs-heading__alias\" aria-hidden=\"true\"></span>"
            ));
        }
        rest = &rest[pos + full_tag_len..];
    }
    out.push_str(rest);
    out
}

/// Applies French typographic no-break spaces (`\u{202F}` before `;`, `!`, `?`; `\u{00A0}`
/// before `:` and `»` and after `«`) to the text of a page's HTML, never in a tag or inside
/// `<code>`/`<pre>`, as NoBreakSpaces.ts's withFrenchSpacingInHtml sets a French page; a
/// `<` that no `>` closes is text, as it is there.
///
/// Not ported yet (a follow-up): Node sets a space only between a word and its mark
/// (`BEFORE_A_MARK`/`AFTER_A_MARK`, so "Essayez !, @" keeps its space), makes a run of
/// spaces one no-break space, also leaves `kbd`, `samp`, `script`, `style`, `textarea` and
/// comments as written, and reads `<` as a tag only before a letter or `/`.
pub fn apply_french_nbsp_in_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() + 32);
    let mut code_depth = 0usize;
    let mut pre_depth = 0usize;
    let mut rest = html;
    while !rest.is_empty() {
        let tag_len = rest
            .starts_with('<')
            .then(|| rest.find('>'))
            .flatten()
            .map(|close| close + 1);
        if let Some(len) = tag_len {
            let lower = rest[..len].to_ascii_lowercase();
            if lower.starts_with("<code") {
                code_depth += 1;
            } else if lower.starts_with("</code") {
                code_depth = code_depth.saturating_sub(1);
            } else if lower.starts_with("<pre") {
                pre_depth += 1;
            } else if lower.starts_with("</pre") {
                pre_depth = pre_depth.saturating_sub(1);
            }
            out.push_str(&rest[..len]);
            rest = &rest[len..];
            continue;
        }
        let text_len = rest
            .char_indices()
            .skip(1)
            .find(|&(_, c)| c == '<')
            .map_or(rest.len(), |(at, _)| at);
        let segment = &rest[..text_len];
        if code_depth == 0 && pre_depth == 0 {
            out.push_str(
                &segment
                    .replace(" ;", "\u{202F};")
                    .replace(" !", "\u{202F}!")
                    .replace(" ?", "\u{202F}?")
                    .replace(" :", "\u{00A0}:")
                    .replace(" \u{00BB}", "\u{00A0}\u{00BB}")
                    .replace("\u{00AB} ", "\u{00AB}\u{00A0}"),
            );
        } else {
            out.push_str(segment);
        }
        rest = &rest[text_len..];
    }
    out
}

/// Strips the first line (H1 page title rendered in header chrome) from docs markdown.
pub fn strip_leading_h1_line(markdown: &str) -> String {
    match markdown.split_once('\n') {
        Some((_, rest)) => rest.to_string(),
        None => String::new(),
    }
}

/// Rewrites a link to a docs page written without a language, `/docs/<category>/<page>`
/// (a `/` after it, and a `?query` or `#anchor`, allowed), to the page in `lang`, as
/// Render.ts's parseDocsPageHref reads one: each name letters, digits and `-`, from a
/// letter or a digit, the first neither a docs language nor `static`, `as-markdown`,
/// `llms.txt` or `llms-full.txt`. Any other link is left as written.
pub fn localize_docs_href(href: &str, lang: &str) -> String {
    let Some(rest) = href.strip_prefix("/docs/") else {
        return href.to_string();
    };
    let (path, suffix) = rest.split_at(rest.find(['?', '#']).unwrap_or(rest.len()));
    let path = path.strip_suffix('/').unwrap_or(path);
    let is_name = |name: &str| {
        name.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let Some((category, page)) = path.split_once('/') else {
        return href.to_string();
    };
    if !is_name(category)
        || !is_name(page)
        || is_supported_docs_language(category)
        || matches!(
            category.to_ascii_lowercase().as_str(),
            "static" | "as-markdown" | "llms.txt" | "llms-full.txt"
        )
    {
        return href.to_string();
    }
    let resolved_lang = if is_supported_docs_language(lang) {
        lang
    } else {
        DEFAULT_DOCS_LANGUAGE
    };
    format!("/docs/{resolved_lang}/{category}/{page}{suffix}")
}

/// Expands `screen:<shot>` image addresses inside raw markdown (for `/docs/as-markdown/*`
/// and `llms-full.txt`) as DocsScreenFiles.ts's withScreenAddresses does: each
/// `](<white space>screen:<name>` - a name of lower-case words joined by `-` - becomes `](`
/// and the shot's picture in `content_lang`, or in English when it is not drawn in it; the
/// rest of the image (its title, its `)`) stays, and a shot with no picture keeps its
/// address.
pub fn expand_screen_addresses_in_markdown(
    markdown: &str,
    content_lang: &str,
    screens: &DocsScreenManifest,
) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(pos) = rest.find("](") {
        let after = &rest[pos + 2..];
        let spaced = after.trim_start_matches(is_js_space);
        let shot = spaced
            .strip_prefix("screen:")
            .map(|named| &named[..screen_name_length(named)])
            .filter(|name| !name.is_empty())
            .and_then(|name| Some((name, screens.resolve(name, content_lang)?)));
        match shot {
            Some((name, asset)) => {
                out.push_str(&rest[..pos]);
                out.push_str("](");
                out.push_str(&asset.src);
                rest = &spaced["screen:".len() + name.len()..];
            }
            None => {
                out.push_str(&rest[..pos + 2]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// How long the shot's name at the start of `text` is, as DocsScreenFiles.ts's
/// `[a-z0-9]+(?:-[a-z0-9]+)*` reads it: 0 when there is none.
fn screen_name_length(text: &str) -> usize {
    let word = |at: usize| {
        text[at..]
            .bytes()
            .take_while(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            .count()
    };
    let mut length = word(0);
    while length > 0 && text[length..].starts_with('-') && word(length + 1) > 0 {
        length += 1 + word(length + 1);
    }
    length
}

/// Renders docs markdown to localized HTML:
/// - Strips line 1 H1,
/// - Applies allow-listed `{{PLACEHOLDER}}` substitution ONLY,
/// - Renders block components (`:::cards`, `:::steps`, `:::tabs` + `@tab`, `:::details`,
///   `:::note/tip/info/important/warning/caution/danger`),
/// - Renders GitHub-flavored Markdown via `pulldown-cmark` with heading slugs (`class="docs-heading docs-hN"`),
///   Mermaid diagrams (`<div class="mermaid">`), code block bars with copy buttons, responsive
///   `docs-table-wrapper` tables, `docs-link` with safe URL checks & external markers,
///   `docs-code-inline`, and GitHub alerts (`> [!NOTE]`) with full Markdown bodies,
/// - Resolves `screen:<shot>` images from `screens`,
/// - Localizes in-content `/docs/...` links to `lang`,
/// - Applies French NBSP typography when `content_lang == "fr"`,
/// - Injects English anchor aliases when `english_markdown` is provided for a translated page.
pub fn render_docs_markdown(
    raw_markdown: &str,
    lang: &str,
    content_lang: &str,
    placeholders: &DocsPlaceholderContext,
    screens: &DocsScreenManifest,
    locale_strings: Option<&DocsLocaleStrings>,
    english_raw_markdown: Option<&str>,
) -> String {
    let stripped = strip_leading_h1_line(raw_markdown);
    let substituted = placeholders.render_placeholders(&stripped);
    let mut html_out = extensions::render_docs_markdown_extensions(
        &substituted,
        lang,
        content_lang,
        screens,
        locale_strings,
    );

    if content_lang != DEFAULT_DOCS_LANGUAGE {
        if let Some(en_raw) = english_raw_markdown {
            let en_stripped = placeholders.render_placeholders(&strip_leading_h1_line(en_raw));
            let aliases = get_english_anchor_aliases(&en_stripped, &substituted);
            html_out = add_english_anchor_aliases(&html_out, &aliases);
        }
    }

    if content_lang == "fr" {
        html_out = apply_french_nbsp_in_html(&html_out);
    }

    html_out
}

pub(super) fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

// ============================================================================
// Permanent 301 Redirect Table (All 9 Rules — HTML & as-markdown, with/without :lang)
// ============================================================================

/// Resolves all 9 permanent `301` redirect rules for both `/docs` and `/docs/as-markdown`,
/// with and without `:lang` prefix. Returns `Some(target_path)` when a 301 redirect applies.
pub fn resolve_docs_permanent_redirect(path: &str) -> Option<String> {
    // 1. Legacy zh -> zh-CN redirects
    if path == "/docs/zh" {
        return Some("/docs/zh-CN".to_string());
    }
    if let Some(rest) = path.strip_prefix("/docs/zh/") {
        return Some(format!("/docs/zh-CN/{rest}"));
    }
    if let Some(rest) = path.strip_prefix("/docs/as-markdown/zh/") {
        return Some(format!("/docs/as-markdown/zh-CN/{rest}"));
    }

    // 2..8. Exact category/page legacy moves
    const EXACT_MOVES: &[(&str, &str)] = &[
        (
            "self-hosted/integration-network-access",
            "integrations/index",
        ),
        ("ai/sentinel", "ai/ai-sre"),
        ("monitor/snmp-monitor", "monitor/network-device-monitor"),
        ("telemetry/real-user-monitoring", "rum/index"),
        ("runbooks/credentials", "ai/infrastructure-ai-agents"),
        ("incidents/forms", "forms/index"),
        ("monitor/monitor", "monitor/create-monitor"),
    ];

    let (is_markdown, remainder) = if let Some(r) = path.strip_prefix("/docs/as-markdown/") {
        (true, r)
    } else {
        let r = path.strip_prefix("/docs/")?;
        (false, r)
    };

    let (lang_opt, sub_path) = match remainder.split_once('/') {
        Some((first, rest)) if is_supported_docs_language(first) => (Some(first), rest),
        _ => (None, remainder),
    };

    // Index.ts registers four of the old Markdown addresses as
    // /docs/as-markdown/:lang/<old page> without asking whether :lang is a docs
    // language: whatever name comes first, it is kept in the redirect.
    const ANY_NAME_MARKDOWN_MOVES: &[&str] = &[
        "ai/sentinel",
        "monitor/snmp-monitor",
        "telemetry/real-user-monitoring",
        "incidents/forms",
    ];
    if let (true, None, Some((first, rest))) = (is_markdown, lang_opt, remainder.split_once('/')) {
        if let Some(&(_, to)) = EXACT_MOVES
            .iter()
            .find(|(from, _)| *from == rest && ANY_NAME_MARKDOWN_MOVES.contains(from))
        {
            return Some(format!("/docs/as-markdown/{first}/{to}"));
        }
    }

    // 9. copilot & copilot/* -> ai/ai-agent
    if sub_path == "copilot" || sub_path.starts_with("copilot/") {
        return Some(match (is_markdown, lang_opt) {
            (true, Some(lang)) => format!("/docs/as-markdown/{lang}/ai/ai-agent"),
            (true, None) => "/docs/as-markdown/ai/ai-agent".to_string(),
            (false, Some(lang)) => format!("/docs/{lang}/ai/ai-agent"),
            (false, None) => "/docs/en/ai/ai-agent".to_string(),
        });
    }

    for &(from, to) in EXACT_MOVES {
        if sub_path == from {
            return Some(match (is_markdown, lang_opt) {
                (true, Some(lang)) => format!("/docs/as-markdown/{lang}/{to}"),
                (true, None) => {
                    if from == "self-hosted/integration-network-access" {
                        format!("/docs/as-markdown/{DEFAULT_DOCS_LANGUAGE}/{to}")
                    } else {
                        format!("/docs/as-markdown/{to}")
                    }
                }
                (false, Some(lang)) => format!("/docs/{lang}/{to}"),
                (false, None) => format!("/docs/{DEFAULT_DOCS_LANGUAGE}/{to}"),
            });
        }
    }

    None
}

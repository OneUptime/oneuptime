//! Node-parity `Blog` and `BlogValidation` Markdown renderers (`#14025`).
//!
//! Faithfully ports `Markdown.getBlogRenderer()` and `Markdown.getBlogValidationRenderer()`
//! from `packages/Common/Server/Types/Markdown.ts` so blog posts and `validation-summary.md`
//! render with all Tailwind utility classes safelisted in `packages/Home/tailwind.config.ts`,
//! quote/table/figure/video wrappers, external link `target="_blank" rel="noopener noreferrer"`,
//! and escaped raw HTML (preventing XSS).

use ou_markdown::{parse_markdown_image_size, parse_markdown_video_url, safe_html_escape};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// Rendering mode corresponding to Node's `MarkdownContentType.Blog` and
/// `MarkdownContentType.BlogValidation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlogMarkdownMode {
    /// Full blog post body renderer (`getBlogRenderer`).
    Blog,
    /// Compact renderer for `validation-summary.md` (`getBlogValidationRenderer`).
    BlogValidation,
}

const BLOG_LINK_CLASSES: &str = "font-semibold text-indigo-600 underline underline-offset-2 decoration-indigo-300 hover:decoration-indigo-500 hover:text-indigo-500 transition-colors";
const BLOG_VALIDATION_LINK_CLASSES: &str = "text-emerald-700 font-medium underline decoration-emerald-200 underline-offset-2 hover:decoration-emerald-400 break-words";

/// Renders a blog post Markdown body using Node's `Blog` renderer.
pub fn render_blog_markdown_to_html(markdown: &str) -> String {
    render_with_mode(markdown, BlogMarkdownMode::Blog)
}

/// Renders a blog `validation-summary.md` body using Node's `BlogValidation` renderer.
pub fn render_blog_validation_markdown_to_html(markdown: &str) -> String {
    render_with_mode(markdown, BlogMarkdownMode::BlogValidation)
}

/// Mirrors `docsSafeUrl` in `packages/Common/Server/Types/MarkdownDocsExtensions.ts`:
/// refuses `javascript:`, `vbscript:`, and non-image `data:` URLs (ignoring ASCII tabs,
/// newlines, carriage returns, and leading control/space bytes) and escapes `&`, `"`, `<`, `>`.
pub fn docs_safe_url(href: &str, is_image: bool) -> Option<String> {
    let cleaned: String = href
        .chars()
        .filter(|&c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let trimmed = cleaned.trim_start_matches(|c: char| (c as u32) <= 0x20);
    let lower = trimmed.to_ascii_lowercase();
    let is_script_scheme = lower.starts_with("javascript:")
        || lower.starts_with("vbscript:")
        || lower.starts_with("data:");
    if is_script_scheme && !(is_image && lower.starts_with("data:image/")) {
        return None;
    }

    let mut out = String::with_capacity(href.len());
    for ch in href.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("%22"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            _ => out.push(ch),
        }
    }
    Some(out)
}

#[derive(Debug)]
struct TableState {
    alignments: Vec<Alignment>,
    in_head: bool,
    in_body: bool,
    col_idx: usize,
}

#[derive(Debug)]
struct ImageBuffer {
    dest_url: String,
    title: String,
    alt_text: String,
}

#[derive(Debug)]
struct LinkState {
    emitted_open_tag: bool,
}

#[derive(Debug)]
struct CodeBlockState {
    language: String,
    buffer: String,
}

fn render_with_mode(markdown: &str, mode: BlogMarkdownMode) -> String {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(markdown, opts);
    let mut out = String::with_capacity(markdown.len().saturating_mul(2));

    let mut heading_stack: Vec<HeadingLevel> = Vec::new();
    let mut list_stack: Vec<bool> = Vec::new(); // true = ordered, false = unordered
    let mut table_stack: Vec<TableState> = Vec::new();
    let mut link_stack: Vec<LinkState> = Vec::new();
    let mut image_buf: Option<ImageBuffer> = None;
    let mut code_block: Option<CodeBlockState> = None;

    for event in parser {
        if let Some(ref mut cb) = code_block {
            match event {
                Event::Text(text)
                | Event::Code(text)
                | Event::Html(text)
                | Event::InlineHtml(text) => {
                    cb.buffer.push_str(&text);
                }
                Event::SoftBreak | Event::HardBreak => cb.buffer.push('\n'),
                Event::End(TagEnd::CodeBlock) => {
                    if let Some(finished) = code_block.take() {
                        emit_code_block(&mut out, &finished.buffer, &finished.language, mode);
                    }
                }
                _ => {}
            }
            continue;
        }

        if let Some(ref mut img) = image_buf {
            match event {
                Event::Text(text) | Event::Code(text) => img.alt_text.push_str(&text),
                Event::SoftBreak | Event::HardBreak => img.alt_text.push(' '),
                Event::End(TagEnd::Image) => {
                    if let Some(finished) = image_buf.take() {
                        emit_image(&mut out, &finished, mode);
                    }
                }
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => match mode {
                    BlogMarkdownMode::Blog => {
                        out.push_str(r#"<p class="mt-5 mb-2 leading-8 text-gray-600 text-lg">"#);
                    }
                    BlogMarkdownMode::BlogValidation => {
                        out.push_str(r#"<p class="my-2.5 text-sm leading-relaxed text-gray-600">"#);
                    }
                },
                Tag::Heading { level, .. } => {
                    heading_stack.push(level);
                    emit_heading_open(&mut out, level, mode);
                }
                Tag::BlockQuote(_) => match mode {
                    BlogMarkdownMode::Blog => {
                        out.push_str(
                            "<blockquote class=\"p-4 pt-1 pb-1 my-4 border-s-4 border-indigo-500\">\n            <div class=\"leading-8 text-gray-600\">",
                        );
                    }
                    BlogMarkdownMode::BlogValidation => {
                        out.push_str(
                            r#"<blockquote class="my-3 border-s-2 border-emerald-200 ps-3 text-sm text-gray-600">"#,
                        );
                    }
                },
                Tag::CodeBlock(kind) => {
                    let language = match kind {
                        CodeBlockKind::Fenced(info) => info.trim().to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code_block = Some(CodeBlockState {
                        language,
                        buffer: String::new(),
                    });
                }
                Tag::List(start) => {
                    let ordered = start.is_some();
                    list_stack.push(ordered);
                    emit_list_open(&mut out, start, mode);
                }
                Tag::Item => match mode {
                    BlogMarkdownMode::Blog => out.push_str(r#"<li class="leading-7">"#),
                    BlogMarkdownMode::BlogValidation => {
                        out.push_str(r#"<li class="leading-relaxed pl-1">"#);
                    }
                },
                Tag::Table(alignments) => {
                    table_stack.push(TableState {
                        alignments,
                        in_head: false,
                        in_body: false,
                        col_idx: 0,
                    });
                    match mode {
                        BlogMarkdownMode::Blog => {
                            out.push_str(
                                "<div class=\"overflow-x-auto my-8\"><table class=\"min-w-full border border-gray-200 text-sm text-left\">\n        ",
                            );
                        }
                        BlogMarkdownMode::BlogValidation => {
                            out.push_str(
                                r#"<div class="my-4 overflow-x-auto rounded-lg border border-gray-100"><table class="min-w-full text-sm text-left">"#,
                            );
                        }
                    }
                }
                Tag::TableHead => {
                    if let Some(table) = table_stack.last_mut() {
                        table.in_head = true;
                        table.col_idx = 0;
                    }
                    out.push_str("<thead>");
                    emit_table_row_open(&mut out, mode);
                }
                Tag::TableRow => {
                    if let Some(table) = table_stack.last_mut() {
                        if !table.in_body {
                            table.in_body = true;
                            out.push_str("<tbody>");
                        }
                        table.col_idx = 0;
                    }
                    emit_table_row_open(&mut out, mode);
                }
                Tag::TableCell => {
                    let (is_header, align) = if let Some(table) = table_stack.last_mut() {
                        let align = table
                            .alignments
                            .get(table.col_idx)
                            .copied()
                            .unwrap_or(Alignment::None);
                        table.col_idx += 1;
                        (table.in_head, align)
                    } else {
                        (false, Alignment::None)
                    };
                    emit_table_cell_open(&mut out, is_header, align, mode);
                }
                Tag::Strong => {
                    out.push_str(r#"<strong class="font-semibold text-gray-800">"#);
                }
                Tag::Emphasis => match mode {
                    BlogMarkdownMode::Blog => out.push_str(r#"<em class="italic text-gray-700">"#),
                    BlogMarkdownMode::BlogValidation => out.push_str(r#"<em class="italic">"#),
                },
                Tag::Strikethrough => match mode {
                    BlogMarkdownMode::Blog => {
                        out.push_str(r#"<del class="line-through text-gray-400">"#);
                    }
                    BlogMarkdownMode::BlogValidation => out.push_str("<del>"),
                },
                Tag::Link {
                    dest_url, title, ..
                } => {
                    let emitted = emit_link_open(&mut out, &dest_url, &title, mode);
                    link_stack.push(LinkState {
                        emitted_open_tag: emitted,
                    });
                }
                Tag::Image {
                    dest_url, title, ..
                } => {
                    image_buf = Some(ImageBuffer {
                        dest_url: dest_url.to_string(),
                        title: title.to_string(),
                        alt_text: String::new(),
                    });
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => out.push_str("</p>"),
                TagEnd::Heading(_) => {
                    if let Some(level) = heading_stack.pop() {
                        emit_heading_close(&mut out, level, mode);
                    }
                }
                TagEnd::BlockQuote(_) => match mode {
                    BlogMarkdownMode::Blog => out.push_str("</div>\n        </blockquote>"),
                    BlogMarkdownMode::BlogValidation => out.push_str("</blockquote>"),
                },
                TagEnd::List(_) => {
                    if let Some(ordered) = list_stack.pop() {
                        out.push_str(if ordered { "</ol>" } else { "</ul>" });
                    }
                }
                TagEnd::Item => out.push_str("</li>"),
                TagEnd::TableHead => {
                    if let Some(table) = table_stack.last_mut() {
                        table.in_head = false;
                    }
                    out.push_str("</tr></thead>");
                }
                TagEnd::TableRow => out.push_str("</tr>"),
                TagEnd::TableCell => {
                    let is_header = table_stack.last().is_some_and(|t| t.in_head);
                    out.push_str(if is_header { "</th>" } else { "</td>" });
                }
                TagEnd::Table => {
                    if let Some(table) = table_stack.pop() {
                        if table.in_body {
                            out.push_str("</tbody>");
                        }
                    }
                    match mode {
                        BlogMarkdownMode::Blog => out.push_str("\n      </table></div>"),
                        BlogMarkdownMode::BlogValidation => out.push_str("</table></div>"),
                    }
                }
                TagEnd::Strong => out.push_str("</strong>"),
                TagEnd::Emphasis => out.push_str("</em>"),
                TagEnd::Strikethrough => out.push_str("</del>"),
                TagEnd::Link => {
                    if let Some(link) = link_stack.pop() {
                        if link.emitted_open_tag {
                            out.push_str("</a>");
                        }
                    }
                }
                _ => {}
            },
            Event::Text(text) => {
                if link_stack.is_empty() {
                    emit_text_with_gfm_autolinks(&mut out, &text, mode);
                } else {
                    out.push_str(&safe_html_escape(&text));
                }
            }
            Event::Code(code) => {
                let escaped = safe_html_escape(&code);
                match mode {
                    BlogMarkdownMode::Blog => {
                        out.push_str(
                            r#"<code class="rounded-md bg-gray-100 px-1.5 py-0.5 text-sm text-pink-600">"#,
                        );
                        out.push_str(&escaped);
                        out.push_str("</code>");
                    }
                    BlogMarkdownMode::BlogValidation => {
                        out.push_str(
                            r#"<code class="rounded bg-gray-100 px-1.5 py-0.5 text-[0.8125rem] text-gray-700 font-mono break-words">"#,
                        );
                        out.push_str(&escaped);
                        out.push_str("</code>");
                    }
                }
            }
            Event::Html(raw) | Event::InlineHtml(raw) => {
                // Mirror Markdown.ts: escape raw HTML tokens to prevent XSS.
                out.push_str(&safe_html_escape(&raw));
            }
            Event::SoftBreak => out.push('\n'),
            Event::HardBreak => out.push_str("<br>"),
            Event::Rule => match mode {
                BlogMarkdownMode::Blog => {
                    out.push_str(r#"<hr class="my-12 border-t border-gray-200" />"#);
                }
                BlogMarkdownMode::BlogValidation => {
                    out.push_str(r#"<hr class="my-5 border-t border-gray-100" />"#);
                }
            },
            Event::TaskListMarker(checked) => {
                if checked {
                    out.push_str(r#"<input checked="" disabled="" type="checkbox"> "#);
                } else {
                    out.push_str(r#"<input disabled="" type="checkbox"> "#);
                }
            }
            _ => {}
        }
    }

    out
}

fn emit_heading_open(out: &mut String, level: HeadingLevel, mode: BlogMarkdownMode) {
    match mode {
        BlogMarkdownMode::Blog => match level {
            HeadingLevel::H1 => {
                out.push_str(
                    r#"<h1 class="my-5 mt-8 text-4xl font-bold tracking-tight text-gray-800">"#,
                );
            }
            HeadingLevel::H2 => {
                out.push_str(
                    r#"<h2 class="my-5  mt-8 text-3xl font-bold tracking-tight text-gray-800">"#,
                );
            }
            HeadingLevel::H3 => {
                out.push_str(
                    r#"<h3 class="my-5  mt-8 text-2xl font-bold tracking-tight text-gray-800">"#,
                );
            }
            HeadingLevel::H4 => {
                out.push_str(
                    r#"<h4 class="my-5  mt-8 text-xl font-bold tracking-tight text-gray-800">"#,
                );
            }
            HeadingLevel::H5 => {
                out.push_str(
                    r#"<h5 class="my-5  mt-8 text-lg font-bold tracking-tight text-gray-800">"#,
                );
            }
            HeadingLevel::H6 => {
                out.push_str(r#"<h6 class="my-5 tracking-tight font-bold text-gray-800">"#);
            }
        },
        BlogMarkdownMode::BlogValidation => match level {
            HeadingLevel::H1 | HeadingLevel::H2 => {
                out.push_str(
                    r#"<h3 class="mt-7 mb-3 pt-6 border-t border-gray-100 first:mt-0 first:pt-0 first:border-t-0 text-[0.7rem] font-semibold uppercase tracking-wider text-emerald-700">"#,
                );
            }
            HeadingLevel::H3 => {
                out.push_str(r#"<h4 class="mt-5 mb-1.5 text-sm font-semibold text-gray-900">"#);
            }
            HeadingLevel::H4 | HeadingLevel::H5 | HeadingLevel::H6 => {
                out.push_str(r#"<h5 class="mt-4 mb-1 text-sm font-semibold text-gray-700">"#);
            }
        },
    }
}

fn emit_heading_close(out: &mut String, level: HeadingLevel, mode: BlogMarkdownMode) {
    match mode {
        BlogMarkdownMode::Blog => match level {
            HeadingLevel::H1 => out.push_str("</h1>"),
            HeadingLevel::H2 => out.push_str("</h2>"),
            HeadingLevel::H3 => out.push_str("</h3>"),
            HeadingLevel::H4 => out.push_str("</h4>"),
            HeadingLevel::H5 => out.push_str("</h5>"),
            HeadingLevel::H6 => out.push_str("</h6>"),
        },
        BlogMarkdownMode::BlogValidation => match level {
            HeadingLevel::H1 | HeadingLevel::H2 => out.push_str("</h3>"),
            HeadingLevel::H3 => out.push_str("</h4>"),
            HeadingLevel::H4 | HeadingLevel::H5 | HeadingLevel::H6 => out.push_str("</h5>"),
        },
    }
}

fn emit_list_open(out: &mut String, start: Option<u64>, mode: BlogMarkdownMode) {
    let ordered = start.is_some();
    let tag = if ordered { "ol" } else { "ul" };
    let cls = match (mode, ordered) {
        (BlogMarkdownMode::Blog, true) => "list-decimal pl-6 my-6 space-y-2 text-gray-700",
        (BlogMarkdownMode::Blog, false) => "list-disc pl-6 my-6 space-y-2 text-gray-700",
        (BlogMarkdownMode::BlogValidation, true) => {
            "list-decimal pl-5 my-2 space-y-1.5 text-sm text-gray-600 marker:text-gray-400"
        }
        (BlogMarkdownMode::BlogValidation, false) => {
            "list-disc pl-5 my-2 space-y-1.5 text-sm text-gray-600 marker:text-gray-300"
        }
    };
    out.push('<');
    out.push_str(tag);
    if let Some(n) = start {
        if n != 1 {
            out.push_str(&format!(r#" start="{n}""#));
        }
    }
    out.push_str(r#" class=""#);
    out.push_str(cls);
    out.push_str(r#"">"#);
}

fn emit_table_row_open(out: &mut String, mode: BlogMarkdownMode) {
    match mode {
        BlogMarkdownMode::Blog => out.push_str(r#"<tr class="border-b last:border-b-0">"#),
        BlogMarkdownMode::BlogValidation => {
            out.push_str(r#"<tr class="border-b border-gray-100 last:border-b-0">"#);
        }
    }
}

fn emit_table_cell_open(
    out: &mut String,
    is_header: bool,
    align: Alignment,
    mode: BlogMarkdownMode,
) {
    let tag = if is_header { "th" } else { "td" };
    let align_cls = match align {
        Alignment::Left => " text-left",
        Alignment::Center => " text-center",
        Alignment::Right => " text-right",
        Alignment::None => "",
    };
    match mode {
        BlogMarkdownMode::Blog => {
            let weight = if is_header {
                " font-semibold bg-gray-50"
            } else {
                ""
            };
            out.push_str(&format!(
                r#"<{tag} class="px-4 py-2 border-r last:border-r-0 border-gray-200{align_cls}{weight}">"#
            ));
        }
        BlogMarkdownMode::BlogValidation => {
            let header_cls = if is_header {
                " font-semibold text-gray-900 bg-gray-50"
            } else {
                " text-gray-600"
            };
            out.push_str(&format!(
                r#"<{tag} class="px-3 py-2{align_cls}{header_cls}">"#
            ));
        }
    }
}

fn emit_code_block(out: &mut String, code: &str, language: &str, mode: BlogMarkdownMode) {
    // marked 12 trims a single trailing newline from code blocks.
    let trimmed = code.strip_suffix('\n').unwrap_or(code);
    let escaped_code = safe_html_escape(trimmed);
    let escaped_lang = safe_html_escape(language);
    match mode {
        BlogMarkdownMode::Blog => {
            out.push_str(&format!(
                r#"<pre class="language-{escaped_lang} rounded-md"><code class="language-{escaped_lang} rounded-md">{escaped_code}</code></pre>"#
            ));
        }
        BlogMarkdownMode::BlogValidation => {
            out.push_str(&format!(
                r#"<pre class="my-3 overflow-x-auto rounded-lg bg-gray-50 border border-gray-100 p-3 text-xs leading-relaxed"><code class="language-{escaped_lang} font-mono text-gray-700">{escaped_code}</code></pre>"#
            ));
        }
    }
}

fn emit_image(out: &mut String, img: &ImageBuffer, mode: BlogMarkdownMode) {
    let escaped_alt = safe_html_escape(&img.alt_text);
    match mode {
        BlogMarkdownMode::Blog => {
            let parsed_video = parse_markdown_video_url(&img.dest_url);
            if parsed_video.is_video {
                let video_src = if parsed_video.src.is_empty() {
                    None
                } else {
                    docs_safe_url(&parsed_video.src, false)
                };
                let Some(video_src) = video_src else {
                    out.push_str(&escaped_alt);
                    return;
                };
                let style_attr = parsed_video
                    .width
                    .map(|w| format!(r#" style="width:{w}px;max-width:100%;height:auto;""#))
                    .unwrap_or_default();
                let aria_label = if escaped_alt.is_empty() {
                    "Video"
                } else {
                    &escaped_alt
                };
                out.push_str(&format!(
                    r#"<figure class="my-8"><video src="{video_src}" controls playsinline preload="metadata"{style_attr} class="w-full max-h-[32rem] rounded-xl shadow-sm border border-gray-200 bg-black" aria-label="{aria_label}"></video><figcaption class="mt-2 text-center text-sm text-gray-500">{escaped_alt}</figcaption></figure>"#
                ));
                return;
            }

            let parsed_size = parse_markdown_image_size(&img.dest_url);
            let Some(safe_src) = docs_safe_url(&parsed_size.url, true) else {
                out.push_str(&escaped_alt);
                return;
            };
            let style_attr = parsed_size
                .width
                .map(|w| format!(r#" style="width:{w}px;max-width:100%;height:auto;""#))
                .unwrap_or_default();
            out.push_str(&format!(
                r#"<figure class="my-8"><img src="{safe_src}" alt="{escaped_alt}"{style_attr} class="rounded-xl shadow-sm border border-gray-200" loading="lazy"/><figcaption class="mt-2 text-center text-sm text-gray-500">{escaped_alt}</figcaption></figure>"#
            ));
        }
        BlogMarkdownMode::BlogValidation => {
            let Some(safe_src) = docs_safe_url(&img.dest_url, true) else {
                out.push_str(&escaped_alt);
                return;
            };
            let title_attr = if img.title.is_empty() {
                String::new()
            } else {
                format!(r#" title="{}""#, safe_html_escape(&img.title))
            };
            out.push_str(&format!(
                r#"<img src="{safe_src}" alt="{escaped_alt}"{title_attr}>"#
            ));
        }
    }
}

fn emit_link_open(out: &mut String, href: &str, title: &str, mode: BlogMarkdownMode) -> bool {
    if href.is_empty() {
        return false;
    }
    let Some(safe_href) = docs_safe_url(href, false) else {
        return false;
    };
    match mode {
        BlogMarkdownMode::Blog => {
            let is_internal = href.starts_with('/')
                || href.contains("oneuptime.com")
                || href.starts_with('#')
                || href.starts_with("mailto:")
                || href.starts_with("tel:");
            let title_attr = if title.is_empty() {
                String::new()
            } else {
                format!(r#" title="{}""#, safe_html_escape(title))
            };
            let external_attrs = if is_internal {
                ""
            } else {
                r#" target="_blank" rel="noopener noreferrer""#
            };
            out.push_str(&format!(
                r#"<a href="{safe_href}"{title_attr} class="{BLOG_LINK_CLASSES}"{external_attrs}>"#
            ));
        }
        BlogMarkdownMode::BlogValidation => {
            let rel = if href.starts_with("http") {
                r#" target="_blank" rel="noopener noreferrer""#
            } else {
                ""
            };
            out.push_str(&format!(
                r#"<a href="{safe_href}"{rel} class="{BLOG_VALIDATION_LINK_CLASSES}">"#
            ));
        }
    }
    true
}

/// Emits plain text, auto-linking bare GFM `http://` / `https://` URLs with the active
/// mode's link styling (matching marked 12's default GFM autolink literals).
fn emit_text_with_gfm_autolinks(out: &mut String, text: &str, mode: BlogMarkdownMode) {
    let mut cursor = 0;
    let bytes = text.as_bytes();
    while cursor < bytes.len() {
        let rest = &text[cursor..];
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let rel = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => {
                out.push_str(&safe_html_escape(rest));
                return;
            }
        };
        let start = cursor + rel;
        let boundary_ok = start == 0
            || matches!(
                bytes[start - 1],
                b' ' | b'\t' | b'\n' | b'\r' | b'(' | b'[' | b'*' | b'_' | b'~'
            );
        if !boundary_ok {
            let advance = start + 4;
            out.push_str(&safe_html_escape(&text[cursor..advance]));
            cursor = advance;
            continue;
        }
        let mut end = start;
        while end < bytes.len() && !matches!(bytes[end], b' ' | b'\t' | b'\n' | b'\r' | b'<' | b'>')
        {
            end += 1;
        }
        let mut candidate = &text[start..end];
        // Trim GFM trailing punctuation (.,;:!?) and unmatched closing parens.
        loop {
            if let Some(last) = candidate.chars().next_back() {
                if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"') {
                    candidate = &candidate[..candidate.len() - last.len_utf8()];
                    continue;
                }
                if last == ')' {
                    let opens = candidate.bytes().filter(|&b| b == b'(').count();
                    let closes = candidate.bytes().filter(|&b| b == b')').count();
                    if closes > opens {
                        candidate = &candidate[..candidate.len() - 1];
                        continue;
                    }
                }
            }
            break;
        }
        let scheme_len = if candidate.starts_with("https://") {
            8
        } else {
            7
        };
        let host_part = &candidate[scheme_len..];
        let looks_like_url = !host_part.is_empty() && host_part.contains('.');
        if !looks_like_url {
            let advance = start + scheme_len;
            out.push_str(&safe_html_escape(&text[cursor..advance]));
            cursor = advance;
            continue;
        }

        out.push_str(&safe_html_escape(&text[cursor..start]));
        if emit_link_open(out, candidate, "", mode) {
            out.push_str(&safe_html_escape(candidate));
            out.push_str("</a>");
        } else {
            out.push_str(&safe_html_escape(candidate));
        }
        cursor = start + candidate.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blog_renderer_matches_node_headings_paragraphs_and_emphasis() {
        let md = "# Title\n\n## Section\n\n### Sub\n\n#### H4\n\n##### H5\n\n###### H6\n\nHello **world** and *italics* and ~~gone~~ with `code <x>`.\n\n---";
        let html = render_blog_markdown_to_html(md);

        assert!(html.contains(
            r#"<h1 class="my-5 mt-8 text-4xl font-bold tracking-tight text-gray-800">Title</h1>"#
        ));
        assert!(html.contains(
            r#"<h2 class="my-5  mt-8 text-3xl font-bold tracking-tight text-gray-800">Section</h2>"#
        ));
        assert!(html.contains(
            r#"<h3 class="my-5  mt-8 text-2xl font-bold tracking-tight text-gray-800">Sub</h3>"#
        ));
        assert!(html.contains(
            r#"<h4 class="my-5  mt-8 text-xl font-bold tracking-tight text-gray-800">H4</h4>"#
        ));
        assert!(html.contains(
            r#"<h5 class="my-5  mt-8 text-lg font-bold tracking-tight text-gray-800">H5</h5>"#
        ));
        assert!(html.contains(r#"<h6 class="my-5 tracking-tight font-bold text-gray-800">H6</h6>"#));
        assert!(html.contains(
            r#"<p class="mt-5 mb-2 leading-8 text-gray-600 text-lg">Hello <strong class="font-semibold text-gray-800">world</strong> and <em class="italic text-gray-700">italics</em> and <del class="line-through text-gray-400">gone</del> with <code class="rounded-md bg-gray-100 px-1.5 py-0.5 text-sm text-pink-600">code &lt;x&gt;</code>.</p>"#
        ));
        assert!(html.contains(r#"<hr class="my-12 border-t border-gray-200" />"#));
    }

    #[test]
    fn blog_renderer_matches_node_blockquote_code_lists_and_tables() {
        let md = "> Quoted line\n\n```rust\nfn main() { println!(\"<hi>\"); }\n```\n\n- one\n- two\n\n3. third\n4. fourth\n\n| Col A | Col B |\n| :--- | ---: |\n| v1 | v2 |";
        let html = render_blog_markdown_to_html(md);

        assert!(html.contains(
            "<blockquote class=\"p-4 pt-1 pb-1 my-4 border-s-4 border-indigo-500\">\n            <div class=\"leading-8 text-gray-600\"><p class=\"mt-5 mb-2 leading-8 text-gray-600 text-lg\">Quoted line</p></div>\n        </blockquote>"
        ));
        assert!(html.contains(
            r#"<pre class="language-rust rounded-md"><code class="language-rust rounded-md">fn main() { println!(&quot;&lt;hi&gt;&quot;); }</code></pre>"#
        ));
        assert!(html.contains(
            r#"<ul class="list-disc pl-6 my-6 space-y-2 text-gray-700"><li class="leading-7">one</li><li class="leading-7">two</li></ul>"#
        ));
        assert!(html.contains(
            r#"<ol start="3" class="list-decimal pl-6 my-6 space-y-2 text-gray-700"><li class="leading-7">third</li><li class="leading-7">fourth</li></ol>"#
        ));
        assert!(html.contains(
            r#"<div class="overflow-x-auto my-8"><table class="min-w-full border border-gray-200 text-sm text-left">"#
        ));
        assert!(html.contains(
            r#"<th class="px-4 py-2 border-r last:border-r-0 border-gray-200 text-left font-semibold bg-gray-50">Col A</th>"#
        ));
        assert!(html.contains(
            r#"<th class="px-4 py-2 border-r last:border-r-0 border-gray-200 text-right font-semibold bg-gray-50">Col B</th>"#
        ));
        assert!(html.contains(
            r#"<td class="px-4 py-2 border-r last:border-r-0 border-gray-200 text-left">v1</td>"#
        ));
        assert!(html.contains(
            r#"<td class="px-4 py-2 border-r last:border-r-0 border-gray-200 text-right">v2</td>"#
        ));
    }

    #[test]
    fn blog_renderer_handles_images_resized_images_videos_and_links() {
        let md = concat!(
            "![Architecture diagram](/blog/arch.png#width=480)\n\n",
            "![Walkthrough demo](https://cdn.example.com/demo.mp4#width=640)\n\n",
            "![Bad video](javascript:alert(1)#video)\n\n",
            "[Docs](/docs/intro \"Docs Title\") and ",
            "[Site](https://oneuptime.com/blog) and ",
            "[Anchor](#top) and ",
            "[Email](mailto:hi@oneuptime.com) and ",
            "[External](https://example.org/post) and ",
            "[XSS](javascript:alert(1))\n\n",
            "Visit https://example.org/bare."
        );
        let html = render_blog_markdown_to_html(md);

        assert!(html.contains(
            r#"<figure class="my-8"><img src="/blog/arch.png" alt="Architecture diagram" style="width:480px;max-width:100%;height:auto;" class="rounded-xl shadow-sm border border-gray-200" loading="lazy"/><figcaption class="mt-2 text-center text-sm text-gray-500">Architecture diagram</figcaption></figure>"#
        ));
        assert!(html.contains(
            r#"<figure class="my-8"><video src="https://cdn.example.com/demo.mp4" controls playsinline preload="metadata" style="width:640px;max-width:100%;height:auto;" class="w-full max-h-[32rem] rounded-xl shadow-sm border border-gray-200 bg-black" aria-label="Walkthrough demo"></video><figcaption class="mt-2 text-center text-sm text-gray-500">Walkthrough demo</figcaption></figure>"#
        ));
        assert!(!html.contains("javascript:alert(1)"));
        assert!(html.contains("Bad video"));
        // Internal links have no target="_blank"
        assert!(html.contains(&format!(
            r#"<a href="/docs/intro" title="Docs Title" class="{BLOG_LINK_CLASSES}">Docs</a>"#
        )));
        assert!(html.contains(&format!(
            r#"<a href="https://oneuptime.com/blog" class="{BLOG_LINK_CLASSES}">Site</a>"#
        )));
        assert!(html.contains(&format!(
            r##"<a href="#top" class="{BLOG_LINK_CLASSES}">Anchor</a>"##
        )));
        assert!(html.contains(&format!(
            r#"<a href="mailto:hi@oneuptime.com" class="{BLOG_LINK_CLASSES}">Email</a>"#
        )));
        // External links open in a new tab with rel="noopener noreferrer"
        assert!(html.contains(&format!(
            r#"<a href="https://example.org/post" class="{BLOG_LINK_CLASSES}" target="_blank" rel="noopener noreferrer">External</a>"#
        )));
        // Bare GFM URL autolinked without swallowing trailing period
        assert!(html.contains(&format!(
            r#"Visit <a href="https://example.org/bare" class="{BLOG_LINK_CLASSES}" target="_blank" rel="noopener noreferrer">https://example.org/bare</a>."#
        )));
    }

    #[test]
    fn blog_renderer_escapes_raw_html_to_prevent_xss() {
        let md = "Safe text\n\n<script>alert('xss')</script>\n\nInline <img src=x onerror=alert(1)> end.";
        let html = render_blog_markdown_to_html(md);

        assert!(!html.contains("<script>"));
        assert!(!html.contains("<img src=x"));
        assert!(html.contains("&lt;script&gt;alert(&#39;xss&#39;)&lt;/script&gt;"));
        assert!(html.contains("&lt;img src=x onerror=alert(1)&gt;"));
    }

    #[test]
    fn blog_validation_renderer_matches_node_compact_classes() {
        let md = concat!(
            "## Checks Passed\n\n",
            "### Detail\n\n",
            "#### Sub-detail\n\n",
            "Verified **all** *commands* using `kubectl get pods`.\n\n",
            "> Note here\n\n",
            "- first\n- second\n\n",
            "```bash\necho ok\n```\n\n",
            "| Check | Result |\n| --- | :---: |\n| Build | Pass |\n\n",
            "[Report](https://example.org/report) and [Local](/status)\n\n",
            "---"
        );
        let html = render_blog_validation_markdown_to_html(md);

        assert!(html.contains(
            r#"<h3 class="mt-7 mb-3 pt-6 border-t border-gray-100 first:mt-0 first:pt-0 first:border-t-0 text-[0.7rem] font-semibold uppercase tracking-wider text-emerald-700">Checks Passed</h3>"#
        ));
        assert!(html.contains(
            r#"<h4 class="mt-5 mb-1.5 text-sm font-semibold text-gray-900">Detail</h4>"#
        ));
        assert!(html.contains(
            r#"<h5 class="mt-4 mb-1 text-sm font-semibold text-gray-700">Sub-detail</h5>"#
        ));
        assert!(html.contains(
            r#"<p class="my-2.5 text-sm leading-relaxed text-gray-600">Verified <strong class="font-semibold text-gray-800">all</strong> <em class="italic">commands</em> using <code class="rounded bg-gray-100 px-1.5 py-0.5 text-[0.8125rem] text-gray-700 font-mono break-words">kubectl get pods</code>.</p>"#
        ));
        assert!(html.contains(
            r#"<blockquote class="my-3 border-s-2 border-emerald-200 ps-3 text-sm text-gray-600">"#
        ));
        assert!(html.contains(
            r#"<ul class="list-disc pl-5 my-2 space-y-1.5 text-sm text-gray-600 marker:text-gray-300"><li class="leading-relaxed pl-1">first</li><li class="leading-relaxed pl-1">second</li></ul>"#
        ));
        assert!(html.contains(
            r#"<pre class="my-3 overflow-x-auto rounded-lg bg-gray-50 border border-gray-100 p-3 text-xs leading-relaxed"><code class="language-bash font-mono text-gray-700">echo ok</code></pre>"#
        ));
        assert!(html.contains(
            r#"<div class="my-4 overflow-x-auto rounded-lg border border-gray-100"><table class="min-w-full text-sm text-left"><thead><tr class="border-b border-gray-100 last:border-b-0"><th class="px-3 py-2 font-semibold text-gray-900 bg-gray-50">Check</th><th class="px-3 py-2 text-center font-semibold text-gray-900 bg-gray-50">Result</th></tr></thead><tbody><tr class="border-b border-gray-100 last:border-b-0"><td class="px-3 py-2 text-gray-600">Build</td><td class="px-3 py-2 text-center text-gray-600">Pass</td></tr></tbody></table></div>"#
        ));
        assert!(html.contains(&format!(
            r#"<a href="https://example.org/report" target="_blank" rel="noopener noreferrer" class="{BLOG_VALIDATION_LINK_CLASSES}">Report</a>"#
        )));
        assert!(html.contains(&format!(
            r#"<a href="/status" class="{BLOG_VALIDATION_LINK_CLASSES}">Local</a>"#
        )));
        assert!(html.contains(r#"<hr class="my-5 border-t border-gray-100" />"#));
    }

    #[test]
    fn blog_and_validation_renderers_cover_formatting_media_and_autolink_edge_cases() {
        // docs_safe_url escapes &, ", <, > and rejects non-image data: and vbscript: URLs.
        assert_eq!(
            docs_safe_url("https://example.org/?a=1&b=\"<x>\"", false).as_deref(),
            Some("https://example.org/?a=1&amp;b=%22%3Cx%3E%22")
        );
        assert!(docs_safe_url("vbscript:msgbox(1)", false).is_none());
        assert!(docs_safe_url("data:text/html,<script>", true).is_none());
        assert!(docs_safe_url("data:image/png;base64,AA==", true).is_some());

        // Blog mode: indented code block, soft & hard breaks, tasklist (checked & unchecked),
        // multi-line image alt, unsafe image, empty-src video, empty-alt video, empty href link,
        // and GFM autolink edge cases (http before https, non-boundary, parens, no-dot, punctuation).
        let blog_md = concat!(
            "    indented_code()\n\n",
            "line one\nline two  \nline three\n\n",
            "- [x] done\n- [ ] pending\n\n",
            "![alt line 1\nalt line 2](/img/a.png)\n\n",
            "![Unsafe img](javascript:alert(1))\n\n",
            "![Empty video](#video)\n\n",
            "![](https://cdn.example.com/clip.mp4)\n\n",
            "[EmptyHref]() and [Inside](https://example.org/in)\n\n",
            "Links: http://a.example.org and https://b.example.org, ",
            "prefixedhttp://nope.example.org, ",
            "(https://example.org/fn(arg)), ",
            "http://localhost/path and http://plain.example.org/p? and https://dot.example.org/q!"
        );
        let blog_html = render_blog_markdown_to_html(blog_md);
        assert!(blog_html.contains(
            r#"<pre class="language- rounded-md"><code class="language- rounded-md">indented_code()</code></pre>"#
        ));
        assert!(blog_html.contains("line one\nline two<br>line three"));
        assert!(blog_html.contains(r#"<input checked="" disabled="" type="checkbox"> done"#));
        assert!(blog_html.contains(r#"<input disabled="" type="checkbox"> pending"#));
        assert!(blog_html.contains(r#"alt="alt line 1 alt line 2""#));
        assert!(blog_html.contains("Unsafe img"));
        assert!(!blog_html.contains("javascript:alert(1)"));
        assert!(blog_html.contains("Empty video"));
        assert!(blog_html.contains(r#"aria-label="Video""#));
        assert!(blog_html.contains("EmptyHref"));
        assert!(blog_html.contains(r#"href="http://a.example.org""#));
        assert!(blog_html.contains(r#"href="https://b.example.org""#));
        assert!(blog_html.contains("prefixedhttp://nope.example.org"));
        assert!(blog_html.contains(r#"(<a href="https://example.org/fn(arg)""#));
        assert!(blog_html.contains("http://localhost/path"));
        assert!(blog_html.contains(r#"href="http://plain.example.org/p""#));
        assert!(blog_html.contains(r#"href="https://dot.example.org/q""#));

        // BlogValidation mode: strikethrough, ordered list with custom start, images (plain, titled, unsafe).
        let val_md = concat!(
            "Old ~~removed~~ text.\n\n",
            "2. step two\n3. step three\n\n",
            "![Snap](/snap.png \"Snapshot Title\")\n\n",
            "![Plain](/plain.png)\n\n",
            "![Blocked](javascript:alert(1))\n"
        );
        let val_html = render_blog_validation_markdown_to_html(val_md);
        assert!(val_html.contains("<del>removed</del>"));
        assert!(val_html.contains(r#"<ol start="2" class="list-decimal pl-5 my-2 space-y-1.5 text-sm text-gray-600 marker:text-gray-400">"#));
        assert!(val_html.contains(r#"<img src="/snap.png" alt="Snap" title="Snapshot Title">"#));
        assert!(val_html.contains(r#"<img src="/plain.png" alt="Plain">"#));
        assert!(val_html.contains("Blocked"));
        assert!(!val_html.contains("javascript:alert(1)"));
    }
}

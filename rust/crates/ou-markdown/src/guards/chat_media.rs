use super::*;

// ============================================================================
// 4. ChatInlineImages
// ============================================================================

/// Placeholder text shown when an inline image with no alt text cannot be rendered.
pub const CHAT_IMAGE_PLACEHOLDER: &str = "[image]";

/// Extracted inline raster image piece for chat surfaces (Slack / Teams).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatInlineImage {
    /// Validated raster image payload.
    pub image: InlineImageDataUri,
    /// Alt text as plain text (empty if none).
    pub alt_text: String,
    /// Fallback Markdown if the chat surface cannot display the image.
    pub fallback_markdown: String,
}

/// Ordered piece returned by [`ChatInlineImages::split`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatMarkdownPiece {
    /// Non-empty Markdown text segment.
    Markdown(String),
    /// Inline raster image extracted from Markdown.
    Image(ChatInlineImage),
}

/// Result of splitting Markdown for chat delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMarkdownSplit {
    /// Ordered sequence of text and inline image pieces.
    pub pieces: Vec<ChatMarkdownPiece>,
    /// Preserved non-`data:` link reference definitions (one per line).
    pub link_definitions_markdown: String,
}

pub(super) fn to_chat_text(text: &str) -> String {
    let mut escaped = escape_markdown_inline(text);
    // Also escape `~` and `=` and leading ordered-list numbers (`1.`).
    let mut out = String::with_capacity(escaped.len());
    for ch in escaped.chars() {
        if ch == '~' || ch == '=' {
            out.push('\\');
        }
        out.push(ch);
    }
    escaped = out;
    let digits = escaped
        .bytes()
        .take(10)
        .take_while(u8::is_ascii_digit)
        .count();
    if (1..=9).contains(&digits) && matches!(escaped.as_bytes().get(digits), Some(b'.' | b')')) {
        escaped.insert(digits, '\\');
    }
    escaped
}

pub(super) fn contains_ascii_case_insensitive(haystack: &str, needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

#[derive(Debug, Clone)]
pub(super) struct DataUse {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) is_image: bool,
    pub(super) alt_or_text: String,
    pub(super) url: String,
    pub(super) image: Option<InlineImageDataUri>,
    pub(super) standalone_line: Option<(usize, usize)>,
}

struct FencesAndDefinitions {
    line_starts: Vec<(usize, usize)>,
    fenced_ranges: Vec<(usize, usize)>,
    definition_ranges: Vec<(usize, usize)>,
    data_defs: Vec<DataUse>,
    non_data_def_ranges: Vec<(usize, usize)>,
    non_data_defs: Vec<String>,
}

fn collect_fences_and_definitions(markdown: &str) -> FencesAndDefinitions {
    let bytes = markdown.as_bytes();
    let mut data_defs = Vec::new();
    let mut non_data_def_ranges = Vec::new();
    let mut non_data_defs = Vec::new();
    // Every link reference definition, in order: what it holds is no inline
    // content, as Node reads it.
    let mut definition_ranges: Vec<(usize, usize)> = Vec::new();
    let mut fenced_ranges: Vec<(usize, usize)> = Vec::new();
    let mut line_starts: Vec<(usize, usize)> = Vec::new();
    let mut s = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            line_starts.push((s, idx));
            s = idx + 1;
        }
    }
    line_starts.push((s, bytes.len()));

    let mut open_fence: Option<(u8, usize, usize)> = None;
    for &(ls, le) in &line_starts {
        let raw = markdown[ls..le]
            .strip_suffix('\r')
            .unwrap_or(&markdown[ls..le]);
        let rb = raw.as_bytes();
        let ind = rb.iter().take(4).take_while(|&&b| b == b' ').count();
        if let Some((fch, flen, block_start)) = open_fence {
            if ind <= 3 {
                let mut e = ind;
                while e < rb.len() && rb[e] == fch {
                    e += 1;
                }
                if e - ind >= flen && raw[e..].bytes().all(|b| b == b' ' || b == b'\t') {
                    fenced_ranges.push((block_start, le));
                    open_fence = None;
                }
            }
            continue;
        }
        if ind <= 3 && rb.get(ind).is_some_and(|&b| b == b'`' || b == b'~') {
            let fch = rb[ind];
            let mut e = ind;
            while e < rb.len() && rb[e] == fch {
                e += 1;
            }
            if e - ind >= 3 && (fch == b'~' || !raw[e..].contains('`')) {
                open_fence = Some((fch, e - ind, ls));
                continue;
            }
        }

        // Check link reference definition `[label]: url`. Like Node's, it runs
        // from its `[` to the end of its line, without the line ending.
        let trimmed = raw.trim_start_matches([' ', '\t']);
        let (def_start, def_end) = (ls + raw.len() - trimmed.len(), ls + raw.len());
        if let Some(after_bracket) = trimmed.strip_prefix('[') {
            if let Some(close) = after_bracket.find("]:") {
                let label = &after_bracket[..close];
                let dest = after_bracket[close + 2..].trim();
                let dest_word = dest.split_whitespace().next().unwrap_or("");
                // A definition needs a label and an address.
                if label.is_empty() || dest_word.is_empty() {
                    continue;
                }
                definition_ranges.push((def_start, def_end));
                if dest_word.len() >= 5 && dest_word.as_bytes()[..5].eq_ignore_ascii_case(b"data:")
                {
                    data_defs.push(DataUse {
                        start: def_start,
                        end: def_end,
                        is_image: false,
                        alt_or_text: String::new(),
                        url: dest_word.to_owned(),
                        image: None,
                        standalone_line: None,
                    });
                } else {
                    non_data_def_ranges.push((def_start, def_end));
                    non_data_defs.push(format!("[{label}]: {dest_word}"));
                }
            }
        }
    }
    if let Some((_, _, block_start)) = open_fence {
        fenced_ranges.push((block_start, bytes.len()));
    }

    FencesAndDefinitions {
        line_starts,
        fenced_ranges,
        definition_ranges,
        data_defs,
        non_data_def_ranges,
        non_data_defs,
    }
}

fn parse_inline_data_link(
    markdown: &str,
    bytes: &[u8],
    i: usize,
    line_starts: &[(usize, usize)],
) -> Option<DataUse> {
    let (is_image, open_bracket) = if bytes[i] == b'!' && bytes.get(i + 1) == Some(&b'[') {
        (true, i + 1)
    } else if bytes[i] == b'[' {
        (false, i)
    } else {
        return None;
    };

    // Find matching `]` on same paragraph.
    let mut depth = 1usize;
    let mut cur = open_bracket + 1;
    let mut close_bracket = None;
    while cur < bytes.len() {
        if bytes[cur] == b'\\' && cur + 1 < bytes.len() {
            cur += 2;
            continue;
        }
        if bytes[cur] == b'\n' && bytes.get(cur + 1) == Some(&b'\n') {
            break;
        }
        if bytes[cur] == b'[' {
            depth += 1;
        } else if bytes[cur] == b']' {
            depth -= 1;
            if depth == 0 {
                close_bracket = Some(cur);
                break;
            }
        }
        cur += 1;
    }

    let cb = close_bracket?;
    if bytes.get(cb + 1) != Some(&b'(') {
        return None;
    }
    let mut url_start = cb + 2;
    while url_start < bytes.len() && (bytes[url_start] == b' ' || bytes[url_start] == b'\t') {
        url_start += 1;
    }
    let angle = bytes.get(url_start) == Some(&b'<');
    if angle {
        url_start += 1;
    }
    if url_start + 5 > bytes.len()
        || !bytes[url_start..url_start + 5].eq_ignore_ascii_case(b"data:")
    {
        return None;
    }
    let mut cur_u = url_start;
    let mut paren_depth = 0usize;
    let mut close_paren = None;
    let mut url_end = None;
    while cur_u < bytes.len() {
        let b = bytes[cur_u];
        if angle && b == b'>' {
            url_end = Some(cur_u);
            cur_u += 1;
            while cur_u < bytes.len() && bytes[cur_u] != b')' && bytes[cur_u] != b'\n' {
                cur_u += 1;
            }
            if bytes.get(cur_u) == Some(&b')') {
                close_paren = Some(cur_u);
            }
            break;
        }
        if !angle {
            if b == b' ' || b == b'\t' {
                if url_end.is_none() {
                    url_end = Some(cur_u);
                }
            } else if b == b'(' {
                paren_depth += 1;
            } else if b == b')' {
                if paren_depth == 0 {
                    if url_end.is_none() {
                        url_end = Some(cur_u);
                    }
                    close_paren = Some(cur_u);
                    break;
                }
                paren_depth -= 1;
            } else if b == b'\n' {
                break;
            }
        }
        cur_u += 1;
    }

    let (ue, cp) = (url_end?, close_paren?);
    let url_str = &markdown[url_start..ue];
    let alt_text = &markdown[open_bracket + 1..cb];
    let parsed_img = if is_image {
        parse_inline_image_data_uri(url_str)
    } else {
        None
    };

    // Check if this image stands alone on its line (only spaces/tabs around it).
    let line_idx = line_starts
        .partition_point(|&(_, le)| le < i)
        .min(line_starts.len().saturating_sub(1));
    let (ls, le) = line_starts[line_idx];
    let standalone_line = if is_image
        && parsed_img.is_some()
        && cp < le
        && markdown[ls..i].bytes().all(|b| b == b' ' || b == b'\t')
        && markdown[cp + 1..le]
            .strip_suffix('\r')
            .unwrap_or(&markdown[cp + 1..le])
            .bytes()
            .all(|b| b == b' ' || b == b'\t')
    {
        Some((ls, (le + 1).min(bytes.len())))
    } else {
        None
    };

    Some(DataUse {
        start: i,
        end: cp + 1,
        is_image,
        alt_or_text: alt_text.to_owned(),
        url: url_str.to_owned(),
        image: parsed_img,
        standalone_line,
    })
}

/// Linear scanner finding inline `![alt](data:...)`, `[text](data:...)`, and
/// `<data:image/...>` outside fenced code blocks and inline code spans.
pub(super) fn scan_data_url_uses(
    markdown: &str,
) -> (Vec<DataUse>, Vec<(usize, usize)>, Vec<String>) {
    let mut uses = Vec::new();
    let bytes = markdown.as_bytes();
    let scanned = collect_fences_and_definitions(markdown);

    let in_fenced = |pos: usize| -> bool {
        let idx = scanned.fenced_ranges.partition_point(|&(_, e)| e <= pos);
        scanned
            .fenced_ranges
            .get(idx)
            .is_some_and(|&(st, en)| pos >= st && pos < en)
    };

    let definition_end = |pos: usize| -> Option<usize> {
        let idx = scanned
            .definition_ranges
            .partition_point(|&(_, e)| e <= pos);
        scanned
            .definition_ranges
            .get(idx)
            .filter(|&&(st, _)| pos >= st)
            .map(|&(_, en)| en)
    };

    let mut i = 0usize;
    while i < bytes.len() {
        if in_fenced(i) {
            i += 1;
            continue;
        }
        if let Some(end) = definition_end(i) {
            i = end;
            continue;
        }
        // Skip inline code spans.
        if bytes[i] == b'`' {
            let mut run = 0;
            while i + run < bytes.len() && bytes[i + run] == b'`' {
                run += 1;
            }
            let mut j = i + run;
            let mut closed = None;
            while j < bytes.len() {
                if bytes[j] == b'`' {
                    let mut r2 = 0;
                    while j + r2 < bytes.len() && bytes[j + r2] == b'`' {
                        r2 += 1;
                    }
                    if r2 == run {
                        closed = Some(j + r2);
                        break;
                    }
                    j += r2;
                } else {
                    j += 1;
                }
            }
            i = closed.unwrap_or(i + run);
            continue;
        }
        // Check `<data:image/...>` autolink.
        if bytes[i] == b'<'
            && i + 12 <= bytes.len()
            && bytes[i + 1..i + 12].eq_ignore_ascii_case(b"data:image/")
        {
            if let Some(rel_gt) = markdown[i + 1..].find('>') {
                let end = i + 1 + rel_gt + 1;
                let url = &markdown[i + 1..i + 1 + rel_gt];
                if !url.contains('\n') {
                    uses.push(DataUse {
                        start: i,
                        end,
                        is_image: false,
                        alt_or_text: CHAT_IMAGE_PLACEHOLDER.to_owned(),
                        url: url.to_owned(),
                        image: None,
                        standalone_line: None,
                    });
                    i = end;
                    continue;
                }
            }
        }
        if let Some(found) = parse_inline_data_link(markdown, bytes, i, &scanned.line_starts) {
            let next = found.end;
            uses.push(found);
            i = next;
            continue;
        }
        i += 1;
    }

    // A definition inside a link's text is that text: in Node it cannot
    // interrupt the paragraph. The inline uses were found in order.
    let inside_inline_use = |pos: usize| {
        let idx = uses.partition_point(|u: &DataUse| u.start <= pos);
        idx > 0 && pos < uses[idx - 1].end
    };
    let data_defs: Vec<DataUse> = scanned
        .data_defs
        .into_iter()
        .filter(|d| !inside_inline_use(d.start))
        .collect();
    let (def_ranges, defs): (Vec<(usize, usize)>, Vec<String>) = scanned
        .non_data_def_ranges
        .into_iter()
        .zip(scanned.non_data_defs)
        .filter(|&((start, _), _)| !inside_inline_use(start))
        .unzip();
    uses.extend(data_defs);
    uses.sort_by_key(|u| u.start);
    (uses, def_ranges, defs)
}

/// Inline `data:` image extractor and sanitizer for Slack and Microsoft Teams.
#[derive(Debug)]
pub struct ChatInlineImages;

impl ChatInlineImages {
    /// Fast check for whether `markdown` may contain any `data:` URI.
    pub fn may_have_inline_images(markdown: &str) -> bool {
        contains_ascii_case_insensitive(markdown, b"data:")
    }

    /// Replaces every `data:` image with its escaped alt text (or `\[image\]`
    /// for raster images without alt text) and strips non-raster `data:` links/definitions.
    pub fn to_text(markdown: &str) -> String {
        if !Self::may_have_inline_images(markdown) {
            return markdown.to_owned();
        }
        let (uses, _, _) = scan_data_url_uses(markdown);
        if uses.is_empty() {
            return markdown.to_owned();
        }
        let placeholder_md = escape_markdown_inline(CHAT_IMAGE_PLACEHOLDER);
        let mut out = String::with_capacity(markdown.len().min(64 * 1024));
        let mut cursor = 0usize;
        // The uses do not overlap: a use is not looked for inside another,
        // nor inside a definition.
        for u in uses {
            out.push_str(&markdown[cursor..u.start]);
            let replacement = if u.is_image {
                let escaped_alt = to_chat_text(&u.alt_or_text);
                if !escaped_alt.is_empty() {
                    escaped_alt
                } else if u.image.is_some() {
                    placeholder_md.clone()
                } else {
                    String::new()
                }
            } else if u.alt_or_text == CHAT_IMAGE_PLACEHOLDER
                && u.url.len() >= 11
                && u.url.as_bytes()[..11].eq_ignore_ascii_case(b"data:image/")
            {
                placeholder_md.clone()
            } else {
                to_chat_text(&u.alt_or_text)
            };
            out.push_str(&replacement);
            cursor = u.end;
        }
        out.push_str(&markdown[cursor..]);
        out
    }

    /// Splits Markdown into ordered text pieces and standalone/post-block inline
    /// raster image pieces, separating non-`data:` link definitions.
    pub fn split(markdown: &str) -> ChatMarkdownSplit {
        if !Self::may_have_inline_images(markdown) {
            let trimmed = markdown.trim_start_matches(['\r', '\n']);
            let pieces = if trimmed.trim().is_empty() {
                Vec::new()
            } else {
                vec![ChatMarkdownPiece::Markdown(trimmed.to_owned())]
            };
            return ChatMarkdownSplit {
                pieces,
                link_definitions_markdown: String::new(),
            };
        }

        let (uses, def_ranges, non_data_defs) = scan_data_url_uses(markdown);
        let has_raster = uses.iter().any(|u| u.image.is_some());
        if !has_raster {
            let txt = Self::to_text(markdown);
            let trimmed = txt.trim_start_matches(['\r', '\n']);
            let pieces = if trimmed.trim().is_empty() {
                Vec::new()
            } else {
                vec![ChatMarkdownPiece::Markdown(trimmed.to_owned())]
            };
            return ChatMarkdownSplit {
                pieces,
                link_definitions_markdown: String::new(),
            };
        }

        let placeholder_md = escape_markdown_inline(CHAT_IMAGE_PLACEHOLDER);
        let mut pieces: Vec<ChatMarkdownPiece> = Vec::new();
        let mut pending_text = String::new();
        let mut deferred_images: Vec<ChatInlineImage> = Vec::new();
        let mut cursor = 0usize;

        // A text piece is pushed only before an image piece and at the end, so
        // it never follows another text piece. Taking blank lines off the start
        // and line breaks off the end leaves whatever is not white space.
        let push_text_piece = |pieces: &mut Vec<ChatMarkdownPiece>, buf: &mut String| {
            let text = std::mem::take(buf);
            if text.trim().is_empty() {
                return;
            }
            let cleaned = strip_leading_blank_lines(&text).trim_end_matches(['\r', '\n']);
            pieces.push(ChatMarkdownPiece::Markdown(cleaned.to_owned()));
        };

        let mut def_idx = 0usize;
        // Each definition lies inside one of the slices between the uses and
        // the image lines: none is inside a use or on an image's line.
        let append_slice_without_defs =
            |buf: &mut String, start: usize, end: usize, def_idx: &mut usize| {
                let mut pos = start;
                while let Some(&(ds, de)) = def_ranges.get(*def_idx).filter(|&&(ds, _)| ds < end) {
                    buf.push_str(&markdown[pos..ds]);
                    pos = de;
                    *def_idx += 1;
                }
                buf.push_str(&markdown[pos..end]);
            };

        for u in uses {
            if let (Some(img), Some((ls, le))) = (&u.image, u.standalone_line) {
                append_slice_without_defs(&mut pending_text, cursor, ls, &mut def_idx);
                push_text_piece(&mut pieces, &mut pending_text);
                for d_img in deferred_images.drain(..) {
                    pieces.push(ChatMarkdownPiece::Image(d_img));
                }
                let fallback = {
                    let esc = to_chat_text(&u.alt_or_text);
                    if esc.is_empty() {
                        placeholder_md.clone()
                    } else {
                        esc
                    }
                };
                pieces.push(ChatMarkdownPiece::Image(ChatInlineImage {
                    image: img.clone(),
                    alt_text: u.alt_or_text,
                    fallback_markdown: fallback,
                }));
                cursor = le;
                continue;
            }

            append_slice_without_defs(&mut pending_text, cursor, u.start, &mut def_idx);
            if u.is_image {
                let esc = to_chat_text(&u.alt_or_text);
                if let Some(img) = u.image {
                    let fallback = if esc.is_empty() {
                        placeholder_md.clone()
                    } else {
                        esc
                    };
                    pending_text.push_str(&fallback);
                    deferred_images.push(ChatInlineImage {
                        image: img,
                        alt_text: u.alt_or_text,
                        fallback_markdown: String::new(),
                    });
                } else {
                    pending_text.push_str(&esc);
                }
            } else if u.alt_or_text == CHAT_IMAGE_PLACEHOLDER
                && u.url.len() >= 11
                && u.url.as_bytes()[..11].eq_ignore_ascii_case(b"data:image/")
            {
                pending_text.push_str(&placeholder_md);
            } else {
                pending_text.push_str(&to_chat_text(&u.alt_or_text));
            }
            cursor = u.end;
        }

        append_slice_without_defs(&mut pending_text, cursor, markdown.len(), &mut def_idx);
        push_text_piece(&mut pieces, &mut pending_text);
        for d_img in deferred_images {
            pieces.push(ChatMarkdownPiece::Image(d_img));
        }

        ChatMarkdownSplit {
            pieces,
            link_definitions_markdown: non_data_defs.join("\n"),
        }
    }
}

pub(super) fn strip_leading_blank_lines(s: &str) -> &str {
    let mut rest = s;
    loop {
        let Some(nl) = rest.find('\n') else {
            return rest;
        };
        let line = rest[..nl].strip_suffix('\r').unwrap_or(&rest[..nl]);
        if line.bytes().all(|b| b == b' ' || b == b'\t') {
            rest = &rest[nl + 1..];
        } else {
            return rest;
        }
    }
}

// ============================================================================
// 5. MarkdownImageSize (#width=24..4096) & MarkdownVideo (#video / extensions)
// ============================================================================

/// Minimum permitted `#width=<px>` value.
pub const MIN_MARKDOWN_IMAGE_WIDTH_PX: u32 = 24;
/// Minimum interactive resize handle width.
pub const MIN_INTERACTIVE_IMAGE_WIDTH_PX: u32 = 48;
/// Maximum permitted `#width=<px>` value.
pub const MAX_MARKDOWN_IMAGE_WIDTH_PX: u32 = 4096;

/// Parsed result of [`parse_markdown_image_size`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMarkdownImageSize {
    /// URL with `#width=...` removed (preserving unrelated fragments).
    pub url: String,
    /// Validated width in `24..=4096`, if present.
    pub width: Option<u32>,
}

/// Parses a `#width` integer string in `24..=4096`.
pub fn parse_markdown_image_width(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 5 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // At most five digits: the number always fits.
    let val = trimmed
        .bytes()
        .fold(0u32, |val, digit| val * 10 + u32::from(digit - b'0'));
    if (MIN_MARKDOWN_IMAGE_WIDTH_PX..=MAX_MARKDOWN_IMAGE_WIDTH_PX).contains(&val) {
        Some(val)
    } else {
        None
    }
}

/// Clamps a pixel width into `24..=4096` (or custom sub-bounds).
pub fn clamp_markdown_image_width(width: f64, min: Option<u32>, max: Option<u32>) -> u32 {
    let lo = min
        .unwrap_or(MIN_MARKDOWN_IMAGE_WIDTH_PX)
        .max(MIN_MARKDOWN_IMAGE_WIDTH_PX);
    // Node: Math.min(MAX, Math.max(min, max)) - the maximum wins over a
    // minimum above it.
    let hi = max
        .unwrap_or(MAX_MARKDOWN_IMAGE_WIDTH_PX)
        .max(lo)
        .min(MAX_MARKDOWN_IMAGE_WIDTH_PX);
    if !width.is_finite() {
        return lo;
    }
    // Node: Math.min(max, Math.max(min, Math.round(width))).
    width.round().max(f64::from(lo)).min(f64::from(hi)) as u32
}

/// Extracts `#width=24..4096` from a Markdown image URL while preserving other fragment params.
pub fn parse_markdown_image_size(raw_url: &str) -> ParsedMarkdownImageSize {
    if raw_url.is_empty() {
        return ParsedMarkdownImageSize {
            url: String::new(),
            width: None,
        };
    }
    let Some(hash_idx) = raw_url.find('#') else {
        return ParsedMarkdownImageSize {
            url: raw_url.to_owned(),
            width: None,
        };
    };
    let base = &raw_url[..hash_idx];
    let fragment = &raw_url[hash_idx + 1..];
    if fragment.is_empty() {
        return ParsedMarkdownImageSize {
            url: raw_url.to_owned(),
            width: None,
        };
    }

    let mut kept = Vec::new();
    let mut width = None;
    for part in fragment.split('&') {
        // Node: /^width=(\d{1,5})$/ - digits only, no white space around them.
        if let Some(val_str) = part.strip_prefix("width=") {
            let digits_only = val_str.bytes().all(|b| b.is_ascii_digit());
            if let Some(w) = parse_markdown_image_width(val_str).filter(|_| digits_only) {
                width = Some(w);
                continue;
            }
        }
        kept.push(part);
    }

    if width.is_none() {
        return ParsedMarkdownImageSize {
            url: raw_url.to_owned(),
            width: None,
        };
    }

    let clean_url = if kept.is_empty() {
        base.to_owned()
    } else {
        format!("{base}#{}", kept.join("&"))
    };
    ParsedMarkdownImageSize {
        url: clean_url,
        width,
    }
}

/// Sets or removes `#width=<px>` on `raw_url` while keeping unrelated fragments.
pub fn with_markdown_image_size(raw_url: &str, width: Option<u32>) -> String {
    if raw_url.is_empty() {
        return String::new();
    }
    let clean = parse_markdown_image_size(raw_url).url;
    let Some(w) = width else {
        return clean;
    };
    let clamped = clamp_markdown_image_width(f64::from(w), None, None);
    match clean.find('#') {
        None => format!("{clean}#width={clamped}"),
        Some(idx) if idx + 1 == clean.len() => format!("{clean}width={clamped}"),
        Some(_) => format!("{clean}&width={clamped}"),
    }
}

/// Supported browser-playable video extensions.
pub const VIDEO_FILE_EXTENSIONS: &[&str] = &["mp4", "webm", "mov", "ogv", "m4v"];
/// Upload placeholder prefix for videos.
pub const MARKDOWN_UPLOADING_VIDEO_URL_PREFIX: &str = "oneuptime-uploading-video-";

/// Parsed result of [`parse_markdown_video_url`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMarkdownVideoUrl {
    /// True if recognized via `#video`, upload placeholder, or supported extension.
    pub is_video: bool,
    /// Playback URL with `#video` and `#width=...` removed.
    pub src: String,
    /// Canonical Markdown URL preserving `#video` if present, without `#width=...`.
    pub canonical_url: String,
    /// Optional explicit pixel width from `#width=<px>`.
    pub width: Option<u32>,
    /// Whether `#video` / `#video=1` / `#video=true` appeared in the fragment.
    pub has_video_fragment: bool,
}

pub(super) fn is_video_fragment_token(part: &str) -> bool {
    part.eq_ignore_ascii_case("video")
        || part.eq_ignore_ascii_case("video=1")
        || part.eq_ignore_ascii_case("video=true")
}

/// Checks if the URL path ends with `.mp4`, `.webm`, `.mov`, `.ogv`, or `.m4v`.
pub fn has_video_file_extension(raw_url: &str) -> bool {
    if raw_url.is_empty() {
        return false;
    }
    let mut end = raw_url.len();
    if let Some(h) = raw_url.find('#') {
        end = end.min(h);
    }
    if let Some(q) = raw_url.find('?') {
        end = end.min(q);
    }
    let path = &raw_url[..end];
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let Some(dot) = file_name.rfind('.') else {
        return false;
    };
    if dot == 0 || dot + 1 >= file_name.len() {
        return false;
    }
    let ext = &file_name[dot + 1..];
    VIDEO_FILE_EXTENSIONS
        .iter()
        .any(|&e| ext.eq_ignore_ascii_case(e))
}

/// Parses a Markdown media URL for `#video`, `#width=<px>`, and video extensions.
pub fn parse_markdown_video_url(raw_url: &str) -> ParsedMarkdownVideoUrl {
    if raw_url.is_empty() {
        return ParsedMarkdownVideoUrl {
            is_video: false,
            src: String::new(),
            canonical_url: String::new(),
            width: None,
            has_video_fragment: false,
        };
    }
    let sized = parse_markdown_image_size(raw_url);
    let canonical_url = sized.url;
    let mut has_video_fragment = false;
    let mut clean_src = canonical_url.clone();

    if let Some(hash_idx) = canonical_url.find('#') {
        let base = &canonical_url[..hash_idx];
        let fragment = &canonical_url[hash_idx + 1..];
        if !fragment.is_empty() {
            let mut kept = Vec::new();
            for part in fragment.split('&') {
                if is_video_fragment_token(part) {
                    has_video_fragment = true;
                } else {
                    kept.push(part);
                }
            }
            if has_video_fragment {
                clean_src = if kept.is_empty() {
                    base.to_owned()
                } else {
                    format!("{base}#{}", kept.join("&"))
                };
            }
        }
    }

    let is_video = has_video_fragment
        || canonical_url.starts_with(MARKDOWN_UPLOADING_VIDEO_URL_PREFIX)
        || has_video_file_extension(&clean_src);

    ParsedMarkdownVideoUrl {
        is_video,
        src: clean_src,
        canonical_url,
        width: sized.width,
        has_video_fragment,
    }
}

/// Convenience predicate for video URLs.
pub fn is_markdown_video_url(raw_url: &str) -> bool {
    parse_markdown_video_url(raw_url).is_video
}

/// Appends `#video` if not already present, preserving unrelated fragments.
pub fn with_markdown_video_fragment(raw_url: &str) -> String {
    if raw_url.is_empty() || parse_markdown_video_url(raw_url).has_video_fragment {
        return raw_url.to_owned();
    }
    match raw_url.find('#') {
        None => format!("{raw_url}#video"),
        Some(idx) if idx + 1 == raw_url.len() => format!("{raw_url}video"),
        Some(_) => format!("{raw_url}&video"),
    }
}

/// Resolves a browser MIME type or filename extension to a canonical supported video MIME.
pub fn resolve_video_mime_type(
    mime: Option<&str>,
    file_name: Option<&str>,
) -> Option<&'static str> {
    if let Some(raw_mime) = mime {
        let base = raw_mime
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !base.is_empty() {
            return match base.as_str() {
                "video/mp4" | "video/x-m4v" => Some("video/mp4"),
                "video/webm" => Some("video/webm"),
                "video/quicktime" => Some("video/quicktime"),
                "video/ogg" => Some("video/ogg"),
                "application/octet-stream" => resolve_video_mime_from_ext(file_name),
                _ => None,
            };
        }
    }
    resolve_video_mime_from_ext(file_name)
}

pub(super) fn resolve_video_mime_from_ext(file_name: Option<&str>) -> Option<&'static str> {
    let name = file_name?;
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 >= name.len() {
        return None;
    }
    match name[dot + 1..].to_ascii_lowercase().as_str() {
        "mp4" | "m4v" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mov" => Some("video/quicktime"),
        "ogv" => Some("video/ogg"),
        _ => None,
    }
}

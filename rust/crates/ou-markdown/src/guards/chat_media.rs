use super::*;
use ou_config::js::trim as js_trim;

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

#[derive(Debug, Clone)]
struct Edit {
    start: usize,
    end: usize,
    replacement: String,
}

#[derive(Debug, Clone)]
struct ImageLine {
    line: ParagraphLine,
    image_indices: Vec<usize>,
}

#[derive(Debug, Clone, Copy)]
struct SplitStop {
    position: usize,
    image_line_idx: Option<usize>,
}

fn to_chat_text(text: &str) -> String {
    let escaped = escape_markdown_inline(text);
    // Also escape `~` and `=` and leading ordered-list numbers (`1.`).
    let mut out = String::with_capacity(escaped.len());
    for ch in escaped.chars() {
        if ch == '~' || ch == '=' {
            out.push('\\');
        }
        out.push(ch);
    }
    let digits = out.bytes().take(10).take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits) && matches!(out.as_bytes().get(digits), Some(b'.' | b')')) {
        out.insert(digits, '\\');
    }
    out
}

#[inline]
fn is_space_or_tab(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

#[inline]
fn is_line_ending(b: u8) -> bool {
    b == b'\n' || b == b'\r'
}

fn starts_with_data_image(url: &str) -> bool {
    url.len() >= 11 && url.as_bytes()[..11].eq_ignore_ascii_case(b"data:image/")
}

fn placeholder_markdown() -> String {
    escape_markdown_inline(CHAT_IMAGE_PLACEHOLDER)
}

fn get_image_fallback_markdown(use_item: &DataUrlUse) -> String {
    let escaped = to_chat_text(&use_item.text);
    if !escaped.is_empty() {
        escaped
    } else if use_item.image.is_some() {
        placeholder_markdown()
    } else {
        String::new()
    }
}

fn get_outermost(uses: &[DataUrlUse]) -> Vec<usize> {
    let mut outermost = Vec::new();
    let mut covered_until: Option<usize> = None;
    for (idx, use_item) in uses.iter().enumerate() {
        if covered_until.is_none_or(|until| use_item.start >= until) {
            outermost.push(idx);
            covered_until = Some(use_item.end);
        }
    }
    outermost
}

fn is_only_images(image_line: &ImageLine, uses: &[DataUrlUse], source: &str) -> bool {
    let mut pos = image_line.line.start;
    for &idx in &image_line.image_indices {
        let image = &uses[idx];
        if !source[pos..image.start].bytes().all(is_space_or_tab) {
            return false;
        }
        pos = image.end;
    }
    source[pos..image_line.line.end]
        .bytes()
        .all(is_space_or_tab)
}

fn get_image_lines(uses: &[DataUrlUse], source: &str) -> Vec<ImageLine> {
    let mut image_lines = Vec::new();
    let outermost = get_outermost(uses);
    let mut index = 0usize;

    while index < outermost.len() {
        let first = &uses[outermost[index]];
        let line = first.paragraph_line;
        let mut next = index + 1;

        while next < outermost.len() {
            if let (Some(l), Some(other_l)) = (line, uses[outermost[next]].paragraph_line) {
                if other_l.start == l.start {
                    next += 1;
                    continue;
                }
            }
            break;
        }

        let on_line = &outermost[index..next];
        index = next;

        let Some(line) = line else {
            continue;
        };
        if line.next_line_starts_block {
            continue;
        }
        let has_raster = on_line
            .iter()
            .any(|&idx| uses[idx].kind == DataUrlUseKind::Image && uses[idx].image.is_some());
        let all_images_on_line = on_line
            .iter()
            .all(|&idx| uses[idx].kind == DataUrlUseKind::Image && uses[idx].end <= line.end);
        if !has_raster || !all_images_on_line {
            continue;
        }

        let candidate = ImageLine {
            line,
            image_indices: on_line.to_vec(),
        };
        if is_only_images(&candidate, uses, source) {
            image_lines.push(candidate);
        }
    }

    image_lines
}

fn get_images_shown_after_their_block(uses: &[DataUrlUse], standalone: &[bool]) -> Vec<usize> {
    let mut images = Vec::new();
    let mut open: Vec<usize> = Vec::new();

    for (idx, use_item) in uses.iter().enumerate() {
        while open
            .last()
            .is_some_and(|&top| uses[top].end <= use_item.start)
        {
            open.pop();
        }
        let is_inside_image = open.iter().any(|&a| uses[a].kind == DataUrlUseKind::Image);
        if use_item.kind == DataUrlUseKind::Image
            && use_item.image.is_some()
            && !is_inside_image
            && !standalone[idx]
        {
            images.push(idx);
        }
        open.push(idx);
    }

    images
}

fn get_edits(uses: &[DataUrlUse], standalone: &[bool]) -> Vec<Edit> {
    let mut edits = Vec::new();
    for idx in get_outermost(uses) {
        let use_item = &uses[idx];
        match use_item.kind {
            DataUrlUseKind::Image => {
                if !standalone[idx] {
                    edits.push(Edit {
                        start: use_item.start,
                        end: use_item.end,
                        replacement: get_image_fallback_markdown(use_item),
                    });
                }
            }
            DataUrlUseKind::Link => {
                edits.push(Edit {
                    start: use_item.start,
                    end: use_item.end,
                    replacement: to_chat_text(&use_item.text),
                });
            }
            DataUrlUseKind::Autolink => {
                if starts_with_data_image(&use_item.url) {
                    edits.push(Edit {
                        start: use_item.start,
                        end: use_item.end,
                        replacement: placeholder_markdown(),
                    });
                }
            }
            DataUrlUseKind::Definition => {
                edits.push(Edit {
                    start: use_item.start,
                    end: use_item.end,
                    replacement: String::new(),
                });
            }
        }
    }
    edits
}

fn with_definitions_removed(mut edits: Vec<Edit>, definitions: &[LinkDefinition]) -> Vec<Edit> {
    if definitions.is_empty() {
        return edits;
    }
    edits.extend(definitions.iter().map(|def| Edit {
        start: def.start,
        end: def.end,
        replacement: String::new(),
    }));
    edits.sort_by_key(|e| e.start);
    edits
}

fn apply_edits(source: &str, edits: &[Edit], start: usize, end: usize) -> String {
    let low = edits.partition_point(|e| e.start < start);
    let mut out = String::new();
    let mut pos = start;
    for edit in &edits[low..] {
        if edit.end > end {
            break;
        }
        out.push_str(&source[pos..edit.start]);
        out.push_str(&edit.replacement);
        pos = edit.end;
    }
    out.push_str(&source[pos..end]);
    out
}

fn without_hard_line_break_at_end(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut end = bytes.len();
    while end > 0 && is_space_or_tab(bytes[end - 1]) {
        end -= 1;
    }
    let mut backslashes = 0usize;
    while end - backslashes > 0 && bytes[end - backslashes - 1] == b'\\' {
        backslashes += 1;
    }
    if backslashes % 2 == 1 {
        &text[..end - 1]
    } else {
        text
    }
}

fn get_next_line_with_text(text: &str, position: usize) -> usize {
    let bytes = text.as_bytes();
    let mut index = position;
    loop {
        if bytes.get(index) == Some(&b'\r') {
            index += 1;
            if bytes.get(index) == Some(&b'\n') {
                index += 1;
            }
        } else if bytes.get(index) == Some(&b'\n') {
            index += 1;
        } else {
            return index.min(bytes.len());
        }

        let mut probe = index;
        while probe < bytes.len() && is_space_or_tab(bytes[probe]) {
            probe += 1;
        }
        if probe >= bytes.len() {
            return bytes.len();
        }
        if !is_line_ending(bytes[probe]) {
            return index;
        }
        index = probe;
    }
}

fn to_image_piece(use_item: &DataUrlUse, fallback_markdown: String) -> Option<ChatMarkdownPiece> {
    let image = use_item.image.clone()?;
    Some(ChatMarkdownPiece::Image(ChatInlineImage {
        image,
        alt_text: use_item.text.clone(),
        fallback_markdown,
    }))
}

fn strip_leading_blank_lines(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut pos = 0usize;
    loop {
        let mut p = pos;
        while p < bytes.len() && is_space_or_tab(bytes[p]) {
            p += 1;
        }
        if bytes.get(p) == Some(&b'\r') {
            p += 1;
            if bytes.get(p) == Some(&b'\n') {
                p += 1;
            }
            pos = p;
        } else if bytes.get(p) == Some(&b'\n') {
            pos = p + 1;
        } else {
            return &s[pos..];
        }
    }
}

fn with_text(pieces: &mut Vec<ChatMarkdownPiece>, markdown: &str) {
    if js_trim(markdown).is_empty() {
        return;
    }
    let text = strip_leading_blank_lines(markdown);
    if let Some(ChatMarkdownPiece::Markdown(last)) = pieces.last_mut() {
        last.push_str("\n\n");
        last.push_str(text);
    } else {
        pieces.push(ChatMarkdownPiece::Markdown(text.to_owned()));
    }
}

fn collapse_line_breaks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_break = false;
    for ch in s.chars() {
        if ch == '\r' || ch == '\n' {
            if !in_break {
                out.push(' ');
                in_break = true;
            }
        } else {
            in_break = false;
            out.push(ch);
        }
    }
    out
}

/// Inline `data:` image extractor and sanitizer for Slack and Microsoft Teams.
#[derive(Debug)]
pub struct ChatInlineImages;

impl ChatInlineImages {
    /// Fast check for whether `markdown` may contain any `data:` URI.
    pub fn may_have_inline_images(markdown: &str) -> bool {
        MarkdownDataUrls::may_have_data_url(markdown)
    }

    /// Replaces every `data:` image with its escaped alt text (or `\[image\]`
    /// for raster images without alt text) and strips non-raster `data:` links/definitions.
    pub fn to_text(markdown: &str) -> String {
        if !Self::may_have_inline_images(markdown) {
            return markdown.to_owned();
        }
        let found = MarkdownDataUrls::find(markdown);
        if found.uses.is_empty() {
            return markdown.to_owned();
        }
        let standalone = vec![false; found.uses.len()];
        let edits = get_edits(&found.uses, &standalone);
        apply_edits(markdown, &edits, 0, markdown.len())
    }

    /// Splits Markdown into ordered text pieces and standalone/post-block inline
    /// raster image pieces, separating non-`data:` link definitions.
    pub fn split(markdown: &str) -> ChatMarkdownSplit {
        let found = if Self::may_have_inline_images(markdown) {
            MarkdownDataUrls::find(markdown)
        } else {
            MarkdownDataUrlUses::default()
        };

        let image_lines = get_image_lines(&found.uses, markdown);
        let mut standalone = vec![false; found.uses.len()];
        for image_line in &image_lines {
            for &img_idx in &image_line.image_indices {
                standalone[img_idx] = true;
            }
        }

        let shown_after_block = get_images_shown_after_their_block(&found.uses, &standalone);

        if image_lines.is_empty() && shown_after_block.is_empty() {
            let text = if found.uses.is_empty() {
                markdown.to_owned()
            } else {
                let empty_standalone = vec![false; found.uses.len()];
                let edits = get_edits(&found.uses, &empty_standalone);
                apply_edits(markdown, &edits, 0, markdown.len())
            };
            let mut pieces = Vec::new();
            with_text(&mut pieces, &text);
            return ChatMarkdownSplit {
                pieces,
                link_definitions_markdown: String::new(),
            };
        }

        let edits =
            with_definitions_removed(get_edits(&found.uses, &standalone), &found.link_definitions);
        let mut pieces: Vec<ChatMarkdownPiece> = Vec::new();
        let mut cursor = 0usize;
        let mut after_block_index = 0usize;

        let mut stops: Vec<SplitStop> =
            Vec::with_capacity(image_lines.len() + shown_after_block.len());
        for (idx, image_line) in image_lines.iter().enumerate() {
            stops.push(SplitStop {
                position: image_line.line.start,
                image_line_idx: Some(idx),
            });
        }
        for &use_idx in &shown_after_block {
            stops.push(SplitStop {
                position: get_next_line_with_text(
                    markdown,
                    found.uses[use_idx].top_level_block_end,
                ),
                image_line_idx: None,
            });
        }
        stops.sort_by_key(|s| (s.position, s.image_line_idx.is_some()));

        for stop in stops {
            if stop.position < cursor {
                continue;
            }
            let Some(il_idx) = stop.image_line_idx else {
                let slice = apply_edits(markdown, &edits, cursor, stop.position.max(cursor));
                with_text(&mut pieces, &slice);
                cursor = stop.position;
                while after_block_index < shown_after_block.len()
                    && found.uses[shown_after_block[after_block_index]].start < cursor
                {
                    if let Some(piece) = to_image_piece(
                        &found.uses[shown_after_block[after_block_index]],
                        String::new(),
                    ) {
                        pieces.push(piece);
                    }
                    after_block_index += 1;
                }
                continue;
            };

            let image_line = &image_lines[il_idx];
            let line = image_line.line;
            let before = match line.previous_line_end {
                None => apply_edits(markdown, &edits, cursor, line.start.max(cursor)),
                Some(prev_end) => {
                    let raw = apply_edits(markdown, &edits, cursor, prev_end.max(cursor));
                    without_hard_line_break_at_end(&raw).to_owned()
                }
            };
            with_text(&mut pieces, &before);
            while after_block_index < shown_after_block.len()
                && found.uses[shown_after_block[after_block_index]].start < line.start
            {
                if let Some(piece) = to_image_piece(
                    &found.uses[shown_after_block[after_block_index]],
                    String::new(),
                ) {
                    pieces.push(piece);
                }
                after_block_index += 1;
            }

            for &img_idx in &image_line.image_indices {
                let image = &found.uses[img_idx];
                let fallback = get_image_fallback_markdown(image);
                if let Some(piece) = to_image_piece(image, fallback.clone()) {
                    pieces.push(piece);
                } else {
                    with_text(&mut pieces, &fallback);
                }
            }

            cursor = line.next_line_start.unwrap_or(line.end);
        }

        let tail = apply_edits(markdown, &edits, cursor, markdown.len().max(cursor));
        with_text(&mut pieces, &tail);
        while after_block_index < shown_after_block.len() {
            if let Some(piece) = to_image_piece(
                &found.uses[shown_after_block[after_block_index]],
                String::new(),
            ) {
                pieces.push(piece);
            }
            after_block_index += 1;
        }

        let link_definitions_markdown = found
            .link_definitions
            .iter()
            .map(|def| {
                format!(
                    "[{}]: {}",
                    collapse_line_breaks(&def.label),
                    def.destination
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        ChatMarkdownSplit {
            pieces,
            link_definitions_markdown,
        }
    }
}

// ============================================================================
// 5. MarkdownImageSize (#width=24..4096) & MarkdownVideo (#video / extensions)
// ============================================================================

/// Minimum permitted `#width=<px>` value.
pub const MIN_MARKDOWN_IMAGE_WIDTH_PX: u32 = 24;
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
#[cfg(any(test, feature = "testkit"))]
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
#[cfg(any(test, feature = "testkit"))]
pub fn is_markdown_video_url(raw_url: &str) -> bool {
    parse_markdown_video_url(raw_url).is_video
}

/// Appends `#video` if not already present, preserving unrelated fragments.
#[cfg(any(test, feature = "testkit"))]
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

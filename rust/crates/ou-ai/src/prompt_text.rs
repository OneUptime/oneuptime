//! What a model is given of a record's text: Node's `PromptText`
//! (packages/Common/Utils/AI/PromptText.ts), its rules, its notes and its order.
//!
//! - Every embedded file - a `data:` URL with base64 data, in Markdown, in HTML or on its own -
//!   and every run of at least [`MIN_ENCODED_RUN_LENGTH`] characters of what can only be encoded
//!   bytes is replaced by a short note saying what it was: "[image omitted: JPEG, 340 KB]",
//!   "[file omitted: application/pdf, 12 KB]", "[encoded data omitted: 300 KB]". The model still
//!   sees the alt text and everything around it. An image is named by its bytes, whatever its
//!   `data:` URL says.
//! - A free-text field is held to a length - [`MAX_PROMPT_FIELD_LENGTH`] in what a run sends with
//!   every call, [`MAX_DRAFT_PROMPT_FIELD_LENGTH`] in a draft written in one call - ending with a
//!   note saying how much was left out.
//!
//! Text with neither comes back as it was, borrowed. A `data:` URL whose data is not base64
//! (`data:,Hello`, an SVG written out) is text a model can read, and stays; so does base64url.
//!
//! The text is read once, and no regular expression reads it. Node counts a string in UTF-16
//! code units, and so does this port wherever a length is a number: a field's limit, the
//! characters a cut left out, the longest note. Every rule reads ASCII alone - base64, `data:`,
//! a media type, white space - and an ASCII character is one byte and one code unit, so the text
//! is read in bytes and cut only where a character starts.

use std::borrow::Cow;

use ou_markdown::{get_inline_image_type_of_base64, is_base64_byte, InlineImageMimeType};
use serde::{Deserialize, Serialize};

use crate::llm::LLMMessage;

/// Node's `MAX_PROMPT_FIELD_LENGTH`: the most one free-text field takes in what a run sends with
/// every call.
pub const MAX_PROMPT_FIELD_LENGTH: usize = 4_000;

/// Node's `MAX_DRAFT_PROMPT_FIELD_LENGTH`: the most one free-text field takes in a draft written
/// in one call - a postmortem, a note, a runbook step's answer.
pub const MAX_DRAFT_PROMPT_FIELD_LENGTH: usize = 16_000;

/// Node's `MIN_ENCODED_RUN_LENGTH`: a run of base64 at least this long, with no `data:` URL
/// around it, is embedded data too - when it holds upper- and lower-case letters and digits, as
/// base64 of a file always does, or starts like an image. A line of one letter repeated, a DNA
/// sequence or a hex dump is text, however long.
pub const MIN_ENCODED_RUN_LENGTH: usize = 1_024;

/// The most read between `data:` and `;base64,`: a media type and its parameters.
const MAX_MEDIA_TYPE_LENGTH: usize = 256;

/// The longest media type a note names; a longer one is left unnamed. A note found in text
/// (`find_note`) names what it left out in as many code units at most.
const MAX_NAMED_MEDIA_TYPE_LENGTH: usize = 64;

/// The longest note this module writes: a "[file omitted: <type>, <size>]" with the longest
/// media type it names.
const MAX_NOTE_LENGTH: usize = MAX_NAMED_MEDIA_TYPE_LENGTH + 48;

/// A text cut at its length ends at a word when one ends this close to the cut.
const WORD_END_SEARCH_LENGTH: usize = 64;

const IMAGE_NOTE_START: &str = "[image omitted";
const FILE_NOTE_START: &str = "[file omitted";
const ENCODED_DATA_NOTE_START: &str = "[encoded data omitted";

/// The notes' starts, in the order `find_note` looks for them.
const NOTE_STARTS: [&str; 3] = [IMAGE_NOTE_START, FILE_NOTE_START, ENCODED_DATA_NOTE_START];

// The kinds of character a run of base64 holds, as bits.
const UPPER_CASE_LETTER: u8 = 1;
const LOWER_CASE_LETTER: u8 = 2;
const DIGIT: u8 = 4;
const EVERY_KIND_OF_CHARACTER: u8 = UPPER_CASE_LETTER | LOWER_CASE_LETTER | DIGIT;

/// What a media type and its parameters may hold besides letters, digits and `%`.
const MEDIA_TYPE_PUNCTUATION: &[u8] = b"!#$&*+-.^_/;=";

/// Node's `AIPromptOmissions`: what was left out of what a model was given.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptOmissions {
    /// Images left out: `data:` URLs of images, and base64 whose bytes are one.
    pub image_count: usize,
    /// Their size, in bytes.
    pub image_bytes: usize,
    /// Other encoded data left out: other `data:` URLs, long runs of base64.
    pub encoded_data_count: usize,
    /// Its size, in bytes (characters, for a run that may not be base64).
    pub encoded_data_bytes: usize,
    /// Texts cut to the length their field may take.
    pub shortened_text_count: usize,
    /// The characters those cuts left out.
    pub omitted_character_count: usize,
}

impl PromptOmissions {
    /// Node's `hasOmissions`: whether anything was left out.
    pub fn has_omissions(&self) -> bool {
        self.image_count > 0 || self.encoded_data_count > 0 || self.shortened_text_count > 0
    }

    /// Node's `addOmissions`: adds what `other` left out.
    pub fn add(&mut self, other: &PromptOmissions) {
        self.image_count += other.image_count;
        self.image_bytes += other.image_bytes;
        self.encoded_data_count += other.encoded_data_count;
        self.encoded_data_bytes += other.encoded_data_bytes;
        self.shortened_text_count += other.shortened_text_count;
        self.omitted_character_count += other.omitted_character_count;
    }

    /// Node's `describeOmissions`: what was left out, in English, for a log line, or `None` when
    /// nothing was. It names no product: an installation can rename it.
    pub fn describe(&self) -> Option<String> {
        if !self.has_omissions() {
            return None;
        }
        let mut sentences = Vec::new();
        if self.image_count > 0 {
            sentences.push(format!(
                "Left out {} embedded {} ({}): AI reads text, not images.",
                format_count(self.image_count),
                if self.image_count == 1 {
                    "image"
                } else {
                    "images"
                },
                format_size(self.image_bytes)
            ));
        }
        if self.encoded_data_count > 0 {
            sentences.push(format!(
                "Left out {} of encoded data: AI reads text only.",
                format_size(self.encoded_data_bytes)
            ));
        }
        if self.shortened_text_count > 0 {
            sentences.push(format!(
                "Shortened {} long {}: {} characters left out.",
                format_count(self.shortened_text_count),
                if self.shortened_text_count == 1 {
                    "text"
                } else {
                    "texts"
                },
                format_count(self.omitted_character_count)
            ));
        }
        Some(sentences.join(" "))
    }
}

/// Node's `PromptTextResult`: a text with its embedded data left out, and what was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTextResult<'a> {
    /// The text: borrowed when nothing was left out.
    pub text: Cow<'a, str>,
    /// What was left out.
    pub omissions: PromptOmissions,
}

/// Node's `FittedText`: a text held to a length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FittedText<'a> {
    /// The text: borrowed when it fit.
    pub text: Cow<'a, str>,
    /// How many characters (UTF-16 code units) the cut left out; 0 when the text fit.
    pub omitted_characters: usize,
}

/// Node's `PromptMessagesResult`: a model call's messages with their embedded data left out.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptMessagesResult<'a> {
    /// The messages: borrowed when none had embedded data.
    pub messages: Cow<'a, [LLMMessage]>,
    /// What was left out of all of them.
    pub omissions: PromptOmissions,
}

/// Node's `omitEmbeddedData`: `text` with every embedded file and every long run of base64
/// replaced by a note saying what it was, and what was left out.
pub fn omit_embedded_data(text: &str) -> PromptTextResult<'_> {
    scan(text, true, true)
}

/// Node's `omitDataUrls`: `omit_embedded_data` for `data:` URLs only. A `data:` URL ends where its
/// data does, so what a redacting rule reads around it is the same with or without it: a caller
/// that redacts leaves these out first, so the rules never read a screenshot's megabytes.
pub fn omit_data_urls(text: &str) -> PromptTextResult<'_> {
    scan(text, true, false)
}

/// Node's `omitEncodedRuns`: `omit_embedded_data` for long runs of base64 only. A run has no edge
/// of its own: a secret glued to one would go with it, and the rest would no longer look like
/// the secret. A caller that redacts leaves these out after redacting.
pub fn omit_encoded_runs(text: &str) -> PromptTextResult<'_> {
    scan(text, false, true)
}

/// Node's `fitToLength`: `text` held to `max_length` characters (UTF-16 code units), ending with
/// a note saying how many more there were. The cut never splits a character, nor a note
/// `omit_embedded_data` wrote, and ends at a word when one ends close by.
pub fn fit_to_length(text: &str, max_length: usize) -> FittedText<'_> {
    let length = text.encode_utf16().count();
    if length <= max_length {
        return FittedText {
            text: Cow::Borrowed(text),
            omitted_characters: 0,
        };
    }
    // A pair of UTF-16 code units is one character: never keep half of it.
    let (mut cut, mut cut_units) = utf16_prefix(text, max_length);

    // Never keep half of a note: "[image omitted: PN".
    if let Some(note_start) = text[..cut].rfind('[') {
        let note = &text[note_start..cut];
        let (within, note_units) = utf16_prefix(note, MAX_NOTE_LENGTH - 1);
        if within == note.len()
            && !note.contains(']')
            && text[cut..].contains(']')
            && NOTE_STARTS
                .iter()
                .any(|start| text[note_start..].starts_with(start))
        {
            cut = note_start;
            cut_units -= note_units;
        }
    }

    // End at a word when one ends close by: the character cut first, then those before it.
    if cut_units > 0 && !text[cut..].starts_with(is_whitespace) {
        let mut units_back = 0;
        for (at, character) in text[..cut].char_indices().rev() {
            units_back += character.len_utf16();
            let start = cut_units - units_back;
            if start == 0 || units_back >= WORD_END_SEARCH_LENGTH {
                break;
            }
            if is_whitespace(character) {
                cut = at;
                cut_units = start;
                break;
            }
        }
    }

    let kept = text[..cut].trim_end_matches(is_whitespace);
    let omitted_characters = length - (cut_units - (cut - kept.len()));
    FittedText {
        text: Cow::Owned(format!(
            "{kept}… [{} more characters omitted]",
            format_count(omitted_characters)
        )),
        omitted_characters,
    }
}

/// Node's `PromptText.field`: a free-text field of a record (a description, a root cause, a
/// note) as a prompt carries it: embedded data left out, and held to `max_length`. Nothing is
/// "". What was left out is added to `omissions` when given.
pub fn field(
    value: Option<&str>,
    max_length: usize,
    omissions: Option<&mut PromptOmissions>,
) -> String {
    let Some(text) = value else {
        return String::new();
    };
    let without_data = omit_embedded_data(text);
    let fitted = fit_to_length(&without_data.text, max_length);
    if let Some(omissions) = omissions {
        omissions.add(&without_data.omissions);
        if fitted.omitted_characters > 0 {
            omissions.shortened_text_count += 1;
            omissions.omitted_character_count += fitted.omitted_characters;
        }
    }
    fitted.text.into_owned()
}

/// Node's `draftField`: a free-text field of a draft written in one call (a postmortem, a note),
/// held to [`MAX_DRAFT_PROMPT_FIELD_LENGTH`].
pub fn draft_field(value: Option<&str>, omissions: Option<&mut PromptOmissions>) -> String {
    field(value, MAX_DRAFT_PROMPT_FIELD_LENGTH, omissions)
}

/// Node's `omitEmbeddedDataFromMessages`: the messages of a model call with the embedded data in
/// each left out, and what was. When none had any, the same messages come back, borrowed.
pub fn omit_embedded_data_from_messages(messages: &[LLMMessage]) -> PromptMessagesResult<'_> {
    let mut omissions = PromptOmissions::default();
    let mut changed: Option<Vec<LLMMessage>> = None;
    for (index, message) in messages.iter().enumerate() {
        let result = omit_embedded_data(&message.content);
        let Cow::Owned(text) = result.text else {
            continue;
        };
        changed.get_or_insert_with(|| messages.to_vec())[index].content = text;
        omissions.add(&result.omissions);
    }
    PromptMessagesResult {
        messages: changed.map_or(Cow::Borrowed(messages), Cow::Owned),
        omissions,
    }
}

/// Node's `findNote`: the first note `omit_embedded_data` writes that `text` holds - the first of
/// an image, then of a file, then of encoded data - or `None`. A model shown a file through
/// `PromptText` sees these notes in place of its embedded data; text it writes back with one in
/// it would replace that data, so a writer of files refuses such text.
pub fn find_note(text: &str) -> Option<&str> {
    NOTE_STARTS.iter().find_map(|start| {
        text.match_indices(start).find_map(|(at, _)| {
            let window = &text[at..at + utf16_prefix(&text[at..], MAX_NOTE_LENGTH).0];
            match_note_details(&window[start.len()..])
                .map(|length| &text[at..at + start.len() + length])
        })
    })
}

/// Node's `formatCount`: 1234567 as "1,234,567", the same on every server whatever its locale.
pub fn format_count(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Node's `formatSize`: a size people read - "512 bytes", "340 KB", "2.4 MB".
pub fn format_size(bytes: usize) -> String {
    if bytes < 1024 {
        return if bytes == 1 {
            "1 byte".to_string()
        } else {
            format!("{} bytes", format_count(bytes))
        };
    }
    if bytes < 1024 * 1024 {
        // Rounded half up, as Math.round rounds.
        return format!("{} KB", format_count((bytes + 512) / 1024));
    }
    // Tenths of a mebibyte, as Math.round(bytes / 104857.6) / 10 writes them.
    let tenths = (bytes as f64 / 104_857.6).round() as usize;
    if tenths.is_multiple_of(10) {
        format!("{} MB", tenths / 10)
    } else {
        format!("{}.{} MB", tenths / 10, tenths % 10)
    }
}

/// A `data:` URL with base64 data.
#[derive(Debug)]
struct EmbeddedDataUrl {
    /// Where the URL ends: after its data and padding.
    end: usize,
    /// The media type it declares, lower case, without its parameters.
    declared_type: String,
    data_start: usize,
    data_end: usize,
}

/// One pass over a text, writing what it keeps and the notes for what it leaves out.
#[derive(Debug)]
struct Scanner<'a> {
    text: &'a str,
    encoded_runs: bool,
    out: String,
    copied_up_to: usize,
    replaced: bool,
    omissions: PromptOmissions,
}

/// Node's `scan`: `text` read once, leaving out `data:` URLs, long runs of base64, or both.
fn scan(text: &str, data_urls: bool, encoded_runs: bool) -> PromptTextResult<'_> {
    let bytes = text.as_bytes();
    let length = bytes.len();
    let mut scanner = Scanner {
        text,
        encoded_runs,
        out: String::new(),
        copied_up_to: 0,
        replaced: false,
        omissions: PromptOmissions::default(),
    };
    // The run of base64 the text is in: where it started, and the kinds of character it holds.
    let mut run: Option<(usize, u8)> = None;
    let mut index = 0;
    while index < length {
        let code = bytes[index];
        if is_base64_byte(code) {
            run.get_or_insert((index, 0)).1 |= kind_of_character(code);
            index += 1;
            continue;
        }
        // "data:" ends at a colon, after four characters that were part of a run: the run is the
        // text before the URL.
        if data_urls && code == b':' && index >= 4 && matches_at(bytes, index - 4, b"data") {
            if let Some(url) = read_data_url(text, index - 4) {
                // "data" was part of a run, which ends where the URL starts.
                let (start, kinds) = run.take().unwrap_or((index - 4, 0));
                if start < index - 4 {
                    scanner.end_run(start, index - 4, kinds);
                }
                scanner.omit_data_url(index - 4, &url);
                index = url.end;
                continue;
            }
        }
        if let Some((start, kinds)) = run.take() {
            let next = scanner.end_run(start, index, kinds);
            if next > index {
                index = next;
                continue;
            }
        }
        index += 1;
    }
    if let Some((start, kinds)) = run {
        scanner.end_run(start, length, kinds);
    }
    scanner.finish()
}

impl<'a> Scanner<'a> {
    /// Replaces `text[start..end]` with `note`. `start` can lie in the file replaced before it:
    /// in two files back to back, the `data` of the second's `data:` was read as base64 of the
    /// first, and nothing is left between them to copy.
    fn replace(&mut self, start: usize, end: usize, note: &str) {
        self.out
            .push_str(&self.text[self.copied_up_to.min(start)..start]);
        self.out.push_str(note);
        self.copied_up_to = end;
        self.replaced = true;
    }

    /// A run of base64, `text[start..end]`, holding the kinds of character `kinds` says, and the
    /// padding after it: replaced when it is long enough, and encoded enough, to be embedded
    /// data. Returns where the text goes on.
    fn end_run(&mut self, start: usize, end: usize, kinds: u8) -> usize {
        if !self.encoded_runs || end - start < MIN_ENCODED_RUN_LENGTH {
            return end;
        }
        let image = get_inline_image_type_of_base64(&self.text[start..]);
        if image.is_none() && kinds != EVERY_KIND_OF_CHARACTER {
            return end;
        }
        let padded_end = end + padding_at(self.text.as_bytes(), end);
        match image {
            Some(image) => {
                let bytes = decoded_length(end - start);
                self.omissions.image_count += 1;
                self.omissions.image_bytes += bytes;
                let note = write_note(IMAGE_NOTE_START, Some(image_type_name(image)), bytes);
                self.replace(start, padded_end, &note);
            }
            None => {
                let characters = padded_end - start;
                self.omissions.encoded_data_count += 1;
                self.omissions.encoded_data_bytes += characters;
                let note = write_note(ENCODED_DATA_NOTE_START, None, characters);
                self.replace(start, padded_end, &note);
            }
        }
        padded_end
    }

    /// A `data:` URL starting at `start`: an image when its bytes are one or it says it is one,
    /// a file otherwise.
    fn omit_data_url(&mut self, start: usize, url: &EmbeddedDataUrl) {
        let image = get_inline_image_type_of_base64(&self.text[url.data_start..]);
        let bytes = decoded_length(url.data_end - url.data_start);
        let media_type = named_media_type(&url.declared_type);
        let note = if image.is_some() || url.declared_type.starts_with("image/") {
            self.omissions.image_count += 1;
            self.omissions.image_bytes += bytes;
            write_note(
                IMAGE_NOTE_START,
                image.map(image_type_name).or(media_type),
                bytes,
            )
        } else {
            self.omissions.encoded_data_count += 1;
            self.omissions.encoded_data_bytes += bytes;
            write_note(FILE_NOTE_START, media_type, bytes)
        };
        self.replace(start, url.end, &note);
    }

    /// The text written, borrowed when nothing was left out.
    fn finish(mut self) -> PromptTextResult<'a> {
        if !self.replaced {
            return PromptTextResult {
                text: Cow::Borrowed(self.text),
                omissions: self.omissions,
            };
        }
        self.out.push_str(&self.text[self.copied_up_to..]);
        PromptTextResult {
            text: Cow::Owned(self.out),
            omissions: self.omissions,
        }
    }
}

/// Node's `readDataUrl`: the `data:` URL with base64 data that starts at `start` (where `data:`
/// is), or `None` when it is not one: no `;base64,` after a media type of at most
/// [`MAX_MEDIA_TYPE_LENGTH`] characters, or no data after it - `data:,Hello` is text, and
/// `data:image/png;base64,{{screenshot}}` in a template is a template.
fn read_data_url(text: &str, start: usize) -> Option<EmbeddedDataUrl> {
    let bytes = text.as_bytes();
    let type_start = start + "data:".len();
    let type_limit = bytes.len().min(type_start + MAX_MEDIA_TYPE_LENGTH);
    let media_type = &bytes[type_start..type_limit];
    let comma = media_type
        .iter()
        .position(|&code| code == b',' || !is_media_type_character(code))
        .filter(|&at| media_type[at] == b',')?
        + type_start;
    let marker_start = comma
        .checked_sub(";base64".len())
        .filter(|&marker| marker >= type_start)?;
    if !matches_at(bytes, marker_start, b";base64") {
        return None;
    }
    let data_start = comma + 1;
    let data_end = data_start
        + bytes[data_start..]
            .iter()
            .take_while(|&&code| is_base64_byte(code))
            .count();
    if data_end == data_start {
        return None;
    }
    // The media type ends at its first parameter.
    let type_end = type_start
        + bytes[type_start..marker_start]
            .iter()
            .take_while(|&&code| code != b';')
            .count();
    Some(EmbeddedDataUrl {
        end: data_end + padding_at(bytes, data_end),
        declared_type: text[type_start..type_end].to_ascii_lowercase(),
        data_start,
        data_end,
    })
}

/// Node's `matchesAt`: whether `bytes` holds `lower_case` at `start`, in any case. `lower_case` is
/// lower-case ASCII letters, digits and punctuation.
fn matches_at(bytes: &[u8], start: usize, lower_case: &[u8]) -> bool {
    bytes
        .get(start..start + lower_case.len())
        .is_some_and(|written| {
            written.iter().zip(lower_case).all(|(&actual, &expected)| {
                // An upper-case letter matches its lower case; nothing else does.
                actual == expected || (expected.is_ascii_lowercase() && actual | 0x20 == expected)
            })
        })
}

/// The `=` padding at `end`: at most two.
fn padding_at(bytes: &[u8], end: usize) -> usize {
    bytes[end..]
        .iter()
        .take(2)
        .take_while(|&&code| code == b'=')
        .count()
}

/// Which kind of base64 character `code` is: a letter of a case, a digit, or neither.
fn kind_of_character(code: u8) -> u8 {
    match code {
        b'A'..=b'Z' => UPPER_CASE_LETTER,
        b'a'..=b'z' => LOWER_CASE_LETTER,
        b'0'..=b'9' => DIGIT,
        _ => 0,
    }
}

fn is_media_type_character(code: u8) -> bool {
    code.is_ascii_alphanumeric() || code == b'%' || MEDIA_TYPE_PUNCTUATION.contains(&code)
}

/// The white space a cut ends at: a space, a tab, a line feed or a carriage return.
fn is_whitespace(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r')
}

/// How many bytes `length` characters of base64 decode to.
fn decoded_length(length: usize) -> usize {
    length * 3 / 4
}

/// The media type a note names - `type/subtype`, as a `data:` URL names it - or `None` when it is
/// not one worth naming.
fn named_media_type(declared_type: &str) -> Option<&str> {
    if declared_type.is_empty() || declared_type.len() > MAX_NAMED_MEDIA_TYPE_LENGTH {
        return None;
    }
    let (kind, subtype) = declared_type.split_once('/')?;
    (is_media_type_token(kind) && is_media_type_token(subtype)).then_some(declared_type)
}

/// `[a-z0-9][a-z0-9.+_-]*`.
fn is_media_type_token(token: &str) -> bool {
    let mut characters = token.bytes();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && characters.all(|code| {
            code.is_ascii_lowercase()
                || code.is_ascii_digit()
                || matches!(code, b'.' | b'+' | b'_' | b'-')
        })
}

/// Node's `IMAGE_TYPE_NAMES`.
fn image_type_name(image: InlineImageMimeType) -> &'static str {
    match image {
        InlineImageMimeType::Png => "PNG",
        InlineImageMimeType::Jpeg => "JPEG",
        InlineImageMimeType::Gif => "GIF",
        InlineImageMimeType::Webp => "WebP",
    }
}

/// "[image omitted: PNG, 340 KB]": what was left out, and its size.
fn write_note(start: &str, kind: Option<&str>, bytes: usize) -> String {
    match kind {
        Some(kind) => format!("{start}: {kind}, {}]", format_size(bytes)),
        None => format!("{start}: {}]", format_size(bytes)),
    }
}

/// The longest start of `text` of at most `units` UTF-16 code units that ends where a character
/// does: its length in bytes, and in code units.
fn utf16_prefix(text: &str, units: usize) -> (usize, usize) {
    let mut counted = 0;
    for (at, character) in text.char_indices() {
        let next = counted + character.len_utf16();
        if next > units {
            return (at, counted);
        }
        counted = next;
    }
    (text.len(), counted)
}

/// Node's `NOTE_PATTERN` after a note's start, at the start of `details`:
/// `: (?:[^\],\n]{1,64}, )?\d[\d,.]* (?:bytes?|KB|MB)\]` - of
/// `^\[(?:image|file|encoded data) omitted: (?:[^\],\n]{1,64}, )?\d[\d,.]* (?:bytes?|KB|MB)\]`.
/// Their length in bytes, or `None`.
fn match_note_details(details: &str) -> Option<usize> {
    let what = details.strip_prefix(": ")?;
    let after = strip_note_kind(what)
        .and_then(strip_note_size)
        .or_else(|| strip_note_size(what))?;
    Some(details.len() - after.len())
}

/// `[^\],\n]{1,64}, `: what a note names, counted in UTF-16 code units as JavaScript's pattern
/// counts them, and the comma after it.
fn strip_note_kind(text: &str) -> Option<&str> {
    let end = text.find([']', ',', '\n']).unwrap_or(text.len());
    let units = text[..end].encode_utf16().count();
    if units == 0 || units > MAX_NAMED_MEDIA_TYPE_LENGTH {
        return None;
    }
    text[end..].strip_prefix(", ")
}

/// `\d[\d,.]* (?:bytes?|KB|MB)\]`: a size as `format_size` writes it, and the note's end.
fn strip_note_size(text: &str) -> Option<&str> {
    if !text.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let number = text
        .bytes()
        .take_while(|code| code.is_ascii_digit() || matches!(code, b',' | b'.'))
        .count();
    let unit = text[number..].strip_prefix(' ')?;
    ["bytes]", "byte]", "KB]", "MB]"]
        .into_iter()
        .find_map(|written| unit.strip_prefix(written))
}

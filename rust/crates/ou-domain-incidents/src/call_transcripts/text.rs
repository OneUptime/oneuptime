//! A call's transcript as remarks: who spoke, when, and what they said (Node's
//! `Common/Utils/VideoCall/TranscriptText.ts`). It reads what a meeting tool saved - WebVTT
//! from Zoom or Microsoft Teams, SRT, text a person pasted - and writes the one format kept in
//! `IncidentVideoCall.transcript`: a remark a line, its time, speaker and words between tabs.
//!
//! Lengths are UTF-16 code units, as Node counts them. The text is a file anyone could have
//! written, so every reading here takes time that grows with its length alone.

use serde_json::{json, Value};

/// The most characters of talk a transcript keeps: about eight hours.
pub const MAX_TRANSCRIPT_CHARACTERS: usize = 400_000;

/// The most characters of a transcript that is read at all.
pub const MAX_TRANSCRIPT_INPUT_CHARACTERS: usize = 2_000_000;

/// The most remarks a transcript keeps.
pub const MAX_TRANSCRIPT_LINES: usize = 20_000;

const MAX_SPEAKER_LENGTH: usize = 60;
const MAX_REMARK_LENGTH: usize = 2_000;
const MERGED_REMARK_LENGTH: usize = 600;
const MERGE_WINDOW_IN_SECONDS: f64 = 60.0;
const MAX_SOURCE_LINE_LENGTH: usize = 20_000;
const MAX_CLOCK_LENGTH: usize = 16;
const MAX_VOICE_TAG_LENGTH: usize = 200;
const MAX_FILE_NAME_LENGTH: usize = 200;
const FORMAT_SNIFF_LINES: usize = 40;
const CUE_ARROW: &str = "-->";
const VOICE_TAG_START: &str = "<v";
const VOICE_TAG_END: &str = "</v>";
const FULL_WIDTH_COLON: char = '\u{ff1a}';
const VTT_NON_CUE_BLOCKS: [&str; 4] = ["WEBVTT", "NOTE", "STYLE", "REGION"];
const CHARACTER_REFERENCES: [(&str, &str); 9] = [
    ("&lt;", "<"),
    ("&gt;", ">"),
    ("&quot;", "\""),
    ("&#39;", "'"),
    ("&apos;", "'"),
    ("&nbsp;", " "),
    ("&lrm;", ""),
    ("&rlm;", ""),
    ("&amp;", "&"),
];

/// One remark.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Remark {
    /// When it was said, in seconds from the start of the call.
    pub offset_in_seconds: Option<f64>,
    /// Who said it.
    pub speaker: Option<String>,
    /// What they said.
    pub text: String,
}

/// What a transcript was read from (`TranscriptSourceFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptFormat {
    /// `.vtt`.
    WebVtt,
    /// `.srt`.
    Srt,
    /// Text.
    Text,
}

/// What the Dashboard shows of a transcript without reading it (`VideoCallTranscriptInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TranscriptInfo {
    /// How many remarks.
    pub line_count: u64,
    /// How many people spoke.
    pub speaker_count: u64,
    /// How many characters they said.
    pub character_count: u64,
    /// How long it ran, from its first time to its last.
    pub duration_in_seconds: Option<u64>,
    /// The file it was added from.
    pub file_name: Option<String>,
}

/// A transcript ready to be kept (`PreparedTranscript`).
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedTranscript {
    /// What it was read from.
    pub format: TranscriptFormat,
    /// Its remarks.
    pub lines: Vec<Remark>,
    /// What `IncidentVideoCall.transcript` keeps.
    pub stored: String,
    /// What `IncidentVideoCall.transcriptInfo` keeps.
    pub info: TranscriptInfo,
}

impl TranscriptInfo {
    /// As Node keeps it.
    pub fn to_json(&self) -> Value {
        let mut info = json!({
            "lineCount": self.line_count,
            "speakerCount": self.speaker_count,
            "characterCount": self.character_count,
        });
        if let Some(duration) = self.duration_in_seconds {
            info["durationInSeconds"] = json!(duration);
        }
        if let Some(name) = &self.file_name {
            info["fileName"] = json!(name);
        }
        info
    }

    /// What was kept, read with care (`readInfo`): `None` when it is no info at all.
    pub fn from_json(value: &Value) -> Option<Self> {
        let info = value.as_object()?;
        let count = |key: &str| {
            info.get(key)
                .and_then(Value::as_f64)
                .filter(|found| found.is_finite() && *found >= 0.0)
                // A count is whole, and far below 2^53.
                .map_or(0, |found| found.floor() as u64)
        };
        Some(Self {
            line_count: count("lineCount"),
            speaker_count: count("speakerCount"),
            character_count: count("characterCount"),
            duration_in_seconds: Some(count("durationInSeconds")).filter(|seconds| *seconds > 0),
            file_name: info
                .get("fileName")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_string),
        })
    }

    /// `52 minutes, 6 speakers, 312 remarks` (`describeInfo`).
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(duration) = self.duration_in_seconds.filter(|seconds| *seconds >= 60) {
            let minutes = (duration + 30) / 60;
            parts.push(format!("{minutes} {}", plural(minutes, "minute")));
        }
        if self.speaker_count > 0 {
            parts.push(format!(
                "{} {}",
                self.speaker_count,
                plural(self.speaker_count, "speaker")
            ));
        }
        parts.push(format!(
            "{} {}",
            with_commas(self.line_count),
            plural(self.line_count, "remark")
        ));
        parts.join(", ")
    }
}

/// Reads `text` - a file's, or what a person pasted - as a transcript to keep (`prepare`), or
/// says why it cannot be.
pub fn prepare(text: &str, file_name: Option<&str>) -> Result<PreparedTranscript, String> {
    if utf16_len(text) > MAX_TRANSCRIPT_INPUT_CHARACTERS {
        return Err(format!(
            "This transcript is too long to add: more than {} characters. Add the part of the call about the incident.",
            with_commas(MAX_TRANSCRIPT_INPUT_CHARACTERS as u64)
        ));
    }
    let format = detect_format(text);
    prepare_lines(&parse_as(text, format), format, file_name)
}

/// Makes `lines` a transcript to keep (`prepareLines`), or says why they cannot be.
pub fn prepare_lines(
    lines: &[Remark],
    format: TranscriptFormat,
    file_name: Option<&str>,
) -> Result<PreparedTranscript, String> {
    let lines = split_long_remarks(merge_remarks(clean_lines(lines)));
    if lines.is_empty() {
        return Err(
            "This transcript has no words in it. Add the transcript file your meeting tool saved (.vtt, .srt or .txt), or paste its text."
                .to_string(),
        );
    }
    if lines.len() > MAX_TRANSCRIPT_LINES {
        return Err(format!(
            "This transcript is too long to add: more than {} remarks. Add the part of the call about the incident.",
            with_commas(MAX_TRANSCRIPT_LINES as u64)
        ));
    }
    let stored = serialize(&lines);
    if utf16_len(&stored) > MAX_TRANSCRIPT_CHARACTERS {
        return Err(format!(
            "This transcript is too long to add: more than {} characters of talk, about eight hours. Add the part of the call about the incident.",
            with_commas(MAX_TRANSCRIPT_CHARACTERS as u64)
        ));
    }
    let mut info = info_of(&lines);
    info.file_name = Some(clean_file_name(file_name.unwrap_or_default())).filter(|n| !n.is_empty());
    Ok(PreparedTranscript {
        format,
        lines,
        stored,
        info,
    })
}

/// What `raw` is (`detectFormat`).
pub fn detect_format(raw: &str) -> TranscriptFormat {
    let lines = source_lines(raw);
    let lines = lines.iter().map(|line| line.trim());
    for (seen, line) in lines
        .filter(|line| !line.is_empty())
        .take(FORMAT_SNIFF_LINES)
        .enumerate()
    {
        if seen == 0 && line.starts_with("WEBVTT") {
            return TranscriptFormat::WebVtt;
        }
        if read_cue_timing(line).is_some() {
            return TranscriptFormat::Srt;
        }
    }
    TranscriptFormat::Text
}

/// The remarks of `raw` (`parse`).
pub fn parse(raw: &str) -> Vec<Remark> {
    parse_as(raw, detect_format(raw))
}

fn parse_as(raw: &str, format: TranscriptFormat) -> Vec<Remark> {
    match format {
        TranscriptFormat::Text => parse_plain_text(raw),
        TranscriptFormat::WebVtt | TranscriptFormat::Srt => parse_cues(raw),
    }
}

fn parse_cues(raw: &str) -> Vec<Remark> {
    let mut remarks = Vec::new();
    let mut block: Vec<String> = Vec::new();
    let lines = source_lines(raw);
    for line in lines.iter().map(String::as_str).chain([""]) {
        if !line.trim().is_empty() {
            block.push(line.trim().to_string());
            continue;
        }
        remarks.extend(read_cue(&block));
        block.clear();
    }
    remarks
}

fn read_cue(block: &[String]) -> Option<Remark> {
    let first = block.first()?;
    let is_other_block = VTT_NON_CUE_BLOCKS.iter().any(|keyword| {
        first
            .strip_prefix(keyword)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    });
    if is_other_block {
        return None;
    }
    let (at, offset) = block
        .iter()
        .enumerate()
        .find_map(|(at, line)| read_cue_timing(line).map(|offset| (at, offset)))?;
    read_caption(&block[at + 1..].join(" "), Some(offset))
}

fn parse_plain_text(raw: &str) -> Vec<Remark> {
    let mut remarks = Vec::new();
    let mut current = None;
    for line in source_lines(raw) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(offset) = read_standalone_clock(line) {
            current = Some(offset);
            continue;
        }
        let rest = match read_leading_clock(line) {
            Some((offset, rest)) => {
                current = Some(offset);
                rest
            }
            None => line,
        };
        remarks.extend(read_caption(rest, current));
    }
    remarks
}

/// `lines` as `IncidentVideoCall.transcript` keeps them (`serialize`).
pub fn serialize(lines: &[Remark]) -> String {
    let lines: Vec<String> = lines
        .iter()
        .map(|line| {
            format!(
                "{}\t{}\t{}",
                line.offset_in_seconds
                    .map(format_offset)
                    .unwrap_or_default(),
                to_field(line.speaker.as_deref().unwrap_or_default()),
                to_field(&line.text)
            )
        })
        .collect();
    lines.join("\n")
}

fn info_of(lines: &[Remark]) -> TranscriptInfo {
    let mut speakers = std::collections::HashSet::new();
    let mut characters = 0;
    let mut times: Option<(f64, f64)> = None;
    for line in lines {
        characters += utf16_len(&line.text);
        speakers.extend(line.speaker.as_deref().map(str::to_lowercase));
        if let Some(offset) = line.offset_in_seconds {
            let (first, last) = times.unwrap_or((offset, offset));
            times = Some((first.min(offset), last.max(offset)));
        }
    }
    TranscriptInfo {
        line_count: lines.len() as u64,
        speaker_count: speakers.len() as u64,
        character_count: characters as u64,
        duration_in_seconds: times
            .filter(|(first, last)| last > first)
            // Times are never negative (`clean_lines`), so this is a whole number of seconds.
            .map(|(first, last)| (last - first).round() as u64),
        file_name: None,
    }
}

/// `HH:MM:SS` (`formatOffset`).
pub fn format_offset(offset_in_seconds: f64) -> String {
    let total = offset_in_seconds.max(0.0).floor() as u64;
    format!(
        "{:02}:{:02}:{:02}",
        total / 3_600,
        (total % 3_600) / 60,
        total % 60
    )
}

/// `1:02:03`, `12:03`, `00:00:05.120` or `01:02:03,500` in seconds (`parseClock`).
pub fn parse_clock(value: &str) -> Option<f64> {
    let value = value.trim();
    if value.is_empty() || utf16_len(value) > MAX_CLOCK_LENGTH {
        return None;
    }
    let is_digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let (main, fraction) = match value.rfind(['.', ',']) {
        Some(at) => {
            let fraction = &value[at + 1..];
            if !is_digits(fraction) || fraction.len() > 3 {
                return None;
            }
            (&value[..at], Some(fraction))
        }
        None => (value, None),
    };
    let fields: Vec<&str> = main.split(':').collect();
    if !(2..=3).contains(&fields.len()) {
        return None;
    }
    let mut seconds = 0_u32;
    for (index, field) in fields.iter().enumerate() {
        if !is_digits(field) || field.len() > 3 {
            return None;
        }
        let number: u32 = field.parse().ok()?;
        if index > 0 && (number >= 60 || field.len() != 2) {
            return None;
        }
        seconds = seconds * 60 + number;
    }
    let fraction = fraction.and_then(|digits| format!("0.{digits}").parse::<f64>().ok());
    Some(f64::from(seconds) + fraction.unwrap_or_default())
}

/// When a cue's timing line starts it (`readCueTiming`): `None` for any other line.
fn read_cue_timing(line: &str) -> Option<f64> {
    let (start, after) = line.split_once(CUE_ARROW)?;
    if start.is_empty() || utf16_len(start) > MAX_CLOCK_LENGTH + 2 {
        return None;
    }
    let start = parse_clock(start)?;
    let end = utf16_prefix(after, 32).trim();
    parse_clock(end.split(' ').next().unwrap_or_default()).map(|_| start)
}

/// The remark a caption says (`readCaption`): `None` when it has no words.
fn read_caption(caption: &str, offset: Option<f64>) -> Option<Remark> {
    let caption = caption.trim();
    let (mut speaker, text) = match read_voice_span(caption) {
        Some((speaker, rest)) => (speaker, rest),
        None => (String::new(), caption.to_string()),
    };
    let mut text = clean_caption_text(&text);
    if speaker.is_empty() {
        if let Some((name, rest)) = read_speaker_prefix(&text) {
            (speaker, text) = (name, rest);
        }
    }
    let text = collapse_spaces(&text);
    if text.is_empty() {
        return None;
    }
    Some(Remark {
        offset_in_seconds: offset,
        speaker: Some(clean_speaker(&speaker)).filter(|speaker| !speaker.is_empty()),
        text,
    })
}

/// `<v Priya Shah>words</v>`, or `<v.loud Priya Shah>` (`readVoiceSpan`): the speaker, and what
/// is left.
fn read_voice_span(caption: &str) -> Option<(String, String)> {
    let inside = caption.strip_prefix(VOICE_TAG_START)?;
    if !inside.starts_with([' ', '.']) {
        return None;
    }
    let end = inside.find('>')?;
    if utf16_len(&inside[..end]) + VOICE_TAG_START.len() > MAX_VOICE_TAG_LENGTH {
        return None;
    }
    let rest = inside[end + 1..].replace(VOICE_TAG_END, " ");
    let name = &inside[..end];
    let name = match name.strip_prefix('.') {
        Some(classes) => classes.split_once(' ').map_or("", |(_, name)| name),
        None => name,
    };
    Some((name.trim().to_string(), rest))
}

/// `Priya Shah: words` (`readSpeakerPrefix`): the speaker, and the words.
fn read_speaker_prefix(text: &str) -> Option<(String, String)> {
    let head = utf16_prefix(text, MAX_SPEAKER_LENGTH + 2);
    let colon = head.find(':');
    let full_width = head.find(FULL_WIDTH_COLON);
    let is_near = |at: usize| at > 0 && utf16_len(&text[..at]) <= MAX_SPEAKER_LENGTH;
    let (at, rest) = match (full_width, colon) {
        (Some(wide), colon) if is_near(wide) && colon.is_none_or(|colon| wide < colon) => {
            (wide, &text[wide + FULL_WIDTH_COLON.len_utf8()..])
        }
        (_, Some(colon)) if is_near(colon) => (colon, text[colon + 1..].strip_prefix(' ')?),
        _ => return None,
    };
    let name = text[..at].trim();
    let rest = rest.trim();
    if rest.is_empty() || !looks_like_name(name) || starts_as_link(text) {
        return None;
    }
    Some((name.to_string(), rest.to_string()))
}

/// One to five words, each starting with a capital - or a letter of a script that has none -
/// with no digit or punctuation (`looksLikeName`).
fn looks_like_name(candidate: &str) -> bool {
    let words: Vec<&str> = candidate.split(' ').filter(|w| !w.is_empty()).collect();
    utf16_len(candidate) <= MAX_SPEAKER_LENGTH
        && (1..=5).contains(&words.len())
        && words.iter().all(|word| {
            let starts_a_name = word
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() && !c.is_lowercase());
            starts_a_name
                && !word
                    .chars()
                    .any(|c| c.is_ascii_digit() || r#".,;!?()[]{}<>/\|@#$%^&*=+""#.contains(c))
        })
}

/// Whether `text` starts with a link's scheme, as `https://`.
fn starts_as_link(text: &str) -> bool {
    text.split_once("://").is_some_and(|(scheme, _)| {
        (1..=16).contains(&scheme.len())
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
    })
}

/// A speaker's remarks that follow each other within a minute, as one (`mergeRemarks`).
fn merge_remarks(lines: Vec<Remark>) -> Vec<Remark> {
    let mut merged: Vec<Remark> = Vec::with_capacity(lines.len());
    // The last remark's length, so it is not counted again for each that joins it.
    let mut length = 0;
    for line in lines {
        let added = utf16_len(&line.text);
        if let Some(previous) = merged.last_mut() {
            if can_join(previous, &line) && length + 1 + added <= MERGED_REMARK_LENGTH {
                previous.text.push(' ');
                previous.text.push_str(&line.text);
                length += 1 + added;
                continue;
            }
        }
        length = added;
        merged.push(line);
    }
    merged
}

fn can_join(previous: &Remark, next: &Remark) -> bool {
    if previous.speaker != next.speaker {
        return false;
    }
    match (previous.offset_in_seconds, next.offset_in_seconds) {
        (Some(before), Some(after)) => after >= before && after - before <= MERGE_WINDOW_IN_SECONDS,
        (None, None) => previous.speaker.is_some(),
        _ => false,
    }
}

/// No remark longer than is kept: a longer one is cut between words (`splitLongRemarks`).
fn split_long_remarks(lines: Vec<Remark>) -> Vec<Remark> {
    let mut split = Vec::with_capacity(lines.len());
    for line in lines {
        let mut text = line.text.as_str();
        let piece = |text: &str| Remark {
            text: text.to_string(),
            ..line.clone()
        };
        while utf16_len(text) > MAX_REMARK_LENGTH {
            let longest = utf16_prefix(text, MAX_REMARK_LENGTH);
            // A word may end right at the longest remark.
            let cut = if text[longest.len()..].starts_with(' ') {
                longest.len()
            } else {
                longest
                    .rfind(' ')
                    .filter(|at| utf16_len(&longest[..*at]) >= MAX_REMARK_LENGTH / 2)
                    .unwrap_or(longest.len())
            };
            split.push(piece(text[..cut].trim()));
            text = text[cut..].trim();
        }
        if !text.is_empty() {
            split.push(piece(text));
        }
    }
    split
}

fn clean_lines(lines: &[Remark]) -> Vec<Remark> {
    lines
        .iter()
        .filter_map(|line| {
            let text = to_field(&line.text);
            (!text.is_empty()).then(|| Remark {
                offset_in_seconds: line
                    .offset_in_seconds
                    .filter(|offset| offset.is_finite() && *offset >= 0.0),
                speaker: line
                    .speaker
                    .as_deref()
                    .map(clean_speaker)
                    .filter(|speaker| !speaker.is_empty()),
                text,
            })
        })
        .collect()
}

fn clean_speaker(speaker: &str) -> String {
    let cleaned = to_field(speaker);
    utf16_prefix(&cleaned, MAX_SPEAKER_LENGTH)
        .trim()
        .to_string()
}

/// The file's name without the folders it was in.
fn clean_file_name(file_name: &str) -> String {
    let cleaned = to_field(file_name);
    let name = cleaned.rsplit(['/', '\\']).next().unwrap_or_default();
    utf16_prefix(name, MAX_FILE_NAME_LENGTH).to_string()
}

/// A caption's words, without its times, tags and character references.
fn clean_caption_text(text: &str) -> String {
    let text = remove_inline_times(&text.replace(VOICE_TAG_END, " "));
    let mut text = remove_markup_from_text(&text);
    for (reference, character) in CHARACTER_REFERENCES {
        if text.contains(reference) {
            text = text.replace(reference, character);
        }
    }
    text
}

/// `text` without the times a caption is lit up at, as `<00:00:01.500>`.
fn remove_inline_times(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        kept.push_str(&rest[..open]);
        rest = &rest[open + 1..];
        // A clock is short: looking no further keeps this linear.
        let near = utf16_prefix(rest, MAX_CLOCK_LENGTH + 1);
        match near.find('>') {
            Some(close) if parse_clock(&near[..close]).is_some() => rest = &rest[close + 1..],
            _ => kept.push('<'),
        }
    }
    kept.push_str(rest);
    kept
}

/// `text` without its tags, comments, declarations and processing instructions, read narrowly
/// (Node's `removeMarkupFromText`): one starts at a `<` before a letter, `/` and a letter, `!`
/// or `?`, holds no `<`, and ends at the first `>`. Any other `<` is the writer's own, and
/// stays: `a < b`, `latency <200ms`. Taking one out can join the text either side into another,
/// which goes too.
fn remove_markup_from_text(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    // Where each `<` still waiting for a `>` was kept, the innermost last.
    let mut open: Vec<usize> = Vec::new();
    for character in text.chars() {
        match (character, open.last().copied()) {
            ('<', _) => open.push(kept.len()),
            ('>', Some(at)) if starts_markup(&kept[at + 1..]) => {
                kept.truncate(at);
                open.pop();
                continue;
            }
            // The innermost `<` starts nothing, so none before it ever can.
            ('>', _) => open.clear(),
            _ => {}
        }
        kept.push(character);
    }
    kept
}

fn starts_markup(after: &str) -> bool {
    let mut bytes = after.bytes();
    match bytes.next() {
        Some(b'!' | b'?') => true,
        Some(b'/') => bytes.next().is_some_and(|b| b.is_ascii_alphabetic()),
        Some(byte) => byte.is_ascii_alphabetic(),
        None => false,
    }
}

/// A line that is only a time, as a Google Docs transcript writes them.
fn read_standalone_clock(line: &str) -> Option<f64> {
    if utf16_len(line) > MAX_CLOCK_LENGTH + 2 {
        return None;
    }
    let inner = line
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(line);
    parse_clock(inner)
}

/// `[00:12:03] words`, or `00:12:03 words`: the time, and the words.
fn read_leading_clock(line: &str) -> Option<(f64, &str)> {
    let (clock, rest) = match line.strip_prefix('[') {
        Some(inside) => inside.split_once(']')?,
        None => line.split_once(' ')?,
    };
    Some((parse_clock(clock)?, rest.trim()))
}

fn source_lines(raw: &str) -> Vec<String> {
    raw.strip_prefix('\u{feff}')
        .unwrap_or(raw)
        .split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            utf16_prefix(line, MAX_SOURCE_LINE_LENGTH).to_string()
        })
        .collect()
}

/// `text` without control characters, its spaces one at a time.
fn to_field(text: &str) -> String {
    collapse_spaces(&text.replace(|c: char| c.is_ascii_control(), " "))
}

fn collapse_spaces(text: &str) -> String {
    let words: Vec<&str> = text.split(' ').filter(|word| !word.is_empty()).collect();
    words.join(" ").trim().to_string()
}

/// How long `text` is in JavaScript.
pub(crate) fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// The first `length` UTF-16 code units of `text`, never half a character.
pub(crate) fn utf16_prefix(text: &str, length: usize) -> &str {
    // Every character is at least one unit and one byte.
    if text.len() <= length {
        return text;
    }
    let mut units = 0;
    for (at, character) in text.char_indices() {
        units += character.len_utf16();
        if units > length {
            return &text[..at];
        }
    }
    text
}

fn plural(count: u64, one: &str) -> String {
    if count == 1 {
        one.to_string()
    } else {
        format!("{one}s")
    }
}

/// `1,200`, as English writes it.
fn with_commas(count: u64) -> String {
    let digits = count.to_string();
    let mut written = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            written.push(',');
        }
        written.push(digit);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZOOM_VTT: &str = "WEBVTT\n\n1\n00:00:05.120 --> 00:00:09.300\nPriya Shah: Checkout has been timing out since the 14:05 deploy.\n\n2\n00:00:10.000 --> 00:00:14.000\nSam Lee: I see the database pool at a hundred percent.\n\n3\n00:01:20.500 --> 00:01:24.000\nPriya Shah: The pool maxes at 50 and we just went to 100 workers.\n";
    const TEAMS_VTT: &str = "WEBVTT\n\n8f2c/12-0\n00:00:03.520 --> 00:00:05.320\n<v Priya Shah>Okay, checkout is down.</v>\n\n8f2c/13-0\n00:00:05.400 --> 00:00:07.000\n<v Priya Shah>Who is looking at the database?</v>\n\n8f2c/1-0\n00:00:09.000 --> 00:00:12.000\n<v Sam Lee>I am. The pool is full.</v>\n";
    const SRT: &str = "1\n00:00:01,000 --> 00:00:04,000\nPriya Shah: Rolling back the worker change.\n\n2\n00:00:30,000 --> 00:00:33,500\nSam Lee: Latency is back to normal.\n";

    fn remark(offset: impl Into<Option<f64>>, speaker: &str, text: &str) -> Remark {
        Remark {
            offset_in_seconds: offset.into(),
            speaker: Some(speaker.to_string()).filter(|name| !name.is_empty()),
            text: text.to_string(),
        }
    }

    #[test]
    fn each_format_is_told_from_the_others() {
        assert_eq!(detect_format(ZOOM_VTT), TranscriptFormat::WebVtt);
        let with_mark = format!("\u{feff}{ZOOM_VTT}");
        assert_eq!(detect_format(&with_mark), TranscriptFormat::WebVtt);
        assert_eq!(detect_format(SRT), TranscriptFormat::Srt);
        assert_eq!(
            detect_format("Priya: hello\nSam: the pool is full"),
            TranscriptFormat::Text
        );
        assert_eq!(detect_format(""), TranscriptFormat::Text);
    }

    #[test]
    fn zooms_and_teams_cues_say_who_spoke_and_when() {
        assert_eq!(
            parse(ZOOM_VTT),
            [
                remark(
                    5.12,
                    "Priya Shah",
                    "Checkout has been timing out since the 14:05 deploy."
                ),
                remark(
                    10.0,
                    "Sam Lee",
                    "I see the database pool at a hundred percent."
                ),
                remark(
                    80.5,
                    "Priya Shah",
                    "The pool maxes at 50 and we just went to 100 workers."
                ),
            ]
        );
        assert_eq!(
            parse(TEAMS_VTT),
            [
                remark(3.52, "Priya Shah", "Okay, checkout is down."),
                remark(5.4, "Priya Shah", "Who is looking at the database?"),
                remark(9.0, "Sam Lee", "I am. The pool is full."),
            ]
        );
        assert_eq!(
            parse(SRT),
            [
                remark(1.0, "Priya Shah", "Rolling back the worker change."),
                remark(30.0, "Sam Lee", "Latency is back to normal."),
            ]
        );
    }

    #[test]
    fn a_caption_is_read_for_its_words() {
        assert_eq!(
            parse("WEBVTT\n\n00:00:01.000 --> 00:00:03.000 align:start position:10%\n<v.loud.slow Esme Ruiz><c.yellow>Never</c> <00:00:01.500><i>drink</i> &amp; deploy &lt;on Fridays&gt;</v>\n"),
            [remark(1.0, "Esme Ruiz", "Never drink & deploy <on Fridays>")]
        );
        assert_eq!(
            parse("WEBVTT - incident bridge\n\nNOTE this cue was edited\n00:00:00.000 --> 00:00:01.000 is not a cue in a note\n\nSTYLE\n::cue { color: lime }\n\nREGION\nid:fred width:40%\n\n00:00:02.000 --> 00:00:05.000\nPriya Shah: The deploy at 14:05\ndoubled the workers.\n"),
            [remark(
                2.0,
                "Priya Shah",
                "The deploy at 14:05 doubled the workers."
            )]
        );
        assert_eq!(
            parse("WEBVTT\r\n\r\n01:02.500 --> 01:04.000\r\nSam Lee: Restarting the pods.\r\n"),
            [remark(62.5, "Sam Lee", "Restarting the pods.")]
        );
        assert!(parse(
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\n<i></i>\n\n00:00:03.000 --> 00:00:04.000\n\n"
        )
        .is_empty());
    }

    #[test]
    fn pasted_text_is_read_for_its_times_and_speakers() {
        assert_eq!(
            parse("[00:12:03] Priya Shah: The pool is full.\n00:13:10 Sam Lee: Rolling back."),
            [
                remark(723.0, "Priya Shah", "The pool is full."),
                remark(790.0, "Sam Lee", "Rolling back."),
            ]
        );
        assert_eq!(
            parse("Checkout incident bridge - Transcript\n00:00:00\n\nPriya Shah: Checkout is down.\nSam Lee: The pool is full.\n00:05:00\nPriya Shah: Rolling back fixed it."),
            [
                remark(None, "", "Checkout incident bridge - Transcript"),
                remark(0.0, "Priya Shah", "Checkout is down."),
                remark(0.0, "Sam Lee", "The pool is full."),
                remark(300.0, "Priya Shah", "Rolling back fixed it."),
            ]
        );
        assert_eq!(
            parse("张伟：数据库连接池满了"),
            [remark(None, "张伟", "数据库连接池满了")]
        );
    }

    #[test]
    fn only_a_name_is_a_speaker_and_a_lone_less_than_is_text() {
        for line in [
            "note: we restarted it",
            "https://status.example.com: still red",
            "We deployed at 14:05: then it broke",
            "Dr. Smith: punctuation is not a name",
        ] {
            assert_eq!(parse(line), [remark(None, "", line)]);
        }
        assert_eq!(
            parse("Sam Lee: latency is <200ms again, a < b"),
            [remark(None, "Sam Lee", "latency is <200ms again, a < b")]
        );
        // Taking a tag out joins what is either side of it into another, which goes too.
        assert_eq!(remove_markup_from_text("a<scr<script>ipt>b"), "ab");
        assert_eq!(
            remove_markup_from_text("a <b<3> c <!-- x -->"),
            "a <b<3> c "
        );
    }

    #[test]
    fn a_clock_is_read_and_written() {
        for (clock, seconds) in [
            ("00:00:05.120", 5.12),
            ("1:02:03", 3723.0),
            ("01:02:03,500", 3723.5),
            ("12:03", 723.0),
            ("100:00:00", 360_000.0),
            (" 00:00:01.000 ", 1.0),
        ] {
            assert_eq!(parse_clock(clock), Some(seconds), "{clock}");
        }
        for not_one in [
            "00:61:00",
            "00:00:60",
            "1:2:3",
            "abc",
            "12",
            "00:00:01.1234",
            "1:00:00:00",
            "",
            "0000000000000000000:00",
        ] {
            assert_eq!(parse_clock(not_one), None, "{not_one}");
        }
        for (offset, written) in [
            (0.0, "00:00:00"),
            (5.9, "00:00:05"),
            (3723.0, "01:02:03"),
            (-4.0, "00:00:00"),
            (360_000.0, "100:00:00"),
        ] {
            assert_eq!(format_offset(offset), written);
        }
        assert_eq!(
            read_cue_timing("00:00:01.000 --> 00:00:04.000 line:0"),
            Some(1.0)
        );
        for not_one in [
            "00:00:01.000 --> later",
            "a --> b",
            "Sam: the arrow --> is in the words",
        ] {
            assert_eq!(read_cue_timing(not_one), None, "{not_one}");
        }
    }

    #[test]
    fn a_speakers_words_within_a_minute_are_one_remark_and_a_long_one_is_cut_at_words() {
        assert_eq!(
            merge_remarks(parse(TEAMS_VTT)),
            [
                remark(
                    3.52,
                    "Priya Shah",
                    "Okay, checkout is down. Who is looking at the database?"
                ),
                remark(9.0, "Sam Lee", "I am. The pool is full."),
            ]
        );
        let long = ["word"; 100].join(" ");
        for apart in [
            vec![remark(0.0, "A", "first"), remark(61.0, "A", "much later")],
            vec![remark(0.0, "A", &long), remark(1.0, "A", &long)],
            vec![remark(None, "", "one"), remark(None, "", "two")],
        ] {
            assert_eq!(merge_remarks(apart.clone()), apart);
        }
        let words: Vec<String> = (0..900).map(|index| format!("w{index}")).collect();
        let words = words.join(" ");
        let split = split_long_remarks(vec![remark(3.0, "A", &words)]);
        assert!(split.len() > 1);
        assert!(split
            .iter()
            .all(|line| utf16_len(&line.text) <= MAX_REMARK_LENGTH
                && line.speaker.as_deref() == Some("A")
                && line.offset_in_seconds == Some(3.0)));
        let texts: Vec<&str> = split.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts.join(" "), words);
    }

    #[test]
    fn a_transcript_is_kept_a_remark_a_line_with_what_it_holds() -> Result<(), String> {
        assert_eq!(
            serialize(&[
                remark(723.0, "Priya Shah", "The pool is full."),
                remark(None, "Sam Lee", "Note: this has a colon"),
                remark(3600.0, "", "An hour in"),
                remark(None, "A\tB", "one\ttwo\nthree"),
            ]),
            "00:12:03\tPriya Shah\tThe pool is full.\n\tSam Lee\tNote: this has a colon\n01:00:00\t\tAn hour in\n\tA B\tone two three"
        );
        let prepared = prepare(
            ZOOM_VTT,
            Some("C:\\Users\\priya\\Downloads\\GMT2026_Recording.transcript.vtt"),
        )?;
        assert_eq!(prepared.format, TranscriptFormat::WebVtt);
        assert_eq!(prepared.lines.len(), 3);
        let info = prepared.info.to_json();
        assert_eq!(
            info,
            json!({
                "lineCount": 3, "speakerCount": 2, "characterCount": 150,
                "durationInSeconds": 75, "fileName": "GMT2026_Recording.transcript.vtt"
            })
        );
        assert_eq!(TranscriptInfo::from_json(&info), Some(prepared.info));
        assert_eq!(
            prepare("Sam Lee: one\u{0}two\u{7}three", None)?.lines,
            [remark(None, "Sam Lee", "one two three")]
        );
        Ok(())
    }

    #[test]
    fn a_transcript_with_no_words_or_too_many_is_refused() {
        let refusal = |text: &str| prepare(text, None).err().unwrap_or_default();
        assert!(refusal("   \n\n").starts_with("This transcript has no words in it."));
        assert!(refusal("WEBVTT\n\n").starts_with("This transcript has no words in it."));
        assert!(refusal(&"a".repeat(MAX_TRANSCRIPT_INPUT_CHARACTERS + 1))
            .contains("more than 2,000,000 characters"));
        let lines: Vec<String> = (0..=MAX_TRANSCRIPT_LINES)
            .map(|index| format!("line {index}"))
            .collect();
        assert!(refusal(&lines.join("\n")).contains("more than 20,000 remarks"));
        let line = "x".repeat(999);
        assert!(refusal(&vec![line.as_str(); 450].join("\n"))
            .contains("more than 400,000 characters of talk, about eight hours"));
        assert_eq!(
            prepare(&vec![line.as_str(); 390].join("\n"), None).map(|kept| kept.lines.len()),
            Ok(390)
        );
    }

    #[test]
    fn what_a_transcript_holds_is_described() {
        let info = |info: Value| TranscriptInfo::from_json(&info).map(|info| info.describe());
        assert_eq!(
            info(json!({ "lineCount": 312, "speakerCount": 6, "durationInSeconds": 3120 })),
            Some("52 minutes, 6 speakers, 312 remarks".to_string())
        );
        assert_eq!(
            info(json!({ "lineCount": 1, "speakerCount": 1, "durationInSeconds": 30 })),
            Some("1 speaker, 1 remark".to_string())
        );
        assert_eq!(
            info(json!({ "lineCount": 1200, "speakerCount": "6", "characterCount": -1 })),
            Some("1,200 remarks".to_string())
        );
        assert_eq!(info(Value::Null), None);
    }

    /// The text is a file anyone could have written: the worst shapes for each reading.
    #[test]
    fn hostile_text_is_read_in_time_that_grows_with_its_length() {
        const SIZE: usize = 400_000;
        for shape in [
            "<",
            "<v ",
            ":",
            "Aa Bb: ",
            "00:00:00.000 --> ",
            "[",
            "&amp;",
            "<00:00:01.000",
            "00:00:01.000 --> 00:00:02.000\n",
            "1\n00:00:01.000 --> 00:00:02.000\nA: b\n\n",
            "<b<i<u",
            "a ",
        ] {
            let text = shape.repeat(SIZE / shape.len());
            let started = std::time::Instant::now();
            let _ = prepare(&text, None);
            assert!(started.elapsed().as_secs() < 20, "{shape}");
        }
    }
}

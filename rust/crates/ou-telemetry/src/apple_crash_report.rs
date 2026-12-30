//! An Apple crash report's threads, read back (#9922, #9923): Node's
//! `Common/Utils/Telemetry/AppleCrashReport.ts`.
//!
//! An iOS app's crash or hang reaches OneUptime as one of two texts:
//!
//! - the threads OneUptime draws from MetricKit's call stack tree: `Thread 0 Crashed:`, frames
//!   such as `0   MyApp   0x0000000102a4c5d8 0x102a20000 + 181720` or
//!   `1   UIKitCore   UIKitCore + 6948`, and `Binary Images:` lines
//!   `MyApp <70B89F27-1634-3580-A695-57CDB41D7743>`;
//! - the Apple-format report opentelemetry-swift's KSCrash instrumentation sends as
//!   `device.crash`: a header (`Exception Type:  EXC_BAD_ACCESS (SIGSEGV)`, `Triggered by
//!   Thread:  0`), every thread, frames - or, in its other report styles, the device's own
//!   symbol (`0x... -[UIApplication sendEvent:] + 120`) or both side by side
//!   (`0x... 0x102a20000 + 181720 (main + 52)`) - an NSException's `Last Exception Backtrace:`,
//!   and `Binary Images:` lines `0x102a20000 - 0x102b0ffff MyApp arm64  <70b89f27...> /private
//!   /var/containers/Bundle/Application/.../MyApp.app/MyApp`.
//!
//! Both are read into threads of frames - each frame's binary, its offset into the binary (from
//! its load address, which is what a dSYM's symbols are measured from) and the symbol the line
//! names - with the binary images and the exception the header names. Symbolication resolves the
//! offsets, grouping keys an exception by its frames.
//!
//! The text is read as Node reads it: JavaScript's white space (`\s`), line terminators and
//! patterns, each reader below standing for the pattern Node's comment names and answering
//! exactly as it does, in time linear in the line. Pure, bounded, and never panics: what is not
//! such a report is `None`.

use crate::apple_symbols::is_js_space;
use crate::swift_demangle::js_trim;
use std::collections::HashMap;

mod shortened;

pub(crate) use shortened::shorten_apple_report;

/// One frame of a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleCrashFrame {
    /// Its number in its thread, the innermost 0.
    pub index: u64,
    /// The binary it is in.
    pub binary_name: String,
    /// Bytes from the binary's load address to the instruction: the offset a dSYM's symbols are
    /// measured in. `None` when the line gives only a symbol and the binary's load address is
    /// not known.
    pub offset: Option<u64>,
    /// The instruction's address, when written.
    pub address: Option<u64>,
    /// The binary's load address, when written.
    pub load_address: Option<u64>,
    /// The function the line names; `None` when none.
    pub symbol: Option<String>,
    /// How far into the function.
    pub symbol_offset: Option<u64>,
    /// Which line of the text it is, for writing it again symbolicated.
    pub line_index: usize,
}

/// One thread of a report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleCrashThread {
    /// The thread's number; a sampled stack's position for MetricKit's tree.
    pub index: u64,
    /// The thread the report is about: the one that crashed or hung.
    pub is_attributed: bool,
    /// Its frames, the innermost first.
    pub frames: Vec<AppleCrashFrame>,
}

/// One line of `Binary Images:`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleBinaryImage {
    /// The binary's name.
    pub name: String,
    /// The binary's UUID, upper-case and dashed, when given.
    pub debug_id: Option<String>,
    /// Where it was loaded, when given (KSCrash).
    pub load_address: Option<u64>,
    /// Where the binary was on the device, when given (KSCrash).
    pub path: Option<String>,
    /// Its architecture, when given (KSCrash).
    pub architecture: Option<String>,
}

/// A report: its threads, binary images and exception.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleCrashReport {
    /// The threads with at least one frame.
    pub threads: Vec<AppleCrashThread>,
    /// The binary images.
    pub images: Vec<AppleBinaryImage>,
    /// The header's Mach exception (`EXC_BAD_ACCESS`).
    pub mach_exception: Option<String>,
    /// The header's signal (`SIGSEGV`).
    pub signal: Option<String>,
    /// An uncaught NSException's throw site, when the report holds it.
    pub last_exception_backtrace: Option<Vec<AppleCrashFrame>>,
    /// The text's lines, as read (split at `\n`).
    pub lines: Vec<String>,
}

impl AppleCrashReport {
    /// Every frame of it: its threads', then those of what threw an uncaught exception.
    pub(crate) fn frames(&self) -> impl Iterator<Item = &AppleCrashFrame> {
        let threads = self.threads.iter().flat_map(|thread| thread.frames.iter());
        threads.chain(self.last_exception_backtrace.iter().flatten())
    }
}

/// The longest text read, in UTF-16 code units, and the most threads, frames and images kept.
const MAX_REPORT_LENGTH: usize = 4 * 1024 * 1024;
const MAX_THREADS: usize = 512;
const MAX_FRAMES_PER_THREAD: usize = 1024;
const MAX_IMAGES: usize = 4096;

/// JavaScript's `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// What JavaScript's `\s` matches.
fn is_ws(c: char) -> bool {
    is_js_space(c)
}

/// What JavaScript's `.` stops at.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

fn is_hex(c: char) -> bool {
    c.is_ascii_hexdigit()
}

/// `[0-9a-fA-F-]`: a UUID's characters.
fn is_uuid(c: char) -> bool {
    is_hex(c) || c == '-'
}

fn is_not_ws(c: char) -> bool {
    !is_ws(c)
}

/// The index after the run of `is_in_run` characters that starts at `at`.
fn run_end(text: &[char], at: usize, is_in_run: fn(char) -> bool) -> usize {
    let mut index = at;
    while index < text.len() && is_in_run(text[index]) {
        index += 1;
    }
    index
}

/// The index the run of `is_in_run` characters that ends right before `at` starts at.
fn run_start(text: &[char], at: usize, is_in_run: fn(char) -> bool) -> usize {
    let mut index = at.min(text.len());
    while index > 0 && is_in_run(text[index - 1]) {
        index -= 1;
    }
    index
}

fn first_line_terminator(text: &[char]) -> Option<usize> {
    text.iter().position(|c| is_line_terminator(*c))
}

fn last_line_terminator(text: &[char]) -> Option<usize> {
    text.iter().rposition(|c| is_line_terminator(*c))
}

/// Whether `text[from..to]` holds a line terminator.
fn holds_line_terminator(text: &[char], from: usize, to: usize) -> bool {
    text.get(from..to.min(text.len()))
        .is_some_and(|span| span.iter().any(|c| is_line_terminator(*c)))
}

fn string_of(text: &[char]) -> String {
    text.iter().collect()
}

fn char_at(text: &[char], index: usize) -> Option<char> {
    text.get(index).copied()
}

/// A position with the symbol written beside it.
struct SideBySide {
    /// What the line says before the symbol: its position.
    before: String,
    symbol: String,
    offset: String,
}

/// `^(.*?)\s+\((.+) \+ (\d{1,20})\)$` - a position with the symbol written beside it,
/// `0x102a20000 + 181720 (main + 52)`: what comes before the first `(` white space leads to,
/// the symbol inside the parentheses and its offset, or `None`. Neither what comes before it nor
/// the symbol may hold a line terminator; the white space between them may.
fn read_side_by_side_symbol(text: &[char]) -> Option<SideBySide> {
    let last = text.len().checked_sub(1)?;
    if text[last] != ')' {
        return None;
    }
    let offset_start = run_start(text, last, is_digit);
    let offset_length = last - offset_start;
    let plus_start = offset_start.checked_sub(3)?;
    if !(1..=20).contains(&offset_length) || text[plus_start..offset_start] != [' ', '+', ' '] {
        return None;
    }

    let first = first_line_terminator(text);
    // The last line terminator before " + ", which the symbol may not hold.
    let last_before_plus = last_line_terminator(&text[..plus_start]);

    let mut search_from = 1;
    while let Some(found) = text
        .get(search_from..)
        .and_then(|rest| rest.iter().position(|c| *c == '('))
    {
        let opening = search_from + found;
        if opening + 2 > plus_start {
            break;
        }
        search_from = opening + 1;
        if !is_ws(text[opening - 1]) {
            continue;
        }
        let space_start = run_start(text, opening, is_ws);
        // What comes before only grows from here.
        if first.is_some_and(|first| first < space_start) {
            return None;
        }
        // The symbol holds a line terminator; a later "(" may leave it out.
        if last_before_plus.is_some_and(|terminator| terminator > opening) {
            continue;
        }
        return Some(SideBySide {
            before: string_of(&text[..space_start]),
            symbol: string_of(&text[opening + 1..plus_start]),
            offset: string_of(&text[offset_start..last]),
        });
    }
    None
}

/// A binary image as KSCrash writes it.
struct KsCrashImage {
    load_address: String,
    /// The binary's name, as the line writes it: perhaps with spaces in it.
    name: String,
    architecture: String,
    uuid: String,
    /// Where the binary was on the device: the rest of the line.
    path: String,
}

/// `0x` and one to sixteen hex digits at `at`, with white space after them: the index after the
/// digits.
fn address_end(text: &[char], at: usize) -> Option<usize> {
    if char_at(text, at) != Some('0') || char_at(text, at + 1) != Some('x') {
        return None;
    }
    let end = run_end(text, at + 2, is_hex);
    let length = end - at - 2;
    ((1..=16).contains(&length) && end < text.len() && is_ws(text[end])).then_some(end)
}

/// `(\S+)\s+<([0-9a-fA-F-]{32,36})>\s*(.*)$` at `at`: a binary's architecture, white space, its
/// UUID in angle brackets and the rest of the line after the white space that follows, which may
/// hold no line terminator (`last` is the line's last one).
fn read_architecture_and_uuid(
    text: &[char],
    at: usize,
    last: Option<usize>,
) -> Option<(String, String, String)> {
    let architecture_end = run_end(text, at, is_not_ws);
    let less_than = run_end(text, architecture_end, is_ws);
    if architecture_end == at
        || less_than == architecture_end
        || char_at(text, less_than) != Some('<')
    {
        return None;
    }
    // At most one character more than a UUID may hold: enough to refuse it.
    let mut uuid_end = less_than + 1;
    while uuid_end < text.len() && uuid_end - less_than - 1 <= 36 && is_uuid(text[uuid_end]) {
        uuid_end += 1;
    }
    let uuid_length = uuid_end - less_than - 1;
    if !(32..=36).contains(&uuid_length) || char_at(text, uuid_end) != Some('>') {
        return None;
    }
    let path_start = run_end(text, uuid_end + 1, is_ws);
    if last.is_some_and(|last| last >= path_start) {
        return None;
    }
    Some((
        string_of(&text[at..architecture_end]),
        string_of(&text[less_than + 1..uuid_end]),
        string_of(text.get(path_start..).unwrap_or_default()),
    ))
}

/// A binary image as KSCrash writes it, or `None`:
/// `^0x([0-9a-fA-F]{1,16})\s+-\s+0x([0-9a-fA-F]{1,16})\s+(.+?)\s+(\S+)\s+<([0-9a-fA-F-]{32,36})>\s*(.*)$`.
/// The name is the shortest that leaves an architecture and a UUID after it, and may hold
/// spaces. Only when no run of white space after its first word leads to them may the name be
/// one white space character of the run before it, as the pattern let it be.
fn read_kscrash_image(line: &[char]) -> Option<KsCrashImage> {
    let load_end = address_end(line, 0)?;
    let dash = run_end(line, load_end, is_ws);
    let end_start = run_end(line, dash + 1, is_ws);
    if char_at(line, dash) != Some('-') || end_start == dash + 1 {
        return None;
    }
    let end_end = address_end(line, end_start)?;
    let name_start = run_end(line, end_end, is_ws);
    let last = last_line_terminator(line);

    let mut space_start = run_end(line, name_start, is_not_ws);
    while space_start < line.len() {
        let space_end = run_end(line, space_start, is_ws);
        if let Some((architecture, uuid, path)) = read_architecture_and_uuid(line, space_end, last)
        {
            return Some(KsCrashImage {
                load_address: string_of(&line[2..load_end]),
                name: string_of(&line[name_start..space_start]),
                architecture,
                uuid,
                path,
            });
        }
        // The run becomes part of the name, which may hold no line terminator.
        if holds_line_terminator(line, space_start, space_end) {
            break;
        }
        space_start = run_end(line, space_end, is_not_ws);
    }

    // No name: the white space before the first word is three characters or more, its last one
    // or more before the architecture, and the name the last other one that is no line
    // terminator.
    let mut name = name_start.checked_sub(2)?;
    while name > end_end {
        if !is_line_terminator(line[name]) {
            let (architecture, uuid, path) = read_architecture_and_uuid(line, name_start, last)?;
            return Some(KsCrashImage {
                load_address: string_of(&line[2..load_end]),
                name: line[name].to_string(),
                architecture,
                uuid,
                path,
            });
        }
        name -= 1;
    }
    None
}

/// `^(.+?)\s+<([0-9a-fA-F-]{32,36})>$` - a binary image as MetricKit's tree is drawn,
/// `MyApp <70B89F27-1634-3580-A695-57CDB41D7743>`: its name and UUID, or `None`. The name may
/// hold no line terminator.
fn read_drawn_image(line: &[char]) -> Option<(String, String)> {
    let last = line.len().checked_sub(1)?;
    if line[last] != '>' {
        return None;
    }
    let uuid_start = run_start(line, last, is_uuid);
    let uuid_length = last - uuid_start;
    let less_than = uuid_start.checked_sub(1)?;
    if !(32..=36).contains(&uuid_length) || line[less_than] != '<' {
        return None;
    }
    let space_start = run_start(line, less_than, is_ws);
    if space_start == less_than {
        return None;
    }
    // A line that starts with white space: the name is its first character.
    let name_end = if space_start > 0 {
        space_start
    } else if less_than - space_start >= 2 {
        1
    } else {
        return None;
    };
    if holds_line_terminator(line, 0, name_end) {
        return None;
    }
    Some((
        string_of(&line[..name_end]),
        string_of(&line[uuid_start..last]),
    ))
}

/// JavaScript's `parseInt(text, 16)` of one to sixteen hex digits, kept when it is a safe
/// integer.
fn read_hex(text: &str) -> Option<u64> {
    u64::from_str_radix(text, 16)
        .ok()
        .filter(|value| *value <= MAX_SAFE_INTEGER)
}

/// JavaScript's `Number(text)` of up to twenty digits, kept when it is a safe integer.
fn read_decimal(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u128>()
        .ok()
        .filter(|value| *value <= u128::from(MAX_SAFE_INTEGER))
        .and_then(|value| u64::try_from(value).ok())
}

/// A device symbol KSCrash could not name reads `(null)`: no symbol at all.
fn read_symbol(text: &str) -> Option<String> {
    let symbol = js_trim(text);
    (!symbol.is_empty() && symbol != "(null)" && symbol != "<redacted>").then(|| symbol.to_string())
}

/// `^(.+) \+ (\d{1,20})$` (or with `.*\S` for the first group): the text before the last
/// `" + "`, which ends the text with up to twenty digits, and the digits. The text before may
/// hold no line terminator, nor be empty; `ends_with_non_space` asks that its last character be
/// no white space.
fn split_plus_offset(text: &[char], ends_with_non_space: bool) -> Option<(String, String)> {
    let digits_start = run_start(text, text.len(), is_digit);
    let digits = text.len() - digits_start;
    let plus_start = digits_start.checked_sub(3)?;
    if !(1..=20).contains(&digits) || text[plus_start..digits_start] != [' ', '+', ' '] {
        return None;
    }
    let before = &text[..plus_start];
    if before.is_empty() || before.iter().any(|c| is_line_terminator(*c)) {
        return None;
    }
    if ends_with_non_space && before.last().is_none_or(|c| is_ws(*c)) {
        return None;
    }
    Some((string_of(before), string_of(&text[digits_start..])))
}

/// The binary name and position of a frame drawn with no address:
/// `UIKitCore                      UIKitCore + 6948` - the name, padded, then the name again
/// before the offset, so a name with spaces in it is read whole.
///
/// Node trims both halves again at each white space. Every index of one run of white space
/// splits the text into the same two trimmed halves, so only a run's first is asked here, and
/// the halves are found from where the text's trimmed form starts and ends: the same first
/// split, read in time in line with the line's length. (Asked at each index, two long names
/// that differ only at their ends, a long run apart, are compared once per character of the
/// run: a 4 MB line would take hours.)
fn read_name_and_offset(rest: &str) -> Option<(String, u64)> {
    let chars: Vec<char> = rest.chars().collect();
    let (doubled, digits) = split_plus_offset(&chars, true)?;
    let offset = read_decimal(&digits)?;
    let doubled: Vec<char> = doubled.chars().collect();
    let len = doubled.len();
    // Where the whole text's trimmed form starts and ends.
    let start = doubled.iter().position(|c| !is_ws(*c)).unwrap_or(len);
    let end = doubled
        .iter()
        .rposition(|c| !is_ws(*c))
        .map_or(0, |at| at + 1);
    // Where the trimmed text before each index ends.
    let mut left_end = 0;
    for index in 1..len {
        if !is_ws(doubled[index - 1]) {
            left_end = index;
        }
        // Not white space, or not the first of its run: the halves of the run's first.
        if !is_ws(doubled[index]) || is_ws(doubled[index - 1]) {
            continue;
        }
        let right_from = run_end(&doubled, index, is_ws);
        let left = if left_end > start {
            &doubled[start..left_end]
        } else {
            &[]
        };
        let right = if right_from < end {
            &doubled[right_from..end]
        } else {
            &[]
        };
        if !left.is_empty() && left == right {
            return Some((string_of(left), offset));
        }
    }
    None
}

/// `^(\d{1,5})\s+(\S.*)$` on a trimmed line: the frame's number and the rest of the line.
fn frame_start(line: &[char]) -> Option<(String, &[char])> {
    let digits_end = run_end(line, 0, is_digit);
    if !(1..=5).contains(&digits_end) {
        return None;
    }
    let rest_start = run_end(line, digits_end, is_ws);
    if rest_start == digits_end || rest_start >= line.len() {
        return None;
    }
    let rest = &line[rest_start..];
    if rest.iter().any(|c| is_line_terminator(*c)) {
        return None;
    }
    Some((string_of(&line[..digits_end]), rest))
}

/// `\s0x([0-9a-fA-F]{1,16})(?=\s|$)`, the first in `text`: where the white space before it is,
/// where the match ends, and the digits.
fn address_token(text: &[char]) -> Option<(usize, usize, String)> {
    let mut at = 0;
    while at + 2 < text.len() {
        if is_ws(text[at]) && text[at + 1] == '0' && text[at + 2] == 'x' {
            let end = run_end(text, at + 3, is_hex);
            let length = end - at - 3;
            if (1..=16).contains(&length) && (end == text.len() || is_ws(text[end])) {
                return Some((at, end, string_of(&text[at + 3..end])));
            }
        }
        at += 1;
    }
    None
}

/// `^0x([0-9a-fA-F]{1,16}) \+ (\d{1,20})$`: a load address and an offset.
fn load_plus_offset(text: &[char]) -> Option<(String, String)> {
    if char_at(text, 0) != Some('0') || char_at(text, 1) != Some('x') {
        return None;
    }
    let hex_end = run_end(text, 2, is_hex);
    if !(1..=16).contains(&(hex_end - 2)) {
        return None;
    }
    if text.get(hex_end..hex_end + 3) != Some(&[' ', '+', ' ']) {
        return None;
    }
    let digits = &text[hex_end + 3..];
    if !(1..=20).contains(&digits.len()) || !digits.iter().all(|c| is_digit(*c)) {
        return None;
    }
    Some((string_of(&text[2..hex_end]), string_of(digits)))
}

/// One frame line, or `None` when the line is not one (Node's `readAppleFrameLine`).
pub fn read_apple_frame_line(line: &str, line_index: usize) -> Option<AppleCrashFrame> {
    let trimmed: Vec<char> = js_trim(line).chars().collect();
    let (digits, rest) = frame_start(&trimmed)?;
    let index = read_decimal(&digits)?;
    let mut rest: Vec<char> = rest.to_vec();

    // A symbol written beside the position: "(main + 52)".
    let mut symbol = None;
    let mut symbol_offset = None;
    let side_by_side = read_side_by_side_symbol(&rest);

    let mut frame = AppleCrashFrame {
        index,
        binary_name: String::new(),
        offset: None,
        address: None,
        load_address: None,
        symbol: None,
        symbol_offset: None,
        line_index,
    };

    let mut spaced: Vec<char> = Vec::with_capacity(rest.len() + 1);
    spaced.push(' ');
    spaced.extend_from_slice(&rest);
    if let Some((address_start, match_end, hex)) = address_token(&spaced) {
        // The binary's name, then the instruction's address, then what follows.
        let binary_name = js_trim(&string_of(&spaced[..address_start])).to_string();
        let address = read_hex(&hex);
        let mut position = js_trim(&string_of(&spaced[match_end..])).to_string();
        let address = address.filter(|_| !binary_name.is_empty())?;

        let position_chars: Vec<char> = position.chars().collect();
        if let Some(beside) = read_side_by_side_symbol(&position_chars) {
            position = js_trim(&beside.before).to_string();
            symbol = read_symbol(&beside.symbol);
            symbol_offset = symbol.as_ref().and_then(|_| read_decimal(&beside.offset));
        }

        frame.binary_name = binary_name;
        frame.address = Some(address);

        let position_chars: Vec<char> = position.chars().collect();
        if let Some((load, offset)) = load_plus_offset(&position_chars) {
            frame.load_address = read_hex(&load);
            frame.offset = read_decimal(&offset);
        } else {
            let (named, offset) = split_plus_offset(&position_chars, false)?;
            // KSCrash's symbolicated style: the device's symbol, no offset.
            symbol = read_symbol(&named);
            symbol_offset = symbol.as_ref().and_then(|_| read_decimal(&offset));
        }

        frame.symbol = symbol;
        frame.symbol_offset = symbol_offset;
        return Some(frame);
    }

    if let Some(beside) = side_by_side {
        rest = js_trim(&beside.before).chars().collect();
        symbol = read_symbol(&beside.symbol);
        symbol_offset = symbol.as_ref().and_then(|_| read_decimal(&beside.offset));
    }

    let (binary_name, offset) = read_name_and_offset(&string_of(&rest))?;
    frame.binary_name = binary_name;
    frame.offset = Some(offset);
    frame.symbol = symbol;
    frame.symbol_offset = symbol_offset;
    Some(frame)
}

/// One line of `Binary Images:`, as KSCrash writes it or MetricKit's tree is drawn, or `None`
/// (Node's `readAppleImageLine`).
pub fn read_apple_image_line(line: &str) -> Option<AppleBinaryImage> {
    let trimmed: Vec<char> = js_trim(line).chars().collect();
    if let Some(image) = read_kscrash_image(&trimmed) {
        let path = js_trim(&image.path);
        return Some(AppleBinaryImage {
            name: js_trim(&image.name).to_string(),
            debug_id: crate::apple_symbols::normalize_apple_debug_id(&image.uuid),
            load_address: read_hex(&image.load_address),
            path: (!path.is_empty()).then(|| path.to_string()),
            architecture: Some(image.architecture),
        });
    }
    let (name, uuid) = read_drawn_image(&trimmed)?;
    Some(AppleBinaryImage {
        name: js_trim(&name).to_string(),
        debug_id: crate::apple_symbols::normalize_apple_debug_id(&uuid),
        load_address: None,
        path: None,
        architecture: None,
    })
}

/// `^Thread (\d{1,5})( Crashed| Hung)?:$` or `^Call stack (\d{1,5}):$`: a thread's number and
/// whether it is the one the report is about.
fn thread_heading(trimmed: &str) -> Option<(u64, bool)> {
    let five_digits = |text: &str| -> Option<u64> {
        (!text.is_empty() && text.len() <= 5 && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<u64>().ok())
            .flatten()
    };
    if let Some(rest) = trimmed
        .strip_prefix("Thread ")
        .and_then(|r| r.strip_suffix(':'))
    {
        for (suffix, attributed) in [(" Crashed", true), (" Hung", true), ("", false)] {
            if let Some(number) = rest.strip_suffix(suffix).and_then(five_digits) {
                return Some((number, attributed));
            }
        }
        return None;
    }
    let rest = trimmed
        .strip_prefix("Call stack ")
        .and_then(|r| r.strip_suffix(':'))?;
    five_digits(rest).map(|number| (number, false))
}

fn is_mach_word(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'
}

/// `^Exception Type:\s+([A-Z0-9_]+)(?:\s+\(([A-Z0-9_]+)\))?\s*$`: the Mach exception and the
/// signal.
fn exception_type(trimmed: &str) -> Option<(String, Option<String>)> {
    let rest: Vec<char> = trimmed.strip_prefix("Exception Type:")?.chars().collect();
    let word_start = run_end(&rest, 0, is_ws);
    if word_start == 0 {
        return None;
    }
    let word_end = run_end(&rest, word_start, is_mach_word);
    if word_end == word_start {
        return None;
    }
    let mach = string_of(&rest[word_start..word_end]);
    let tail = &rest[word_end..];
    if tail.iter().all(|c| is_ws(*c)) {
        return Some((mach, None));
    }
    let open = run_end(tail, 0, is_ws);
    if open == 0 || char_at(tail, open) != Some('(') {
        return None;
    }
    let signal_end = run_end(tail, open + 1, is_mach_word);
    if signal_end == open + 1 || char_at(tail, signal_end) != Some(')') {
        return None;
    }
    if !tail[signal_end + 1..].iter().all(|c| is_ws(*c)) {
        return None;
    }
    Some((mach, Some(string_of(&tail[open + 1..signal_end]))))
}

/// `^Triggered by Thread:\s+(\d{1,5})\s*$`.
fn triggered_by(trimmed: &str) -> Option<u64> {
    let rest: Vec<char> = trimmed
        .strip_prefix("Triggered by Thread:")?
        .chars()
        .collect();
    let digits_start = run_end(&rest, 0, is_ws);
    if digits_start == 0 {
        return None;
    }
    let digits_end = run_end(&rest, digits_start, is_digit);
    if !(1..=5).contains(&(digits_end - digits_start)) {
        return None;
    }
    if !rest[digits_end..].iter().all(|c| is_ws(*c)) {
        return None;
    }
    string_of(&rest[digits_start..digits_end]).parse().ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    None,
    Thread,
    LastException,
    Images,
}

/// A crash report's threads, binary images and exception, or `None` when the text holds no
/// thread with a frame (Node's `parseAppleCrashReport`).
pub fn parse_apple_crash_report(text: &str) -> Option<AppleCrashReport> {
    if text.is_empty() || text.encode_utf16().count() > MAX_REPORT_LENGTH {
        return None;
    }

    let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let mut threads: Vec<AppleCrashThread> = Vec::new();
    let mut images: Vec<AppleBinaryImage> = Vec::new();
    let mut mach_exception = None;
    let mut signal = None;
    let mut triggered: Option<u64> = None;
    let mut last_exception_backtrace: Option<Vec<AppleCrashFrame>> = None;
    let mut section = Section::None;
    let mut current: Option<usize> = None;

    for (line_index, raw_line) in lines.iter().enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = js_trim(line);

        if trimmed.is_empty() {
            // A blank line ends a thread's frames and the images.
            if section != Section::None {
                section = Section::None;
                current = None;
            }
            continue;
        }

        if let Some((index, is_attributed)) = thread_heading(trimmed) {
            if threads.len() >= MAX_THREADS {
                section = Section::None;
                current = None;
                continue;
            }
            threads.push(AppleCrashThread {
                index,
                is_attributed,
                frames: Vec::new(),
            });
            current = Some(threads.len() - 1);
            section = Section::Thread;
            continue;
        }

        if trimmed == "Last Exception Backtrace:" {
            last_exception_backtrace = Some(Vec::new());
            section = Section::LastException;
            current = None;
            continue;
        }

        if trimmed == "Binary Images:" {
            section = Section::Images;
            current = None;
            continue;
        }

        if section == Section::Images {
            if let Some(image) = read_apple_image_line(trimmed) {
                if images.len() < MAX_IMAGES {
                    images.push(image);
                }
            }
            continue;
        }

        if section == Section::Thread {
            if let Some(thread) = current.and_then(|at| threads.get_mut(at)) {
                if let Some(frame) = read_apple_frame_line(trimmed, line_index) {
                    if thread.frames.len() < MAX_FRAMES_PER_THREAD {
                        thread.frames.push(frame);
                    }
                }
                continue;
            }
        }

        if section == Section::LastException {
            if let Some(backtrace) = last_exception_backtrace.as_mut() {
                if let Some(frame) = read_apple_frame_line(trimmed, line_index) {
                    if backtrace.len() < MAX_FRAMES_PER_THREAD {
                        backtrace.push(frame);
                    }
                }
                continue;
            }
        }

        if let Some((mach, named_signal)) = exception_type(trimmed) {
            mach_exception = Some(mach).filter(|mach| !mach.is_empty());
            signal = named_signal.filter(|signal| !signal.is_empty());
            continue;
        }

        if let Some(number) = triggered_by(trimmed) {
            triggered = Some(number);
        }
    }

    // KSCrash marks the crashed thread; its header says which, too.
    if let Some(triggered) = triggered {
        if !threads.iter().any(|thread| thread.is_attributed) {
            for thread in threads.iter_mut() {
                if thread.index == triggered {
                    thread.is_attributed = true;
                }
            }
        }
    }

    threads.retain(|thread| !thread.frames.is_empty());
    if threads.is_empty() {
        return None;
    }

    let mut report = AppleCrashReport {
        threads,
        images,
        mach_exception,
        signal,
        last_exception_backtrace,
        lines,
    };
    fill_offsets_from_images(&mut report);
    Some(report)
}

/// The image a frame's binary is, by name - and load address, when both say (Node's
/// `findAppleImage`).
pub fn find_apple_image<'a>(
    report: &'a AppleCrashReport,
    frame: &AppleCrashFrame,
) -> Option<&'a AppleBinaryImage> {
    let mut by_name = None;
    for image in &report.images {
        if image.name != frame.binary_name {
            continue;
        }
        if frame.load_address.is_some() && image.load_address == frame.load_address {
            return Some(image);
        }
        by_name = by_name.or(Some(image));
    }
    by_name
}

/// The images of a report by what a frame says of its binary: [`find_apple_image`] for each frame
/// of a long report, without looking through its images again.
pub(crate) struct ImagesOfFrames<'a> {
    by_name: HashMap<&'a str, usize>,
    by_load_address: HashMap<(&'a str, u64), usize>,
}

impl<'a> ImagesOfFrames<'a> {
    pub(crate) fn new(images: impl IntoIterator<Item = &'a AppleBinaryImage>) -> Self {
        let mut by_name = HashMap::new();
        let mut by_load_address = HashMap::new();
        for (position, image) in images.into_iter().enumerate() {
            let name = image.name.as_str();
            by_name.entry(name).or_insert(position);
            if let Some(load_address) = image.load_address {
                by_load_address
                    .entry((name, load_address))
                    .or_insert(position);
            }
        }
        Self {
            by_name,
            by_load_address,
        }
    }

    /// Which of the images, counted from 0, the frame's binary is.
    pub(crate) fn position_of(&self, frame: &AppleCrashFrame) -> Option<usize> {
        let name = frame.binary_name.as_str();
        let loaded_there = frame
            .load_address
            .and_then(|load_address| self.by_load_address.get(&(name, load_address)));
        loaded_there.or_else(|| self.by_name.get(name)).copied()
    }
}

/// A frame KSCrash named by the device's symbol has no offset of its own; its binary's load
/// address, from the images, gives it one.
fn fill_offsets_from_images(report: &mut AppleCrashReport) {
    let mut fills: Vec<(Option<usize>, usize, u64, u64)> = Vec::new();
    let images = ImagesOfFrames::new(&report.images);
    let threads = report
        .threads
        .iter()
        .enumerate()
        .flat_map(|(thread, found)| {
            found
                .frames
                .iter()
                .enumerate()
                .map(move |(at, frame)| (Some(thread), at, frame))
        });
    let backtrace = report
        .last_exception_backtrace
        .iter()
        .flatten()
        .enumerate()
        .map(|(at, frame)| (None, at, frame));
    for (thread, at, frame) in threads.chain(backtrace) {
        let Some(address) = frame.address.filter(|_| frame.offset.is_none()) else {
            continue;
        };
        let image = images
            .position_of(frame)
            .and_then(|position| report.images.get(position));
        if let Some(load) = image.and_then(|image| image.load_address) {
            if address >= load {
                fills.push((thread, at, load, address - load));
            }
        }
    }
    for (thread, at, load, offset) in fills {
        let frame = match thread {
            Some(thread) => report
                .threads
                .get_mut(thread)
                .and_then(|found| found.frames.get_mut(at)),
            None => report
                .last_exception_backtrace
                .as_mut()
                .and_then(|backtrace| backtrace.get_mut(at)),
        };
        if let Some(frame) = frame {
            frame.load_address = Some(load);
            frame.offset = Some(offset);
        }
    }
}

/// The thread the report is about: the one marked as crashed or hung, else the first with
/// frames (Node's `getAttributedAppleThread`).
pub fn get_attributed_apple_thread(report: &AppleCrashReport) -> Option<&AppleCrashThread> {
    report
        .threads
        .iter()
        .find(|thread| thread.is_attributed)
        .or_else(|| report.threads.first())
}

/// The frameworks iOS ships, which an app's dSYMs never hold.
const APPLE_SYSTEM_FRAMEWORKS: &[&str] = &[
    "AVFAudio",
    "AVFoundation",
    "AVKit",
    "Accelerate",
    "Accessibility",
    "AccessibilityUtilities",
    "ActivityKit",
    "AppIntents",
    "AppSupport",
    "AppleJPEG",
    "AssertionServices",
    "AudioToolbox",
    "AuthenticationServices",
    "BackBoardServices",
    "BaseBoard",
    "BoardServices",
    "CFNetwork",
    "CallKit",
    "CloudKit",
    "Combine",
    "Contacts",
    "ContactsUI",
    "CoreAnimation",
    "CoreAudio",
    "CoreAutoLayout",
    "CoreBluetooth",
    "CoreData",
    "CoreFoundation",
    "CoreGraphics",
    "CoreHaptics",
    "CoreImage",
    "CoreLocation",
    "CoreML",
    "CoreMedia",
    "CoreMotion",
    "CoreNFC",
    "CoreServices",
    "CoreSpotlight",
    "CoreTelephony",
    "CoreText",
    "CoreUI",
    "CoreVideo",
    "CryptoKit",
    "DataDetectorsCore",
    "EventKit",
    "ExternalAccessory",
    "FileProvider",
    "FontServices",
    "Foundation",
    "FrontBoardServices",
    "GLKit",
    "GameController",
    "GameKit",
    "GraphicsServices",
    "HealthKit",
    "HomeKit",
    "IOKit",
    "IOSurface",
    "ImageIO",
    "JavaScriptCore",
    "LocalAuthentication",
    "MapKit",
    "MediaPlayer",
    "MediaToolbox",
    "MessageUI",
    "Metal",
    "MetalKit",
    "MetalPerformanceShaders",
    "MobileCoreServices",
    "MultipeerConnectivity",
    "NaturalLanguage",
    "Network",
    "NetworkExtension",
    "OpenGLES",
    "PDFKit",
    "PassKit",
    "PencilKit",
    "Photos",
    "PhotosUI",
    "QuartzCore",
    "QuickLook",
    "ARKit",
    "RealityKit",
    "RunningBoardServices",
    "SafariServices",
    "SceneKit",
    "Security",
    "Speech",
    "SpringBoardServices",
    "SpriteKit",
    "StoreKit",
    "SwiftUI",
    "SwiftUICore",
    "SystemConfiguration",
    "TextInput",
    "UIFoundation",
    "UIKit",
    "UIKitCore",
    "UIKitServices",
    "UserNotifications",
    "Vision",
    "VisionKit",
    "WatchConnectivity",
    "WebCore",
    "WebKit",
    "WidgetKit",
    "dyld",
    "dyld_sim",
];

/// Whether a binary is Apple's (Node's `isAppleSystemBinary`): its path says so when the report
/// gives one - the app's binaries are in its bundle, Apple's in the system - else its name:
/// dyld, every `.dylib`, and the frameworks iOS ships.
pub fn is_apple_system_binary(name: &str, path: Option<&str>) -> bool {
    let path = js_trim(path.unwrap_or_default());
    if !path.is_empty() {
        if path.contains(".app/") || path.contains(".appex/") {
            return false;
        }
        if path.starts_with("/System/")
            || path.starts_with("/usr/lib/")
            || path.starts_with("/private/preboot/")
            || path.starts_with("/Developer/")
            || path.starts_with("/Library/Developer/")
        {
            return true;
        }
    }
    let name = js_trim(name);
    name.ends_with(".dylib") || APPLE_SYSTEM_FRAMEWORKS.contains(&name)
}

/// Whether a frame is in the app's own code, as far as the report says (Node's
/// `isAppleAppFrame`).
pub fn is_apple_app_frame(report: &AppleCrashReport, frame: &AppleCrashFrame) -> bool {
    let image = find_apple_image(report, frame);
    !is_apple_system_binary(
        &frame.binary_name,
        image.and_then(|image| image.path.as_deref()),
    )
}

#[cfg(test)]
mod tests;

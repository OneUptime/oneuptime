//! What a pull request changes, in the terms production can be asked about (Node's
//! `ProductionReviewDiff`).
//!
//! A code host sends a pull request's diff file by file, each as unified-diff hunks. A
//! production review needs three things out of them, per file of code:
//!
//! - the LINES of the file as production runs it - the base, before this change - that the
//!   change edits, deletes or inserts code beside: a stack frame names a line of the deployed
//!   code, so a frame at a base line this change touches is thrown exactly where the change is;
//! - the FUNCTIONS it touches: declared in a changed line, or named by a hunk's heading (git puts
//!   the enclosing function's line there), so a frame, a profile or a span in one of them is
//!   found;
//! - the ROUTES its changed lines spell out (`"/api/orders/:id"`), so the operation that serves
//!   one is found among a service's spans.
//!
//! Everything here reads text a pull request's author wrote, so all of it runs in time in line
//! with the text: lines are read character by character, never by a pattern that backtracks,
//! and every line, file and list is held to a length.
//!
//! Pure: no IO.

use std::collections::BTreeSet;

use crate::code_task::normalize_path;
use crate::code_task::{utf16_len, utf16_prefix};

use super::limits::PRODUCTION_REVIEW_LIMITS;

/// The longest line of a patch read for names and routes, in UTF-16 units (`MAX_LINE_READ`).
const MAX_LINE_READ: usize = 500;
/// The routes of one file looked up (`MAX_ROUTES_PER_FILE`).
const MAX_ROUTES_PER_FILE: usize = 10;
/// The longest and shortest route literal taken.
const MAX_ROUTE_LENGTH: usize = 200;
const MIN_ROUTE_LENGTH: usize = 4;
/// The longest identifier taken as a function's name.
const MAX_IDENTIFIER_LENGTH: usize = 100;

/// The extensions of files of code: what production runs, and what stack frames, profiles and
/// spans name (`CODE_FILE_EXTENSIONS`). Everything else in a pull request - docs,
/// configuration, lockfiles, images, migrations of SQL - says nothing a production lookup by
/// file could find.
pub const CODE_FILE_EXTENSIONS: &[&str] = &[
    "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "vue", "svelte", "py", "go", "java",
    "kt", "kts", "scala", "groovy", "rb", "php", "cs", "fs", "vb", "rs", "swift", "m", "mm", "c",
    "h", "cc", "cpp", "cxx", "hpp", "hh", "ex", "exs", "erl", "hrl", "clj", "cljs", "dart", "lua",
    "pl", "pm", "jl", "elm", "hs", "ml",
];

/// Words a line starts or a call is made with that are never the name of a function being
/// declared (`NOT_FUNCTION_NAMES`).
const NOT_FUNCTION_NAMES: &[&str] = &[
    "if", "for", "foreach", "while", "switch", "catch", "return", "function", "typeof", "sizeof",
    "await", "new", "delete", "throw", "throws", "else", "elif", "do", "try", "with", "using",
    "lock", "except", "case", "when", "match", "yield", "super", "this", "self", "import",
    "require", "assert", "print", "defer", "go", "select",
];

/// Words that come before a declaration's name and say nothing of it (`DECLARATION_MODIFIERS`).
const DECLARATION_MODIFIERS: &[&str] = &[
    "export",
    "default",
    "public",
    "private",
    "protected",
    "internal",
    "static",
    "async",
    "override",
    "final",
    "virtual",
    "abstract",
    "readonly",
    "synchronized",
    "inline",
    "suspend",
    "open",
    "pub",
    "unsafe",
    "extern",
    "const",
    "let",
    "var",
    "get",
    "set",
];

/// The words that declare a function, and the name after them (`FUNCTION_KEYWORDS`).
const FUNCTION_KEYWORDS: &[&str] = &[
    "def", "defp", "function", "func", "fn", "fun", "sub", "proc",
];

/// The base lines one change touches, as a closed range (`LineRange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineRange {
    /// Its first line.
    pub start: u32,
    /// Its last line.
    pub end: u32,
}

/// One file of code a pull request changes, with what the change touches (`ChangedCodeFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedCodeFile {
    /// The file as the repository names it after the change.
    pub path: String,
    /// Its name before the change, when the change renamed it.
    pub previous_path: Option<String>,
    /// The host's word for what happened to it: added, modified, removed, renamed.
    pub status: String,
    /// The lines of the file as production runs it (the base) that the change edits or deletes,
    /// or inserts code beside.
    pub base_lines: Vec<LineRange>,
    /// The functions the change touches.
    pub function_names: Vec<String>,
    /// The routes the changed lines spell out.
    pub routes: Vec<String>,
    /// The host sent a text diff of it (not for a binary file, or one too large).
    pub has_patch: bool,
}

/// The files of code a pull request changes (`ChangedCode`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangedCode {
    /// The files, in the host's order.
    pub files: Vec<ChangedCodeFile>,
    /// Every file of the pull request read, code or not.
    pub file_count: usize,
    /// The files of code among them.
    pub code_file_count: usize,
    /// Some files of code were left out, or the pull request had more files than were read.
    pub is_truncated: bool,
}

/// One file of a pull request, as its host lists it (`PullRequestFileInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRequestFileInput {
    /// Its path after the change.
    pub filename: String,
    /// Its path before the change, when it was renamed.
    pub previous_filename: Option<String>,
    /// What happened to it.
    pub status: String,
    /// Its unified diff, when the host sent one.
    pub patch: Option<String>,
}

/// The base lines, functions and routes one file's patch touches (`PatchFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchFacts {
    /// The base lines it touches.
    pub base_lines: Vec<LineRange>,
    /// The functions it touches.
    pub function_names: Vec<String>,
    /// The routes its changed lines spell out.
    pub routes: Vec<String>,
}

/// What `\s` matches, of one character (`isWhiteSpaceCode`).
fn is_white_space(character: char) -> bool {
    matches!(
        character,
        ' ' | '\t' | '\n' | '\u{0b}' | '\u{0c}' | '\r' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

fn is_identifier_start(character: char) -> bool {
    character.is_ascii_alphabetic() || character == '_' || character == '$'
}

fn is_identifier_part(character: char) -> bool {
    is_identifier_start(character) || character.is_ascii_digit()
}

/// The index of the first character at or after `from` that is not white space.
fn skip_spaces(text: &[char], from: usize) -> usize {
    let mut index = from;
    while text
        .get(index)
        .is_some_and(|character| is_white_space(*character))
    {
        index += 1;
    }
    index
}

/// The identifier starting at `from`, or "" when none does.
fn read_identifier(text: &[char], from: usize) -> String {
    if !text
        .get(from)
        .is_some_and(|character| is_identifier_start(*character))
    {
        return String::new();
    }
    let mut end = from + 1;
    while text
        .get(end)
        .is_some_and(|character| is_identifier_part(*character))
    {
        end += 1;
    }
    text.get(from..end)
        .map(|name| name.iter().collect())
        .unwrap_or_default()
}

/// A name a function may have: an identifier that is no keyword, not too long
/// (`isFunctionName`).
pub fn is_function_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_IDENTIFIER_LENGTH
        && !NOT_FUNCTION_NAMES.contains(&name)
        && !FUNCTION_KEYWORDS.contains(&name)
        && !DECLARATION_MODIFIERS.contains(&name)
}

/// Past a balanced "(...)" that starts at `open`, or none when it does not close on the line.
/// Go's receiver - `func (s *Server) Charge(` - is one.
fn skip_parentheses(text: &[char], open: usize) -> Option<usize> {
    let mut depth: i64 = 0;
    for (index, character) in text.iter().enumerate().skip(open) {
        match character {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn trim_start(text: &[char]) -> &[char] {
    let start = skip_spaces(text, 0);
    text.get(start..).unwrap_or_default()
}

fn trim_end(text: &[char]) -> &[char] {
    let mut end = text.len();
    while end > 0
        && text
            .get(end - 1)
            .is_some_and(|character| is_white_space(*character))
    {
        end -= 1;
    }
    text.get(..end).unwrap_or_default()
}

fn starts_with(text: &[char], prefix: &str) -> bool {
    let prefix: Vec<char> = prefix.chars().collect();
    text.starts_with(&prefix)
}

fn contains(text: &[char], needle: &str) -> bool {
    let needle: Vec<char> = needle.chars().collect();
    !needle.is_empty()
        && text
            .windows(needle.len())
            .any(|window| window == needle.as_slice())
}

/// Whether `text` starts as a function does: `function`, `async ...`, `(params) => ...` or
/// `param => ...`.
fn starts_as_function(text: &[char]) -> bool {
    let word = read_identifier(text, 0);
    if word == "function" || word == "async" {
        return true;
    }
    if text.first() == Some(&'(') {
        let Some(close) = skip_parentheses(text, 0) else {
            // "(" with its parameters on the next lines.
            return trim_end(text).last() == Some(&'(');
        };
        let after = trim_start(text.get(close..).unwrap_or_default());
        // "(a, b): Result =>", "(a) =>"
        return starts_with(after, "=>") || (after.first() == Some(&':') && contains(after, "=>"));
    }
    // "param => ..."
    !word.is_empty() && starts_with(trim_start(text.get(word.len()..).unwrap_or_default()), "=>")
}

/// Whether what is assigned (after "=", or after ":" in an object or a type annotation) is a
/// function (`isFunctionValue`). After a ":" that is a type annotation, the value is what
/// follows its "=". A call that takes a callback - `items.reduce((a) => a)` - is not one: it
/// starts with a name followed by ".".
fn is_function_value(value: &[char], is_after_colon: bool) -> bool {
    let rest = trim_start(value);
    if starts_as_function(rest) {
        return true;
    }
    if !is_after_colon {
        return false;
    }
    // "name: Type = (...) =>": the value is after the annotation's "=".
    let Some(equals) = rest.iter().position(|character| *character == '=') else {
        return false;
    };
    if matches!(rest.get(equals + 1), Some('>') | Some('=')) {
        return false;
    }
    starts_as_function(trim_start(rest.get(equals + 1..).unwrap_or_default()))
}

/// `line`'s first [`MAX_LINE_READ`] UTF-16 units, as characters.
fn read_line(line: &str) -> Vec<char> {
    utf16_prefix(line, MAX_LINE_READ).chars().collect()
}

/// The name of the function a line of code declares, or none for a line that declares none
/// (`extractDeclaredFunctionName`) - read the way people write declarations in the languages
/// production runs, character by character:
///
/// ```text
/// def charge_card(self, card):            python, ruby, elixir (defp)
/// function chargeCard(card) {             javascript, php, lua
/// export async function chargeCard(       with modifiers before it
/// func (s *Server) Charge(ctx context.Context) error {   go, with a receiver
/// fn charge(card: &Card) -> Result<()> {  rust; fun in kotlin
/// const chargeCard = async (card) => {    an arrow function, assigned
/// chargeCard: function (card) {           a function in an object
/// public async chargeCard(card: Card): Promise<void> {   a method
/// public static Receipt charge(Card card) throws X {     a method with a type
/// ```
///
/// A call - `chargeCard(card);`, `app.get("/x", (req) => { ...` - declares nothing, and
/// neither does a line that starts with a control word.
pub fn extract_declared_function_name(raw_line: &str) -> Option<String> {
    let line = read_line(raw_line);
    let mut position = skip_spaces(&line, 0);
    if position >= line.len() {
        return None;
    }

    // Modifiers first, and what they are followed by.
    let mut first = read_identifier(&line, position);
    let mut has_modifiers = false;
    while !first.is_empty() && DECLARATION_MODIFIERS.contains(&first.as_str()) {
        let after = skip_spaces(&line, position + first.len());
        if after == position + first.len() {
            // "const(" or "async(" - a modifier must be followed by a space.
            break;
        }
        position = after;
        has_modifiers = true;
        first = read_identifier(&line, position);
    }
    if first.is_empty() {
        return None;
    }

    // def / function / func / fn / fun / sub / proc NAME
    if FUNCTION_KEYWORDS.contains(&first.as_str()) {
        let mut next = skip_spaces(&line, position + first.len());
        // function* generator
        if line.get(next) == Some(&'*') {
            next = skip_spaces(&line, next + 1);
        }
        // func (receiver) Name(
        if line.get(next) == Some(&'(') {
            next = skip_spaces(&line, skip_parentheses(&line, next)?);
        }
        let name = read_identifier(&line, next);
        return is_function_name(&name).then_some(name);
    }

    let after_first = skip_spaces(&line, position + first.len());
    let following = line.get(after_first).copied();

    // NAME = function / NAME = async (...) => / NAME: (...) =>
    if matches!(following, Some('=') | Some(':')) {
        if matches!(line.get(after_first + 1), Some('=') | Some(':')) {
            // "==", "::" - a comparison or a scope, not an assignment.
            return None;
        }
        let value = line.get(after_first + 1..).unwrap_or_default();
        return (is_function_name(&first) && is_function_value(value, following == Some(':')))
            .then_some(first);
    }

    // A method: [Type ...] NAME(params) [...] {   - the line opens a body, or (Java and C#
    // with the brace on the next line) ends its signature after a type or a modifier, which a
    // call never has before it.
    let open = line
        .iter()
        .skip(position)
        .position(|character| *character == '(')
        .map(|offset| position + offset)?;
    if NOT_FUNCTION_NAMES.contains(&first.as_str()) {
        return None;
    }
    let trimmed = trim_end(&line);
    let opens_body = trimmed.last() == Some(&'{');
    if (!opens_body && trimmed.last() != Some(&')')) || trimmed.contains(&';') {
        return None;
    }

    // The identifier right before "(", with only types and modifiers before it.
    let mut name_end = open;
    while name_end > position && line.get(name_end - 1).is_some_and(|c| is_white_space(*c)) {
        name_end -= 1;
    }
    let mut name_start = name_end;
    while name_start > position
        && line
            .get(name_start - 1)
            .is_some_and(|c| is_identifier_part(*c))
    {
        name_start -= 1;
    }
    let name: String = line.get(name_start..name_end)?.iter().collect();
    if !is_function_name(&name) || !name.chars().next().is_some_and(is_identifier_start) {
        return None;
    }

    // "chargeCard(card)" on a line of its own is a call.
    if !opens_body && name_start == position && !has_modifiers {
        return None;
    }

    // What comes before the name may only be words, generic types and array brackets -
    // "public static Receipt", "Map<String, X>" - never "." (a call on something), "=" (an
    // assignment) or anything else.
    let before_is_types = line.get(position..name_start)?.iter().all(|character| {
        is_identifier_part(*character)
            || is_white_space(*character)
            // A pointer in C, a generator in TypeScript.
            || matches!(character, '<' | '>' | ',' | '[' | ']' | '?' | '*')
    });
    if !before_is_types {
        return None;
    }

    // A declaration's parameters are names and types, never a value or a callback.
    let parameters = line.get(open + 1..).unwrap_or_default();
    let first_parameter = trim_start(parameters).first().copied();
    if matches!(first_parameter, Some('"') | Some('\'') | Some('`'))
        || contains(parameters, "=>")
        || contains(parameters, "function")
    {
        return None;
    }
    Some(name)
}

/// A character a route may hold, besides letters and digits.
const ROUTE_PUNCTUATION: &str = "/_-.:{}*~$@+";

fn is_route_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || ROUTE_PUNCTUATION.contains(character)
}

/// The route a string literal spells out, or none (`readRouteLiteral`): it starts with "/",
/// holds only what a route holds, has a letter in it, and is no address ("//") or file path
/// with an extension at its end.
pub fn read_route_literal(literal: &str) -> Option<String> {
    let length = utf16_len(literal);
    if !(MIN_ROUTE_LENGTH..=MAX_ROUTE_LENGTH).contains(&length)
        || !literal.starts_with('/')
        || literal.contains("//")
    {
        return None;
    }
    if !literal.chars().all(is_route_character)
        || !literal
            .chars()
            .any(|character| character.is_ascii_alphabetic())
    {
        return None;
    }
    // "/assets/app.js", "/etc/hosts.conf": a file, not a route.
    let last_segment = literal.rsplit('/').next().unwrap_or_default();
    if let Some(dot) = last_segment.rfind('.') {
        if dot > 0 && dot < last_segment.len() - 1 {
            let extension: Vec<char> = last_segment[dot + 1..].chars().collect();
            if read_identifier(&extension, 0).chars().count() == extension.len() {
                return None;
            }
        }
    }
    Some(literal.to_string())
}

/// The routes the string literals of one line spell out (`extractRouteLiterals`).
pub fn extract_route_literals(raw_line: &str) -> Vec<String> {
    let line = read_line(raw_line);
    let mut routes: Vec<String> = Vec::new();
    let mut index = 0;
    while let Some(quote) = line.get(index).copied() {
        if !matches!(quote, '"' | '\'' | '`') {
            index += 1;
            continue;
        }
        let Some(close) = line
            .iter()
            .skip(index + 1)
            .position(|character| *character == quote)
            .map(|offset| index + 1 + offset)
        else {
            break;
        };
        let literal: String = line
            .get(index + 1..close)
            .unwrap_or_default()
            .iter()
            .collect();
        if let Some(route) = read_route_literal(&literal) {
            if !routes.contains(&route) {
                routes.push(route);
            }
        }
        index = close + 1;
    }
    routes
}

/// "-12,3 +12,4" out of a hunk's header (`HunkHeader`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HunkHeader {
    /// The base line the hunk starts at.
    pub base_start: u32,
    /// The head line it starts at.
    pub head_start: u32,
    /// The text after the second "@@": the enclosing function, as git saw it.
    pub heading: String,
}

/// The number of at most 10 digits starting at `from`, and where it ends.
fn read_number(text: &[u8], from: usize) -> Option<(u32, usize)> {
    let mut end = from;
    while end < text.len() && end - from < 10 && text.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    if end == from {
        return None;
    }
    let digits = std::str::from_utf8(text.get(from..end)?).ok()?;
    // Ten digits may pass a u32: such a line is none of a real patch's.
    Some((
        digits.parse::<u64>().ok()?.min(u64::from(u32::MAX)) as u32,
        end,
    ))
}

/// A hunk's header, or none for a line that is not one (`parseHunkHeader`).
pub fn parse_hunk_header(line: &str) -> Option<HunkHeader> {
    let bytes = line.as_bytes();
    if !line.starts_with("@@ -") {
        return None;
    }
    let (base_start, mut position) = read_number(bytes, 4)?;
    if bytes.get(position) == Some(&b',') {
        position = read_number(bytes, position + 1)?.1;
    }
    if bytes.get(position) != Some(&b' ') || bytes.get(position + 1) != Some(&b'+') {
        return None;
    }
    let (head_start, end) = read_number(bytes, position + 2)?;
    position = end;
    if bytes.get(position) == Some(&b',') {
        position = read_number(bytes, position + 1)?.1;
    }
    if !line.get(position..)?.starts_with(" @@") {
        return None;
    }
    Some(HunkHeader {
        base_start,
        head_start,
        heading: js_trim(line.get(position + 3..).unwrap_or_default()).to_string(),
    })
}

/// `text` without the white space `String.prototype.trim` takes away.
fn js_trim(text: &str) -> &str {
    text.trim_matches(is_white_space)
}

/// Sorted, merged ranges out of a set of line numbers (`toLineRanges`): lines of 1 or more.
pub fn to_line_ranges(lines: impl IntoIterator<Item = i64>) -> Vec<LineRange> {
    let sorted: BTreeSet<u32> = lines
        .into_iter()
        .filter_map(|line| u32::try_from(line).ok())
        .filter(|line| *line > 0)
        .collect();
    let mut ranges: Vec<LineRange> = Vec::new();
    for line in sorted {
        match ranges.last_mut() {
            Some(last) if line <= last.end.saturating_add(1) => last.end = last.end.max(line),
            _ => ranges.push(LineRange {
                start: line,
                end: line,
            }),
        }
    }
    ranges
}

/// Whether `line` is in one of `ranges` (`isLineInRanges`).
pub fn is_line_in_ranges(line: u32, ranges: &[LineRange]) -> bool {
    ranges
        .iter()
        .any(|range| line >= range.start && line <= range.end)
}

fn add_name(names: &mut Vec<String>, name: Option<String>) {
    if let Some(name) = name {
        if !names.contains(&name) && names.len() < PRODUCTION_REVIEW_LIMITS.max_functions_per_file {
            names.push(name);
        }
    }
}

/// The base lines, functions and routes one file's patch touches, read line by line
/// (`readPatch`).
pub fn read_patch(patch: &str) -> PatchFacts {
    let mut base_lines: Vec<i64> = Vec::new();
    let mut function_names: Vec<String> = Vec::new();
    let mut routes: Vec<String> = Vec::new();
    let mut base_line: i64 = 0;
    let mut in_hunk = false;
    let mut previous_was_removal = false;

    for raw_line in patch.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with("@@") {
            let header = parse_hunk_header(line);
            in_hunk = header.is_some();
            previous_was_removal = false;
            if let Some(header) = header {
                base_line = i64::from(header.base_start);
                add_name(
                    &mut function_names,
                    extract_declared_function_name(&header.heading),
                );
            }
            continue;
        }
        if !in_hunk {
            continue;
        }
        let mut characters = line.chars();
        let marker = characters.next().unwrap_or(' ');
        let code = characters.as_str();
        match marker {
            // "\ No newline at end of file"
            '\\' => continue,
            '-' => {
                base_lines.push(base_line);
                base_line += 1;
                previous_was_removal = true;
            }
            '+' => {
                // Code inserted between two lines of the base touches both: an exception
                // thrown at the line after it is thrown right where the change is. A line
                // that replaces a removed one is counted with it.
                if !previous_was_removal {
                    base_lines.push(base_line - 1);
                    base_lines.push(base_line);
                }
            }
            _ => {
                base_line += 1;
                previous_was_removal = false;
                continue;
            }
        }
        add_name(&mut function_names, extract_declared_function_name(code));
        for route in extract_route_literals(code) {
            if !routes.contains(&route) && routes.len() < MAX_ROUTES_PER_FILE {
                routes.push(route);
            }
        }
    }

    PatchFacts {
        base_lines: to_line_ranges(base_lines),
        function_names,
        routes,
    }
}

/// The extension of a path's file name, lower case, or "" (`getFileExtension`).
pub fn file_extension(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_lowercase(),
        _ => String::new(),
    }
}

/// Whether production could run the file (`isCodeFile`): code, by its extension, and not a
/// dependency's copy (`vendor/`, `node_modules/`) - the same frames the repository resolver
/// leaves out.
pub fn is_code_file(path: &str) -> bool {
    CODE_FILE_EXTENSIONS.contains(&file_extension(path).as_str())
        && normalize_path(&format!("/{path}")).is_some()
}

/// The files of code a pull request changes, with what each change touches, in the host's
/// order (`readChangedCode`): at most `maxCodeFiles` of them. `has_more_files` says the pull
/// request has more files than were read.
pub fn read_changed_code(files: &[PullRequestFileInput], has_more_files: bool) -> ChangedCode {
    let limits = PRODUCTION_REVIEW_LIMITS;
    let mut changed: Vec<ChangedCodeFile> = Vec::new();
    let mut code_file_count = 0;
    let mut function_count = 0;
    for file in files {
        let path = js_trim(&file.filename);
        if path.is_empty() || !is_code_file(path) {
            continue;
        }
        code_file_count += 1;
        if changed.len() >= limits.max_code_files {
            continue;
        }
        let patch = file.patch.as_deref().filter(|patch| !patch.is_empty());
        let facts = patch.map(read_patch).unwrap_or_default();
        // The whole change's functions are held to a number too.
        let function_names: Vec<String> = facts
            .function_names
            .into_iter()
            .take(limits.max_functions.saturating_sub(function_count))
            .collect();
        function_count += function_names.len();
        let previous_path = file
            .previous_filename
            .as_deref()
            .map(js_trim)
            .filter(|previous| !previous.is_empty() && *previous != path)
            .map(ToString::to_string);
        changed.push(ChangedCodeFile {
            path: path.to_string(),
            previous_path,
            status: if file.status.is_empty() {
                "modified".to_string()
            } else {
                file.status.clone()
            },
            base_lines: facts.base_lines,
            function_names,
            routes: facts.routes,
            has_patch: patch.is_some(),
        });
    }
    ChangedCode {
        files: changed,
        file_count: files.len(),
        code_file_count,
        is_truncated: has_more_files || code_file_count > limits.max_code_files,
    }
}

/// How many trailing path segments two paths share (`sharedTrailingSegments`).
pub fn shared_trailing_segments(first: &str, second: &str) -> usize {
    first
        .split('/')
        .rev()
        .zip(second.split('/').rev())
        .take_while(|(a, b)| a == b)
        .count()
}

/// The changed file a path production reports is, and how (`ChangedFileMatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFileMatch<'a> {
    /// The changed file.
    pub file: &'a ChangedCodeFile,
    /// The repository path the runtime path matched: the file's path, or its name before a
    /// rename.
    pub matched_path: String,
    /// How many trailing segments they share.
    pub shared_segments: usize,
}

/// The changed file a path production reports - a stack frame's file, a profile's, a span's
/// `code.filepath` - is, or none (`matchChangedFile`).
///
/// Runtime paths are not repository paths: `/app/src/billing/charge.ts` is the repository's
/// `src/billing/charge.ts`, or `services/billing/src/billing/charge.ts` in a monorepo, and a
/// Java frame names only `Charge.java`. So the two are matched from the end, segment by
/// segment, as the repository resolver matches them: one path must be the other's whole tail.
/// Two or more segments in common is a match; the file name alone is one only when the runtime
/// path is no more than a file name and no other changed file has that name. A dependency's
/// file never matches.
pub fn match_changed_file<'a>(
    runtime_path: &str,
    files: &'a [ChangedCodeFile],
) -> Option<ChangedFileMatch<'a>> {
    let candidate = normalize_path(if utf16_len(runtime_path) > 1000 {
        ""
    } else {
        runtime_path
    })?;
    let candidate_segments = candidate.split('/').count();
    let mut best: Option<ChangedFileMatch<'a>> = None;
    let mut is_ambiguous = false;
    for file in files {
        let paths = std::iter::once(file.path.as_str()).chain(file.previous_path.as_deref());
        for path in paths {
            let shared = shared_trailing_segments(&candidate, path);
            let shorter = candidate_segments.min(path.split('/').count());
            if shared == 0 || shared != shorter {
                continue;
            }
            if shared == 1 && candidate_segments > 1 {
                // "lib/x/charge.ts" is not "src/charge.ts".
                continue;
            }
            match &best {
                Some(kept) if shared < kept.shared_segments => {}
                Some(kept) if shared == kept.shared_segments => {
                    if !std::ptr::eq(kept.file, file) {
                        is_ambiguous = true;
                    }
                }
                _ => {
                    best = Some(ChangedFileMatch {
                        file,
                        matched_path: path.to_string(),
                        shared_segments: shared,
                    });
                    is_ambiguous = false;
                }
            }
        }
    }
    best.filter(|_| !is_ambiguous)
}

/// Every function the change touches, across its files, once each (`getChangedFunctionNames`).
pub fn changed_function_names(changed: &ChangedCode) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in changed.files.iter().flat_map(|file| &file.function_names) {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn changed_file(path: &str, previous_path: Option<&str>) -> ChangedCodeFile {
        ChangedCodeFile {
            path: path.to_string(),
            previous_path: previous_path.map(ToString::to_string),
            status: "modified".to_string(),
            base_lines: Vec::new(),
            function_names: Vec::new(),
            routes: Vec::new(),
            has_patch: true,
        }
    }

    fn range(start: u32, end: u32) -> LineRange {
        LineRange { start, end }
    }

    fn file(filename: &str, status: &str, patch: Option<&str>) -> PullRequestFileInput {
        PullRequestFileInput {
            filename: filename.to_string(),
            previous_filename: None,
            status: status.to_string(),
            patch: patch.map(ToString::to_string),
        }
    }

    #[test]
    fn a_line_that_declares_a_function_names_it_in_every_language() {
        for (line, expected) in [
            ("def charge_card(self, card):", "charge_card"),
            ("    async def charge_card(self, card):", "charge_card"),
            ("def charge", "charge"),
            ("  defp charge(card) do", "charge"),
            ("function chargeCard(card) {", "chargeCard"),
            (
                "export async function chargeCard(card: Card): Promise<void> {",
                "chargeCard",
            ),
            ("export default function* walk(tree) {", "walk"),
            (
                "func Charge(ctx context.Context, card Card) error {",
                "Charge",
            ),
            (
                "func (s *Server) Charge(ctx context.Context) error {",
                "Charge",
            ),
            ("pub async fn charge(card: &Card) -> Result<()> {", "charge"),
            ("fun charge(card: Card): Receipt {", "charge"),
            ("sub charge {", "charge"),
            ("const chargeCard = async (card) => {", "chargeCard"),
            (
                "export const chargeCard = (card: Card): void => {",
                "chargeCard",
            ),
            ("let chargeCard = function (card) {", "chargeCard"),
            (
                "const chargeCard: Handler = async (req, res) => {",
                "chargeCard",
            ),
            ("  chargeCard: async (card) => {", "chargeCard"),
            ("  chargeCard: function (card) {", "chargeCard"),
            ("const charge = card => {", "charge"),
            (
                "  public async chargeCard(card: Card): Promise<void> {",
                "chargeCard",
            ),
            (
                "  private static Receipt charge(Card card) throws PaymentException {",
                "charge",
            ),
            ("  public Receipt Charge(Card card)", "Charge"),
            (
                "  Map<String, List<Item>> groupItems(List<Item> items) {",
                "groupItems",
            ),
            ("  async refund(order) {", "refund"),
            ("  public function charge($card) {", "charge"),
        ] {
            assert_eq!(
                extract_declared_function_name(line).as_deref(),
                Some(expected),
                "{line}"
            );
        }
    }

    #[test]
    fn a_call_a_control_word_or_a_comment_declares_nothing() {
        for line in [
            "chargeCard(card);",
            "chargeCard(card)",
            "  return chargeCard(card)",
            "  await chargeCard(card)",
            "if (card.expired) {",
            "} else if (x) {",
            "for (const item of items) {",
            "while (retries > 0) {",
            "switch (kind) {",
            "  catch (error) {",
            "app.get(\"/api/orders/:id\", async (req, res) => {",
            "describe(\"charge\", () => {",
            "logger.info(message)",
            "const total = items.reduce((sum, item) => sum + item.price, 0);",
            "let total: number = items.reduce((a, b) => a + b)",
            "const total = (a + b) * 2",
            "if x == y:",
            "x == charge(y)",
            "@app.route('/orders')",
            "// function chargeCard(card) {",
            "",
            "   ",
            "123abc(x) {",
        ] {
            assert_eq!(extract_declared_function_name(line), None, "{line}");
        }
        // A name longer than an identifier can be.
        assert_eq!(
            extract_declared_function_name(&format!("function {}() {{", "a".repeat(200))),
            None
        );
        // Only the start of a very long line is read.
        assert_eq!(
            extract_declared_function_name(&format!("{}function late() {{", " ".repeat(600))),
            None
        );
    }

    #[test]
    fn a_string_that_spells_a_route_is_one() {
        for literal in [
            "/api/orders/:id",
            "/api/orders/{order_id}",
            "/v1/users/*",
            "/checkout",
        ] {
            assert_eq!(read_route_literal(literal).as_deref(), Some(literal));
        }
        let long = format!("/{}", "a".repeat(300));
        for literal in [
            "/",
            "/x",
            "/12/34",
            "https://example.com/api",
            "//cdn.example.com/app.js",
            "/assets/app.js",
            "/etc/hosts.conf",
            "api/orders",
            "/api/orders?id=1",
            "/api orders",
            long.as_str(),
        ] {
            assert_eq!(read_route_literal(literal), None, "{literal}");
        }
        assert_eq!(
            extract_route_literals(
                "router.get(\"/api/orders/:id\", handler); router.post('/api/orders/:id'); x = `/checkout`; y = \"/checkout\""
            ),
            ["/api/orders/:id", "/checkout"]
        );
        // An unclosed quote ends the reading.
        assert_eq!(
            extract_route_literals("a(\"/api/orders\" + \"/rest"),
            ["/api/orders"]
        );
    }

    #[test]
    fn a_hunks_header_gives_where_it_starts_and_its_heading() {
        assert_eq!(
            parse_hunk_header("@@ -40,7 +41,9 @@ export function chargeCard(card) {"),
            Some(HunkHeader {
                base_start: 40,
                head_start: 41,
                heading: "export function chargeCard(card) {".to_string(),
            })
        );
        assert_eq!(
            parse_hunk_header("@@ -1 +1 @@"),
            Some(HunkHeader {
                base_start: 1,
                head_start: 1,
                heading: String::new(),
            })
        );
        for line in [
            "@@ -a,1 +1,1 @@",
            "@@ -1,1 1,1 @@",
            "@@ -1,1 +1,1",
            "@@ -1,1 +x @@",
            "@@@ -1 +1 @@@",
            "+++ b/src/charge.ts",
        ] {
            assert_eq!(parse_hunk_header(line), None, "{line}");
        }
    }

    #[test]
    fn a_replaced_line_touches_its_base_line_and_inserted_code_both_around_it() {
        let patch = [
            "@@ -40,6 +40,8 @@ export function chargeCard(card) {",
            "   const amount = card.amount;",
            "-  const id = card.id;",
            "+  if (!card) {",
            "+    throw new Error('no card');",
            "+  }",
            "+  const id = card.id;",
            "   return pay(id, amount);",
            " }",
            " ",
            "@@ -90,3 +92,4 @@ function refund(order) {",
            "   const total = order.total;",
            "+  audit(order);",
            "   return total;",
        ]
        .join("\n");
        let facts = read_patch(&patch);
        // Line 41 was replaced; base lines 90 and 91 sit around the insertion.
        assert_eq!(facts.base_lines, [range(41, 41), range(90, 91)]);
        assert_eq!(facts.function_names, ["chargeCard", "refund"]);
        // A deleted block touches each of its base lines.
        assert_eq!(
            read_patch(&["@@ -10,4 +10,1 @@", " a", "-b", "-c", "-d"].join("\n")).base_lines,
            [range(11, 13)]
        );
    }

    #[test]
    fn only_changed_lines_declare_functions_and_spell_routes() {
        let facts = read_patch(
            &[
                "@@ -1,3 +1,6 @@",
                " function untouched() {",
                "+function added(card) {",
                "+  return card;",
                "+}",
                "-def removed_one(x):",
            ]
            .join("\n"),
        );
        assert_eq!(facts.function_names, ["added", "removed_one"]);
        let facts = read_patch(
            &[
                "@@ -1,2 +1,2 @@",
                " router.get(\"/api/health\", ok);",
                "-router.get(\"/api/orders/:id\", show);",
                "+router.get(\"/api/orders/:orderId\", show);",
            ]
            .join("\n"),
        );
        assert_eq!(facts.routes, ["/api/orders/:id", "/api/orders/:orderId"]);
    }

    #[test]
    fn what_is_no_hunks_code_is_not_read() {
        let facts = read_patch(
            &[
                "+function notInAHunk() {",
                "@@ -5,1 +5,1 @@",
                "-a",
                "+b",
                "\\ No newline at end of file",
            ]
            .join("\n"),
        );
        assert!(facts.function_names.is_empty());
        assert_eq!(facts.base_lines, [range(5, 5)]);
        // Carriage returns are read as line ends.
        assert_eq!(
            read_patch("@@ -1,1 +1,1 @@\r\n-def a():\r\n+def b():\r\n").function_names,
            ["a", "b"]
        );
        // A file's functions are held to a number.
        let lines: Vec<String> = std::iter::once("@@ -1,1 +1,100 @@".to_string())
            .chain((0..100).map(|index| format!("+function f{index}() {{")))
            .collect();
        assert_eq!(
            read_patch(&lines.join("\n")).function_names.len(),
            PRODUCTION_REVIEW_LIMITS.max_functions_per_file
        );
    }

    #[test]
    fn line_numbers_merge_into_ranges() {
        assert_eq!(
            to_line_ranges([5, 3, 4, 10, 0, -2, 11, 4]),
            [range(3, 5), range(10, 11)]
        );
        let ranges = [range(3, 5)];
        assert!(is_line_in_ranges(3, &ranges));
        assert!(is_line_in_ranges(5, &ranges));
        assert!(!is_line_in_ranges(6, &ranges));
    }

    #[test]
    fn a_file_is_code_by_its_extension_and_not_a_dependencys() {
        for path in [
            "src/billing/charge.ts",
            "app/models/order.rb",
            "cmd/server/main.go",
            "src/main/java/com/acme/Billing.java",
            "service/api.py",
            "web/Checkout.vue",
        ] {
            assert!(is_code_file(path), "{path}");
        }
        for path in [
            "README.md",
            "package-lock.json",
            "config/app.yaml",
            "db/migrations/001.sql",
            "assets/logo.png",
            "node_modules/left-pad/index.js",
            "vendor/github.com/x/y.go",
            "Makefile",
        ] {
            assert!(!is_code_file(path), "{path}");
        }
    }

    #[test]
    fn the_changed_code_is_its_files_of_code_in_the_hosts_order() {
        let mut renamed = file("src/billing/refund.ts", "renamed", None);
        renamed.previous_filename = Some("src/billing/refunds.ts".to_string());
        let changed = read_changed_code(
            &[
                file("README.md", "modified", Some("@@ -1 +1 @@\n-a\n+b")),
                file(
                    "src/billing/charge.ts",
                    "modified",
                    Some("@@ -10,1 +10,1 @@ function chargeCard(card) {\n-a\n+b"),
                ),
                renamed,
            ],
            false,
        );
        assert_eq!(changed.file_count, 3);
        assert_eq!(changed.code_file_count, 2);
        assert!(!changed.is_truncated);
        let paths: Vec<&str> = changed
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(paths, ["src/billing/charge.ts", "src/billing/refund.ts"]);
        let first = changed.files.first();
        assert_eq!(
            first.map(|file| file.function_names.clone()),
            Some(vec!["chargeCard".to_string()])
        );
        assert_eq!(
            first.map(|file| file.base_lines.clone()),
            Some(vec![range(10, 10)])
        );
        let second = changed.files.get(1);
        assert_eq!(
            second.and_then(|file| file.previous_path.as_deref()),
            Some("src/billing/refunds.ts")
        );
        assert_eq!(second.map(|file| file.has_patch), Some(false));
    }

    #[test]
    fn the_changed_code_is_cut_and_says_so() {
        let limits = PRODUCTION_REVIEW_LIMITS;
        let files: Vec<PullRequestFileInput> = (0..limits.max_code_files + 5)
            .map(|index| file(&format!("src/f{index}.ts"), "added", None))
            .collect();
        let many = read_changed_code(&files, false);
        assert_eq!(many.files.len(), limits.max_code_files);
        assert_eq!(many.code_file_count, limits.max_code_files + 5);
        assert!(many.is_truncated);
        assert!(read_changed_code(&[], true).is_truncated);
        // The whole change's functions are held to a number.
        let files: Vec<PullRequestFileInput> = (0..10)
            .map(|index| {
                let lines: Vec<String> = std::iter::once("@@ -1,1 +1,20 @@".to_string())
                    .chain((0..20).map(|function| format!("+function f{index}_{function}() {{")))
                    .collect();
                file(
                    &format!("src/f{index}.ts"),
                    "added",
                    Some(&lines.join("\n")),
                )
            })
            .collect();
        assert_eq!(
            changed_function_names(&read_changed_code(&files, false)).len(),
            limits.max_functions
        );
    }

    #[test]
    fn a_runtime_path_matches_the_changed_file_it_is_the_tail_of() {
        let files = [
            changed_file("services/billing/src/billing/charge.ts", None),
            changed_file("src/orders/Order.java", None),
            changed_file("lib/report.ts", Some("lib/old-report.ts")),
            changed_file("a/util.ts", None),
            changed_file("b/util.ts", None),
        ];
        let found = match_changed_file("/app/src/billing/charge.ts", &files);
        assert_eq!(
            found.as_ref().map(|found| found.file.path.as_str()),
            Some("services/billing/src/billing/charge.ts")
        );
        assert_eq!(found.map(|found| found.shared_segments), Some(3));
        // A Java frame's file name alone: the one changed file of that name.
        assert_eq!(
            match_changed_file("Order.java", &files).map(|found| found.file.path.as_str()),
            Some("src/orders/Order.java")
        );
        // A name two changed files share matches neither.
        assert_eq!(match_changed_file("util.ts", &files), None);
        // A deeper path that shares only the file name is another file.
        assert_eq!(match_changed_file("/app/lib/x/charge.ts", &files), None);
        // The name a file had before its rename matches too.
        assert_eq!(
            match_changed_file("/srv/lib/old-report.ts", &files).map(|found| found.matched_path),
            Some("lib/old-report.ts".to_string())
        );
        // A dependency's file never matches, and an absurdly long path is not read.
        assert_eq!(
            match_changed_file("/app/node_modules/src/billing/charge.ts", &files),
            None
        );
        assert_eq!(
            match_changed_file(&format!("/{}charge.ts", "x/".repeat(600)), &files),
            None
        );
        assert_eq!(shared_trailing_segments("a/b/c.ts", "x/b/c.ts"), 2);
        assert_eq!(shared_trailing_segments("a/b/c.ts", "a/b/d.ts"), 0);
    }

    /// The fastest of three runs of `work`, as Node's `fastestRun` takes it.
    fn fastest(work: impl Fn()) -> Duration {
        (0..3)
            .map(|_| {
                let started = Instant::now();
                work();
                started.elapsed()
            })
            .min()
            .unwrap_or_default()
    }

    #[test]
    fn what_an_author_wrote_is_read_in_time_in_line_with_it() {
        let limit = Duration::from_secs(2);
        let declarations = format!("+{}", "function (".repeat(40_000));
        assert!(
            fastest(|| {
                read_patch(&format!("@@ -1,1 +1,1 @@\n{declarations}"));
            }) < limit
        );
        let quotes = format!("\"/{}", "a\"/".repeat(130_000));
        assert!(
            fastest(|| {
                extract_route_literals(&quotes);
                extract_declared_function_name(&quotes);
            }) < limit
        );
        let short_lines: Vec<String> = std::iter::once("@@ -1,1 +1,100000 @@".to_string())
            .chain((0..100_000).map(|index| {
                if index % 2 == 1 {
                    format!("+  x{index}(a);")
                } else {
                    format!("-  \"/r{index}\" + y")
                }
            }))
            .collect();
        let short_patch = short_lines.join("\n");
        assert!(
            fastest(|| {
                read_patch(&short_patch);
            }) < limit
        );
        let parentheses = format!("func {}{} name(", "(".repeat(200_000), ")".repeat(200_000));
        assert!(
            fastest(|| {
                extract_declared_function_name(&parentheses);
            }) < limit
        );
    }
}

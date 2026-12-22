//! Code, read as far as the Sensitive data rules need it (Node's
//! `ProductionReview/SensitiveData/SensitiveDataCode.ts` at `9d77202ce4e`).
//!
//! The telemetry rules read what a log call, a span's attribute, a metric's label or a prompt is
//! handed: the names it is handed, the keys they go in under, and the strings they are written
//! into. This is a tokenizer for that, the same for every language a service is written in -
//! names and their member chains (`user.email`, `$user->email`, `Rails::logger`), strings with
//! what they interpolate (`${email}`, f"{email}", "#{email}", "\(email)"), brackets, and the
//! punctuation keys and values are written with - and nothing more: it parses no grammar, so it
//! cannot be wrong about one.
//!
//! It reads text a pull request's author wrote: one pass, code unit by code unit (a line and a
//! column are UTF-16 positions, as Node's), never a pattern, and held to [`MAX_TOKENS`] tokens.
//! Pure: no IO.

use ou_data_classifier::js::{JsStr, JsString};

/// What a token is (`CodeTokenKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeTokenKind {
    /// A name and its member chain, its parts joined by ".": user.email.
    Name,
    String,
    Number,
    Punct,
}

/// One token (`CodeToken`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeToken {
    pub kind: CodeTokenKind,
    /// A name's chain ("user.email", "$" and "@" left off), a string's text without its quotes,
    /// a number, or the punctuation ("(", "=>", "...").
    pub text: String,
    /// Which of the lines it starts on, and where on it.
    pub line: usize,
    pub column: usize,
    /// A string's interpolated expressions, each as tokens. Empty for one that interpolates
    /// nothing.
    pub parts: Vec<Vec<CodeToken>>,
}

impl CodeToken {
    fn of(kind: CodeTokenKind, text: String, line: usize, column: usize) -> Self {
        Self {
            kind,
            text,
            line,
            column,
            parts: Vec::new(),
        }
    }

    /// Whether it is the punctuation `text`.
    pub fn is_punct(&self, text: &str) -> bool {
        self.kind == CodeTokenKind::Punct && self.text == text
    }
}

/// How a language writes what a string interpolates (`CodeLanguage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeLanguage {
    /// Line comments: "//" and "#".
    pub slash_comments: bool,
    pub hash_comments: bool,
    /// `...${expr}...`: JavaScript and TypeScript.
    pub template_literals: bool,
    /// "${expr}" and "$name" in a double-quoted string: Kotlin, Groovy, Dart, PHP, Scala.
    pub dollar_in_strings: bool,
    /// "#{expr}": Ruby, Elixir, CoffeeScript.
    pub hash_brace_in_strings: bool,
    /// f"{expr}" (Python) and $"{expr}" (C#): braces after a prefix.
    pub prefixed_brace_strings: bool,
    /// "\(expr)": Swift.
    pub backslash_paren_in_strings: bool,
    /// "{name}" in any string: Rust's format arguments.
    pub bare_brace_in_strings: bool,
    /// '$name' and '${expr}' in a single-quoted string too: Dart's.
    pub single_quotes_interpolate: bool,
    /// A variable's "$": PHP, Perl.
    pub dollar_names: bool,
}

const BASE: CodeLanguage = CodeLanguage {
    slash_comments: true,
    hash_comments: false,
    template_literals: false,
    dollar_in_strings: false,
    hash_brace_in_strings: false,
    prefixed_brace_strings: false,
    backslash_paren_in_strings: false,
    bare_brace_in_strings: false,
    single_quotes_interpolate: false,
    dollar_names: false,
};

/// `getCodeLanguage`: how each extension's language writes strings and comments.
pub fn code_language(extension: &str) -> CodeLanguage {
    match extension {
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" => {
            CodeLanguage {
                template_literals: true,
                ..BASE
            }
        }
        "py" => CodeLanguage {
            slash_comments: false,
            hash_comments: true,
            prefixed_brace_strings: true,
            ..BASE
        },
        "rb" | "ex" | "exs" => CodeLanguage {
            slash_comments: false,
            hash_comments: true,
            hash_brace_in_strings: true,
            ..BASE
        },
        "php" => CodeLanguage {
            hash_comments: true,
            dollar_in_strings: true,
            dollar_names: true,
            ..BASE
        },
        "pl" | "pm" => CodeLanguage {
            slash_comments: false,
            hash_comments: true,
            dollar_in_strings: true,
            dollar_names: true,
            ..BASE
        },
        "kt" | "kts" | "groovy" | "scala" => CodeLanguage {
            dollar_in_strings: true,
            ..BASE
        },
        "dart" => CodeLanguage {
            dollar_in_strings: true,
            single_quotes_interpolate: true,
            ..BASE
        },
        "cs" => CodeLanguage {
            prefixed_brace_strings: true,
            ..BASE
        },
        "swift" => CodeLanguage {
            backslash_paren_in_strings: true,
            ..BASE
        },
        "rs" => CodeLanguage {
            bare_brace_in_strings: true,
            ..BASE
        },
        "jl" => CodeLanguage {
            slash_comments: false,
            hash_comments: true,
            ..BASE
        },
        _ => BASE,
    }
}

/// The most tokens one read takes: a call's arguments are never a book (`MAX_TOKENS`).
pub const MAX_TOKENS: usize = 4000;

/// The longest name chain, string or number one token holds.
const MAX_TOKEN_LENGTH: usize = 400;

/// The deepest a string's interpolation is read inside another's. Node reads them as deep as its
/// call stack lets it; past this, a string's interpolations are read as its text, so a line the
/// author wrote can never run this server out of stack.
const MAX_INTERPOLATION_DEPTH: usize = 64;

/// What makes a string interpolate braces: Python's f-strings, C#'s $"...".
const STRING_PREFIXES: &[&str] = &[
    "rf", "fr", "Rf", "fR", "RF", "FR", "f", "F", "$@", "@$", "$",
];

/// Punctuation of two or three characters, the longest first.
const LONG_PUNCTUATION: &[&str] = &[
    "...", "===", "!==", "**", "=>", "->", "::", "?.", "==", "!=", "<=", ">=", "&&", "||", "??",
];

fn is_ascii_letter(code: Option<u16>) -> bool {
    matches!(code, Some(0x61..=0x7a | 0x41..=0x5a))
}

fn is_digit(code: Option<u16>) -> bool {
    matches!(code, Some(0x30..=0x39))
}

/// `isWhiteSpaceCode`: what `\s` matches.
fn is_white_space(code: u16) -> bool {
    ou_data_classifier::js::is_js_white_space(code)
}

fn is_name_start(code: Option<u16>) -> bool {
    is_ascii_letter(code) || code == Some(0x5f)
}

fn is_name_part(code: Option<u16>) -> bool {
    is_name_start(code) || is_digit(code)
}

fn unit(character: char) -> Option<u16> {
    let mut buffer = [0u16; 2];
    character.encode_utf16(&mut buffer).first().copied()
}

/// What [`tokenize`] read (`TokenizeResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenizeResult {
    pub tokens: Vec<CodeToken>,
    /// Where reading stopped: the line, and the column on it.
    pub end_line: usize,
    pub end_column: usize,
}

/// A reader of lines, from a line and a column on, as far as the lines and the tokens end. A
/// string or a comment that spans lines is read across them.
struct Tokenizer<'a> {
    lines: &'a [JsString],
    language: CodeLanguage,
    line: usize,
    column: usize,
    /// The last line read; below 0 when there is none.
    last_line: i64,
    count: usize,
    depth: usize,
}

impl Tokenizer<'_> {
    fn text(&self) -> JsStr<'_> {
        self.lines
            .get(self.line)
            .map(JsString::as_js)
            .unwrap_or_default()
    }

    /// `peek(offset)`: the code unit `offset` past the column, none past the line's end.
    fn peek(&self, offset: usize) -> Option<u16> {
        self.text().at(self.column + offset)
    }

    /// `codeAt(-1)`: the code unit before the column.
    fn before(&self) -> Option<u16> {
        self.column
            .checked_sub(1)
            .and_then(|index| self.text().at(index))
    }

    fn at_line_end(&self) -> bool {
        self.column >= self.text().len()
    }

    /// On to the next line: false when there is none to read.
    fn next_line(&mut self) -> bool {
        if i64::try_from(self.line).unwrap_or(i64::MAX) >= self.last_line {
            self.column = self.text().len();
            return false;
        }
        self.line += 1;
        self.column = 0;
        true
    }

    fn starts_here(&self, literal: &str) -> bool {
        self.text().starts_with_at(literal, self.column)
    }

    /// The next token, or none at the end. A token is never longer than `MAX_TOKEN_LENGTH`: a
    /// longer one is cut there and read on.
    fn next(&mut self) -> Option<CodeToken> {
        loop {
            if self.count >= MAX_TOKENS {
                return None;
            }
            if self.at_line_end() {
                if !self.next_line() {
                    return None;
                }
                continue;
            }
            let code = self.peek(0)?;
            if is_white_space(code) {
                self.column += 1;
                continue;
            }
            let following = self.peek(1);
            // Comments: to the end of the line, or the end of a block.
            if (self.language.slash_comments && code == 0x2f && following == Some(0x2f))
                || (self.language.hash_comments
                    && code == 0x23
                    && !(self.language.hash_brace_in_strings && following == Some(0x7b)))
            {
                self.column = self.text().len();
                continue;
            }
            if self.language.slash_comments && code == 0x2f && following == Some(0x2a) {
                self.column += 2;
                self.skip_block_comment();
                continue;
            }
            self.count += 1;
            let line = self.line;
            let column = self.column;
            // A string, with the prefix that makes it interpolate.
            if let Some(prefix) = self.read_string_prefix() {
                self.column += prefix.len();
                return Some(self.read_string(line, column, prefix));
            }
            if self.is_quote(Some(code)) {
                return Some(self.read_string(line, column, ""));
            }
            if is_name_start(Some(code))
                || ((code == 0x24 || code == 0x40) && is_name_start(following))
            {
                return Some(self.read_name(line, column));
            }
            if is_digit(Some(code)) {
                let text = self.text();
                let mut end = self.column;
                while end < text.len()
                    && end - self.column < MAX_TOKEN_LENGTH
                    && (is_name_part(text.at(end)) || text.at(end) == Some(0x2e))
                {
                    end += 1;
                }
                let number = text.slice(self.column, end).to_string();
                self.column = end;
                return Some(CodeToken::of(CodeTokenKind::Number, number, line, column));
            }
            for punctuation in LONG_PUNCTUATION {
                if self.starts_here(punctuation) {
                    self.column += punctuation.len();
                    return Some(CodeToken::of(
                        CodeTokenKind::Punct,
                        (*punctuation).to_string(),
                        line,
                        column,
                    ));
                }
            }
            let character = self.text().slice(self.column, self.column + 1).to_string();
            self.column += 1;
            return Some(CodeToken::of(CodeTokenKind::Punct, character, line, column));
        }
    }

    fn skip_block_comment(&mut self) {
        loop {
            if let Some(end) = self.text().index_of("*/", self.column) {
                self.column = end + 2;
                return;
            }
            if !self.next_line() {
                return;
            }
        }
    }

    fn is_quote(&self, character: Option<u16>) -> bool {
        character == Some(0x22)
            || character == Some(0x27)
            || (character == Some(0x60) && self.language.template_literals)
    }

    /// The prefix of a string that interpolates - f, rf, fr (Python), $ or $@ (C#) - when one
    /// starts here.
    fn read_string_prefix(&self) -> Option<&'static str> {
        if !self.language.prefixed_brace_strings {
            return None;
        }
        // A name that only ends in an f is no prefix: `elif"`.
        if self.column > 0 && is_name_part(self.before()) {
            return None;
        }
        STRING_PREFIXES
            .iter()
            .find(|prefix| self.starts_here(prefix) && self.is_quote(self.peek(prefix.len())))
            .copied()
    }

    fn read_name(&mut self, line: usize, column: usize) -> CodeToken {
        let text = self
            .lines
            .get(self.line)
            .map(JsString::as_js)
            .unwrap_or_default();
        let mut index = self.column;
        let mut parts: Vec<String> = Vec::new();
        let is_sigil = |code: Option<u16>| code == Some(0x24) || code == Some(0x40);
        loop {
            // A "$" (PHP, Perl) or an "@" (Ruby's instance variables) before a part.
            if is_sigil(text.at(index)) && is_name_start(text.at(index + 1)) {
                index += 1;
            }
            let start = index;
            while index < text.len()
                && is_name_part(text.at(index))
                && index - start < MAX_TOKEN_LENGTH
            {
                index += 1;
            }
            parts.push(text.slice(start, index).to_string());
            // The chain goes on through ".", "?.", "->" and "::" to another name.
            let separator = if text.at(index) == Some(0x2e) {
                1
            } else if text.starts_with_at("?.", index)
                || text.starts_with_at("->", index)
                || text.starts_with_at("::", index)
            {
                2
            } else {
                0
            };
            let after_separator = index + separator;
            if separator == 0
                || parts.len() >= 12
                || !(is_name_start(text.at(after_separator))
                    || (is_sigil(text.at(after_separator))
                        && is_name_start(text.at(after_separator + 1))))
            {
                break;
            }
            index = after_separator;
        }
        self.column = index;
        CodeToken::of(CodeTokenKind::Name, parts.join("."), line, column)
    }

    /// A string from its opening quote on: its text, and what it interpolates, each read as code
    /// of its own. Python's and Kotlin's triple quotes, and a template literal, may span lines.
    fn read_string(&mut self, line: usize, column: usize, prefix: &str) -> CodeToken {
        let quote = self.peek(0);
        let is_triple = quote != Some(0x60) && self.peek(1) == quote && self.peek(2) == quote;
        let quote_text = self.text().slice(self.column, self.column + 1).to_string();
        let closing = if is_triple {
            quote_text.repeat(3)
        } else {
            quote_text
        };
        let closing_length = closing.encode_utf16().count();
        let spans_lines = is_triple || quote == Some(0x60);
        let interpolates = self.interpolates(quote, prefix) && self.depth < MAX_INTERPOLATION_DEPTH;
        self.column += closing_length;
        let mut text: Vec<u16> = Vec::new();
        let mut parts: Vec<Vec<CodeToken>> = Vec::new();
        loop {
            if self.at_line_end() {
                if !spans_lines || !self.next_line() {
                    break;
                }
                text.push(0x0a);
                continue;
            }
            if closing_length > 0 && self.starts_here(&closing) {
                self.column += closing_length;
                break;
            }
            let character = self.peek(0);
            if character == Some(0x5c) {
                // Swift's "\(expr)".
                if interpolates
                    && self.language.backslash_paren_in_strings
                    && self.peek(1) == Some(0x28)
                {
                    self.column += 2;
                    parts.push(self.read_interpolation(0x29));
                    continue;
                }
                self.column += 2;
                continue;
            }
            if interpolates {
                if let Some(opening) = self.read_interpolation_opening() {
                    if opening == "$name" {
                        let (line, column) = (self.line, self.column);
                        parts.push(vec![self.read_name(line, column)]);
                    } else {
                        self.column += opening.len();
                        parts.push(self.read_interpolation(0x7d));
                    }
                    continue;
                }
            }
            if text.len() < MAX_TOKEN_LENGTH {
                text.extend(character);
            }
            self.column += 1;
        }
        CodeToken {
            kind: CodeTokenKind::String,
            text: String::from_utf16_lossy(&text),
            line,
            column,
            parts,
        }
    }

    fn interpolates(&self, quote: Option<u16>, prefix: &str) -> bool {
        if quote == Some(0x60) {
            return self.language.template_literals;
        }
        if !prefix.is_empty() {
            return true;
        }
        if quote == Some(0x27) && self.language.single_quotes_interpolate {
            return true;
        }
        if quote != Some(0x22) {
            return self.language.bare_brace_in_strings;
        }
        self.language.dollar_in_strings
            || self.language.hash_brace_in_strings
            || self.language.backslash_paren_in_strings
            || self.language.bare_brace_in_strings
    }

    /// What opens an interpolation here, in the language's way - "${", "#{", "{" - or "$name"
    /// for PHP's and Kotlin's bare variable; none for none.
    fn read_interpolation_opening(&mut self) -> Option<&'static str> {
        let character = self.peek(0);
        let following = self.peek(1);
        if character == Some(0x24) && following == Some(0x7b) {
            return Some("${");
        }
        if character == Some(0x24) && self.language.dollar_in_strings && is_name_start(following) {
            return Some("$name");
        }
        if self.language.hash_brace_in_strings && character == Some(0x23) && following == Some(0x7b)
        {
            return Some("#{");
        }
        if (self.language.prefixed_brace_strings || self.language.bare_brace_in_strings)
            && character == Some(0x7b)
        {
            // "{{" is a brace, written twice.
            if following == Some(0x7b) {
                self.column += 1;
                return None;
            }
            return Some("{");
        }
        if self.language.dollar_in_strings && character == Some(0x7b) && following == Some(0x24) {
            // PHP's "{$user->email}".
            return Some("{");
        }
        None
    }

    /// The code an interpolation holds, to the bracket that closes it.
    fn read_interpolation(&mut self, closing: u16) -> Vec<CodeToken> {
        let (opening, closing_text) = if closing == 0x29 {
            ("(", ")")
        } else {
            ("{", "}")
        };
        let mut tokens = Vec::new();
        let mut depth: i64 = 0;
        self.depth += 1;
        loop {
            if self.at_line_end() {
                break;
            }
            if self.peek(0) == Some(closing) && depth == 0 {
                self.column += 1;
                break;
            }
            let Some(token) = self.next() else {
                break;
            };
            if token.is_punct(opening) {
                depth += 1;
            } else if token.is_punct(closing_text) {
                depth -= 1;
            }
            tokens.push(token);
        }
        self.depth -= 1;
        tokens
    }
}

/// What [`tokenize`] reads (the argument of Node's `tokenize`).
#[derive(Debug, Clone, Copy)]
pub struct TokenizeInput<'a> {
    pub lines: &'a [JsString],
    pub language: CodeLanguage,
    pub line: usize,
    pub column: usize,
    pub last_line: usize,
    /// Only as far as the bracket that is open at the column closes (the "(" just before it, a
    /// call's).
    pub until_closed: bool,
}

/// `tokenize`: the tokens of `lines` from a line and a column on, up to `last_line` - all of
/// them, or with `until_closed` only as far as the bracket open there closes.
pub fn tokenize(input: TokenizeInput<'_>) -> TokenizeResult {
    let last_line = i64::try_from(input.last_line)
        .unwrap_or(i64::MAX)
        .min(i64::try_from(input.lines.len()).unwrap_or(i64::MAX) - 1);
    let mut tokenizer = Tokenizer {
        lines: input.lines,
        language: input.language,
        line: input.line,
        column: input.column,
        last_line,
        count: 0,
        depth: 0,
    };
    let mut tokens = Vec::new();
    let mut depth: i64 = 0;
    while let Some(token) = tokenizer.next() {
        if input.until_closed && token.kind == CodeTokenKind::Punct {
            match token.text.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
        tokens.push(token);
    }
    TokenizeResult {
        tokens,
        end_line: tokenizer.line,
        end_column: tokenizer.column,
    }
}

/// `lastPartOf`: the last part of a name's chain - "email" of "user.email".
pub fn last_part_of(chain: &str) -> &str {
    chain.rsplit_once('.').map_or(chain, |(_, last)| last)
}

/// `receiverOf`: the parts of a name's chain before its last - "user" of "user.email".
pub fn receiver_of(chain: &str) -> &str {
    chain.rsplit_once('.').map_or("", |(receiver, _)| receiver)
}

/// A line read for the tokenizer: its code units.
pub fn js_lines<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<JsString> {
    texts.into_iter().map(JsString::from).collect()
}

/// Whether `character` is the code unit `code` (for callers matching one character).
pub fn is_unit(code: Option<u16>, character: char) -> bool {
    code.is_some() && code == unit(character)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(lines: &[&str], extension: &str) -> Vec<CodeToken> {
        let lines = js_lines(lines.iter().copied());
        tokenize(TokenizeInput {
            lines: &lines,
            language: code_language(extension),
            line: 0,
            column: 0,
            last_line: lines.len().saturating_sub(1),
            until_closed: false,
        })
        .tokens
    }

    fn texts(tokens: &[CodeToken]) -> Vec<(CodeTokenKind, &str)> {
        tokens
            .iter()
            .map(|token| (token.kind, token.text.as_str()))
            .collect()
    }

    #[test]
    fn names_keep_their_member_chain_and_leave_sigils_off() {
        let tokens = read(&["logger.info($user->email, @user.name, a?.b::c)"], "php");
        assert_eq!(
            texts(&tokens),
            vec![
                (CodeTokenKind::Name, "logger.info"),
                (CodeTokenKind::Punct, "("),
                (CodeTokenKind::Name, "user.email"),
                (CodeTokenKind::Punct, ","),
                (CodeTokenKind::Name, "user.name"),
                (CodeTokenKind::Punct, ","),
                (CodeTokenKind::Name, "a.b.c"),
                (CodeTokenKind::Punct, ")"),
            ]
        );
        assert_eq!((tokens[2].line, tokens[2].column), (0, 12));
    }

    #[test]
    fn strings_keep_what_they_interpolate_in_each_language() {
        let tokens = read(&["log(`user ${user.email} in`)"], "ts");
        assert_eq!(tokens[2].kind, CodeTokenKind::String);
        assert_eq!(tokens[2].text, "user  in");
        assert_eq!(
            texts(&tokens[2].parts[0]),
            vec![(CodeTokenKind::Name, "user.email")]
        );

        let python = read(&["print(f\"{email} {{x}}\")", "elif\"x\""], "py");
        assert_eq!(python[2].text, " {x}}");
        assert_eq!(
            texts(&python[2].parts[0]),
            vec![(CodeTokenKind::Name, "email")]
        );
        assert_eq!(python[4].kind, CodeTokenKind::Name);
        assert!(python[5].parts.is_empty());

        let ruby = read(&["logger.info \"#{user.email}\" # a comment"], "rb");
        assert_eq!(ruby.len(), 2);
        assert_eq!(
            texts(&ruby[1].parts[0]),
            vec![(CodeTokenKind::Name, "user.email")]
        );

        let kotlin = read(&["log(\"to $email and ${user.phone}\")"], "kt");
        assert_eq!(kotlin[2].parts.len(), 2);
        assert_eq!(kotlin[2].parts[1][0].text, "user.phone");

        let swift = read(&["print(\"\\(user.email)\")"], "swift");
        assert_eq!(swift[2].parts[0][0].text, "user.email");

        let rust = read(&["info!(\"{email}\")"], "rs");
        assert_eq!(rust[3].parts[0][0].text, "email");
    }

    #[test]
    fn comments_are_skipped_and_triple_quotes_span_lines() {
        let tokens = read(&["a /* x", "y */ b // c", "\"\"\"one", "two\"\"\" d"], "kt");
        assert_eq!(
            texts(&tokens),
            vec![
                (CodeTokenKind::Name, "a"),
                (CodeTokenKind::Name, "b"),
                (CodeTokenKind::String, "one\ntwo"),
                (CodeTokenKind::Name, "d"),
            ]
        );
    }

    #[test]
    fn numbers_and_punctuation_are_read_longest_first() {
        let tokens = read(&["x => 1.5e3 ... ?? !== ;"], "js");
        assert_eq!(
            texts(&tokens),
            vec![
                (CodeTokenKind::Name, "x"),
                (CodeTokenKind::Punct, "=>"),
                (CodeTokenKind::Number, "1.5e3"),
                (CodeTokenKind::Punct, "..."),
                (CodeTokenKind::Punct, "??"),
                (CodeTokenKind::Punct, "!=="),
                (CodeTokenKind::Punct, ";"),
            ]
        );
    }

    #[test]
    fn a_read_until_closed_stops_at_the_bracket_open_before_it() {
        let lines = js_lines(["log(a, f(b), [c]) + d"]);
        let read = tokenize(TokenizeInput {
            lines: &lines,
            language: code_language("ts"),
            line: 0,
            column: 4,
            last_line: 0,
            until_closed: true,
        });
        assert_eq!(read.tokens.len(), 10);
        assert_eq!(
            read.tokens.last().map(|token| token.text.as_str()),
            Some("]")
        );
        assert_eq!((read.end_line, read.end_column), (0, 17));
    }

    #[test]
    fn a_read_is_held_to_its_tokens_and_its_depth() {
        let many = vec!["a ".repeat(3000); 2];
        let tokens = read(&many.iter().map(String::as_str).collect::<Vec<_>>(), "ts");
        assert_eq!(tokens.len(), MAX_TOKENS);
        let deep = format!("{}x", "`${".repeat(600));
        let tokens = read(&[&deep], "ts");
        assert_eq!(tokens.len(), 1);
        let empty = tokenize(TokenizeInput {
            lines: &[],
            language: BASE,
            line: 0,
            column: 0,
            last_line: 0,
            until_closed: false,
        });
        assert!(empty.tokens.is_empty());
    }

    #[test]
    fn a_chain_is_cut_into_its_last_part_and_its_receiver() {
        assert_eq!(last_part_of("user.email"), "email");
        assert_eq!(receiver_of("user.email"), "user");
        assert_eq!(last_part_of("email"), "email");
        assert_eq!(receiver_of("email"), "");
        assert!(is_unit(Some(0x28), '('));
        assert!(!is_unit(None, '('));
    }
}

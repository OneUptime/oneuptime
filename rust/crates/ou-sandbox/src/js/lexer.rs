//! Lexer/tokenizer for the bounded ECMAScript interpreter.

use crate::error::SandboxError;

/// Maximum token count permitted in a single script to guard against DoS inputs.
pub const MAX_SCRIPT_TOKENS: usize = 200_000;

/// Parsed raw template literal segments `(cooked_text, raw_text, Option<expr_source>)`.
pub type RawTemplateParts = Vec<(String, String, Option<String>)>;

/// Token variant produced by `tokenize`.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Literals & identifiers
    Ident(String),
    PrivateIdent(String),
    Number(f64),
    BigInt(i128),
    String(String),
    /// Regular expression literal `(pattern, flags)`.
    RegExp(String, String),
    /// Raw template literal pieces: `(cooked_text, raw_text, Option<expr_source>)` pairs.
    Template(RawTemplateParts),

    // Keywords
    Const,
    Let,
    Var,
    Function,
    Async,
    Await,
    Return,
    If,
    Else,
    While,
    Do,
    For,
    Of,
    In,
    InstanceOf,
    Switch,
    Case,
    Default,
    Break,
    Continue,
    Try,
    Catch,
    Finally,
    Throw,
    New,
    Class,
    Extends,
    Super,
    This,
    TypeOf,
    Void,
    Delete,
    True,
    False,
    Null,
    Undefined,

    // Punctuation & operators
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Semi,
    Colon,
    Question,
    QuestionDot,
    Dot,
    Spread,
    Arrow,
    Plus,
    PlusPlus,
    PlusEq,
    Minus,
    MinusMinus,
    MinusEq,
    Star,
    StarStar,
    StarStarEq,
    StarEq,
    Slash,
    SlashEq,
    Percent,
    PercentEq,
    Eq,
    EqEq,
    EqEqEq,
    Bang,
    BangEq,
    BangEqEq,
    Tilde,
    Lt,
    Le,
    Shl,
    ShlEq,
    Gt,
    Ge,
    Shr,
    ShrEq,
    Ushr,
    UshrEq,
    Amp,
    AmpEq,
    AmpAmp,
    AmpAmpEq,
    Pipe,
    PipeEq,
    PipePipe,
    PipePipeEq,
    Caret,
    CaretEq,
    QuestionQuestion,
    QuestionQuestionEq,
    Eof,
}

/// The reserved words the interpreter reads, as written.
static KEYWORDS: [(&str, TokenKind); 36] = [
    ("const", TokenKind::Const),
    ("let", TokenKind::Let),
    ("var", TokenKind::Var),
    ("function", TokenKind::Function),
    ("async", TokenKind::Async),
    ("await", TokenKind::Await),
    ("return", TokenKind::Return),
    ("if", TokenKind::If),
    ("else", TokenKind::Else),
    ("while", TokenKind::While),
    ("do", TokenKind::Do),
    ("for", TokenKind::For),
    ("of", TokenKind::Of),
    ("in", TokenKind::In),
    ("instanceof", TokenKind::InstanceOf),
    ("switch", TokenKind::Switch),
    ("case", TokenKind::Case),
    ("default", TokenKind::Default),
    ("break", TokenKind::Break),
    ("continue", TokenKind::Continue),
    ("try", TokenKind::Try),
    ("catch", TokenKind::Catch),
    ("finally", TokenKind::Finally),
    ("throw", TokenKind::Throw),
    ("new", TokenKind::New),
    ("class", TokenKind::Class),
    ("extends", TokenKind::Extends),
    ("super", TokenKind::Super),
    ("this", TokenKind::This),
    ("typeof", TokenKind::TypeOf),
    ("void", TokenKind::Void),
    ("delete", TokenKind::Delete),
    ("true", TokenKind::True),
    ("false", TokenKind::False),
    ("null", TokenKind::Null),
    ("undefined", TokenKind::Undefined),
];

/// The punctuators the interpreter reads, as written: longest first, so the
/// longest one the source has is read.
static PUNCTUATORS: [(&str, TokenKind); 57] = [
    (">>>=", TokenKind::UshrEq),
    ("===", TokenKind::EqEqEq),
    ("!==", TokenKind::BangEqEq),
    (">>>", TokenKind::Ushr),
    ("<<=", TokenKind::ShlEq),
    (">>=", TokenKind::ShrEq),
    ("**=", TokenKind::StarStarEq),
    ("...", TokenKind::Spread),
    ("??=", TokenKind::QuestionQuestionEq),
    ("||=", TokenKind::PipePipeEq),
    ("&&=", TokenKind::AmpAmpEq),
    ("=>", TokenKind::Arrow),
    ("==", TokenKind::EqEq),
    ("!=", TokenKind::BangEq),
    ("<=", TokenKind::Le),
    (">=", TokenKind::Ge),
    ("<<", TokenKind::Shl),
    (">>", TokenKind::Shr),
    ("&&", TokenKind::AmpAmp),
    ("||", TokenKind::PipePipe),
    ("??", TokenKind::QuestionQuestion),
    ("?.", TokenKind::QuestionDot),
    ("++", TokenKind::PlusPlus),
    ("--", TokenKind::MinusMinus),
    ("**", TokenKind::StarStar),
    ("+=", TokenKind::PlusEq),
    ("-=", TokenKind::MinusEq),
    ("*=", TokenKind::StarEq),
    ("/=", TokenKind::SlashEq),
    ("%=", TokenKind::PercentEq),
    ("&=", TokenKind::AmpEq),
    ("|=", TokenKind::PipeEq),
    ("^=", TokenKind::CaretEq),
    ("(", TokenKind::LParen),
    (")", TokenKind::RParen),
    ("{", TokenKind::LBrace),
    ("}", TokenKind::RBrace),
    ("[", TokenKind::LBracket),
    ("]", TokenKind::RBracket),
    (",", TokenKind::Comma),
    (";", TokenKind::Semi),
    (":", TokenKind::Colon),
    ("?", TokenKind::Question),
    (".", TokenKind::Dot),
    ("+", TokenKind::Plus),
    ("-", TokenKind::Minus),
    ("*", TokenKind::Star),
    ("/", TokenKind::Slash),
    ("%", TokenKind::Percent),
    ("=", TokenKind::Eq),
    ("!", TokenKind::Bang),
    ("~", TokenKind::Tilde),
    ("<", TokenKind::Lt),
    (">", TokenKind::Gt),
    ("&", TokenKind::Amp),
    ("|", TokenKind::Pipe),
    ("^", TokenKind::Caret),
];

impl TokenKind {
    /// The reserved word this token is, as written.
    pub fn keyword(&self) -> Option<&'static str> {
        KEYWORDS
            .iter()
            .find(|(_, kind)| kind == self)
            .map(|(text, _)| *text)
    }

    /// V8's SyntaxError for this token where it does not belong:
    /// "Unexpected token ';'", "Unexpected identifier 'x'".
    pub fn unexpected(&self) -> SandboxError {
        let message = match self {
            Self::Ident(name) | Self::PrivateIdent(name) => {
                format!("Unexpected identifier '{name}'")
            }
            // Names to sloppy-mode JavaScript, not reserved words.
            Self::Let | Self::Undefined => format!(
                "Unexpected identifier '{}'",
                self.keyword().unwrap_or_default()
            ),
            Self::Number(_) | Self::BigInt(_) => "Unexpected number".to_string(),
            Self::String(_) => "Unexpected string".to_string(),
            Self::RegExp(_, _) => "Invalid regular expression".to_string(),
            Self::Template(_) => "Unexpected template string".to_string(),
            // VMRunner wraps the script in a function: what V8 meets where
            // the script ends is the brace that closes it.
            Self::Eof => "Unexpected token '}'".to_string(),
            token => {
                let text = KEYWORDS
                    .iter()
                    .chain(PUNCTUATORS.iter())
                    .find(|(_, kind)| kind == token)
                    .map_or("", |(text, _)| *text);
                format!("Unexpected token '{text}'")
            }
        };
        SandboxError::SyntaxError(message)
    }
}

/// V8's SyntaxError for source text that makes no token.
fn invalid_token() -> SandboxError {
    SandboxError::SyntaxError("Invalid or unexpected token".to_string())
}

/// V8's SyntaxError for source text that ends inside a token.
fn unexpected_end() -> SandboxError {
    SandboxError::SyntaxError("Unexpected end of input".to_string())
}

/// A script's tokens, their byte spans in the source, and before each whether
/// a line ended since the one before it.
#[derive(Debug, Clone, PartialEq)]
pub struct Tokens {
    /// The tokens, ending with `Eof`.
    pub kinds: Vec<TokenKind>,
    /// Whether a line terminator comes before each token.
    pub line_breaks: Vec<bool>,
    /// `(start_byte, end_byte)` in the original source for each token.
    pub spans: Vec<(usize, usize)>,
}

/// Whether `c`, beyond ASCII, is white space to JavaScript, and whether it
/// ends a line.
fn unicode_space(c: char) -> Option<bool> {
    match c {
        '\u{2028}' | '\u{2029}' => Some(true),
        '\u{a0}'
        | '\u{feff}'
        | '\u{1680}'
        | '\u{2000}'..='\u{200a}'
        | '\u{202f}'
        | '\u{205f}'
        | '\u{3000}' => Some(false),
        _ => None,
    }
}

/// Whether `/` immediately following `tokens` begins a regular expression literal
/// rather than a division operator.
fn slash_starts_regex(tokens: &[TokenKind]) -> bool {
    match tokens.last() {
        None => true,
        Some(TokenKind::RParen) => {
            // `if (cond) /re/`, `while (cond) /re/`, `for (...) /re/` start a regex!
            let mut depth = 0usize;
            for idx in (0..tokens.len()).rev() {
                match tokens[idx] {
                    TokenKind::RParen => depth += 1,
                    TokenKind::LParen => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return idx > 0
                                && matches!(
                                    tokens[idx - 1],
                                    TokenKind::If | TokenKind::While | TokenKind::For
                                );
                        }
                    }
                    _ => {}
                }
            }
            false
        }
        Some(
            TokenKind::Ident(_)
            | TokenKind::PrivateIdent(_)
            | TokenKind::Number(_)
            | TokenKind::BigInt(_)
            | TokenKind::String(_)
            | TokenKind::RegExp(_, _)
            | TokenKind::Template(_)
            | TokenKind::True
            | TokenKind::False
            | TokenKind::Null
            | TokenKind::Undefined
            | TokenKind::This
            | TokenKind::Super
            | TokenKind::RBracket
            | TokenKind::RBrace
            | TokenKind::PlusPlus
            | TokenKind::MinusMinus,
        ) => false,
        Some(_) => true,
    }
}

/// Tokenizes ECMAScript source text into a bounded vector of tokens.
pub fn tokenize(source: &str) -> Result<Tokens, SandboxError> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut tokens = Vec::new();
    let mut line_breaks = Vec::new();
    let mut spans = Vec::new();
    let mut line_break = false;

    while pos < len {
        if tokens.len() >= MAX_SCRIPT_TOKENS {
            return Err(SandboxError::SyntaxError(
                "Script exceeds maximum allowed token count".to_string(),
            ));
        }
        // The token just read: whether a line ended before it.
        if tokens.len() > line_breaks.len() {
            line_breaks.push(line_break);
            line_break = false;
        }

        let b = bytes[pos];
        if b.is_ascii_whitespace() || b == 0x0b {
            line_break |= b == b'\n' || b == b'\r';
            pos += 1;
            continue;
        }
        let ch = source[pos..].chars().next().unwrap_or_default();
        if let Some(ends_line) = unicode_space(ch) {
            line_break |= ends_line;
            pos += ch.len_utf8();
            continue;
        }

        // Line comment `// ...`
        if b == b'/' && pos + 1 < len && bytes[pos + 1] == b'/' {
            pos += 2;
            while pos < len && bytes[pos] != b'\n' && bytes[pos] != b'\r' {
                pos += 1;
            }
            continue;
        }

        // Block comment `/* ... */`, a line break if one is in it.
        if b == b'/' && pos + 1 < len && bytes[pos + 1] == b'*' {
            let Some(length) = source[pos + 2..].find("*/") else {
                return Err(invalid_token());
            };
            let comment = &source[pos + 2..pos + 2 + length];
            line_break |= comment.contains(['\n', '\r', '\u{2028}', '\u{2029}']);
            pos += length + 4;
            continue;
        }

        // Regular expression literal `/pattern/flags` when `/` cannot be division.
        if b == b'/' && slash_starts_regex(&tokens) {
            let start = pos;
            let (pattern, flags, next_pos) = read_regexp(source, pos)?;
            tokens.push(TokenKind::RegExp(pattern, flags));
            spans.push((start, next_pos));
            pos = next_pos;
            continue;
        }

        // String literal `'...'` or `"..."`
        if b == b'\'' || b == b'"' {
            let start = pos;
            let (s, next_pos) = read_string(source, pos, b)?;
            tokens.push(TokenKind::String(s));
            spans.push((start, next_pos));
            pos = next_pos;
            continue;
        }

        // Template literal `` `...` ``
        if b == b'`' {
            let start = pos;
            let (parts, next_pos) = read_template(source, pos)?;
            tokens.push(TokenKind::Template(parts));
            spans.push((start, next_pos));
            pos = next_pos;
            continue;
        }

        // Number or BigInt literal
        if b.is_ascii_digit() || (b == b'.' && pos + 1 < len && bytes[pos + 1].is_ascii_digit()) {
            let start = pos;
            let (tok, next_pos) = read_number(source, pos)?;
            tokens.push(tok);
            spans.push((start, next_pos));
            pos = next_pos;
            continue;
        }

        // Private identifier `#field`
        if b == b'#' {
            if let Some(next_ch) = source[pos + 1..]
                .chars()
                .next()
                .filter(|c| is_ident_start(*c))
            {
                let start = pos;
                pos += 1 + next_ch.len_utf8();
                while let Some(next) = source[pos..]
                    .chars()
                    .next()
                    .filter(|c| is_ident_continue(*c))
                {
                    pos += next.len_utf8();
                }
                tokens.push(TokenKind::PrivateIdent(source[start..pos].to_string()));
                spans.push((start, pos));
                continue;
            }
        }

        // Identifier or keyword
        if is_ident_start(ch) {
            let start = pos;
            pos += ch.len_utf8();
            while let Some(next) = source[pos..]
                .chars()
                .next()
                .filter(|c| is_ident_continue(*c))
            {
                pos += next.len_utf8();
            }
            let word = &source[start..pos];
            tokens.push(KEYWORDS.iter().find(|(text, _)| *text == word).map_or_else(
                || TokenKind::Ident(word.to_string()),
                |(_, kind)| kind.clone(),
            ));
            spans.push((start, pos));
            continue;
        }

        // The longest punctuator written here.
        let rest = &source[pos..];
        let Some((text, kind)) = PUNCTUATORS.iter().find(|(text, _)| rest.starts_with(text)) else {
            return Err(invalid_token());
        };
        let start = pos;
        pos += text.len();
        tokens.push(kind.clone());
        spans.push((start, pos));
    }

    if tokens.len() > line_breaks.len() {
        line_breaks.push(line_break);
    }
    tokens.push(TokenKind::Eof);
    line_breaks.push(true);
    spans.push((len, len));
    Ok(Tokens {
        kinds: tokens,
        line_breaks,
        spans,
    })
}

/// Reads a regular expression literal starting at `/` (`start`), honoring `\`
/// escapes and `[...]` character classes.
fn read_regexp(source: &str, start: usize) -> Result<(String, String, usize), SandboxError> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut pos = start + 1;
    let mut in_class = false;
    while pos < len {
        let b = bytes[pos];
        if b == b'\n' || b == b'\r' {
            return Err(invalid_token());
        }
        if b == b'\\' {
            pos += 1;
            if pos >= len || bytes[pos] == b'\n' || bytes[pos] == b'\r' {
                return Err(invalid_token());
            }
            let ch = source[pos..].chars().next().unwrap_or_default();
            pos += ch.len_utf8();
            continue;
        }
        if b == b'[' {
            in_class = true;
            pos += 1;
            continue;
        }
        if b == b']' && in_class {
            in_class = false;
            pos += 1;
            continue;
        }
        if b == b'/' && !in_class {
            let pattern = source[start + 1..pos].to_string();
            pos += 1;
            let flags_start = pos;
            while pos < len {
                let ch = source[pos..].chars().next().unwrap_or_default();
                if is_ident_continue(ch) {
                    pos += ch.len_utf8();
                } else {
                    break;
                }
            }
            let flags = source[flags_start..pos].to_string();
            return Ok((pattern, flags, pos));
        }
        let ch = source[pos..].chars().next().unwrap_or_default();
        pos += ch.len_utf8();
    }
    Err(invalid_token())
}

/// Whether `c` starts a name: a letter, `_` or `$`.
fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

/// Whether `c` goes on with a name: a letter, a digit, `_`, `$`, or a
/// joiner.
fn is_ident_continue(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '\u{200c}' | '\u{200d}')
}

/// The escape after a backslash at `pos`, as JavaScript reads it: the
/// character it writes (none for a line continuation) and where the source
/// goes on. An escape that names no special character is the character
/// itself (`\'`, `\a`).
fn read_escape(source: &str, pos: usize) -> Result<(Option<char>, usize), SandboxError> {
    let Some(esc) = source.get(pos..).and_then(|rest| rest.chars().next()) else {
        return Err(invalid_token());
    };
    let next_pos = pos + esc.len_utf8();
    let ch = match esc {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'b' => '\u{8}',
        'f' => '\u{c}',
        'v' => '\u{b}',
        '0' => '\0',
        'x' => {
            let code = hex_digits(source, next_pos, 2).ok_or_else(|| {
                SandboxError::SyntaxError("Invalid hexadecimal escape sequence".to_string())
            })?;
            return Ok((char::from_u32(code), next_pos + 2));
        }
        'u' => return read_unicode_escape(source, next_pos),
        // A backslash before a line break joins the lines.
        '\r' if source.as_bytes().get(next_pos) == Some(&b'\n') => {
            return Ok((None, next_pos + 1));
        }
        '\r' | '\n' | '\u{2028}' | '\u{2029}' => return Ok((None, next_pos)),
        other => other,
    };
    Ok((Some(ch), next_pos))
}

/// The number `count` hex digits at `pos` write, if they are there.
fn hex_digits(source: &str, pos: usize, count: usize) -> Option<u32> {
    let digits = source.get(pos..pos + count)?;
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// What `\u` writes, its `u` behind `pos`: four hex digits or a code point in
/// braces. A surrogate pair written as two escapes is one character; a lone
/// surrogate, which a Rust string cannot hold, is U+FFFD.
fn read_unicode_escape(source: &str, pos: usize) -> Result<(Option<char>, usize), SandboxError> {
    let invalid = || SandboxError::SyntaxError("Invalid Unicode escape sequence".to_string());
    if source.as_bytes().get(pos) == Some(&b'{') {
        let digits = source
            .get(pos + 1..)
            .and_then(|rest| rest.split_once('}'))
            .map(|(digits, _)| digits)
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(invalid)?;
        let code = u32::from_str_radix(digits, 16)
            .ok()
            .filter(|code| *code <= 0x10_ffff)
            .ok_or_else(|| SandboxError::SyntaxError("Undefined Unicode code-point".to_string()))?;
        return Ok((
            Some(char::from_u32(code).unwrap_or('\u{fffd}')),
            pos + digits.len() + 2,
        ));
    }
    let unit = hex_digits(source, pos, 4).ok_or_else(invalid)?;
    let after = pos + 4;
    let low = (0xd800..0xdc00)
        .contains(&unit)
        .then(|| source.get(after..after + 2))
        .flatten()
        .filter(|escape| *escape == "\\u")
        .and_then(|_| hex_digits(source, after + 2, 4))
        .filter(|low| (0xdc00..0xe000).contains(low));
    Ok(match low {
        Some(low) => (
            char::from_u32(0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00)),
            after + 6,
        ),
        None => (Some(char::from_u32(unit).unwrap_or('\u{fffd}')), after),
    })
}

fn read_string(source: &str, start: usize, quote: u8) -> Result<(String, usize), SandboxError> {
    let mut pos = start + 1;
    let mut out = String::new();
    while let Some(ch) = source[pos..].chars().next() {
        match ch {
            _ if ch == char::from(quote) => return Ok((out, pos + 1)),
            '\\' => {
                let (escaped, next) = read_escape(source, pos + 1)?;
                out.extend(escaped);
                pos = next;
            }
            // A line ends a string only where it is escaped.
            '\n' | '\r' => return Err(invalid_token()),
            _ => {
                out.push(ch);
                pos += ch.len_utf8();
            }
        }
    }
    Err(invalid_token())
}

fn read_template(source: &str, start: usize) -> Result<(RawTemplateParts, usize), SandboxError> {
    let mut pos = start + 1;
    let bytes = source.as_bytes();
    let mut parts = Vec::new();
    let mut current_text = String::new();
    let mut current_raw = String::new();

    while pos < bytes.len() {
        let b = bytes[pos];
        if b == b'`' {
            parts.push((current_text, current_raw, None));
            return Ok((parts, pos + 1));
        }
        if b == b'\\' {
            let esc_start = pos;
            let (ch, next) = read_escape(source, pos + 1)?;
            current_text.extend(ch);
            // Raw text preserves backslash and normalizes CRLF/CR to LF.
            let raw_slice = &source[esc_start..next];
            current_raw.push_str(&raw_slice.replace("\r\n", "\n").replace('\r', "\n"));
            pos = next;
        } else if b == b'\r' {
            current_text.push('\n');
            current_raw.push('\n');
            if pos + 1 < bytes.len() && bytes[pos + 1] == b'\n' {
                pos += 2;
            } else {
                pos += 1;
            }
        } else if b == b'$' && pos + 1 < bytes.len() && bytes[pos + 1] == b'{' {
            pos += 2;
            let expr_start = pos;
            let mut depth = 1usize;
            let mut prev_sig: u8 = b'{';
            while pos < bytes.len() && depth > 0 {
                match bytes[pos] {
                    b' ' | b'\t' | b'\n' | b'\r' => {
                        pos += 1;
                    }
                    b'{' => {
                        depth += 1;
                        prev_sig = b'{';
                        pos += 1;
                    }
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                        prev_sig = b'}';
                        pos += 1;
                    }
                    b'\'' | b'"' => {
                        let (_, next) = read_string(source, pos, bytes[pos])?;
                        prev_sig = b'"';
                        pos = next;
                    }
                    b'`' => {
                        let (_, next) = read_template(source, pos)?;
                        prev_sig = b'`';
                        pos = next;
                    }
                    b'/' if pos + 1 < bytes.len() && bytes[pos + 1] == b'/' => {
                        pos += 2;
                        while pos < bytes.len() && bytes[pos] != b'\n' && bytes[pos] != b'\r' {
                            pos += 1;
                        }
                    }
                    b'/' if pos + 1 < bytes.len() && bytes[pos + 1] == b'*' => {
                        if let Some(len) = source[pos + 2..].find("*/") {
                            pos += len + 4;
                        } else {
                            return Err(invalid_token());
                        }
                    }
                    b'/' if matches!(
                        prev_sig,
                        b'{' | b'('
                            | b'['
                            | b','
                            | b';'
                            | b':'
                            | b'?'
                            | b'!'
                            | b'='
                            | b'&'
                            | b'|'
                            | b'^'
                            | b'~'
                            | b'+'
                            | b'-'
                            | b'*'
                            | b'%'
                            | b'<'
                            | b'>'
                    ) =>
                    {
                        if let Ok((_, _, next)) = read_regexp(source, pos) {
                            prev_sig = b'/';
                            pos = next;
                        } else {
                            prev_sig = b'/';
                            pos += 1;
                        }
                    }
                    other => {
                        prev_sig = other;
                        pos += 1;
                    }
                }
            }
            if depth != 0 {
                return Err(unexpected_end());
            }
            let expr_src = source[expr_start..pos].to_string();
            pos += 1; // skip '}'
            parts.push((
                std::mem::take(&mut current_text),
                std::mem::take(&mut current_raw),
                Some(expr_src),
            ));
        } else {
            let ch = source[pos..].chars().next().unwrap_or_default();
            current_text.push(ch);
            current_raw.push(ch);
            pos += ch.len_utf8();
        }
    }
    Err(unexpected_end())
}

fn read_number(source: &str, start: usize) -> Result<(TokenKind, usize), SandboxError> {
    let bytes = source.as_bytes();
    let radix = match bytes.get(start + 1) {
        _ if bytes[start] != b'0' => 10,
        Some(b'x' | b'X') => 16,
        Some(b'o' | b'O') => 8,
        Some(b'b' | b'B') => 2,
        _ => 10,
    };
    if radix != 10 {
        let (value, exact, digits, end) = read_digits(source, start + 2, radix);
        if digits == 0 {
            return Err(invalid_token());
        }
        if bytes.get(end) == Some(&b'n') {
            let bi = exact
                .and_then(|v| i128::try_from(v).ok())
                .ok_or_else(invalid_token)?;
            return Ok((TokenKind::BigInt(bi), end + 1));
        }
        return Ok((TokenKind::Number(value), end));
    }
    // A legacy octal literal, as sloppy-mode code reads it: 017 is 15, but
    // 018 is eighteen.
    let (_, exact, digits, end) = read_digits(source, start, 10);
    if bytes.get(end) == Some(&b'n') {
        if digits == 0 || (bytes[start] == b'0' && digits > 1) {
            return Err(invalid_token());
        }
        let bi = exact
            .and_then(|v| i128::try_from(v).ok())
            .ok_or_else(invalid_token)?;
        return Ok((TokenKind::BigInt(bi), end + 1));
    }
    if bytes[start] == b'0'
        && digits > 1
        && source[start..end]
            .bytes()
            .all(|b| (b'0'..=b'7').contains(&b))
    {
        let (value, _, _, _) = read_digits(source, start, 8);
        return Ok((TokenKind::Number(value), end));
    }

    let mut pos = end;
    if pos < bytes.len() && bytes[pos] == b'.' {
        pos += 1;
        while pos < bytes.len() && (bytes[pos].is_ascii_digit() || bytes[pos] == b'_') {
            pos += 1;
        }
    }
    if pos < bytes.len() && (bytes[pos] == b'e' || bytes[pos] == b'E') {
        pos += 1;
        if pos < bytes.len() && (bytes[pos] == b'+' || bytes[pos] == b'-') {
            pos += 1;
        }
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
    }

    let cleaned: String = source[start..pos].chars().filter(|c| *c != '_').collect();
    let num = cleaned.parse::<f64>().map_err(|_| invalid_token())?;
    Ok((TokenKind::Number(num), pos))
}

/// The digits of `radix` from `start`, separators skipped: their value,
/// optional exact `u128` value, how many there are, and where they end.
fn read_digits(source: &str, start: usize, radix: u32) -> (f64, Option<u128>, usize, usize) {
    let mut exact: Option<u128> = Some(0);
    let mut approximate = 0.0f64;
    let mut digits = 0;
    let mut end = start;
    for byte in source.as_bytes()[start..].iter() {
        if *byte != b'_' {
            let Some(digit) = char::from(*byte).to_digit(radix) else {
                break;
            };
            exact = exact
                .and_then(|value| value.checked_mul(u128::from(radix)))
                .and_then(|value| value.checked_add(u128::from(digit)));
            approximate = approximate * f64::from(radix) + f64::from(digit);
            digits += 1;
        }
        end += 1;
    }
    (
        exact.map_or(approximate, |value| value as f64),
        exact,
        digits,
        end,
    )
}

//! Lexer/tokenizer for the bounded ECMAScript interpreter.

use crate::error::SandboxError;

/// Maximum token count permitted in a single script to guard against DoS inputs.
pub const MAX_SCRIPT_TOKENS: usize = 200_000;

/// Parsed raw template literal segments `(literal_text, Option<expr_source>)`.
pub type RawTemplateParts = Vec<(String, Option<String>)>;

/// Token variant produced by `tokenize`.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Literals & identifiers
    Ident(String),
    Number(f64),
    String(String),
    /// Raw template literal pieces: `(literal_text, Option<expr_source>)` pairs.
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
    For,
    Of,
    In,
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
    TypeOf,
    Void,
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
    Lt,
    Le,
    Shl,
    Gt,
    Ge,
    Shr,
    Amp,
    AmpAmp,
    AmpAmpEq,
    Pipe,
    PipePipe,
    PipePipeEq,
    Caret,
    QuestionQuestion,
    QuestionQuestionEq,
    Eof,
}

/// Tokenizes ECMAScript source text into a bounded vector of tokens.
pub fn tokenize(source: &str) -> Result<Vec<TokenKind>, SandboxError> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut tokens = Vec::new();

    while pos < len {
        if tokens.len() >= MAX_SCRIPT_TOKENS {
            return Err(SandboxError::SyntaxError(
                "Script exceeds maximum allowed token count".to_string(),
            ));
        }

        let b = bytes[pos];
        if b.is_ascii_whitespace() {
            pos += 1;
            continue;
        }

        // Line comment `// ...`
        if b == b'/' && pos + 1 < len && bytes[pos + 1] == b'/' {
            pos += 2;
            while pos < len && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }

        // Block comment `/* ... */`
        if b == b'/' && pos + 1 < len && bytes[pos + 1] == b'*' {
            pos += 2;
            let mut closed = false;
            while pos + 1 < len {
                if bytes[pos] == b'*' && bytes[pos + 1] == b'/' {
                    pos += 2;
                    closed = true;
                    break;
                }
                pos += 1;
            }
            if !closed {
                return Err(SandboxError::SyntaxError(
                    "Unterminated block comment".to_string(),
                ));
            }
            continue;
        }

        // String literal `'...'` or `"..."`
        if b == b'\'' || b == b'"' {
            let (s, next_pos) = read_string(source, pos, b)?;
            tokens.push(TokenKind::String(s));
            pos = next_pos;
            continue;
        }

        // Template literal `` `...` ``
        if b == b'`' {
            let (parts, next_pos) = read_template(source, pos)?;
            tokens.push(TokenKind::Template(parts));
            pos = next_pos;
            continue;
        }

        // Number literal
        if b.is_ascii_digit() || (b == b'.' && pos + 1 < len && bytes[pos + 1].is_ascii_digit()) {
            let (num, next_pos) = read_number(source, pos)?;
            tokens.push(TokenKind::Number(num));
            pos = next_pos;
            continue;
        }

        // Identifier or keyword
        if is_ident_start(b) {
            let start = pos;
            pos += 1;
            while pos < len && is_ident_continue(bytes[pos]) {
                pos += 1;
            }
            let word = &source[start..pos];
            tokens.push(match word {
                "const" => TokenKind::Const,
                "let" => TokenKind::Let,
                "var" => TokenKind::Var,
                "function" => TokenKind::Function,
                "async" => TokenKind::Async,
                "await" => TokenKind::Await,
                "return" => TokenKind::Return,
                "if" => TokenKind::If,
                "else" => TokenKind::Else,
                "while" => TokenKind::While,
                "for" => TokenKind::For,
                "of" => TokenKind::Of,
                "in" => TokenKind::In,
                "switch" => TokenKind::Switch,
                "case" => TokenKind::Case,
                "default" => TokenKind::Default,
                "break" => TokenKind::Break,
                "continue" => TokenKind::Continue,
                "try" => TokenKind::Try,
                "catch" => TokenKind::Catch,
                "finally" => TokenKind::Finally,
                "throw" => TokenKind::Throw,
                "new" => TokenKind::New,
                "typeof" => TokenKind::TypeOf,
                "void" => TokenKind::Void,
                "true" => TokenKind::True,
                "false" => TokenKind::False,
                "null" => TokenKind::Null,
                "undefined" => TokenKind::Undefined,
                other => TokenKind::Ident(other.to_string()),
            });
            continue;
        }

        // Multi-char and single-char punctuation/operators
        let rest = &source[pos..];
        let (tok, width) = if rest.starts_with("===") {
            (TokenKind::EqEqEq, 3)
        } else if rest.starts_with("!==") {
            (TokenKind::BangEqEq, 3)
        } else if rest.starts_with("...") {
            (TokenKind::Spread, 3)
        } else if rest.starts_with("??=") {
            (TokenKind::QuestionQuestionEq, 3)
        } else if rest.starts_with("||=") {
            (TokenKind::PipePipeEq, 3)
        } else if rest.starts_with("&&=") {
            (TokenKind::AmpAmpEq, 3)
        } else if rest.starts_with("=>") {
            (TokenKind::Arrow, 2)
        } else if rest.starts_with("==") {
            (TokenKind::EqEq, 2)
        } else if rest.starts_with("!=") {
            (TokenKind::BangEq, 2)
        } else if rest.starts_with("<=") {
            (TokenKind::Le, 2)
        } else if rest.starts_with(">=") {
            (TokenKind::Ge, 2)
        } else if rest.starts_with("<<") {
            (TokenKind::Shl, 2)
        } else if rest.starts_with(">>") {
            (TokenKind::Shr, 2)
        } else if rest.starts_with("&&") {
            (TokenKind::AmpAmp, 2)
        } else if rest.starts_with("||") {
            (TokenKind::PipePipe, 2)
        } else if rest.starts_with("??") {
            (TokenKind::QuestionQuestion, 2)
        } else if rest.starts_with("?.") {
            (TokenKind::QuestionDot, 2)
        } else if rest.starts_with("++") {
            (TokenKind::PlusPlus, 2)
        } else if rest.starts_with("--") {
            (TokenKind::MinusMinus, 2)
        } else if rest.starts_with("**") {
            (TokenKind::StarStar, 2)
        } else if rest.starts_with("+=") {
            (TokenKind::PlusEq, 2)
        } else if rest.starts_with("-=") {
            (TokenKind::MinusEq, 2)
        } else if rest.starts_with("*=") {
            (TokenKind::StarEq, 2)
        } else if rest.starts_with("/=") {
            (TokenKind::SlashEq, 2)
        } else if rest.starts_with("%=") {
            (TokenKind::PercentEq, 2)
        } else {
            let single = match b {
                b'(' => TokenKind::LParen,
                b')' => TokenKind::RParen,
                b'{' => TokenKind::LBrace,
                b'}' => TokenKind::RBrace,
                b'[' => TokenKind::LBracket,
                b']' => TokenKind::RBracket,
                b',' => TokenKind::Comma,
                b';' => TokenKind::Semi,
                b':' => TokenKind::Colon,
                b'?' => TokenKind::Question,
                b'.' => TokenKind::Dot,
                b'+' => TokenKind::Plus,
                b'-' => TokenKind::Minus,
                b'*' => TokenKind::Star,
                b'/' => TokenKind::Slash,
                b'%' => TokenKind::Percent,
                b'=' => TokenKind::Eq,
                b'!' => TokenKind::Bang,
                b'<' => TokenKind::Lt,
                b'>' => TokenKind::Gt,
                b'&' => TokenKind::Amp,
                b'|' => TokenKind::Pipe,
                b'^' => TokenKind::Caret,
                _ => {
                    return Err(SandboxError::SyntaxError(format!(
                        "Unexpected character '{}' at byte {}",
                        char::from(b),
                        pos
                    )));
                }
            };
            (single, 1)
        };
        tokens.push(tok);
        pos += width;
    }

    tokens.push(TokenKind::Eof);
    Ok(tokens)
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// The escape after a backslash at `pos`, as JavaScript reads it: the
/// character it writes (none for a line continuation) and where the source
/// goes on. An escape that names no special character is the character
/// itself (`\'`, `\a`).
fn read_escape(source: &str, pos: usize) -> Result<(Option<char>, usize), SandboxError> {
    let Some(esc) = source.get(pos..).and_then(|rest| rest.chars().next()) else {
        return Err(SandboxError::SyntaxError(
            "Unterminated string escape".to_string(),
        ));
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
    let bytes = source.as_bytes();
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == quote {
            return Ok((out, pos + 1));
        }
        if b == b'\\' {
            let (ch, next) = read_escape(source, pos + 1)?;
            out.extend(ch);
            pos = next;
        } else {
            let ch = source[pos..]
                .chars()
                .next()
                .ok_or_else(|| SandboxError::SyntaxError("Unterminated string".to_string()))?;
            out.push(ch);
            pos += ch.len_utf8();
        }
    }
    Err(SandboxError::SyntaxError(
        "Unterminated string literal".to_string(),
    ))
}

fn read_template(source: &str, start: usize) -> Result<(RawTemplateParts, usize), SandboxError> {
    let mut pos = start + 1;
    let bytes = source.as_bytes();
    let mut parts = Vec::new();
    let mut current_text = String::new();

    while pos < bytes.len() {
        let b = bytes[pos];
        if b == b'`' {
            parts.push((current_text, None));
            return Ok((parts, pos + 1));
        }
        if b == b'\\' {
            let (ch, next) = read_escape(source, pos + 1)?;
            current_text.extend(ch);
            pos = next;
        } else if b == b'$' && pos + 1 < bytes.len() && bytes[pos + 1] == b'{' {
            pos += 2;
            let expr_start = pos;
            let mut depth = 1usize;
            while pos < bytes.len() && depth > 0 {
                match bytes[pos] {
                    b'{' => {
                        depth += 1;
                        pos += 1;
                    }
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                        pos += 1;
                    }
                    b'\'' | b'"' => {
                        let (_, next) = read_string(source, pos, bytes[pos])?;
                        pos = next;
                    }
                    _ => {
                        pos += 1;
                    }
                }
            }
            if depth != 0 {
                return Err(SandboxError::SyntaxError(
                    "Unterminated template expression".to_string(),
                ));
            }
            let expr_src = source[expr_start..pos].to_string();
            pos += 1; // skip '}'
            parts.push((std::mem::take(&mut current_text), Some(expr_src)));
        } else {
            let ch = source[pos..]
                .chars()
                .next()
                .ok_or_else(|| SandboxError::SyntaxError("Unterminated template".to_string()))?;
            current_text.push(ch);
            pos += ch.len_utf8();
        }
    }
    Err(SandboxError::SyntaxError(
        "Unterminated template literal".to_string(),
    ))
}

fn read_number(source: &str, start: usize) -> Result<(f64, usize), SandboxError> {
    let bytes = source.as_bytes();
    let mut pos = start;
    if pos + 2 <= bytes.len()
        && bytes[pos] == b'0'
        && (bytes[pos + 1] == b'x' || bytes[pos + 1] == b'X')
    {
        pos += 2;
        let hex_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_hexdigit() {
            pos += 1;
        }
        let raw = &source[hex_start..pos];
        let val = u64::from_str_radix(raw, 16)
            .map_err(|_| SandboxError::SyntaxError(format!("Invalid hex number: 0x{raw}")))?;
        return Ok((val as f64, pos));
    }

    while pos < bytes.len() && (bytes[pos].is_ascii_digit() || bytes[pos] == b'_') {
        pos += 1;
    }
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
    let num = cleaned
        .parse::<f64>()
        .map_err(|_| SandboxError::SyntaxError(format!("Invalid numeric literal: {cleaned}")))?;
    Ok((num, pos))
}

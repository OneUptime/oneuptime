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

fn read_escape(source: &str, pos: usize) -> Result<(char, usize), SandboxError> {
    let rest = &source[pos..];
    let mut chars = rest.chars();
    let Some(esc) = chars.next() else {
        return Err(SandboxError::SyntaxError(
            "Unterminated string escape".to_string(),
        ));
    };
    let next_pos = pos + esc.len_utf8();
    match esc {
        'n' => Ok(('\n', next_pos)),
        'r' => Ok(('\r', next_pos)),
        't' => Ok(('\t', next_pos)),
        '\\' => Ok(('\\', next_pos)),
        '\'' => Ok(('\'', next_pos)),
        '"' => Ok(('"', next_pos)),
        '`' => Ok(('`', next_pos)),
        '$' => Ok(('$', next_pos)),
        '0' => Ok(('\0', next_pos)),
        'u' => {
            let hex_str = source.get(next_pos..next_pos + 4).ok_or_else(|| {
                SandboxError::SyntaxError("Incomplete unicode escape".to_string())
            })?;
            let code = u32::from_str_radix(hex_str, 16)
                .map_err(|_| SandboxError::SyntaxError("Invalid unicode escape".to_string()))?;
            let ch = char::from_u32(code)
                .ok_or_else(|| SandboxError::SyntaxError("Invalid unicode scalar".to_string()))?;
            Ok((ch, next_pos + 4))
        }
        other => Ok((other, next_pos)),
    }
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
            out.push(ch);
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
            current_text.push(ch);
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

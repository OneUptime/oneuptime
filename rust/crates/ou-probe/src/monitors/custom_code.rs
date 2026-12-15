//! Safe, zero-unsafe, bounded sandboxed script engine for `CustomCodeMonitor`.
//!
//! Enforces strict resource ceilings so untrusted tenant scripts can never hang,
//! exhaust memory, or pivot into private/metadata networks:
//! - Hard wall-clock deadline (`timeout`)
//! - Strict instruction/fuel ceiling (`max_steps`)
//! - Strict memory/allocation budget (`max_memory_bytes`, recursion depth cap)
//! - SSRF-checked `axios.get/post/put/delete` & `fetch` backed by `ou_http_kit::SsrfPolicy`
//! - `console.log`/`info`/`warn`/`error` capture, `oneuptime.captureMetric(name, value, attrs?)`,
//!   `oneuptime.getTotpCode(name)` + automatic TOTP pre-fill and output redaction!

use crate::monitors::totp::{TotpCodeIssuer, TotpSecretSpec};
use crate::monitors::website_api::{
    execute_http_monitor, ApiRequestBody, HttpMonitorRequestConfig,
};
use crate::trusted_ca::TrustedCas;
use crate::wire::{CapturedMetric, CustomCodeMonitorResponse};
use http::Method;
use ou_http_kit::SsrfPolicy;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use thiserror::Error;

/// Default maximum interpreter execution steps before aborting (`50_000`).
pub const DEFAULT_SANDBOX_MAX_STEPS: u64 = 50_000;
/// Default maximum allocated value bytes inside sandbox (`4 MiB`).
pub const DEFAULT_SANDBOX_MAX_MEMORY_BYTES: usize = 4 * 1024 * 1024;
/// Default maximum expression/statement recursion depth (`32`).
pub const DEFAULT_SANDBOX_MAX_DEPTH: usize = 32;
/// Maximum captured `console.log` lines per script run.
pub const DEFAULT_MAX_LOG_MESSAGES: usize = 500;
/// Maximum captured metrics per script run.
pub const DEFAULT_MAX_CAPTURED_METRICS: usize = 200;

/// Options controlling sandboxed `CustomCodeMonitor` execution.
#[derive(Debug, Clone)]
pub struct CustomCodeOptions {
    /// User script source code.
    pub script: String,
    /// Hard wall-clock execution timeout.
    pub timeout: Duration,
    /// Maximum interpreter steps (fuel ceiling).
    pub max_steps: u64,
    /// Maximum approximate memory bytes allocated in script variables/buffers.
    pub max_memory_bytes: usize,
    /// SSRF policy applied to outbound HTTP calls from `axios` / `fetch`.
    pub ssrf_policy: SsrfPolicy,
    /// The certificate authorities of your own those calls trust beside the public ones.
    pub trusted_cas: TrustedCas,
    /// Optional TOTP secrets available via `{{monitorSecrets.NAME}}` and `oneuptime.getTotpCode`.
    pub totp_secrets: BTreeMap<String, TotpSecretSpec>,
    /// Optional refusal hint appended when a private network address is blocked.
    pub private_network_hint: Option<String>,
}

impl Default for CustomCodeOptions {
    fn default() -> Self {
        Self {
            script: String::new(),
            timeout: Duration::from_secs(30),
            max_steps: DEFAULT_SANDBOX_MAX_STEPS,
            max_memory_bytes: DEFAULT_SANDBOX_MAX_MEMORY_BYTES,
            ssrf_policy: SsrfPolicy::default(),
            trusted_cas: TrustedCas::default(),
            totp_secrets: BTreeMap::new(),
            private_network_hint: None,
        }
    }
}

#[derive(Debug, Error)]
enum SandboxError {
    #[error("syntax error: {0}")]
    Syntax(String),
    #[error("runtime error: {0}")]
    Runtime(String),
    #[error("script exceeded maximum execution step limit ({0})")]
    FuelExhausted(u64),
    #[error("script exceeded memory cap ({0} bytes)")]
    MemoryExhausted(usize),
    #[error("script timed out")]
    Timeout,
    #[error("script threw: {0}")]
    Thrown(String),
    #[error("return")]
    Return(Value),
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Number(f64),
    Str(String),
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Dot,
    Comma,
    Colon,
    Semicolon,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    Eq,
    EqEq,
    EqEqEq,
    BangEq,
    BangEqEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    AndAnd,
    OrOr,
    Eof,
}

fn tokenize(src: &str) -> Result<Vec<Token>, SandboxError> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let mut out = Vec::new();

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // Line comments
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Block comments
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        // String literals ('...', "...", `...`)
        if c == '"' || c == '\'' || c == '`' {
            let quote = c;
            i += 1;
            let mut s = String::new();
            while i < chars.len() && chars[i] != quote {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 1;
                    match chars[i] {
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        '\\' => s.push('\\'),
                        q => s.push(q),
                    }
                } else {
                    s.push(chars[i]);
                }
                i += 1;
            }
            if i >= chars.len() {
                return Err(SandboxError::Syntax("unterminated string literal".into()));
            }
            i += 1;
            out.push(Token::Str(s));
            continue;
        }
        // Numbers
        if c.is_ascii_digit() {
            let start = i;
            let mut saw_dot = false;
            while i < chars.len() && (chars[i].is_ascii_digit() || (!saw_dot && chars[i] == '.')) {
                if chars[i] == '.' {
                    saw_dot = true;
                }
                i += 1;
            }
            let num_str: String = chars[start..i].iter().collect();
            // A `digits[.digits]` lexeme always parses (overflow saturates to infinity).
            let val = num_str.parse::<f64>().unwrap_or_default();
            out.push(Token::Number(val));
            continue;
        }
        // Identifiers & keywords
        if c.is_ascii_alphabetic() || c == '_' || c == '$' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            out.push(Token::Ident(ident));
            continue;
        }
        // Multi-char operators
        let next = chars.get(i + 1).copied();
        let next2 = chars.get(i + 2).copied();
        match (c, next, next2) {
            ('=', Some('='), Some('=')) => {
                out.push(Token::EqEqEq);
                i += 3;
            }
            ('!', Some('='), Some('=')) => {
                out.push(Token::BangEqEq);
                i += 3;
            }
            ('=', Some('='), _) => {
                out.push(Token::EqEq);
                i += 2;
            }
            ('!', Some('='), _) => {
                out.push(Token::BangEq);
                i += 2;
            }
            ('<', Some('='), _) => {
                out.push(Token::LtEq);
                i += 2;
            }
            ('>', Some('='), _) => {
                out.push(Token::GtEq);
                i += 2;
            }
            ('&', Some('&'), _) => {
                out.push(Token::AndAnd);
                i += 2;
            }
            ('|', Some('|'), _) => {
                out.push(Token::OrOr);
                i += 2;
            }
            ('(', _, _) => {
                out.push(Token::LParen);
                i += 1;
            }
            (')', _, _) => {
                out.push(Token::RParen);
                i += 1;
            }
            ('{', _, _) => {
                out.push(Token::LBrace);
                i += 1;
            }
            ('}', _, _) => {
                out.push(Token::RBrace);
                i += 1;
            }
            ('[', _, _) => {
                out.push(Token::LBracket);
                i += 1;
            }
            (']', _, _) => {
                out.push(Token::RBracket);
                i += 1;
            }
            ('.', _, _) => {
                out.push(Token::Dot);
                i += 1;
            }
            (',', _, _) => {
                out.push(Token::Comma);
                i += 1;
            }
            (':', _, _) => {
                out.push(Token::Colon);
                i += 1;
            }
            (';', _, _) => {
                out.push(Token::Semicolon);
                i += 1;
            }
            ('+', _, _) => {
                out.push(Token::Plus);
                i += 1;
            }
            ('-', _, _) => {
                out.push(Token::Minus);
                i += 1;
            }
            ('*', _, _) => {
                out.push(Token::Star);
                i += 1;
            }
            ('/', _, _) => {
                out.push(Token::Slash);
                i += 1;
            }
            ('%', _, _) => {
                out.push(Token::Percent);
                i += 1;
            }
            ('!', _, _) => {
                out.push(Token::Bang);
                i += 1;
            }
            ('=', _, _) => {
                out.push(Token::Eq);
                i += 1;
            }
            ('<', _, _) => {
                out.push(Token::Lt);
                i += 1;
            }
            ('>', _, _) => {
                out.push(Token::Gt);
                i += 1;
            }
            _ => {
                return Err(SandboxError::Syntax(format!("unexpected character '{c}'")));
            }
        }
    }
    out.push(Token::Eof);
    Ok(out)
}

// ---------------------------------------------------------------------------
// AST & Recursive-Descent Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Stmt {
    VarDecl {
        name: String,
        init: Expr,
    },
    Assign {
        name: String,
        value: Expr,
    },
    Return(Option<Expr>),
    Throw(Expr),
    If {
        cond: Expr,
        then_body: Vec<Stmt>,
        else_body: Vec<Stmt>,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    TryCatch {
        try_body: Vec<Stmt>,
        err_var: Option<String>,
        catch_body: Vec<Stmt>,
    },
    Expr(Expr),
}

#[derive(Debug, Clone)]
enum Expr {
    Lit(Value),
    Ident(String),
    Array(Vec<Expr>),
    Object(Vec<(String, Expr)>),
    Unary {
        op: UnaryOp,
        inner: Box<Expr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Logical {
        op: LogicalOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Member {
        obj: Box<Expr>,
        prop: String,
    },
    Index {
        obj: Box<Expr>,
        idx: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
}

#[derive(Debug, Clone, Copy)]
enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
}

/// Short-circuiting `&&` / `||`, kept apart from `BinOp` because the right-hand
/// side is only evaluated when needed.
#[derive(Debug, Clone, Copy)]
enum LogicalOp {
    And,
    Or,
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&Token::Eof)
    }

    fn bump(&mut self) -> Token {
        let tok = self.peek().clone();
        self.pos = (self.pos + 1).min(self.tokens.len());
        tok
    }

    fn expect(&mut self, expected: &Token) -> Result<(), SandboxError> {
        if self.peek() == expected {
            self.bump();
            Ok(())
        } else {
            Err(SandboxError::Syntax(format!(
                "expected {expected:?}, found {:?}",
                self.peek()
            )))
        }
    }

    fn eat_semi(&mut self) {
        while self.peek() == &Token::Semicolon {
            self.bump();
        }
    }

    fn parse_program(&mut self) -> Result<Vec<Stmt>, SandboxError> {
        let mut stmts = Vec::new();
        while self.peek() != &Token::Eof {
            self.eat_semi();
            if self.peek() == &Token::Eof {
                break;
            }
            stmts.push(self.parse_stmt()?);
            self.eat_semi();
        }
        Ok(stmts)
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, SandboxError> {
        self.expect(&Token::LBrace)?;
        let mut stmts = Vec::new();
        while self.peek() != &Token::RBrace && self.peek() != &Token::Eof {
            self.eat_semi();
            if self.peek() == &Token::RBrace {
                break;
            }
            stmts.push(self.parse_stmt()?);
            self.eat_semi();
        }
        self.expect(&Token::RBrace)?;
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, SandboxError> {
        self.depth += 1;
        if self.depth > DEFAULT_SANDBOX_MAX_DEPTH {
            return Err(SandboxError::Syntax(
                "maximum nesting depth exceeded".into(),
            ));
        }
        let res = self.parse_stmt_inner();
        self.depth -= 1;
        res
    }

    fn parse_stmt_inner(&mut self) -> Result<Stmt, SandboxError> {
        if let Token::Ident(kw) = self.peek().clone() {
            match kw.as_str() {
                "const" | "let" | "var" => {
                    self.bump();
                    let name = match self.bump() {
                        Token::Ident(n) => n,
                        other => {
                            return Err(SandboxError::Syntax(format!(
                                "expected identifier after {kw}, got {other:?}"
                            )));
                        }
                    };
                    self.expect(&Token::Eq)?;
                    let init = self.parse_expr()?;
                    return Ok(Stmt::VarDecl { name, init });
                }
                "return" => {
                    self.bump();
                    if matches!(self.peek(), Token::Semicolon | Token::RBrace | Token::Eof) {
                        return Ok(Stmt::Return(None));
                    }
                    let expr = self.parse_expr()?;
                    return Ok(Stmt::Return(Some(expr)));
                }
                "throw" => {
                    self.bump();
                    // Allow `throw new Error("...")` by skipping `new`
                    if matches!(self.peek(), Token::Ident(s) if s == "new") {
                        self.bump();
                    }
                    let expr = self.parse_expr()?;
                    return Ok(Stmt::Throw(expr));
                }
                "if" => {
                    self.bump();
                    self.expect(&Token::LParen)?;
                    let cond = self.parse_expr()?;
                    self.expect(&Token::RParen)?;
                    let then_body = self.parse_block()?;
                    let else_body = if matches!(self.peek(), Token::Ident(s) if s == "else") {
                        self.bump();
                        if matches!(self.peek(), Token::Ident(s) if s == "if") {
                            vec![self.parse_stmt()?]
                        } else {
                            self.parse_block()?
                        }
                    } else {
                        Vec::new()
                    };
                    return Ok(Stmt::If {
                        cond,
                        then_body,
                        else_body,
                    });
                }
                "while" => {
                    self.bump();
                    self.expect(&Token::LParen)?;
                    let cond = self.parse_expr()?;
                    self.expect(&Token::RParen)?;
                    let body = self.parse_block()?;
                    return Ok(Stmt::While { cond, body });
                }
                "try" => {
                    self.bump();
                    let try_body = self.parse_block()?;
                    if !matches!(self.peek(), Token::Ident(s) if s == "catch") {
                        return Err(SandboxError::Syntax("expected catch block".into()));
                    }
                    self.bump();
                    let err_var = if self.peek() == &Token::LParen {
                        self.bump();
                        let name = match self.bump() {
                            Token::Ident(n) => Some(n),
                            _ => None,
                        };
                        self.expect(&Token::RParen)?;
                        name
                    } else {
                        None
                    };
                    let catch_body = self.parse_block()?;
                    return Ok(Stmt::TryCatch {
                        try_body,
                        err_var,
                        catch_body,
                    });
                }
                _ => {
                    // Assignment `x = expr`
                    if self.tokens.get(self.pos + 1) == Some(&Token::Eq) {
                        self.bump();
                        self.bump();
                        let value = self.parse_expr()?;
                        return Ok(Stmt::Assign { name: kw, value });
                    }
                }
            }
        }
        Ok(Stmt::Expr(self.parse_expr()?))
    }

    fn parse_expr(&mut self) -> Result<Expr, SandboxError> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<Expr, SandboxError> {
        let mut lhs = self.parse_and()?;
        while self.peek() == &Token::OrOr {
            self.bump();
            let rhs = self.parse_and()?;
            lhs = Expr::Logical {
                op: LogicalOp::Or,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<Expr, SandboxError> {
        let mut lhs = self.parse_eq()?;
        while self.peek() == &Token::AndAnd {
            self.bump();
            let rhs = self.parse_eq()?;
            lhs = Expr::Logical {
                op: LogicalOp::And,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_eq(&mut self) -> Result<Expr, SandboxError> {
        let mut lhs = self.parse_cmp()?;
        loop {
            let op = match self.peek() {
                Token::EqEq | Token::EqEqEq => BinOp::Eq,
                Token::BangEq | Token::BangEqEq => BinOp::Neq,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_cmp()?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_cmp(&mut self) -> Result<Expr, SandboxError> {
        let mut lhs = self.parse_add()?;
        loop {
            let op = match self.peek() {
                Token::Lt => BinOp::Lt,
                Token::LtEq => BinOp::Lte,
                Token::Gt => BinOp::Gt,
                Token::GtEq => BinOp::Gte,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_add()?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_add(&mut self) -> Result<Expr, SandboxError> {
        let mut lhs = self.parse_mul()?;
        loop {
            let op = match self.peek() {
                Token::Plus => BinOp::Add,
                Token::Minus => BinOp::Sub,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_mul()?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> Result<Expr, SandboxError> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Token::Star => BinOp::Mul,
                Token::Slash => BinOp::Div,
                Token::Percent => BinOp::Rem,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_unary()?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr, SandboxError> {
        if matches!(self.peek(), Token::Ident(s) if s == "await") {
            self.bump();
            return self.parse_unary();
        }
        match self.peek() {
            Token::Minus => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    inner: Box::new(self.parse_unary()?),
                })
            }
            Token::Bang => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Not,
                    inner: Box::new(self.parse_unary()?),
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, SandboxError> {
        let mut expr = self.parse_primary()?;
        loop {
            match self.peek() {
                Token::Dot => {
                    self.bump();
                    let prop = match self.bump() {
                        Token::Ident(p) => p,
                        other => {
                            return Err(SandboxError::Syntax(format!(
                                "expected property name after '.', got {other:?}"
                            )));
                        }
                    };
                    expr = Expr::Member {
                        obj: Box::new(expr),
                        prop,
                    };
                }
                Token::LBracket => {
                    self.bump();
                    let idx = self.parse_expr()?;
                    self.expect(&Token::RBracket)?;
                    expr = Expr::Index {
                        obj: Box::new(expr),
                        idx: Box::new(idx),
                    };
                }
                Token::LParen => {
                    self.bump();
                    let mut args = Vec::new();
                    while self.peek() != &Token::RParen && self.peek() != &Token::Eof {
                        args.push(self.parse_expr()?);
                        if self.peek() == &Token::Comma {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    self.expect(&Token::RParen)?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr, SandboxError> {
        match self.bump() {
            Token::Number(n) => Ok(Expr::Lit(js_number(n))),
            Token::Str(s) => Ok(Expr::Lit(Value::String(s))),
            Token::Ident(id) => match id.as_str() {
                "true" => Ok(Expr::Lit(Value::Bool(true))),
                "false" => Ok(Expr::Lit(Value::Bool(false))),
                "null" | "undefined" => Ok(Expr::Lit(Value::Null)),
                _ => Ok(Expr::Ident(id)),
            },
            Token::LParen => {
                let inner = self.parse_expr()?;
                self.expect(&Token::RParen)?;
                Ok(inner)
            }
            Token::LBracket => {
                let mut items = Vec::new();
                while self.peek() != &Token::RBracket && self.peek() != &Token::Eof {
                    items.push(self.parse_expr()?);
                    if self.peek() == &Token::Comma {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.expect(&Token::RBracket)?;
                Ok(Expr::Array(items))
            }
            Token::LBrace => {
                let mut pairs = Vec::new();
                while self.peek() != &Token::RBrace && self.peek() != &Token::Eof {
                    let key = match self.bump() {
                        Token::Ident(k) | Token::Str(k) => k,
                        other => {
                            return Err(SandboxError::Syntax(format!(
                                "expected object key, got {other:?}"
                            )));
                        }
                    };
                    self.expect(&Token::Colon)?;
                    let val = self.parse_expr()?;
                    pairs.push((key, val));
                    if self.peek() == &Token::Comma {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.expect(&Token::RBrace)?;
                Ok(Expr::Object(pairs))
            }
            other => Err(SandboxError::Syntax(format!("unexpected token {other:?}"))),
        }
    }
}

// ---------------------------------------------------------------------------
// Bounded Async Evaluator
// ---------------------------------------------------------------------------

struct EvalContext {
    vars: BTreeMap<String, Value>,
    logs: Vec<String>,
    metrics: Vec<CapturedMetric>,
    steps: u64,
    max_steps: u64,
    alloc_bytes: usize,
    max_memory_bytes: usize,
    deadline: Instant,
    ssrf_policy: SsrfPolicy,
    trusted_cas: TrustedCas,
    totp: TotpCodeIssuer,
    private_network_hint: Option<String>,
}

impl EvalContext {
    fn tick(&mut self) -> Result<(), SandboxError> {
        self.steps += 1;
        if self.steps > self.max_steps {
            return Err(SandboxError::FuelExhausted(self.max_steps));
        }
        if Instant::now() >= self.deadline {
            return Err(SandboxError::Timeout);
        }
        Ok(())
    }

    fn charge_memory(&mut self, bytes: usize) -> Result<(), SandboxError> {
        self.alloc_bytes = self.alloc_bytes.saturating_add(bytes);
        if self.alloc_bytes > self.max_memory_bytes {
            return Err(SandboxError::MemoryExhausted(self.max_memory_bytes));
        }
        Ok(())
    }

    fn exec_block<'a>(
        &'a mut self,
        stmts: &'a [Stmt],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, SandboxError>> + Send + 'a>>
    {
        Box::pin(async move {
            let mut last = Value::Null;
            for stmt in stmts {
                last = self.exec_stmt(stmt).await?;
            }
            Ok(last)
        })
    }

    fn exec_stmt<'a>(
        &'a mut self,
        stmt: &'a Stmt,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, SandboxError>> + Send + 'a>>
    {
        Box::pin(async move {
            self.tick()?;
            match stmt {
                Stmt::VarDecl { name, init } => {
                    let val = self.eval_expr(init).await?;
                    self.charge_memory(approx_value_bytes(&val))?;
                    self.vars.insert(name.clone(), val);
                    Ok(Value::Null)
                }
                Stmt::Assign { name, value } => {
                    let val = self.eval_expr(value).await?;
                    self.charge_memory(approx_value_bytes(&val))?;
                    self.vars.insert(name.clone(), val);
                    Ok(Value::Null)
                }
                Stmt::Return(expr) => {
                    let val = match expr {
                        Some(e) => self.eval_expr(e).await?,
                        None => Value::Null,
                    };
                    Err(SandboxError::Return(val))
                }
                Stmt::Throw(expr) => {
                    let val = self.eval_expr(expr).await?;
                    let msg = match val {
                        Value::String(s) => s,
                        Value::Object(ref m) => m
                            .get("message")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                            .unwrap_or_else(|| val.to_string()),
                        other => format_js_value(&other),
                    };
                    Err(SandboxError::Thrown(msg))
                }
                Stmt::If {
                    cond,
                    then_body,
                    else_body,
                } => {
                    let c = self.eval_expr(cond).await?;
                    if is_truthy(&c) {
                        self.exec_block(then_body).await
                    } else {
                        self.exec_block(else_body).await
                    }
                }
                Stmt::While { cond, body } => {
                    while {
                        self.tick()?;
                        let c = self.eval_expr(cond).await?;
                        is_truthy(&c)
                    } {
                        self.exec_block(body).await?;
                    }
                    Ok(Value::Null)
                }
                Stmt::TryCatch {
                    try_body,
                    err_var,
                    catch_body,
                } => match self.exec_block(try_body).await {
                    Ok(v) => Ok(v),
                    Err(SandboxError::Thrown(msg)) | Err(SandboxError::Runtime(msg)) => {
                        if let Some(name) = err_var {
                            self.vars.insert(name.clone(), json!({ "message": msg }));
                        }
                        self.exec_block(catch_body).await
                    }
                    Err(fatal) => Err(fatal),
                },
                Stmt::Expr(e) => self.eval_expr(e).await,
            }
        })
    }

    fn eval_expr<'a>(
        &'a mut self,
        expr: &'a Expr,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, SandboxError>> + Send + 'a>>
    {
        Box::pin(async move {
            self.tick()?;
            match expr {
                Expr::Lit(v) => Ok(v.clone()),
                Expr::Ident(name) => Ok(self.vars.get(name).cloned().unwrap_or(Value::Null)),
                Expr::Array(items) => {
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        out.push(self.eval_expr(item).await?);
                    }
                    let val = Value::Array(out);
                    self.charge_memory(approx_value_bytes(&val))?;
                    Ok(val)
                }
                Expr::Object(pairs) => {
                    let mut map = Map::new();
                    for (k, v) in pairs {
                        map.insert(k.clone(), self.eval_expr(v).await?);
                    }
                    let val = Value::Object(map);
                    self.charge_memory(approx_value_bytes(&val))?;
                    Ok(val)
                }
                Expr::Unary { op, inner } => {
                    let v = self.eval_expr(inner).await?;
                    match op {
                        UnaryOp::Not => Ok(Value::Bool(!is_truthy(&v))),
                        UnaryOp::Neg => {
                            let n = v.as_f64().unwrap_or(0.0);
                            Ok(js_number(-n))
                        }
                    }
                }
                Expr::Binary { op, lhs, rhs } => {
                    let l = self.eval_expr(lhs).await?;
                    let r = self.eval_expr(rhs).await?;
                    eval_binary(*op, l, r, &mut self.alloc_bytes, self.max_memory_bytes)
                }
                Expr::Logical { op, lhs, rhs } => {
                    let l = self.eval_expr(lhs).await?;
                    // `&&` stops at a falsy left side, `||` at a truthy one.
                    if is_truthy(&l) == matches!(op, LogicalOp::Or) {
                        return Ok(l);
                    }
                    self.eval_expr(rhs).await
                }
                Expr::Member { obj, prop } => {
                    let target = self.eval_expr(obj).await?;
                    Ok(match target {
                        Value::Object(map) => map.get(prop).cloned().unwrap_or(Value::Null),
                        Value::Array(arr) if prop == "length" => {
                            Value::Number((arr.len() as u64).into())
                        }
                        Value::String(s) if prop == "length" => {
                            Value::Number((s.chars().count() as u64).into())
                        }
                        _ => Value::Null,
                    })
                }
                Expr::Index { obj, idx } => {
                    let target = self.eval_expr(obj).await?;
                    let key = self.eval_expr(idx).await?;
                    Ok(match (target, key) {
                        (Value::Array(arr), Value::Number(n)) => n
                            .as_u64()
                            .or_else(|| {
                                n.as_f64()
                                    .filter(|f| *f >= 0.0 && f.fract() == 0.0)
                                    .map(|f| f as u64)
                            })
                            .and_then(|i| usize::try_from(i).ok())
                            .and_then(|i| arr.get(i).cloned())
                            .unwrap_or(Value::Null),
                        (Value::Object(map), Value::String(k)) => {
                            map.get(&k).cloned().unwrap_or(Value::Null)
                        }
                        _ => Value::Null,
                    })
                }
                Expr::Call { callee, args } => {
                    let mut eval_args = Vec::with_capacity(args.len());
                    for a in args {
                        eval_args.push(self.eval_expr(a).await?);
                    }
                    self.dispatch_call(callee, eval_args).await
                }
            }
        })
    }

    async fn dispatch_call(
        &mut self,
        callee: &Expr,
        args: Vec<Value>,
    ) -> Result<Value, SandboxError> {
        // Standalone builtins: fetch(...), Error(...), Number(...), String(...)
        if let Expr::Ident(fn_name) = callee {
            return match fn_name.as_str() {
                "Error" => {
                    let msg = args
                        .first()
                        .and_then(Value::as_str)
                        .unwrap_or("Error")
                        .to_string();
                    Ok(json!({ "message": msg }))
                }
                "Number" => {
                    let n = match args.first() {
                        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
                        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
                        Some(Value::Bool(true)) => 1.0,
                        Some(Value::Bool(false)) => 0.0,
                        _ => 0.0,
                    };
                    Ok(js_number(n))
                }
                "String" => Ok(Value::String(
                    args.first().map(format_js_value).unwrap_or_default(),
                )),
                "fetch" => {
                    let url = args.first().and_then(Value::as_str).ok_or_else(|| {
                        SandboxError::Runtime("fetch requires a URL string".into())
                    })?;
                    let opts = args.get(1);
                    let method_str = opts
                        .and_then(|o| o.get("method"))
                        .and_then(Value::as_str)
                        .unwrap_or("GET");
                    let body = opts.and_then(|o| o.get("body")).cloned();
                    self.sandbox_http_request(method_str, url, opts, body).await
                }
                other => Err(SandboxError::Runtime(format!("unknown function '{other}'"))),
            };
        }

        // Method calls: console.log, oneuptime.captureMetric, oneuptime.getTotpCode, axios.get/post, JSON.parse/stringify, Math.*
        if let Expr::Member { obj, prop } = callee {
            if let Expr::Ident(ns) = obj.as_ref() {
                match (ns.as_str(), prop.as_str()) {
                    ("console", "log" | "info" | "warn" | "error") => {
                        if self.logs.len() < DEFAULT_MAX_LOG_MESSAGES {
                            let line = args
                                .iter()
                                .map(format_js_value)
                                .collect::<Vec<_>>()
                                .join(" ");
                            self.charge_memory(line.len())?;
                            self.logs.push(line);
                        }
                        return Ok(Value::Null);
                    }
                    ("oneuptime", "captureMetric") => {
                        let name = args
                            .first()
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                SandboxError::Runtime("captureMetric requires a metric name".into())
                            })?
                            .to_string();
                        let value = args.get(1).and_then(Value::as_f64).ok_or_else(|| {
                            SandboxError::Runtime("captureMetric requires a numeric value".into())
                        })?;
                        let attributes = args.get(2).and_then(Value::as_object).cloned();
                        if self.metrics.len() < DEFAULT_MAX_CAPTURED_METRICS {
                            self.metrics.push(CapturedMetric {
                                name,
                                value,
                                attributes,
                            });
                        }
                        return Ok(Value::Null);
                    }
                    ("oneuptime", "getTotpCode") => {
                        let secret_name =
                            args.first().and_then(Value::as_str).ok_or_else(|| {
                                SandboxError::Runtime(
                                    "getTotpCode requires a secret name string".into(),
                                )
                            })?;
                        let waited_before = self.totp.waited_in_ms();
                        let code = self
                            .totp
                            .issue(secret_name)
                            .await
                            .map_err(|e| SandboxError::Runtime(e.to_string()))?;
                        let waited_delta = self.totp.waited_in_ms().saturating_sub(waited_before);
                        if waited_delta > 0 {
                            self.deadline += Duration::from_millis(waited_delta);
                        }
                        return Ok(Value::String(code));
                    }
                    ("axios", "get" | "delete" | "head") => {
                        let url = args
                            .first()
                            .and_then(Value::as_str)
                            .ok_or_else(|| SandboxError::Runtime("axios requires a URL".into()))?;
                        return self
                            .sandbox_http_request(
                                &prop.to_ascii_uppercase(),
                                url,
                                args.get(1),
                                None,
                            )
                            .await;
                    }
                    ("axios", "post" | "put" | "patch") => {
                        let url = args
                            .first()
                            .and_then(Value::as_str)
                            .ok_or_else(|| SandboxError::Runtime("axios requires a URL".into()))?;
                        return self
                            .sandbox_http_request(
                                &prop.to_ascii_uppercase(),
                                url,
                                args.get(2),
                                args.get(1).cloned(),
                            )
                            .await;
                    }
                    ("JSON", "parse") => {
                        let s = args.first().and_then(Value::as_str).unwrap_or("null");
                        let v: Value = serde_json::from_str(s).map_err(|e| {
                            SandboxError::Runtime(format!("JSON.parse failed: {e}"))
                        })?;
                        self.charge_memory(approx_value_bytes(&v))?;
                        return Ok(v);
                    }
                    ("JSON", "stringify") => {
                        let s = js_json(args.first().unwrap_or(&Value::Null));
                        self.charge_memory(s.len())?;
                        return Ok(Value::String(s));
                    }
                    ("Math", "floor" | "ceil" | "round" | "abs") => {
                        let n = args.first().and_then(Value::as_f64).unwrap_or(0.0);
                        let res = match prop.as_str() {
                            "floor" => n.floor(),
                            "ceil" => n.ceil(),
                            "round" => n.round(),
                            _ => n.abs(),
                        };
                        return Ok(js_number(res));
                    }
                    _ => {}
                }
            }
            // String/Array instance helper methods (includes, trim, toLowerCase, toUpperCase)
            let target = self.eval_expr(obj).await?;
            if let Value::String(s) = target {
                return match prop.as_str() {
                    "includes" => {
                        let needle = args.first().and_then(Value::as_str).unwrap_or("");
                        Ok(Value::Bool(s.contains(needle)))
                    }
                    "trim" => Ok(Value::String(s.trim().to_string())),
                    "toLowerCase" => Ok(Value::String(s.to_lowercase())),
                    "toUpperCase" => Ok(Value::String(s.to_uppercase())),
                    other => Err(SandboxError::Runtime(format!(
                        "unsupported string method '{other}'"
                    ))),
                };
            }
        }

        Err(SandboxError::Runtime(
            "unsupported function call in custom code sandbox".to_string(),
        ))
    }

    async fn sandbox_http_request(
        &mut self,
        method_str: &str,
        url: &str,
        opts: Option<&Value>,
        body: Option<Value>,
    ) -> Result<Value, SandboxError> {
        let method = Method::from_bytes(method_str.as_bytes())
            .map_err(|e| SandboxError::Runtime(format!("invalid HTTP method: {e}")))?;
        let mut headers = BTreeMap::new();
        if let Some(h_map) = opts
            .and_then(|o| o.get("headers"))
            .and_then(Value::as_object)
        {
            for (k, v) in h_map {
                headers.insert(k.clone(), format_js_value(v));
            }
        }
        let req_body = match body {
            None | Some(Value::Null) => ApiRequestBody::None,
            Some(Value::String(s)) => ApiRequestBody::Text(s),
            Some(v) => ApiRequestBody::Json(v),
        };
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(SandboxError::Timeout);
        }
        let mut cfg = HttpMonitorRequestConfig::api(
            url.to_string(),
            method,
            headers,
            req_body,
            self.ssrf_policy.clone(),
        );
        cfg.timeout = remaining;
        cfg.trusted_cas = self.trusted_cas.clone();
        cfg.private_network_hint = self.private_network_hint.clone();
        cfg.max_response_bytes = self.max_memory_bytes.min(1024 * 1024);

        let res = execute_http_monitor(&cfg).await;
        if !res.is_online {
            return Err(SandboxError::Runtime(format!(
                "HTTP request failed: {}",
                res.failure_cause
            )));
        }
        let resp_val = json!({
            "status": res.response_code.unwrap_or(0),
            "ok": res.response_code.is_some_and(|c| (200..300).contains(&c)),
            "data": res.response_body.unwrap_or(Value::Null),
            "headers": res.response_headers,
        });
        self.charge_memory(approx_value_bytes(&resp_val))?;
        Ok(resp_val)
    }
}

fn eval_binary(
    op: BinOp,
    lhs: Value,
    rhs: Value,
    alloc_bytes: &mut usize,
    max_memory_bytes: usize,
) -> Result<Value, SandboxError> {
    match op {
        BinOp::Add => {
            if matches!(lhs, Value::String(_)) || matches!(rhs, Value::String(_)) {
                let s = format!("{}{}", format_js_value(&lhs), format_js_value(&rhs));
                *alloc_bytes = alloc_bytes.saturating_add(s.len());
                if *alloc_bytes > max_memory_bytes {
                    return Err(SandboxError::MemoryExhausted(max_memory_bytes));
                }
                return Ok(Value::String(s));
            }
            let n = lhs.as_f64().unwrap_or(0.0) + rhs.as_f64().unwrap_or(0.0);
            Ok(js_number(n))
        }
        BinOp::Sub => {
            let n = lhs.as_f64().unwrap_or(0.0) - rhs.as_f64().unwrap_or(0.0);
            Ok(js_number(n))
        }
        BinOp::Mul => {
            let n = lhs.as_f64().unwrap_or(0.0) * rhs.as_f64().unwrap_or(0.0);
            Ok(js_number(n))
        }
        BinOp::Div => {
            let d = rhs.as_f64().unwrap_or(0.0);
            if d == 0.0 {
                return Err(SandboxError::Runtime("division by zero".into()));
            }
            let n = lhs.as_f64().unwrap_or(0.0) / d;
            Ok(js_number(n))
        }
        BinOp::Rem => {
            let d = rhs.as_f64().unwrap_or(0.0);
            if d == 0.0 {
                return Err(SandboxError::Runtime("modulo by zero".into()));
            }
            let n = lhs.as_f64().unwrap_or(0.0) % d;
            Ok(js_number(n))
        }
        BinOp::Eq => Ok(Value::Bool(values_equal(&lhs, &rhs))),
        BinOp::Neq => Ok(Value::Bool(!values_equal(&lhs, &rhs))),
        BinOp::Lt => Ok(Value::Bool(
            lhs.as_f64().unwrap_or(0.0) < rhs.as_f64().unwrap_or(0.0),
        )),
        BinOp::Lte => Ok(Value::Bool(
            lhs.as_f64().unwrap_or(0.0) <= rhs.as_f64().unwrap_or(0.0),
        )),
        BinOp::Gt => Ok(Value::Bool(
            lhs.as_f64().unwrap_or(0.0) > rhs.as_f64().unwrap_or(0.0),
        )),
        BinOp::Gte => Ok(Value::Bool(
            lhs.as_f64().unwrap_or(0.0) >= rhs.as_f64().unwrap_or(0.0),
        )),
    }
}

/// A script number as a JSON value. JavaScript has one number type, so a whole number is
/// kept as an integer: serde_json writes a float as `5.0`, where `JSON.stringify`, a request
/// body and the script's result have `5`. NaN and the infinities have no JSON form and are
/// null, as `JSON.stringify` writes them.
fn js_number(n: f64) -> Value {
    // Whole numbers this far from zero convert to i64 exactly.
    if n.fract() == 0.0 && n.abs() < 9.0e18 {
        Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

fn values_equal(a: &Value, b: &Value) -> bool {
    // Numbers compare exactly, as `===` compares them: 0.1 + 0.2 is not 0.3.
    if let (Some(na), Some(nb)) = (a.as_f64(), b.as_f64()) {
        return na == nb;
    }
    a == b
}

fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn format_js_value(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        // Script numbers are doubles, printed as JavaScript's `String(n)` prints them.
        Value::Number(n) => js_number_to_string(n.as_f64().unwrap_or_default()),
        Value::String(s) => s.clone(),
        // An array or object is logged as `JSON.stringify` writes it, as the TS sandbox logs it.
        other => js_json(other),
    }
}

/// `JSON.stringify(v)` as JavaScript writes it: compact, with numbers written as `String(n)`
/// writes them (a parsed `1.0` as `1` and 9.5e18 in full, where serde_json writes `1.0` and
/// `9.5e+18`). Strings are escaped as serde_json escapes them, which is how JavaScript
/// escapes them; object keys come in the map's (sorted) order.
fn js_json(v: &Value) -> String {
    match v {
        Value::Number(n) => js_number_to_string(n.as_f64().unwrap_or_default()),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(js_json).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(map) => {
            let members: Vec<String> = map
                .iter()
                .map(|(key, value)| format!("{}:{}", Value::from(key.as_str()), js_json(value)))
                .collect();
            format!("{{{}}}", members.join(","))
        }
        other => other.to_string(),
    }
}

/// Formats `x` as ECMAScript's Number::toString does: the shortest digits that read back
/// as `x`, written out in full from 1e-6 up to 1e21 and in exponent form (`1e+21`,
/// `1.5e-7`) beyond; `-0` prints as `0`.
pub(crate) fn js_number_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x == 0.0 {
        return "0".to_string();
    }
    let sign = if x < 0.0 { "-" } else { "" };
    if x.is_infinite() {
        return format!("{sign}Infinity");
    }
    // Rust's `{:e}` prints the same shortest round-trip digits as `d.ddde<exponent>`.
    let scientific = format!("{:e}", x.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits = mantissa.replace('.', "");
    // The spec's k (digit count) and n (the decimal point's position).
    let k = digits.len() as i32;
    let n = exponent.parse::<i32>().unwrap_or_default() + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        let (whole, fraction) = digits.split_at(n as usize);
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat(n.unsigned_abs() as usize))
    } else {
        let (first, rest) = digits.split_at(1);
        let point = if rest.is_empty() { "" } else { "." };
        let exponent_sign = if n > 0 { "+" } else { "-" };
        format!("{first}{point}{rest}e{exponent_sign}{}", (n - 1).abs())
    };
    format!("{sign}{body}")
}

fn approx_value_bytes(v: &Value) -> usize {
    match v {
        Value::Null | Value::Bool(_) | Value::Number(_) => 8,
        Value::String(s) => s.len().saturating_add(16),
        Value::Array(arr) => arr.iter().map(approx_value_bytes).sum::<usize>() + 16,
        Value::Object(map) => {
            map.iter()
                .map(|(k, v)| k.len() + approx_value_bytes(v))
                .sum::<usize>()
                + 24
        }
    }
}

/// Executes a `CustomCodeMonitor` script inside the bounded Rust sandbox and returns
/// an exact, TOTP-redacted `CustomCodeMonitorResponse`.
pub async fn execute_custom_code(options: &CustomCodeOptions) -> CustomCodeMonitorResponse {
    let mut totp = TotpCodeIssuer::new(options.totp_secrets.clone());
    // Filled before the clock starts so waiting for an expiring TOTP period is not
    // charged against script execution time (`waitedBeforeRunInMs`).
    let script = match totp.fill(&options.script).await {
        Ok(s) => s,
        Err(e) => {
            return CustomCodeMonitorResponse {
                result: None,
                script_error: Some(totp.redact_str(&e.to_string())),
                log_messages: Vec::new(),
                captured_metrics: Vec::new(),
                execution_time_in_ms: 0.0,
                retry_attempts: None,
                total_attempts: Some(1),
            };
        }
    };
    let waited_before_run_ms = totp.waited_in_ms();

    let start = Instant::now();
    let ast = match tokenize(&script).and_then(|toks| Parser::new(toks).parse_program()) {
        Ok(stmts) => stmts,
        Err(e) => {
            return CustomCodeMonitorResponse {
                result: None,
                script_error: Some(totp.redact_str(&e.to_string())),
                log_messages: Vec::new(),
                captured_metrics: Vec::new(),
                execution_time_in_ms: start.elapsed().as_secs_f64() * 1000.0,
                retry_attempts: None,
                total_attempts: Some(1),
            };
        }
    };

    let mut ctx = EvalContext {
        vars: BTreeMap::new(),
        logs: Vec::new(),
        metrics: Vec::new(),
        steps: 0,
        max_steps: options.max_steps.max(1),
        alloc_bytes: 0,
        max_memory_bytes: options.max_memory_bytes.max(1024),
        deadline: Instant::now() + options.timeout,
        ssrf_policy: options.ssrf_policy.clone(),
        trusted_cas: options.trusted_cas.clone(),
        totp,
        private_network_hint: options.private_network_hint.clone(),
    };

    // The evaluator checks the deadline itself; the outer timeout only catches an
    // await that overruns it, and reports it as the same `Timeout`. Give extra headroom
    // for TOTP rollover waits inside `oneuptime.getTotpCode` (bounded by TOTP_MINIMUM_VALIDITY_IN_MS * 3).
    let outer_timeout = if ctx.totp.has_secrets() {
        options.timeout.saturating_add(Duration::from_millis(
            crate::monitors::totp::TOTP_MINIMUM_VALIDITY_IN_MS * 3,
        ))
    } else {
        options.timeout
    };
    let run_res = tokio::time::timeout(outer_timeout, ctx.exec_block(&ast))
        .await
        .unwrap_or(Err(SandboxError::Timeout));
    let waited_during_run_ms = ctx.totp.waited_in_ms().saturating_sub(waited_before_run_ms);
    let elapsed_ms =
        (start.elapsed().as_secs_f64() * 1000.0 - waited_during_run_ms as f64).max(0.0);

    let (result, script_error) = match run_res {
        Ok(val) | Err(SandboxError::Return(val)) => (Some(val), None),
        Err(err) => (None, Some(err.to_string())),
    };

    // Redact any issued TOTP codes from logs, metrics, return value, and error!
    let log_messages = ctx.logs.iter().map(|l| ctx.totp.redact_str(l)).collect();
    let captured_metrics = ctx
        .metrics
        .into_iter()
        .map(|m| CapturedMetric {
            name: ctx.totp.redact_str(&m.name),
            value: m.value,
            attributes: m.attributes.map(|attrs| {
                let mut clean = Map::new();
                for (k, v) in attrs {
                    clean.insert(ctx.totp.redact_str(&k), ctx.totp.redact_value(&v));
                }
                clean
            }),
        })
        .collect();

    CustomCodeMonitorResponse {
        result: result.map(|v| ctx.totp.redact_value(&v)),
        script_error: script_error.map(|e| ctx.totp.redact_str(&e)),
        log_messages,
        captured_metrics,
        execution_time_in_ms: elapsed_ms,
        retry_attempts: None,
        total_attempts: Some(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::totp::TotpAlgorithm;
    use crate::test_support::serve;
    use axum::{routing::get, Json, Router};
    use ou_http_kit::AllowlistEntry;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    async fn run(script: &str) -> CustomCodeMonitorResponse {
        execute_custom_code(&CustomCodeOptions {
            script: script.to_string(),
            ..CustomCodeOptions::default()
        })
        .await
    }

    #[test]
    fn numbers_print_as_javascript_prints_them() -> Result<(), Box<dyn std::error::Error>> {
        // Each literal, and what `String(Number(literal))` returns for it in Node v26.
        let cases = [
            ("0", "0"),
            ("-0", "0"),
            ("1", "1"),
            ("-1", "-1"),
            ("42", "42"),
            ("1.5", "1.5"),
            ("-1.5", "-1.5"),
            ("0.1", "0.1"),
            ("0.30000000000000004", "0.30000000000000004"),
            ("0.3333333333333333", "0.3333333333333333"),
            ("100", "100"),
            ("123.456", "123.456"),
            ("-123.456", "-123.456"),
            ("1e20", "100000000000000000000"),
            ("123456789012345680000", "123456789012345680000"),
            ("9.999999999999999e20", "999999999999999900000"),
            ("1e21", "1e+21"),
            ("-1e21", "-1e+21"),
            ("1.5e21", "1.5e+21"),
            ("1.2345e25", "1.2345e+25"),
            ("9007199254740992", "9007199254740992"),
            ("18446744073709551616", "18446744073709552000"),
            ("1e-6", "0.000001"),
            ("0.0000015", "0.0000015"),
            ("1e-7", "1e-7"),
            ("1.5e-7", "1.5e-7"),
            ("-1.5e-7", "-1.5e-7"),
            ("1.23e-18", "1.23e-18"),
            ("5e-324", "5e-324"),
            ("1.7976931348623157e308", "1.7976931348623157e+308"),
            ("2.2250738585072014e-308", "2.2250738585072014e-308"),
            ("1e100", "1e+100"),
            ("0.5", "0.5"),
            ("0.05", "0.05"),
            ("4.35", "4.35"),
            ("NaN", "NaN"),
            ("Infinity", "Infinity"),
            ("-Infinity", "-Infinity"),
        ];
        for (literal, expected) in cases {
            assert_eq!(js_number_to_string(literal.parse()?), expected, "{literal}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn numbers_are_equal_only_when_they_are_the_same_double() {
        // Node: [false, true, true, false].
        let res = run("return [0.1 + 0.2 === 0.3, 0.5 + 0.25 === 0.75, 0 === 0 * -1, 1 === 1.0000000000000002];")
            .await;
        assert_eq!(res.result, Some(json!([false, true, true, false])));
    }

    #[tokio::test]
    async fn whole_numbers_leave_the_script_without_a_decimal_point(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let seen = bodies.clone();
        let app = Router::new().route(
            "/echo",
            axum::routing::post(move |body: String| async move {
                seen.lock().await.push(body);
                Json(json!({}))
            }),
        );
        let addr = serve(app).await?;
        let script = format!(
            r#"
            const values = {{ a: 5, b: 2 + 3, c: 5 / 2, d: 0 * -1, e: Math.floor(4.7), f: -7 }};
            await axios.post("http://{addr}/echo", values);
            console.log(JSON.stringify(values));
            return values;
            "#
        );
        let res = execute_custom_code(&CustomCodeOptions {
            script,
            ssrf_policy: crate::test_support::loopback_ssrf_policy(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(res.script_error, None);
        // What JSON.stringify writes for the same object in Node.
        let node = r#"{"a":5,"b":5,"c":2.5,"d":0,"e":4,"f":-7}"#;
        assert_eq!(res.log_messages, [node]);
        assert_eq!(*bodies.lock().await, [node]);
        assert_eq!(serde_json::to_string(&res.result)?, node);
        Ok(())
    }

    #[tokio::test]
    async fn scripts_print_numbers_as_javascript_does() {
        let res = run(r#"
            const big = 1000000 * 1000000 * 1000000 * 1000;
            console.log(0.00000015, big, -big, 0 * -1, 0.000001, 100);
            return "" + 0.00000015 + " " + big;
        "#)
        .await;
        assert_eq!(res.script_error, None);
        assert_eq!(res.log_messages, ["1.5e-7 1e+21 -1e+21 0 0.000001 100"]);
        assert_eq!(res.result, Some(json!("1.5e-7 1e+21")));
    }

    #[tokio::test]
    async fn json_stringify_and_logged_objects_write_numbers_as_javascript_does() {
        // Node logs `[1e+21,2] {"n":0}` and returns {"a":1e+21,"b":1.5e-7,"c":1,
        // "d":[0.5,2,9500000000000000000],"e":12345678901234567000,"f":"x","g":true,"h":null}.
        let res = run(r#"
            const big = 1000000 * 1000000 * 1000000 * 1000;
            console.log([big, JSON.parse("2.0")], { n: 0 * -1 });
            return JSON.stringify({
                a: big,
                b: 0.00000015,
                c: JSON.parse("1.0"),
                d: [0.5, 2, 9500000 * 1000000 * 1000000],
                e: JSON.parse("12345678901234567890"),
                f: "x",
                g: true,
                h: null
            });
        "#)
        .await;
        assert_eq!(res.script_error, None);
        assert_eq!(res.log_messages, [r#"[1e+21,2] {"n":0}"#]);
        assert_eq!(
            res.result,
            Some(json!(
                r#"{"a":1e+21,"b":1.5e-7,"c":1,"d":[0.5,2,9500000000000000000],"e":12345678901234567000,"f":"x","g":true,"h":null}"#
            ))
        );
    }

    #[tokio::test]
    async fn an_index_held_as_a_whole_float_reads_its_element() {
        // Node: [6, undefined, undefined]. JSON.parse leaves "1.0" a float, as is a whole
        // number too far from zero to be held as an integer (1e19).
        let res = run(
            r#"return [[5, 6][JSON.parse("1.0")], [5, 6][1.5], [5, 6][10000000000 * 1000000000]];"#,
        )
        .await;
        assert_eq!(res.script_error, None);
        assert_eq!(res.result, Some(json!([6, null, null])));
    }

    #[tokio::test]
    async fn sandbox_executes_http_metrics_logs_totp_and_enforces_limits(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/health",
            get(|| async { Json(json!({ "ok": true, "latency": 12.5 })) }),
        );
        let addr = serve(app).await?;

        let mut secrets = BTreeMap::new();
        secrets.insert(
            "APP_OTP".to_string(),
            TotpSecretSpec {
                secret: "JBSWY3DPEHPK3PXP".to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
        );

        let script = format!(
            r#"
            // Check upstream service
            const resp = await axios.get("http://{addr}/health");
            const otp = oneuptime.getTotpCode("APP_OTP");
            console.log("status", resp.status, "otp", otp);
            if (resp.status !== 200 || !resp.data.ok) {{
                throw new Error("unhealthy");
            }}
            oneuptime.captureMetric("api.latency", resp.data.latency, {{ region: "us-east" }});
            return {{ status: resp.status, ok: true, leakedOtp: otp }};
            "#
        );

        let opts = CustomCodeOptions {
            script,
            timeout: Duration::from_secs(3),
            max_steps: 50_000,
            max_memory_bytes: 2 * 1024 * 1024,
            ssrf_policy: SsrfPolicy {
                allow_private_networks: true,
                allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
                ..SsrfPolicy::default()
            },
            trusted_cas: TrustedCas::default(),
            totp_secrets: secrets,
            private_network_hint: None,
        };
        let res = execute_custom_code(&opts).await;
        assert!(
            res.script_error.is_none(),
            "unexpected error: {:?}",
            res.script_error
        );
        assert_eq!(res.captured_metrics.len(), 1);
        assert_eq!(res.captured_metrics[0].name, "api.latency");
        assert_eq!(res.captured_metrics[0].value, 12.5);
        // TOTP code MUST be redacted in logs and return value
        assert!(res.log_messages[0].contains("******"));
        assert_eq!(
            res.result.as_ref().and_then(|v| v.get("leakedOtp")),
            Some(&json!("******"))
        );

        // SSRF blocks private/loopback without allowlist
        let ssrf_res = execute_custom_code(&CustomCodeOptions {
            script: format!(r#"const r = await fetch("http://{addr}/health"); return r;"#),
            ..CustomCodeOptions::default()
        })
        .await;
        assert!(ssrf_res.script_error.is_some());

        // Infinite loop hits fuel ceiling cleanly without hanging
        let fuel_res = execute_custom_code(&CustomCodeOptions {
            script: "let i = 0; while (true) { i = i + 1; }".to_string(),
            max_steps: 200,
            ..CustomCodeOptions::default()
        })
        .await;
        assert!(fuel_res
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("step limit")));

        // Memory bomb hits memory cap cleanly
        let mem_res = execute_custom_code(&CustomCodeOptions {
            script: r#"let s = "AAAAAAAAAA"; let i = 0; while (i < 20) { s = s + s; i = i + 1; }"#
                .to_string(),
            max_memory_bytes: 4096,
            ..CustomCodeOptions::default()
        })
        .await;
        assert!(mem_res
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("memory cap")));

        // Try/catch & JSON & Math & string helpers
        let helpers_res = execute_custom_code(&CustomCodeOptions {
            script: r#"
                let caught = "";
                try {
                    throw new Error("boom");
                } catch (e) {
                    caught = e.message.toUpperCase();
                }
                const obj = JSON.parse('{"a": [10, 20]}');
                const n = Math.floor(obj.a[1] / 3) + Number("4");
                return { caught: caught, n: n, has: "hello".includes("ell"), json: JSON.stringify(obj.a) };
            "#
            .to_string(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert!(helpers_res.script_error.is_none());
        let h = helpers_res.result.ok_or("missing result")?;
        assert_eq!(h["caught"], json!("BOOM"));
        assert_eq!(h["n"], json!(10));
        assert_eq!(h["has"], json!(true));

        // Comprehensive operators, control flow, string/Math/axios/fetch/syntax/runtime errors
        let ops_res = execute_custom_code(&CustomCodeOptions {
            script: format!(
                r#"
                /* block comment */
                let x = -5 + 10 * 2 - 4 % 3;
                let flag = (x > 10 && x >= 14) || (x < 0 && x <= -1);
                let neq = (x == 14) && (x != 15) && !false;
                let branch = "";
                if (false) {{
                    branch = "a";
                }} else if (flag && neq) {{
                    branch = "  Ok  ".trim().toLowerCase();
                }} else {{
                    branch = "c";
                }}
                let emptyArr = [1, 2];
                let d = {{ "k": "v" }};
                const m = Math.ceil(1.2) + Math.round(2.6) + Math.abs(-3) + Number(true) + Number(false);
                const s = String(123) + d["k"];
                const f = await fetch("http://{addr}/health", {{ method: "GET", headers: {{ "x-a": "1" }} }});
                const p = await axios.post("http://{addr}/health", {{ a: 1 }}, {{ headers: {{ "x-b": "2" }} }}).catch;
                console.warn("warn");
                console.error("err");
                console.info("info");
                return {{ x: x, branch: branch, m: m, s: s, len: emptyArr.length, slen: branch.length, fstatus: f.status }};
                "#
            ),
            ssrf_policy: SsrfPolicy {
                allow_private_networks: true,
                allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
                ..SsrfPolicy::default()
            },
            ..CustomCodeOptions::default()
        })
        .await;
        // axios.post to GET-only route returns HTTP 405 which is still online response
        assert!(
            ops_res.script_error.is_none(),
            "err: {:?}",
            ops_res.script_error
        );
        let ov = ops_res.result.ok_or("missing ops result")?;
        assert_eq!(ov["branch"], json!("ok"));
        assert_eq!(ov["len"], json!(2));
        assert_eq!(ov["slen"], json!(2));
        assert_eq!(ov["fstatus"], json!(200));

        // Bare return; and syntax/runtime error coverage
        for bad_script in [
            "const s = \"unterminated;",
            "const a = 1 / 0;",
            "const a = 1 % 0;",
            "unknownFn(1);",
            "\"hi\".badMethod();",
            "try { const x = 1; }",
            "const 123 = 4;",
            "const x = @;",
            "oneuptime.captureMetric();",
            "oneuptime.captureMetric('x', 'nan');",
            "oneuptime.getTotpCode();",
            "oneuptime.getTotpCode('MISSING');",
            "JSON.parse('{bad}');",
            "fetch();",
            "axios.get();",
            "axios.post();",
            "fetch('http://127.0.0.1:1', { method: 'BAD METHOD' });",
            "const n = 1; n();",
            "const x = [1, 2;",
            "const x = { a: 1;",
            "const x = (1 + 2;",
            "throw new Error('boom');",
            "if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { if (true) { const d = 1; } } } } } } } } } } } } } } } } } } } } } } } } } } } } } } } } }",
        ] {
            let r = execute_custom_code(&CustomCodeOptions {
                script: bad_script.to_string(),
                ..CustomCodeOptions::default()
            })
            .await;
            assert!(r.script_error.is_some(), "expected error for: {bad_script}");
        }

        // Escape sequences, truthiness/equality/comparisons, try-catch without (e), fallthrough without return, string memory exhaustion, bad TOTP secret
        let misc = execute_custom_code(&CustomCodeOptions {
            script: r#"
                const esc = "a\nb\rc\td\\\"\'";
                let ok = 0;
                if (null) { ok = 99; }
                if (0) { ok = 99; }
                if ("") { ok = 99; }
                if (1 && "x" && [] && {}) { ok = ok + 1; }
                if (2 <= 2 && 3 >= 2 && 1 == 1 && "a" == "a") { ok = ok + 1; }
                const s = String(null) + String(true) + String({ a: 1 }) + Number(null);
                try { throw "e"; } catch { ok = ok + 1; }
                const f2 = await fetch("http://127.0.0.1:1/x", { method: "POST", body: "plain" });
            "#
            .to_string(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert!(misc.script_error.is_some()); // fetch against closed port

        // Implicit null return when script finishes without `return`
        let no_ret = execute_custom_code(&CustomCodeOptions {
            script: "const a = 1; ; const b = a + 2;".to_string(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert!(no_ret.script_error.is_none());
        assert_eq!(no_ret.result, Some(Value::Null));

        // String concat memory cap
        let mem_concat = execute_custom_code(&CustomCodeOptions {
            script: "let s = 'aaaaaaaaaa'; let i = 0; while (i < 15) { s = s + s; i = i + 1; }"
                .to_string(),
            max_memory_bytes: 1024,
            ..CustomCodeOptions::default()
        })
        .await;
        assert!(mem_concat
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("memory")));

        // Bad TOTP secret error path in execute_custom_code
        let mut bad_totp = BTreeMap::new();
        bad_totp.insert(
            "BAD".to_string(),
            TotpSecretSpec {
                secret: "!!!".to_string(),
                algorithm: TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
        );
        let totp_fail = execute_custom_code(&CustomCodeOptions {
            script: "return '{{monitorSecrets.BAD}}';".to_string(),
            totp_secrets: bad_totp,
            ..CustomCodeOptions::default()
        })
        .await;
        assert!(totp_fail.script_error.is_some());

        let bare_ret = execute_custom_code(&CustomCodeOptions {
            script: "return;".to_string(),
            ..CustomCodeOptions::default()
        })
        .await;
        assert!(bare_ret.script_error.is_none());
        assert_eq!(bare_ret.result, Some(Value::Null));
        Ok(())
    }

    #[tokio::test]
    async fn strict_equality_and_short_circuiting_follow_javascript() {
        // `missing()` would fail if the short-circuited side were evaluated.
        let res = run(
            r#"return [1 === 1, 1 === 2, false && missing(), 0 || "fallback", "x" || missing()];"#,
        )
        .await;
        assert_eq!(res.script_error, None);
        assert_eq!(
            res.result,
            Some(json!([true, false, false, "fallback", "x"]))
        );
    }

    #[tokio::test]
    async fn empty_statements_and_blocks_are_ignored() {
        let only_semicolons = run(";  ;").await;
        assert_eq!(only_semicolons.script_error, None);
        assert_eq!(only_semicolons.result, Some(Value::Null));
        let empty_block = run("if (true) { ; } return 1;").await;
        assert_eq!(empty_block.result, Some(json!(1)));
    }

    #[tokio::test]
    async fn syntax_errors_name_what_was_expected() {
        for (script, expected) in [
            ("return a.1;", "expected property name after '.'"),
            ("return { 1: 2 };", "expected object key"),
            ("return );", "unexpected token RParen"),
        ] {
            let err = run(script).await.script_error.unwrap_or_default();
            assert!(
                err.starts_with("syntax error:") && err.contains(expected),
                "{script}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn a_catch_clause_with_a_non_identifier_binding_still_catches() {
        let res = run(r#"try { throw "x"; } catch (1) { return "caught"; }"#).await;
        assert_eq!(res.result, Some(json!("caught")));
    }

    #[tokio::test]
    async fn thrown_values_without_a_message_are_reported_as_json() {
        let object = run("throw { code: 7 };").await;
        assert_eq!(
            object.script_error.as_deref(),
            Some(r#"script threw: {"code":7}"#)
        );
        let number = run("throw 42;").await;
        assert_eq!(number.script_error.as_deref(), Some("script threw: 42"));
    }

    #[tokio::test]
    async fn loops_and_try_blocks_complete_and_return_passes_through_catch() {
        let res = run("let i = 0; while (i < 3) { i = i + 1; } let r = 0; \
             try { r = i; } catch (e) { r = -1; } return r;")
        .await;
        assert_eq!(res.result, Some(json!(3)));
        let early = run(r#"try { return "early"; } catch (e) { return "caught"; }"#).await;
        assert_eq!(early.result, Some(json!("early")));
    }

    #[tokio::test]
    async fn member_and_index_access_on_unsupported_types_yield_null() {
        let res = run(r#"return [[1].foo, (5).x, "abc"[0], { a: 1 }[0], Number(2.5)];"#).await;
        assert_eq!(res.script_error, None);
        assert_eq!(res.result, Some(json!([null, null, null, null, 2.5])));
    }

    #[tokio::test]
    async fn log_and_metric_capture_stop_at_their_caps() {
        let res = run("let i = 0; while (i < 600) { console.log(i); \
             if (i < 250) { oneuptime.captureMetric('m', i); } i = i + 1; } return i;")
        .await;
        assert_eq!(res.script_error, None);
        assert_eq!(res.result, Some(json!(600)));
        assert_eq!(res.log_messages.len(), DEFAULT_MAX_LOG_MESSAGES);
        assert_eq!(res.log_messages.last().map(String::as_str), Some("499"));
        assert_eq!(res.captured_metrics.last().map(|m| m.value), Some(199.0));
        assert_eq!(res.captured_metrics.len(), DEFAULT_MAX_CAPTURED_METRICS);
    }

    #[tokio::test]
    async fn string_methods_work_on_variables_and_other_calls_are_rejected() {
        let trimmed = run(r#"let s = " Hi "; return s.trim();"#).await;
        assert_eq!(trimmed.result, Some(json!("Hi")));
        for script in ["let a = [1]; a.push(2);", "(1)(2);"] {
            let err = run(script).await.script_error.unwrap_or_default();
            assert_eq!(
                err, "runtime error: unsupported function call in custom code sandbox",
                "{script}"
            );
        }
    }

    #[tokio::test]
    async fn an_exhausted_deadline_stops_the_script_before_its_first_statement() {
        let res = execute_custom_code(&CustomCodeOptions {
            script: "console.log('never');".to_string(),
            timeout: Duration::ZERO,
            ..CustomCodeOptions::default()
        })
        .await;
        assert_eq!(res.script_error.as_deref(), Some("script timed out"));
        assert!(res.log_messages.is_empty());
    }

    #[tokio::test]
    async fn sandbox_http_refuses_to_start_a_request_after_the_deadline() {
        let mut ctx = EvalContext {
            vars: BTreeMap::new(),
            logs: Vec::new(),
            metrics: Vec::new(),
            steps: 0,
            max_steps: DEFAULT_SANDBOX_MAX_STEPS,
            alloc_bytes: 0,
            max_memory_bytes: DEFAULT_SANDBOX_MAX_MEMORY_BYTES,
            deadline: Instant::now(),
            ssrf_policy: SsrfPolicy::default(),
            trusted_cas: TrustedCas::default(),
            totp: TotpCodeIssuer::default(),
            private_network_hint: None,
        };
        let res = ctx
            .sandbox_http_request("GET", "http://127.0.0.1:1/", None, None)
            .await;
        assert!(matches!(res, Err(SandboxError::Timeout)));
    }

    #[tokio::test]
    async fn numbers_print_like_javascript_in_logs_and_strings() {
        // Regression: integral numbers were printed as `3.0`.
        let res =
            run(r#"console.log(1 + 2, 0.5, -4); return "n=" + 3 + "/" + String(10 / 4);"#).await;
        assert_eq!(res.log_messages, vec!["3 0.5 -4".to_string()]);
        assert_eq!(res.result, Some(json!("n=3/2.5")));
    }
}

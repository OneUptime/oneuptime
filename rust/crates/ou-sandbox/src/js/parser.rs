//! Recursive-descent parser with strict nesting-depth enforcement (`MAX_PARSE_DEPTH`).

use crate::error::SandboxError;
use crate::js::ast::{
    ArrayItem, AssignOp, BinOp, BindingPattern, Expr, ObjEntry, Stmt, SwitchCase, TemplatePart,
    UnaryOp,
};
use crate::js::eval::{invalid_assignment_target, place_of};
use crate::js::lexer::{tokenize, TokenKind, Tokens};
use crate::js::value::number_to_js_string;
use std::sync::Arc;

/// Maximum nesting depth the parser accepts. Every recursive step of the
/// grammar counts one (a statement, an assignment-level expression, a binary
/// operand, a unary operand, a template literal's `${...}`), however the script
/// nests it, so the native stack the parser uses stays bounded: a script of
/// `!!!...x`, `a ** b ** ...` or `[[[...]]]` gets a `SyntaxError` instead of
/// overflowing the host thread's stack, which aborts the whole process.
pub const MAX_PARSE_DEPTH: usize = 256;

/// Parses ECMAScript source text into a sequence of statements.
pub fn parse_program(source: &str) -> Result<Vec<Stmt>, SandboxError> {
    let Tokens { kinds, line_breaks } = tokenize(source)?;
    let mut parser = Parser {
        tokens: kinds,
        line_breaks,
        pos: 0,
        depth: 0,
        loops: 0,
        switches: 0,
    };
    let mut stmts = Vec::new();
    while !parser.at_eof() {
        if parser.eat(&TokenKind::Semi) {
            continue;
        }
        stmts.push(parser.parse_stmt()?);
    }
    Ok(stmts)
}

/// Parses a template literal's `${...}` source at the nesting depth of the
/// template it is in, so nested templates count towards `MAX_PARSE_DEPTH`.
fn parse_expr_str(source: &str, depth: usize) -> Result<Expr, SandboxError> {
    let Tokens { kinds, line_breaks } = tokenize(source)?;
    let mut parser = Parser {
        tokens: kinds,
        line_breaks,
        pos: 0,
        depth,
        loops: 0,
        switches: 0,
    };
    let expr = parser.parse_expr()?;
    if !parser.at_eof() {
        return Err(SandboxError::SyntaxError(
            "Missing } in template expression".to_string(),
        ));
    }
    Ok(expr)
}

struct Parser {
    tokens: Vec<TokenKind>,
    /// Whether a line ends before each token.
    line_breaks: Vec<bool>,
    pos: usize,
    depth: usize,
    /// Loops around the statement being parsed, within its function.
    loops: usize,
    /// Switches around the statement being parsed, within its function.
    switches: usize,
}

impl Parser {
    fn peek(&self) -> &TokenKind {
        self.tokens.get(self.pos).unwrap_or(&TokenKind::Eof)
    }

    fn peek_at(&self, offset: usize) -> &TokenKind {
        self.tokens
            .get(self.pos.saturating_add(offset))
            .unwrap_or(&TokenKind::Eof)
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek(), TokenKind::Eof)
    }

    /// Whether a line ends before the token at the cursor.
    fn line_break_before(&self) -> bool {
        self.line_breaks.get(self.pos).copied().unwrap_or(true)
    }

    /// Ends a statement: at its semicolon, or where JavaScript puts one in,
    /// before a `}`, the end of the script or a token on a new line. Any
    /// other token is one V8 did not expect.
    fn end_statement(&mut self) -> Result<(), SandboxError> {
        if self.eat(&TokenKind::Semi)
            || matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof)
            || self.line_break_before()
        {
            return Ok(());
        }
        Err(self.peek().unexpected())
    }

    fn bump(&mut self) -> TokenKind {
        let tok = self.peek().clone();
        self.pos = (self.pos + 1).min(self.tokens.len());
        tok
    }

    fn eat(&mut self, expected: &TokenKind) -> bool {
        if self.peek() == expected {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: &TokenKind) -> Result<(), SandboxError> {
        if self.eat(expected) {
            Ok(())
        } else {
            Err(self.peek().unexpected())
        }
    }

    fn enter_depth(&mut self) -> Result<(), SandboxError> {
        if self.depth >= MAX_PARSE_DEPTH {
            return Err(SandboxError::SyntaxError(format!(
                "Expression nesting exceeds maximum depth ({MAX_PARSE_DEPTH})"
            )));
        }
        self.depth += 1;
        Ok(())
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn expect_ident(&mut self) -> Result<String, SandboxError> {
        match self.bump() {
            TokenKind::Ident(s) => Ok(s),
            other => Err(other.unexpected()),
        }
    }

    /// A property's name: a name, a string, a number as it prints, or any
    /// reserved word.
    fn parse_property_name(&mut self) -> Result<String, SandboxError> {
        match self.bump() {
            TokenKind::Ident(s) | TokenKind::String(s) => Ok(s),
            TokenKind::Number(n) => Ok(number_to_js_string(n)),
            other => other
                .keyword()
                .map(str::to_string)
                .ok_or_else(|| other.unexpected()),
        }
    }

    fn parse_stmt(&mut self) -> Result<Stmt, SandboxError> {
        self.enter_depth()?;
        let res = self.parse_stmt_inner();
        self.leave_depth();
        res
    }

    fn parse_stmt_inner(&mut self) -> Result<Stmt, SandboxError> {
        match self.peek() {
            TokenKind::Const | TokenKind::Let | TokenKind::Var => self.parse_var_decl(true),
            TokenKind::Async if matches!(self.peek_at(1), TokenKind::Function) => {
                self.bump();
                self.parse_fn_decl()
            }
            TokenKind::Function => self.parse_fn_decl(),
            TokenKind::LBrace => Ok(Stmt::Block(self.parse_block()?)),
            TokenKind::If => self.parse_if(),
            TokenKind::While => self.parse_while(),
            TokenKind::For => self.parse_for(),
            TokenKind::Switch => self.parse_switch(),
            TokenKind::Try => self.parse_try(),
            // `return` on a line of its own returns nothing.
            TokenKind::Return => {
                self.bump();
                let expr = if matches!(
                    self.peek(),
                    TokenKind::Semi | TokenKind::RBrace | TokenKind::Eof
                ) || self.line_break_before()
                {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                self.end_statement()?;
                Ok(Stmt::Return(expr))
            }
            TokenKind::Throw => {
                self.bump();
                if self.line_break_before() {
                    return Err(SandboxError::SyntaxError(
                        "Illegal newline after throw".to_string(),
                    ));
                }
                let expr = self.parse_expr()?;
                self.end_statement()?;
                Ok(Stmt::Throw(expr))
            }
            // V8's messages, which it gives before running anything.
            TokenKind::Break if self.loops == 0 && self.switches == 0 => Err(
                SandboxError::SyntaxError("Illegal break statement".to_string()),
            ),
            TokenKind::Continue if self.loops == 0 => Err(SandboxError::SyntaxError(
                "Illegal continue statement: no surrounding iteration statement".to_string(),
            )),
            TokenKind::Break => {
                self.bump();
                self.end_statement()?;
                Ok(Stmt::Break)
            }
            TokenKind::Continue => {
                self.bump();
                self.end_statement()?;
                Ok(Stmt::Continue)
            }
            _ => {
                let expr = self.parse_expr()?;
                self.end_statement()?;
                Ok(Stmt::Expr(expr))
            }
        }
    }

    /// `const`, `let` or `var` and its declarations, ended as a statement is
    /// unless a `for` loop's head holds it (`end`).
    fn parse_var_decl(&mut self, end: bool) -> Result<Stmt, SandboxError> {
        let constant = self.bump() == TokenKind::Const;
        let mut declarations = Vec::new();
        loop {
            let pattern = self.parse_binding_pattern()?;
            let init = if self.eat(&TokenKind::Eq) {
                Some(self.parse_assignment()?)
            } else if !matches!(pattern, BindingPattern::Ident(_)) {
                return Err(SandboxError::SyntaxError(
                    "Missing initializer in destructuring declaration".to_string(),
                ));
            } else if constant {
                return Err(SandboxError::SyntaxError(
                    "Missing initializer in const declaration".to_string(),
                ));
            } else {
                None
            };
            declarations.push(Stmt::VarDecl { pattern, init });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        if end {
            self.end_statement()?;
        }
        Ok(match declarations.pop() {
            Some(only) if declarations.is_empty() => only,
            last => {
                declarations.extend(last);
                Stmt::Declarations(declarations)
            }
        })
    }

    /// What a declaration binds: a name, `{ key: name, ... }` or
    /// `[name, ...]`.
    fn parse_binding_pattern(&mut self) -> Result<BindingPattern, SandboxError> {
        Ok(match self.peek() {
            TokenKind::LBrace => {
                self.bump();
                let mut pairs = Vec::new();
                while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
                    let key = self.parse_property_name()?;
                    let alias = if self.eat(&TokenKind::Colon) {
                        self.expect_ident()?
                    } else {
                        key.clone()
                    };
                    pairs.push((key, alias));
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBrace)?;
                BindingPattern::Object(pairs)
            }
            TokenKind::LBracket => {
                self.bump();
                let mut names = Vec::new();
                while !matches!(self.peek(), TokenKind::RBracket | TokenKind::Eof) {
                    names.push(self.expect_ident()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket)?;
                BindingPattern::Array(names)
            }
            _ => BindingPattern::Ident(self.expect_ident()?),
        })
    }

    /// A function's parameters; an arrow function's (`arrow`) are refused as
    /// V8 refuses a literal among them.
    fn parse_params(&mut self, arrow: bool) -> Result<Vec<(String, Option<Expr>)>, SandboxError> {
        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
            let name = match self.bump() {
                TokenKind::Ident(name) => name,
                TokenKind::Number(_)
                | TokenKind::String(_)
                | TokenKind::True
                | TokenKind::False
                | TokenKind::Null
                    if arrow =>
                {
                    return Err(SandboxError::SyntaxError(
                        "Invalid destructuring assignment target".to_string(),
                    ));
                }
                other => return Err(other.unexpected()),
            };
            let default = if self.eat(&TokenKind::Eq) {
                Some(self.parse_assignment()?)
            } else {
                None
            };
            params.push((name, default));
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        Ok(params)
    }

    fn parse_fn_decl(&mut self) -> Result<Stmt, SandboxError> {
        self.expect(&TokenKind::Function)?;
        if self.peek() == &TokenKind::LParen {
            return Err(SandboxError::SyntaxError(
                "Function statements require a function name".to_string(),
            ));
        }
        let name = self.expect_ident()?;
        let params = self.parse_params(false)?;
        let body = self.parse_function_body(Self::parse_block)?;
        Ok(Stmt::FnDecl {
            name,
            params: Arc::new(params),
            body: Arc::new(body),
        })
    }

    /// A loop's body, where `break` and `continue` are legal.
    fn parse_loop_body(&mut self) -> Result<Stmt, SandboxError> {
        self.loops += 1;
        let body = self.parse_stmt();
        self.loops -= 1;
        body
    }

    /// A function's body, which loops and switches around the function do
    /// not reach into.
    fn parse_function_body(
        &mut self,
        parse: fn(&mut Self) -> Result<Vec<Stmt>, SandboxError>,
    ) -> Result<Vec<Stmt>, SandboxError> {
        let outer = (
            std::mem::take(&mut self.loops),
            std::mem::take(&mut self.switches),
        );
        let body = parse(self);
        (self.loops, self.switches) = outer;
        body
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, SandboxError> {
        self.expect(&TokenKind::LBrace)?;
        let mut stmts = Vec::new();
        while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
            if self.eat(&TokenKind::Semi) {
                continue;
            }
            stmts.push(self.parse_stmt()?);
        }
        self.expect(&TokenKind::RBrace)?;
        Ok(stmts)
    }

    fn parse_if(&mut self) -> Result<Stmt, SandboxError> {
        self.expect(&TokenKind::If)?;
        self.expect(&TokenKind::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&TokenKind::RParen)?;
        let then_branch = Box::new(self.parse_stmt()?);
        let else_branch = if self.eat(&TokenKind::Else) {
            Some(Box::new(self.parse_stmt()?))
        } else {
            None
        };
        Ok(Stmt::If {
            cond,
            then_branch,
            else_branch,
        })
    }

    fn parse_while(&mut self) -> Result<Stmt, SandboxError> {
        self.expect(&TokenKind::While)?;
        self.expect(&TokenKind::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&TokenKind::RParen)?;
        let body = Box::new(self.parse_loop_body()?);
        Ok(Stmt::While { cond, body })
    }

    /// The rest of `for (const <binding> of/in target) body`, from `of` or
    /// `in` on.
    fn parse_for_iteration(&mut self, binding: BindingPattern) -> Result<Stmt, SandboxError> {
        let is_of = matches!(self.bump(), TokenKind::Of);
        let target = if is_of {
            self.parse_assignment()?
        } else {
            self.parse_expr()?
        };
        self.expect(&TokenKind::RParen)?;
        let body = Box::new(self.parse_loop_body()?);
        Ok(Stmt::ForIter {
            binding,
            is_of,
            target,
            body,
        })
    }

    fn parse_for(&mut self) -> Result<Stmt, SandboxError> {
        self.expect(&TokenKind::For)?;
        self.expect(&TokenKind::LParen)?;

        // `for (const/let/var <name or pattern> of/in target)`; anything else
        // is read again as the start of a three-part loop.
        if matches!(
            self.peek(),
            TokenKind::Const | TokenKind::Let | TokenKind::Var
        ) {
            let start = self.pos;
            self.bump();
            let binding = self.parse_binding_pattern().ok();
            let iterates = matches!(self.peek(), TokenKind::Of | TokenKind::In);
            if let (Some(binding), true) = (binding, iterates) {
                return self.parse_for_iteration(binding);
            }
            self.pos = start;
        }

        let init = if self.eat(&TokenKind::Semi) {
            None
        } else if matches!(
            self.peek(),
            TokenKind::Const | TokenKind::Let | TokenKind::Var
        ) {
            let decl = self.parse_var_decl(false)?;
            self.expect(&TokenKind::Semi)?;
            Some(Box::new(decl))
        } else {
            let expr = self.parse_expr()?;
            self.expect(&TokenKind::Semi)?;
            Some(Box::new(Stmt::Expr(expr)))
        };

        let cond = if self.eat(&TokenKind::Semi) {
            None
        } else {
            let c = self.parse_expr()?;
            self.expect(&TokenKind::Semi)?;
            Some(c)
        };

        let update = if self.eat(&TokenKind::RParen) {
            None
        } else {
            let u = self.parse_expr()?;
            self.expect(&TokenKind::RParen)?;
            Some(u)
        };

        let body = Box::new(self.parse_loop_body()?);
        Ok(Stmt::For {
            init,
            cond,
            update,
            body,
        })
    }

    fn parse_switch(&mut self) -> Result<Stmt, SandboxError> {
        self.expect(&TokenKind::Switch)?;
        self.expect(&TokenKind::LParen)?;
        let discriminant = self.parse_expr()?;
        self.expect(&TokenKind::RParen)?;
        self.expect(&TokenKind::LBrace)?;
        let mut cases = Vec::new();
        self.switches += 1;
        while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
            let test = if self.eat(&TokenKind::Case) {
                let expr = self.parse_expr()?;
                self.expect(&TokenKind::Colon)?;
                Some(expr)
            } else if self.eat(&TokenKind::Default) {
                self.expect(&TokenKind::Colon)?;
                None
            } else {
                return Err(self.peek().unexpected());
            };
            let mut body = Vec::new();
            while !matches!(
                self.peek(),
                TokenKind::Case | TokenKind::Default | TokenKind::RBrace | TokenKind::Eof
            ) {
                if self.eat(&TokenKind::Semi) {
                    continue;
                }
                body.push(self.parse_stmt()?);
            }
            cases.push(SwitchCase { test, body });
        }
        self.switches -= 1;
        self.expect(&TokenKind::RBrace)?;
        Ok(Stmt::Switch {
            discriminant,
            cases,
        })
    }

    fn parse_try(&mut self) -> Result<Stmt, SandboxError> {
        self.expect(&TokenKind::Try)?;
        let try_block = self.parse_block()?;
        let catch_clause = if self.eat(&TokenKind::Catch) {
            let binding = if self.eat(&TokenKind::LParen) {
                let name = self.expect_ident()?;
                self.expect(&TokenKind::RParen)?;
                Some(name)
            } else {
                None
            };
            let body = self.parse_block()?;
            Some((binding, body))
        } else {
            None
        };
        let finally_block = if self.eat(&TokenKind::Finally) {
            Some(self.parse_block()?)
        } else {
            None
        };
        Ok(Stmt::Try {
            try_block,
            catch_clause,
            finally_block,
        })
    }

    /// An expression, commas and all: `a, b` is `b`, once `a` is done.
    fn parse_expr(&mut self) -> Result<Expr, SandboxError> {
        let first = self.parse_assignment()?;
        if self.peek() != &TokenKind::Comma {
            return Ok(first);
        }
        let mut exprs = vec![first];
        while self.eat(&TokenKind::Comma) {
            exprs.push(self.parse_assignment()?);
        }
        Ok(Expr::Sequence(exprs))
    }

    fn parse_assignment(&mut self) -> Result<Expr, SandboxError> {
        self.enter_depth()?;
        let res = self.parse_assignment_inner();
        self.leave_depth();
        res
    }

    fn parse_assignment_inner(&mut self) -> Result<Expr, SandboxError> {
        if let Some(arrow) = self.try_parse_arrow_fn()? {
            return Ok(arrow);
        }

        let left = self.parse_ternary()?;
        let op = match self.peek() {
            TokenKind::Eq => Some(AssignOp::Assign),
            TokenKind::PlusEq => Some(AssignOp::AddAssign),
            TokenKind::MinusEq => Some(AssignOp::SubAssign),
            TokenKind::StarEq => Some(AssignOp::MulAssign),
            TokenKind::SlashEq => Some(AssignOp::DivAssign),
            TokenKind::PercentEq => Some(AssignOp::ModAssign),
            TokenKind::QuestionQuestionEq => Some(AssignOp::NullishAssign),
            TokenKind::PipePipeEq => Some(AssignOp::OrAssign),
            TokenKind::AmpAmpEq => Some(AssignOp::AndAssign),
            _ => None,
        };
        if let Some(op) = op {
            if place_of(&left).is_none() {
                return Err(invalid_assignment_target());
            }
            self.bump();
            let value = self.parse_assignment()?;
            return Ok(Expr::Assign {
                target: Box::new(left),
                op,
                value: Box::new(value),
            });
        }
        Ok(left)
    }

    fn try_parse_arrow_fn(&mut self) -> Result<Option<Expr>, SandboxError> {
        let saved = self.pos;
        let _is_async = self.eat(&TokenKind::Async);

        // Single identifier arrow: `x => ...`
        if matches!(self.peek(), TokenKind::Ident(_)) && matches!(self.peek_at(1), TokenKind::Arrow)
        {
            let name = self.expect_ident()?;
            self.bump(); // =>
            let body = self.parse_function_body(Self::parse_arrow_body)?;
            return Ok(Some(Expr::Function {
                params: Arc::new(vec![(name, None)]),
                body: Arc::new(body),
            }));
        }

        // Parenthesized params arrow: `(a, b = 1) => ...`
        if matches!(self.peek(), TokenKind::LParen) && self.paren_opens_arrow_params() {
            let params = self.parse_params(true)?;
            self.expect(&TokenKind::Arrow)?;
            let body = self.parse_function_body(Self::parse_arrow_body)?;
            return Ok(Some(Expr::Function {
                params: Arc::new(params),
                body: Arc::new(body),
            }));
        }

        self.pos = saved;
        Ok(None)
    }

    /// Whether the `(` at the cursor opens an arrow function's parameters:
    /// whether `=>` follows its matching `)`. Decided by scanning the tokens,
    /// never by parsing the parameters and backtracking when no `=>` follows:
    /// that parsed every `(a = (a = ...))` level twice, so time doubled with
    /// each level, before the script's deadline had even started.
    fn paren_opens_arrow_params(&self) -> bool {
        let mut depth = 0usize;
        let mut offset = 0usize;
        loop {
            match self.peek_at(offset) {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return matches!(self.peek_at(offset + 1), TokenKind::Arrow);
                    }
                }
                TokenKind::Eof => return false,
                _ => {}
            }
            offset += 1;
        }
    }

    fn parse_arrow_body(&mut self) -> Result<Vec<Stmt>, SandboxError> {
        if matches!(self.peek(), TokenKind::LBrace) {
            self.parse_block()
        } else {
            let expr = self.parse_assignment()?;
            Ok(vec![Stmt::Return(Some(expr))])
        }
    }

    fn parse_ternary(&mut self) -> Result<Expr, SandboxError> {
        let cond = self.parse_binary_prec(1)?;
        if self.eat(&TokenKind::Question) {
            let then_expr = self.parse_assignment()?;
            self.expect(&TokenKind::Colon)?;
            let else_expr = self.parse_assignment()?;
            return Ok(Expr::Ternary {
                cond: Box::new(cond),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            });
        }
        Ok(cond)
    }

    fn peek_binary_op(&self) -> Option<(BinOp, u8, bool)> {
        // Returns (op, precedence, is_right_associative)
        match self.peek() {
            TokenKind::QuestionQuestion => Some((BinOp::Nullish, 1, false)),
            TokenKind::PipePipe => Some((BinOp::Or, 2, false)),
            TokenKind::AmpAmp => Some((BinOp::And, 3, false)),
            TokenKind::Pipe => Some((BinOp::BitOr, 4, false)),
            TokenKind::Caret => Some((BinOp::BitXor, 5, false)),
            TokenKind::Amp => Some((BinOp::BitAnd, 6, false)),
            TokenKind::EqEqEq => Some((BinOp::StrictEq, 7, false)),
            TokenKind::BangEqEq => Some((BinOp::StrictNe, 7, false)),
            TokenKind::EqEq => Some((BinOp::LooseEq, 7, false)),
            TokenKind::BangEq => Some((BinOp::LooseNe, 7, false)),
            TokenKind::Lt => Some((BinOp::Lt, 8, false)),
            TokenKind::Le => Some((BinOp::Le, 8, false)),
            TokenKind::Gt => Some((BinOp::Gt, 8, false)),
            TokenKind::Ge => Some((BinOp::Ge, 8, false)),
            TokenKind::In => Some((BinOp::In, 8, false)),
            TokenKind::Shl => Some((BinOp::Shl, 9, false)),
            TokenKind::Shr => Some((BinOp::Shr, 9, false)),
            TokenKind::Plus => Some((BinOp::Add, 10, false)),
            TokenKind::Minus => Some((BinOp::Sub, 10, false)),
            TokenKind::Star => Some((BinOp::Mul, 11, false)),
            TokenKind::Slash => Some((BinOp::Div, 11, false)),
            TokenKind::Percent => Some((BinOp::Mod, 11, false)),
            TokenKind::StarStar => Some((BinOp::Pow, 12, true)),
            _ => None,
        }
    }

    fn parse_binary_prec(&mut self, min_prec: u8) -> Result<Expr, SandboxError> {
        self.enter_depth()?;
        let res = self.parse_binary_prec_inner(min_prec);
        self.leave_depth();
        res
    }

    fn parse_binary_prec_inner(&mut self, min_prec: u8) -> Result<Expr, SandboxError> {
        let mut left = self.parse_unary()?;
        while let Some((op, prec, right_assoc)) = self.peek_binary_op() {
            if prec < min_prec {
                break;
            }
            self.bump();
            let next_min = if right_assoc { prec } else { prec + 1 };
            let right = self.parse_binary_prec(next_min)?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, SandboxError> {
        self.enter_depth()?;
        let res = self.parse_unary_inner();
        self.leave_depth();
        res
    }

    fn parse_unary_inner(&mut self) -> Result<Expr, SandboxError> {
        match self.peek() {
            TokenKind::Await => {
                self.bump();
                Ok(Expr::Await(Box::new(self.parse_unary()?)))
            }
            TokenKind::Bang => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            TokenKind::Minus => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            TokenKind::Plus => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Plus,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            TokenKind::TypeOf => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::TypeOf,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            TokenKind::Void => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Void,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            TokenKind::PlusPlus | TokenKind::MinusMinus => {
                let increment = self.bump() == TokenKind::PlusPlus;
                let target = self.parse_unary()?;
                if place_of(&target).is_none() {
                    return Err(SandboxError::SyntaxError(
                        "Invalid left-hand side expression in prefix operation".to_string(),
                    ));
                }
                Ok(Expr::Update {
                    target: Box::new(target),
                    increment,
                    prefix: true,
                })
            }
            TokenKind::New => {
                self.bump();
                let mut callee = self.parse_primary()?;
                while self.eat(&TokenKind::Dot) {
                    let property = self.parse_property_name()?;
                    callee = Expr::Member {
                        object: Box::new(callee),
                        property,
                        optional: false,
                    };
                }
                let args = if matches!(self.peek(), TokenKind::LParen) {
                    self.parse_call_args()?
                } else {
                    Vec::new()
                };
                self.parse_postfix(Expr::New {
                    callee: Box::new(callee),
                    args,
                })
            }
            _ => {
                let primary = self.parse_primary()?;
                self.parse_postfix(primary)
            }
        }
    }

    /// The property reads, calls and `++`/`--` that follow `expr`.
    fn parse_postfix(&mut self, mut expr: Expr) -> Result<Expr, SandboxError> {
        loop {
            match self.peek() {
                TokenKind::Dot => {
                    self.bump();
                    let property = self.parse_property_name()?;
                    expr = Expr::Member {
                        object: Box::new(expr),
                        property,
                        optional: false,
                    };
                }
                TokenKind::QuestionDot => {
                    self.bump();
                    if self.eat(&TokenKind::LBracket) {
                        let index = self.parse_expr()?;
                        self.expect(&TokenKind::RBracket)?;
                        expr = Expr::Index {
                            object: Box::new(expr),
                            index: Box::new(index),
                            optional: true,
                        };
                    } else if matches!(self.peek(), TokenKind::LParen) {
                        let args = self.parse_call_args()?;
                        expr = Expr::Call {
                            callee: Box::new(expr),
                            args,
                            optional: true,
                        };
                    } else {
                        let property = self.parse_property_name()?;
                        expr = Expr::Member {
                            object: Box::new(expr),
                            property,
                            optional: true,
                        };
                    }
                }
                TokenKind::LBracket => {
                    self.bump();
                    let index = self.parse_expr()?;
                    self.expect(&TokenKind::RBracket)?;
                    expr = Expr::Index {
                        object: Box::new(expr),
                        index: Box::new(index),
                        optional: false,
                    };
                }
                TokenKind::LParen => {
                    let args = self.parse_call_args()?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                        optional: false,
                    };
                }
                // `a` then `++b` on the next line are two statements.
                TokenKind::PlusPlus | TokenKind::MinusMinus if !self.line_break_before() => {
                    if place_of(&expr).is_none() {
                        return Err(SandboxError::SyntaxError(
                            "Invalid left-hand side expression in postfix operation".to_string(),
                        ));
                    }
                    let increment = self.bump() == TokenKind::PlusPlus;
                    expr = Expr::Update {
                        target: Box::new(expr),
                        increment,
                        prefix: false,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_call_args(&mut self) -> Result<Vec<ArrayItem>, SandboxError> {
        self.expect(&TokenKind::LParen)?;
        let mut args = Vec::new();
        while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
            if self.eat(&TokenKind::Spread) {
                args.push(ArrayItem::Spread(self.parse_assignment()?));
            } else {
                args.push(ArrayItem::Item(self.parse_assignment()?));
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        if !self.eat(&TokenKind::RParen) {
            return Err(SandboxError::SyntaxError(
                "missing ) after argument list".to_string(),
            ));
        }
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<Expr, SandboxError> {
        match self.bump() {
            TokenKind::Undefined => Ok(Expr::Undefined),
            TokenKind::Null => Ok(Expr::Null),
            TokenKind::True => Ok(Expr::Bool(true)),
            TokenKind::False => Ok(Expr::Bool(false)),
            TokenKind::Number(n) => Ok(Expr::Number(n)),
            TokenKind::String(s) => Ok(Expr::String(s)),
            TokenKind::Ident(s) => Ok(Expr::Ident(s)),
            TokenKind::Template(raw_parts) => {
                let mut parts = Vec::new();
                for (text, expr_opt) in raw_parts {
                    if !text.is_empty() {
                        parts.push(TemplatePart::Text(text));
                    }
                    if let Some(expr_src) = expr_opt {
                        parts.push(TemplatePart::Expr(parse_expr_str(&expr_src, self.depth)?));
                    }
                }
                Ok(Expr::Template(parts))
            }
            TokenKind::LParen => {
                let expr = self.parse_expr()?;
                self.expect(&TokenKind::RParen)?;
                Ok(expr)
            }
            TokenKind::LBracket => {
                let mut items = Vec::new();
                while !matches!(self.peek(), TokenKind::RBracket | TokenKind::Eof) {
                    if self.eat(&TokenKind::Spread) {
                        items.push(ArrayItem::Spread(self.parse_assignment()?));
                    } else {
                        items.push(ArrayItem::Item(self.parse_assignment()?));
                    }
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket)?;
                Ok(Expr::Array(items))
            }
            TokenKind::LBrace => {
                let mut entries = Vec::new();
                while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
                    if self.eat(&TokenKind::Spread) {
                        entries.push(ObjEntry::Spread(self.parse_assignment()?));
                    } else {
                        let key = self.parse_property_name()?;
                        let value = if self.eat(&TokenKind::Colon) {
                            self.parse_assignment()?
                        } else {
                            Expr::Ident(key.clone())
                        };
                        entries.push(ObjEntry::Prop(key, value));
                    }
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBrace)?;
                Ok(Expr::Object(entries))
            }
            TokenKind::Async if matches!(self.peek(), TokenKind::Function) => {
                self.bump();
                if matches!(self.peek(), TokenKind::Ident(_)) {
                    self.bump();
                }
                let params = self.parse_params(false)?;
                let body = self.parse_function_body(Self::parse_block)?;
                Ok(Expr::Function {
                    params: Arc::new(params),
                    body: Arc::new(body),
                })
            }
            TokenKind::Function => {
                if matches!(self.peek(), TokenKind::Ident(_)) {
                    self.bump();
                }
                let params = self.parse_params(false)?;
                let body = self.parse_function_body(Self::parse_block)?;
                Ok(Expr::Function {
                    params: Arc::new(params),
                    body: Arc::new(body),
                })
            }
            other => Err(other.unexpected()),
        }
    }
}

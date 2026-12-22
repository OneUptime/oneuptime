//! Recursive-descent parser with strict nesting-depth enforcement (`MAX_PARSE_DEPTH`).

use crate::error::SandboxError;
use crate::js::ast::{
    ArrayItem, ArrayPatternItem, AssignOp, BinOp, BindingPattern, ClassDef, ClassField,
    ClassMember, Expr, FnDef, MemberKind, ObjEntry, ObjectPatternItem, Param, Stmt, SwitchCase,
    TemplatePart, UnaryOp, VarKind,
};
use crate::js::eval::{invalid_assignment_target, is_valid_assignment_target};
use crate::js::lexer::{tokenize, TokenKind, Tokens};
use crate::js::value::number_to_js_string;
use std::sync::Arc;

/// Maximum nesting depth the parser accepts.
pub const MAX_PARSE_DEPTH: usize = 256;

/// Parses ECMAScript source text into a sequence of statements.
pub fn parse_program(source: &str) -> Result<Vec<Stmt>, SandboxError> {
    let Tokens {
        kinds,
        line_breaks,
        spans,
    } = tokenize(source)?;
    let mut parser = Parser {
        source,
        tokens: kinds,
        line_breaks,
        spans,
        pos: 0,
        depth: 0,
        loops: 0,
        switches: 0,
        labels: Vec::new(),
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

/// Parses a `new Function(arg1, ..., body)` parameter list string into `Vec<Param>`.
pub fn parse_param_list_str(params_src: &str) -> Result<Vec<Param>, SandboxError> {
    let wrapped = format!("({params_src})");
    let Tokens {
        kinds,
        line_breaks,
        spans,
    } = tokenize(&wrapped)?;
    let mut parser = Parser {
        source: &wrapped,
        tokens: kinds,
        line_breaks,
        spans,
        pos: 0,
        depth: 0,
        loops: 0,
        switches: 0,
        labels: Vec::new(),
    };
    let params = parser.parse_params(false)?;
    if !parser.at_eof() {
        return Err(parser.peek().unexpected());
    }
    Ok(params)
}

/// Parses a template literal's `${...}` source at the nesting depth of the
/// template it is in, so nested templates count towards `MAX_PARSE_DEPTH`.
fn parse_expr_str(source: &str, depth: usize) -> Result<Expr, SandboxError> {
    let Tokens {
        kinds,
        line_breaks,
        spans,
    } = tokenize(source)?;
    let mut parser = Parser {
        source,
        tokens: kinds,
        line_breaks,
        spans,
        pos: 0,
        depth,
        loops: 0,
        switches: 0,
        labels: Vec::new(),
    };
    let expr = parser.parse_expr()?;
    if !parser.at_eof() {
        return Err(SandboxError::SyntaxError(
            "Missing } in template expression".to_string(),
        ));
    }
    Ok(expr)
}

struct Parser<'a> {
    source: &'a str,
    tokens: Vec<TokenKind>,
    line_breaks: Vec<bool>,
    spans: Vec<(usize, usize)>,
    pos: usize,
    depth: usize,
    loops: usize,
    switches: usize,
    labels: Vec<String>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &TokenKind {
        self.tokens.get(self.pos).unwrap_or(&TokenKind::Eof)
    }

    fn peek_at(&self, offset: usize) -> &TokenKind {
        self.tokens
            .get(self.pos.saturating_add(offset))
            .unwrap_or(&TokenKind::Eof)
    }

    fn start_byte(&self, token_index: usize) -> usize {
        self.spans
            .get(token_index)
            .map_or(self.source.len(), |&(s, _)| s)
    }

    fn prev_end_byte(&self) -> usize {
        self.pos
            .checked_sub(1)
            .and_then(|idx| self.spans.get(idx))
            .map_or(0, |&(_, e)| e)
    }

    fn slice_source(&self, start_token: usize) -> Option<Arc<String>> {
        let start = self.start_byte(start_token);
        let end = self.prev_end_byte();
        self.source.get(start..end).map(|s| Arc::new(s.to_string()))
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek(), TokenKind::Eof)
    }

    fn line_break_before(&self) -> bool {
        self.line_breaks.get(self.pos).copied().unwrap_or(true)
    }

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
            // Contextual words permitted as identifiers in sloppy JS
            TokenKind::Of => Ok("of".to_string()),
            TokenKind::Async => Ok("async".to_string()),
            other => Err(other.unexpected()),
        }
    }

    fn parse_property_name(&mut self) -> Result<String, SandboxError> {
        match self.bump() {
            TokenKind::Ident(s) | TokenKind::PrivateIdent(s) | TokenKind::String(s) => Ok(s),
            TokenKind::Number(n) => Ok(number_to_js_string(n)),
            TokenKind::BigInt(n) => Ok(n.to_string()),
            other => other
                .keyword()
                .map(str::to_string)
                .ok_or_else(|| other.unexpected()),
        }
    }

    fn is_contextual_ident(&self, word: &str) -> bool {
        matches!(self.peek(), TokenKind::Ident(s) if s == word)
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
                let start = self.pos;
                self.bump();
                self.parse_fn_decl(true, start)
            }
            TokenKind::Function => {
                let start = self.pos;
                self.parse_fn_decl(false, start)
            }
            TokenKind::Class => {
                let class_def = self.parse_class(true)?;
                Ok(Stmt::ClassDecl(class_def))
            }
            TokenKind::LBrace => Ok(Stmt::Block(self.parse_block()?)),
            TokenKind::If => self.parse_if(),
            TokenKind::While => self.parse_while(),
            TokenKind::Do => self.parse_do_while(),
            TokenKind::For => self.parse_for(),
            TokenKind::Switch => self.parse_switch(),
            TokenKind::Try => self.parse_try(),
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
            TokenKind::Break => {
                self.bump();
                let label = if !self.line_break_before()
                    && matches!(
                        self.peek(),
                        TokenKind::Ident(_) | TokenKind::Of | TokenKind::Async
                    ) {
                    Some(self.expect_ident()?)
                } else {
                    None
                };
                if let Some(ref lbl) = label {
                    if !self.labels.iter().any(|l| l == lbl) {
                        return Err(SandboxError::SyntaxError(format!(
                            "Undefined label '{lbl}'"
                        )));
                    }
                } else if self.loops == 0 && self.switches == 0 {
                    return Err(SandboxError::SyntaxError(
                        "Illegal break statement".to_string(),
                    ));
                }
                self.end_statement()?;
                Ok(Stmt::Break(label))
            }
            TokenKind::Continue => {
                self.bump();
                let label = if !self.line_break_before()
                    && matches!(
                        self.peek(),
                        TokenKind::Ident(_) | TokenKind::Of | TokenKind::Async
                    ) {
                    Some(self.expect_ident()?)
                } else {
                    None
                };
                if let Some(ref lbl) = label {
                    if !self.labels.iter().any(|l| l == lbl) {
                        return Err(SandboxError::SyntaxError(format!(
                            "Undefined label '{lbl}'"
                        )));
                    }
                } else if self.loops == 0 {
                    return Err(SandboxError::SyntaxError(
                        "Illegal continue statement: no surrounding iteration statement"
                            .to_string(),
                    ));
                }
                self.end_statement()?;
                Ok(Stmt::Continue(label))
            }
            TokenKind::Ident(_) | TokenKind::Of | TokenKind::Async
                if matches!(self.peek_at(1), TokenKind::Colon) =>
            {
                let label = self.expect_ident()?;
                self.bump(); // :
                self.labels.push(label.clone());
                let body = self.parse_stmt();
                self.labels.pop();
                Ok(Stmt::Labeled {
                    label,
                    body: Box::new(body?),
                })
            }
            _ => {
                let expr = self.parse_expr()?;
                self.end_statement()?;
                Ok(Stmt::Expr(expr))
            }
        }
    }

    fn parse_var_decl(&mut self, end: bool) -> Result<Stmt, SandboxError> {
        let kind = match self.bump() {
            TokenKind::Const => VarKind::Const,
            TokenKind::Let => VarKind::Let,
            _ => VarKind::Var,
        };
        let mut declarations = Vec::new();
        loop {
            let pattern = self.parse_binding_pattern()?;
            let init = if self.eat(&TokenKind::Eq) {
                Some(self.parse_assignment()?)
            } else if !matches!(pattern, BindingPattern::Ident(_)) {
                return Err(SandboxError::SyntaxError(
                    "Missing initializer in destructuring declaration".to_string(),
                ));
            } else if kind == VarKind::Const {
                return Err(SandboxError::SyntaxError(
                    "Missing initializer in const declaration".to_string(),
                ));
            } else {
                None
            };
            declarations.push(Stmt::VarDecl {
                kind,
                pattern,
                init,
            });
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

    fn parse_binding_pattern(&mut self) -> Result<BindingPattern, SandboxError> {
        self.parse_pattern(false)
    }

    fn parse_assignment_pattern(&mut self) -> Result<BindingPattern, SandboxError> {
        self.parse_pattern(true)
    }

    fn parse_pattern(&mut self, allow_targets: bool) -> Result<BindingPattern, SandboxError> {
        self.enter_depth()?;
        let res = self.parse_pattern_inner(allow_targets);
        self.leave_depth();
        res
    }

    fn parse_pattern_inner(&mut self, allow_targets: bool) -> Result<BindingPattern, SandboxError> {
        Ok(match self.peek() {
            TokenKind::LBrace => {
                self.bump();
                let mut items = Vec::new();
                while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
                    if self.eat(&TokenKind::Spread) {
                        let name = self.expect_ident()?;
                        items.push(ObjectPatternItem::Rest(name));
                        let _ = self.eat(&TokenKind::Comma);
                        break;
                    }
                    if self.eat(&TokenKind::LBracket) {
                        let key_expr = self.parse_expr()?;
                        self.expect(&TokenKind::RBracket)?;
                        self.expect(&TokenKind::Colon)?;
                        let pattern = self.parse_pattern(allow_targets)?;
                        let default = if self.eat(&TokenKind::Eq) {
                            Some(self.parse_assignment()?)
                        } else {
                            None
                        };
                        items.push(ObjectPatternItem::ComputedProp {
                            key_expr,
                            pattern,
                            default,
                        });
                    } else {
                        let key = self.parse_property_name()?;
                        let pattern = if self.eat(&TokenKind::Colon) {
                            self.parse_pattern(allow_targets)?
                        } else {
                            BindingPattern::Ident(key.clone())
                        };
                        let default = if self.eat(&TokenKind::Eq) {
                            Some(self.parse_assignment()?)
                        } else {
                            None
                        };
                        items.push(ObjectPatternItem::Prop {
                            key,
                            pattern,
                            default,
                        });
                    }
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBrace)?;
                BindingPattern::Object(items)
            }
            TokenKind::LBracket => {
                self.bump();
                let mut items = Vec::new();
                while !matches!(self.peek(), TokenKind::RBracket | TokenKind::Eof) {
                    if self.eat(&TokenKind::Comma) {
                        items.push(ArrayPatternItem::Hole);
                        continue;
                    }
                    if self.eat(&TokenKind::Spread) {
                        let pat = self.parse_pattern(allow_targets)?;
                        items.push(ArrayPatternItem::Rest(pat));
                        let _ = self.eat(&TokenKind::Comma);
                        break;
                    }
                    let pattern = self.parse_pattern(allow_targets)?;
                    let default = if self.eat(&TokenKind::Eq) {
                        Some(self.parse_assignment()?)
                    } else {
                        None
                    };
                    items.push(ArrayPatternItem::Item { pattern, default });
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket)?;
                BindingPattern::Array(items)
            }
            _ if allow_targets => {
                let primary = self.parse_primary()?;
                let target = self.parse_postfix(primary)?;
                match target {
                    Expr::Ident(name) => BindingPattern::Ident(name),
                    other if is_valid_assignment_target(&other) => {
                        BindingPattern::Target(Box::new(other))
                    }
                    _ => return Err(invalid_assignment_target()),
                }
            }
            _ => BindingPattern::Ident(self.expect_ident()?),
        })
    }

    fn parse_params(&mut self, arrow: bool) -> Result<Vec<Param>, SandboxError> {
        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        while !matches!(self.peek(), TokenKind::RParen | TokenKind::Eof) {
            let rest = self.eat(&TokenKind::Spread);
            let pattern = match self.peek() {
                TokenKind::LBrace | TokenKind::LBracket => self.parse_binding_pattern()?,
                TokenKind::Ident(_) | TokenKind::Of | TokenKind::Async => {
                    BindingPattern::Ident(self.expect_ident()?)
                }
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
            let default = if !rest && self.eat(&TokenKind::Eq) {
                Some(self.parse_assignment()?)
            } else {
                None
            };
            params.push(Param {
                pattern,
                default,
                rest,
            });
            if rest {
                let _ = self.eat(&TokenKind::Comma);
                break;
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen)?;
        Ok(params)
    }

    fn parse_fn_decl(&mut self, is_async: bool, start_token: usize) -> Result<Stmt, SandboxError> {
        self.expect(&TokenKind::Function)?;
        let is_generator = self.eat(&TokenKind::Star);
        if self.peek() == &TokenKind::LParen {
            return Err(SandboxError::SyntaxError(
                "Function statements require a function name".to_string(),
            ));
        }
        let name = self.expect_ident()?;
        let params = self.parse_params(false)?;
        let body = self.parse_function_body(Self::parse_block)?;
        let source = self.slice_source(start_token);
        Ok(Stmt::FnDecl {
            name: name.clone(),
            def: FnDef {
                name: Some(name),
                params: Arc::new(params),
                body: Arc::new(body),
                is_arrow: false,
                is_async,
                is_generator,
                source,
            },
        })
    }

    fn parse_class(&mut self, require_name: bool) -> Result<ClassDef, SandboxError> {
        let start_token = self.pos;
        self.expect(&TokenKind::Class)?;
        let name = if matches!(self.peek(), TokenKind::Ident(_)) {
            Some(self.expect_ident()?)
        } else if require_name {
            return Err(SandboxError::SyntaxError(
                "Class declarations require a class name".to_string(),
            ));
        } else {
            None
        };
        let super_class = if self.eat(&TokenKind::Extends) {
            Some(Box::new(self.parse_unary()?))
        } else {
            None
        };
        self.expect(&TokenKind::LBrace)?;
        let mut constructor = None;
        let mut members = Vec::new();
        let mut fields = Vec::new();
        let mut static_blocks = Vec::new();
        while !matches!(self.peek(), TokenKind::RBrace | TokenKind::Eof) {
            if self.eat(&TokenKind::Semi) {
                continue;
            }
            // Static initialization block: `static { ... }`
            if self.is_contextual_ident("static") && matches!(self.peek_at(1), TokenKind::LBrace) {
                self.bump();
                let block = self.parse_function_body(Self::parse_block)?;
                static_blocks.push(block);
                continue;
            }
            let member_start = self.pos;
            let is_static = self.is_contextual_ident("static")
                && !matches!(
                    self.peek_at(1),
                    TokenKind::LParen | TokenKind::Eq | TokenKind::Semi | TokenKind::RBrace
                );
            if is_static {
                self.bump();
            }
            let is_async = matches!(self.peek(), TokenKind::Async)
                && !matches!(
                    self.peek_at(1),
                    TokenKind::LParen | TokenKind::Eq | TokenKind::Semi | TokenKind::RBrace
                );
            if is_async {
                self.bump();
            }
            let is_generator = self.eat(&TokenKind::Star);
            let kind = if !is_async
                && !is_generator
                && self.is_contextual_ident("get")
                && !matches!(
                    self.peek_at(1),
                    TokenKind::LParen | TokenKind::Eq | TokenKind::Semi | TokenKind::RBrace
                ) {
                self.bump();
                MemberKind::Getter
            } else if !is_async
                && !is_generator
                && self.is_contextual_ident("set")
                && !matches!(
                    self.peek_at(1),
                    TokenKind::LParen | TokenKind::Eq | TokenKind::Semi | TokenKind::RBrace
                )
            {
                self.bump();
                MemberKind::Setter
            } else {
                MemberKind::Method
            };

            let (member_name, computed_key) = if self.eat(&TokenKind::LBracket) {
                let expr = self.parse_expr()?;
                self.expect(&TokenKind::RBracket)?;
                (String::new(), Some(expr))
            } else {
                (self.parse_property_name()?, None)
            };

            // Class field: `x;` or `x = expr;` or `[k] = expr;` or `#priv = expr;`
            if kind == MemberKind::Method
                && !is_async
                && !is_generator
                && !matches!(self.peek(), TokenKind::LParen)
            {
                let init = if self.eat(&TokenKind::Eq) {
                    Some(self.parse_assignment()?)
                } else {
                    None
                };
                self.end_statement()?;
                fields.push(ClassField {
                    name: member_name,
                    computed_key,
                    is_static,
                    init,
                });
                continue;
            }

            let params = self.parse_params(false)?;
            let body = self.parse_function_body(Self::parse_block)?;
            let fn_source = self.slice_source(member_start);
            let func = FnDef {
                name: (!member_name.is_empty()).then(|| member_name.clone()),
                params: Arc::new(params),
                body: Arc::new(body),
                is_arrow: false,
                is_async,
                is_generator,
                source: fn_source,
            };
            if !is_static
                && computed_key.is_none()
                && kind == MemberKind::Method
                && member_name == "constructor"
            {
                constructor = Some(func);
            } else {
                members.push(ClassMember {
                    name: member_name,
                    computed_key,
                    is_static,
                    kind,
                    func,
                });
            }
        }
        self.expect(&TokenKind::RBrace)?;
        let source = self.slice_source(start_token);
        Ok(ClassDef {
            name,
            super_class,
            constructor,
            members,
            fields,
            static_blocks,
            source,
        })
    }

    fn parse_loop_body(&mut self) -> Result<Stmt, SandboxError> {
        self.loops += 1;
        let body = self.parse_stmt();
        self.loops -= 1;
        body
    }

    fn parse_function_body(
        &mut self,
        parse: fn(&mut Self) -> Result<Vec<Stmt>, SandboxError>,
    ) -> Result<Vec<Stmt>, SandboxError> {
        let outer = (
            std::mem::take(&mut self.loops),
            std::mem::take(&mut self.switches),
            std::mem::take(&mut self.labels),
        );
        let body = parse(self);
        (self.loops, self.switches, self.labels) = outer;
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

    fn parse_do_while(&mut self) -> Result<Stmt, SandboxError> {
        self.expect(&TokenKind::Do)?;
        let body = Box::new(self.parse_loop_body()?);
        self.expect(&TokenKind::While)?;
        self.expect(&TokenKind::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&TokenKind::RParen)?;
        let _ = self.eat(&TokenKind::Semi);
        Ok(Stmt::DoWhile { body, cond })
    }

    fn parse_for_iteration(
        &mut self,
        binding_kind: Option<VarKind>,
        binding: BindingPattern,
        is_await: bool,
    ) -> Result<Stmt, SandboxError> {
        let is_of = matches!(self.bump(), TokenKind::Of);
        let target = if is_of {
            self.parse_assignment()?
        } else {
            self.parse_expr()?
        };
        self.expect(&TokenKind::RParen)?;
        let body = Box::new(self.parse_loop_body()?);
        Ok(Stmt::ForIter {
            binding_kind,
            binding,
            is_of,
            is_await,
            target,
            body,
        })
    }

    fn parse_for(&mut self) -> Result<Stmt, SandboxError> {
        self.expect(&TokenKind::For)?;
        let is_await = self.eat(&TokenKind::Await);
        self.expect(&TokenKind::LParen)?;

        // `for [await] (const/let/var <name or pattern> of/in target)`
        if matches!(
            self.peek(),
            TokenKind::Const | TokenKind::Let | TokenKind::Var
        ) {
            let start = self.pos;
            let kind = match self.bump() {
                TokenKind::Const => VarKind::Const,
                TokenKind::Let => VarKind::Let,
                _ => VarKind::Var,
            };
            let binding = self.parse_binding_pattern().ok();
            let iterates = matches!(self.peek(), TokenKind::Of | TokenKind::In);
            if let (Some(binding), true) = (binding, iterates) {
                return self.parse_for_iteration(Some(kind), binding, is_await);
            }
            self.pos = start;
        } else if matches!(
            self.peek(),
            TokenKind::Ident(_) | TokenKind::LBracket | TokenKind::LBrace
        ) {
            // Bare binding head: `for (x of arr)`, `for ([a, b] of x)`, `for ({a} in o)` (#13959)
            let start = self.pos;
            let binding = self.parse_assignment_pattern().ok();
            let iterates = matches!(self.peek(), TokenKind::Of | TokenKind::In);
            if let (Some(binding), true) = (binding, iterates) {
                return self.parse_for_iteration(None, binding, is_await);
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
                let pat = self.parse_binding_pattern()?;
                self.expect(&TokenKind::RParen)?;
                Some(pat)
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
        if catch_clause.is_none() && finally_block.is_none() {
            return Err(SandboxError::SyntaxError(
                "Missing catch or finally after try".to_string(),
            ));
        }
        Ok(Stmt::Try {
            try_block,
            catch_clause,
            finally_block,
        })
    }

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
        if self.is_contextual_ident("yield")
            && !matches!(
                self.peek_at(1),
                TokenKind::LParen
                    | TokenKind::Dot
                    | TokenKind::QuestionDot
                    | TokenKind::LBracket
                    | TokenKind::Eq
                    | TokenKind::PlusEq
                    | TokenKind::MinusEq
                    | TokenKind::PlusPlus
                    | TokenKind::MinusMinus
                    | TokenKind::Colon
            )
        {
            self.bump();
            if self.line_break_before()
                || matches!(
                    self.peek(),
                    TokenKind::Semi
                        | TokenKind::RBrace
                        | TokenKind::RParen
                        | TokenKind::RBracket
                        | TokenKind::Comma
                        | TokenKind::Colon
                        | TokenKind::Eof
                )
            {
                return Ok(Expr::Yield {
                    value: None,
                    delegate: false,
                });
            }
            let delegate = self.eat(&TokenKind::Star);
            let val = self.parse_assignment()?;
            return Ok(Expr::Yield {
                value: Some(Box::new(val)),
                delegate,
            });
        }

        if let Some(arrow) = self.try_parse_arrow_fn()? {
            return Ok(arrow);
        }

        // Destructuring assignment: `[a, b] = expr`, `[a[i], a[j]] = [a[j], a[i]]`, or `{ a, b } = expr`
        if matches!(self.peek(), TokenKind::LBracket | TokenKind::LBrace)
            && self.bracket_followed_by_eq()
        {
            let saved = self.pos;
            if let Ok(pattern) = self.parse_assignment_pattern() {
                if self.eat(&TokenKind::Eq) {
                    let value = self.parse_assignment()?;
                    return Ok(Expr::DestructureAssign {
                        pattern,
                        value: Box::new(value),
                    });
                }
            }
            self.pos = saved;
        }

        let left = self.parse_ternary()?;
        let op = match self.peek() {
            TokenKind::Eq => Some(AssignOp::Assign),
            TokenKind::PlusEq => Some(AssignOp::AddAssign),
            TokenKind::MinusEq => Some(AssignOp::SubAssign),
            TokenKind::StarEq => Some(AssignOp::MulAssign),
            TokenKind::SlashEq => Some(AssignOp::DivAssign),
            TokenKind::PercentEq => Some(AssignOp::ModAssign),
            TokenKind::StarStarEq => Some(AssignOp::PowAssign),
            TokenKind::AmpEq => Some(AssignOp::BitAndAssign),
            TokenKind::PipeEq => Some(AssignOp::BitOrAssign),
            TokenKind::CaretEq => Some(AssignOp::BitXorAssign),
            TokenKind::ShlEq => Some(AssignOp::ShlAssign),
            TokenKind::ShrEq => Some(AssignOp::ShrAssign),
            TokenKind::UshrEq => Some(AssignOp::UshrAssign),
            TokenKind::QuestionQuestionEq => Some(AssignOp::NullishAssign),
            TokenKind::PipePipeEq => Some(AssignOp::OrAssign),
            TokenKind::AmpAmpEq => Some(AssignOp::AndAssign),
            _ => None,
        };
        if let Some(op) = op {
            if !is_valid_assignment_target(&left) {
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

    fn bracket_followed_by_eq(&self) -> bool {
        let mut depth = 0usize;
        let mut offset = 0usize;
        loop {
            match self.peek_at(offset) {
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return matches!(self.peek_at(offset + 1), TokenKind::Eq);
                    }
                }
                TokenKind::Eof => return false,
                _ => {}
            }
            offset += 1;
        }
    }

    fn try_parse_arrow_fn(&mut self) -> Result<Option<Expr>, SandboxError> {
        let saved = self.pos;
        let is_async = self.eat(&TokenKind::Async);

        // Single identifier arrow: `x => ...`
        if matches!(self.peek(), TokenKind::Ident(_)) && matches!(self.peek_at(1), TokenKind::Arrow)
        {
            let name = self.expect_ident()?;
            self.bump(); // =>
            let body = self.parse_function_body(Self::parse_arrow_body)?;
            let source = self.slice_source(saved);
            return Ok(Some(Expr::Function(FnDef {
                name: None,
                params: Arc::new(vec![Param {
                    pattern: BindingPattern::Ident(name),
                    default: None,
                    rest: false,
                }]),
                body: Arc::new(body),
                is_arrow: true,
                is_async,
                is_generator: false,
                source,
            })));
        }

        // Parenthesized params arrow: `(a, b = 1) => ...`
        if matches!(self.peek(), TokenKind::LParen) && self.paren_opens_arrow_params() {
            let params = self.parse_params(true)?;
            self.expect(&TokenKind::Arrow)?;
            let body = self.parse_function_body(Self::parse_arrow_body)?;
            let source = self.slice_source(saved);
            return Ok(Some(Expr::Function(FnDef {
                name: None,
                params: Arc::new(params),
                body: Arc::new(body),
                is_arrow: true,
                is_async,
                is_generator: false,
                source,
            })));
        }

        self.pos = saved;
        Ok(None)
    }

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
            TokenKind::InstanceOf => Some((BinOp::InstanceOf, 8, false)),
            TokenKind::Shl => Some((BinOp::Shl, 9, false)),
            TokenKind::Shr => Some((BinOp::Shr, 9, false)),
            TokenKind::Ushr => Some((BinOp::Ushr, 9, false)),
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
            TokenKind::Tilde => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::BitNot,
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
            TokenKind::Delete => {
                self.bump();
                Ok(Expr::Unary {
                    op: UnaryOp::Delete,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            TokenKind::PlusPlus | TokenKind::MinusMinus => {
                let increment = self.bump() == TokenKind::PlusPlus;
                let target = self.parse_unary()?;
                if !is_valid_assignment_target(&target) {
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
                if matches!(self.peek(), TokenKind::Dot)
                    && matches!(self.peek_at(1), TokenKind::Ident(s) if s == "target")
                {
                    self.bump();
                    self.bump();
                    return self.parse_postfix(Expr::NewTarget);
                }
                let mut callee = self.parse_primary()?;
                loop {
                    if self.eat(&TokenKind::Dot) {
                        let property = self.parse_property_name()?;
                        callee = Expr::Member {
                            object: Box::new(callee),
                            property,
                            optional: false,
                        };
                    } else if self.eat(&TokenKind::LBracket) {
                        let index = self.parse_expr()?;
                        self.expect(&TokenKind::RBracket)?;
                        callee = Expr::Index {
                            object: Box::new(callee),
                            index: Box::new(index),
                            optional: false,
                        };
                    } else {
                        break;
                    }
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
                TokenKind::Template(_) => {
                    if let TokenKind::Template(raw_parts) = self.bump() {
                        let mut cooked = Vec::new();
                        let mut raw = Vec::new();
                        let mut exprs = Vec::new();
                        for (c_text, r_text, expr_opt) in raw_parts {
                            cooked.push(c_text);
                            raw.push(r_text);
                            if let Some(expr_src) = expr_opt {
                                exprs.push(parse_expr_str(&expr_src, self.depth)?);
                            }
                        }
                        expr = Expr::TaggedTemplate {
                            tag: Box::new(expr),
                            cooked,
                            raw,
                            exprs,
                        };
                    }
                }
                TokenKind::PlusPlus | TokenKind::MinusMinus if !self.line_break_before() => {
                    if !is_valid_assignment_target(&expr) {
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
        let start_token = self.pos;
        match self.bump() {
            TokenKind::Undefined => Ok(Expr::Undefined),
            TokenKind::Null => Ok(Expr::Null),
            TokenKind::True => Ok(Expr::Bool(true)),
            TokenKind::False => Ok(Expr::Bool(false)),
            TokenKind::Number(n) => Ok(Expr::Number(n)),
            TokenKind::BigInt(n) => Ok(Expr::BigInt(n)),
            TokenKind::String(s) => Ok(Expr::String(s)),
            TokenKind::PrivateIdent(s) => Ok(Expr::String(s)),
            TokenKind::RegExp(pattern, flags) => Ok(Expr::RegExp { pattern, flags }),
            TokenKind::Ident(s) => Ok(Expr::Ident(s)),
            TokenKind::Of => Ok(Expr::Ident("of".to_string())),
            TokenKind::This => Ok(Expr::This),
            TokenKind::Super => Ok(Expr::Super),
            TokenKind::Class => {
                self.pos = start_token;
                let class_def = self.parse_class(false)?;
                Ok(Expr::Class(Box::new(class_def)))
            }
            TokenKind::Template(raw_parts) => {
                let mut parts = Vec::new();
                for (text, _raw, expr_opt) in raw_parts {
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
                    if self.eat(&TokenKind::Comma) {
                        items.push(ArrayItem::Hole);
                        continue;
                    }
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
                    let entry_start = self.pos;
                    if self.eat(&TokenKind::Spread) {
                        entries.push(ObjEntry::Spread(self.parse_assignment()?));
                    } else if self.eat(&TokenKind::LBracket) {
                        let key_expr = self.parse_expr()?;
                        self.expect(&TokenKind::RBracket)?;
                        if matches!(self.peek(), TokenKind::LParen) {
                            let params = self.parse_params(false)?;
                            let body = self.parse_function_body(Self::parse_block)?;
                            let source = self.slice_source(entry_start);
                            let func = Expr::Function(FnDef {
                                name: None,
                                params: Arc::new(params),
                                body: Arc::new(body),
                                is_arrow: false,
                                is_async: false,
                                is_generator: false,
                                source,
                            });
                            entries.push(ObjEntry::ComputedProp(key_expr, func));
                        } else {
                            self.expect(&TokenKind::Colon)?;
                            let val = self.parse_assignment()?;
                            entries.push(ObjEntry::ComputedProp(key_expr, val));
                        }
                    } else if self.eat(&TokenKind::Star) {
                        let key = self.parse_property_name()?;
                        let params = self.parse_params(false)?;
                        let body = self.parse_function_body(Self::parse_block)?;
                        let source = self.slice_source(entry_start);
                        entries.push(ObjEntry::Prop(
                            key.clone(),
                            Expr::Function(FnDef {
                                name: Some(key),
                                params: Arc::new(params),
                                body: Arc::new(body),
                                is_arrow: false,
                                is_async: false,
                                is_generator: true,
                                source,
                            }),
                        ));
                    } else if self.is_contextual_ident("get")
                        && !matches!(
                            self.peek_at(1),
                            TokenKind::Colon
                                | TokenKind::Comma
                                | TokenKind::RBrace
                                | TokenKind::LParen
                        )
                    {
                        self.bump();
                        let key = self.parse_property_name()?;
                        let params = self.parse_params(false)?;
                        let body = self.parse_function_body(Self::parse_block)?;
                        let source = self.slice_source(entry_start);
                        entries.push(ObjEntry::Getter(
                            key.clone(),
                            FnDef {
                                name: Some(format!("get {key}")),
                                params: Arc::new(params),
                                body: Arc::new(body),
                                is_arrow: false,
                                is_async: false,
                                is_generator: false,
                                source,
                            },
                        ));
                    } else if self.is_contextual_ident("set")
                        && !matches!(
                            self.peek_at(1),
                            TokenKind::Colon
                                | TokenKind::Comma
                                | TokenKind::RBrace
                                | TokenKind::LParen
                        )
                    {
                        self.bump();
                        let key = self.parse_property_name()?;
                        let params = self.parse_params(false)?;
                        let body = self.parse_function_body(Self::parse_block)?;
                        let source = self.slice_source(entry_start);
                        entries.push(ObjEntry::Setter(
                            key.clone(),
                            FnDef {
                                name: Some(format!("set {key}")),
                                params: Arc::new(params),
                                body: Arc::new(body),
                                is_arrow: false,
                                is_async: false,
                                is_generator: false,
                                source,
                            },
                        ));
                    } else if matches!(self.peek(), TokenKind::Async)
                        && !matches!(
                            self.peek_at(1),
                            TokenKind::Colon
                                | TokenKind::Comma
                                | TokenKind::RBrace
                                | TokenKind::LParen
                        )
                    {
                        self.bump();
                        let is_generator = self.eat(&TokenKind::Star);
                        let key = self.parse_property_name()?;
                        let params = self.parse_params(false)?;
                        let body = self.parse_function_body(Self::parse_block)?;
                        let source = self.slice_source(entry_start);
                        entries.push(ObjEntry::Prop(
                            key.clone(),
                            Expr::Function(FnDef {
                                name: Some(key),
                                params: Arc::new(params),
                                body: Arc::new(body),
                                is_arrow: false,
                                is_async: true,
                                is_generator,
                                source,
                            }),
                        ));
                    } else {
                        let key = self.parse_property_name()?;
                        let value = if self.eat(&TokenKind::Colon) {
                            self.parse_assignment()?
                        } else if matches!(self.peek(), TokenKind::LParen) {
                            let params = self.parse_params(false)?;
                            let body = self.parse_function_body(Self::parse_block)?;
                            let source = self.slice_source(entry_start);
                            Expr::Function(FnDef {
                                name: Some(key.clone()),
                                params: Arc::new(params),
                                body: Arc::new(body),
                                is_arrow: false,
                                is_async: false,
                                is_generator: false,
                                source,
                            })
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
                let is_generator = self.eat(&TokenKind::Star);
                let name = if matches!(self.peek(), TokenKind::Ident(_)) {
                    Some(self.expect_ident()?)
                } else {
                    None
                };
                let params = self.parse_params(false)?;
                let body = self.parse_function_body(Self::parse_block)?;
                let source = self.slice_source(start_token);
                Ok(Expr::Function(FnDef {
                    name,
                    params: Arc::new(params),
                    body: Arc::new(body),
                    is_arrow: false,
                    is_async: true,
                    is_generator,
                    source,
                }))
            }
            TokenKind::Function => {
                let is_generator = self.eat(&TokenKind::Star);
                let name = if matches!(self.peek(), TokenKind::Ident(_)) {
                    Some(self.expect_ident()?)
                } else {
                    None
                };
                let params = self.parse_params(false)?;
                let body = self.parse_function_body(Self::parse_block)?;
                let source = self.slice_source(start_token);
                Ok(Expr::Function(FnDef {
                    name,
                    params: Arc::new(params),
                    body: Arc::new(body),
                    is_arrow: false,
                    is_async: false,
                    is_generator,
                    source,
                }))
            }
            TokenKind::Async => Ok(Expr::Ident("async".to_string())),
            other => Err(other.unexpected()),
        }
    }
}

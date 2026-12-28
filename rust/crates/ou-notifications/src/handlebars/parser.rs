use super::*;

// ============================================================================
// AST and parser
// ============================================================================

#[derive(Debug, Clone)]
pub(super) struct Program {
    pub(super) body: Vec<Stmt>,
    pub(super) chained: bool,
}

/// A program of nothing (`container.noop`).
pub(super) static NO_PROGRAM: Program = Program {
    body: Vec::new(),
    chained: false,
};

#[derive(Debug, Clone)]
pub(super) enum Stmt {
    Content(Content),
    Comment(Strip),
    Mustache(Mustache),
    Block(Box<Block>),
    Partial(Partial),
}

#[derive(Debug, Clone)]
pub(super) struct Content {
    pub(super) original: String,
    pub(super) value: String,
    pub(super) left_stripped: bool,
    pub(super) right_stripped: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Mustache {
    pub(super) call: Call,
    pub(super) escaped: bool,
    pub(super) strip: Strip,
}

#[derive(Debug, Clone)]
pub(super) struct Block {
    pub(super) call: Call,
    pub(super) program: Option<Program>,
    pub(super) inverse: Option<Program>,
    pub(super) open_strip: Strip,
    pub(super) inverse_strip: Option<Strip>,
    pub(super) close_strip: Option<Strip>,
    pub(super) is_decorator: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Partial {
    pub(super) name: String,
    pub(super) context: Option<Expr>,
    pub(super) hash: Option<Vec<(String, Expr)>>,
    pub(super) indent: String,
    pub(super) strip: Strip,
}

/// A helper or path with its parameters: a mustache's, a block's, a sub-expression's.
#[derive(Debug, Clone)]
pub(super) struct Call {
    pub(super) path: PathExpr,
    pub(super) params: Vec<Expr>,
    pub(super) hash: Option<Vec<(String, Expr)>>,
}

#[derive(Debug, Clone)]
pub(super) enum Expr {
    Path(PathExpr),
    Sub(Box<Call>),
    Literal(Value),
    Undefined,
}

#[derive(Debug, Clone)]
pub(super) struct PathExpr {
    pub(super) data: bool,
    pub(super) depth: usize,
    pub(super) parts: Vec<String>,
    pub(super) original: String,
    pub(super) loc: Loc,
    pub(super) kind: HeadKind,
}

/// What a head was written as, which a block's close must match as well as its text
/// (`open.path.original !== close.path.original`, where a path's or a string's
/// `original` is a string and another literal's is its own value): `{{#1}}` is not
/// closed by `{{/"1"}}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeadKind {
    Text,
    Number,
    Boolean,
    Undefined,
    Null,
}

impl PathExpr {
    /// `AST.helpers.scopedId`: `/^\.|this\b/` holds of what was written.
    pub(super) fn is_scoped(&self) -> bool {
        self.original.starts_with('.')
            || self.original.match_indices("this").any(|(at, _)| {
                self.original[at + 4..]
                    .chars()
                    .next()
                    .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
            })
    }

    /// `AST.helpers.simpleId`.
    pub(super) fn is_simple(&self) -> bool {
        self.parts.len() == 1 && !self.is_scoped() && self.depth == 0
    }
}

/// An open block's parts (`openBlock`, `openInverse`, `openInverseChain`).
pub(super) struct OpenBlock {
    pub(super) call: Call,
    pub(super) strip: Strip,
    pub(super) is_decorator: bool,
}

/// What follows a block's program: `{{else}}` and its program, or an `{{else if}}`
/// chain (`inverseAndProgram`, `inverseChain`).
#[derive(Clone)]
pub(super) struct InverseAndProgram {
    pub(super) strip: Strip,
    pub(super) program: Program,
    pub(super) chain: bool,
}

/// A block's close (`closeBlock`), or the chain that stands for it.
pub(super) struct Close {
    pub(super) path: Option<PathExpr>,
    pub(super) strip: Strip,
}

pub(super) struct Parser {
    pub(super) tokens: Vec<Token>,
    pub(super) at: usize,
    /// How many blocks, `{{else if}}`s and sub-expressions the one being read is in.
    depth: usize,
}

/// A head as a path (`transformLiteralToPath`): `{{"name"}}` reads `name`, `{{1}}`
/// reads `1` and `{{undefined}}` reads `undefined`.
pub(super) fn head_path(head: Expr, loc: Loc) -> PathExpr {
    let (kind, original) = match head {
        Expr::Path(path) => return path,
        Expr::Literal(value) => {
            let kind = match value {
                Value::String(_) => HeadKind::Text,
                Value::Number(_) => HeadKind::Number,
                Value::Bool(_) => HeadKind::Boolean,
                _ => HeadKind::Null,
            };
            (kind, json_to_js_string(&value))
        }
        _ => (HeadKind::Undefined, "undefined".to_string()),
    };
    PathExpr {
        data: false,
        depth: 0,
        parts: vec![original.clone()],
        original,
        loc,
        kind,
    }
}

impl Parser {
    pub(super) fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            at: 0,
            depth: 0,
        }
    }

    /// Reads what is nested in what is being read, refusing it past [`MAX_DEPTH`]: every level is
    /// read, rendered and freed a step of the stack deeper, and a stack that runs out ends the
    /// process.
    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> HbResult<T>) -> HbResult<T> {
        if self.depth >= MAX_DEPTH {
            let loc = self.tokens.get(self.at).map_or(Loc::default(), |t| t.loc);
            return Err(error_at(
                "This text nests its blocks and expressions too deeply",
                loc,
            ));
        }
        self.depth += 1;
        let found = read(self);
        self.depth -= 1;
        found
    }

    pub(super) fn peek(&self) -> Kind {
        self.tokens.get(self.at).map_or(Kind::Eof, |t| t.kind)
    }

    pub(super) fn peek2(&self) -> Kind {
        self.tokens.get(self.at + 1).map_or(Kind::Eof, |t| t.kind)
    }

    pub(super) fn bump(&mut self) -> Token {
        let token = self.tokens.get(self.at).cloned().unwrap_or(Token {
            kind: Kind::Eof,
            text: String::new(),
            loc: Loc::default(),
        });
        self.at += 1;
        token
    }

    pub(super) fn parse_error(&self) -> HandlebarsError {
        let token = self.tokens.get(self.at);
        let line = token.map_or(0, |t| t.loc.line);
        let found = token.map_or("end of input", |t| t.text.as_str());
        HandlebarsError::new(format!("Parse error on line {line}: unexpected '{found}'"))
    }

    pub(super) fn expect(&mut self, kind: Kind) -> HbResult<Token> {
        if self.peek() == kind {
            Ok(self.bump())
        } else {
            Err(self.parse_error())
        }
    }

    pub(super) fn parse_root(&mut self) -> HbResult<Program> {
        let body = self.statements()?;
        self.expect(Kind::Eof)?;
        Ok(Program {
            body,
            chained: false,
        })
    }

    pub(super) fn statements(&mut self) -> HbResult<Vec<Stmt>> {
        let mut body = Vec::new();
        loop {
            match self.peek() {
                Kind::Content => {
                    let text = self.bump().text;
                    body.push(Stmt::Content(Content {
                        original: text.clone(),
                        value: text,
                        left_stripped: false,
                        right_stripped: false,
                    }));
                }
                Kind::Comment => {
                    let text = self.bump().text;
                    body.push(Stmt::Comment(strip_flags(&text, &text)));
                }
                Kind::Open | Kind::OpenUnescaped => body.push(self.mustache()?),
                Kind::OpenBlock | Kind::OpenInverse => {
                    body.push(Stmt::Block(Box::new(self.nested(Self::block)?)));
                }
                Kind::OpenPartial => body.push(self.partial()?),
                Kind::OpenPartialBlock => return Err(unsupported("Partial blocks")),
                _ => return Ok(body),
            }
        }
    }

    pub(super) fn mustache(&mut self) -> HbResult<Stmt> {
        let open = self.bump();
        if open.text.contains('*') {
            return Err(unsupported("Decorators"));
        }
        let call = self.call()?;
        let close = if open.kind == Kind::OpenUnescaped {
            self.expect(Kind::CloseUnescaped)?
        } else {
            self.expect(Kind::Close)?
        };
        let units: Vec<char> = open.text.chars().collect();
        let flag = units.get(3).or_else(|| units.get(2)).copied();
        Ok(Stmt::Mustache(Mustache {
            call,
            escaped: flag != Some('{') && flag != Some('&'),
            strip: strip_flags(&open.text, &close.text),
        }))
    }

    /// `helperName param* hash?`, the head a literal turns into a path.
    fn call(&mut self) -> HbResult<Call> {
        let loc = self.tokens.get(self.at).map_or(Loc::default(), |t| t.loc);
        let path = head_path(self.helper_name()?, loc);
        let mut params = Vec::new();
        while self.is_param_start() && !self.is_hash_start() {
            params.push(self.param()?);
        }
        let hash = if self.is_hash_start() {
            Some(self.hash()?)
        } else {
            None
        };
        if self.peek() == Kind::OpenBlockParams {
            return Err(unsupported("Block parameters"));
        }
        Ok(Call { path, params, hash })
    }

    fn is_hash_start(&self) -> bool {
        self.peek() == Kind::Id && self.peek2() == Kind::Equals
    }

    fn is_param_start(&self) -> bool {
        matches!(
            self.peek(),
            Kind::Id
                | Kind::Data
                | Kind::Str
                | Kind::Number
                | Kind::Boolean
                | Kind::Undefined
                | Kind::Null
                | Kind::OpenSexpr
        )
    }

    fn hash(&mut self) -> HbResult<Vec<(String, Expr)>> {
        let mut pairs = Vec::new();
        while self.is_hash_start() {
            let key = segment_name(&self.bump().text);
            self.bump();
            pairs.push((key, self.param()?));
        }
        Ok(pairs)
    }

    fn param(&mut self) -> HbResult<Expr> {
        if self.peek() == Kind::OpenSexpr {
            self.bump();
            let call = self.nested(Self::call)?;
            self.expect(Kind::CloseSexpr)?;
            return Ok(Expr::Sub(Box::new(call)));
        }
        self.helper_name()
    }

    fn helper_name(&mut self) -> HbResult<Expr> {
        match self.peek() {
            Kind::Id => self.path(false),
            Kind::Data => {
                self.bump();
                if self.peek() != Kind::Id {
                    return Err(self.parse_error());
                }
                self.path(true)
            }
            Kind::Str => Ok(Expr::Literal(Value::String(self.bump().text))),
            Kind::Number => {
                let text = self.bump().text;
                Ok(Expr::Literal(
                    serde_json::Number::from_f64(string_to_number(&text))
                        .map_or(Value::Null, Value::Number),
                ))
            }
            Kind::Boolean => Ok(Expr::Literal(Value::Bool(self.bump().text == "true"))),
            Kind::Undefined => {
                self.bump();
                Ok(Expr::Undefined)
            }
            Kind::Null => {
                self.bump();
                Ok(Expr::Literal(Value::Null))
            }
            _ => Err(self.parse_error()),
        }
    }

    /// `pathSegments`, prepared as `preparePath` prepares them.
    fn path(&mut self, data: bool) -> HbResult<Expr> {
        let first = self.bump();
        let loc = if data {
            self.tokens.get(self.at - 2).map_or(first.loc, |t| t.loc)
        } else {
            first.loc
        };
        let mut segments = vec![(None, first.text)];
        while self.peek() == Kind::Sep && self.peek2() == Kind::Id {
            let separator = self.bump().text;
            segments.push((Some(separator), self.bump().text));
        }
        let mut original = if data { "@".to_string() } else { String::new() };
        let mut parts = Vec::new();
        let mut depth = 0;
        for (separator, token) in segments {
            let part = segment_name(&token);
            let is_literal = part != token;
            original.push_str(separator.as_deref().unwrap_or(""));
            original.push_str(&part);
            if !is_literal && (part == ".." || part == "." || part == "this") {
                if !parts.is_empty() {
                    return Err(error_at(&format!("Invalid path: {original}"), loc));
                }
                if part == ".." {
                    depth += 1;
                }
            } else {
                parts.push(part);
            }
        }
        Ok(Expr::Path(PathExpr {
            data,
            depth,
            parts,
            original,
            loc,
            kind: HeadKind::Text,
        }))
    }

    fn block(&mut self) -> HbResult<Block> {
        let open = self.bump();
        let inverted = open.kind == Kind::OpenInverse;
        let call = self.call()?;
        let close = self.expect(Kind::Close)?;
        let open_block = OpenBlock {
            call,
            strip: strip_flags(&open.text, &close.text),
            is_decorator: open.text.contains('*'),
        };
        let program = Program {
            body: self.statements()?,
            chained: false,
        };
        let inverse = match self.peek() {
            Kind::OpenInverseChain if !inverted => Some(self.nested(Self::inverse_chain)?),
            Kind::Inverse => Some(self.inverse_and_program()?),
            _ => None,
        };
        let close = self.close_block()?;
        prepare_block(open_block, program, inverse, Some(close), inverted)
    }

    fn inverse_and_program(&mut self) -> HbResult<InverseAndProgram> {
        let token = self.bump();
        Ok(InverseAndProgram {
            strip: strip_flags(&token.text, &token.text),
            program: Program {
                body: self.statements()?,
                chained: false,
            },
            chain: false,
        })
    }

    fn inverse_chain(&mut self) -> HbResult<InverseAndProgram> {
        let open = self.bump();
        let call = self.call()?;
        let close = self.expect(Kind::Close)?;
        let strip = strip_flags(&open.text, &close.text);
        let program = Program {
            body: self.statements()?,
            chained: false,
        };
        let next = match self.peek() {
            Kind::OpenInverseChain => Some(self.nested(Self::inverse_chain)?),
            Kind::Inverse => Some(self.inverse_and_program()?),
            _ => None,
        };
        let next_close = next.as_ref().map(|next| Close {
            path: None,
            strip: next.strip,
        });
        let block = prepare_block(
            OpenBlock {
                call,
                strip,
                is_decorator: false,
            },
            program,
            next,
            next_close,
            false,
        )?;
        Ok(InverseAndProgram {
            strip,
            program: Program {
                body: vec![Stmt::Block(Box::new(block))],
                chained: true,
            },
            chain: true,
        })
    }

    fn close_block(&mut self) -> HbResult<Close> {
        let open = self.expect(Kind::OpenEndBlock)?;
        let path = head_path(self.helper_name()?, open.loc);
        let close = self.expect(Kind::Close)?;
        Ok(Close {
            path: Some(path),
            strip: strip_flags(&open.text, &close.text),
        })
    }

    fn partial(&mut self) -> HbResult<Stmt> {
        let open = self.bump();
        if self.peek() == Kind::OpenSexpr {
            return Err(unsupported("Partials named by a sub-expression"));
        }
        let name = head_path(self.helper_name()?, open.loc).original;
        let mut params = Vec::new();
        while self.is_param_start() && !self.is_hash_start() {
            params.push(self.param()?);
        }
        let hash = if self.is_hash_start() {
            Some(self.hash()?)
        } else {
            None
        };
        let close = self.expect(Kind::Close)?;
        if params.len() > 1 {
            return Err(error_at(
                &format!("Unsupported number of partial arguments: {}", params.len()),
                open.loc,
            ));
        }
        Ok(Stmt::Partial(Partial {
            name,
            context: params.pop(),
            hash,
            indent: String::new(),
            strip: strip_flags(&open.text, &close.text),
        }))
    }
}

/// `prepareBlock`: a block from its open, programs and close, the close's name
/// checked against the open's.
fn prepare_block(
    open: OpenBlock,
    program: Program,
    inverse_and_program: Option<InverseAndProgram>,
    close: Option<Close>,
    inverted: bool,
) -> HbResult<Block> {
    if let Some(Close {
        path: Some(close_path),
        ..
    }) = &close
    {
        let (opened, closed) = (&open.call.path, close_path);
        if (opened.kind, &opened.original) != (closed.kind, &closed.original) {
            return Err(error_at(
                &format!(
                    "{} doesn't match {}",
                    open.call.path.original, close_path.original
                ),
                open.call.path.loc,
            ));
        }
    }
    let close_strip = close.map(|close| close.strip);
    let mut inverse = None;
    let mut inverse_strip = None;
    if let Some(mut found) = inverse_and_program {
        if open.is_decorator {
            return Err(HandlebarsError::new(
                "Unexpected inverse block on decorator",
            ));
        }
        if let (true, Some(Stmt::Block(first))) = (found.chain, found.program.body.first_mut()) {
            first.close_strip = close_strip;
        }
        inverse_strip = Some(found.strip);
        inverse = Some(found.program);
    }
    let (program, inverse) = if inverted {
        (inverse, Some(program))
    } else {
        (Some(program), inverse)
    };
    Ok(Block {
        call: open.call,
        program,
        inverse,
        open_strip: open.strip,
        inverse_strip,
        close_strip,
        is_decorator: open.is_decorator,
    })
}

// ============================================================================
// Whitespace control (WhitespaceControl.js)
// ============================================================================

#[derive(Debug, Default, Clone, Copy)]
struct StripInfo {
    open: bool,
    close: bool,
    open_standalone: bool,
    close_standalone: bool,
    inline_standalone: bool,
}

/// The maximal whitespace run ending `text` holds a line break
/// (`/(?:^|\S)[^\S\n]*\n\s*$/`).
fn ends_in_line_break(text: &str) -> bool {
    let run = text.len() - text.trim_end_matches(is_js_space).len();
    text[text.len() - run..].contains('\n')
}

/// The maximal whitespace run starting `text` holds a line break (`/^\s*?\r?\n/`).
fn starts_with_line_break(text: &str) -> bool {
    text[..space_run(text)].contains('\n')
}

fn is_all_space(text: &str) -> bool {
    text.chars().all(is_js_space)
}

fn is_prev_whitespace(body: &[Stmt], i: Option<usize>, is_root: bool) -> bool {
    let i = i.unwrap_or(body.len());
    if i == 0 {
        return is_root;
    }
    match &body[i - 1] {
        Stmt::Content(content) => {
            if i >= 2 || !is_root {
                ends_in_line_break(&content.original)
            } else {
                is_all_space(&content.original) || ends_in_line_break(&content.original)
            }
        }
        _ => false,
    }
}

fn is_next_whitespace(body: &[Stmt], i: Option<usize>, is_root: bool) -> bool {
    let next = i.map_or(0, |i| i + 1);
    let Some(statement) = body.get(next) else {
        return is_root;
    };
    match statement {
        Stmt::Content(content) => {
            if next + 1 < body.len() || !is_root {
                starts_with_line_break(&content.original)
            } else {
                starts_with_line_break(&content.original) || is_all_space(&content.original)
            }
        }
        _ => false,
    }
}

fn omit_right(body: &mut [Stmt], i: Option<usize>, multiple: bool) {
    let index = i.map_or(0, |i| i + 1);
    let Some(Stmt::Content(content)) = body.get_mut(index) else {
        return;
    };
    if !multiple && content.right_stripped {
        return;
    }
    let stripped = if multiple {
        content.value.trim_start_matches(is_js_space).to_string()
    } else {
        let rest = content.value.trim_start_matches([' ', '\t']);
        let rest = rest.strip_prefix('\r').unwrap_or(rest);
        rest.strip_prefix('\n').unwrap_or(rest).to_string()
    };
    content.right_stripped = stripped != content.value;
    content.value = stripped;
}

fn omit_left(body: &mut [Stmt], i: Option<usize>, multiple: bool) -> bool {
    let index = match i {
        Some(i) => i.checked_sub(1),
        None => body.len().checked_sub(1),
    };
    let Some(Stmt::Content(content)) = index.and_then(|index| body.get_mut(index)) else {
        return false;
    };
    if !multiple && content.left_stripped {
        return false;
    }
    let stripped = if multiple {
        content.value.trim_end_matches(is_js_space).to_string()
    } else {
        content.value.trim_end_matches([' ', '\t']).to_string()
    };
    content.left_stripped = stripped != content.value;
    content.value = stripped;
    content.left_stripped
}

pub(super) fn control_program(program: &mut Program, is_root: bool) {
    let body = &mut program.body;
    for i in 0..body.len() {
        // Whether a statement stands on its own line reads the text around it as it
        // was written, which no stripping changes: Node reads it after the statement's
        // own control, which can only strip inside the statement.
        let prev = is_prev_whitespace(body, Some(i), is_root);
        let next = is_next_whitespace(body, Some(i), is_root);
        let strip = match &mut body[i] {
            Stmt::Content(_) => continue,
            Stmt::Mustache(mustache) => StripInfo {
                open: mustache.strip.open,
                close: mustache.strip.close,
                ..StripInfo::default()
            },
            Stmt::Block(block) => control_block(block, prev, next),
            Stmt::Partial(Partial { strip, .. }) | Stmt::Comment(strip) => StripInfo {
                open: strip.open,
                close: strip.close,
                inline_standalone: true,
                ..StripInfo::default()
            },
        };
        if strip.close {
            omit_right(body, Some(i), true);
        }
        if strip.open {
            omit_left(body, Some(i), true);
        }
        if strip.inline_standalone && prev && next {
            omit_right(body, Some(i), false);
            let stripped = omit_left(body, Some(i), false);
            let before = i.checked_sub(1).and_then(|before| body.get(before));
            if let (true, Some(Stmt::Content(content))) = (stripped, before) {
                let kept = content.original.trim_end_matches([' ', '\t']).len();
                let indent = content.original[kept..].to_string();
                if let Stmt::Partial(partial) = &mut body[i] {
                    partial.indent = indent;
                }
            }
        }
        if strip.open_standalone && prev {
            omit_left(body, Some(i), false);
        }
        if strip.close_standalone && next {
            omit_right(body, Some(i), false);
        }
    }
}

/// Calls `f` with the program an `{{else}}` opens: an inverse's own, or the first
/// of its chain's (`firstInverse`, which is also its `lastInverse`: a chain's
/// program holds one block, whose program is never a chain).
fn with_first_inverse<R>(inverse: &mut Program, f: impl FnOnce(&mut Program) -> R) -> R {
    let chained = inverse.chained;
    let first = match inverse.body.first_mut() {
        Some(Stmt::Block(block)) if chained => block.program.as_mut(),
        _ => None,
    };
    match first {
        Some(program) => f(program),
        None => f(inverse),
    }
}

/// A block's own whitespace control (`WhitespaceControl.BlockStatement`), and the
/// stripping inside it that its standing on its own lines calls for (`prev`, `next`:
/// what the program around it holds before and after it).
fn control_block(block: &mut Block, prev: bool, next: bool) -> StripInfo {
    if let Some(program) = block.program.as_mut() {
        control_program(program, false);
    }
    if let Some(inverse) = block.inverse.as_mut() {
        control_program(inverse, false);
    }
    let open_strip = block.open_strip;
    let close_strip = block.close_strip.unwrap_or_default();
    let inverse_strip = block.inverse_strip.unwrap_or_default();
    match (block.program.as_mut(), block.inverse.as_mut()) {
        (Some(program), Some(inverse)) => {
            let strip = with_first_inverse(inverse, |first| {
                let strip = StripInfo {
                    open: open_strip.open,
                    close: close_strip.close,
                    open_standalone: is_next_whitespace(&program.body, None, false),
                    close_standalone: is_prev_whitespace(&first.body, None, false),
                    inline_standalone: false,
                };
                if open_strip.close {
                    omit_right(&mut program.body, None, true);
                }
                if inverse_strip.open {
                    omit_left(&mut program.body, None, true);
                }
                if inverse_strip.close {
                    omit_right(&mut first.body, None, true);
                }
                if close_strip.open {
                    omit_left(&mut first.body, None, true);
                }
                if is_prev_whitespace(&program.body, None, false)
                    && is_next_whitespace(&first.body, None, false)
                {
                    omit_left(&mut program.body, None, false);
                    omit_right(&mut first.body, None, false);
                }
                strip
            });
            if strip.open_standalone && prev {
                omit_right(&mut program.body, None, false);
            }
            if strip.close_standalone && next {
                omit_left(&mut inverse.body, None, false);
            }
            strip
        }
        // An inverted block without `{{else}}` has only its inverse; every block has
        // one program or the other.
        (program, inverse) => program
            .or(inverse)
            .map_or_else(StripInfo::default, |program| {
                let strip = StripInfo {
                    open: open_strip.open,
                    close: close_strip.close,
                    open_standalone: is_next_whitespace(&program.body, None, false),
                    close_standalone: is_prev_whitespace(&program.body, None, false),
                    inline_standalone: false,
                };
                if open_strip.close {
                    omit_right(&mut program.body, None, true);
                }
                if close_strip.open {
                    omit_left(&mut program.body, None, true);
                }
                if strip.open_standalone && prev {
                    omit_right(&mut program.body, None, false);
                }
                if strip.close_standalone && next {
                    omit_left(&mut program.body, None, false);
                }
                strip
            }),
    }
}

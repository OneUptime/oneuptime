use super::*;
use ou_config::{TextRoom, MAX_FILLED_MB};

// ============================================================================
// Templates, helpers, partials
// ============================================================================

/// A template, parsed and with its whitespace controlled, ready to render.
#[derive(Debug, Clone)]
pub struct Template {
    pub(super) program: Program,
}

impl Template {
    /// `source` parsed as Handlebars parses a template.
    pub fn compile(source: &str) -> Result<Self, HandlebarsError> {
        let tokens = Lexer::new(source).tokens()?;
        let mut program = Parser::new(tokens).parse_root()?;
        control_program(&mut program, true);
        Ok(Self { program })
    }
}

/// The partials a template may name (`Handlebars.registerPartial`).
pub trait Partials {
    /// The partial called `name`.
    fn partial(&self, name: &str) -> Option<&Template>;
}

impl Partials for BTreeMap<String, Template> {
    fn partial(&self, name: &str) -> Option<&Template> {
        self.get(name)
    }
}

/// The helpers a template may call (`Handlebars.registerHelper`), besides
/// Handlebars' own (`if`, `unless`, `each`, `with`, `lookup`, `log`).
pub trait Helpers {
    /// Whether a helper is called `name`.
    fn has(&self, name: &str) -> bool;
    /// Calls the helper called `name`.
    fn call<'a>(
        &self,
        name: &str,
        call: &HelperCall<'a, '_>,
    ) -> Result<JsValue<'a>, HandlebarsError>;
}

/// What a data frame holds under a name: a value (`@index`, `@root`), or an object a
/// helper keeps there and changes (`options.data[key] = ...`), shared by the frames
/// copied from it as JavaScript shares an object between them.
#[derive(Debug, Clone)]
pub(super) enum DataEntry<'a> {
    Value(JsValue<'a>),
    Slot(Rc<RefCell<Value>>),
}

/// A data frame (`options.data`): what `@name` reads.
#[derive(Debug)]
pub(super) struct DataFrame<'a> {
    pub(super) entries: BTreeMap<String, DataEntry<'a>>,
    pub(super) parent: Option<Rc<RefCell<DataFrame<'a>>>>,
}

pub(super) type DataRef<'a> = Rc<RefCell<DataFrame<'a>>>;

/// `Utils.createFrame`: a copy of `data` that knows it as its parent.
pub(super) fn create_frame<'a>(data: &DataRef<'a>) -> DataRef<'a> {
    Rc::new(RefCell::new(DataFrame {
        entries: data.borrow().entries.clone(),
        parent: Some(Rc::clone(data)),
    }))
}

pub(super) fn data_get<'a>(data: &DataRef<'a>, name: &str) -> JsValue<'a> {
    match data.borrow().entries.get(name) {
        Some(DataEntry::Value(value)) => value.clone(),
        Some(DataEntry::Slot(slot)) => JsValue::Owned(Rc::new(slot.borrow().clone())),
        None => JsValue::Undefined,
    }
}

pub(super) fn data_set<'a>(data: &DataRef<'a>, name: &str, value: JsValue<'a>) {
    data.borrow_mut()
        .entries
        .insert(name.to_string(), DataEntry::Value(value));
}

/// The inline partials (`{{#*inline "name"}}`) in scope.
#[derive(Debug)]
pub(super) struct Inline<'a> {
    pub(super) own: Vec<(String, &'a Program)>,
    pub(super) parent: Option<Rc<Inline<'a>>>,
}

impl<'a> Inline<'a> {
    pub(super) fn find(&self, name: &str) -> Option<&'a Program> {
        self.own
            .iter()
            .rev()
            .find(|(own, _)| own == name)
            .map(|(_, program)| *program)
            .or_else(|| self.parent.as_ref().and_then(|parent| parent.find(name)))
    }
}

/// Where a program runs: its context, the contexts around it (`../`), its data
/// frame and the inline partials in scope.
#[derive(Debug, Clone)]
pub(super) struct Frame<'a> {
    pub(super) context: JsValue<'a>,
    pub(super) depths: Rc<Vec<JsValue<'a>>>,
    pub(super) data: DataRef<'a>,
    pub(super) inline: Option<Rc<Inline<'a>>>,
}

/// A helper's call: its parameters, hash and `this`, its data frame, and the
/// programs of its block (`options.fn`, `options.inverse`).
pub struct HelperCall<'a, 'r> {
    pub(super) name: &'r str,
    pub(super) params: Vec<JsValue<'a>>,
    pub(super) hash: Vec<(String, JsValue<'a>)>,
    pub(super) this: JsValue<'a>,
    pub(super) frame: &'r Frame<'a>,
    pub(super) block: Option<(Option<&'a Program>, Option<&'a Program>)>,
    pub(super) renderer: &'r Renderer<'a>,
}

impl std::fmt::Debug for HelperCall<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelperCall")
            .field("name", &self.name)
            .field("params", &self.params)
            .field("hash", &self.hash)
            .field("is_block", &self.block.is_some())
            .finish_non_exhaustive()
    }
}

impl<'a> HelperCall<'a, '_> {
    /// The parameters, in order.
    pub fn params(&self) -> &[JsValue<'a>] {
        &self.params
    }

    /// The parameter at `index`, `undefined` when there is none.
    pub fn param(&self, index: usize) -> JsValue<'a> {
        self.params
            .get(index)
            .cloned()
            .unwrap_or(JsValue::Undefined)
    }

    /// The hash (`options.hash`), in its key order.
    pub fn hash(&self) -> &[(String, JsValue<'a>)] {
        &self.hash
    }

    /// The hash's value under `name`.
    pub fn hash_value(&self, name: &str) -> JsValue<'a> {
        self.hash
            .iter()
            .find(|(key, _)| key == name)
            .map_or(JsValue::Undefined, |(_, value)| value.clone())
    }

    /// The context the helper was called in (`this`).
    pub fn this(&self) -> JsValue<'a> {
        self.this.clone()
    }

    /// `options.data.root`: the variables the template was rendered with.
    pub fn root(&self) -> JsValue<'a> {
        data_get(&self.frame.data, "root")
    }

    /// What the data frame keeps under `name`, when it is an object a helper keeps.
    pub fn data_slot(&self, name: &str) -> Option<Rc<RefCell<Value>>> {
        match self.frame.data.borrow().entries.get(name) {
            Some(DataEntry::Slot(slot)) => Some(Rc::clone(slot)),
            _ => None,
        }
    }

    /// Keeps `slot` in the data frame under `name` (`options.data[name] = ...`).
    pub fn set_data_slot(&self, name: &str, slot: Rc<RefCell<Value>>) {
        self.frame
            .data
            .borrow_mut()
            .entries
            .insert(name.to_string(), DataEntry::Slot(slot));
    }

    /// `options.fn(context)`.
    pub fn render_block(&self, context: JsValue<'a>) -> Result<String, HandlebarsError> {
        let (program, _) = self
            .block
            .ok_or_else(|| type_error("options.fn is not a function"))?;
        self.renderer
            .run_block_program(program, context, None, self.frame)
    }

    /// `options.inverse(context)`.
    pub fn render_inverse(&self, context: JsValue<'a>) -> Result<String, HandlebarsError> {
        let (_, inverse) = self
            .block
            .ok_or_else(|| type_error("options.inverse is not a function"))?;
        self.renderer
            .run_block_program(inverse, context, None, self.frame)
    }
}

/// What JavaScript throws where Handlebars calls what is not a function.
pub(super) fn type_error(message: &str) -> HandlebarsError {
    HandlebarsError::new(format!("TypeError: {message}"))
}

/// Handlebars' own helpers (`knownHelpers`).
pub(super) const KNOWN_HELPERS: [&str; 8] = [
    "helperMissing",
    "blockHelperMissing",
    "each",
    "if",
    "unless",
    "with",
    "log",
    "lookup",
];

/// How deep programs may call each other before rendering stops, as a JavaScript
/// stack would (a partial that calls itself without end).
pub(super) const MAX_DEPTH: usize = 128;

/// What each run of a program, and each item of a loop, counts as beside the text it writes.
const RUN: usize = 64;

/// One render.
pub(super) struct Renderer<'a> {
    pub(super) partials: &'a dyn Partials,
    pub(super) helpers: &'a dyn Helpers,
    /// `container.nullContext`: what a helper is called on when the context is
    /// `null` or `undefined`.
    pub(super) null_context: Rc<Value>,
    pub(super) depth: Cell<usize>,
    /// How much text the render may still make.
    room: TextRoom,
}

/// What kind of call a head makes.
#[derive(Clone, Copy)]
pub(super) enum CallKind<'a> {
    Mustache,
    Sexpr,
    Block(Option<&'a Program>, Option<&'a Program>),
}

/// `template` rendered with `context`, as `Handlebars.compile(source)(context)`
/// renders it with these partials and helpers registered.
///
/// # Errors
/// What Handlebars throws, and an error when the text comes to more than [`MAX_FILLED_MB`].
pub fn render(
    template: &Template,
    context: &Value,
    partials: &dyn Partials,
    helpers: &dyn Helpers,
) -> Result<String, HandlebarsError> {
    let renderer = Renderer {
        partials,
        helpers,
        null_context: Rc::new(Value::Object(serde_json::Map::new())),
        depth: Cell::new(0),
        room: TextRoom::of_megabytes(MAX_FILLED_MB),
    };
    let root = JsValue::Json(context);
    let data = Rc::new(RefCell::new(DataFrame {
        entries: BTreeMap::from([("root".to_string(), DataEntry::Value(root.clone()))]),
        parent: None,
    }));
    renderer.run_template(template, root, data, None)
}

/// `text` rendered as Node's `HandlebarsText.render` renders a sender's own text: as
/// it is when it holds no `{{`, else as a template. (Node holds back the middle of a
/// long run of plain text from Handlebars, whose regular expressions run out of
/// stack on one, and writes it back after: the same text this renders.)
pub fn render_text(
    text: &str,
    context: &Value,
    partials: &dyn Partials,
    helpers: &dyn Helpers,
) -> Result<String, HandlebarsError> {
    if !text.contains("{{") {
        return Ok(text.to_string());
    }
    render(&Template::compile(text)?, context, partials, helpers)
}

impl<'a> Renderer<'a> {
    /// Takes the room for `bytes` of text.
    fn take(&self, bytes: usize) -> HbResult<()> {
        self.room.take(bytes).map_err(|too_long| {
            HandlebarsError::new(format!("With its values, this email is {too_long}"))
        })
    }

    pub(super) fn run_template(
        &self,
        template: &'a Template,
        context: JsValue<'a>,
        data: DataRef<'a>,
        inline: Option<Rc<Inline<'a>>>,
    ) -> HbResult<String> {
        let frame = Frame {
            depths: Rc::new(vec![context.clone()]),
            context,
            data,
            inline,
        };
        self.run_program(&template.program, frame)
    }

    pub(super) fn run_program(
        &self,
        program: &'a Program,
        mut frame: Frame<'a>,
    ) -> HbResult<String> {
        let depth = self.depth.get() + 1;
        if depth > MAX_DEPTH {
            return Err(HandlebarsError::new(
                "RangeError: Maximum call stack size exceeded",
            ));
        }
        self.take(RUN)?;
        self.depth.set(depth);
        let result = self.run_body(program, &mut frame);
        self.depth.set(depth - 1);
        result
    }

    pub(super) fn run_body(&self, program: &'a Program, frame: &mut Frame<'a>) -> HbResult<String> {
        let mut own = Vec::new();
        for statement in &program.body {
            if let Stmt::Block(block) = statement {
                if block.is_decorator {
                    own.push(self.inline_partial(block, frame)?);
                }
            }
        }
        if !own.is_empty() {
            frame.inline = Some(Rc::new(Inline {
                own,
                parent: frame.inline.take(),
            }));
        }
        let mut out = String::new();
        for statement in &program.body {
            match statement {
                Stmt::Content(content) => {
                    self.take(content.value.len())?;
                    out.push_str(&content.value);
                }
                Stmt::Comment(_) => {}
                Stmt::Mustache(mustache) => {
                    let value = self.eval_call(&mustache.call, frame, CallKind::Mustache)?;
                    let text = if mustache.escaped {
                        escape_expression(&value)
                    } else {
                        append_text(&value)
                    };
                    self.take(text.len())?;
                    out.push_str(&text);
                }
                Stmt::Block(block) => {
                    if !block.is_decorator {
                        let kind = CallKind::Block(block.program.as_ref(), block.inverse.as_ref());
                        let value = self.eval_call(&block.call, frame, kind)?;
                        out.push_str(&append_text(&value));
                    }
                }
                Stmt::Partial(partial) => out.push_str(&self.run_partial(partial, frame)?),
            }
        }
        Ok(out)
    }

    /// A `{{#*inline "name"}}` block's name and program (a decorator's block always
    /// has one: `{{^*` does not lex).
    fn inline_partial(
        &self,
        block: &'a Block,
        frame: &Frame<'a>,
    ) -> HbResult<(String, &'a Program)> {
        if block.call.path.original != "inline" {
            return Err(unsupported("Decorators other than inline"));
        }
        let name = match block.call.params.first() {
            Some(expr) => self.eval_expr(expr, frame)?.to_js_string(),
            None => "undefined".to_string(),
        };
        Ok((name, block.program.as_ref().unwrap_or(&NO_PROGRAM)))
    }

    fn run_partial(&self, partial: &'a Partial, frame: &Frame<'a>) -> HbResult<String> {
        let mut context = match &partial.context {
            Some(expr) => self.eval_expr(expr, frame)?,
            None => frame.context.clone(),
        };
        if let Some(hash) = &partial.hash {
            context = JsValue::Extended(Rc::new(Extended {
                base: context,
                hash: self.eval_hash(hash, frame)?,
            }));
        }
        let inline = frame
            .inline
            .as_ref()
            .and_then(|inline| inline.find(&partial.name));
        let result = if let Some(program) = inline {
            let inner = Frame {
                depths: Rc::new(vec![context.clone()]),
                context,
                data: Rc::clone(&frame.data),
                inline: frame.inline.clone(),
            };
            self.run_program(program, inner)?
        } else {
            let template = self.partials.partial(&partial.name).ok_or_else(|| {
                HandlebarsError::new(format!("The partial {} could not be found", partial.name))
            })?;
            self.run_template(
                template,
                context,
                Rc::clone(&frame.data),
                frame.inline.clone(),
            )?
        };
        if partial.indent.is_empty() {
            return Ok(result);
        }
        let lines: Vec<&str> = result.split('\n').collect();
        let count = lines.len();
        self.take(count.saturating_mul(partial.indent.len()))?;
        let indented: Vec<String> = lines
            .into_iter()
            .enumerate()
            .map(|(i, line)| {
                if line.is_empty() && i + 1 == count {
                    String::new()
                } else {
                    format!("{}{line}", partial.indent)
                }
            })
            .collect();
        Ok(indented.join("\n"))
    }

    fn eval_expr(&self, expr: &'a Expr, frame: &Frame<'a>) -> HbResult<JsValue<'a>> {
        match expr {
            Expr::Path(path) => Ok(self.lookup_path(path, frame, false)),
            Expr::Sub(call) => self.eval_call(call, frame, CallKind::Sexpr),
            Expr::Literal(value) => Ok(JsValue::Json(value)),
            Expr::Undefined => Ok(JsValue::Undefined),
        }
    }

    /// A hash as Handlebars builds it: an object literal of its pairs from the last,
    /// so a repeated key keeps its last place and its first value, and only that
    /// value is evaluated; the values evaluated in the literal's order. A pair whose
    /// value is the literal `undefined` is left out of the literal (`objectLiteral`
    /// skips a value written as `undefined`).
    fn eval_hash(
        &self,
        pairs: &'a [(String, Expr)],
        frame: &Frame<'a>,
    ) -> HbResult<Vec<(String, JsValue<'a>)>> {
        let mut literal: Vec<(&'a str, &'a Expr)> = Vec::with_capacity(pairs.len());
        for (key, expr) in pairs.iter().rev() {
            match literal.iter_mut().find(|(existing, _)| *existing == key) {
                Some(slot) => slot.1 = expr,
                None => literal.push((key, expr)),
            }
        }
        let mut hash = Vec::with_capacity(literal.len());
        for (key, expr) in literal {
            if !matches!(expr, Expr::Undefined) {
                hash.push((key.to_string(), self.eval_expr(expr, frame)?));
            }
        }
        Ok(hash)
    }

    /// A path's value: `@data`, `../` and `this` resolved, each segment an own
    /// property of the one before. With `falsy`, a falsy value ends the walk (a
    /// helper's name looked up in the context, and every `@data` path); without,
    /// only `null` and `undefined`.
    fn lookup_path(&self, path: &PathExpr, frame: &Frame<'a>, falsy: bool) -> JsValue<'a> {
        if path.data {
            let mut data = Some(Rc::clone(&frame.data));
            for _ in 0..path.depth {
                data = data.and_then(|d| d.borrow().parent.clone());
            }
            let Some(data) = data else {
                return JsValue::Undefined;
            };
            let mut parts = path.parts.iter();
            let mut current = parts
                .next()
                .map_or(JsValue::Undefined, |first| data_get(&data, first));
            for part in parts {
                if !current.is_truthy() {
                    return current;
                }
                current = current.lookup(part);
            }
            return current;
        }
        let mut current = if path.depth == 0 {
            frame.context.clone()
        } else {
            frame
                .depths
                .get(path.depth)
                .cloned()
                .unwrap_or(JsValue::Undefined)
        };
        for part in &path.parts {
            let stops = if falsy {
                !current.is_truthy()
            } else {
                current.is_nullish()
            };
            if stops {
                return current;
            }
            current = current.lookup(part);
        }
        current
    }

    /// What a helper is called on (`this`): the context, or the null context when the
    /// context is `null` or `undefined`.
    fn call_context(&self, context: &JsValue<'a>) -> JsValue<'a> {
        if context.is_nullish() {
            JsValue::Owned(Rc::clone(&self.null_context))
        } else {
            context.clone()
        }
    }

    fn is_null_context(&self, value: &JsValue<'a>) -> bool {
        matches!(value, JsValue::Owned(owned) if Rc::ptr_eq(owned, &self.null_context))
    }

    /// A call's parameters and hash, evaluated in that order.
    fn helper_call<'r>(
        &'r self,
        call: &'a Call,
        frame: &'r Frame<'a>,
        block: Option<(Option<&'a Program>, Option<&'a Program>)>,
        this: JsValue<'a>,
    ) -> HbResult<HelperCall<'a, 'r>> {
        let mut params = Vec::with_capacity(call.params.len());
        for param in &call.params {
            params.push(self.eval_expr(param, frame)?);
        }
        let hash = match &call.hash {
            Some(pairs) => self.eval_hash(pairs, frame)?,
            None => Vec::new(),
        };
        Ok(HelperCall {
            name: &call.path.original,
            params,
            hash,
            this,
            frame,
            block,
            renderer: self,
        })
    }

    /// A mustache, block or sub-expression, classified as Handlebars' compiler
    /// classifies it (`classifySexpr`) and called as its runtime calls it: a helper
    /// (`invokeHelper`, `invokeKnownHelper`), a name that may be a helper or a value
    /// (`invokeAmbiguous`), or a value; a block on a value goes to
    /// `blockHelperMissing`.
    fn eval_call(
        &self,
        call: &'a Call,
        frame: &Frame<'a>,
        kind: CallKind<'a>,
    ) -> HbResult<JsValue<'a>> {
        let path = &call.path;
        let first = path.parts.first().map(String::as_str);
        let simple = path.is_simple();
        let mut is_helper =
            matches!(kind, CallKind::Sexpr) || !call.params.is_empty() || call.hash.is_some();
        let eligible = is_helper || simple;
        let known = first.is_some_and(|name| KNOWN_HELPERS.contains(&name));
        if eligible && !is_helper && known {
            is_helper = true;
        }
        let block = match kind {
            CallKind::Block(program, inverse) => Some((program, inverse)),
            _ => None,
        };
        let this = self.call_context(&frame.context);
        if is_helper {
            let helper_call = self.helper_call(call, frame, block, this)?;
            if let Some(name) = first.filter(|_| known) {
                return self.call_known(name, &helper_call);
            }
            if simple && self.helpers.has(&path.original) {
                return self.call_helper(&path.original, &helper_call);
            }
            if self.lookup_path(path, frame, true).is_truthy() {
                return Err(type_error(&format!("{} is not a function", path.original)));
            }
            return helper_missing(&helper_call);
        }
        if let Some(name) = first.filter(|name| eligible && self.helpers.has(name)) {
            let helper_call = self.helper_call(call, frame, block, this)?;
            return self.call_helper(name, &helper_call);
        }
        let mut value = self.lookup_path(path, frame, false);
        if eligible && value.is_nullish() {
            value = JsValue::Undefined;
        }
        if block.is_none() {
            return Ok(value);
        }
        let helper_call = self.helper_call(call, frame, block, frame.context.clone())?;
        self.block_helper_missing(value, &helper_call)
    }

    /// What the helper called `name` makes. A text counts, also where it is not written but
    /// handed to a partial or to another helper.
    fn call_helper(&self, name: &str, call: &HelperCall<'a, '_>) -> HbResult<JsValue<'a>> {
        let made = self.helpers.call(name, call)?;
        self.take(match &made {
            JsValue::Safe(text) => text.len(),
            made => made.as_str().map_or(0, str::len),
        })?;
        Ok(made)
    }

    fn call_known(&self, name: &str, call: &HelperCall<'a, '_>) -> HbResult<JsValue<'a>> {
        match name {
            "if" | "unless" => {
                if call.params.len() != 1 {
                    return Err(HandlebarsError::new(format!(
                        "#{name} requires exactly one argument"
                    )));
                }
                let conditional = call.param(0);
                let include_zero = call.hash_value("includeZero").is_truthy();
                let falsy = (!include_zero && !conditional.is_truthy()) || conditional.is_empty();
                let rendered = if falsy == (name == "unless") {
                    call.render_block(call.this())?
                } else {
                    call.render_inverse(call.this())?
                };
                Ok(JsValue::string(rendered))
            }
            "with" => {
                if call.params.len() != 1 {
                    return Err(HandlebarsError::new("#with requires exactly one argument"));
                }
                let context = call.param(0);
                let rendered = if context.is_empty() {
                    call.render_inverse(call.this())?
                } else {
                    call.render_block(context)?
                };
                Ok(JsValue::string(rendered))
            }
            "each" => {
                if call.params.len() != 1 {
                    if call.params.len() < 2 || !call.param(1).is_truthy() {
                        return Err(HandlebarsError::new("Must pass iterator to #each"));
                    }
                    return Err(type_error("fn is not a function"));
                }
                self.each(call.param(0), call)
            }
            "lookup" => {
                let object = call.param(0);
                if !call.params.is_empty() && !object.is_truthy() {
                    return Ok(object);
                }
                if call.params.len() != 2 {
                    return Err(type_error(
                        "Cannot read properties of undefined (reading 'lookupProperty')",
                    ));
                }
                Ok(object.lookup(&call.param(1).to_js_string()))
            }
            "log" => Ok(JsValue::Undefined),
            _ => Err(type_error(
                "Cannot read properties of undefined (reading 'call')",
            )),
        }
    }

    /// `blockHelperMissing`: a block named after a value that is no helper.
    fn block_helper_missing(
        &self,
        context: JsValue<'a>,
        call: &HelperCall<'a, '_>,
    ) -> HbResult<JsValue<'a>> {
        if context.as_json() == Some(&Value::Bool(true)) {
            return Ok(JsValue::string(call.render_block(call.this())?));
        }
        if context.is_nullish() || context.as_json() == Some(&Value::Bool(false)) {
            return Ok(JsValue::string(call.render_inverse(call.this())?));
        }
        if let Some(items) = context.as_json().and_then(Value::as_array) {
            if items.is_empty() {
                return Ok(JsValue::string(call.render_inverse(call.this())?));
            }
            return self.each(context, call);
        }
        Ok(JsValue::string(call.render_block(context)?))
    }

    /// `each`: the block once for each item of an array or each key of an object, with
    /// `@index`, `@key`, `@first` and `@last`; the inverse when there is none.
    fn each(&self, context: JsValue<'a>, call: &HelperCall<'a, '_>) -> HbResult<JsValue<'a>> {
        let count = match context.as_json() {
            Some(Value::Array(items)) => items.len(),
            Some(Value::Object(fields)) => fields.len(),
            _ => 0,
        };
        self.take(count.saturating_mul(RUN))?;
        let items: Vec<(JsValue<'a>, JsValue<'a>)> = match (&context, context.as_json()) {
            (_, Some(Value::Array(items))) => (0..items.len())
                .map(|i| (JsValue::number(i as f64), context.lookup(&i.to_string())))
                .collect(),
            (_, Some(Value::Object(_))) | (JsValue::Safe(_) | JsValue::Extended(_), _) => context
                .keys()
                .into_iter()
                .map(|key| (JsValue::string(key.clone()), context.lookup(&key)))
                .collect(),
            _ => Vec::new(),
        };
        let Some((program, _)) = call.block else {
            return Err(type_error(if items.is_empty() {
                "inverse is not a function"
            } else {
                "fn is not a function"
            }));
        };
        if items.is_empty() {
            return Ok(JsValue::string(call.render_inverse(call.this())?));
        }
        let data = create_frame(&call.frame.data);
        let total = items.len();
        let mut rendered = String::new();
        for (index, (key, value)) in items.into_iter().enumerate() {
            data_set(&data, "key", key);
            data_set(&data, "index", JsValue::number(index as f64));
            data_set(&data, "first", JsValue::boolean(index == 0));
            data_set(&data, "last", JsValue::boolean(index + 1 == total));
            rendered.push_str(&self.run_block_program(
                program,
                value,
                Some(Rc::clone(&data)),
                call.frame,
            )?);
        }
        Ok(JsValue::string(rendered))
    }

    /// A block's program called with `context` (`options.fn(context, { data })`):
    /// nothing for a block without one (`noop`). The context is pushed onto the
    /// contexts `../` reads unless it is the one the program was called in.
    fn run_block_program(
        &self,
        program: Option<&'a Program>,
        context: JsValue<'a>,
        data: Option<DataRef<'a>>,
        frame: &Frame<'a>,
    ) -> HbResult<String> {
        let Some(program) = program else {
            return Ok(String::new());
        };
        let keeps_depths = frame.depths.first().is_some_and(|current| {
            context.loosely_equals(current)
                || (self.is_null_context(&context) && current.as_json() == Some(&Value::Null))
        });
        let depths = if keeps_depths {
            Rc::clone(&frame.depths)
        } else {
            let mut depths = Vec::with_capacity(frame.depths.len() + 1);
            depths.push(context.clone());
            depths.extend(frame.depths.iter().cloned());
            Rc::new(depths)
        };
        let inner = Frame {
            context,
            depths,
            data: data.unwrap_or_else(|| Rc::clone(&frame.data)),
            inline: frame.inline.clone(),
        };
        self.run_program(program, inner)
    }
}

/// `helperMissing`: nothing for a name called without parameters, an error for one
/// called with them.
fn helper_missing<'a>(call: &HelperCall<'a, '_>) -> HbResult<JsValue<'a>> {
    if call.params.is_empty() {
        Ok(JsValue::Undefined)
    } else {
        Err(HandlebarsError::new(format!(
            "Missing helper: \"{}\"",
            call.name
        )))
    }
}

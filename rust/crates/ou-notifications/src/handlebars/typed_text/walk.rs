//! A template read the way it is drawn: which value stands at each place, whether it is printed as
//! HTML, and what an email needs for the place to be shown.

use crate::email_templates::{EmailHelpers, PARTIAL_SOURCES, TEMPLATE_SOURCES};
use crate::handlebars::{
    json_to_js_string, Block, Call, Expr, HandlebarsError, Helpers, Partial, PathExpr, Program,
    Stmt, Template,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Every email template and partial.
pub(super) struct Emails {
    pub(super) templates: Vec<(&'static str, Template)>,
    partials: BTreeMap<&'static str, Template>,
    /// The names each partial is given, by all that use it.
    given: BTreeMap<String, BTreeSet<String>>,
}

impl Emails {
    pub(super) fn read() -> Result<Self, HandlebarsError> {
        let mut templates = Vec::new();
        for (name, source) in TEMPLATE_SOURCES {
            templates.push((*name, Template::compile(source)?));
        }
        let mut partials = BTreeMap::new();
        for (name, source) in PARTIAL_SOURCES {
            partials.insert(*name, Template::compile(source)?);
        }
        let mut given = BTreeMap::new();
        let all = templates.iter().map(|(_, template)| template);
        for template in all.chain(partials.values()) {
            note_given(&template.program, &mut given);
        }
        Ok(Self {
            templates,
            partials,
            given,
        })
    }
}

/// Adds the names that `program` gives to partials.
fn note_given(program: &Program, given: &mut BTreeMap<String, BTreeSet<String>>) {
    for stmt in &program.body {
        match stmt {
            Stmt::Partial(partial) => {
                let names = given.entry(partial.name.clone()).or_default();
                names.extend(partial.hash.iter().flatten().map(|(name, _)| name.clone()));
            }
            Stmt::Block(block) => {
                for program in block.program.iter().chain(&block.inverse) {
                    note_given(program, given);
                }
            }
            _ => {}
        }
    }
}

/// A place that shows a value the email is given.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Place {
    /// The value's name: `projectName`, or `incidents[].title` for each item of a list.
    pub(super) value: String,
    pub(super) is_html: bool,
    /// Whether it is read in the email's text, and is not part of a tag, of the page's head or of
    /// the preview, which is hidden.
    pub(super) is_in_text: bool,
    /// What an email that shows it needs.
    pub(super) needs: Vec<Need>,
}

/// What a branch of a template needs of a value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Need {
    pub(super) value: String,
    pub(super) is: Is,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Is {
    Something,
    Nothing,
    Exactly(String),
    Not(String),
}

/// What stands at a place, before an email's values are known.
#[derive(Debug, Clone)]
enum Shown {
    Nothing,
    /// Where an item stands in its list (`@first`).
    Position,
    Words(String),
    Value(String),
    /// What a helper makes of its parameters and its hash.
    Made {
        helper: String,
        params: Vec<Shown>,
        hash: Vec<Shown>,
    },
}

impl Shown {
    /// The values that decide whether this is something, or `None` when it always is.
    fn rests_on(&self) -> Option<Vec<&str>> {
        match self {
            Self::Nothing | Self::Position => Some(Vec::new()),
            Self::Words(words) => words.is_empty().then(Vec::new),
            Self::Value(value) => Some(vec![value]),
            Self::Made { helper, params, .. } => match helper.as_str() {
                "brandName" | "brandNameHtml" | "emailStart" | "emailEnd" => None,
                "concat" => {
                    let mut values = Vec::new();
                    for param in params {
                        values.extend(param.rests_on()?);
                    }
                    Some(values)
                }
                _ => params.first().map_or(Some(Vec::new()), Self::rests_on),
            },
        }
    }

    /// What it takes for this to be something, or to be nothing: `None` when it never is.
    fn needs_to_be(&self, something: bool) -> Option<Vec<Need>> {
        if matches!(self, Self::Position) {
            return Some(Vec::new());
        }
        let Some(values) = self.rests_on() else {
            return something.then(Vec::new);
        };
        if values.is_empty() {
            return (!something).then(Vec::new);
        }
        let need = |value: &str| Need {
            value: value.to_owned(),
            is: if something {
                Is::Something
            } else {
                Is::Nothing
            },
        };
        Some(values.into_iter().map(need).collect())
    }

    /// What it takes for this and `other` to be the same, or not to be: `None` when they never are.
    fn needs_to_equal(&self, other: &Self, equal: bool) -> Result<Option<Vec<Need>>, String> {
        let (shown, words) = match (self, other) {
            (Self::Words(one), Self::Words(two)) => {
                return Ok(((one == two) == equal).then(Vec::new));
            }
            (shown, Self::Words(words)) | (Self::Words(words), shown) => (shown, words.clone()),
            _ => {
                return Err(format!(
                    "these tests do not compare {self:?} with {other:?}"
                ))
            }
        };
        let Self::Value(value) = shown else {
            // Neither nothing nor a sentence that a helper makes is a word like these.
            return Ok((!equal).then(Vec::new));
        };
        let is = if equal {
            Is::Exactly(words)
        } else {
            Is::Not(words)
        };
        let value = value.clone();
        Ok(Some(vec![Need { value, is }]))
    }
}

/// What a name stands for.
enum Scope<'s> {
    /// A value of the email.
    Email,
    /// A value of an item of this list.
    Item(String),
    /// What a partial is given, and else what the name stands for around it.
    Partial {
        given: BTreeMap<&'s str, Shown>,
        /// What others give the partial. Here, these names stand for nothing.
        given_elsewhere: Option<&'s BTreeSet<String>>,
        around: &'s Scope<'s>,
    },
}

impl Scope<'_> {
    /// What `this` is: an item of a list.
    fn item(&self) -> Option<String> {
        match self {
            Self::Email => None,
            Self::Item(list) => Some(format!("{list}[]")),
            Self::Partial { around, .. } => around.item(),
        }
    }
}

/// Where in the HTML the text of a template stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Within {
    Text,
    Comment,
    Tag,
    /// A value of a tag's attribute, up to this mark.
    Quoted(char),
}

impl Within {
    /// Where the HTML stands after `text`.
    fn after(mut self, text: &str) -> Self {
        let mut rest = text;
        while let Some(first) = rest.chars().next() {
            let mut length = first.len_utf8();
            self = match self {
                Self::Text if rest.starts_with("<!--") => Self::Comment,
                Self::Text if first == '<' => Self::Tag,
                Self::Comment if rest.starts_with("-->") => {
                    length = 3;
                    Self::Text
                }
                Self::Tag if first == '>' => Self::Text,
                Self::Tag if matches!(first, '"' | '\'') => Self::Quoted(first),
                Self::Quoted(mark) if first == mark => Self::Tag,
                same => same,
            };
            rest = &rest[length..];
        }
        self
    }
}

/// What stands around a place.
#[derive(Clone, Default)]
struct Around<'a> {
    needs: Vec<Need>,
    /// The partials that the template itself defines.
    inline: BTreeMap<&'a str, &'a Program>,
    is_in_head: bool,
}

impl Around<'_> {
    fn and(&self, needs: Vec<Need>) -> Self {
        let mut around = self.clone();
        around.needs.extend(needs);
        around
    }
}

/// A template read from its start to its end.
pub(super) struct Walk<'a> {
    emails: &'a Emails,
    within: Within,
    pub(super) places: BTreeSet<Place>,
    /// Every value that is read, also where it only decides about something else.
    pub(super) values: BTreeSet<String>,
    /// The values that are lists.
    pub(super) lists: BTreeSet<String>,
    /// The names of a partial that others give it, and this template does not.
    left_out: BTreeSet<String>,
}

impl<'a> Walk<'a> {
    pub(super) fn through(emails: &'a Emails, template: &'a Template) -> Result<Self, String> {
        let mut walk = Self {
            emails,
            within: Within::Text,
            places: BTreeSet::new(),
            values: BTreeSet::new(),
            lists: BTreeSet::new(),
            left_out: BTreeSet::new(),
        };
        walk.program(&template.program, &Scope::Email, &Around::default())?;
        // A partial that is not given a name reads the email's value of that name.
        let unclear = walk.left_out.intersection(&walk.values).next().cloned();
        match unclear {
            Some(name) => Err(format!("a partial reads {name}, and nobody gives it here")),
            None => Ok(walk),
        }
    }

    fn program(
        &mut self,
        program: &'a Program,
        scope: &Scope<'_>,
        around: &Around<'a>,
    ) -> Result<(), String> {
        let mut around = around.clone();
        for stmt in &program.body {
            let Stmt::Block(block) = stmt else { continue };
            let name = block.call.params.first();
            if let (true, Some(Expr::Literal(Value::String(name)))) = (block.is_decorator, name) {
                let program = block.program.as_ref().ok_or("an empty partial")?;
                around.inline.insert(name, program);
            }
        }
        for stmt in &program.body {
            match stmt {
                Stmt::Content(content) => self.within = self.within.after(&content.value),
                Stmt::Comment(_) => {}
                Stmt::Mustache(mustache) => {
                    let call = &mustache.call;
                    let is_name = call.params.is_empty() && call.hash.is_none();
                    let shown = if is_name && !EmailHelpers.has(&call.path.original) {
                        self.value(&call.path, scope)?
                    } else {
                        self.made(call, scope)?
                    };
                    self.print(&shown, !mustache.escaped, &around)?;
                }
                Stmt::Block(block) if block.is_decorator => {}
                Stmt::Block(block) => self.block(block, scope, &around)?,
                Stmt::Partial(partial) => self.partial(partial, scope, &around)?,
            }
        }
        Ok(())
    }

    fn block(
        &mut self,
        block: &'a Block,
        scope: &Scope<'_>,
        around: &Around<'a>,
    ) -> Result<(), String> {
        let name = block.call.path.original.as_str();
        let mut params = Vec::new();
        for param in &block.call.params {
            params.push(self.shown(param, scope)?);
        }
        let mut item = None;
        let (drawn, drawn_else) = match (name, params.as_slice()) {
            ("if" | "unless", [shown]) => {
                let is_if = name == "if";
                (shown.needs_to_be(is_if), shown.needs_to_be(!is_if))
            }
            ("ifCond" | "ifNotCond", [one, two]) => {
                let is_if = name == "ifCond";
                let same = one.needs_to_equal(two, is_if)?;
                (same, one.needs_to_equal(two, !is_if)?)
            }
            ("each", [list @ Shown::Value(name)]) => {
                self.lists.insert(name.clone());
                item = Some(Scope::Item(name.clone()));
                (list.needs_to_be(true), list.needs_to_be(false))
            }
            ("detailCardDivider", []) => (Some(Vec::new()), None),
            _ => return Err(format!("these tests do not read the block {name}")),
        };
        let before = self.within;
        let mut after = None;
        if let (Some(needs), Some(program)) = (drawn, &block.program) {
            let scope = item.as_ref().unwrap_or(scope);
            self.program(program, scope, &around.and(needs))?;
            after = Some(self.within);
        }
        self.within = before;
        if let (Some(needs), Some(program)) = (drawn_else, &block.inverse) {
            self.program(program, scope, &around.and(needs))?;
        }
        // Both ways end at the same place of the HTML.
        if let Some(after) = after {
            self.within = after;
        }
        Ok(())
    }

    fn partial(
        &mut self,
        partial: &'a Partial,
        scope: &Scope<'_>,
        around: &Around<'a>,
    ) -> Result<(), String> {
        let name = partial.name.as_str();
        let is_drawn_here = match &partial.context {
            None => true,
            Some(Expr::Path(path)) => path.original == "this",
            Some(_) => false,
        };
        if !is_drawn_here {
            return Err(format!("these tests do not read what {name} is drawn with"));
        }
        let mut given = BTreeMap::new();
        for (name, value) in partial.hash.iter().flatten() {
            given.insert(name.as_str(), self.shown(value, scope)?);
        }
        let emails = self.emails;
        let program = match around.inline.get(name) {
            Some(program) => *program,
            None => {
                let partial = emails.partials.get(name);
                &partial.ok_or_else(|| format!("no partial {name}"))?.program
            }
        };
        let inside = Scope::Partial {
            given,
            given_elsewhere: emails.given.get(name),
            around: scope,
        };
        let mut around = around.clone();
        around.is_in_head |= name == "Header";
        self.program(program, &inside, &around)
    }

    fn shown(&mut self, expr: &Expr, scope: &Scope<'_>) -> Result<Shown, String> {
        match expr {
            Expr::Undefined | Expr::Literal(Value::Null) => Ok(Shown::Nothing),
            Expr::Literal(words) => Ok(Shown::Words(json_to_js_string(words))),
            Expr::Sub(call) => self.made(call, scope),
            Expr::Path(path) => self.value(path, scope),
        }
    }

    fn made(&mut self, call: &Call, scope: &Scope<'_>) -> Result<Shown, String> {
        let mut params = Vec::new();
        for param in &call.params {
            params.push(self.shown(param, scope)?);
        }
        let mut hash = Vec::new();
        for (_, value) in call.hash.iter().flatten() {
            hash.push(self.shown(value, scope)?);
        }
        Ok(Shown::Made {
            helper: call.path.original.clone(),
            params,
            hash,
        })
    }

    fn value(&mut self, path: &PathExpr, scope: &Scope<'_>) -> Result<Shown, String> {
        let unread = || format!("these tests do not read {}", path.original);
        let shown = match (path.data, path.depth, path.parts.as_slice()) {
            (false, 0, []) => Shown::Value(scope.item().ok_or_else(unread)?),
            (false, 0, [name]) => self.named(name, scope),
            (false, 0, [name, rest @ ..]) => match self.named(name, scope) {
                Shown::Value(value) => Shown::Value(format!("{value}.{}", rest.join("."))),
                _ => return Err(unread()),
            },
            (true, 0, [root, name @ ..]) if root == "root" && !name.is_empty() => {
                Shown::Value(name.join("."))
            }
            (true, 0, [place]) if matches!(place.as_str(), "first" | "last" | "index") => {
                Shown::Position
            }
            _ => return Err(unread()),
        };
        if let Shown::Value(value) = &shown {
            self.values.insert(value.clone());
        }
        Ok(shown)
    }

    /// What `name` stands for in `scope`.
    fn named(&mut self, name: &str, scope: &Scope<'_>) -> Shown {
        match scope {
            Scope::Email => Shown::Value(name.to_owned()),
            Scope::Item(list) => Shown::Value(format!("{list}[].{name}")),
            Scope::Partial {
                given,
                given_elsewhere,
                around,
            } => match given.get(name) {
                Some(shown) => shown.clone(),
                None if given_elsewhere.is_some_and(|names| names.contains(name)) => {
                    self.left_out.insert(name.to_owned());
                    Shown::Nothing
                }
                None => self.named(name, around),
            },
        }
    }

    /// Notes the values in what is printed: as HTML, or escaped.
    fn print(&mut self, shown: &Shown, is_html: bool, around: &Around<'_>) -> Result<(), String> {
        let (helper, params, hash) = match shown {
            Shown::Nothing | Shown::Position | Shown::Words(_) => return Ok(()),
            Shown::Value(value) => {
                self.note(value, is_html, around);
                return Ok(());
            }
            Shown::Made {
                helper,
                params,
                hash,
            } => (helper.as_str(), params.as_slice(), hash),
        };
        let (params, is_html) = match helper {
            "detailCardStart"
            | "detailCardEnd"
            | "emailStart"
            | "emailEnd"
            | "emailValueDirAttribute" => return Ok(()),
            "brandName" | "brandNameHtml" => {
                let is_html = is_html && helper == "brandName";
                self.note("brandProductName", is_html, around);
                return Ok(());
            }
            "concat" | "t" | "tt" | "tNumber" => (params, is_html),
            // Its third parameter is a count, which chooses one of the two sentences before it.
            "tp" => (params.get(..2).unwrap_or(params), is_html),
            "emailHtmlValue" => (params, true),
            "tHtml" | "ttHtml" | "ttMailtoHtml" | "linesHtml" | "textWithLinksHtml" => {
                (params, false)
            }
            _ => return Err(format!("say here how the helper {helper} prints")),
        };
        for shown in params.iter().chain(hash) {
            self.print(shown, is_html, around)?;
        }
        Ok(())
    }

    fn note(&mut self, value: &str, is_html: bool, around: &Around<'_>) {
        self.values.insert(value.to_owned());
        let is_read = value != "preheader" && !around.is_in_head;
        self.places.insert(Place {
            value: value.to_owned(),
            is_html,
            is_in_text: is_read && self.within == Within::Text,
            needs: around.needs.clone(),
        });
    }
}

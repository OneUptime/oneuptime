//! Single-pass non-recursive template engine (`VMAPI.ts` / `TemplateSyntax.ts` parity):
//! - `{{local.variables...}}`, `{{local.components.<id>.returnValues...}}`, `{{global.variables...}}`
//! - Dot paths, dotted-key fallback, `[0]` and `[last]` array indexing
//! - Nested `{{#each path}}...{{/each}}` with hard **100-block** cap + `{{@index}}`/`{{this}}`
//! - Context-aware `JSONValueSlots` distinguishing inside-JSON-string vs bare JSON value slots
//! - An ID, a date or another value of a record with its type (`{"_type": "DateTime", "value": ...}`)
//!   is written into text as its `value`, so that `{{...model.createdAt}}` gives what
//!   `{{...model.createdAt.value}}` gives. Node writes the object's JSON there, which no text was
//!   ever meant to hold. Where JSON expects a value it is the object, as on Node, which a script
//!   reads as `args.createdAt.value`
//! - `EmptyValueOptions` for null / out-of-bounds traversals
//! - NEVER rescans substituted output (second-order template injection prevention)
//! - Just-In-Time OAuth 2.0 variable refresh before step execution

use crate::js::{self, JsonValue, View};
use crate::json_tolerant::parse_tolerant;
use crate::types::{WorkflowError, WorkflowVariable, WorkflowVariableType};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Utc};
use ou_config::js::is_line_terminator;
use ou_config::js_json::{self, JsObject, JsValue};
use ou_config::placeholders::{self, closing_braces, placeholders, Placeholder};
use ou_config::{each_once, TextRoom, TextTooLong};
use ou_db_pg::{unwrap_typed_wire_scalar, DbError, InteractionProps};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};
use std::fmt::{self, Debug};
use std::rc::Rc;
use std::time::{Duration, Instant};

const DEBUG_REDACTED: &str = "[REDACTED]";

/// Maximum `{{#each}}` blocks expanded per template rendering pass (`VMAPI.ts`).
pub const MAX_EACH_BLOCKS_PER_EXPANSION: usize = 100;

/// How much the settings of a step may come to once their placeholders are filled in, in MB.
pub(crate) const MAX_SETTINGS_MB: usize = 256;

/// What a value written, or a round of a loop, counts for beside its text.
const PIECE: usize = 128;

/// The longest a JIT OAuth 2.0 token request may take
/// (`OAUTH2_TOKEN_REQUEST_TIMEOUT_IN_MS` of `OAuth2TokenClient.ts`, 20 s).
pub const OAUTH2_TOKEN_REQUEST_TIMEOUT_IN_MS: u64 = 20_000;

/// The least a token request is given, however little of the run is left
/// (1 s).
pub const OAUTH2_TOKEN_REQUEST_MIN_TIMEOUT_IN_MS: u64 = 1_000;

/// Default leeway before OAuth 2.0 token expiry that triggers a JIT refresh (`60 s`).
pub const OAUTH2_REFRESH_LEEWAY_SECS: i64 = 60;

/// Storage map structure mirrored from `RunWorkflow.ts`:
/// `{ local: { variables, components: { <id>: { returnValues } } }, global: { variables } }`.
#[derive(Clone, Default)]
pub struct StorageMap {
    /// Local workflow variables (`local.variables.<name>`).
    pub local_variables: BTreeMap<String, Value>,
    /// Component return values (`local.components.<id>.returnValues.<field>`).
    pub components: BTreeMap<String, JsValue>,
    /// Project-wide global variables (`global.variables.<name>`).
    pub global_variables: BTreeMap<String, Value>,
    /// When each OAuth 2.0 variable's access token was fetched, by variable
    /// id, as far as this run knows (`oauthLastRefreshedAt`): a token the
    /// identity provider gave no expiry for will do for the rest of the run
    /// once it was fetched at or after the run started. The store does not
    /// load the column, so a run starts knowing of none.
    pub oauth_token_refreshed_at: BTreeMap<String, DateTime<Utc>>,
}

impl fmt::Debug for StorageMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let local_keys: Vec<&String> = self.local_variables.keys().collect();
        let component_keys: Vec<&String> = self.components.keys().collect();
        let global_keys: Vec<&String> = self.global_variables.keys().collect();
        f.debug_struct("StorageMap")
            .field("local_variable_keys", &local_keys)
            .field("component_keys", &component_keys)
            .field("global_variable_keys", &global_keys)
            .field("values", &DEBUG_REDACTED)
            .field("oauth_token_refreshed_at", &self.oauth_token_refreshed_at)
            .finish()
    }
}

impl StorageMap {
    /// Converts this storage map into its canonical JSON object shape for path lookups.
    pub fn to_json_object(&self) -> JsObject {
        fn object(name: &str, holds: JsObject) -> JsObject {
            JsObject::from_iter([(name.to_string(), holds.into())])
        }
        fn variables(of: &BTreeMap<String, Value>) -> JsObject {
            let named = of
                .iter()
                .map(|(name, value)| (name.clone(), value.into()))
                .collect();
            object("variables", named)
        }
        let components = self
            .components
            .iter()
            .map(|(id, return_values)| {
                let entry = [("returnValues".to_string(), return_values.clone())];
                (id.clone(), JsObject::from_iter(entry).into())
            })
            .collect::<JsObject>();
        let mut local = variables(&self.local_variables);
        local.insert("components".to_string(), components.into());
        let mut root = object("local", local);
        root.insert(
            "global".to_string(),
            variables(&self.global_variables).into(),
        );
        root
    }
}

/// Stands for the item of a list that a loop is at, in a path that starts at the storage map:
/// `{{title}}` in a loop over `local.components.x.returnValues.models` reads
/// `local.components.x.returnValues.models[].title`.
pub(crate) const ANY_ITEM: &str = "[]";

/// Whether a reference that found nothing is empty, by its path as it is written and as it starts
/// at the storage map.
type IsEmptyPath<'o> = dyn Fn(&str, &str) -> bool + 'o;

/// Configures empty-value resolution (`EmptyValueOptions` in `VMAPI.ts`).
#[derive(Clone, Default)]
pub struct EmptyValueOptions<'o> {
    /// Whether a reference that found nothing, and ran into nothing on its way, is empty all the
    /// same, such as a field that a step does not pass on (`isEmptyPath`). It is asked with the
    /// path as it is written, and as it starts at the storage map.
    is_empty_path: Option<&'o IsEmptyPath<'o>>,
    /// The paths that came through empty, as they are written (`onEmptyValue`).
    pub recorded_empty_paths: Vec<String>,
}

impl Debug for EmptyValueOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmptyValueOptions")
            .field("recorded_empty_paths", &self.recorded_empty_paths)
            .finish_non_exhaustive()
    }
}

impl<'o> EmptyValueOptions<'o> {
    /// Options that ask `is_empty_path` about a reference that found nothing: with its path as it
    /// is written, and as it starts at the storage map.
    pub fn new(is_empty_path: &'o IsEmptyPath<'o>) -> Self {
        Self {
            is_empty_path: Some(is_empty_path),
            recorded_empty_paths: Vec::new(),
        }
    }

    /// Whether `path` is empty in one of the `items` that the loops around it are at, or in the
    /// storage map.
    fn is_empty(&self, items: &[Rc<str>], path: &str) -> bool {
        self.is_empty_path.is_some_and(|is_empty| {
            let in_item = |item: &Rc<str>| is_empty(path, &format!("{item}.{path}"));
            items.iter().any(in_item) || is_empty(path, path)
        })
    }
}

/// A JSON, Query or Select argument whose text does not read as JSON: why,
/// and the text.
#[derive(Clone, PartialEq, Eq)]
pub struct UnreadableJsonArgument {
    /// What the JSON reader said.
    pub reason: String,
    /// The text, once its placeholders were filled in.
    pub text: String,
}

impl fmt::Debug for UnreadableJsonArgument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnreadableJsonArgument")
            .field("reason", &self.reason)
            .field("text", &DEBUG_REDACTED)
            .finish()
    }
}

/// Why a step's argument cannot be handed to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnusableArgument {
    /// Its text does not read as JSON.
    Unreadable(UnreadableJsonArgument),
    /// There is no room for what its placeholders make of it.
    TooLong(TextTooLong),
}

impl From<TextTooLong> for UnusableArgument {
    fn from(too_long: TextTooLong) -> Self {
        Self::TooLong(too_long)
    }
}

/// Single-pass non-recursive template interpolation engine.
#[derive(Debug, Default, Clone, Copy)]
pub struct TemplateEngine;

impl TemplateEngine {
    /// `VMUtil.replaceValueInPlace`: `value` with every placeholder and
    /// `{{#each}}` block in it filled from `storage`, in one pass that never
    /// reads what it wrote again.
    ///
    /// - Text that is a single placeholder (white space around it aside)
    ///   that names a value is that value: a number, true or false or null
    ///   as it is, an object or a list as indented JSON text, and in an
    ///   argument that is not JSON a date or an ID with its type as what it
    ///   holds.
    /// - Other text is rendered as text, or as a JSON document with
    ///   `is_json`, where each value is written for where it stands in it.
    /// - An object or a list is rendered as the JSON document
    ///   `JSON.stringify` makes of it, then read back (the rendered text
    ///   when it no longer reads as JSON).
    /// - A number, true or false, or null is given back as it is.
    ///
    /// With `empty_values`, a path that runs into nothing (a null on its
    /// way, an index past the end of a list) or that the options name as
    /// empty is a value with nothing in it, written as nothing in text, and
    /// is recorded.
    fn replace_value_in_place(
        storage: &JsObject,
        value: &Value,
        is_json: bool,
        empty_values: Option<&mut EmptyValueOptions>,
        room: &TextRoom,
    ) -> Result<JsValue, TextTooLong> {
        match value {
            Value::String(template) => {
                Self::replace_in_text(storage, template, is_json, empty_values, room)
            }
            Value::Array(_) | Value::Object(_) => {
                let template = js::json_stringify(value);
                if !has_placeholder_braces(&template) {
                    return Ok(value.into());
                }
                let rendered =
                    render_template(storage, &template, Document::Json, empty_values, room)?;
                room.take_value_of(&rendered)?;
                Ok(js_json::parse(&rendered).unwrap_or(JsValue::String(rendered)))
            }
            other => Ok(other.into()),
        }
    }

    /// `replaceValueInPlace` of a text template, as text (`String(result)`):
    /// a single placeholder naming a number or null is that number's text or
    /// `null`. A template that comes to more than a step takes stays as it is
    /// written.
    #[cfg(any(test, feature = "testkit"))]
    pub fn render_string(
        storage: &JsObject,
        template: &str,
        is_json: bool,
        empty_values: Option<&mut EmptyValueOptions>,
    ) -> String {
        let room = TextRoom::of_megabytes(MAX_SETTINGS_MB);
        Self::replace_in_text(storage, template, is_json, empty_values, &room).map_or_else(
            |_| template.to_string(),
            |value| js::value_to_string(&value),
        )
    }

    /// A step's argument as `getComponentArguments` resolves it:
    /// [`TemplateEngine::replace_value_in_place`], then, for a JSON, Query or
    /// Select argument (`is_json_arg`) that came out as text, that text read
    /// as JSON. Text that does not read as JSON is refused with why, as
    /// Node's `JSON.parse` refuses it and fails the run; a value Node skips
    /// as empty (`!argument`) is never read, and is given as it is. All the
    /// arguments of a step share the `room` for what they come to, with what
    /// text that holds JSON is once it is read.
    ///
    /// # Errors
    /// Why the step cannot have the argument.
    pub fn render_value(
        storage: &JsObject,
        value: &Value,
        is_json_arg: bool,
        empty_values: Option<&mut EmptyValueOptions>,
        room: &TextRoom,
    ) -> Result<JsValue, UnusableArgument> {
        let is_read = is_json_arg && js::is_truthy(value);
        let filled = Self::replace_value_in_place(storage, value, is_json_arg, empty_values, room)?;
        let JsValue::String(text) = filled else {
            return Ok(filled);
        };
        if is_read || holds_json(&text) {
            room.take_value_of(&text)?;
        }
        if !is_read {
            return Ok(JsValue::String(text));
        }
        parse_tolerant(&text)
            .map_err(|reason| UnusableArgument::Unreadable(UnreadableJsonArgument { reason, text }))
    }

    /// An argument that is text and that its step reads as JSON itself, such as the headers of a
    /// request. Where a list or an object is written in it, a value between quotes stays the text
    /// of its string. A value that no quotes stand around goes in as it is where that gives JSON,
    /// such as more items of a list, and as JSON where it does not. Any other argument is
    /// [`TemplateEngine::render_value`] of one that is not JSON.
    ///
    /// # Errors
    /// Why the step cannot have the argument.
    pub(crate) fn render_json_text(
        storage: &JsObject,
        value: &Value,
        mut empty_values: Option<&mut EmptyValueOptions>,
        room: &TextRoom,
    ) -> Result<JsValue, UnusableArgument> {
        let template = match value {
            Value::String(text) if has_placeholder_braces(text) && is_written_as_json(text) => text,
            _ => return Self::render_value(storage, value, false, empty_values, room),
        };
        let mut filled = |document| {
            let empty_values = empty_values.as_deref_mut();
            let text = render_template(storage, template, document, empty_values, room)?;
            room.take_value_of(&text)?;
            Ok::<_, TextTooLong>(text)
        };
        let mut text = filled(Document::JsonOfText)?;
        if parse_tolerant(&text).is_err() {
            text = filled(Document::Json)?;
        }
        Ok(JsValue::String(text))
    }

    fn replace_in_text(
        storage: &JsObject,
        template: &str,
        is_json: bool,
        mut empty_values: Option<&mut EmptyValueOptions>,
        room: &TextRoom,
    ) -> Result<JsValue, TextTooLong> {
        if !has_placeholder_braces(template) {
            return Ok(JsValue::String(template.to_string()));
        }
        // Asked of the template as written, before any loop is expanded.
        let whole = placeholders(template)
            .next()
            .filter(|first| first.text == js::js_trim(template))
            .and_then(|first| {
                find_value(
                    &[Record::Map(storage)],
                    &[],
                    js::js_trim(first.inner),
                    empty_values.as_deref_mut(),
                    room,
                )
            });
        let Some(found) = whole else {
            let document = if is_json {
                Document::Json
            } else {
                Document::Text
            };
            return render_template(storage, template, document, empty_values, room)
                .map(JsValue::String);
        };
        let value = match is_json {
            true => Cow::Borrowed(found.value()),
            false => without_type(found.value()),
        };
        make_room_for(&value, room)?;
        Ok(match value.as_ref() {
            JsValue::Array(_) | JsValue::Object(_) => {
                JsValue::String(js_json::stringify_indented(&value))
            }
            _ => value.into_owned(),
        })
    }
}

// ============================================================================
// Rendering
// ============================================================================

/// Whether the text holds both `{{` and `}}`, without which
/// `replaceValueInPlace` leaves it as it is.
fn has_placeholder_braces(text: &str) -> bool {
    text.contains("{{") && text.contains("}}")
}

/// Whether text reads as more than one value of JSON, if it is any.
fn holds_json(text: &str) -> bool {
    js::js_trim(text).starts_with(['{', '['])
}

/// Whether text is written as a list or an object of JSON: it reads as one with a number for each
/// of its placeholders, and each loop once around.
fn is_written_as_json(text: &str) -> bool {
    let mut example = String::with_capacity(text.len());
    let mut position = 0;
    for placeholder in placeholders(text) {
        example.push_str(&text[position..placeholder.start]);
        let inner = js::js_trim(placeholder.inner);
        if !inner.starts_with("#each") && inner != "/each" {
            example.push('1');
        }
        position = placeholder.end;
    }
    example.push_str(&text[position..]);
    let read = parse_tolerant(&example);
    matches!(read, Ok(JsValue::Array(_) | JsValue::Object(_)))
}

/// Takes the room `value` needs once it is written as text or as JSON.
fn make_room_for(value: &JsValue, room: &TextRoom) -> Result<(), TextTooLong> {
    match value {
        JsValue::String(text) => room.take(text.len()),
        JsValue::Array(_) | JsValue::Object(_) => room.take_json(value),
        JsValue::Null | JsValue::Bool(_) | JsValue::Number(_) => Ok(()),
    }
}

/// What a template is, which says how a value is written into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Document {
    /// Text.
    Text,
    /// JSON: a value inside a string as its text, any other as JSON.
    Json,
    /// JSON, but a value outside of a string is written as in text.
    JsonOfText,
}

/// The template rendered in one walk (`replaceValueInPlace` past its
/// single-placeholder case): its `{{#each}}` blocks expanded and its other
/// placeholders filled from `storage`, values written for where they stand
/// in it when it is a JSON document.
fn render_template(
    storage: &JsObject,
    template: &str,
    document: Document,
    empty_values: Option<&mut EmptyValueOptions>,
    room: &TextRoom,
) -> Result<String, TextTooLong> {
    room.take(template.len())?;
    let empty_as_blank = empty_values.is_some();
    let mut render = Render {
        is_json_document: document != Document::Text,
        empty_as_blank,
        empty_values,
        room,
    };
    let scope = EachLoopScope {
        lookup_chain: vec![Record::Map(storage)],
        each_path_scope: vec![Layer::Object(storage)],
        items: Vec::new(),
        this_element: None,
    };
    let mut budget = MAX_EACH_BLOCKS_PER_EXPANSION;
    let rendered = render.render_each_loops(template, &scope, &mut budget, 0)?;
    // Nothing is left where a name could not be looked up: it is not one that names nothing.
    room.look_through(0)?;
    rendered.fill(document, empty_as_blank, room)
}

/// What the names in a loop's body are read in (`EachLoopScope`).
#[derive(Debug, Clone)]
struct EachLoopScope<'a> {
    /// Where a name is looked for, in turn: the element, the elements of
    /// the loops around it, then the storage map.
    lookup_chain: Vec<Record<'a, 'a>>,
    /// What a nested `{{#each path}}` is read in:
    /// `{...scope, ...element}` for each element that is an object or a
    /// list, newest first, over the storage map.
    each_path_scope: Vec<Layer<'a>>,
    /// Where the elements of `lookup_chain` are in the storage map, for the
    /// empty-value options.
    items: Vec<Rc<str>>,
    /// The plain value `{{this}}` stands for, from the outermost loop over
    /// plain values.
    this_element: Option<&'a JsValue>,
}

impl EachLoopScope<'_> {
    /// Where the items of the list are that a nested `{{#each path}}` names.
    fn items_of(&self, path: &str) -> Rc<str> {
        let name = path.split(['.', '[']).next().unwrap_or_default();
        let holds_it = |layer: &Layer<'_>| layer.own(name).is_some();
        let around = self.each_path_scope.iter().position(holds_it);
        match around.and_then(|at| self.items.get(at)) {
            Some(item) => format!("{item}.{path}{ANY_ITEM}").into(),
            None => format!("{path}{ANY_ITEM}").into(),
        }
    }
}

/// One rendering: how values are written, the empty-value options, and the
/// room for what comes of it.
struct Render<'r, 'o> {
    /// Values go into a JSON document, each as a slot.
    is_json_document: bool,
    /// Null written as nothing (`writeValueAsTextOrNothing`).
    empty_as_blank: bool,
    empty_values: Option<&'r mut EmptyValueOptions<'o>>,
    room: &'r TextRoom,
}

impl Render<'_, '_> {
    /// `getValueWriter`: into a JSON document a value goes as a slot, into
    /// anything else as text.
    fn write<'a>(&self, value: Found<'a>, out: &mut Rendered<'a>) -> Result<(), TextTooLong> {
        self.room.take(PIECE)?;
        if self.is_json_document {
            out.pieces.push(Piece::Slot(value));
        } else {
            let text = write_value_as_text(value.value(), self.empty_as_blank, self.room)?;
            out.push_text(&text);
        }
        Ok(())
    }

    /// `renderEachLoops`: the template walked once, front to back. Each
    /// block found in its own text is expanded for every item of the list
    /// its path names, and the text around the blocks is filled in; nothing
    /// written is read again. At most `budget` blocks are expanded; a loop
    /// over objects or lists gives each element a budget of its own, one
    /// over plain values shares this one. `loops_around` loops hold the
    /// template: each is a step of the stack, so within as many as one
    /// budget expands, those further in stay as they are written.
    fn render_each_loops<'a>(
        &mut self,
        template: &str,
        scope: &EachLoopScope<'a>,
        budget: &mut usize,
        loops_around: usize,
    ) -> Result<Rendered<'a>, TextTooLong> {
        let is_root = loops_around == 0;
        let mut output = Rendered::default();
        let mut pending_text = String::new();
        let mut position = 0;

        while *budget > 0 && loops_around < MAX_EACH_BLOCKS_PER_EXPANSION {
            let Some(open) = find_each_opening(template, position) else {
                break;
            };
            *budget -= 1;
            pending_text.push_str(&template[position..open.start]);

            let Some((body_end, block_end)) = find_each_closing(template, open.end) else {
                // Unmatched: the tag is dropped, and the walk goes on after it.
                position = open.end;
                continue;
            };
            position = block_end;

            let array_path = js::js_trim(open.inner);
            let Some(Found::Data(JsValue::Array(items))) = deep_find_in(
                Record::Spread(&scope.each_path_scope),
                array_path,
                self.room,
            ) else {
                // Not a list: the block renders as nothing.
                continue;
            };

            let body = &template[open.end..body_end];
            let asks = self.empty_values.is_some();
            let these_items = asks.then(|| scope.items_of(array_path));
            let mut expanded = Rendered::default();
            for (index, element) in items.iter().enumerate() {
                self.room.take(PIECE + body.len())?;
                // This loop's index, nested blocks included; only digits go in.
                let body = body.replace("{{@index}}", &index.to_string());
                let layer = match element {
                    JsValue::Object(object) => Some(Layer::Object(object)),
                    JsValue::Array(items) => Some(Layer::List(items)),
                    _ => None,
                };
                let rendered = match layer {
                    // An object (a list is one too) is looked in first, and
                    // the scopes around it after.
                    Some(layer) => {
                        let element_scope = EachLoopScope {
                            lookup_chain: std::iter::once(Record::Data(element))
                                .chain(scope.lookup_chain.iter().copied())
                                .collect(),
                            each_path_scope: std::iter::once(layer)
                                .chain(scope.each_path_scope.iter().copied())
                                .collect(),
                            items: these_items.iter().chain(&scope.items).cloned().collect(),
                            this_element: scope.this_element,
                        };
                        let mut element_budget = MAX_EACH_BLOCKS_PER_EXPANSION;
                        self.render_each_loops(
                            &body,
                            &element_scope,
                            &mut element_budget,
                            loops_around + 1,
                        )?
                    }
                    // A plain value is what `{{this}}` stands for, unless a
                    // loop over plain values around this one set it already.
                    None => {
                        let plain_scope = EachLoopScope {
                            this_element: scope.this_element.or(Some(element)),
                            ..scope.clone()
                        };
                        self.render_each_loops(&body, &plain_scope, budget, loops_around + 1)?
                    }
                };
                expanded.append(rendered);
            }

            // Text either side of a block that rendered nothing is one run.
            if !expanded.is_empty() {
                output.append(self.render_text(&pending_text, scope, is_root)?);
                pending_text.clear();
                output.append(expanded);
            }
        }

        pending_text.push_str(&template[position..]);
        output.append(self.render_text(&pending_text, scope, is_root)?);
        Ok(output)
    }

    /// A run of the template's own text with its placeholders filled in:
    /// at the top level every placeholder (`replaceTemplatePlaceholders`),
    /// in a loop's body every one that is not a loop's own tag, `{{this}}`
    /// taken out first (`replaceLoopVariables`).
    fn render_text<'a>(
        &mut self,
        text: &str,
        scope: &EachLoopScope<'a>,
        is_root: bool,
    ) -> Result<Rendered<'a>, TextTooLong> {
        let Some(this_element) = scope.this_element else {
            return self.replace_names(text, scope, !is_root);
        };
        let mut out = Rendered::default();
        for (index, piece) in text.split("{{this}}").enumerate() {
            let rendered = self.replace_names(piece, scope, true)?;
            if index > 0 {
                self.write(Found::Data(this_element), &mut out)?;
            }
            out.append(rendered);
        }
        Ok(out)
    }

    fn replace_names<'a>(
        &mut self,
        text: &str,
        scope: &EachLoopScope<'a>,
        skip_loop_tags: bool,
    ) -> Result<Rendered<'a>, TextTooLong> {
        let mut out = Rendered::default();
        let mut position = 0;
        while let Some(placeholder) = find_next_placeholder(text, position, skip_loop_tags) {
            out.push_text(&text[position..placeholder.start]);
            let path = js::js_trim(placeholder.inner);
            let empty_values = self.empty_values.as_deref_mut();
            match find_value(
                &scope.lookup_chain,
                &scope.items,
                path,
                empty_values,
                self.room,
            ) {
                Some(found) => self.write(found, &mut out)?,
                // Not found: left as written.
                None => out.push_text(placeholder.text),
            }
            position = placeholder.end;
        }
        out.push_text(&text[position..]);
        Ok(out)
    }
}

/// `findValue`: what `path` names, looked for in each candidate in turn.
/// A value found is never changed by the empty-value options. With them, a
/// path that found nothing but ran into nothing in a candidate, or that
/// they say is empty there, is null; every null is recorded. `items` says
/// where the candidates are that are items of a loop.
fn find_value<'a>(
    candidates: &[Record<'_, 'a>],
    items: &[Rc<str>],
    path: &str,
    empty_values: Option<&mut EmptyValueOptions>,
    room: &TextRoom,
) -> Option<Found<'a>> {
    for candidate in candidates {
        if let Some(found) = deep_find_in(*candidate, path, room) {
            if found.value().is_null() {
                if let Some(options) = empty_values {
                    options.recorded_empty_paths.push(path.to_string());
                }
            }
            return Some(found);
        }
    }
    let options = empty_values?;
    let is_empty = candidates
        .iter()
        .any(|candidate| runs_into_nothing_in(*candidate, path))
        || options.is_empty(items, path);
    if !is_empty {
        return None;
    }
    options.recorded_empty_paths.push(path.to_string());
    Some(Found::Made(JsValue::Null))
}

/// The `{{/each}}` closing the block whose body starts at `body_start`, as
/// `renderEachLoops` pairs them: counting the `{{#each ` (one space) met
/// before it as nested openings. Where the body ends and the block ends.
fn find_each_closing(template: &str, body_start: usize) -> Option<(usize, usize)> {
    const NESTED_OPENING: &str = "{{#each ";
    const CLOSING: &str = "{{/each}}";
    let mut depth = 1;
    let mut search = body_start;
    let mut close = search + template[search..].find(CLOSING)?;
    loop {
        if let Some(open) = template[search..close].find(NESTED_OPENING) {
            depth += 1;
            search += open + NESTED_OPENING.len();
            continue;
        }
        depth -= 1;
        if depth == 0 {
            return Some((close, close + CLOSING.len()));
        }
        search = close + CLOSING.len();
        close = search + template[search..].find(CLOSING)?;
    }
}

// ============================================================================
// JSON documents
// ============================================================================

/// What a rendering wrote: its text, and in a JSON document a slot for each
/// value (`JSONValueSlots` in `VMAPI.ts`).
///
/// Whether a value of a JSON document goes in as text inside a string
/// literal (`"title": "{{x}}"`) or as JSON (`"data": {{x}}`), only the text
/// around it can say, and only once the loops are expanded. So each value
/// is kept in a slot until the document is whole, and [`Rendered::fill`]
/// writes it for where its slot stands. The text a slot is read against is
/// the template's own: a quote inside a value never ends a string. Node
/// marks a slot in the text with a random marker and finds it again; here
/// it is a piece of its own. Node also knows double quotes only; most steps
/// read JSON5, so a value keeps to a string in single quotes here too.
#[derive(Debug, Default)]
struct Rendered<'a> {
    pieces: Vec<Piece<'a>>,
}

#[derive(Debug)]
enum Piece<'a> {
    Text(String),
    Slot(Found<'a>),
}

impl<'a> Rendered<'a> {
    fn push_text(&mut self, text: &str) {
        match self.pieces.last_mut() {
            Some(Piece::Text(last)) => last.push_str(text),
            _ => self.pieces.push(Piece::Text(text.to_string())),
        }
    }

    fn append(&mut self, other: Rendered<'a>) {
        for piece in other.pieces {
            match piece {
                Piece::Text(text) => self.push_text(&text),
                slot @ Piece::Slot(_) => self.pieces.push(slot),
            }
        }
    }

    /// Whether nothing was written: a slot is never nothing, whatever its
    /// value is written as.
    fn is_empty(&self) -> bool {
        self.pieces
            .iter()
            .all(|piece| matches!(piece, Piece::Text(text) if text.is_empty()))
    }

    /// The text, each slot's value written for where it stands
    /// (`JSONValueSlots.fill`): inside a string literal as escaped text,
    /// null as nothing with `empty_as_blank`; in a comment not at all;
    /// anywhere else as JSON, or as text in a [`Document::JsonOfText`].
    fn fill(
        self,
        document: Document,
        empty_as_blank: bool,
        room: &TextRoom,
    ) -> Result<String, TextTooLong> {
        let mut output = String::new();
        let mut state = JsonTextState::default();
        let mut read_up_to = 0;
        for piece in self.pieces {
            match piece {
                Piece::Text(text) => output.push_str(&text),
                Piece::Slot(value) => {
                    state.read(&output[read_up_to..]);
                    match state.place {
                        JsonPlace::Value if document == Document::JsonOfText => {
                            let text = write_value_as_text(value.value(), empty_as_blank, room)?;
                            output.push_str(&text);
                        }
                        JsonPlace::Value => {
                            output.push_str(&write_value_as_bare_json(value.value(), room)?);
                        }
                        JsonPlace::String(quote) => {
                            // A `\` right before the value stands for itself: it does not
                            // escape what the value starts with.
                            if state.before.is_some() {
                                output.push('\\');
                            }
                            let text = write_value_as_text(value.value(), empty_as_blank, room)?;
                            let mut written = serialize_value_for_json_string(&text);
                            if quote == '\'' {
                                written = written.replace('\'', "\\'");
                            }
                            room.take(written.len() - text.len())?;
                            output.push_str(&written);
                        }
                        JsonPlace::LineComment | JsonPlace::BlockComment => {}
                    }
                    read_up_to = output.len();
                    // What was written is whole: it neither ends a string
                    // nor escapes on.
                    state.before = None;
                }
            }
        }
        Ok(output)
    }
}

/// Where a JSON document that was read so far leaves off. JSON5 also has strings in single quotes
/// and comments.
#[derive(Debug, Default, Clone, Copy)]
enum JsonPlace {
    /// Where a value or a key may stand.
    #[default]
    Value,
    /// In a string, up to this quote.
    String(char),
    LineComment,
    BlockComment,
}

#[derive(Debug, Default)]
struct JsonTextState {
    place: JsonPlace,
    /// The character read last, where it says what the next one is: a `\` in a string, a `/`
    /// outside of one, a `*` in a comment.
    before: Option<char>,
}

impl JsonTextState {
    fn read(&mut self, text: &str) {
        for character in text.chars() {
            let before = self.before.take();
            match (self.place, before, character) {
                (JsonPlace::String(_), Some(_), _) => {}
                (JsonPlace::String(_), None, '\\')
                | (JsonPlace::Value, None, '/')
                | (JsonPlace::BlockComment, _, '*') => self.before = Some(character),
                (JsonPlace::String(quote), None, _) if character == quote => {
                    self.place = JsonPlace::Value;
                }
                (JsonPlace::Value, _, '"' | '\'') => self.place = JsonPlace::String(character),
                (JsonPlace::Value, Some(_), '/') => self.place = JsonPlace::LineComment,
                (JsonPlace::Value, Some(_), '*') => self.place = JsonPlace::BlockComment,
                (JsonPlace::BlockComment, Some(_), '/') => self.place = JsonPlace::Value,
                (JsonPlace::LineComment, _, end) if is_line_terminator(end) => {
                    self.place = JsonPlace::Value;
                }
                _ => {}
            }
        }
    }
}

/// Escapes characters for insertion inside a JSON string literal (`serializeValueForJSON`): each
/// that JSON does not take as it is, the colour codes of a log line too.
pub fn serialize_value_for_json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '"' => out.push_str("\\\""),
            control if control < ' ' => {
                out.push_str(&format!("\\u{:04x}", u32::from(control)));
            }
            other => out.push(other),
        }
    }
    out
}

/// What an ID, a date or another value of a record holds that is handed on with its type
/// (`{"_type": "DateTime", "value": ...}`); any other value is itself.
fn without_type(value: &JsValue) -> Cow<'_, JsValue> {
    let is_typed = |fields: &JsObject| {
        fields.len() == 2 && fields.contains_key("_type") && fields.contains_key("value")
    };
    let typed = value.as_object().filter(|fields| is_typed(fields));
    match typed.and_then(|_| unwrap_typed_wire_scalar(&value.clone().into()).ok()) {
        Some(held) => Cow::Owned(held.into()),
        None => Cow::Borrowed(value),
    }
}

/// `writeValueAsText`, and `writeValueAsTextOrNothing` with
/// `empty_as_blank`: a value as plain text, as JavaScript writes it into a
/// template (`${value}`), a value with its type as what it holds, another
/// object or a list as indented JSON, and null as nothing with
/// `empty_as_blank`.
fn write_value_as_text(
    value: &JsValue,
    empty_as_blank: bool,
    room: &TextRoom,
) -> Result<String, TextTooLong> {
    let value = &*without_type(value);
    make_room_for(value, room)?;
    Ok(match value {
        JsValue::Null if empty_as_blank => String::new(),
        JsValue::Array(_) | JsValue::Object(_) => js_json::stringify_indented(value),
        other => js::value_to_string(other),
    })
}

/// `writeValueAsJSON`: a value where JSON expects a value. Text that is
/// JSON in itself goes in as that JSON (`"5"` as 5); other text as a string,
/// JSON nested deeper than [`js_json::parse`] reads too.
fn write_value_as_bare_json(value: &JsValue, room: &TextRoom) -> Result<String, TextTooLong> {
    make_room_for(value, room)?;
    Ok(match value {
        JsValue::String(text) if is_json(text, room)? => text.clone(),
        other => js_json::stringify_indented(other),
    })
}

/// Whether text is JSON in itself. It is read for that only, so it takes nothing of the room.
fn is_json(text: &str, room: &TextRoom) -> Result<bool, TextTooLong> {
    if holds_json(text) {
        room.fits_value_of(text)?;
    }
    Ok(js_json::parse(text).is_some())
}

// ============================================================================
// Placeholders
// ============================================================================

/// Whether text right after `{{` opens one of a loop's own tags:
/// `#each`, `/each` or `@index` followed by a word boundary.
fn is_loop_tag(after_braces: &str) -> bool {
    ["#each", "/each", "@index"].iter().any(|tag| {
        after_braces.strip_prefix(tag).is_some_and(|rest| {
            !rest
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    })
}

/// The value references among `text`'s placeholders, as written, in order
/// (`parseTemplateExpressions`, of kind `Reference`): every placeholder but a
/// loop's own tags - `{{#each ...}}`, `{{/each}}`, `{{@index}}` and
/// `{{this}}`, read from what is between the braces, trimmed.
fn value_references(text: &str) -> impl Iterator<Item = &str> {
    let is_reference =
        |inner: &str| !inner.starts_with("#each") && !matches!(inner, "/each" | "@index" | "this");
    placeholders(text)
        .filter(move |placeholder| is_reference(js::js_trim(placeholder.inner)))
        .map(|placeholder| placeholder.text)
}

/// A setting's value as text to look for `{{...}}` in (`getTextForReferenceCheck`): text
/// itself, a list or an object as its JSON, where a `{{...}}` stands as it was written; none
/// for anything else.
fn text_for_reference_check(value: &impl JsonValue) -> Option<String> {
    match value.view() {
        View::String(text) => Some(text.to_string()),
        View::Array(_) | View::Object => Some(js::json_stringify(value)),
        _ => None,
    }
}

/// The `{{...}}` references of a setting that went in and came back out of
/// the substitution unchanged - `before` as configured, `after` as filled
/// in - each once, in the order they are written (Node's
/// `logUnresolvedReferences`). Compared against what went in rather than a
/// scan of what came out, so a value that resolved to text with braces of its
/// own is not reported.
pub fn unresolved_references(before: &Value, after: &JsValue) -> Vec<String> {
    let (Some(before), Some(after)) = (
        text_for_reference_check(before),
        text_for_reference_check(after),
    ) else {
        return Vec::new();
    };
    let references = each_once(value_references(&before));
    let asked: HashSet<&str> = references.iter().copied().collect();
    let left = left_as_written(&after, &asked);
    let unresolved = references.iter().filter(|text| left.contains(*text));
    unresolved.map(|text| (*text).to_string()).collect()
}

/// Which of `references` stand in `text`. A value filled in may leave braces open before one, so
/// each `}}` is read with any of the last few `{{` before it.
fn left_as_written<'a>(text: &'a str, references: &HashSet<&str>) -> HashSet<&'a str> {
    const OPENINGS: usize = 8;
    let mut left = HashSet::new();
    for line in text.split(is_line_terminator) {
        let mut from = 0;
        for (close, braces) in line.match_indices("}}") {
            let end = close + braces.len();
            let is_opening = |at: &usize| line.as_bytes()[*at..].starts_with(b"{{");
            let openings = (from..close).rev().filter(is_opening).take(OPENINGS);
            let candidates = openings.map(|at| &line[at..end]);
            left.extend(candidates.filter(|text| references.contains(text)));
            from = end;
        }
    }
    left
}

/// The next of [`placeholders`] from `from`. With `skip_loop_tags` a `{{`
/// that opens `#each`, `/each` or `@index` is passed over, as Node's
/// `LOOP_VARIABLE_OR_REST_OF_LINE` passes over them.
fn find_next_placeholder(text: &str, from: usize, skip_loop_tags: bool) -> Option<Placeholder<'_>> {
    let mut cursor = from;
    loop {
        let start = cursor + text[cursor..].find("{{")?;
        let inner_start = start + 2;
        if skip_loop_tags && is_loop_tag(&text[inner_start..]) {
            cursor = start + 1;
            continue;
        }
        match closing_braces(text, inner_start) {
            Ok(close) => {
                let end = close + 2;
                return Some(Placeholder {
                    start,
                    end,
                    text: &text[start..end],
                    inner: &text[inner_start..close],
                });
            }
            Err(line_end) => cursor = line_end,
        }
    }
}

/// The next `{{#each path}}` from `from`, as `EACH_OPENING_OR_REST_OF_LINE`
/// finds it (`findEachOpening`): `{{#each`, whitespace (line breaks too),
/// then the fewest characters other than a line terminator up to `}}`. One
/// with no `}}` on its line takes the rest of the line with it, unread, up
/// to a `{{#each` left open at the end of a line.
fn find_each_opening(text: &str, from: usize) -> Option<Placeholder<'_>> {
    const OPENING: &str = "{{#each";
    let mut cursor = from;
    loop {
        let start = cursor + text[cursor..].find(OPENING)?;
        let after_tag = start + OPENING.len();
        let whitespace = text[after_tag..]
            .find(|c: char| !js::is_js_whitespace(c))
            .unwrap_or(text.len() - after_tag);
        if whitespace == 0 {
            cursor = start + 1;
            continue;
        }
        let path_start = after_tag + whitespace;
        let Ok(close) = closing_braces(text, path_start) else {
            cursor = skip_rest_of_each_line(text, path_start);
            continue;
        };
        let end = close + 2;
        return Some(Placeholder {
            start,
            end,
            text: &text[start..end],
            inner: &text[path_start..close],
        });
    }
}

/// Where the rest of a line after an unclosed `{{#each` ends: at its line
/// terminator, or before a `{{#each` that only whitespace and a line break
/// (or the end) follow.
fn skip_rest_of_each_line(text: &str, from: usize) -> usize {
    let mut at = from;
    for c in text[from..].chars() {
        let left_open = text[at..].strip_prefix("{{#each").is_some_and(|rest| {
            let run = rest.find(|c: char| !js::is_js_whitespace(c));
            run.is_none_or(|run| rest[..run].contains(is_line_terminator))
        });
        if is_line_terminator(c) || left_open {
            break;
        }
        at += c.len_utf8();
    }
    at
}

// ============================================================================
// Paths
// ============================================================================

/// Where a path is read (`deepFind`'s `obj`).
#[derive(Debug, Clone, Copy)]
enum Record<'s, 'a> {
    /// The storage map.
    Map(&'a JsObject),
    /// A value of the data.
    Data(&'a JsValue),
    /// A value JavaScript makes up on reading: a length, or one character.
    Made(&'s JsValue),
    /// The scope a loop's `{{#each path}}` is read in.
    Spread(&'s [Layer<'a>]),
}

impl<'s, 'a> Record<'s, 'a> {
    fn of(found: &'s Found<'a>) -> Self {
        match found {
            Found::Data(value) => Record::Data(value),
            Found::Made(value) => Record::Made(value),
        }
    }
}

/// One of the objects `{...scope, ...element}` lays over each other.
#[derive(Debug, Clone, Copy)]
enum Layer<'a> {
    /// The storage map, or an element that is an object: its own keys.
    Object(&'a JsObject),
    /// An element that is a list: its items, by index. Spread, a list
    /// gives no `length`.
    List(&'a [JsValue]),
}

impl<'a> Layer<'a> {
    fn own(self, key: &str) -> Option<&'a JsValue> {
        match self {
            Layer::Object(object) => object.get(key),
            Layer::List(items) => items.get(canonical_index(key)?),
        }
    }
}

/// A value a path reached: one of the data's own, or one JavaScript makes
/// up on reading it (a length, or one character of a text), which is a
/// number or text and never null, a list or an object.
#[derive(Debug, Clone)]
enum Found<'a> {
    Data(&'a JsValue),
    Made(JsValue),
}

impl Found<'_> {
    fn value(&self) -> &JsValue {
        match self {
            Found::Data(value) => value,
            Found::Made(value) => value,
        }
    }

    fn into_owned(self) -> JsValue {
        match self {
            Found::Data(value) => value.clone(),
            Found::Made(value) => value,
        }
    }
}

/// `deepFind`: what `path` reads in `root`, each segment read as the own
/// key of the value at hand (`readOwnValue`). It finds nothing where there
/// is no `room` for what is read to find it.
fn deep_find_in<'a>(root: Record<'_, 'a>, path: &str, room: &TextRoom) -> Option<Found<'a>> {
    room.look_through(path.len()).ok()?;
    let segments: Vec<&str> = path.split('.').collect();
    let (mut current, mut next) = deep_find_step(root, &segments, 0, room)?;
    while next < segments.len() {
        (current, next) = deep_find_step(Record::of(&current), &segments, next, room)?;
    }
    Some(current)
}

/// The segment at `index` read in `record`: `key[index]`, the key itself,
/// or a key with dots of its own that the segments from here spell out.
/// What it reaches, and where the next segment starts.
fn deep_find_step<'a>(
    record: Record<'_, 'a>,
    segments: &[&str],
    index: usize,
    room: &TextRoom,
) -> Option<(Found<'a>, usize)> {
    let key = segments[index];
    if key.is_empty() {
        return None;
    }
    let look_up = |key: &str| {
        room.look_through(letters_read(record, key)).ok()?;
        read_own(record, key)
    };
    if let (Some(open), Some(close)) = (key.find('['), key.find(']')) {
        let Some(Found::Data(JsValue::Array(items))) = look_up(&key[..open]) else {
            return None;
        };
        let index_text = key.get(open + 1..close).unwrap_or_default();
        let position = if index_text == "last" {
            items.len().checked_sub(1)
        } else {
            parse_int(index_text).and_then(|index| list_index(index, items.len()))
        }?;
        // An item that is null is not there; one that is 0, "" or false is.
        let item = items.get(position).filter(|item| !item.is_null())?;
        return Some((Found::Data(item), index + 1));
    }
    match look_up(key) {
        Some(found) => Some((found, index + 1)),
        None => placeholders::find_dotted_key(segments, index, look_up),
    }
}

/// How many letters [`read_own`] reads for `key`: those of the key, and those of a text whose
/// length or character it is.
fn letters_read(record: Record<'_, '_>, key: &str) -> usize {
    match record {
        Record::Data(JsValue::String(text))
            if key == "length" || canonical_index(key).is_some() =>
        {
            text.len()
        }
        _ => key.len(),
    }
}

/// `readOwnValue(record, key)`.
fn read_own<'a>(record: Record<'_, 'a>, key: &str) -> Option<Found<'a>> {
    match record {
        Record::Map(map) => map.get(key).map(Found::Data),
        Record::Data(value) => read_own_value(value, key),
        Record::Made(value) => {
            read_own_value(value, key).map(|found| Found::Made(found.into_owned()))
        }
        // The top layer holding the key wins, as in a spread.
        Record::Spread(layers) => layers
            .iter()
            .find_map(|layer| layer.own(key))
            .map(Found::Data),
    }
}

/// `readOwnValue` on a JSON value: an object's own keys, a list's items and
/// `length`, a text's characters and `length` (counted in UTF-16 units).
/// Nothing is read from null, a number, true or false, or empty text. Half
/// of an emoji, which JavaScript reads as a lone surrogate, reads as
/// U+FFFD: Rust text cannot hold half a character.
fn read_own_value<'a>(value: &'a JsValue, key: &str) -> Option<Found<'a>> {
    let length = |of: usize| Some(Found::Made(JsValue::Number(of as f64)));
    match value {
        JsValue::Object(object) => object.get(key).map(Found::Data),
        JsValue::Array(items) if key == "length" => length(items.len()),
        JsValue::Array(items) => items.get(canonical_index(key)?).map(Found::Data),
        JsValue::String(text) if text.is_empty() => None,
        JsValue::String(text) if key == "length" => length(js::utf16_len(text)),
        JsValue::String(text) => {
            let unit = text.encode_utf16().nth(canonical_index(key)?)?;
            let character = char::decode_utf16([unit])
                .next()
                .and_then(Result::ok)
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            Some(Found::Made(JsValue::String(character.to_string())))
        }
        _ => None,
    }
}

/// `runsIntoNothing`: whether a path that finds nothing reached a null, or
/// asked a list for an item it is too short to hold, on its way. A key
/// that is simply not there says no such thing.
fn runs_into_nothing_in(root: Record<'_, '_>, path: &str) -> bool {
    let mut segments = path.split('.');
    let first = segments.next().unwrap_or_default();
    let mut current = match toward_nothing(root, first) {
        Ok(found) => found,
        Err(answer) => return answer,
    };
    for key in segments {
        let record = match &current {
            Some(Found::Data(JsValue::Null)) => return true,
            Some(Found::Data(value @ (JsValue::Object(_) | JsValue::Array(_)))) => {
                Record::Data(value)
            }
            // Nothing, text, a number, true or false: not a value with keys.
            _ => return false,
        };
        current = match toward_nothing(record, key) {
            Ok(found) => found,
            Err(answer) => return answer,
        };
    }
    matches!(current, Some(Found::Data(JsValue::Null)))
}

/// One segment of `runsIntoNothing` read in `record`, an object or a list:
/// what it reaches (`None` for nothing), or the answer once it is known.
fn toward_nothing<'a>(record: Record<'_, 'a>, key: &str) -> Result<Option<Found<'a>>, bool> {
    if key.is_empty() {
        return Err(false);
    }
    let (Some(open), Some(close)) = (key.find('['), key.find(']')) else {
        return Ok(read_own(record, key));
    };
    let items = match read_own(record, &key[..open]) {
        Some(Found::Data(JsValue::Null)) => return Err(true),
        Some(Found::Data(JsValue::Array(items))) => items,
        _ => return Err(false),
    };
    let index_text = key.get(open + 1..close).unwrap_or_default();
    let index = if index_text == "last" {
        Some(items.len() as f64 - 1.0)
    } else {
        parse_int(index_text).filter(|index| *index >= 0.0)
    };
    let Some(index) = index else {
        return Err(false);
    };
    match list_index(index, items.len()) {
        Some(position) => Ok(Some(Found::Data(&items[position]))),
        None => Err(true),
    }
}

/// `parseInt(text)`: leading whitespace, a sign, `0x` for hexadecimal, then
/// as many digits as there are; `None` where JavaScript gives `NaN`.
fn parse_int(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(js::is_js_whitespace);
    let (sign, unsigned) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    let (radix, digits) = match unsigned.get(..2) {
        Some("0x" | "0X") => (16, &unsigned[2..]),
        _ => (10, unsigned),
    };
    let values: Vec<u32> = digits.chars().map_while(|c| c.to_digit(radix)).collect();
    if values.is_empty() {
        return None;
    }
    let magnitude = values.into_iter().fold(0.0, |total, digit| {
        total * f64::from(radix) + f64::from(digit)
    });
    Some(sign * magnitude)
}

/// The list item `list[index]` reads for a number from `parseInt`: `-0`
/// reads the first one, anything else not a whole index of the list none.
fn list_index(index: f64, len: usize) -> Option<usize> {
    (index >= 0.0 && index < len as f64).then_some(index as usize)
}

/// A key that names an item of a list or a character of a text: `0`, or
/// digits that do not start with `0`.
fn canonical_index(key: &str) -> Option<usize> {
    let digits = !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit());
    if digits && (key == "0" || !key.starts_with('0')) {
        key.parse().ok()
    } else {
        None
    }
}

// ============================================================================
// Just-In-Time OAuth 2.0 Variable Refresh
// ============================================================================

/// Scope of a referenced workflow variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VariableScopeRef {
    /// `local.variables.<name>`
    Local,
    /// `global.variables.<name>`
    Global,
}

impl VariableScopeRef {
    /// How a path names the scope: `local` or `global`.
    pub fn as_str(self) -> &'static str {
        match self {
            VariableScopeRef::Local => "local",
            VariableScopeRef::Global => "global",
        }
    }
}

/// Extracted reference to a workflow variable inside step arguments.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkflowVariableReference {
    /// Local or global scope.
    pub scope: VariableScopeRef,
    /// Variable name.
    pub name: String,
}

/// `getWorkflowVariableReferences`: the workflow variables `value` refers
/// to, `{{local.variables.<name>...}}` and `{{global.variables.<name>...}}`,
/// in the order they first appear, each once. The path of an
/// `{{#each ...}}` tag counts. An object or a list is read as the text
/// `JSON.stringify` makes of it; a number, true or false, or null refers to
/// nothing. The name is the path's third segment as written: it may hold
/// white space or an index (`list[0]`), and so name no variable.
pub fn extract_referenced_variables(value: &Value) -> Vec<WorkflowVariableReference> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => js::json_stringify(value),
        _ => return Vec::new(),
    };
    each_once(placeholders(&text).filter_map(|found| variable_reference(js::js_trim(found.inner))))
}

/// Whether a schedule names the variable `name` of `scope` (`local` or `global`)
/// (`scheduleNamesVariable`): one of its placeholders, trimmed, is
/// `<scope>.variables.<name>`.
pub(crate) fn schedule_names_variable(schedule: &str, scope: &str, name: &str) -> bool {
    let path = format!("{scope}.variables.{name}");
    placeholders(schedule).any(|placeholder| js::js_trim(placeholder.inner) == path)
}

/// The variable a placeholder's trimmed inner text refers to, read as
/// `parseTemplateExpressions` classifies it: an opening tag by the path
/// after `#each` and its white space, a closing tag, `@index` and `this`
/// not at all, anything else as a path.
fn variable_reference(inner: &str) -> Option<WorkflowVariableReference> {
    let path = match inner.strip_prefix("#each") {
        // `inner.replace(/^#each\s+/, "").trim()`
        Some(rest) if rest.starts_with(js::is_js_whitespace) => js::js_trim(rest),
        Some(_) => inner,
        None if matches!(inner, "/each" | "@index" | "this") => return None,
        None => inner,
    };
    let segments: Vec<&str> = path.split('.').collect();
    if segments.len() < 3 || segments[1] != "variables" || segments[2].is_empty() {
        return None;
    }
    let scope = match segments[0] {
        "local" => VariableScopeRef::Local,
        "global" => VariableScopeRef::Global,
        _ => return None,
    };
    Some(WorkflowVariableReference {
        scope,
        name: segments[2].to_string(),
    })
}

/// What `WorkflowVariableOAuthToken.getAccessToken` gives back
/// (`WorkflowVariableAccessToken`): the variable's access token, fresh from
/// the identity provider or the one another run fetched moments ago.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuth2TokenUpdate {
    /// The access token.
    pub access_token: String,
    /// When it expires, where the identity provider said.
    pub expires_at: Option<DateTime<Utc>>,
    /// When it was fetched.
    pub refreshed_at: Option<DateTime<Utc>>,
    /// Whether this call fetched it, rather than finding one another run
    /// fetched.
    pub did_refresh: bool,
}

impl fmt::Debug for OAuth2TokenUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuth2TokenUpdate")
            .field("access_token", &DEBUG_REDACTED)
            .field("expires_at", &self.expires_at)
            .field("refreshed_at", &self.refreshed_at)
            .field("did_refresh", &self.did_refresh)
            .finish()
    }
}

/// Gets an OAuth 2.0 variable's access token
/// (`WorkflowVariableOAuthToken.getAccessToken`): in production
/// [`crate::oauth2_token::PgOAuth2TokenRefresher`], which asks the identity
/// provider (`OAuth2TokenClient`) and keeps the token, and a rotated refresh
/// token, on the variable.
#[async_trait]
pub trait OAuth2TokenRefresher: Send + Sync + Debug {
    /// An access token for `variable` within `timeout`: the one the
    /// variable holds where it will still do - another run may have fetched
    /// it at or after `accept_token_refreshed_at_or_after` - or a new one
    /// from the identity provider.
    async fn refresh_token(
        &self,
        variable: &WorkflowVariable,
        accept_token_refreshed_at_or_after: DateTime<Utc>,
        timeout: Duration,
    ) -> Result<OAuth2TokenUpdate, WorkflowError>;

    /// "Refresh now" (`POST /api/workflow-variable/:id/refresh-oauth-token`,
    /// `WorkflowVariableAPI`): the variable `variable_id` read with the caller's
    /// own permissions (`props`), then held to those they may edit - a refresh
    /// writes to it - and a new access token asked of its identity provider,
    /// whether or not the one it holds would still do.
    ///
    /// # Errors
    ///
    /// The refusal the caller is answered with: by default, that no identity
    /// provider is asked here.
    async fn refresh_now(
        &self,
        variable_id: uuid::Uuid,
        props: &InteractionProps,
    ) -> Result<OAuth2TokenUpdate, RefreshNowRefusal> {
        let _ = (variable_id, props);
        Err(RefreshNowRefusal::NotRefreshed(
            WorkflowError::ServiceUnavailable(OAUTH2_TOKENS_NOT_ASKED_MESSAGE.to_string()),
        ))
    }

    /// Whether it asks identity providers for tokens, as the server's start-up
    /// report says: a stand-in that fails or answers every request itself
    /// does not.
    fn asks_identity_providers(&self) -> bool {
        false
    }
}

/// Why "Refresh now" answered no token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshNowRefusal {
    /// The variable is none the caller may refresh, or no OAuth 2.0 variable: what the
    /// route hands Express's error handler (`next(err)`).
    Refused(DbError),
    /// No token came of asking the identity provider: what the variable now says, as
    /// `Response.sendErrorResponse` answers it.
    NotRefreshed(WorkflowError),
}

/// What "Refresh now" is answered where no identity provider is asked for tokens.
pub const OAUTH2_TOKENS_NOT_ASKED_MESSAGE: &str =
    "This server asks no identity provider for OAuth 2.0 tokens, so the access token was not refreshed.";

/// What [`refresh_referenced_oauth_variables`] did, for the run to note.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct OAuth2RefreshOutcome {
    /// Lines for the run's log, in order.
    pub logs: Vec<String>,
    /// The lines among them that are warnings about the step
    /// (`logStepWarning`), for its trace.
    pub warnings: Vec<String>,
    /// The tokens fetched, to be kept out of logs.
    pub new_secrets: Vec<String>,
}

impl fmt::Debug for OAuth2RefreshOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuth2RefreshOutcome")
            .field("logs", &self.logs)
            .field("warnings", &self.warnings)
            .field("new_secrets_count", &self.new_secrets.len())
            .field("new_secrets", &DEBUG_REDACTED)
            .finish()
    }
}

/// `refreshOAuthVariablesUsedByComponent`: before a step runs, each OAuth
/// 2.0 variable its `arguments` refer to whose access token will not do
/// gets one from `refresher`, in the order the references first appear.
/// `variables` and `storage` take the token; the outcome holds what the
/// log says and the tokens to keep out of it.
///
/// Where the refresher fails, a cached token that has not expired yet
/// (it is inside the last minute) is used, with a warning; otherwise the
/// step fails with the reason: "Could not get an OAuth 2.0 access token
/// for {{local.variables.name}}: reason".
///
/// A reference is to the last OAuth 2.0 variable of its name and scope,
/// the one whose value the storage map holds; a global one is left alone
/// when the run withholds global variables. A token will do while more
/// than a minute of it is left or, where the identity provider gave no
/// expiry, once it was fetched at or after `run_started_at`. Each request
/// has up to 20 s, no more than is left before `deadline` but at least 1 s.
///
/// Node reads the arguments in the order the component declares them;
/// here they come in the order of their ids.
pub async fn refresh_referenced_oauth_variables(
    arguments: &Map<String, Value>,
    variables: &mut [WorkflowVariable],
    storage: &mut StorageMap,
    withhold_global_variables: bool,
    refresher: &dyn OAuth2TokenRefresher,
    run_started_at: DateTime<Utc>,
    deadline: Instant,
) -> Result<OAuth2RefreshOutcome, WorkflowError> {
    let mut outcome = OAuth2RefreshOutcome::default();
    // Of two with one name, the last (`findVariableForReference`).
    let by_reference: HashMap<WorkflowVariableReference, usize> = variables
        .iter()
        .enumerate()
        .filter_map(|(at, variable)| Some((oauth_reference(variable)?, at)))
        .collect();
    for reference in component_variable_references(arguments) {
        if reference.scope == VariableScopeRef::Global && withhold_global_variables {
            continue;
        }
        let place = by_reference.get(&reference);
        let Some(variable) = place.and_then(|at| variables.get_mut(*at)) else {
            continue;
        };
        let last_refreshed_at = storage.oauth_token_refreshed_at.get(&variable.id).copied();
        if !variable.needs_oauth_refresh(
            Utc::now(),
            OAUTH2_REFRESH_LEEWAY_SECS,
            last_refreshed_at,
            run_started_at,
        ) {
            continue;
        }

        let label = format!(
            "{{{{{}.variables.{}}}}}",
            reference.scope.as_str(),
            reference.name
        );
        let timeout = token_request_timeout(deadline);
        let token = match refresher
            .refresh_token(variable, run_started_at, timeout)
            .await
        {
            Ok(token) => token,
            Err(reason) => {
                let has_token = variable
                    .oauth_access_token
                    .as_deref()
                    .is_some_and(|token| !token.is_empty());
                let unexpired = variable
                    .oauth_token_expires_at
                    .filter(|expires_at| has_token && *expires_at > Utc::now());
                let Some(expires_at) = unexpired else {
                    return Err(WorkflowError::BadData(format!(
                        "Could not get an OAuth 2.0 access token for {label}: {reason}"
                    )));
                };
                let warning = format!(
                    "Could not refresh the OAuth 2.0 access token for {label}: {reason} Using the cached token, which expires at {}.",
                    to_iso_string(expires_at)
                );
                outcome.logs.push(warning.clone());
                outcome.warnings.push(warning);
                continue;
            }
        };

        variable.oauth_access_token = Some(token.access_token.clone());
        variable.oauth_token_expires_at = token.expires_at;
        match token.refreshed_at {
            Some(at) => storage
                .oauth_token_refreshed_at
                .insert(variable.id.clone(), at),
            None => storage.oauth_token_refreshed_at.remove(&variable.id),
        };
        let values = match reference.scope {
            VariableScopeRef::Local => &mut storage.local_variables,
            VariableScopeRef::Global => &mut storage.global_variables,
        };
        values.insert(reference.name, Value::String(token.access_token.clone()));
        outcome.logs.push(match (token.did_refresh, token.expires_at) {
            (true, Some(expires_at)) => format!(
                "Fetched a new OAuth 2.0 access token for {label}, valid until {}.",
                to_iso_string(expires_at)
            ),
            (true, None) => format!(
                "Fetched a new OAuth 2.0 access token for {label}. The identity provider did not say when it expires, so a new one is fetched on every run."
            ),
            (false, _) => format!(
                "Using the OAuth 2.0 access token for {label} that another run fetched moments ago."
            ),
        });
        outcome.new_secrets.push(token.access_token);
    }
    Ok(outcome)
}

/// `Date.prototype.toISOString`: a year before 0 or after 9999 is written
/// with a sign and six digits.
fn to_iso_string(at: DateTime<Utc>) -> String {
    let year = match at.year() {
        year @ 0..=9999 => format!("{year:04}"),
        year if year < 0 => format!("-{:06}", -year),
        year => format!("+{year:06}"),
    };
    format!("{year}{}", at.format("-%m-%dT%H:%M:%S%.3fZ"))
}

/// `getVariableReferencesOfComponent`: the references of every argument,
/// each once.
fn component_variable_references(arguments: &Map<String, Value>) -> Vec<WorkflowVariableReference> {
    each_once(arguments.values().flat_map(extract_referenced_variables))
}

/// How a step names an OAuth 2.0 variable that has an id: a workflow's own as a local one, any
/// other as a global one.
fn oauth_reference(variable: &WorkflowVariable) -> Option<WorkflowVariableReference> {
    let is_local = variable
        .workflow_id
        .as_deref()
        .is_some_and(|id| !id.is_empty());
    let scope = if is_local {
        VariableScopeRef::Local
    } else {
        VariableScopeRef::Global
    };
    let is_oauth = variable.variable_type == WorkflowVariableType::OAuth2;
    (is_oauth && !variable.id.is_empty()).then(|| WorkflowVariableReference {
        scope,
        name: variable.name.clone(),
    })
}

/// `max(1 s, min(20 s, what is left of the run))`.
fn token_request_timeout(deadline: Instant) -> Duration {
    deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_millis(OAUTH2_TOKEN_REQUEST_TIMEOUT_IN_MS))
        .max(Duration::from_millis(
            OAUTH2_TOKEN_REQUEST_MIN_TIMEOUT_IN_MS,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    impl TemplateEngine {
        /// Returns `true` when `path` ran into a `null` value or an out-of-bounds array index
        /// along its traversal (`VMUtil.runsIntoNothing`).
        fn runs_into_nothing(obj: &JsObject, path: &str) -> bool {
            runs_into_nothing_in(Record::Map(obj), path)
        }
    }

    impl TemplateEngine {
        /// What `path` reads inside `obj` (`VMUtil.deepFind`): dot paths,
        /// `[0]`/`[last]` indexing and the dotted-key fallback (e.g.
        /// `customFields.Release 1.2`), each segment read as the value's own key
        /// as JavaScript reads it. A list's items and `length` and a text's
        /// characters and `length` are read too. `[0]` and `[last]` do not find
        /// an item that is null; Node found none that is 0, "" or false either.
        fn deep_find(obj: &JsObject, path: &str) -> Option<JsValue> {
            let room = TextRoom::of_megabytes(MAX_SETTINGS_MB);
            deep_find_in(Record::Map(obj), path, &room).map(Found::into_owned)
        }
    }

    /// Room for what a test makes.
    fn room() -> TextRoom {
        TextRoom::of_megabytes(1)
    }

    fn object(json: &Value) -> JsObject {
        json.as_object().cloned().unwrap_or_default().into()
    }

    /// Data the path tests read.
    fn data() -> JsObject {
        object(&json!({
            "a": {
                "b": 5, "c": null, "z": 0, "f": false, "empty": "", "s": "hé😀x",
                "d": [0, 1, "", false, null, { "e": "x" }, [7, 8], "t"],
            },
            "k": { "with": 2 },
            "k.with.dots": { "inner": 1 },
            "Release 1.2": "v",
            "nested": { "x": { "y": { "w": 4 } }, "x.y": { "z": 3 } },
            "dots": { "x.y": { "z": 1 }, "x.y.z": 2 },
            "list": [{ "name": "n0", "tags": ["p1", "web"] }, { "name": "n1", "tags": [] }, { "name": null }],
            "items": [{ "Release 1.2": "w" }],
            "": [10, 20],
            "prims": ["p", 2, null, true, ""],
        }))
    }

    #[test]
    fn an_object_is_written_in_the_order_its_keys_came_in() {
        let sent = r#"{"type":"fired","id":"evt_1","alert":{"title":"CPU","host":"db1"}}"#;
        let body = js_json::parse(sent).unwrap_or_default();
        let indented = js_json::stringify_indented(&body);
        let data = JsObject::from([("body", body)]);
        assert_eq!(
            TemplateEngine::render_string(&data, "Got {{body}}", false, None),
            format!("Got {indented}")
        );
        let setting = json!(r#"{"got": {{body}}, "a": "{{body.id}}"}"#);
        let read = TemplateEngine::render_value(&data, &setting, true, None, &room());
        assert_eq!(
            js_json::stringify(&read.unwrap_or_default()),
            format!(r#"{{"got":{sent},"a":"evt_1"}}"#)
        );
    }

    #[test]
    fn a_reference_that_came_out_as_it_went_in_did_not_resolve() {
        let storage = json!({
            "local": { "components": { "get": { "returnValues": { "body": "ok {{x}}" } } } }
        });
        let storage = object(&storage);
        let configured = json!(
            "{{local.components.get.returnValues.body}} {{local.componets.get.returnValues.body}} {{local.componets.get.returnValues.body}} {{#each list}}{{this}}{{@index}}{{/each}}"
        );
        let filled = TemplateEngine::render_value(&storage, &configured, false, None, &room())
            .unwrap_or_default();
        // The mistyped one, once; not the loop's tags, nor the braces the value brought.
        assert_eq!(
            unresolved_references(&configured, &filled),
            vec!["{{local.componets.get.returnValues.body}}".to_string()]
        );
        let unresolved =
            |configured: &Value, filled: &Value| unresolved_references(configured, &filled.into());
        // A list or an object is read as its JSON.
        let headers = json!({ "Authorization": "Bearer {{local.variables.tokn}}" });
        assert_eq!(
            unresolved(&headers, &headers),
            vec!["{{local.variables.tokn}}".to_string()]
        );
        // Spaces inside the braces are kept as written.
        assert_eq!(
            unresolved(&json!("{{ local.x }}"), &json!("{{ local.x }}")),
            vec!["{{ local.x }}".to_string()]
        );
        // Resolved, a number or nothing: none.
        assert!(unresolved(&configured, &json!("ok")).is_empty());
        assert!(unresolved(&json!(5), &json!(5)).is_empty());
        assert!(unresolved(&json!("{{a}}"), &json!(null)).is_empty());
        // A "{{" with no "}}" on its line is no reference.
        assert!(unresolved(&json!("{{a\n}}"), &json!("{{a\n}}")).is_empty());
    }

    /// A value filled in may leave braces open before a reference that names nothing.
    #[test]
    fn a_reference_left_as_written_is_found_behind_open_braces() {
        let unresolved =
            |after: &str| unresolved_references(&json!("{{v}} {{ {{x}}"), &after.into());
        assert_eq!(unresolved("{{ {{ {{ {{x}}"), ["{{ {{x}}"]);
        assert_eq!(unresolved("}}{{v}}}"), ["{{v}}"]);
        assert!(unresolved("{{v\n}} {{ x}} {{v }}").is_empty());
    }

    #[test]
    fn many_placeholders_of_a_line_are_filled_in_a_time_in_line_with_their_number() {
        const MANY: usize = 100_000;
        let configured = json!("{{a.b}}{{x}}".repeat(MANY));
        let room = TextRoom::of_megabytes(MAX_SETTINGS_MB);
        let filled = TemplateEngine::render_value(&data(), &configured, false, None, &room);
        let filled = filled.unwrap_or_default();
        assert_eq!(filled, JsValue::String("5{{x}}".repeat(MANY)));
        assert_eq!(unresolved_references(&configured, &filled), ["{{x}}"]);
    }

    #[test]
    fn many_references_are_read_in_a_time_in_line_with_their_number() {
        const MANY: usize = 200_000;
        let names = (0..MANY).map(|n| format!("{{{{global.variables.v{n}}}}}"));
        let configured = json!(names.collect::<String>());
        assert_eq!(extract_referenced_variables(&configured).len(), MANY);
        let unresolved = unresolved_references(&configured, &JsValue::from(&configured));
        assert_eq!(unresolved.len(), MANY);
    }

    #[test]
    fn paths_read_values_as_nodes_deep_find_does() {
        let data = data();
        let cases: &[(&str, Option<Value>)] = &[
            ("a.b", Some(json!(5))),
            ("a.c", Some(Value::Null)),
            ("a.c.x", None),
            // An item that is 0, "" or false is found by index, one that is null is not.
            ("a.d[0]", Some(json!(0))),
            ("a.d[1]", Some(json!(1))),
            ("a.d[2]", Some(json!(""))),
            ("a.d[3]", Some(json!(false))),
            ("a.d[4]", None),
            ("a.d[5].e", Some(json!("x"))),
            ("a.d[6][0]", Some(json!([7, 8]))),
            ("a.d[last]", Some(json!("t"))),
            ("list[1].tags[last]", None),
            // Indexes are read with parseInt.
            ("a.d[ 1]", Some(json!(1))),
            ("a.d[1x]", Some(json!(1))),
            ("a.d[+1]", Some(json!(1))),
            ("a.d[01]", Some(json!(1))),
            ("a.d[0x1]", Some(json!(1))),
            ("a.d[-0]", Some(json!(0))),
            ("a.d[-1]", None),
            // The dot splits the path: "d[1" and "5]" are keys.
            ("a.d[1.5]", None),
            ("a.d[9]", None),
            ("a.d[]", None),
            ("a.d][", None),
            ("a.d[x]", None),
            ("nope[0]", None),
            ("a.s[0]", None),
            // Own keys: a list's items and length, a text's characters and length.
            ("a.d.1", Some(json!(1))),
            ("a.d.0", Some(json!(0))),
            ("a.d.01", None),
            ("a.d.length", Some(json!(8))),
            ("a.d[6].1", Some(json!(8))),
            ("list.0.name", Some(json!("n0"))),
            ("a.s.length", Some(json!(5))),
            ("a.s.1", Some(json!("é"))),
            ("a.s.0.length", Some(json!(1))),
            ("a.s.5", None),
            ("a.empty.length", None),
            ("a.b.toFixed", None),
            ("constructor", None),
            ("[0]", Some(json!(10))),
            ("[last]", Some(json!(20))),
            ("prims[last]", Some(json!(""))),
            // Keys with dots of their own, the fewest segments first.
            ("Release 1.2", Some(json!("v"))),
            ("items[0].Release 1.2", Some(json!("w"))),
            ("nested.x.y.w", Some(json!(4))),
            ("nested.x.y.z", None),
            ("dots.x.y.z", Some(json!(1))),
            ("k.with", Some(json!(2))),
            ("k.with.dots.inner", None),
            ("list[0]x.name", Some(json!("n0"))),
            ("", None),
            ("a..b", None),
            ("a.", None),
        ];
        let found: Vec<(&str, Option<Value>)> = cases
            .iter()
            .map(|(path, _)| {
                let found = TemplateEngine::deep_find(&data, path);
                (*path, found.map(Value::from))
            })
            .collect();
        assert_eq!(found, cases);

        // JavaScript reads half of the emoji; Rust text cannot hold it.
        let half = TemplateEngine::deep_find(&data, "a.s.2");
        assert_eq!(half, Some("\u{FFFD}".into()));
    }

    #[test]
    fn placeholders_are_found_as_nodes_patterns_find_them() {
        let data = data();
        let cases = [
            // "{{", the fewest characters up to "}}", then "}}": "{a.b" and
            // "a {{a.b" name nothing.
            ("{{{a.b}}}", "{{{a.b}}}"),
            ("{{a {{a.b}}", "{{a {{a.b}}"),
            ("{{a.b}}}", "5}"),
            ("{{}} {{ }}", "{{}} {{ }}"),
            // No line terminator in between, U+2028 and U+2029 included: a
            // "{{" with no "}}" on its line takes the rest of the line.
            ("{{a.b\u{2028}}} {{a.b}}", "{{a.b\u{2028}}} 5"),
            ("{{a.b\u{2029}}} {{a.b}}", "{{a.b\u{2029}}} 5"),
            ("{{a.b\n}} {{a.b}}", "{{a.b\n}} 5"),
            // "{{#each" takes any white space before its path, line breaks
            // too, and none at all is no opening.
            ("{{#each\tlist}}{{name}};{{/each}}", "n0;n1;null;"),
            ("{{#each\nlist}}{{name}};{{/each}}", "n0;n1;null;"),
            ("{{#each \n}}x{{/each}}", ""),
            ("{{#eachlist}}x{{/each}}", "{{#eachlist}}x{{/each}}"),
            ("{{#each   ", "{{#each   "),
            // An opening with no "}}" on its line is passed over, up to a
            // "{{#each" that only white space follows to the line's end.
            (
                "{{#each nope {{#each\nlist}}{{name}}{{/each}}",
                "{{#each nope n0n1null",
            ),
            (
                "{{#each nope {{#each  \n  list}}{{name}}{{/each}} {{a.b}}",
                "{{#each nope n0n1null 5",
            ),
            ("{{#each nope\n{{a.b}}", "{{#each nope\n5"),
            // A loop's own tags stand only with a word boundary after them.
            (
                "{{#each list}}{{@index}}{{@index x}}{{ @index}}{{/each}}",
                "0{{@index x}}{{ @index}}1{{@index x}}{{ @index}}2{{@index x}}{{ @index}}",
            ),
        ];
        let rendered: Vec<(&str, String)> = cases
            .iter()
            .map(|(template, _)| {
                let text = TemplateEngine::render_string(&data, template, false, None);
                (*template, text)
            })
            .collect();
        let expected: Vec<(&str, String)> = cases
            .iter()
            .map(|(template, text)| (*template, (*text).to_string()))
            .collect();
        assert_eq!(rendered, expected);
    }

    #[test]
    fn values_are_written_as_javascript_writes_them() {
        let data = json!({
            "n": {
                "num": 5.0, "big": 1e21, "small": 1e-7, "neg": -2.5, "int": 7,
                "o": { "a": 5.0, "b": [1.5, 2.0, { "c": 3.0 }], "d": {}, "e": [] },
            }
        });
        let data = object(&data);
        let pretty = "{\n  \"a\": 5,\n  \"b\": [\n    1.5,\n    2,\n    {\n      \"c\": 3\n    }\n  ],\n  \"d\": {},\n  \"e\": []\n}";
        let rendered = [
            TemplateEngine::render_string(
                &data,
                "{{n.num}} {{n.big}} {{n.small}} {{n.neg}} {{n.int}}",
                false,
                None,
            ),
            TemplateEngine::render_string(&data, "x {{n.o}}", false, None),
            TemplateEngine::render_string(
                &data,
                "{\"n\": {{n.num}}, \"s\": \"{{n.num}}\", \"o\": {{n.o}}}",
                true,
                None,
            ),
        ];
        assert_eq!(
            rendered,
            [
                "5 1e+21 1e-7 -2.5 7".to_string(),
                format!("x {pretty}"),
                format!("{{\"n\": 5, \"s\": \"5\", \"o\": {pretty}}}"),
            ]
        );
    }

    #[test]
    fn a_value_with_its_type_is_written_as_what_it_holds() {
        let record = json!({
            "at": { "_type": "DateTime", "value": "2026-12-23T13:52:44.018Z" },
            "port": { "_type": "Port", "value": 587 },
            "list": [{ "at": { "_type": "DateTime", "value": "2026-12-23T13:52:44.018Z" } }],
            // Not what a record holds: a tool's own object, and one of more than a value.
            "document": { "_type": "_doc", "value": "7" },
            "steps": { "_type": "MonitorSteps", "value": { "defaultMonitorStatusId": "s" } },
        });
        let data = object(&record);
        for (template, is_json, rendered) in [
            // A setting that is text: with .value and without.
            ("{{at.value}}", false, json!("2026-12-23T13:52:44.018Z")),
            ("{{at}}", false, json!("2026-12-23T13:52:44.018Z")),
            (" {{port}} ", false, json!(587)),
            ("At {{at}}.", false, json!("At 2026-12-23T13:52:44.018Z.")),
            (
                "{{#each list}}{{at}} {{at.value}}{{/each}}",
                false,
                json!("2026-12-23T13:52:44.018Z 2026-12-23T13:52:44.018Z"),
            ),
            // A JSON document: its value inside a string, the object where a value is expected.
            (
                r#"{"at": "{{at}}", "v": "{{at.value}}"}"#,
                true,
                json!({ "at": "2026-12-23T13:52:44.018Z", "v": "2026-12-23T13:52:44.018Z" }),
            ),
            (r#"{"at": {{at}}}"#, true, json!({ "at": record["at"] })),
            ("{{at}}", true, record["at"].clone()),
            (
                "{{document}}",
                false,
                json!("{\n  \"_type\": \"_doc\",\n  \"value\": \"7\"\n}"),
            ),
            (
                "{{steps}}",
                false,
                json!("{\n  \"_type\": \"MonitorSteps\",\n  \"value\": {\n    \"defaultMonitorStatusId\": \"s\"\n  }\n}"),
            ),
        ] {
            let read = TemplateEngine::render_value(&data, &json!(template), is_json, None, &room());
            assert_eq!(
                read.map(Value::from).ok(),
                Some(rendered),
                "{template} (JSON: {is_json})"
            );
        }
    }

    #[test]
    fn arguments_resolve_as_nodes_replace_value_in_place_does() {
        let data = data();
        let mut empty = EmptyValueOptions::default();
        let object = json!({
            "a": "{{a.b}}", "l": "{{list[0].tags}}", "n": "{{a.c}}", "k": 7,
            "{{a.b}}": "key", "q": "{{a.s}} \"{{a.d[5].e}}\"",
        });
        let broken = json!({ "a": ["{{#each list}}"], "b": "{{/each}}" });
        let render = |value: &Value, empty_values: Option<&mut EmptyValueOptions>| {
            TemplateEngine::render_value(&data, value, false, empty_values, &room())
        };
        let resolved = [
            // An object or a list is rendered as the JSON document
            // JSON.stringify makes of it, each value written as text inside
            // its string, and read back.
            render(&object, None),
            render(&json!(["{{a.b}}", 7, null]), None),
            // One that no longer reads as JSON is the text it came to.
            render(&broken, None),
            // A single placeholder is the value it names: null as null, a
            // list as indented JSON text.
            render(&json!("{{a.c}}"), Some(&mut empty)),
            render(&json!(" {{list[0].tags}} "), None),
        ]
        .map(|value| Value::from(value.unwrap_or_default()));
        assert_eq!(
            resolved,
            [
                json!({
                    "5": "key", "a": "5", "l": "[\n  \"p1\",\n  \"web\"\n]", "n": "null",
                    "k": 7, "q": "hé😀x \"x\"",
                }),
                json!(["5", 7, null]),
                json!("{\"a\":[\"\"],\"b\":\"\"],\"b\":\"\"],\"b\":\"\"}"),
                Value::Null,
                json!("[\n  \"p1\",\n  \"web\"\n]"),
            ]
        );
        assert_eq!(empty.recorded_empty_paths, ["a.c"]);
        // In a JSON document too: text is the text, not a JSON string.
        assert_eq!(
            TemplateEngine::render_string(&data, "{{a.s}}", true, None),
            "hé😀x"
        );
    }

    #[test]
    fn each_loops_read_lists_as_objects_and_give_objects_a_budget_each() {
        let data = json!({
            "arr": [[1, 2], [3]],
            "a.b": [7, 8],
            "matrix": [[[1, 2]], [[3]]],
            "list": [{ "tags": ["a"] }, { "tags": ["b"] }, { "tags": ["c"] }],
            "prims": [1, 2, 3, 4],
        });
        let data = object(&data);
        let render = |template: &str| TemplateEngine::render_string(&data, template, false, None);
        // A list element is an object to JavaScript: its indexes and length
        // are names in its body, and `{{this}}` stands for no plain value.
        assert_eq!(
            render("{{#each arr}}<{{this}}|{{0}}|{{1}}|{{length}}>{{/each}}"),
            "<{{this}}|1|2|2><{{this}}|3|{{1}}|1>"
        );
        // Its items are keys a nested loop's path reads, and the keys around
        // it are still there, ones with dots of their own too.
        assert_eq!(
            render("{{#each matrix}}{{#each 0}}{{this}}{{/each}}|{{/each}}"),
            "12|3|"
        );
        assert_eq!(
            render("{{#each arr}}{{#each a.b}}{{this}}{{/each}}|{{/each}}"),
            "78|78|"
        );
        // Each object element expands up to 100 blocks of its own.
        let tags = "{{#each tags}}{{this}}{{/each}}".repeat(40);
        assert_eq!(
            render(&format!("{{{{#each list}}}}{tags};{{{{/each}}}}")),
            format!("{};{};{};", "a".repeat(40), "b".repeat(40), "c".repeat(40))
        );
        // Plain values share the budget around them: 99 blocks once the
        // outer one is counted, and the 21 past it are left as written.
        let block = "{{#each list}}x{{/each}}";
        let blocks = block.repeat(30);
        let x90 = "x".repeat(90);
        assert_eq!(
            render(&format!("{{{{#each prims}}}}{blocks};{{{{/each}}}}")),
            format!("{x90};{x90};{x90};{}{};", "x".repeat(27), block.repeat(21))
        );
    }

    #[test]
    fn unclosed_and_empty_blocks_render_as_node_renders_them() {
        let data = data();
        let render = |template| TemplateEngine::render_string(&data, template, false, None);
        let rendered = [
            // An opening tag with no closing one is dropped, and so is one
            // whose closing tag a nested block took.
            "a{{#each list}}b",
            "<{{#each list}}[{{#each list}}{{name}}{{/each}}]",
            "<{{#each list}}[{{#each list}}{{name}}{{/each}}",
            "{{#each list}}{{#each list}}{{/each}}",
            // The text either side of a block that rendered nothing is one
            // run, read as one; a block that rendered something parts it.
            "{{a.{{#each list[1].tags}}x{{/each}}b}}",
            "{{a.{{#each list[0].tags}}x{{/each}}b}}",
        ]
        .map(render);
        assert_eq!(
            rendered,
            ["ab", "<[n0n1null]", "<[n0n1null", "", "5", "{{a.xxb}}"]
        );
    }

    #[test]
    fn a_json_documents_values_are_written_for_where_they_stand() {
        let data = data();
        let cases = [
            // In a string literal as text, anywhere else as JSON; whether a
            // value stands in a string is read from the template's text
            // alone, escapes included.
            (
                r#"[{{#each list}}"{{name}}",{{/each}}"end"]"#,
                false,
                r#"["n0","n1","null","end"]"#,
            ),
            (
                r#"[{{#each list}}"{{name}}",{{/each}}"end"]"#,
                true,
                r#"["n0","n1","","end"]"#,
            ),
            (
                r#"{"x": "{{#each prims}}{{this}}-{{/each}}", "y": [{{#each prims}}{{this}},{{/each}}0]}"#,
                false,
                r#"{"x": "p-2-null-true--", "y": ["p",2,null,true,"",0]}"#,
            ),
            (
                r#"[{{#each prims}}"{{this}}{{this}}",{{this}},{{/each}}1]"#,
                false,
                r#"["pp","p","22",2,"nullnull",null,"truetrue",true,"","",1]"#,
            ),
            (r#""a\\"{{a.b}}""#, false, r#""a\\"5""#),
            (r#""a\"{{a.s}}" {{a.s}}"#, false, r#""a\"hé😀x" "hé😀x""#),
            ("{{a.{{#each list[1].tags}}x{{/each}}b}}", false, "5"),
        ];
        let rendered: Vec<(&str, bool, String)> = cases
            .iter()
            .map(|(template, with_empty_values, _)| {
                let mut options = EmptyValueOptions::default();
                let options = with_empty_values.then_some(&mut options);
                let text = TemplateEngine::render_string(&data, template, true, options);
                (*template, *with_empty_values, text)
            })
            .collect();
        let expected: Vec<(&str, bool, String)> = cases
            .iter()
            .map(|(template, with_empty_values, text)| {
                (*template, *with_empty_values, text.to_string())
            })
            .collect();
        assert_eq!(rendered, expected);

        // Text with characters JSON escapes reads back as itself either way.
        let text = "C:\\temp \t \n \r \u{8} \u{c} \"q\" é";
        let data = object(&json!({ "esc": text }));
        let document =
            TemplateEngine::render_string(&data, r#"{"s": "{{esc}}", "t": {{esc}}}"#, true, None);
        let read: Result<Value, _> = serde_json::from_str(&document);
        assert_eq!(read.ok(), Some(json!({ "s": text, "t": text })));
    }

    /// What a step reads of a template in JSON5 once `text` is filled in as `x`.
    fn read_filled(template: &str, text: &str) -> Result<Value, String> {
        let data = object(&json!({ "x": text, "list": [{ "x": text }, { "x": "" }] }));
        let filled = TemplateEngine::render_string(&data, template, true, None);
        crate::json_tolerant::parse_tolerant_json(&filled)
            .map_err(|reason| format!("{reason}: {filled}"))
    }

    // A log line with its colours, and with the character that ends a text in C.
    #[test]
    fn a_value_with_control_characters_is_one_text_of_a_json_document() {
        let line = "\u{1b}[31mERROR\u{1b}[0m disk \u{0}\u{1f} full";
        for template in [r#"{"text": "{{x}}"}"#, r#"{"text": {{x}}}"#] {
            assert_eq!(
                read_filled(template, line),
                Ok(json!({ "text": line })),
                "{template}"
            );
        }
        // A setting that is an object stays one.
        let data = object(&json!({ "x": line }));
        let setting = json!({ "text": "{{x}}" });
        let read = TemplateEngine::render_value(&data, &setting, true, None, &room());
        assert_eq!(read.map(Value::from), Ok(json!({ "text": line })));
    }

    #[test]
    fn a_value_keeps_to_the_text_it_is_filled_into() {
        let texts = [
            "Disk full",
            "It's \"down\"",
            "x', owner: 'me', y: '",
            "x\", \"owner\": \"me\", \"y\": \"",
            "\\",
            "ends with \\",
            "a // b /* c",
            "*/ owner: 1, /*",
            "\n, owner: 1, //",
        ];
        for text in texts {
            let cases = [
                ("{ title: '{{x}}' }", json!({ "title": text })),
                (
                    r#"{ "title": 'Disk: {{x}}.', b: "{{x}}", }"#,
                    json!({ "title": format!("Disk: {text}."), "b": text }),
                ),
                // The other quote, an escaped one, and a `\` right before a value end no text.
                (
                    r#"{ a: 'say "{{x}}"', b: "it's {{x}}", c: 'it\'s {{x}}', d: 'C:\{{x}}' }"#,
                    json!({
                        "a": format!("say \"{text}\""),
                        "b": format!("it's {text}"),
                        "c": format!("it's {text}"),
                        "d": format!("C:\\{text}"),
                    }),
                ),
                // A comment holds no text and ends none, and nothing is filled in there.
                (
                    "{ // it's the \"title\" {{x}}\n a: {{x}}, /* don't {{x}} **/ b: '{{x}}' }",
                    json!({ "a": text, "b": text }),
                ),
                ("[ // it's\r '{{x}}' ]", json!([text])),
                ("[{{#each list}}'{{x}}', {{/each}}]", json!([text, ""])),
            ];
            for (template, expected) in cases {
                assert_eq!(read_filled(template, text), Ok(expected), "{template}");
            }
        }
    }

    /// What a step reads of a setting that it reads as JSON itself, once `x` is filled in; the text
    /// of one that is no JSON.
    fn read_by_its_step(template: &str, x: &Value) -> Result<Value, UnusableArgument> {
        let data = object(&json!({ "x": x, "list": [{ "x": x }, { "x": "b" }] }));
        let mut empty = EmptyValueOptions::default();
        let setting = json!(template);
        let filled =
            TemplateEngine::render_json_text(&data, &setting, Some(&mut empty), &room())?.into();
        Ok(match &filled {
            Value::String(text) => parse_tolerant(text).map_or(filled, Value::from),
            _ => filled,
        })
    }

    // The headers of a request, the items of a loop and the like, saved as text.
    #[test]
    fn a_setting_that_its_step_reads_as_json_keeps_a_value_in_its_quotes() {
        for x in [
            "Disk \"db-1\" is full",
            "a\", \"b",
            "C:\\temp\\",
            "one\ntwo\t\u{1b}",
            "it's",
        ] {
            for (template, read) in [
                (
                    r#"{"X-Title": "{{x}}", "n": 1}"#,
                    json!({ "X-Title": x, "n": 1 }),
                ),
                (
                    r#" ["{{x}}", "Down: {{x}}."]"#,
                    json!([x, format!("Down: {x}.")]),
                ),
                ("{ title: '{{x}}', } // {{x}}", json!({ "title": x })),
                (
                    r#"[{{#each list}}{"x": "{{x}}"},{{/each}}]"#,
                    json!([{ "x": x }, { "x": "b" }]),
                ),
                // A value that no quotes stand around, where the text gives no JSON.
                (r#"{"x": {{x}}}"#, json!({ "x": x })),
            ] {
                assert_eq!(
                    read_by_its_step(template, &json!(x)),
                    Ok(read),
                    "{template}"
                );
            }
        }
    }

    #[test]
    fn a_value_outside_of_quotes_goes_into_such_a_setting_as_before() {
        for (template, x, read) in [
            // What gives JSON as it is: more items, no item, and JSON of its own.
            ("[{{x}}]", json!(r#""a", "b""#), json!(["a", "b"])),
            ("[{{x}}]", json!("1, 2"), json!([1, 2])),
            ("[{{x}}]", json!(""), json!([])),
            ("[{{x}}]", Value::Null, json!([])),
            ("[{{x}}]", json!(r#"{"a": 1}"#), json!([{ "a": 1 }])),
            ("[{{x}}]", json!([1, "a"]), json!([[1, "a"]])),
            (
                r#"{"a": 1, {{x}}}"#,
                json!(r#""b": 2"#),
                json!({ "a": 1, "b": 2 }),
            ),
            // What gives none: as JSON.
            ("[{{x}}]", json!("web-1"), json!(["web-1"])),
            (r#"{"a": {{x}}}"#, Value::Null, json!({ "a": null })),
            // One reference is its value, and a text that is no JSON stays text.
            ("{{x}}", json!(["a"]), json!(["a"])),
            ("{{x}}, b", json!("say \"a\""), json!("say \"a\", b")),
            (
                "[{{x}}] is down",
                json!("\"db\""),
                json!("[\"db\"] is down"),
            ),
            (
                r#"["{{x}}"] is down"#,
                json!("\"db\""),
                json!(r#"[""db""] is down"#),
            ),
        ] {
            assert_eq!(
                read_by_its_step(template, &x),
                Ok(read),
                "{template} with {x}"
            );
        }
    }

    #[test]
    fn empty_value_options_make_null_of_paths_that_run_into_nothing() {
        let data = data();
        let cases = [
            ("{{a.c.x}}", "", Value::Null, "a.c.x"),
            // A key that is not there says nothing: left as written.
            ("{{nope}}", "", json!("{{nope}}"), ""),
            // Unless the options name it as empty.
            ("{{pre.set}}", "pre.set", Value::Null, "pre.set"),
            (
                "x{{a.c.x}}y{{a.c}}z{{a.c[0]}}",
                "",
                json!("xyz"),
                "a.c.x a.c a.c[0]",
            ),
            // Each element is looked in first; null is recorded wherever
            // it is found.
            (
                "{{#each list}}{{name}}{{a.c.x}}|{{/each}}",
                "",
                json!("n0|n1||"),
                "a.c.x a.c.x name a.c.x",
            ),
        ];
        let resolved: Vec<(&str, Value, String)> = cases
            .iter()
            .map(|(template, empty_paths, _, _)| {
                let is_empty = |_: &str, path: &str| empty_paths == &path;
                let mut options = EmptyValueOptions::new(&is_empty);
                let value = TemplateEngine::render_value(
                    &data,
                    &json!(template),
                    false,
                    Some(&mut options),
                    &room(),
                );
                let recorded = options.recorded_empty_paths.join(" ");
                (*template, value.unwrap_or_default().into(), recorded)
            })
            .collect();
        let expected: Vec<(&str, Value, String)> = cases
            .iter()
            .map(|(template, _, value, recorded)| (*template, value.clone(), recorded.to_string()))
            .collect();
        assert_eq!(resolved, expected);
    }

    #[test]
    fn a_name_in_a_loop_is_asked_about_where_its_items_are() {
        let data = object(&json!({
            "a": { "list": [
                { "id": 1, "tags": [{ "id": 2 }] },
                { "id": 3, "tags": [] }
            ] },
            "b": [{ "id": 4 }, 5]
        }));
        let render = |template: &str, empty: &str| {
            let asked = RefCell::new(Vec::new());
            let is_empty = |written: &str, path: &str| {
                asked.borrow_mut().push(format!("{written} {path}"));
                path == empty
            };
            let mut options = EmptyValueOptions::new(&is_empty);
            let text = TemplateEngine::render_string(&data, template, false, Some(&mut options));
            (text, asked.take(), options.recorded_empty_paths)
        };
        let texts = |of: &[&str]| -> Vec<String> { of.iter().map(ToString::to_string).collect() };

        // From the innermost loop outwards, and at last as it is written.
        assert_eq!(
            render(
                "{{x}}{{#each a.list}}{{id}}{{x}}{{#each tags}}-{{ x }}{{/each}};{{/each}}",
                "a.list[].tags[].x"
            ),
            (
                "{{x}}1{{x}}-;3{{x}};".to_string(),
                texts(&[
                    "x a.list[].tags[].x",
                    "x a.list[].x",
                    "x x",
                    "x a.list[].x",
                    "x x",
                    "x x",
                ]),
                texts(&["x"]),
            )
        );
        // A list that is not the item's own, and an item that is no object.
        assert_eq!(
            render(
                "{{#each a.list[0].tags}}{{#each b}}{{x}}|{{/each}}{{/each}}",
                "a.list[0].tags[].x"
            ),
            (
                "||".to_string(),
                texts(&["x b[].x", "x a.list[0].tags[].x", "x a.list[0].tags[].x"]),
                texts(&["x", "x"]),
            )
        );
    }

    #[test]
    fn values_with_nothing_to_fill_in_are_given_back_as_they_are() {
        let data = data();
        let values = [
            // No "}}", or a placeholder that names nothing.
            json!({ "k": "{{a.b" }),
            json!({ "k": "{{a.b", "l": ["b}}"] }),
            json!("{{a.b"),
            json!(5),
            json!(true),
            Value::Null,
        ];
        let resolved = values.clone().map(|value| {
            TemplateEngine::render_value(&data, &value, false, None, &room()).map(Value::from)
        });
        assert_eq!(resolved, values.map(Ok));
        // A JSON argument that came out as text is read as JSON; a value it
        // named is as it is. Text that is not JSON is refused, with the
        // text it came to; an empty argument is never read.
        let arguments = [
            json!("[1, {{a.b}}]"),
            json!("not {{a.b}}"),
            json!("{{a.b}}"),
            json!("{{a.empty}}"),
            json!(""),
            json!(false),
        ]
        .map(|value| {
            let rendered = TemplateEngine::render_value(&data, &value, true, None, &room());
            let read = rendered.map(Value::from);
            read.map_err(|unusable| match unusable {
                UnusableArgument::Unreadable(UnreadableJsonArgument { reason, text }) => {
                    let read_as_json: Result<Value, _> = serde_json::from_str(&text);
                    let said = read_as_json.err().map(|err| err.to_string());
                    (text, said == Some(reason))
                }
                UnusableArgument::TooLong(too_long) => (too_long.to_string(), false),
            })
        });
        assert_eq!(
            arguments,
            [
                Ok(json!([1, 5])),
                Err(("not 5".to_string(), true)),
                Ok(json!(5)),
                Err((String::new(), true)),
                Ok(json!("")),
                Ok(json!(false)),
            ]
        );
    }

    #[test]
    fn what_a_setting_comes_to_has_a_limit() {
        let list = |items: usize| Value::Array(vec![json!({ "id": 1 }); items]);
        let data = object(&json!({
            "text": "x".repeat(100_000),
            "records": list(500),
            "record_text": list(2_000).to_string(),
            "numbers": vec![1; 200],
        }));
        let rendered = |value: Value, is_json: bool| {
            TemplateEngine::render_value(&data, &value, is_json, None, &room())
        };
        let nested = |inner: &str| {
            let numbers = |body: String| format!("{{{{#each numbers}}}}{body}{{{{/each}}}}");
            json!(numbers(numbers(inner.to_string())))
        };
        for (value, is_json) in [
            // A long value many times over, in text, in a list and in a loop.
            (json!("{{text}}".repeat(11)), false),
            (json!(vec!["{{text}}"; 11]), false),
            (json!(vec!["{{records}}"; 100]), false),
            (json!("{{#each numbers}}{{text}}{{/each}}"), false),
            (
                json!(r#"["{{text}}", {{#each numbers}}{{text}}, {{/each}}0]"#),
                true,
            ),
            // A loop in a loop has many rounds, also where they write nothing.
            (nested(""), false),
            (nested("{{this}}"), true),
            // What is read to find a name, whatever is written of it.
            (json!("{{#each numbers}}{{text.length}}{{/each}}"), false),
            (json!("{{#each numbers}}{{text.5}}{{/each}}"), true),
            // What a text is once a step has read it as JSON.
            (json!("{{record_text}}"), false),
            (json!("{{record_text}}"), true),
            (
                json!(r#"{"a": {{records}}, "b": {{records}}, "c": {{records}}}"#),
                true,
            ),
        ] {
            let is_too_long = matches!(
                rendered(value.clone(), is_json),
                Err(UnusableArgument::TooLong(_))
            );
            assert!(is_too_long, "{value:.60} (JSON: {is_json})");
        }

        // What fits is made as before, and settings share what there is.
        let room = room();
        let render = |template: &str| {
            TemplateEngine::render_value(&data, &json!(template), false, None, &room)
                .map(|made| made.as_str().map_or(0, str::len))
        };
        assert_eq!(render(&"{{text}}".repeat(9)), Ok(900_000));
        assert!(matches!(
            render(&"{{text}}".repeat(2)),
            Err(UnusableArgument::TooLong(_))
        ));
        assert_eq!(render("{{text.length}} characters"), Ok(17));
    }

    #[test]
    fn the_storage_map_reads_as_nodes_does() {
        let storage = StorageMap {
            local_variables: BTreeMap::from([("v".to_string(), json!("lv"))]),
            components: BTreeMap::from([("c1".to_string(), json!({ "x": 1 }).into())]),
            global_variables: BTreeMap::from([("g".to_string(), json!("gv"))]),
            ..StorageMap::default()
        };
        assert_eq!(
            Value::Object(storage.to_json_object().into()),
            json!({
                "local": {
                    "variables": { "v": "lv" },
                    "components": { "c1": { "returnValues": { "x": 1 } } },
                },
                "global": { "variables": { "g": "gv" } },
            })
        );
    }

    #[test]
    fn variable_references_are_read_as_node_reads_them() {
        let local = |name: &str| WorkflowVariableReference {
            scope: VariableScopeRef::Local,
            name: name.to_string(),
        };
        let global = |name: &str| WorkflowVariableReference {
            scope: VariableScopeRef::Global,
            name: name.to_string(),
        };
        let cases = [
            // In order of appearance, each once; an opening tag's path
            // counts, and the name is the third segment as written.
            (
                json!("{{#each local.variables.list}} {{ local.variables. tok }}"),
                vec![local("list"), local(" tok")],
            ),
            (
                json!("{{local.variables.a}} {{global.variables.b.c}} {{local.variables.a}} {{local.variables.list[0]}}"),
                vec![local("a"), global("b"), local("list[0]")],
            ),
            (json!("{{#each  global.variables.w.q}}"), vec![global("w")]),
            (json!("{{ global.variables.v }}"), vec![global("v")]),
            // An object or a list is read as its JSON text, keys included.
            (
                json!({ "k": "{{global.variables.z}}", "{{local.variables.key}}": 1 }),
                vec![global("z"), local("key")],
            ),
            (json!(["{{local.variables.x}}"]), vec![local("x")]),
            // Not a variable: no name, no third segment, another scope, a
            // tag with no white space, a brace too many, a line break.
            (json!("{{local.variables.}}"), vec![]),
            (json!("{{local.variables}}"), vec![]),
            (json!("{{other.variables.x}}"), vec![]),
            (json!("{{local.values.x}}"), vec![]),
            (json!("{{#eachlocal.variables.y}}"), vec![]),
            (json!("{{{local.variables.t}}}"), vec![]),
            (
                json!("{{local.variables.u\n}} {{local.variables.w}}"),
                vec![local("w")],
            ),
            // Loop tags name nothing.
            (json!("{{/each}} {{@index}} {{this}}"), vec![]),
            (Value::Null, vec![]),
            (json!(5), vec![]),
            (json!("no braces"), vec![]),
        ];
        let found: Vec<(Value, Vec<WorkflowVariableReference>)> = cases
            .iter()
            .map(|(value, _)| {
                let references = extract_referenced_variables(value).into_iter().collect();
                (value.clone(), references)
            })
            .collect();
        assert_eq!(found, cases);
    }

    /// An identity provider that gives the answers in turn, and notes each
    /// request: the variable's id, the run's start and the timeout.
    #[derive(Debug)]
    struct Provider {
        answers: parking_lot::Mutex<
            std::collections::VecDeque<Result<OAuth2TokenUpdate, WorkflowError>>,
        >,
        requests: parking_lot::Mutex<Vec<(String, DateTime<Utc>, Duration)>>,
    }

    impl Provider {
        fn answering(answers: Vec<Result<OAuth2TokenUpdate, WorkflowError>>) -> Self {
            Self {
                answers: parking_lot::Mutex::new(answers.into()),
                requests: parking_lot::Mutex::new(Vec::new()),
            }
        }

        fn requested(&self) -> Vec<String> {
            self.requests
                .lock()
                .iter()
                .map(|(id, _, _)| id.clone())
                .collect()
        }
    }

    #[async_trait]
    impl OAuth2TokenRefresher for Provider {
        async fn refresh_token(
            &self,
            variable: &WorkflowVariable,
            accept_token_refreshed_at_or_after: DateTime<Utc>,
            timeout: Duration,
        ) -> Result<OAuth2TokenUpdate, WorkflowError> {
            let request = (
                variable.id.clone(),
                accept_token_refreshed_at_or_after,
                timeout,
            );
            self.requests.lock().push(request);
            let none_left = Err(WorkflowError::Internal("no answer left".to_string()));
            self.answers.lock().pop_front().unwrap_or(none_left)
        }
    }

    fn oauth_variable(
        id: &str,
        workflow_id: Option<&str>,
        name: &str,
        expires_at: Option<DateTime<Utc>>,
    ) -> WorkflowVariable {
        WorkflowVariable {
            id: id.to_string(),
            project_id: "p".to_string(),
            workflow_id: workflow_id.map(str::to_string),
            name: name.to_string(),
            content: String::new(),
            is_secret: true,
            variable_type: WorkflowVariableType::OAuth2,
            oauth_access_token: Some(format!("cached-{name}")),
            oauth_client_secret: None,
            oauth_refresh_token: None,
            oauth_token_expires_at: expires_at,
        }
    }

    fn answer(
        access_token: &str,
        expires_at: Option<DateTime<Utc>>,
        refreshed_at: Option<DateTime<Utc>>,
    ) -> Result<OAuth2TokenUpdate, WorkflowError> {
        Ok(OAuth2TokenUpdate {
            access_token: access_token.to_string(),
            expires_at,
            refreshed_at,
            did_refresh: true,
        })
    }

    fn arguments(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[tokio::test]
    async fn a_token_given_no_expiry_is_fetched_once_a_run() -> Result<(), WorkflowError> {
        let run_started_at = Utc::now() - chrono::Duration::minutes(10);
        let args = arguments(json!({ "auth": "Bearer {{local.variables.tok}}" }));
        let mut variables = vec![oauth_variable("v1", Some("w1"), "tok", None)];
        let mut storage = StorageMap::default();
        let provider = Provider::answering(vec![
            answer("first", None, Some(run_started_at)),
            answer("second", None, None),
            answer("third", None, Some(Utc::now())),
        ]);
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut refresh = async |run_started_at| {
            refresh_referenced_oauth_variables(
                &args,
                &mut variables,
                &mut storage,
                false,
                &provider,
                run_started_at,
                deadline,
            )
            .await
        };
        // Two steps of one run: fetched for the first, at the run's start,
        // and used for the second.
        assert_eq!(refresh(run_started_at).await?.new_secrets, ["first"]);
        assert_eq!(
            refresh(run_started_at).await?,
            OAuth2RefreshOutcome::default()
        );
        // The next run fetches it again; one fetched at no known time is
        // fetched for every step.
        let next_run = Utc::now();
        assert_eq!(refresh(next_run).await?.new_secrets, ["second"]);
        assert_eq!(refresh(next_run).await?.new_secrets, ["third"]);
        assert_eq!(provider.requested(), ["v1", "v1", "v1"]);
        assert_eq!(variables[0].oauth_access_token.as_deref(), Some("third"));
        assert_eq!(storage.local_variables.get("tok"), Some(&json!("third")));
        Ok(())
    }

    #[tokio::test]
    async fn references_go_in_order_to_the_last_oauth_variable_of_their_scope(
    ) -> Result<(), WorkflowError> {
        let now = Utc::now();
        let args = arguments(json!({
            "a": "{{global.variables.tok}} {{local.variables.tok}} {{local.variables.fresh}}",
            "b": "{{local.variables.tok}} {{global.variables.other}} {{local.variables.missing}}",
        }));
        let text = WorkflowVariable {
            variable_type: WorkflowVariableType::Text,
            ..oauth_variable("local-text", Some("w"), "tok", None)
        };
        let variables = vec![
            oauth_variable("local-1", Some("w"), "tok", None),
            oauth_variable("local-2", Some("w"), "tok", None),
            // Without an id, or not OAuth 2.0: not looked at.
            oauth_variable("", Some("w"), "tok", None),
            text,
            oauth_variable("global-1", None, "tok", None),
            // An empty workflow id is none.
            oauth_variable("global-2", Some(""), "other", None),
            oauth_variable(
                "fresh",
                Some("w"),
                "fresh",
                Some(now + chrono::Duration::hours(1)),
            ),
        ];
        let expires_at = Some(now + chrono::Duration::hours(1));
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut requested = Vec::new();
        for withhold_global_variables in [false, true] {
            let mut variables = variables.clone();
            let mut storage = StorageMap::default();
            let provider = Provider::answering(vec![
                answer("t1", expires_at, Some(now)),
                answer("t2", expires_at, Some(now)),
                answer("t3", expires_at, Some(now)),
            ]);
            let secrets = refresh_referenced_oauth_variables(
                &args,
                &mut variables,
                &mut storage,
                withhold_global_variables,
                &provider,
                now,
                deadline,
            )
            .await?
            .new_secrets;
            requested.push((
                provider.requested(),
                secrets,
                storage.local_variables,
                storage.global_variables,
            ));
        }
        assert_eq!(
            requested,
            [
                (
                    vec![
                        "global-1".to_string(),
                        "local-2".to_string(),
                        "global-2".to_string()
                    ],
                    vec!["t1".to_string(), "t2".to_string(), "t3".to_string()],
                    BTreeMap::from([("tok".to_string(), json!("t2"))]),
                    BTreeMap::from([
                        ("tok".to_string(), json!("t1")),
                        ("other".to_string(), json!("t3")),
                    ]),
                ),
                // A run that withholds global variables refreshes none.
                (
                    vec!["local-2".to_string()],
                    vec!["t1".to_string()],
                    BTreeMap::from([("tok".to_string(), json!("t1"))]),
                    BTreeMap::new(),
                ),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_log_tells_of_each_token_as_node_writes_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let at = |year, month, day, hour, millisecond| {
            chrono::NaiveDate::from_ymd_opt(year, month, day)
                .and_then(|date| date.and_hms_milli_opt(hour, 4, 5, millisecond))
                .map(|at| at.and_utc())
                .ok_or("no such date")
        };
        let soon = now + chrono::Duration::seconds(30);
        let refused = || {
            Err(WorkflowError::BadData(
                "The identity provider said no.".to_string(),
            ))
        };
        let fetched = |token: &str, expires_at: Option<DateTime<Utc>>, did_refresh: bool| {
            Ok(OAuth2TokenUpdate {
                access_token: token.to_string(),
                expires_at,
                refreshed_at: Some(now),
                did_refresh,
            })
        };
        let args = arguments(json!({
            "a": "{{local.variables.a}} {{local.variables.b}} {{local.variables.c}}",
            "b": "{{local.variables.d}} {{global.variables.e}} {{local.variables.f}}",
        }));
        let mut variables = vec![
            oauth_variable("a", Some("w"), "a", Some(soon)),
            oauth_variable("b", Some("w"), "b", None),
            oauth_variable("c", Some("w"), "c", None),
            oauth_variable("d", Some("w"), "d", None),
            oauth_variable("e", None, "e", None),
            oauth_variable("f", Some("w"), "f", None),
        ];
        let provider = Provider::answering(vec![
            refused(),
            fetched("tb", Some(at(2030, 1, 2, 3, 6)?), true),
            fetched("tc", None, true),
            fetched("td", Some(soon), false),
            fetched("te", Some(at(10000, 1, 1, 0, 0)?), true),
            fetched("tf", Some(at(-1, 12, 31, 23, 500)?), true),
        ]);
        let deadline = Instant::now() + Duration::from_secs(60);
        let outcome = refresh_referenced_oauth_variables(
            &args,
            &mut variables,
            &mut StorageMap::default(),
            false,
            &provider,
            now,
            deadline,
        )
        .await?;
        let warning = format!(
            "Could not refresh the OAuth 2.0 access token for {{{{local.variables.a}}}}: The identity provider said no. Using the cached token, which expires at {}.",
            soon.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        );
        assert_eq!(
            outcome,
            OAuth2RefreshOutcome {
                logs: vec![
                    warning.clone(),
                    "Fetched a new OAuth 2.0 access token for {{local.variables.b}}, valid until 2030-01-02T03:04:05.006Z.".to_string(),
                    "Fetched a new OAuth 2.0 access token for {{local.variables.c}}. The identity provider did not say when it expires, so a new one is fetched on every run.".to_string(),
                    "Using the OAuth 2.0 access token for {{local.variables.d}} that another run fetched moments ago.".to_string(),
                    "Fetched a new OAuth 2.0 access token for {{global.variables.e}}, valid until +010000-01-01T00:04:05.000Z.".to_string(),
                    "Fetched a new OAuth 2.0 access token for {{local.variables.f}}, valid until -000001-12-31T23:04:05.500Z.".to_string(),
                ],
                warnings: vec![warning],
                new_secrets: ["tb", "tc", "td", "te", "tf"].map(str::to_string).to_vec(),
            }
        );
        // The step goes on with the cached token.
        assert_eq!(variables[0].oauth_access_token.as_deref(), Some("cached-a"));

        // With no token that has not expired yet, the step fails.
        let expired = Some(now - chrono::Duration::minutes(5));
        let no_token = WorkflowVariable {
            oauth_access_token: None,
            ..oauth_variable("g", Some("w"), "g", Some(now + chrono::Duration::hours(1)))
        };
        let mut errors = Vec::new();
        for variable in [
            oauth_variable("g", Some("w"), "g", expired),
            no_token,
            oauth_variable("g", Some("w"), "g", None),
        ] {
            let provider = Provider::answering(vec![refused()]);
            let failed = refresh_referenced_oauth_variables(
                &arguments(json!({ "auth": "{{ local.variables.g }}" })),
                &mut [variable],
                &mut StorageMap::default(),
                false,
                &provider,
                now,
                deadline,
            )
            .await;
            errors.push(failed.map_err(|error| error.to_string()));
        }
        let error = Err("Could not get an OAuth 2.0 access token for {{local.variables.g}}: The identity provider said no.".to_string());
        assert_eq!(errors, [error.clone(), error.clone(), error]);
        Ok(())
    }

    #[tokio::test]
    async fn token_requests_get_up_to_20_s_and_at_least_1_s() -> Result<(), WorkflowError> {
        let args = arguments(json!({ "auth": "{{local.variables.tok}}" }));
        let now = Instant::now();
        let mut timeouts = Vec::new();
        for deadline in [
            now + Duration::from_secs(600),
            now + Duration::from_secs(5),
            now,
        ] {
            let mut variables = vec![oauth_variable("v1", Some("w1"), "tok", None)];
            let provider = Provider::answering(vec![answer("t", None, None)]);
            refresh_referenced_oauth_variables(
                &args,
                &mut variables,
                &mut StorageMap::default(),
                false,
                &provider,
                Utc::now(),
                deadline,
            )
            .await?;
            timeouts.extend(
                provider
                    .requests
                    .lock()
                    .iter()
                    .map(|(_, _, timeout)| *timeout),
            );
        }
        assert_eq!(timeouts.len(), 3);
        assert_eq!(
            timeouts[0],
            Duration::from_millis(OAUTH2_TOKEN_REQUEST_TIMEOUT_IN_MS)
        );
        assert!(timeouts[1] <= Duration::from_secs(5) && timeouts[1] > Duration::from_secs(4));
        assert_eq!(
            timeouts[2],
            Duration::from_millis(OAUTH2_TOKEN_REQUEST_MIN_TIMEOUT_IN_MS)
        );
        Ok(())
    }

    #[test]
    fn paths_run_into_nothing_as_node_reads_them() {
        let data = data();
        let cases: &[(&str, bool)] = &[
            ("a.c", true),
            ("a.c.x", true),
            ("a.b", false),
            ("a.d[4]", true),
            ("a.d[9]", true),
            ("a.d[9].x", true),
            ("list[1].tags[last]", true),
            ("list[1].tags[0].x", true),
            ("list[2].name", true),
            ("prims.2.x", true),
            ("prims[2].x", true),
            ("a.d[-0]", false),
            ("a.d[-1]", false),
            ("a.d[x]", false),
            ("a.d[1]", false),
            ("a.d.length", false),
            ("a.d.length.x", false),
            ("a.s.length", false),
            ("a.b[0]", false),
            ("a.c[0]", true),
            ("nope", false),
            ("nope.x", false),
            ("nope[0]", false),
            ("", false),
            ("a..c", false),
        ];
        let ran: Vec<(&str, bool)> = cases
            .iter()
            .map(|(path, _)| (*path, TemplateEngine::runs_into_nothing(&data, path)))
            .collect();
        assert_eq!(ran, cases);
    }
}

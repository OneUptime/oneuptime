//! The project's log scrub rules over a session replay recording (Node's
//! `SessionReplayScrubService`): the server's second net over a decoded rrweb event tree.
//!
//! Masking happens at capture, in the browser - the primary control. This exists because that
//! control can be misconfigured (an unmasked selector, an older pinned recorder, a masking
//! regression) and because a recording, unlike a log line, cannot be derived again later. It
//! reads the log scrubber's rules - the same `LogScrubRule` rows, pattern types and actions,
//! applied by `ou_telemetry::pipelines` - with a walker of its own: an rrweb event stream is a
//! deep tree, whose text sits in `textContent` of nodes nested inside a full snapshot, in `text`
//! of mutations and input events, in `attributes` maps and in style sheet rules.
//!
//! The tree is written by a customer's end users, so the walk is held to a depth and a number of
//! nodes; a chunk it could not finish is dropped by its caller rather than stored with part of it
//! never looked at. What is not text a person typed - ids, tag names, class lists, styles, SVG
//! geometry, `data:` URIs - is never read, so no rule corrupts the layout on playback.

use ou_telemetry::pipelines::{
    scrub_replay_number, scrub_replay_text, scrub_replay_value_for_key, CompiledScrubRule,
    ReplayReader,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};

/// The walk's depth ceiling, in JSON nesting levels (`MAX_DEPTH`): an rrweb node costs two
/// levels per DOM element, so this is some 250 nested elements. Past it the chunk is dropped.
pub const MAX_REPLAY_SCRUB_DEPTH: usize = 512;

/// The most values the walk visits in a chunk (`MAX_NODES`): a large full snapshot holds tens of
/// thousands. Past it the chunk is dropped rather than stored partly read.
pub const MAX_REPLAY_SCRUB_NODES: usize = 250_000;

/// The most form fields of a page remembered (`MAX_REMEMBERED_FORM_FIELDS`).
pub const MAX_REMEMBERED_FORM_FIELDS: usize = 10_000;

/// The most names of a form field remembered. It has at most four at a time: its name, id,
/// autocomplete and type.
const MAX_REMEMBERED_NAMES: usize = 64;

/// The most bytes the names of a page's form fields take together.
const MAX_REMEMBERED_NAMES_BYTES: usize = 256 * 1024;

/// The longest name a form field's value is read under (`MAX_NAMING_KEY_LENGTH`), in UTF-16
/// code units.
pub const MAX_NAMING_KEY_LENGTH: usize = 256;

/// rrweb's custom event, whose `data` is a recorder's marker: a tag and a payload.
const RRWEB_CUSTOM_EVENT_TYPE: i64 = 5;

/// The marker the recorders write when `setTags()` or `addTag()` changes a session's tags
/// (`SessionReplayCustomEventTag.Tags`).
const TAGS_MARKER: &str = "oneuptime.tags";

/// rrweb's incremental source of an input event: `{ source: 5, id, text }`.
const INPUT_EVENT_SOURCE: i64 = 5;

/// Keys of rrweb event and node objects whose values describe the tree - types, ids,
/// positions - never content (`NODE_STRUCTURAL_KEYS`).
const NODE_STRUCTURAL_KEYS: [&str; 24] = [
    "type",
    "tagName",
    "id",
    "rootId",
    "parentId",
    "nextId",
    "previousId",
    "timestamp",
    "source",
    "isSVG",
    "isStyle",
    "isShadowHost",
    "isShadow",
    "needBlock",
    "publicId",
    "systemId",
    "style",
    "tag",
    "pointerType",
    "positions",
    "x",
    "y",
    "width",
    "height",
];

/// DOM attributes in an `attributes` map whose values are addresses, styling or geometry
/// (`PLUMBING_ATTRIBUTE_NAMES`). Every other attribute is read: value, placeholder, title, alt,
/// aria-*, data-*, href, content - where a person's text sits.
const PLUMBING_ATTRIBUTE_NAMES: [&str; 52] = [
    "src",
    "srcset",
    "style",
    "class",
    "classname",
    "id",
    "name",
    "for",
    "type",
    "rel",
    "width",
    "height",
    "poster",
    "xlink:href",
    "d",
    "points",
    "viewbox",
    "transform",
    "fill",
    "stroke",
    "stroke-width",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "x",
    "y",
    "x1",
    "x2",
    "y1",
    "y2",
    "dx",
    "dy",
    "integrity",
    "crossorigin",
    "loading",
    "decoding",
    "sizes",
    "media",
    "charset",
    "lang",
    "dir",
    "tabindex",
    "role",
    "rr_width",
    "rr_height",
    "rr_mediastate",
    "rr_scrollleft",
    "rr_scrolltop",
    "rr_dataurl",
    "rr_open_mode",
];

/// The form fields whose value is read under what names it (#11501).
const FORM_FIELD_TAGS: [&str; 3] = ["input", "textarea", "select"];

/// The attributes of a form field that name its value, in the order they are read.
const VALUE_NAMING_ATTRIBUTES: [&str; 4] = ["name", "id", "autocomplete", "type"];

/// The attribute of a form field that holds what was typed or chosen in it.
const VALUE_ATTRIBUTE: &str = "value";

/// What the value of a page's node is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum NodeValue {
    /// A number that the page draws, such as a progress bar's.
    Number,
    /// A text of the page's own, such as what stands on a button.
    Label,
    /// What somebody types or picks.
    #[default]
    Typed,
}

impl NodeValue {
    /// Whether an application's masking mode hides it. A mode there is not hides as much as the
    /// strictest one.
    pub fn is_hidden_in(self, masking_mode: &str) -> bool {
        match masking_mode {
            "MaskSensitiveInputsOnly" => false,
            "MaskInputsOnly" => self == Self::Typed,
            _ => self != Self::Number,
        }
    }

    fn is_typed(&self) -> bool {
        *self == Self::Typed
    }
}

/// A form field that a piece of a recording serialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FormField {
    /// What its value is read under: its name, id, autocomplete and type.
    names: Vec<String>,
    /// Whether the server masks its value in every masking mode.
    is_masked: bool,
    #[serde(default, skip_serializing_if = "NodeValue::is_typed")]
    value: NodeValue,
}

impl FormField {
    fn names_bytes(&self) -> usize {
        self.names.iter().map(String::len).sum()
    }
}

/// The form fields that the pieces of a page's recording serialized, by node id
/// (`SessionReplayFormFieldNames`, #11501, #11563). What is typed into a field later names it by
/// its id alone: the rules read it under these names, and a value of a node that is not in here
/// is hidden (#17814).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayFormFields(BTreeMap<i64, FormField>);

impl ReplayFormFields {
    /// The names field `id`'s value is read under, when it was seen.
    pub fn names(&self, id: i64) -> Option<&[String]> {
        self.0.get(&id).map(|field| field.names.as_slice())
    }

    /// Whether the value of node `id` is hidden whatever the project's rules are: the server
    /// masks it, or has not seen the node.
    pub fn is_hidden(&self, id: Option<i64>, masking_mode: &str) -> bool {
        let field = id.and_then(|id| self.0.get(&id));
        field.is_none_or(|field| field.is_masked || field.value.is_hidden_in(masking_mode))
    }

    /// Adds what its `attributes` say of field `id`. Like the recorder, the server masks a field
    /// for good: one that was made to show its password still holds it.
    pub fn remember(
        &mut self,
        id: i64,
        attributes: &Map<String, Value>,
        value: NodeValue,
        is_masked: bool,
    ) {
        let names = naming_keys_of(attributes);
        self.add(
            id,
            FormField {
                names,
                is_masked,
                value,
            },
        );
    }

    /// Adds what is seen of field `id`. What is typed into one that goes by more names than are
    /// remembered is hidden, as no rule is asked about the others.
    fn add(&mut self, id: i64, seen: FormField) {
        let field = self.0.entry(id).or_insert(FormField {
            names: Vec::new(),
            ..seen
        });
        field.is_masked |= seen.is_masked;
        field.value = field.value.max(seen.value);
        for name in seen.names {
            if field.names.contains(&name) {
                continue;
            }
            if field.names.len() >= MAX_REMEMBERED_NAMES {
                field.is_masked = true;
                return;
            }
            field.names.push(name);
        }
    }

    /// Adds what is known elsewhere of the same page. Of more fields than are remembered, the
    /// ones that the page made last stay.
    pub fn merge(&mut self, other: Self) {
        for (id, field) in other.0 {
            self.add(id, field);
        }
        let mut bytes: usize = self.0.values().map(FormField::names_bytes).sum();
        while self.0.len() > MAX_REMEMBERED_FORM_FIELDS || bytes > MAX_REMEMBERED_NAMES_BYTES {
            let Some((_, oldest)) = self.0.pop_first() else {
                return;
            };
            bytes = bytes.saturating_sub(oldest.names_bytes());
        }
    }
}

/// What a walk did (`SessionReplayScrubResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayScrubResult {
    /// Whether the whole tree was walked within the caps. When not, the caller drops the chunk:
    /// a tree not wholly read may still hold what the rules hide.
    pub is_complete: bool,
    /// How many values were visited.
    pub nodes_visited: usize,
    /// How many times a rule changed a value.
    pub strings_scrubbed: u64,
    /// Texts too long to be read.
    pub skipped_oversized_strings: u64,
    /// Texts left unread as the tree's plumbing (ids, class lists, SVG geometry, `data:` URIs).
    pub skipped_structural_strings: u64,
    /// Whether the walk stopped at its depth ceiling.
    pub truncated_at_depth: bool,
}

impl Default for ReplayScrubResult {
    fn default() -> Self {
        Self {
            is_complete: true,
            nodes_visited: 0,
            strings_scrubbed: 0,
            skipped_oversized_strings: 0,
            skipped_structural_strings: 0,
            truncated_at_depth: false,
        }
    }
}

/// The rules a recording is scrubbed with, and what their actions make tokens with.
#[derive(Clone, Copy)]
pub struct ReplayScrubRules<'a> {
    /// The project's rules for the recording's application, compiled.
    pub rules: &'a [CompiledScrubRule],
    /// The project, whose Hash rules' tokens are its own.
    pub project_id: &'a str,
    /// The recording's RUM application, whose rules the session's tags are read with.
    pub rum_application_id: &'a str,
    /// The installation's encryption secret, which a Hash rule's token is made with.
    pub secret: &'a str,
}

impl std::fmt::Debug for ReplayScrubRules<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplayScrubRules")
            .field("rules", &self.rules.len())
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

/// Where a walk is: in an `attributes` map of a serialized node or an attribute mutation, whose
/// keys are DOM attribute names - and then, in a form field's, the attributes that name its
/// value (#11501).
#[derive(Debug, Clone, Default)]
struct WalkContext {
    is_attribute_map: bool,
    value_keys: Option<Vec<String>>,
}

struct Walk<'r, 'f> {
    reader: ReplayReader<'r>,
    form_fields: &'f ReplayFormFields,
    result: ReplayScrubResult,
}

/// Scrubs an rrweb event array in place with the project's rules (`scrubEvents`): every text a
/// person may have written read by every rule, and a value under a key that looks secret hidden by
/// the Sensitive Attribute Keys rules. The session's `tags` and the recording's own copy of them are
/// left as the rules leave a log record's attributes (`scrubTags`, #11458): read by the log engine,
/// under the recording's application, the keys as the page wrote them. With no rule there is
/// nothing to do: masking at capture is the primary control, and most projects add no scrub rule.
/// `form_fields`: those of the page, this chunk's own among them, which the walk reads input events
/// under.
pub fn scrub_replay_events(
    events: &mut [Value],
    tags: &mut BTreeMap<String, String>,
    rules: ReplayScrubRules<'_>,
    form_fields: &ReplayFormFields,
) -> ReplayScrubResult {
    let reader = ReplayReader::new(rules.rules, rules.project_id, rules.secret);
    scrub_with(reader, events, tags, rules, form_fields)
}

fn scrub_with(
    reader: ReplayReader<'_>,
    events: &mut [Value],
    tags: &mut BTreeMap<String, String>,
    rules: ReplayScrubRules<'_>,
    form_fields: &ReplayFormFields,
) -> ReplayScrubResult {
    if rules.rules.is_empty() {
        return ReplayScrubResult::default();
    }
    let mut walk = Walk {
        reader,
        form_fields,
        result: ReplayScrubResult::default(),
    };
    walk.walk_array(events, 0);
    let Walk {
        mut reader,
        mut result,
        ..
    } = walk;
    if result.is_complete {
        let application = rules.rum_application_id;
        result.strings_scrubbed += scrub_tag_markers(events, &mut reader, application);
        *tags = reader.tags(tags, application);
        result.is_complete = reader.had_time();
    }
    result
}

/// The recording's own copy of the session's tags (`scrubTagMarkers`, #11458): each
/// `oneuptime.tags` marker - the browser's `{ tags: {...} }`, React Native's the map itself -
/// given what the rules leave of it, in place. Returns how many tags they changed.
fn scrub_tag_markers(
    events: &mut [Value],
    reader: &mut ReplayReader<'_>,
    rum_application_id: &str,
) -> u64 {
    let mut changed = 0u64;
    for event in events.iter_mut() {
        let Some(data) = tag_marker_data(event) else {
            continue;
        };
        let Some(payload) = data.get_mut("payload") else {
            continue;
        };
        let holds_nested = payload
            .get("tags")
            .and_then(Value::as_object)
            .is_some_and(is_string_map);
        let map = if holds_nested {
            payload.get_mut("tags").and_then(Value::as_object_mut)
        } else {
            payload.as_object_mut().filter(|map| is_string_map(map))
        };
        let Some(map) = map else {
            continue;
        };
        let tags: BTreeMap<String, String> = map
            .iter()
            .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_string())))
            .collect();
        let scrubbed = reader.tags(&tags, rum_application_id);
        for (key, value) in map.iter_mut() {
            if let Some(left) = scrubbed.get(key) {
                if value.as_str() != Some(left.as_str()) {
                    *value = Value::String(left.clone());
                    changed += 1;
                }
            }
        }
    }
    changed
}

/// An rrweb custom event's data, when the event is a `oneuptime.tags` marker.
fn tag_marker_data(event: &mut Value) -> Option<&mut Map<String, Value>> {
    let record = event.as_object_mut()?;
    if record.get("type").and_then(Value::as_i64) != Some(RRWEB_CUSTOM_EVENT_TYPE) {
        return None;
    }
    let data = record.get_mut("data")?.as_object_mut()?;
    (data.get("tag").and_then(Value::as_str) == Some(TAGS_MARKER)).then_some(data)
}

/// A map of texts with at least one entry, as a recorder writes a session's tags.
fn is_string_map(map: &Map<String, Value>) -> bool {
    !map.is_empty() && map.values().all(Value::is_string)
}

/// Whether a text is a `data:` URI, whose body is encoded bytes (`isDataUri`).
fn is_data_uri(value: &str) -> bool {
    value.encode_utf16().nth(5).is_some()
        && value
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
}

/// The first `units` UTF-16 code units of `text`, a character never cut.
fn first_units(text: &str, units: usize) -> &str {
    let mut counted = 0usize;
    for (byte, character) in text.char_indices() {
        counted += character.len_utf16();
        if counted > units {
            return &text[..byte];
        }
    }
    text
}

/// The attributes of a form field's map that name its value - its name, id, autocomplete and
/// type, as written, each once (`namingKeysOf`, #11501).
fn naming_keys_of(attributes: &Map<String, Value>) -> Vec<String> {
    let mut by_name: HashMap<String, &str> = HashMap::new();
    for (attribute, value) in attributes {
        let name = attribute.to_lowercase();
        if let Some(text) = value.as_str() {
            if VALUE_NAMING_ATTRIBUTES.contains(&name.as_str()) && !by_name.contains_key(&name) {
                by_name.insert(name, text);
            }
        }
    }
    let mut keys: Vec<String> = Vec::new();
    for name in VALUE_NAMING_ATTRIBUTES {
        let key = first_units(
            by_name.get(name).copied().unwrap_or("").trim(),
            MAX_NAMING_KEY_LENGTH,
        );
        if !key.is_empty() && !keys.iter().any(|kept| kept == key) {
            keys.push(key.to_string());
        }
    }
    keys
}

impl Walk<'_, '_> {
    /// Counts a visited value, and says to stop once the node cap is passed (`visitNode`).
    fn visit(&mut self) -> bool {
        self.result.nodes_visited += 1;
        if self.result.nodes_visited > MAX_REPLAY_SCRUB_NODES {
            self.result.is_complete = false;
            return false;
        }
        true
    }

    fn walk_array(&mut self, values: &mut [Value], depth: usize) {
        if depth > MAX_REPLAY_SCRUB_DEPTH {
            self.result.truncated_at_depth = true;
            self.result.is_complete = false;
            return;
        }
        for value in values.iter_mut() {
            if !self.visit() {
                return;
            }
            match value {
                Value::String(text) => {
                    if is_data_uri(text) {
                        self.result.skipped_structural_strings += 1;
                        continue;
                    }
                    // An array's texts can be a person's too: rrweb keeps CSS rule text and
                    // console arguments as bare lists of texts.
                    if let Some(scrubbed) = self.scrub_text(text, None, &[]) {
                        *text = scrubbed;
                    }
                }
                Value::Array(items) => {
                    self.walk_array(items, depth + 1);
                }
                // A list of objects under `attributes` holds mutation records, not attribute
                // maps: the map is the `attributes` key inside each record.
                Value::Object(node) => {
                    self.walk_object(node, depth + 1, &WalkContext::default());
                }
                _ => {}
            }
            if !self.result.is_complete {
                return;
            }
        }
    }

    fn walk_object(&mut self, node: &mut Map<String, Value>, depth: usize, context: &WalkContext) {
        if depth > MAX_REPLAY_SCRUB_DEPTH {
            self.result.truncated_at_depth = true;
            self.result.is_complete = false;
            return;
        }
        // A form field's, or an input event's: what names the value it holds (#11501).
        let (value_keys, text_keys) = if context.is_attribute_map {
            (None, None)
        } else {
            (self.value_keys_of_node(node), self.text_keys_of_node(node))
        };
        for (key, value) in node.iter_mut() {
            if !self.visit() {
                return;
            }
            if is_structural_key(key, context) {
                // Skipped whole, subtree and all: a `style` attribute mutation arrives as an
                // object of CSS properties, none of it text a person typed.
                if value.is_string() {
                    self.result.skipped_structural_strings += 1;
                }
                continue;
            }
            match value {
                Value::String(text) => {
                    if is_data_uri(text) {
                        self.result.skipped_structural_strings += 1;
                        continue;
                    }
                    let also = keys_also_naming(key, context, text_keys.as_deref());
                    let scrubbed = scrub_replay_value_for_key(
                        key,
                        text,
                        also.unwrap_or(&[]),
                        &mut self.reader,
                    );
                    self.take(scrubbed.changes, scrubbed.is_oversized);
                    if let Some(scrubbed) = scrubbed.scrubbed {
                        *text = scrubbed;
                    }
                }
                // A number under a key that names what it is: a custom event's
                // `{phone: 2012345678}` (#11500).
                Value::Number(number) => {
                    let (scrubbed, changes) = scrub_replay_number(key, number, &mut self.reader);
                    self.take(changes, false);
                    if let Some(scrubbed) = scrubbed {
                        *value = Value::String(scrubbed);
                    }
                }
                Value::Array(items) => {
                    self.walk_array(items, depth + 1);
                }
                Value::Object(child) => {
                    let child_context = if key == "attributes" {
                        WalkContext {
                            is_attribute_map: true,
                            value_keys: value_keys.clone(),
                        }
                    } else {
                        WalkContext::default()
                    };
                    self.walk_object(child, depth + 1, &child_context);
                }
                _ => {}
            }
            if !self.result.is_complete {
                return;
            }
        }
    }

    /// The value rules over one text with no key of its own; `None` when it stays as it is.
    fn scrub_text(&mut self, text: &str, key: Option<&str>, also: &[String]) -> Option<String> {
        let scrubbed = scrub_replay_text(text, key, also, &mut self.reader);
        self.take(scrubbed.changes, scrubbed.is_oversized);
        scrubbed.scrubbed
    }

    /// Counts what the rules did with a value, and says to stop once they have no time any more.
    fn take(&mut self, changes: u64, is_oversized: bool) {
        self.result.is_complete &= self.reader.had_time();
        self.result.strings_scrubbed += changes;
        if is_oversized {
            self.result.skipped_oversized_strings += 1;
        }
    }

    /// What names the value of a node being walked, when it is a form field's (#11501): a
    /// serialized input, textarea or select, or a mutation of one's attributes, by the id it names
    /// (`valueKeysOfNode`).
    fn value_keys_of_node(&self, node: &Map<String, Value>) -> Option<Vec<String>> {
        let attributes = node.get("attributes")?.as_object()?;
        let id = node.get("id").and_then(Value::as_i64);
        let known = id.and_then(|id| self.form_fields.names(id));
        let is_form_field = match node.get("tagName").and_then(Value::as_str) {
            Some(tag_name) => FORM_FIELD_TAGS.contains(&tag_name.to_lowercase().as_str()),
            // A mutation of a node's attributes: `{ id, attributes }`, of a field seen before.
            None => known.is_some(),
        };
        if !is_form_field {
            return None;
        }
        let mut keys = naming_keys_of(attributes);
        for name in known.unwrap_or_default() {
            if !keys.contains(name) {
                keys.push(name.clone());
            }
        }
        Some(keys)
    }

    /// What names the text of an input event, `{ source: 5, id, text }`: the form field of its
    /// node id, when it was seen (`textKeysOfNode`).
    fn text_keys_of_node(&self, node: &Map<String, Value>) -> Option<Vec<String>> {
        if node.get("source").and_then(Value::as_i64) != Some(INPUT_EVENT_SOURCE) {
            return None;
        }
        let id = node.get("id").and_then(Value::as_i64)?;
        self.form_fields.names(id).map(<[String]>::to_vec)
    }
}

/// Whether a key's value is the tree's plumbing, never read (`isStructuralKey`).
fn is_structural_key(key: &str, context: &WalkContext) -> bool {
    if context.is_attribute_map {
        return PLUMBING_ATTRIBUTE_NAMES.contains(&key.to_lowercase().as_str());
    }
    NODE_STRUCTURAL_KEYS.contains(&key)
}

/// The keys besides its own a text is read under (`keysAlsoNaming`, #11501): a form field's
/// `value` under the attributes that name it, and an input event's `text` under its field's.
fn keys_also_naming<'k>(
    key: &str,
    context: &'k WalkContext,
    text_keys: Option<&'k [String]>,
) -> Option<&'k [String]> {
    if context.is_attribute_map {
        return if key.eq_ignore_ascii_case(VALUE_ATTRIBUTE) {
            context.value_keys.as_deref()
        } else {
            None
        };
    }
    if key == "text" {
        text_keys
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_telemetry::pipelines::{
        compile_scrub_rules, ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule,
    };
    use serde_json::json;
    use std::time::Duration;

    fn rule(id: &str, pattern_type: ScrubPatternType) -> ScrubRule {
        ScrubRule {
            id: id.to_string(),
            name: id.to_string(),
            pattern_type,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: Vec::new(),
            sort_order: 0,
        }
    }

    fn scrubbed(
        events: &mut [Value],
        compiled: &[CompiledScrubRule],
        fields: &ReplayFormFields,
    ) -> ReplayScrubResult {
        scrub_replay_events(
            events,
            &mut BTreeMap::new(),
            ReplayScrubRules {
                rules: compiled,
                project_id: "proj-1",
                rum_application_id: "app-1",
                secret: "secret",
            },
            fields,
        )
    }

    /// What the rules had no time for is not kept, the session's tags like the page.
    #[test]
    fn a_chunk_is_read_whole_only_where_the_rules_have_time_for_it() {
        let compiled = compile_scrub_rules(vec![rule("email", ScrubPatternType::Email)]);
        let rules = ReplayScrubRules {
            rules: &compiled,
            project_id: "proj-1",
            rum_application_id: "app-1",
            secret: "secret",
        };
        let sent = "ana@example.com".to_string();
        let read = |longest: Duration, events: &mut [Value]| {
            let reader = ReplayReader::for_up_to(longest, &compiled, "proj-1", "secret");
            let mut tags = BTreeMap::from([("contact".to_string(), sent.clone())]);
            let fields = ReplayFormFields::default();
            let result = scrub_with(reader, events, &mut tags, rules, &fields);
            (result.is_complete, tags["contact"] == "[REDACTED]")
        };
        let text = |text: &str| json!({ "type": 3, "data": { "source": 5, "text": text } });
        let mut events = [text(&sent)];
        assert_eq!(read(Duration::from_secs(600), &mut events), (true, true));
        assert_eq!(events, [text("[REDACTED]")]);
        for mut events in [vec![], vec![text(&sent)]] {
            assert_eq!(read(Duration::ZERO, &mut events), (false, false));
        }
    }

    /// The masking mode that hides the least.
    const OPEN: &str = "MaskSensitiveInputsOnly";

    /// The attributes of a form field called `name`.
    fn named(name: &str) -> Map<String, Value> {
        Map::from_iter([("name".to_string(), json!(name))])
    }

    /// A form field a session's earlier chunk serialized is read under its names in a later
    /// chunk's attribute mutation and input event (#11501, #11563): a field named `api_token`
    /// has a value of no shape hidden by the Sensitive Attribute Keys rule wherever it shows.
    #[test]
    fn a_form_fields_value_is_read_under_its_names_in_every_chunk() {
        let compiled = compile_scrub_rules(vec![rule("keys", ScrubPatternType::SensitiveKeys)]);
        let mut fields = ReplayFormFields::default();
        fields.remember(7, &named("api_token"), NodeValue::Typed, false);
        assert_eq!(fields.names(7), Some(&["api_token".to_string()][..]));
        let mut first = vec![json!({ "type": 2, "data": { "node": {
            "id": 7, "type": 2, "tagName": "INPUT",
            "attributes": { "name": "api_token", "value": "zq81-opaque-0" }
        } } })];
        assert!(scrubbed(&mut first, &compiled, &fields).is_complete);
        assert_eq!(
            first[0]["data"]["node"]["attributes"]["value"],
            "[REDACTED]"
        );

        let mut later = vec![
            json!({ "type": 3, "data": { "source": 0, "attributes": [
                { "id": 7, "attributes": { "value": "zq81-opaque" } }
            ] } }),
            json!({ "type": 3, "data": { "source": 5, "id": 7, "text": "zq81-opaque-2" } }),
            json!({ "type": 3, "data": { "source": 5, "id": 8, "text": "not a field it saw" } }),
        ];
        let result = scrubbed(&mut later, &compiled, &fields);
        assert!(result.is_complete);
        assert_eq!(
            later[0]["data"]["attributes"][0]["attributes"]["value"],
            "[REDACTED]"
        );
        assert_eq!(later[1]["data"]["text"], "[REDACTED]");
        assert_eq!(later[2]["data"]["text"], "not a field it saw");
        assert_eq!(result.strings_scrubbed, 2);
    }

    /// Two servers that each took a piece of a page know of its fields what both saw, and neither
    /// takes back that a field is masked.
    #[test]
    fn what_either_of_two_servers_saw_of_a_field_is_known() -> Result<(), serde_json::Error> {
        let mut known = ReplayFormFields::default();
        known.remember(1, &named("phone"), NodeValue::Typed, false);
        let mut other = ReplayFormFields::default();
        other.remember(1, &named("contact"), NodeValue::Typed, true);
        other.remember(2, &named("city"), NodeValue::Typed, false);
        known.merge(other);
        known.remember(1, &named("contact"), NodeValue::Typed, false);

        assert_eq!(
            known.names(1),
            Some(&["phone".to_string(), "contact".to_string()][..])
        );
        // The third was seen by none.
        let hidden = [Some(1), Some(2), Some(3), None].map(|id| known.is_hidden(id, OPEN));
        assert_eq!(hidden, [true, false, true, true]);

        let kept = serde_json::to_string(&known)?;
        assert_eq!(serde_json::from_str::<ReplayFormFields>(&kept)?, known);
        Ok(())
    }

    /// Of a page with more fields than are remembered, the oldest are let go, and what is typed
    /// into them is hidden from then on.
    #[test]
    fn a_page_of_too_many_fields_is_known_by_its_last_ones() {
        let long = "n".repeat(MAX_NAMING_KEY_LENGTH);
        for (name, most) in [
            ("city", MAX_REMEMBERED_FORM_FIELDS),
            (
                long.as_str(),
                MAX_REMEMBERED_NAMES_BYTES / MAX_NAMING_KEY_LENGTH,
            ),
        ] {
            let mut page = ReplayFormFields::default();
            for id in (0..).take(most + 1) {
                page.remember(id, &named(name), NodeValue::Typed, false);
            }
            let mut known = ReplayFormFields::default();
            known.merge(page);
            assert!(known.is_hidden(Some(0), OPEN), "{most}");
            let kept = (0..)
                .take(most + 1)
                .filter(|id| !known.is_hidden(Some(*id), OPEN));
            assert_eq!(kept.count(), most);
        }
    }

    #[test]
    fn a_field_of_too_many_names_is_hidden() -> Result<(), serde_json::Error> {
        let names = (0..2 * MAX_REMEMBERED_NAMES).map(|number| format!("name-{number}"));
        let names: Vec<String> = names.collect();
        let mut page = ReplayFormFields::default();
        for name in &names[..MAX_REMEMBERED_NAMES] {
            page.remember(7, &named(name), NodeValue::Typed, false);
        }
        assert!(!page.is_hidden(Some(7), OPEN));
        assert_eq!(page.names(7), Some(&names[..MAX_REMEMBERED_NAMES]));
        // One that it has already is no other.
        page.remember(7, &named(&names[0]), NodeValue::Typed, false);
        assert!(!page.is_hidden(Some(7), OPEN));

        for name in &names[MAX_REMEMBERED_NAMES..] {
            page.remember(7, &named(name), NodeValue::Typed, false);
        }
        // A server of an earlier release kept all of them.
        let kept = json!({ "7": { "names": names, "isMasked": false } });
        let mut known = ReplayFormFields::default();
        known.merge(serde_json::from_value(kept)?);
        for fields in [page, known] {
            assert_eq!(fields.names(7), Some(&names[..MAX_REMEMBERED_NAMES]));
            assert!(fields.is_hidden(Some(7), OPEN));
        }
        Ok(())
    }

    /// A tree deeper than the walk reads is reported incomplete, so its chunk is dropped rather
    /// than stored with part of it never read; with no rule, nothing is walked at all.
    #[test]
    fn a_tree_past_the_walks_depth_is_not_read_as_complete() {
        let compiled = compile_scrub_rules(vec![rule("email", ScrubPatternType::Email)]);
        let mut deep = json!("jane@example.com");
        for _ in 0..(MAX_REPLAY_SCRUB_DEPTH + 2) {
            deep = json!({ "childNodes": [deep] });
        }
        let mut events = vec![deep];
        let result = scrubbed(&mut events, &compiled, &ReplayFormFields::default());
        assert!(!result.is_complete);
        assert!(result.truncated_at_depth);

        let untouched = scrubbed(&mut events, &[], &ReplayFormFields::default());
        assert!(untouched.is_complete);
        assert_eq!(untouched.nodes_visited, 0);
    }

    /// Texts longer than a scan reads are counted as skipped, and `data:` URIs and the tree's
    /// plumbing are never read, wherever they sit.
    #[test]
    fn plumbing_data_uris_and_oversized_texts_are_left_unread_and_counted() {
        let compiled = compile_scrub_rules(vec![rule("email", ScrubPatternType::Email)]);
        let long = format!("{} jane@example.com", "x".repeat(70 * 1024));
        let mut events = vec![json!({ "type": 2, "data": { "node": {
            "id": 1, "tagName": "div",
            "attributes": { "class": "jane@example.com", "aria-label": "jane@example.com" },
            "childNodes": [
                { "textContent": long },
                ["data:text/plain,jane@example.com", "css by jane@example.com"]
            ]
        } } })];
        let result = scrubbed(&mut events, &compiled, &ReplayFormFields::default());
        let node = &events[0]["data"]["node"];
        assert_eq!(node["attributes"]["class"], "jane@example.com");
        assert_eq!(node["attributes"]["aria-label"], "[REDACTED]");
        assert_eq!(node["childNodes"][0]["textContent"], json!(long));
        assert_eq!(node["childNodes"][1][0], "data:text/plain,jane@example.com");
        assert_eq!(node["childNodes"][1][1], "css by [REDACTED]");
        assert_eq!(result.skipped_oversized_strings, 1);
        assert!(result.skipped_structural_strings >= 2);
    }

    #[test]
    fn tag_markers_numeric_fields_form_field_names_and_attribute_mutations_scrub() {
        let mut fields = ReplayFormFields::default();
        fields.remember(42, &named("email"), NodeValue::Typed, false);

        let compiled = compile_scrub_rules(vec![
            rule("email", ScrubPatternType::Email),
            rule("phone", ScrubPatternType::PhoneNumber),
        ]);
        let mut events = vec![
            json!({
                "type": 5,
                "data": { "tag": "oneuptime.tags", "payload": { "tags": { "owner": "alice@example.com", "env": "prod" } } }
            }),
            json!({
                "type": 5,
                "data": { "tag": "oneuptime.tags", "payload": { "owner": "bob@example.com" } }
            }),
            json!({
                "type": 5,
                "data": { "tag": "oneuptime.custom", "payload": { "phone": 2012345678_i64 } }
            }),
            json!({
                "type": 3,
                "data": {
                    "source": 0,
                    "attributes": [{ "id": 42, "attributes": { "value": "carol@example.com", "name": "contact" } }]
                }
            }),
        ];
        let result = scrubbed(&mut events, &compiled, &fields);
        assert!(result.is_complete);
        assert_eq!(events[0]["data"]["payload"]["tags"]["owner"], "[REDACTED]");
        assert_eq!(events[1]["data"]["payload"]["owner"], "[REDACTED]");
        assert_eq!(
            events[3]["data"]["attributes"][0]["attributes"]["value"],
            "[REDACTED]"
        );
    }
}

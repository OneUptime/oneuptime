//! `JSON.parse` and `JSON.stringify`, as JavaScript does them.
//!
//! A [`JsValue`] has its fields in the order JavaScript lists them: an object's integer keys
//! first, in ascending order, then the rest as written, a repeated key keeping its first place
//! and its last value. That order decides how a value is written again, as text a person reads
//! or a criterion compares. Numbers are doubles, as JavaScript's are; [`compact`] and
//! [`parse_with_numbers_as_texts`] are for JSON that is handed on, whose long numbers must not
//! change. A lone surrogate escape (`\ud800`), which Rust text cannot hold, is read as U+FFFD.
//!
//! What another program sent, and is read into `serde_json`'s values, goes through [`from_slice`]
//! or [`from_str`].

use std::borrow::Cow;
use std::collections::{btree_map, BTreeMap};
use std::fmt;
use std::ops::Index;

use indexmap::IndexMap;
use serde::de::{DeserializeOwned, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{ordinary_key, with_ordinary_keys, Map, Number, Value};

use crate::js::{json_number, number_to_string};
use crate::js_remade::{remade, Made, Opened};

/// The deepest document read: JavaScript reads deeper ones, no real record nests so far.
const MAX_DEPTH: usize = 512;

/// What [`JsValue`]'s `[]` gives where JavaScript gives `undefined`.
static NOTHING: JsValue = JsValue::Null;

/// A JavaScript value, as `JSON.parse` makes one.
#[derive(Debug, PartialEq, Default)]
pub enum JsValue {
    /// `null`.
    #[default]
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number (a double).
    Number(f64),
    /// A text.
    String(String),
    /// An array.
    Array(Vec<JsValue>),
    /// An object.
    Object(JsObject),
}

impl JsValue {
    /// The object, when the value is one.
    pub fn as_object(&self) -> Option<&JsObject> {
        match self {
            JsValue::Object(object) => Some(object),
            _ => None,
        }
    }

    /// The text, when the value is one.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsValue::String(text) => Some(text),
            _ => None,
        }
    }

    /// The items, when the value is an array.
    pub fn as_array(&self) -> Option<&[JsValue]> {
        match self {
            JsValue::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The value of an object's own key.
    pub fn get(&self, key: &str) -> Option<&JsValue> {
        self.as_object()?.get(key)
    }

    /// Whether it is `null`.
    pub fn is_null(&self) -> bool {
        matches!(self, JsValue::Null)
    }

    /// Whether `typeof value === "object"` and it is no `null`: an array or an object.
    pub fn is_object_like(&self) -> bool {
        matches!(self, JsValue::Array(_) | JsValue::Object(_))
    }

    /// This value with each text in it, an object's keys too, as `change` writes it.
    pub fn with_texts(&self, change: impl Fn(&str) -> String) -> Self {
        remade(self, |value| match value {
            JsValue::Null => Opened::Whole(JsValue::Null),
            JsValue::Bool(flag) => Opened::Whole(JsValue::Bool(*flag)),
            JsValue::Number(number) => Opened::Whole(JsValue::Number(*number)),
            JsValue::String(text) => Opened::Whole(JsValue::String(change(text))),
            JsValue::Array(items) => Opened::List(items.iter()),
            JsValue::Object(object) => {
                Opened::Object(object.iter().map(|(key, value)| (change(&key), value)))
            }
        })
    }

    /// This value with what `other` gives in place of each value in it, and of itself, that it gives
    /// one for.
    pub fn with_values(&self, other: impl Fn(&JsValue) -> Option<JsValue>) -> Self {
        remade(self, |value| match (other(value), value) {
            (Some(other), _) => Opened::Whole(other),
            (None, JsValue::Array(items)) => Opened::List(items.iter()),
            (None, JsValue::Object(object)) => Opened::Object(object.iter()),
            (None, value) => Opened::Whole(value.clone()),
        })
    }
}

impl Made for JsValue {
    fn list(items: Vec<Self>) -> Self {
        JsValue::Array(items)
    }

    fn object(fields: Vec<(String, Self)>) -> Self {
        fields.into_iter().collect::<JsObject>().into()
    }
}

impl Made for Value {
    fn list(items: Vec<Self>) -> Self {
        Value::Array(items)
    }

    fn object(fields: Vec<(String, Self)>) -> Self {
        Value::Object(fields.into_iter().collect())
    }
}

impl Clone for JsValue {
    fn clone(&self) -> Self {
        remade(self, |value| match value {
            JsValue::Null => Opened::Whole(JsValue::Null),
            JsValue::Bool(flag) => Opened::Whole(JsValue::Bool(*flag)),
            JsValue::Number(number) => Opened::Whole(JsValue::Number(*number)),
            JsValue::String(text) => Opened::Whole(JsValue::String(text.clone())),
            JsValue::Array(items) => Opened::List(items.iter()),
            JsValue::Object(object) if object.is_flat() => {
                Opened::Whole(JsValue::Object(object.clone()))
            }
            JsValue::Object(object) => Opened::Object(object.iter()),
        })
    }
}

/// `value[key]` of an object, `null` for a key it does not have.
impl Index<&str> for JsValue {
    type Output = JsValue;

    fn index(&self, key: &str) -> &JsValue {
        self.get(key).unwrap_or(&NOTHING)
    }
}

/// `value[index]` of an array, `null` past its end.
impl Index<usize> for JsValue {
    type Output = JsValue;

    fn index(&self, index: usize) -> &JsValue {
        let item = self.as_array().and_then(|items| items.get(index));
        item.unwrap_or(&NOTHING)
    }
}

/// Whether it is the same JSON: `serde_json` keeps no order of an object's keys.
impl PartialEq<Value> for JsValue {
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (JsValue::Null, Value::Null) => true,
            // Written as `null`.
            (JsValue::Number(this), Value::Null) => !this.is_finite(),
            (JsValue::Bool(this), Value::Bool(other)) => this == other,
            (JsValue::Number(this), Value::Number(other)) => other.as_f64() == Some(*this),
            (JsValue::String(this), Value::String(other)) => this == other,
            (JsValue::Array(this), Value::Array(other)) => {
                this.len() == other.len()
                    && this.iter().zip(other).all(|(this, other)| this == other)
            }
            (JsValue::Object(this), Value::Object(other)) => {
                let is_same = |(key, other): (&String, &Value)| {
                    this.get(key).is_some_and(|this| this == other)
                };
                this.len() == other.len() && other.iter().all(is_same)
            }
            _ => false,
        }
    }
}

impl PartialEq<&str> for JsValue {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == Some(*other)
    }
}

impl From<&str> for JsValue {
    fn from(text: &str) -> Self {
        JsValue::String(text.to_owned())
    }
}

impl From<String> for JsValue {
    fn from(text: String) -> Self {
        JsValue::String(text)
    }
}

impl From<JsObject> for JsValue {
    fn from(object: JsObject) -> Self {
        JsValue::Object(object)
    }
}

impl From<Value> for JsValue {
    fn from(value: Value) -> Self {
        remade(value, |value| match value {
            Value::Null => Opened::Whole(JsValue::Null),
            Value::Bool(flag) => Opened::Whole(JsValue::Bool(flag)),
            Value::Number(number) => Opened::Whole(double(&number)),
            Value::String(text) => Opened::Whole(JsValue::String(text)),
            Value::Array(items) => Opened::List(items.into_iter()),
            Value::Object(fields) => Opened::Object(fields.into_iter()),
        })
    }
}

impl From<&Value> for JsValue {
    fn from(value: &Value) -> Self {
        remade(value, |value| match value {
            Value::Null => Opened::Whole(JsValue::Null),
            Value::Bool(flag) => Opened::Whole(JsValue::Bool(*flag)),
            Value::Number(number) => Opened::Whole(double(number)),
            Value::String(text) => Opened::Whole(JsValue::String(text.clone())),
            Value::Array(items) => Opened::List(items.iter()),
            Value::Object(fields) => {
                Opened::Object(fields.iter().map(|(key, value)| (key.clone(), value)))
            }
        })
    }
}

fn double(number: &Number) -> JsValue {
    JsValue::Number(number.as_f64().unwrap_or(f64::NAN))
}

impl From<JsValue> for Value {
    fn from(value: JsValue) -> Self {
        remade(value, |value| match value {
            JsValue::Null => Opened::Whole(Value::Null),
            JsValue::Bool(flag) => Opened::Whole(Value::Bool(flag)),
            JsValue::Number(number) => Opened::Whole(json_number(number)),
            JsValue::String(text) => Opened::Whole(Value::String(text)),
            JsValue::Array(items) => Opened::List(items.into_iter()),
            JsValue::Object(object) => Opened::Object(object.into_iter()),
        })
    }
}

/// The JSON it stands for, an object's keys in their order.
impl Serialize for JsValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            JsValue::Null => serializer.serialize_unit(),
            JsValue::Bool(flag) => serializer.serialize_bool(*flag),
            JsValue::Number(number) => json_number(*number).serialize(serializer),
            JsValue::String(text) => serializer.serialize_str(text),
            JsValue::Array(items) => serialize_list(items, serializer),
            JsValue::Object(object) => serialize_object(object, serializer),
        }
    }
}

// `serde` calls the value again for each level: with loops, and each kind on its own, a level
// takes a quarter of the stack that `collect_map` takes for one.
fn serialize_list<S: Serializer>(items: &[JsValue], serializer: S) -> Result<S::Ok, S::Error> {
    let mut list = serializer.serialize_seq(Some(items.len()))?;
    for item in items {
        list.serialize_element(item)?;
    }
    list.end()
}

fn serialize_object<S: Serializer>(object: &JsObject, serializer: S) -> Result<S::Ok, S::Error> {
    let mut fields = serializer.serialize_map(Some(object.len()))?;
    for (key, value) in object.iter() {
        fields.serialize_entry(&key, value)?;
    }
    fields.end()
}

/// Read in the order the keys come in.
impl<'de> Deserialize<'de> for JsValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(AnyJson)
    }
}

struct AnyJson;

impl<'de> Visitor<'de> for AnyJson {
    type Value = JsValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_unit<E>(self) -> Result<JsValue, E> {
        Ok(JsValue::Null)
    }

    fn visit_bool<E>(self, flag: bool) -> Result<JsValue, E> {
        Ok(JsValue::Bool(flag))
    }

    fn visit_i64<E>(self, number: i64) -> Result<JsValue, E> {
        Ok(JsValue::Number(number as f64))
    }

    fn visit_u64<E>(self, number: u64) -> Result<JsValue, E> {
        Ok(JsValue::Number(number as f64))
    }

    fn visit_f64<E>(self, number: f64) -> Result<JsValue, E> {
        Ok(JsValue::Number(number))
    }

    fn visit_str<E>(self, text: &str) -> Result<JsValue, E> {
        Ok(text.into())
    }

    fn visit_string<E>(self, text: String) -> Result<JsValue, E> {
        Ok(text.into())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sent: A) -> Result<JsValue, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = sent.next_element()? {
            items.push(item);
        }
        Ok(JsValue::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut sent: A) -> Result<JsValue, A::Error> {
        let mut object = JsObject::new();
        while let Some((key, value)) = sent.next_entry()? {
            object.insert(key, value);
        }
        Ok(object.into())
    }
}

/// `String(value)` for a value that is not an object.
pub fn js_to_string(value: &JsValue) -> String {
    match value {
        JsValue::Null => "null".to_owned(),
        JsValue::Bool(flag) => flag.to_string(),
        JsValue::Number(number) => number_to_string(*number),
        JsValue::String(text) => text.clone(),
        JsValue::Array(items) => items
            .iter()
            .map(|item| match item {
                JsValue::Null => String::new(),
                other => js_to_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        JsValue::Object(_) => "[object Object]".to_owned(),
    }
}

/// An object's own keys and values, in the order JavaScript lists them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct JsObject {
    // Boxed, so that a value that is no object takes no room for one, nor one without fields.
    fields: Option<Box<Fields>>,
}

#[derive(Debug, Clone, Default)]
struct Fields {
    // Keys that are array indexes ("0" to "4294967294"), listed first in ascending order.
    indexed: BTreeMap<u32, JsValue>,
    // Every other key, in the order it was first written.
    named: IndexMap<String, JsValue>,
}

/// The same fields in the same order.
impl PartialEq for Fields {
    fn eq(&self, other: &Self) -> bool {
        self.indexed == other.indexed && self.named.as_slice() == other.named.as_slice()
    }
}

impl From<JsObject> for Map<String, Value> {
    fn from(object: JsObject) -> Self {
        object
            .into_iter()
            .map(|(key, value)| (key, value.into()))
            .collect()
    }
}

impl From<Map<String, Value>> for JsObject {
    fn from(fields: Map<String, Value>) -> Self {
        fields
            .into_iter()
            .map(|(key, value)| (key, value.into()))
            .collect()
    }
}

impl<const N: usize> From<[(&str, JsValue); N]> for JsObject {
    fn from(entries: [(&str, JsValue); N]) -> Self {
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect()
    }
}

impl FromIterator<(String, JsValue)> for JsObject {
    fn from_iter<I: IntoIterator<Item = (String, JsValue)>>(entries: I) -> Self {
        let mut object = Self::new();
        for (key, value) in entries {
            object.insert(key, value);
        }
        object
    }
}

/// Its entries, in JavaScript's order.
impl IntoIterator for JsObject {
    type Item = (String, JsValue);
    type IntoIter = std::vec::IntoIter<(String, JsValue)>;

    fn into_iter(self) -> Self::IntoIter {
        let Fields { indexed, named } = self.fields.map(|fields| *fields).unwrap_or_default();
        let mut entries: Vec<(String, JsValue)> = indexed
            .into_iter()
            .map(|(index, value)| (index.to_string(), value))
            .collect();
        entries.extend(named);
        entries.into_iter()
    }
}

/// The entries of a [`JsObject`], in JavaScript's order.
#[derive(Debug, Clone)]
pub struct Entries<'o> {
    indexed: btree_map::Iter<'o, u32, JsValue>,
    named: indexmap::map::Iter<'o, String, JsValue>,
}

impl<'o> Iterator for Entries<'o> {
    type Item = (String, &'o JsValue);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some((index, value)) = self.indexed.next() {
            return Some((index.to_string(), value));
        }
        let (key, value) = self.named.next()?;
        Some((key.clone(), value))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.indexed.len() + self.named.len();
        (left, Some(left))
    }
}

/// The key as an array index, when it is one: what JavaScript lists before the others.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    if key.len() > 1 && key.starts_with('0') {
        return None;
    }

    let value: u64 = key.parse().ok()?;

    if value <= 4_294_967_294 {
        u32::try_from(value).ok()
    } else {
        None
    }
}

impl JsObject {
    /// An empty object.
    pub fn new() -> Self {
        Self::default()
    }

    /// The value of an own key.
    pub fn get(&self, key: &str) -> Option<&JsValue> {
        let fields = self.fields.as_ref()?;
        match array_index(key) {
            Some(index) => fields.indexed.get(&index),
            None => fields.named.get(key),
        }
    }

    /// Whether the object has the key as its own.
    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// `object[key] = value`: a key already there keeps its place.
    pub fn insert(&mut self, key: String, value: JsValue) {
        let fields = self.fields.get_or_insert_default();
        match array_index(&key) {
            Some(index) => fields.indexed.insert(index, value),
            None => fields.named.insert(ordinary_key(key), value),
        };
    }

    /// Takes the value of an own key, leaving `null` there.
    pub fn take(&mut self, key: &str) -> Option<JsValue> {
        let fields = self.fields.as_mut()?;
        let value = match array_index(key) {
            Some(index) => fields.indexed.get_mut(&index),
            None => fields.named.get_mut(key),
        }?;
        Some(std::mem::take(value))
    }

    /// How many own keys the object has.
    pub fn len(&self) -> usize {
        self.fields
            .as_ref()
            .map_or(0, |fields| fields.indexed.len() + fields.named.len())
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `Object.entries`, in JavaScript's order.
    pub fn iter(&self) -> Entries<'_> {
        let fields = self.fields.as_ref();
        Entries {
            indexed: fields
                .map(|fields| fields.indexed.iter())
                .unwrap_or_default(),
            named: fields.map(|fields| fields.named.iter()).unwrap_or_default(),
        }
    }

    /// Whether no value in it is a list or an object.
    fn is_flat(&self) -> bool {
        self.fields.as_ref().is_none_or(|fields| {
            let mut values = fields.indexed.values().chain(fields.named.values());
            !values.any(JsValue::is_object_like)
        })
    }

    /// `Object.keys`, in JavaScript's order.
    pub fn keys(&self) -> Vec<String> {
        self.iter().map(|(key, _)| key).collect()
    }
}

/// Reads JSON that another program sent, as JavaScript reads it. What `serde_json` refuses and
/// JavaScript does not is made readable first ([`readable`]).
pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, serde_json::Error> {
    serde_json::from_slice(bytes).or_else(|refusal| match readable(bytes) {
        Some(text) => serde_json::from_str(&text),
        None => Err(refusal),
    })
}

/// [`from_slice`] of a text.
pub fn from_str<T: DeserializeOwned>(text: &str) -> Result<T, serde_json::Error> {
    from_slice(text.as_bytes())
}

/// The documents that `text` holds one after another, each read as [`from_slice`] reads it, up to
/// the first that is no JSON, and that one's error.
pub fn documents(text: &str) -> (Vec<Value>, Option<serde_json::Error>) {
    let read = |text: &str| {
        let text = with_ordinary_keys(text.as_bytes());
        let mut documents = Vec::new();
        for document in serde_json::Deserializer::from_slice(&text).into_iter() {
            match document {
                Ok(document) => documents.push(document),
                Err(refusal) => return (documents, Some(refusal)),
            }
        }
        (documents, None)
    };
    let as_sent = read(text);
    if as_sent.1.is_none() {
        return as_sent;
    }
    match readable(text.as_bytes()) {
        Some(text) => read(&text),
        None => as_sent,
    }
}

/// `json` without what `serde_json` refuses and JavaScript reads, `None` when it holds nothing of
/// the kind. Half of a surrogate pair (`"\ud83d"`, what a text cut in the middle of an emoji ends
/// with) and bytes that are no UTF-8 become U+FFFD, a number past what a double holds (`1e400`)
/// the null that JavaScript stores of it, and a byte order mark is left out.
pub fn readable(json: &[u8]) -> Option<String> {
    let sent = String::from_utf8_lossy(json);
    let text = sent.strip_prefix('\u{feff}').unwrap_or(&sent);
    let mut made = String::new();
    let (mut at, mut copied, mut in_string) = (0, 0, false);
    while let Some(byte) = text.as_bytes().get(at) {
        let (length, stands_for) = match byte {
            b'"' => {
                in_string = !in_string;
                (1, None)
            }
            b'\\' if in_string => escape_at(text, at),
            b'-' | b'0'..=b'9' if !in_string => number_at(text, at),
            _ => (1, None),
        };
        if let Some(stands_for) = stands_for {
            made.push_str(text.get(copied..at)?);
            made.push_str(stands_for);
            copied = at + length;
        }
        at += length;
    }
    if copied == 0 && matches!(sent, Cow::Borrowed(sent) if sent.len() == text.len()) {
        return None;
    }
    made.push_str(text.get(copied..)?);
    Some(made)
}

/// The length of the escape at `at`, and what stands for it when it is half of a surrogate pair.
fn escape_at(text: &str, at: usize) -> (usize, Option<&'static str>) {
    let unit = |at: usize| {
        let digits = text.get(at..at + 6)?.strip_prefix("\\u")?;
        u32::from_str_radix(digits, 16).ok()
    };
    match unit(at) {
        Some(0xd800..=0xdbff) if matches!(unit(at + 6), Some(0xdc00..=0xdfff)) => (12, None),
        Some(0xd800..=0xdfff) => (6, Some("\u{fffd}")),
        _ => (2, None),
    }
}

/// The length of the number at `at`, and what stands for it when no double holds it.
fn number_at(text: &str, at: usize) -> (usize, Option<&'static str>) {
    let length = text
        .bytes()
        .skip(at)
        .take_while(|byte| matches!(byte, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E'))
        .count();
    let number = text.get(at..at + length).unwrap_or_default();
    let is_past = number.parse::<f64>().is_ok_and(f64::is_infinite);
    (length, is_past.then_some("null"))
}

/// `JSON.parse(text)`, `None` where it throws.
pub fn parse(text: &str) -> Option<JsValue> {
    parse_levels(text, MAX_DEPTH)
}

/// [`parse`], `None` also for JSON that nests more than `levels` objects and arrays.
pub fn parse_levels(text: &str, levels: usize) -> Option<JsValue> {
    parse_numbers(text, levels, |number| {
        number.parse().ok().map(JsValue::Number)
    })
}

/// [`parse`], with each number as the text that it is written as: a double changes a long one.
pub fn parse_with_numbers_as_texts(text: &str) -> Option<JsValue> {
    parse_numbers(text, MAX_DEPTH, |number| Some(number.into()))
}

/// [`parse_levels`], with what `number` makes of the text of each number.
fn parse_numbers<'a>(
    text: &'a str,
    levels: usize,
    number: impl FnMut(&'a str) -> Option<JsValue>,
) -> Option<JsValue> {
    let mut parser = Parser {
        text,
        bytes: text.as_bytes(),
        position: 0,
        depth: 0,
        levels,
        number,
    };

    parser.skip_white_space();
    let value = parser.value()?;
    parser.skip_white_space();

    if parser.position != parser.bytes.len() {
        return None;
    }

    Some(value)
}

struct Parser<'a, N> {
    text: &'a str,
    bytes: &'a [u8],
    position: usize,
    depth: usize,
    levels: usize,
    number: N,
}

impl<'a, N: FnMut(&'a str) -> Option<JsValue>> Parser<'a, N> {
    fn skip_white_space(&mut self) {
        while let Some(byte) = self.bytes.get(self.position) {
            if matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
                self.position += 1;
            } else {
                break;
            }
        }
    }

    fn eat(&mut self, expected: u8) -> Option<()> {
        if self.bytes.get(self.position) == Some(&expected) {
            self.position += 1;
            Some(())
        } else {
            None
        }
    }

    fn eat_word(&mut self, word: &str) -> Option<()> {
        if self.bytes.get(self.position..self.position + word.len()) == Some(word.as_bytes()) {
            self.position += word.len();
            Some(())
        } else {
            None
        }
    }

    fn value(&mut self) -> Option<JsValue> {
        match self.bytes.get(self.position)? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(JsValue::String),
            b't' => self.eat_word("true").map(|()| JsValue::Bool(true)),
            b'f' => self.eat_word("false").map(|()| JsValue::Bool(false)),
            b'n' => self.eat_word("null").map(|()| JsValue::Null),
            _ => self.number(),
        }
    }

    fn enter(&mut self) -> Option<()> {
        self.depth += 1;

        if self.depth > self.levels {
            None
        } else {
            Some(())
        }
    }

    fn object(&mut self) -> Option<JsValue> {
        self.enter()?;
        self.eat(b'{')?;
        self.skip_white_space();
        let mut object = JsObject::new();

        if self.eat(b'}').is_some() {
            self.depth -= 1;
            return Some(JsValue::Object(object));
        }

        loop {
            self.skip_white_space();

            if self.bytes.get(self.position) != Some(&b'"') {
                return None;
            }

            let key = self.string()?;
            self.skip_white_space();
            self.eat(b':')?;
            self.skip_white_space();
            let value = self.value()?;
            object.insert(key, value);
            self.skip_white_space();

            match self.bytes.get(self.position)? {
                b',' => self.position += 1,
                b'}' => {
                    self.position += 1;
                    break;
                }
                _ => return None,
            }
        }

        self.depth -= 1;

        Some(JsValue::Object(object))
    }

    fn array(&mut self) -> Option<JsValue> {
        self.enter()?;
        self.eat(b'[')?;
        self.skip_white_space();
        let mut items = Vec::new();

        if self.eat(b']').is_some() {
            self.depth -= 1;
            return Some(JsValue::Array(items));
        }

        loop {
            self.skip_white_space();
            items.push(self.value()?);
            self.skip_white_space();

            match self.bytes.get(self.position)? {
                b',' => self.position += 1,
                b']' => {
                    self.position += 1;
                    break;
                }
                _ => return None,
            }
        }

        self.depth -= 1;

        Some(JsValue::Array(items))
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.text.get(self.position..self.position + 4)?;

        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }

        self.position += 4;

        u32::from_str_radix(digits, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let mut text = String::new();
        let mut run_start = self.position;

        loop {
            let byte = *self.bytes.get(self.position)?;

            match byte {
                b'"' => {
                    text.push_str(self.text.get(run_start..self.position)?);
                    self.position += 1;
                    return Some(text);
                }
                b'\\' => {
                    text.push_str(self.text.get(run_start..self.position)?);
                    self.position += 1;
                    let escape = *self.bytes.get(self.position)?;
                    self.position += 1;

                    match escape {
                        b'"' => text.push('"'),
                        b'\\' => text.push('\\'),
                        b'/' => text.push('/'),
                        b'b' => text.push('\u{8}'),
                        b'f' => text.push('\u{c}'),
                        b'n' => text.push('\n'),
                        b'r' => text.push('\r'),
                        b't' => text.push('\t'),
                        b'u' => {
                            let unit = self.hex4()?;

                            if (0xd800..0xdc00).contains(&unit) {
                                // A high surrogate: with its low one, one character.
                                let rest = self.bytes.get(self.position..self.position + 2);

                                if rest == Some(b"\\u".as_slice()) {
                                    let saved = self.position;
                                    self.position += 2;
                                    let low = self.hex4()?;

                                    if (0xdc00..0xe000).contains(&low) {
                                        let code =
                                            0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00);
                                        text.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                                    } else {
                                        text.push('\u{fffd}');
                                        self.position = saved;
                                    }
                                } else {
                                    text.push('\u{fffd}');
                                }
                            } else {
                                text.push(char::from_u32(unit).unwrap_or('\u{fffd}'));
                            }
                        }
                        _ => return None,
                    }

                    run_start = self.position;
                }
                0..=0x1f => return None,
                _ => self.position += 1,
            }
        }
    }

    fn number(&mut self) -> Option<JsValue> {
        let start = self.position;
        self.eat(b'-');

        match self.bytes.get(self.position)? {
            b'0' => self.position += 1,
            b'1'..=b'9' => {
                while self
                    .bytes
                    .get(self.position)
                    .is_some_and(u8::is_ascii_digit)
                {
                    self.position += 1;
                }
            }
            _ => return None,
        }

        if self.eat(b'.').is_some() {
            let digits = self.position;

            while self
                .bytes
                .get(self.position)
                .is_some_and(u8::is_ascii_digit)
            {
                self.position += 1;
            }

            if self.position == digits {
                return None;
            }
        }

        if matches!(self.bytes.get(self.position), Some(b'e') | Some(b'E')) {
            self.position += 1;

            if matches!(self.bytes.get(self.position), Some(b'+') | Some(b'-')) {
                self.position += 1;
            }

            let digits = self.position;

            while self
                .bytes
                .get(self.position)
                .is_some_and(u8::is_ascii_digit)
            {
                self.position += 1;
            }

            if self.position == digits {
                return None;
            }
        }

        let text: &'a str = self.text;
        (self.number)(text.get(start..self.position)?)
    }
}

/// `JSON.stringify(value)`.
pub fn stringify(value: &JsValue) -> String {
    write_value(value, false, usize::MAX, json_number_text)
}

/// `JSON.stringify(value, null, 2)`.
pub fn stringify_indented(value: &JsValue) -> String {
    write_value(value, true, usize::MAX, json_number_text)
}

/// The beginning of [`stringify_indented`]: all of it where that is no more than `most_bytes`,
/// and longer than `most_bytes`, by less than a line, where it was not written to its end. For
/// who keeps only the first bytes: the indents of a value inside many others take thousands of
/// times the memory that the value takes.
pub fn stringify_indented_head(value: &JsValue, most_bytes: usize) -> String {
    write_value(value, true, most_bytes, json_number_text)
}

/// `JSON.stringify(JSON.parse(text))`, `None` where it throws, with every number the one that
/// `text` writes: one that a double changes stays as it is written.
pub fn compact(text: &str) -> Option<String> {
    let mut numbers = Vec::new();
    // Each number is its place among them.
    let value = parse_numbers(text, MAX_DEPTH, |number| {
        numbers.push(number);
        Some(JsValue::Number((numbers.len() - 1) as f64))
    })?;
    Some(write_value(&value, false, usize::MAX, |place| {
        same_number_text(numbers.get(place as usize).copied().unwrap_or_default())
    }))
}

/// A number as `JSON.stringify` writes it.
fn json_number_text(number: f64) -> String {
    if number.is_finite() {
        number_to_string(number)
    } else {
        "null".to_owned()
    }
}

/// The number `written` as `JSON.stringify` writes it where that is the same number, and as it is
/// written where not.
fn same_number_text(written: &str) -> String {
    let short = written.parse().map(json_number_text).unwrap_or_default();
    if short == written || decimal(&short).is_some_and(|short| Some(short) == decimal(written)) {
        short
    } else {
        written.to_owned()
    }
}

/// A decimal number as its digits, without the zeros around them, and the power of ten that they
/// are taken times: `1500`, `1500.0` and `1.5e3` are one. `None` for what is no number, and for a
/// power past all counting.
fn decimal(number: &str) -> Option<(String, i64)> {
    let (mantissa, power) = number.split_once(['e', 'E']).unwrap_or((number, "0"));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let (sign, whole) = match whole.strip_prefix('-') {
        Some(whole) => ("-", whole),
        None => ("", whole),
    };
    let digits = format!("{whole}{fraction}");
    if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let digits = digits.trim_start_matches('0');
    let kept = digits.trim_end_matches('0');
    if kept.is_empty() {
        return Some((String::new(), 0));
    }
    let zeros = (digits.len() - kept.len()) as i64;
    let power = power.parse::<i64>().ok()?;
    let power = power.checked_add(zeros - fraction.len() as i64)?;
    Some((format!("{sign}{kept}"), power))
}

/// A list or an object that is being written: what is left of it.
enum Unwritten<'v> {
    List(std::slice::Iter<'v, JsValue>),
    Object(Entries<'v>),
}

/// `value` as JSON, a number in it as `number_text` writes it; when it `is_indented`, each item on
/// a line of its own. It stops once it has written more than `most_bytes`. In a loop of its own,
/// for the reason that [`crate::js_remade`] names.
fn write_value(
    value: &JsValue,
    is_indented: bool,
    most_bytes: usize,
    number_text: impl Fn(f64) -> String,
) -> String {
    let new_line = |out: &mut String, level: usize| {
        if is_indented {
            out.push('\n');
            (0..level).for_each(|_| out.push_str("  "));
        }
    };
    let after_key = if is_indented { ": " } else { ":" };
    let mut out = String::new();
    let mut open: Vec<Unwritten<'_>> = Vec::new();
    let mut value = value;
    loop {
        // Whether nothing of the innermost list or object is written yet.
        let mut is_begun = false;
        match value {
            JsValue::Null => out.push_str("null"),
            JsValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
            JsValue::Number(number) => out.push_str(&number_text(*number)),
            JsValue::String(text) => write_string_head(&mut out, text, most_bytes),
            JsValue::Array(items) => {
                out.push('[');
                open.push(Unwritten::List(items.iter()));
                is_begun = true;
            }
            JsValue::Object(object) => {
                out.push('{');
                open.push(Unwritten::Object(object.iter()));
                is_begun = true;
            }
        }
        // The next value, past the end of each list and object that has none left.
        value = loop {
            if out.len() > most_bytes {
                return out;
            }
            let level = open.len();
            let (next, end) = match open.last_mut() {
                None => return out,
                Some(Unwritten::List(items)) => (items.next().map(|item| (None, item)), ']'),
                Some(Unwritten::Object(fields)) => {
                    let next = fields.next().map(|(key, field)| (Some(key), field));
                    (next, '}')
                }
            };
            let Some((key, next)) = next else {
                open.pop();
                if !is_begun {
                    new_line(&mut out, level - 1);
                }
                out.push(end);
                is_begun = false;
                continue;
            };
            if !is_begun {
                out.push(',');
            }
            new_line(&mut out, level);
            if let Some(key) = key {
                write_string_head(&mut out, &key, most_bytes);
                if out.len() > most_bytes {
                    return out;
                }
                out.push_str(after_key);
            }
            break next;
        };
    }
}

/// A text as `JSON.stringify` writes it.
pub fn write_string(out: &mut String, text: &str) {
    write_string_head(out, text, usize::MAX);
}

/// A text as `JSON.stringify` writes it, until `out` is longer than `most_bytes`.
fn write_string_head(out: &mut String, text: &str, most_bytes: usize) {
    out.push('"');

    for character in text.chars() {
        if out.len() > most_bytes {
            return;
        }
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }

    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_are_listed_in_javascripts_order() {
        let value = parse(r#"{"b":1,"10":2,"a":3,"2":4,"b":5}"#);
        let object = value.as_ref().and_then(JsValue::as_object);

        assert_eq!(
            object.map(JsObject::keys),
            Some(vec![
                "2".to_owned(),
                "10".to_owned(),
                "b".to_owned(),
                "a".to_owned()
            ])
        );
        assert_eq!(object.and_then(|o| o.get("b")), Some(&JsValue::Number(5.0)));
    }

    #[test]
    fn what_json_parse_refuses_is_refused() {
        for text in [
            "",
            "{",
            "{\"a\":1,}",
            "[1,]",
            "{'a':1}",
            "01",
            "1.",
            ".5",
            "\"a\u{1}b\"",
            "NaN",
            "{\"a\":1} x",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn texts_round_trip_as_json_stringify_writes_them() {
        let value = parse(r#"{"a":"x\"y\\z\n\u0001é😀","n":[1.5,1e21,-0,null,true]}"#);

        assert_eq!(
            value.as_ref().map(stringify).as_deref(),
            Some(r#"{"a":"x\"y\\z\n\u0001é😀","n":[1.5,1e+21,0,null,true]}"#)
        );
    }

    /// #20705: a number that a double holds is written as JavaScript writes it, and any other as
    /// it came.
    #[test]
    fn json_is_made_compact_without_changing_a_number() {
        for (written, short) in [
            ("0", "0"),
            ("-7", "-7"),
            ("41.0", "41"),
            ("1.50", "1.5"),
            ("-0.0", "0"),
            ("1E3", "1000"),
            ("1500e-3", "1.5"),
            ("0.0000001", "1e-7"),
            ("1.7976931348623157E308", "1.7976931348623157e+308"),
            ("9007199254740992", "9007199254740992"),
            // The first whole number that no double holds.
            ("9007199254740993", "9007199254740993"),
            ("12345678901234567890", "12345678901234567890"),
            ("-12345678901234567890.0", "-12345678901234567890.0"),
            (
                "1234567890123456789012345678901",
                "1234567890123456789012345678901",
            ),
            ("3.141592653589793238", "3.141592653589793238"),
            ("1e400", "1e400"),
            ("1e-400", "1e-400"),
            ("1e99999999999999999999", "1e99999999999999999999"),
            ("0e99999999999999999999", "0"),
        ] {
            assert_eq!(compact(written).as_deref(), Some(short), "{written}");
        }
        assert_eq!(
            compact(r#" { "b" : [ 12345678901234567890 , 2.0 ], "2": "\ud83d", "a" : null, "b": [
                { "id" : 12345678901234567891, "12345678901234567890" : true } ] } "#)
            .as_deref(),
            Some("{\"2\":\"\u{fffd}\",\"b\":[{\"id\":12345678901234567891,\"12345678901234567890\":true}],\"a\":null}")
        );
        assert_eq!(compact(r#""12.0""#).as_deref(), Some(r#""12.0""#));
        for refused in ["", "one", "[1,]", "01"] {
            assert_eq!(compact(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn numbers_are_read_as_the_texts_that_they_are_written_as() {
        let value =
            parse_with_numbers_as_texts(r#"{"id":12345678901234567890,"n":[1.50,"2",null]}"#);
        assert_eq!(
            value,
            Some(json!({"id": "12345678901234567890", "n": ["1.50", "2", null]}).into())
        );
        assert_eq!(parse_with_numbers_as_texts("[1.]"), None);
    }

    #[test]
    fn a_value_is_handed_on_with_its_numbers_as_javascript_writes_them() {
        let value = parse(r#"{"b":[1.0,2.5,1e400,null],"2":true,"a":{"c":"x"}}"#);
        let handed_on = json!({"b": [1, 2.5, null, null], "2": true, "a": {"c": "x"}});

        assert_eq!(value.map(Value::from), Some(handed_on.clone()));
        assert_eq!(Value::from(JsValue::from(&handed_on)), handed_on);
    }

    /// #16974: a value goes through `serde` with the keys of its objects where they were.
    #[test]
    fn a_value_is_written_and_read_in_its_order() -> Result<(), serde_json::Error> {
        let text = r#"{"7":[1,2.5,-3,null],"id":"evt_1","alert":{"title":"CPU","host":"db1"},"created":1767323045}"#;
        let value: JsValue = serde_json::from_str(text)?;

        assert_eq!(serde_json::to_string(&value)?, text);
        assert_eq!(Some(&value), parse(text).as_ref());
        assert_eq!(value["alert"]["host"], JsValue::from("db1"));
        assert_eq!(value["7"][1], JsValue::Number(2.5));
        assert_eq!((&value["none"]["at"], &value["7"][9]), (&NOTHING, &NOTHING));

        let unordered: Value = serde_json::from_str(text)?;
        assert_eq!(value, unordered);
        assert_eq!(JsValue::from(unordered.clone()), unordered);
        for other in [
            json!({ "id": "evt_1" }),
            json!([1, 2.5, -3, null]),
            json!(null),
        ] {
            assert_ne!(value, other);
        }
        assert_ne!(value["7"], json!([1, 2.5, -3]));
        Ok(())
    }

    /// A value of `levels` lists or objects, each in the one before.
    fn nested(levels: usize, around: impl Fn(JsValue) -> JsValue) -> JsValue {
        (0..levels).fold("x".into(), |inner, _| around(inner))
    }

    /// `work` on a thread with as much stack as a server's: past its end the process stops, the
    /// test's own.
    fn on_a_small_stack(work: impl FnOnce() + Send + 'static) {
        let thread = std::thread::Builder::new().stack_size(2 * 1024 * 1024);
        let ended = thread.spawn(work).map(std::thread::JoinHandle::join);
        assert!(matches!(ended, Ok(Ok(()))), "{ended:?}");
    }

    /// #16974: a script hands on values of a thousand levels, and a run copies and writes them on
    /// the server's threads.
    #[test]
    fn a_value_nested_deeply_is_copied_and_written_without_much_stack() {
        let list = |inner| JsValue::Array(vec![inner]);
        let object = |inner| JsObject::from([("a", inner)]).into();
        on_a_small_stack(move || {
            for (value, opens, closes) in [
                (nested(3_000, list), "[", "]"),
                (nested(3_000, object), "{\"a\":", "}"),
            ] {
                let text = format!("{}\"x\"{}", opens.repeat(3_000), closes.repeat(3_000));
                assert_eq!(stringify(&value.clone()), text);
                assert_eq!(stringify(&Value::from(value.clone()).into()), text);
                assert_eq!(stringify(&(&Value::from(value.clone())).into()), text);
                let louder = value.with_texts(str::to_uppercase);
                assert_eq!(stringify(&louder), text.to_uppercase());
                assert_eq!(stringify(&value.with_values(|_| None)), text);
                assert_eq!(stringify_indented(&value).lines().count(), 6_001);
            }
        });
        // Through `serde`, which calls itself for each: as many as a script can hand on.
        on_a_small_stack(move || {
            for value in [nested(1_000, list), nested(1_000, object)] {
                let read = serde_json::to_value(&value).map(|read| stringify(&read.into()));
                assert_eq!(read.ok(), Some(stringify(&value)));
                assert_eq!(serde_json::to_string(&value).ok(), Some(stringify(&value)));
            }
        });
    }

    #[test]
    fn a_value_is_written_on_lines_of_its_own_as_javascript_does() {
        let value = parse(r#"{"a":[],"b":{},"c":[1,{"d":null,"e":[[],"x"]}],"2":true}"#);
        let indented = r#"{
  "2": true,
  "a": [],
  "b": {},
  "c": [
    1,
    {
      "d": null,
      "e": [
        [],
        "x"
      ]
    }
  ]
}"#;
        let value = value.unwrap_or_default();
        assert_eq!(stringify_indented(&value), indented);
        assert_eq!(value.clone(), value);
        assert_eq!(
            stringify(&value.with_texts(|text| format!("{text}!"))),
            r#"{"2!":true,"a!":[],"b!":{},"c!":[1,{"d!":null,"e!":[[],"x!"]}]}"#
        );
    }

    #[test]
    fn a_value_is_replaced_wherever_it_is() {
        let value = parse(r#"{"a":[1,"1",{"b":1}],"c":{"b":1},"d":[]}"#).unwrap_or_default();
        let without = |gone: &JsValue| {
            stringify(&value.with_values(|value| (value == gone).then(|| "x".into())))
        };
        let one = JsValue::Number(1.0);
        assert_eq!(
            without(&one),
            r#"{"a":["x","1",{"b":"x"}],"c":{"b":"x"},"d":[]}"#
        );
        assert_eq!(
            without(&JsObject::from([("b", one)]).into()),
            r#"{"a":[1,"1","x"],"c":"x","d":[]}"#
        );
        assert_eq!(without(&value), r#""x""#);
        assert_eq!(without(&JsValue::Null), stringify(&value));
    }

    /// Whoever keeps the first bytes of a value laid out gets these bytes, and the writer stops
    /// there: in a list of many, among the ends of many lists, and in a long text or key.
    #[test]
    fn the_head_of_a_value_laid_out_is_its_beginning() {
        let numbers = JsValue::Array(vec![JsValue::Number(7.5); 40]);
        let deep = (0..40).fold(numbers, |inner, level| match level % 2 {
            0 => JsValue::Array(vec![inner]),
            _ => JsObject::from([("in", inner)]).into(),
        });
        let (key, text) = ("\n".repeat(600), "é\"".repeat(600));
        let long = JsObject::from([(key.as_str(), text.into()), ("b", JsValue::Null)]).into();
        for value in [deep, long] {
            let whole = stringify_indented(&value);
            for most in 0..=whole.len() {
                let head = stringify_indented_head(&value, most);
                assert!(whole.starts_with(&head), "{most}: {head}");
                assert_eq!(head.len() > most, whole.len() > most, "{most}");
                assert!(head.len() < most + 100, "{most}: {}", head.len());
            }
        }
    }

    /// Every escape, both halves of a character past U+FFFF, and a half without the other, which
    /// a text here cannot hold.
    #[test]
    fn the_escapes_of_a_text_are_read() {
        for (written, read) in [
            (r#""😀""#, Some("😀")),
            (r#""\"\\\/\b\f\n\r\t""#, Some("\"\\/\u{8}\u{c}\n\r\t")),
            (r#""\u00e9\u0000""#, Some("é\0")),
            (r#""\ud83d\uDE00!""#, Some("😀!")),
            (r#""\ud83d""#, Some("\u{fffd}")),
            (r#""\ud83dx""#, Some("\u{fffd}x")),
            (r#""\ud83d\n""#, Some("\u{fffd}\n")),
            (r#""\ud83d\u0041""#, Some("\u{fffd}A")),
            (r#""\ud83d\ud83d\ude00""#, Some("\u{fffd}😀")),
            (r#""\ude00\ud83d""#, Some("\u{fffd}\u{fffd}")),
            // No JSON.
            (r#""\x41""#, None),
            (r#""\u41""#, None),
            (r#""\u+041""#, None),
            (r#""\ud83d\u12""#, None),
            (r#""\"#, None),
            (r#""a"#, None),
        ] {
            assert_eq!(parse(written), read.map(JsValue::from), "{written}");
        }
    }

    /// #17019: what `JSON.stringify` writes of a text cut in the middle of an emoji, and a number
    /// past what a double holds, are JSON to JavaScript.
    #[test]
    fn what_javascript_writes_is_read_as_it_reads_it() -> Result<(), serde_json::Error> {
        let sent = r#"{"cut":"abc\ud83d","\udc00key":["\ud83d\u0041","\ud83d\ude00","\\ud83d"],
            "past":[1e400,-1e400,1.5],"id":12345678901234567890}"#;
        assert!(serde_json::from_str::<Value>(sent).is_err());
        assert_eq!(
            from_str::<Value>(sent)?,
            json!({
                "cut": "abc\u{fffd}",
                "\u{fffd}key": ["\u{fffd}A", "\u{1f600}", "\\ud83d"],
                "past": [null, null, 1.5],
                "id": 12_345_678_901_234_567_890_u64,
            })
        );
        assert_eq!(from_slice::<Value>(b"\xef\xbb\xbf[1]")?, json!([1]));
        assert_eq!(from_slice::<Value>(b"[\"\xff\"]")?, json!(["\u{fffd}"]));
        // The rest is refused as it was.
        for refused in [
            "",
            "{",
            r#"{"a":"\ud83d"#,
            r#"{"a":1e400"#,
            r#""\ud8""#,
            "1e",
        ] {
            assert!(from_str::<Value>(refused).is_err(), "{refused:?}");
        }
        assert_eq!(readable(br#"{"a":["\\\"1e400",1e300]}"#), None);
        Ok(())
    }

    #[test]
    fn documents_after_one_another_are_read_up_to_the_first_that_is_none() {
        let read = |text: &str| {
            let (documents, refusal) = documents(text);
            (Value::Array(documents), refusal.is_some())
        };
        assert_eq!(
            read("{\"a\":1}\n[2] 3"),
            (json!([{ "a": 1 }, [2], 3]), false)
        );
        assert_eq!(
            read(r#"["\ud83d"]{"a":1e400}"#),
            (json!([["\u{fffd}"], { "a": null }]), false)
        );
        assert_eq!(read(r#"["\ud83d"] nothing"#), (json!([["\u{fffd}"]]), true));
        assert_eq!(read(""), (json!([]), false));
    }

    /// serde_json keeps this key for itself: the text under it would be read as JSON of its own.
    #[test]
    fn no_key_has_its_text_read_as_json() -> Result<(), serde_json::Error> {
        const KEY: &str = "$serde_json::private::RawValue";
        let json = json!({ KEY: "[1,2]" }).to_string();
        let form = JsObject::from([(KEY, "[1,2]".into())]);
        for read in [
            from_str(&json)?,
            from_slice(json.as_bytes())?,
            Value::Array(documents(&json).0),
            Value::from(parse(&json).unwrap_or_default()),
            Value::from(from_str::<JsValue>(&json)?),
            Value::from(JsValue::from(form)),
        ] {
            let written = read.to_string();
            assert!(written.contains(r#""[1,2]""#), "{written}");
            // It stays so for whoever reads it with serde_json itself, such as sqlx.
            assert!(!written.contains(KEY), "{written}");
        }
        Ok(())
    }

    #[test]
    fn a_document_nested_past_any_record_is_not_read() {
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));

        assert_eq!(parse(&deep), None);
        assert!(parse(&format!("{}{}", "[".repeat(100), "]".repeat(100))).is_some());
    }
}

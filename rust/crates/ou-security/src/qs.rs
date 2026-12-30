//! Query strings and form bodies read as Node's App reads them: qs 6.17's `parse`, under the
//! options Express 4.22 gives it for `req.query` (`parseExtendedQueryString`) and body-parser
//! 1.20.9 gives it for a form (`urlencoded({ extended: true })`).
//!
//! A parameter sent twice is an array, one sent with brackets an array or an object, and a
//! reader that wants one string (`OAuthHttp.getString`) finds none in either. The rarer shapes -
//! an index past the array limit, a value merged into an object - are read as qs reads them too,
//! so that a request means the same here as there. qs's options that neither parser sets
//! (`comma`, `allowDots`, a charset sentinel, `throwOnLimitExceeded`) are not carried, and both
//! parsers allow prototype names, so no key is dropped for being one but `__proto__`.

use ou_config::js_json::{JsObject, JsValue};

/// How deep, how long and how many qs reads.
#[derive(Debug, Clone, Copy)]
struct QsOptions {
    /// Bracket groups read after a key's parent (`depth`).
    depth: usize,
    /// Whether a key nested deeper than that is refused (`strictDepth`) or kept as one group.
    strict_depth: bool,
    /// Indices below this are an array's (`arrayLimit`); from it on, an object's keys. Both
    /// parsers set at least 100, so a pair of values never passes it.
    array_limit: usize,
    /// Parameters read (`parameterLimit`); the rest are dropped.
    parameter_limit: usize,
}

/// Express 4's `query parser` ("extended"): `qs.parse(str, { allowPrototypes: true,
/// arrayLimit: 1000 })`, at qs's own depth (5, kept whole past it) and parameter limit (1,000).
const EXPRESS_QUERY: QsOptions = QsOptions {
    depth: 5,
    strict_depth: false,
    array_limit: 1000,
    parameter_limit: 1000,
};

/// The fields body-parser reads in one form (`parameterLimit`).
pub const FORM_FIELD_LIMIT: usize = 1000;

/// A form body-parser refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormRefusal {
    /// More than 1,000 fields (`parameters.too.many`).
    TooManyFields,
    /// A key nested deeper than 32 bracket groups (`querystring.parse.rangeError`).
    TooDeep,
}

/// `req.query`, as Express reads a query string.
pub fn parse_query(query: &str) -> JsObject {
    // Not strict about depth, so nothing is refused.
    parse(query, EXPRESS_QUERY).unwrap_or_default()
}

/// A form body, as body-parser's extended reader reads it (`extendedparser`): one of more than
/// 1,000 fields, or with a key nested deeper than 32 groups, is refused; its arrays reach as far
/// as it has fields, and at least to 100.
pub fn parse_form(body: &str) -> Result<JsObject, FormRefusal> {
    let fields = body.matches('&').count() + 1;
    if fields > FORM_FIELD_LIMIT {
        return Err(FormRefusal::TooManyFields);
    }
    let options = QsOptions {
        depth: 32,
        strict_depth: true,
        array_limit: fields.max(100),
        parameter_limit: FORM_FIELD_LIMIT,
    };
    parse(body, options).map_err(|TooDeep| FormRefusal::TooDeep)
}

/// A key nested past a strict depth.
#[derive(Debug)]
struct TooDeep;

/// A value as qs holds one while it reads: JavaScript's strings, sparse arrays and objects, with
/// the marks qs keeps beside them (`markOverflow`, `markConflict`).
#[derive(Debug, Clone)]
enum Js {
    Str(String),
    Arr(Arr),
    Obj(Obj),
}

#[derive(Debug, Clone, Default)]
struct Arr {
    items: Items,
    conflict: Option<f64>,
}

/// An array's items, its holes only counted: a name of a few bytes (`a[999][999]`) makes arrays
/// of a thousand places for one value each.
#[derive(Debug, Clone, Default)]
struct Items {
    length: usize,
    /// The items that are there, by their index, in its order.
    held: Vec<(usize, Js)>,
}

impl Items {
    /// `count` holes, then `item`.
    fn after_holes(count: usize, item: Js) -> Self {
        Self {
            length: count + 1,
            held: vec![(count, item)],
        }
    }

    fn of(items: impl IntoIterator<Item = Js>) -> Self {
        let mut all = Self::default();
        items.into_iter().for_each(|item| all.push(item));
        all
    }

    fn push(&mut self, item: Js) {
        self.held.push((self.length, item));
        self.length += 1;
    }

    fn append(&mut self, more: Self) {
        let start = self.length;
        self.held.extend(
            more.held
                .into_iter()
                .map(|(index, item)| (start + index, item)),
        );
        self.length += more.length;
    }

    fn get_mut(&mut self, index: usize) -> Option<&mut Js> {
        let at = self.held.binary_search_by_key(&index, |(at, _)| *at).ok()?;
        self.held.get_mut(at).map(|(_, item)| item)
    }

    /// Puts `item` at an `index` where there is none.
    fn fill(&mut self, index: usize, item: Js) {
        let at = self.held.partition_point(|(at, _)| *at < index);
        self.held.insert(at, (index, item));
        self.length = self.length.max(index + 1);
    }
}

#[derive(Debug, Clone, Default)]
struct Obj {
    /// In JavaScript's order: array-index keys ascending, then the rest as they were added.
    entries: Vec<(String, Js)>,
    overflow: Option<f64>,
    conflict: Option<f64>,
}

impl Obj {
    fn get_mut(&mut self, key: &str) -> Option<&mut Js> {
        self.entries
            .iter_mut()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    /// Sets `key`, where JavaScript keeps it: in place if it is there, else in key order.
    fn set(&mut self, key: String, value: Js) {
        if let Some(slot) = self.get_mut(&key) {
            *slot = value;
            return;
        }
        let at = match array_index(&key) {
            Some(index) => self
                .entries
                .iter()
                .position(|(k, _)| array_index(k).is_none_or(|other| other > index))
                .unwrap_or(self.entries.len()),
            None => self.entries.len(),
        };
        self.entries.insert(at, (key, value));
    }
}

/// `utils.decode`: `+` is a space, and the rest is `decodeURIComponent`'s, or - for an escape it
/// refuses - the text as it came.
fn decode(text: &str) -> String {
    let spaced = text.replace('+', " ");
    if !text.contains('%') {
        return spaced;
    }
    decode_uri_component(&spaced).unwrap_or(spaced)
}

/// `decodeURIComponent`: every `%XX` read as a byte, and the whole read as UTF-8, strictly. `None`
/// where it throws.
pub fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes
                .get(i + 1..i + 3)
                .filter(|h| h.iter().all(u8::is_ascii_hexdigit))?;
            out.push(
                hex.iter()
                    .fold(0, |byte, digit| byte * 16 + hex_value(*digit)),
            );
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

const fn hex_value(digit: u8) -> u8 {
    match digit {
        b'0'..=b'9' => digit - b'0',
        b'a'..=b'f' => digit - b'a' + 10,
        _ => digit - b'A' + 10,
    }
}

/// qs reads `%5B` and `%5D` as brackets before it splits the string, in keys and values alike.
fn unescape_brackets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let escape = rest.get(at..at + 3).map(str::to_ascii_uppercase);
        let (piece, skip) = match escape.as_deref() {
            Some("%5B") => ("[", 3),
            Some("%5D") => ("]", 3),
            _ => ("%", 1),
        };
        out.push_str(piece);
        rest = &rest[at + skip..];
    }
    out.push_str(rest);
    out
}

/// The integer JavaScript's `String(parseInt(text, 10))` gives back as `text`, if it does: no
/// sign but `-`, no leading zero, and short enough to print as written.
fn js_integer(text: &str) -> Option<f64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && text != "-0"
        && digits.len() <= 21;
    let value: f64 = text.parse().ok().filter(|_| canonical)?;
    (digits.len() <= 15 || value.to_string() == text).then_some(value)
}

/// A key JavaScript orders first, as an array index (0 to 2^32 - 2).
fn array_index(key: &str) -> Option<f64> {
    js_integer(key).filter(|v| *v >= 0.0 && *v < 4_294_967_295.0)
}

fn key_of(index: f64) -> String {
    index.to_string()
}

/// `parseValues`: each parameter's key and value decoded, a key sent again combined with what it
/// had (`duplicates: 'combine'`).
fn parse_values(input: &str, options: QsOptions) -> Obj {
    let clean = unescape_brackets(input);
    let mut obj = Obj::default();
    for part in clean.split('&').take(options.parameter_limit) {
        let split = part.find("]=").map(|at| at + 1).or_else(|| part.find('='));
        let (key, value) = match split {
            Some(at) => (decode(&part[..at]), decode(&part[at + 1..])),
            None => (decode(part), String::new()),
        };
        match obj.get_mut(&key) {
            // `utils.combine`: `[].concat(had, value)`. No key is sent more often than there are
            // parameters, which neither parser's array limit is below, so it stays an array.
            Some(existing) => {
                let had = std::mem::replace(existing, Js::Str(String::new()));
                let mut items = spread(had);
                items.push(Js::Str(value));
                *existing = Js::Arr(Arr {
                    items,
                    conflict: None,
                });
            }
            None => obj.set(key, Js::Str(value)),
        }
    }
    obj
}

/// What `concat` adds of a value: an array's items, holes and all, or the value itself.
fn spread(value: Js) -> Items {
    match value {
        Js::Arr(arr) => arr.items,
        other => Items::of([other]),
    }
}

/// `utils.arrayToObject`: an array's items at their indices, its holes left out.
fn array_to_object(items: Items) -> Obj {
    let mut obj = Obj::default();
    for (index, item) in items.held {
        obj.set(index.to_string(), item);
    }
    obj
}

/// `splitKeyIntoSegments`: a key's parent - what comes before its first `[` - and its bracket
/// groups, nested brackets kept within the group they open. A group left open is kept whole.
fn split_key_into_segments(key: &str, options: QsOptions) -> Result<Vec<String>, TooDeep> {
    let first = key.find('[');
    let parent = first.map_or(key, |at| &key[..at]);
    let mut segments = Vec::new();
    if !parent.is_empty() {
        segments.push(parent.to_string());
    }
    let bytes = key.as_bytes();
    let mut open = first;
    let mut collected = 0;
    while let Some(at) = open.filter(|_| collected < options.depth) {
        let mut level = 1;
        let close = bytes[at + 1..].iter().position(|byte| {
            match byte {
                b'[' => level += 1,
                b']' => level -= 1,
                _ => {}
            }
            level == 0
        });
        let Some(close) = close.map(|offset| at + 1 + offset) else {
            segments.push(format!("[{}]", &key[at..]));
            return Ok(segments);
        };
        segments.push(key[at..=close].to_string());
        collected += 1;
        open = key[close + 1..].find('[').map(|offset| close + 1 + offset);
    }
    if let Some(at) = open {
        if options.strict_depth {
            return Err(TooDeep);
        }
        segments.push(format!("[{}]", &key[at..]));
    }
    Ok(segments)
}

/// `parseObject`: the value a key's segments make of its value, built from the last segment out.
fn parse_object(chain: &[String], value: Js, options: QsOptions) -> Js {
    let mut leaf = value;
    for root in chain.iter().rev() {
        leaf = if root == "[]" {
            // `utils.combine([], leaf)`, which an array no longer than the limit stays within.
            match leaf {
                Js::Obj(obj) if obj.overflow.is_some() => Js::Obj(obj),
                other => Js::Arr(Arr {
                    items: spread(other),
                    conflict: None,
                }),
            }
        } else {
            let clean = root
                .strip_prefix('[')
                .and_then(|inner| inner.strip_suffix(']'))
                .unwrap_or(root);
            let index = array_index_of(root, clean);
            match index {
                Some(index) if index < options.array_limit as f64 => Js::Arr(Arr {
                    items: Items::after_holes(index as usize, leaf),
                    conflict: None,
                }),
                Some(index) => {
                    let mut obj = Obj {
                        overflow: Some(index),
                        ..Obj::default()
                    };
                    obj.set(key_of(index), leaf);
                    Js::Obj(obj)
                }
                None if clean == "__proto__" => Js::Obj(Obj::default()),
                None => {
                    let mut obj = Obj::default();
                    obj.set(clean.to_string(), leaf);
                    Js::Obj(obj)
                }
            }
        };
    }
    leaf
}

/// The array index a bracket group names (`[3]`), which a parent (`3`) never does.
fn array_index_of(root: &str, clean: &str) -> Option<f64> {
    js_integer(clean).filter(|index| root != clean && *index >= 0.0)
}

/// What `merge` merges that is not a string.
#[derive(Debug)]
enum Collection {
    Arr(Arr),
    Obj(Obj),
}

impl Collection {
    fn into_js(self) -> Js {
        match self {
            Self::Arr(arr) => Js::Arr(arr),
            Self::Obj(obj) => Js::Obj(obj),
        }
    }
}

/// `utils.merge` under the options both parsers give: `strictMerge`, and no `plainObjects`.
fn merge(target: Js, source: Js, limit: usize) -> Js {
    match source {
        // `if (!source) return target`: of the values qs makes, only "" is falsy.
        Js::Str(text) if text.is_empty() => target,
        Js::Str(text) => merge_text(target, text, limit),
        Js::Arr(arr) => merge_collection(target, Collection::Arr(arr), limit),
        Js::Obj(obj) => merge_collection(target, Collection::Obj(obj), limit),
    }
}

/// A string merged into what is there.
fn merge_text(target: Js, text: String, limit: usize) -> Js {
    match target {
        Js::Arr(mut arr) => {
            let max = arr.items.length;
            arr.items.push(Js::Str(text));
            if max >= limit {
                return Js::Obj(Obj {
                    overflow: Some(max as f64),
                    ..array_to_object(arr.items)
                });
            }
            Js::Arr(arr)
        }
        Js::Obj(mut obj) => {
            if let Some(max) = obj.overflow {
                obj.set(key_of(max + 1.0), Js::Str(text));
                obj.overflow = Some(max + 1.0);
            } else if let Some(conflict) = obj.conflict {
                obj.set(key_of(conflict + 1.0), Js::Str(text));
                obj.conflict = Some(conflict + 1.0);
            } else {
                // `limitedPair`, marked as a conflict.
                return Js::Arr(Arr {
                    items: Items::of([Js::Obj(obj), Js::Str(text)]),
                    conflict: Some(1.0),
                });
            }
            Js::Obj(obj)
        }
        // `limitedPair`, unmarked.
        Js::Str(had) => Js::Arr(Arr {
            items: Items::of([Js::Str(had), Js::Str(text)]),
            conflict: None,
        }),
    }
}

/// An array or an object merged into what is there.
fn merge_collection(target: Js, source: Collection, limit: usize) -> Js {
    match (target, source) {
        (
            Js::Str(text),
            Collection::Obj(Obj {
                entries,
                overflow: Some(max),
                ..
            }),
        ) => {
            let mut result = Obj::default();
            result.set("0".to_string(), Js::Str(text));
            // An object past the limit is keyed by its indices, each moved up one.
            for (key, value) in entries {
                let moved = js_integer(&key).map_or(f64::NAN, |index| index + 1.0);
                result.set(key_of(moved), value);
            }
            result.overflow = Some(max + 1.0);
            Js::Obj(result)
        }
        (Js::Str(text), source) => {
            let mut items = Items::of([Js::Str(text)]);
            items.append(spread(source.into_js()));
            within_limit(items, None, limit)
        }
        (Js::Arr(mut target), Collection::Arr(source)) => {
            for (i, item) in source.items.held {
                match target.items.get_mut(i) {
                    Some(had) if is_collection(had) && is_collection(&item) => {
                        let taken = std::mem::replace(had, Js::Str(String::new()));
                        *had = merge(taken, item, limit);
                    }
                    Some(_) => target.items.push(item),
                    None => target.items.fill(i, item),
                }
            }
            within_limit(target.items, target.conflict, limit)
        }
        (Js::Arr(target), Collection::Obj(source)) => {
            let conflict = target
                .conflict
                .map(|_| target.items.length.saturating_sub(1) as f64);
            let obj = Obj {
                conflict,
                ..array_to_object(target.items)
            };
            merge_entries(obj, source.entries, source.overflow, limit)
        }
        (Js::Obj(target), Collection::Arr(source)) => {
            let entries = source
                .items
                .held
                .into_iter()
                .map(|(i, item)| (i.to_string(), item))
                .collect();
            merge_entries(target, entries, None, limit)
        }
        (Js::Obj(target), Collection::Obj(source)) => {
            merge_entries(target, source.entries, source.overflow, limit)
        }
    }
}

/// An array, or - longer than `limit` - the object qs makes of it (`markOverflow`).
fn within_limit(items: Items, conflict: Option<f64>, limit: usize) -> Js {
    if items.length > limit {
        let max = (items.length - 1) as f64;
        return Js::Obj(Obj {
            overflow: Some(max),
            ..array_to_object(items)
        });
    }
    Js::Arr(Arr { items, conflict })
}

/// The `reduce` over the source's keys that ends `utils.merge`.
fn merge_entries(
    mut acc: Obj,
    entries: Vec<(String, Js)>,
    source_overflow: Option<f64>,
    limit: usize,
) -> Js {
    for (key, value) in entries {
        let merged = match acc.get_mut(&key) {
            Some(had) => {
                let taken = std::mem::replace(had, Js::Str(String::new()));
                merge(taken, value, limit)
            }
            None => value,
        };
        acc.set(key.clone(), merged);
        if let (Some(max), None) = (source_overflow, acc.overflow) {
            acc.overflow = Some(max_numeric_index(&acc, max));
        }
        let number = js_integer(&key);
        if let (Some(max), Some(n)) = (acc.overflow, number) {
            if n >= 0.0 && n > max {
                acc.overflow = Some(n);
            }
        }
        if let (Some(conflict), Some(n)) = (acc.conflict, number) {
            if n > conflict {
                acc.conflict = Some(n);
            }
        }
    }
    Js::Obj(acc)
}

/// `utils.maxNumericIndex`: the highest integer key, or `min`.
fn max_numeric_index(obj: &Obj, min: f64) -> f64 {
    obj.entries
        .iter()
        .filter_map(|(key, _)| js_integer(key))
        .fold(min, f64::max)
}

const fn is_collection(value: &Js) -> bool {
    matches!(value, Js::Arr(_) | Js::Obj(_))
}

/// `utils.compact`: every array's holes taken out, as JSON has none.
fn into_value(value: Js) -> JsValue {
    match value {
        Js::Str(text) => JsValue::String(text),
        Js::Arr(arr) => {
            let items = arr.items.held.into_iter();
            JsValue::Array(items.map(|(_, item)| into_value(item)).collect())
        }
        Js::Obj(obj) => JsValue::Object(into_object(obj)),
    }
}

fn into_object(obj: Obj) -> JsObject {
    let mut object = JsObject::new();
    for (key, value) in obj.entries {
        object.insert(key, into_value(value));
    }
    object
}

/// qs's `parse`, for the options given.
fn parse(input: &str, options: QsOptions) -> Result<JsObject, TooDeep> {
    let mut read = Js::Obj(Obj::default());
    for (key, value) in parse_values(input, options).entries {
        // `parseKeys` drops a key that is empty.
        if key.is_empty() {
            continue;
        }
        let chain = split_key_into_segments(&key, options)?;
        read = merge(
            read,
            parse_object(&chain, value, options),
            options.array_limit,
        );
    }
    Ok(match read {
        Js::Obj(obj) => into_object(obj),
        // An object that something is merged into stays one.
        _ => JsObject::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::js_json::stringify;

    type Expected = (
        &'static str,
        &'static str,
        Result<&'static str, FormRefusal>,
    );

    /// Each string read as Express reads a query and as body-parser reads a form, against what
    /// qs 6.17 itself made of it, under each parser's options. These were taken from qs, and
    /// this port matched it on 35,000 generated strings of keys, brackets, escapes and limits.
    const READ_AS_QS_READS: &[Expected] = &[
        (
            "grant_type=authorization_code&code=c1",
            r#"{"grant_type":"authorization_code","code":"c1"}"#,
            Ok(r#"{"grant_type":"authorization_code","code":"c1"}"#),
        ),
        (
            "a=x&a=y&a=",
            r#"{"a":["x","y",""]}"#,
            Ok(r#"{"a":["x","y",""]}"#),
        ),
        (
            "a[]=x&a[]=y",
            r#"{"a":["x","y"]}"#,
            Ok(r#"{"a":["x","y"]}"#),
        ),
        (
            "a[b]=x&a[c][d]=y",
            r#"{"a":{"b":"x","c":{"d":"y"}}}"#,
            Ok(r#"{"a":{"b":"x","c":{"d":"y"}}}"#),
        ),
        (
            "[a]=x&[b]x=y&[c][d]=z",
            r#"{"a":"x","b":"y","c":{"d":"z"}}"#,
            Ok(r#"{"a":"x","b":"y","c":{"d":"z"}}"#),
        ),
        (
            "a=x&[a]=",
            r#"{"a":"x"}"#,
            Ok(r#"{"a":"x"}"#),
        ),
        (
            "a=&[a]=x",
            r#"{"a":["","x"]}"#,
            Ok(r#"{"a":["","x"]}"#),
        ),
        (
            "a[&b[c",
            r#"{"a":{"[":""},"b":{"[c":""}}"#,
            Ok(r#"{"a":{"[":""},"b":{"[c":""}}"#),
        ),
        (
            "a%5B%5D=x&b%5bc%5D=y&c=%5B",
            r#"{"a":["x"],"b":{"c":"y"},"c":"["}"#,
            Ok(r#"{"a":["x"],"b":{"c":"y"},"c":"["}"#),
        ),
        (
            "a=%41%2&b=%C3%A9&c=%FF&d=1+2&e%20f=%2B",
            r#"{"a":"%41%2","b":"é","c":"%FF","d":"1 2","e f":"+"}"#,
            Ok(r#"{"a":"%41%2","b":"é","c":"%FF","d":"1 2","e f":"+"}"#),
        ),
        (
            "__proto__=x&a[__proto__]=y&toString=z",
            r#"{"a":{},"toString":"z"}"#,
            Ok(r#"{"a":{},"toString":"z"}"#),
        ),
        (
            "a[99]=x&a=y",
            r#"{"a":["x","y"]}"#,
            Ok(r#"{"a":{"99":"x","100":"y"}}"#),
        ),
        (
            "a[999]=x&a=y",
            r#"{"a":{"999":"x","1000":"y"}}"#,
            Ok(r#"{"a":{"999":"x","1000":"y"}}"#),
        ),
        (
            "a=x&a[99]=y",
            r#"{"a":["x","y"]}"#,
            Ok(r#"{"a":{"0":"x","100":"y"}}"#),
        ),
        (
            "a[150]=x&a=y",
            r#"{"a":["x","y"]}"#,
            Ok(r#"{"a":{"150":"x","151":"y"}}"#),
        ),
        (
            "a=y&a[150]=x&a[151]=z",
            r#"{"a":["y","x","z"]}"#,
            Ok(r#"{"a":{"0":"y","151":["x","z"]}}"#),
        ),
        (
            "a[b]=x&a=y&a=z",
            r#"{"a":{"0":"y","1":"z","b":"x"}}"#,
            Ok(r#"{"a":{"0":"y","1":"z","b":"x"}}"#),
        ),
        (
            "a[]=x&a[b]=y&a=z",
            r#"{"a":[{"0":"x","b":"y"},"z"]}"#,
            Ok(r#"{"a":[{"0":"x","b":"y"},"z"]}"#),
        ),
        (
            "a[0]=p&a[99]=x&a[]=y",
            r#"{"a":["p","x","y"]}"#,
            Ok(r#"{"a":{"0":"p","99":"x","100":"y"}}"#),
        ),
        (
            "a[0][b]=x&a[0][c]=y&a[1]=z",
            r#"{"a":[{"b":"x","c":"y"},"z"]}"#,
            Ok(r#"{"a":[{"b":"x","c":"y"},"z"]}"#),
        ),
        (
            "a[1]=x&a[0]=y&a[3]=w",
            r#"{"a":["y","x","w"]}"#,
            Ok(r#"{"a":["y","x","w"]}"#),
        ),
        (
            "a[b]=x&a[]=y&a[]=z",
            r#"{"a":{"0":"y","1":"z","b":"x"}}"#,
            Ok(r#"{"a":{"0":"y","1":"z","b":"x"}}"#),
        ),
        (
            "a[b]=x&a[150]=y&a[160]=z",
            r#"{"a":{"150":"y","160":"z","b":"x"}}"#,
            Ok(r#"{"a":{"150":"y","160":"z","b":"x"}}"#),
        ),
        (
            "[150]=x&a=y",
            r#"{"150":"x","a":"y"}"#,
            Ok(r#"{"150":"x","a":"y"}"#),
        ),
        (
            "a[][]=x&a[][150]=y&b[][]=",
            r#"{"a":["x","y"],"b":[""]}"#,
            Ok(r#"{"a":{"0":"x","150":"y"},"b":[""]}"#),
        ),
        (
            "a[1e3]=x&a[-1]=y&a[01]=z&a[+1]=w",
            r#"{"a":{"1e3":"x","-1":"y","01":"z"," 1":"w"}}"#,
            Ok(r#"{"a":{"1e3":"x","-1":"y","01":"z"," 1":"w"}}"#),
        ),
        (
            "a[12345678901234567890]=x&b[100000000000000000000]=y&c[9007199254740993]=z",
            r#"{"a":{"12345678901234567890":"x"},"b":{"100000000000000000000":"y"},"c":{"9007199254740993":"z"}}"#,
            Ok(r#"{"a":{"12345678901234567890":"x"},"b":{"100000000000000000000":"y"},"c":{"9007199254740993":"z"}}"#),
        ),
        (
            "a[[b]]=x&a[b]c[d]=y&a]=z",
            r#"{"a":{"[b]":"x","b":{"d":"y"}},"a]":"z"}"#,
            Ok(r#"{"a":{"[b]":"x","b":{"d":"y"}},"a]":"z"}"#),
        ),
        (
            "a[b][c][d][e][f][g]=x",
            r#"{"a":{"b":{"c":{"d":{"e":{"f":{"[g]":"x"}}}}}}}"#,
            Ok(r#"{"a":{"b":{"c":{"d":{"e":{"f":{"g":"x"}}}}}}}"#),
        ),
        (
            "a[b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b]=x",
            r#"{"a":{"b":{"b":{"b":{"b":{"b":{"[b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b][b]":"x"}}}}}}}"#,
            Err(FormRefusal::TooDeep),
        ),
        (
            "=x&&b",
            r#"{"b":""}"#,
            Ok(r#"{"b":""}"#),
        ),
        (
            "",
            r#"{}"#,
            Ok(r#"{}"#),
        ),
        (
            "a=x&a[b]=y",
            r#"{"a":["x",{"b":"y"}]}"#,
            Ok(r#"{"a":["x",{"b":"y"}]}"#),
        ),
        (
            "a=%c3%a9&b=%e9",
            r#"{"a":"é","b":"%e9"}"#,
            Ok(r#"{"a":"é","b":"%e9"}"#),
        ),
        (
            "a[b]=x&a=y&a[c]=w&[a]=z",
            r#"{"a":{"0":{"b":"x"},"1":"y","2":"z","c":"w"}}"#,
            Ok(r#"{"a":{"0":{"b":"x"},"1":"y","2":"z","c":"w"}}"#),
        ),
        (
            "a[b]=x&a=y&a[150]=w",
            r#"{"a":[{"b":"x"},"y","w"]}"#,
            Ok(r#"{"a":{"0":{"b":"x"},"1":"y","150":"w"}}"#),
        ),
        (
            "a[b]=x&a=y&a[c]=w&a[]=z",
            r#"{"a":{"0":[{"b":"x"},"z"],"1":"y","c":"w"}}"#,
            Ok(r#"{"a":{"0":[{"b":"x"},"z"],"1":"y","c":"w"}}"#),
        ),
    ];

    fn written(object: JsObject) -> String {
        stringify(&JsValue::Object(object))
    }

    #[test]
    fn strings_are_read_as_qs_reads_them() {
        for (input, query, form) in READ_AS_QS_READS {
            assert_eq!(written(parse_query(input)), *query, "{input}");
            let form = form.map(str::to_owned);
            assert_eq!(parse_form(input).map(written), form, "{input}");
        }
    }

    /// A query reads its first 1,000 parameters; a form of more is refused.
    #[test]
    fn a_thousand_parameters_are_read_and_no_more() {
        let fields = |n: usize| vec!["a=x"; n].join("&");
        let thousand = JsValue::Array(vec![JsValue::String("x".to_string()); 1000]);
        let query = parse_query(&fields(1001));
        assert_eq!(query.get("a"), Some(&thousand));
        let form = parse_form(&fields(1000));
        assert_eq!(
            form.as_ref().ok().and_then(|form| form.get("a")),
            Some(&thousand)
        );
        assert_eq!(parse_form(&fields(1001)), Err(FormRefusal::TooManyFields));
    }

    /// A few kilobytes that name the last place of 32,000 arrays hold a value each, not the
    /// thousand places before it.
    #[test]
    fn a_name_far_into_many_arrays_makes_only_its_value() {
        let field = |n: usize| format!("a{n}{}=x", "[999]".repeat(32));
        let form = parse_form(&(0..1000).map(field).collect::<Vec<_>>().join("&"));
        assert_eq!(form.map(|form| form.len()), Ok(1000));
        let nested = format!("a{}=x", "[99]".repeat(3));
        assert_eq!(
            parse_form(&nested).map(written),
            Ok(r#"{"a":[[["x"]]]}"#.to_string())
        );
    }
}

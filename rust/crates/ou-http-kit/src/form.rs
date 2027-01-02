//! JSON as a form: `application/x-www-form-urlencoded`, or `multipart/form-data` (RFC 7578) as
//! browsers and Node's `form-data` send one. The fields have the names that axios gives them
//! (`toFormData`).
//!
//! A field has the names of all that it is in, so a form can be far larger than its body. It is
//! counted as it is written, and one of more than [`MAX_FORM_MB`] is not made.

use std::collections::HashMap;

use ou_config::js::is_whitespace;
use ou_config::js_json::{
    compact, js_to_string, parse_with_numbers_as_texts, stringify, JsObject, JsValue,
};
use ou_config::TextRoom;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use url::form_urlencoded;

/// What a form may take, as it is sent.
pub const MAX_FORM_MB: usize = 10;

/// A form would take more than [`MAX_FORM_MB`], so it was not made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the form takes more than {} MB", MAX_FORM_MB)]
pub struct FormTooLarge;

/// A form to send. Its receiver tells the parts apart by the boundary that `content_type` names,
/// so that is the request's `Content-Type`, in place of one that a person wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultipartForm<Body = String> {
    pub content_type: String,
    pub body: Body,
}

/// Options controlling how nested keys and array indices are formatted, matching axios's
/// `toFormData` / `paramsSerializer` (`dots` and `indexes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormOptions {
    /// When `true`, nested keys are joined with `.` (`a.b`) instead of brackets (`a[b]`).
    pub dots: bool,
    /// Controls flat top-level array formatting:
    /// - `Some(false)` (axios default): empty brackets (`a[]`).
    /// - `Some(true)`: explicit indices (`a[0]` or `a.0` when `dots` is true).
    /// - `None` (`indexes: null`): repeated bare key (`a=1&a=2`).
    pub indexes: Option<bool>,
}

impl Default for FormOptions {
    fn default() -> Self {
        Self {
            dots: false,
            indexes: Some(false),
        }
    }
}

/// What a field holds.
#[derive(Debug)]
enum Held<'a> {
    Text(&'a str),
    Bytes(Vec<u8>),
}

/// `body` as `multipart/form-data`, with a part for each field.
///
/// # Errors
/// When the form takes more than [`MAX_FORM_MB`].
pub fn multipart_form(body: &JsValue) -> Result<MultipartForm, FormTooLarge> {
    let (content_type, form) = parts_of(body, |_| None)?;
    Ok(MultipartForm {
        content_type,
        body: form.text,
    })
}

/// [`multipart_form`] of the object that a JSON text writes, each number in it as it is written
/// there. `None` when it writes none, and when the form takes more than [`MAX_FORM_MB`].
pub fn multipart_form_of_text(json: &str) -> Option<MultipartForm> {
    let written: HashMap<String, &RawValue> = serde_json::borrowed_from_str(json).ok()?;
    let JsValue::Object(mut body) = parse_with_numbers_as_texts(json)? else {
        return None;
    };
    for (name, value) in written {
        // In the JSON that such a field holds, a number is no text.
        if body.get(&name).is_some_and(|read| holds_json(&name, read)) {
            body.insert(name, compact(value.get())?.into());
        }
    }
    multipart_form(&body.into()).ok()
}

/// [`multipart_form`] of an object of a script. What is bytes in it is
/// `{"type":"Buffer","data":[104,105]}` in its JSON, and is sent as they are, like a file.
///
/// # Errors
/// When the form takes more than [`MAX_FORM_MB`].
pub fn multipart_form_of_script(body: &JsValue) -> Result<MultipartForm<Vec<u8>>, FormTooLarge> {
    let (content_type, form) = parts_of(body, bytes_in)?;
    let text = form.text.as_bytes();
    let mut body = Vec::with_capacity(text.len());
    let mut written = 0;
    for (place, bytes) in form.files {
        body.extend_from_slice(&text[written..place]);
        body.extend_from_slice(&bytes);
        written = place;
    }
    body.extend_from_slice(&text[written..]);
    Ok(MultipartForm { content_type, body })
}

/// The parts of a form, and their `Content-Type`.
fn parts_of(body: &JsValue, bytes_of: BytesOf) -> Result<(String, FormText), FormTooLarge> {
    // Made of the body itself, so nothing in it can hold it.
    let digest = Sha256::digest(stringify(body));
    let boundary = format!("{:->26}{}", "", hex::encode(&digest[..12]));
    let mut form = FormText::default();
    add_fields(body, bytes_of, FormOptions::default(), &mut |name, held| {
        form.push(&["--", &boundary])?;
        form.push(&["\r\nContent-Disposition: form-data; name=\""])?;
        for piece in name.split_inclusive(['\r', '\n', '"']) {
            let plain = piece.trim_end_matches(['\r', '\n', '"']);
            let escaped = match &piece[plain.len()..] {
                "\r" => "%0D",
                "\n" => "%0A",
                "\"" => "%22",
                _ => "",
            };
            form.push(&[plain, escaped])?;
        }
        match held {
            Held::Text(value) => form.push(&["\"\r\n\r\n", value, "\r\n"]),
            Held::Bytes(bytes) => {
                form.push(&["\"\r\nContent-Type: application/octet-stream\r\n\r\n"])?;
                form.push_file(bytes)?;
                form.push(&["\r\n"])
            }
        }
    })?;
    form.push(&["--", &boundary, "--\r\n"])?;
    let content_type = format!("multipart/form-data; boundary={boundary}");
    Ok((content_type, form))
}

/// `body` as `application/x-www-form-urlencoded`.
///
/// # Errors
/// When the form takes more than [`MAX_FORM_MB`].
pub fn url_encoded_form(body: &JsValue) -> Result<String, FormTooLarge> {
    let mut form = UrlEncodedForm::default();
    add_texts(
        body,
        |_| None,
        FormOptions::default(),
        |name, value| form.add(name, value),
    )?;
    Ok(form.into_text())
}

/// Gives `add` the name and the value of each field that a form of a script's object has. What is
/// bytes in the object is given as the text that they are.
///
/// # Errors
/// The one of `add`, which gets no more fields after it.
pub fn script_fields<E>(
    body: &JsValue,
    add: impl FnMut(&str, &str) -> Result<(), E>,
) -> Result<(), E> {
    add_texts(body, bytes_in, FormOptions::default(), add)
}

/// Like [`script_fields`], applying axios's `paramsSerializer` options (`dots` and `indexes`).
///
/// # Errors
/// The one of `add`, which gets no more fields after it.
pub fn script_fields_with_options<E>(
    body: &JsValue,
    options: FormOptions,
    add: impl FnMut(&str, &str) -> Result<(), E>,
) -> Result<(), E> {
    add_texts(body, bytes_in, options, add)
}

fn add_texts<E>(
    body: &JsValue,
    bytes_of: BytesOf,
    options: FormOptions,
    mut add: impl FnMut(&str, &str) -> Result<(), E>,
) -> Result<(), E> {
    add_fields(body, bytes_of, options, &mut |name, held| match held {
        Held::Text(value) => add(name, value),
        Held::Bytes(bytes) => add(name, &String::from_utf8_lossy(&bytes)),
    })
}

/// A URL-encoded form that is written field by field.
#[derive(Debug, Default)]
pub struct UrlEncodedForm(FormText);

impl UrlEncodedForm {
    /// Adds a field.
    ///
    /// # Errors
    /// When the form takes more than [`MAX_FORM_MB`] with it.
    pub fn add(&mut self, name: &str, value: &str) -> Result<(), FormTooLarge> {
        if !self.0.text.is_empty() {
            self.0.push(&["&"])?;
        }
        for piece in form_urlencoded::byte_serialize(name.as_bytes()) {
            self.0.push(&[piece])?;
        }
        self.0.push(&["="])?;
        for piece in form_urlencoded::byte_serialize(value.as_bytes()) {
            self.0.push(&[piece])?;
        }
        Ok(())
    }

    /// The form as it is sent.
    pub fn into_text(self) -> String {
        self.0.text
    }
}

/// The text of a form, the files in it, each with its place in the text, and the room there is left.
#[derive(Debug)]
struct FormText {
    text: String,
    files: Vec<(usize, Vec<u8>)>,
    room: TextRoom,
}

impl Default for FormText {
    fn default() -> Self {
        Self {
            text: String::new(),
            files: Vec::new(),
            room: TextRoom::of_megabytes(MAX_FORM_MB),
        }
    }
}

impl FormText {
    fn push(&mut self, pieces: &[&str]) -> Result<(), FormTooLarge> {
        let length = pieces.iter().map(|piece| piece.len()).sum();
        self.room.take(length).map_err(|_| FormTooLarge)?;
        self.text.extend(pieces.iter().copied());
        Ok(())
    }

    fn push_file(&mut self, bytes: Vec<u8>) -> Result<(), FormTooLarge> {
        self.room.take(bytes.len()).map_err(|_| FormTooLarge)?;
        self.files.push((self.text.len(), bytes));
        Ok(())
    }
}

/// The bytes that a value stands for, if it stands for bytes.
type BytesOf = fn(&JsValue) -> Option<Vec<u8>>;

/// The bytes of a value that was bytes in a script: `{"type":"Buffer","data":[104,105]}`.
fn bytes_in(value: &JsValue) -> Option<Vec<u8>> {
    let object = value.as_object()?;
    if object.len() != 2 || object.get("type")?.as_str() != Some("Buffer") {
        return None;
    }
    let byte = |item: &JsValue| match item {
        JsValue::Number(byte) => Some(*byte as u8),
        _ => None,
    };
    object.get("data")?.as_array()?.iter().map(byte).collect()
}

/// Whether a field holds its value, a list or an object, as JSON: a name that ends in `{}` asks
/// for that.
fn holds_json(name: &str, value: &JsValue) -> bool {
    value.is_object_like() && name.trim_matches(is_whitespace).ends_with("{}")
}

/// Gives `add` the name of each field and what it holds. One within another has the names of both,
/// `a[b]` (or `a.b` when `options.dots` is `true`), and the items of a list of single values
/// follow `options.indexes`. What is null is left out.
fn add_fields<E>(
    body: &JsValue,
    bytes_of: BytesOf,
    options: FormOptions,
    add: &mut impl FnMut(&str, Held<'_>) -> Result<(), E>,
) -> Result<(), E> {
    let is_nested = |item: &JsValue| item.is_object_like() && bytes_of(item).is_none();
    for (key, value) in entries(body) {
        let name = key.trim_matches(is_whitespace);
        let single_items = value
            .as_array()
            .filter(|items| name.ends_with("[]") || !items.iter().any(is_nested));
        if let Some(bytes) = bytes_of(value) {
            add(name, Held::Bytes(bytes))?;
        } else if holds_json(name, value) {
            add(name, Held::Text(&stringify(value)))?;
        } else if let Some(items) = single_items {
            let base = without_brackets(name);
            for (index, item) in items.iter().enumerate() {
                if item.is_null() {
                    continue;
                }
                let field_name = match options.indexes {
                    Some(true) if options.dots => format!("{base}.{index}"),
                    Some(true) => format!("{base}[{index}]"),
                    None => base.to_string(),
                    Some(false) => format!("{base}[]"),
                };
                match bytes_of(item) {
                    Some(bytes) => add(&field_name, Held::Bytes(bytes))?,
                    None => add(&field_name, Held::Text(&js_to_string(item)))?,
                }
            }
        } else if value.is_object_like() {
            let mut name = without_brackets(&key).to_string();
            add_fields_in(&mut name, value, bytes_of, options, add)?;
        } else if !value.is_null() {
            add(name, Held::Text(&js_to_string(value)))?;
        }
    }
    Ok(())
}

/// [`add_fields`] of `value`, an object or a list that is in the field `name`.
fn add_fields_in<E>(
    name: &mut String,
    value: &JsValue,
    bytes_of: BytesOf,
    options: FormOptions,
    add: &mut impl FnMut(&str, Held<'_>) -> Result<(), E>,
) -> Result<(), E> {
    let outer = name.len();
    for (key, value) in entries(value) {
        let bytes = bytes_of(value);
        if value.is_object_like() && bytes.is_none() {
            append_segment(name, without_brackets(&key), options.dots);
            add_fields_in(name, value, bytes_of, options, add)?;
        } else if !value.is_null() {
            let key = key.trim_matches(is_whitespace);
            append_segment(name, without_brackets(key), options.dots);
            match bytes {
                Some(bytes) => add(name, Held::Bytes(bytes))?,
                None => add(name, Held::Text(&js_to_string(value)))?,
            }
        }
        name.truncate(outer);
    }
    Ok(())
}

fn append_segment(name: &mut String, segment: &str, dots: bool) {
    if dots {
        name.push('.');
        name.push_str(segment);
    } else {
        name.extend(["[", segment, "]"]);
    }
}

/// An object's fields, or a list's items by their index.
fn entries(value: &JsValue) -> impl Iterator<Item = (String, &JsValue)> {
    let items = value.as_array().unwrap_or_default().iter().enumerate();
    let fields = value.as_object().into_iter().flat_map(JsObject::iter);
    items
        .map(|(index, item)| (index.to_string(), item))
        .chain(fields)
}

fn without_brackets(name: &str) -> &str {
    name.strip_suffix("[]").unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::js_json::parse;

    fn boundary_of(form: &MultipartForm) -> &str {
        let boundary = form
            .content_type
            .strip_prefix("multipart/form-data; boundary=");
        boundary.unwrap_or_default()
    }

    /// The form of a JSON text, URL-encoded and then decoded.
    fn fields_of(json: &str) -> Result<Vec<(String, String)>, FormTooLarge> {
        let form = url_encoded_form(&parse(json).unwrap_or_default())?;
        Ok(form_urlencoded::parse(form.as_bytes())
            .into_owned()
            .collect())
    }

    #[test]
    fn fields_have_the_names_that_axios_gives_them() {
        let fields = fields_of(
            r#"{
                " user ": "zoë & bob",
                "age": 41.0,
                "is_active": true,
                "nothing": null,
                "tags": ["a", null, 2],
                "marks[]": [1],
                "empty": [],
                "meta{}": {"a": [1]},
                "address": {"city": "Oslo", " lines ": ["x", {"no[]": 7}], "nothing": null},
                "items[]": {"b[]": [1], " c ": 2},
                "rows": [{"id": 1}, [2]]
            }"#,
        );
        let expected = [
            ("user", "zoë & bob"),
            ("age", "41"),
            ("is_active", "true"),
            ("tags[]", "a"),
            ("tags[]", "2"),
            ("marks[]", "1"),
            ("meta{}", r#"{"a":[1]}"#),
            ("address[city]", "Oslo"),
            ("address[ lines ][0]", "x"),
            ("address[ lines ][1][no]", "7"),
            ("items[b][0]", "1"),
            ("items[c]", "2"),
            ("rows[0][id]", "1"),
            ("rows[1][0]", "2"),
        ];
        let expected = expected.map(|(name, value)| (name.to_string(), value.to_string()));
        assert_eq!(fields, Ok(expected.to_vec()));
    }

    #[test]
    fn a_multipart_form_has_a_part_for_each_field() -> Result<(), FormTooLarge> {
        let body = r#"{"name":"Zoë\r\nand Bob","tags":["a",""],"say \"hi\"\r\n":{"x":"\"hi\""}}"#;
        let form = multipart_form(&parse(body).unwrap_or_default())?;
        let expected = [
            "--LINE",
            "Content-Disposition: form-data; name=\"name\"",
            "",
            "Zoë",
            "and Bob",
            "--LINE",
            "Content-Disposition: form-data; name=\"tags[]\"",
            "",
            "a",
            "--LINE",
            "Content-Disposition: form-data; name=\"tags[]\"",
            "",
            "",
            "--LINE",
            "Content-Disposition: form-data; name=\"say %22hi%22%0D%0A[x]\"",
            "",
            "\"hi\"",
            "--LINE--",
            "",
        ]
        .join("\r\n");
        assert_eq!(form.body, expected.replace("LINE", boundary_of(&form)));
        // RFC 2046: at most 70 characters.
        assert_eq!(boundary_of(&form).len(), 50);

        let empty = multipart_form(&JsValue::Array(Vec::new()))?;
        assert_eq!(empty.body, format!("--{}--\r\n", boundary_of(&empty)));
        Ok(())
    }

    /// #20705.
    #[test]
    fn the_form_of_a_text_has_its_numbers_as_they_are_written() {
        let text = r#"{"id": 12345678901234567890, "rate": 1.50, "of": [2.0, {"n": 1e3}],
            "raw{}": {"id": [12345678901234567890]}, "as{}": "a text", "10": 7}"#;
        let form = multipart_form_of_text(text);
        // The same form of texts.
        let texts = r#"{"id": "12345678901234567890", "rate": "1.50", "of": ["2.0", {"n": "1e3"}],
            "raw{}": "{\"id\":[12345678901234567890]}", "as{}": "a text", "10": "7"}"#;
        let of_texts = multipart_form(&parse(texts).unwrap_or_default()).ok();
        assert!(form.is_some());
        assert_eq!(form, of_texts);

        for no_form in ["[1]", "7", "{"] {
            assert_eq!(multipart_form_of_text(no_form), None);
        }
        let too_large = format!(r#"{{"a":"{}"}}"#, "x".repeat(MAX_FORM_MB * 1024 * 1024));
        assert_eq!(multipart_form_of_text(&too_large), None);
    }

    #[test]
    fn what_was_bytes_in_a_script_is_sent_as_a_file_is() -> Result<(), FormTooLarge> {
        let body = r#"{
            "file": {"type":"Buffer","data":[80,75,3,255]},
            "both": [{"type":"Buffer","data":[104]}, "x"],
            "in": {"it": {"type":"Buffer","data":[]}},
            "not": {"type":"Buffer","data":["a"]}
        }"#;
        let body = parse(body).unwrap_or_default();
        let form = multipart_form_of_script(&body)?;
        let boundary = form
            .content_type
            .trim_start_matches("multipart/form-data; boundary=");
        let file = "\r\nContent-Type: application/octet-stream";
        let mut expected = Vec::new();
        for (name, kind, held) in [
            ("file", file, &b"PK\x03\xff"[..]),
            ("both[]", file, b"h"),
            ("both[]", "", b"x"),
            ("in[it]", file, b""),
            ("not[type]", "", b"Buffer"),
            ("not[data][0]", "", b"a"),
        ] {
            let head = format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"{kind}\r\n\r\n"
            );
            expected.extend([head.as_bytes(), held, b"\r\n"].concat());
        }
        expected.extend(format!("--{boundary}--\r\n").as_bytes());
        assert_eq!(form.body, expected);

        // As text, where a form holds texts only.
        let mut fields = Vec::new();
        script_fields(&body, |name, value| {
            fields.push((name.to_string(), value.to_string()));
            (fields.len() < 3).then_some(()).ok_or(())
        })
        .unwrap_or_default();
        let expected = [
            ("file", "PK\u{3}\u{fffd}"),
            ("both[]", "h"),
            ("both[]", "x"),
        ];
        assert_eq!(
            fields,
            expected.map(|(name, held)| (name.to_string(), held.to_string()))
        );
        Ok(())
    }

    #[test]
    fn a_field_that_holds_a_form_does_not_end_its_part() -> Result<(), FormTooLarge> {
        let form = |text: String| multipart_form(&JsValue::Array(vec![text.into(), "2".into()]));
        let inner = form("1".to_string())?;
        let outer = form(inner.body.clone())?;
        let line = format!("--{}", boundary_of(&outer));
        assert_eq!(outer.body.matches(&line).count(), 3);
        assert!(outer.body.contains(&inner.body));
        Ok(())
    }

    #[test]
    fn a_form_has_a_limit_of_size() {
        let named = |name: &str, item: &str, count: usize| {
            let items = vec![item; count].join(",");
            parse(&format!(r#"{{"{name}":[{items}]}}"#)).unwrap_or_default()
        };
        // Each field has the name of the list, so nine take 9 MB and a little.
        let megabyte = "k".repeat(1024 * 1024);
        for (item, count, is_made) in [
            ("1", 9, true),
            ("1", 10, false),
            (r#"{"a":[{"b":1}]}"#, 1000, false),
            // What is in no field takes nothing.
            ("null", 1000, true),
            ("[]", 1000, true),
        ] {
            let form = url_encoded_form(&named(&megabyte, item, count));
            assert_eq!(form.is_ok(), is_made, "{count} times {item}");
        }
        // Counted as it is sent: the lines of a part, and a letter as six.
        assert!(multipart_form(&named("a", "1", 90_000)).is_ok());
        assert_eq!(multipart_form(&named("a", "1", 110_000)), Err(FormTooLarge));
        let letters = JsValue::Array(vec!["é".repeat(1_800_000).into()]);
        assert!(multipart_form(&letters).is_ok());
        assert_eq!(url_encoded_form(&letters), Err(FormTooLarge));
    }

    /// Issue #21676: `FormOptions` matches axios's `paramsSerializer` (`indexes` and `dots`).
    #[test]
    fn script_fields_with_options_honors_indexes_and_dots() -> Result<(), ()> {
        let collect = |json: &str, options: FormOptions| -> Result<Vec<(String, String)>, ()> {
            let mut out = Vec::new();
            script_fields_with_options(&parse(json).unwrap_or_default(), options, |k, v| {
                out.push((k.to_string(), v.to_string()));
                Ok::<(), ()>(())
            })?;
            Ok(out)
        };
        let input = r#"{"status":["open",null,"new"],"filter":{"env":"prod","tags":["a","b"]}}"#;

        // Default (`indexes: false, dots: false`): empty brackets for flat arrays, brackets for nested.
        assert_eq!(
            collect(input, FormOptions::default())?,
            vec![
                ("status[]".to_string(), "open".to_string()),
                ("status[]".to_string(), "new".to_string()),
                ("filter[env]".to_string(), "prod".to_string()),
                ("filter[tags][0]".to_string(), "a".to_string()),
                ("filter[tags][1]".to_string(), "b".to_string()),
            ]
        );

        // `indexes: null`: bare repeated keys for flat arrays.
        assert_eq!(
            collect(
                input,
                FormOptions {
                    dots: false,
                    indexes: None,
                }
            )?,
            vec![
                ("status".to_string(), "open".to_string()),
                ("status".to_string(), "new".to_string()),
                ("filter[env]".to_string(), "prod".to_string()),
                ("filter[tags][0]".to_string(), "a".to_string()),
                ("filter[tags][1]".to_string(), "b".to_string()),
            ]
        );

        // `indexes: true`: explicit numeric indices preserving original index across nulls.
        assert_eq!(
            collect(
                input,
                FormOptions {
                    dots: false,
                    indexes: Some(true),
                }
            )?,
            vec![
                ("status[0]".to_string(), "open".to_string()),
                ("status[2]".to_string(), "new".to_string()),
                ("filter[env]".to_string(), "prod".to_string()),
                ("filter[tags][0]".to_string(), "a".to_string()),
                ("filter[tags][1]".to_string(), "b".to_string()),
            ]
        );

        // `dots: true` + `indexes: true`: dot-separated nested paths and indices.
        assert_eq!(
            collect(
                input,
                FormOptions {
                    dots: true,
                    indexes: Some(true),
                }
            )?,
            vec![
                ("status.0".to_string(), "open".to_string()),
                ("status.2".to_string(), "new".to_string()),
                ("filter.env".to_string(), "prod".to_string()),
                ("filter.tags.0".to_string(), "a".to_string()),
                ("filter.tags.1".to_string(), "b".to_string()),
            ]
        );

        // `dots: true` + `indexes: null`.
        assert_eq!(
            collect(
                input,
                FormOptions {
                    dots: true,
                    indexes: None,
                }
            )?,
            vec![
                ("status".to_string(), "open".to_string()),
                ("status".to_string(), "new".to_string()),
                ("filter.env".to_string(), "prod".to_string()),
                ("filter.tags.0".to_string(), "a".to_string()),
                ("filter.tags.1".to_string(), "b".to_string()),
            ]
        );
        Ok(())
    }
}

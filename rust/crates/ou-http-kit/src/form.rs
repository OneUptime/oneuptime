//! JSON as a form: `application/x-www-form-urlencoded`, or `multipart/form-data` (RFC 7578) as
//! browsers and Node's `form-data` send one. The fields have the names that axios gives them
//! (`toFormData`).
//!
//! A field has the names of all that it is in, so a form can be far larger than its body. It is
//! counted as it is written, and one of more than [`MAX_FORM_MB`] is not made.

use ou_config::js::is_whitespace;
use ou_config::js_json::{js_to_string, stringify, JsObject, JsValue};
use ou_config::TextRoom;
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
pub struct MultipartForm {
    pub content_type: String,
    pub body: String,
}

/// `body` as `multipart/form-data`, with a part for each field.
///
/// # Errors
/// When the form takes more than [`MAX_FORM_MB`].
pub fn multipart_form(body: &JsValue) -> Result<MultipartForm, FormTooLarge> {
    // Made of the body itself, so nothing in it can hold it.
    let digest = Sha256::digest(stringify(body));
    let boundary = format!("{:->26}{}", "", hex::encode(&digest[..12]));
    let mut form = FormText::default();
    add_fields(body, &mut |name, value| {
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
        form.push(&["\"\r\n\r\n", value, "\r\n"])
    })?;
    form.push(&["--", &boundary, "--\r\n"])?;
    Ok(MultipartForm {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        body: form.text,
    })
}

/// `body` as `application/x-www-form-urlencoded`.
///
/// # Errors
/// When the form takes more than [`MAX_FORM_MB`].
pub fn url_encoded_form(body: &JsValue) -> Result<String, FormTooLarge> {
    let mut form = UrlEncodedForm::default();
    add_fields(body, &mut |name, value| form.add(name, value))?;
    Ok(form.into_text())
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

/// The text of a form, and the room there is left for it.
#[derive(Debug)]
struct FormText {
    text: String,
    room: TextRoom,
}

impl Default for FormText {
    fn default() -> Self {
        Self {
            text: String::new(),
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
}

/// Gives `add` the name of each field and its value as text. One within another has the names of
/// both, `a[b]`, and the items of a list of single values are `a[]` each. A name that ends in `{}`
/// asks for its value as JSON. What is null is left out.
fn add_fields(
    body: &JsValue,
    add: &mut impl FnMut(&str, &str) -> Result<(), FormTooLarge>,
) -> Result<(), FormTooLarge> {
    for (key, value) in entries(body) {
        let name = key.trim_matches(is_whitespace);
        let single_items = value
            .as_array()
            .filter(|items| name.ends_with("[]") || !items.iter().any(JsValue::is_object_like));
        if value.is_object_like() && name.ends_with("{}") {
            add(name, &stringify(value))?;
        } else if let Some(items) = single_items {
            let name = format!("{}[]", without_brackets(name));
            for item in items.iter().filter(|item| !item.is_null()) {
                add(&name, &js_to_string(item))?;
            }
        } else if value.is_object_like() {
            let mut name = without_brackets(&key).to_string();
            add_fields_in(&mut name, value, add)?;
        } else if !value.is_null() {
            add(name, &js_to_string(value))?;
        }
    }
    Ok(())
}

/// [`add_fields`] of `value`, an object or a list that is in the field `name`.
fn add_fields_in(
    name: &mut String,
    value: &JsValue,
    add: &mut impl FnMut(&str, &str) -> Result<(), FormTooLarge>,
) -> Result<(), FormTooLarge> {
    let outer = name.len();
    for (key, value) in entries(value) {
        if value.is_object_like() {
            name.extend(["[", without_brackets(&key), "]"]);
            add_fields_in(name, value, add)?;
        } else if !value.is_null() {
            let key = key.trim_matches(is_whitespace);
            name.extend(["[", without_brackets(key), "]"]);
            add(name, &js_to_string(value))?;
        }
        name.truncate(outer);
    }
    Ok(())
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
}

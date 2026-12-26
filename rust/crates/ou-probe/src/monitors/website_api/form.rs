//! A JSON object that an API monitor sends as `multipart/form-data`: a part for each field, under
//! the names that axios gives them (`toFormData`).

use ou_config::js_json::{js_to_string, parse, stringify, JsValue};
use ou_http_kit::{multipart_form, MultipartForm};

/// What the names and values of a form may take together.
const MAX_FORM_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct FormTooLarge;

/// The object `json` as a form.
///
/// # Errors
/// When its names and values take more than [`MAX_FORM_BYTES`].
pub(super) fn form_of(json: &str) -> Result<MultipartForm, FormTooLarge> {
    let fields = fields_in(json, MAX_FORM_BYTES)?;
    let fields = fields
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()));
    Ok(multipart_form(fields))
}

/// The name of each field, and its value as text. One within another has the names of both,
/// `a[b]`, and the items of a list of single values are `a[]` each. What is null is left out.
/// Names and values take at most `max_bytes`.
fn fields_in(json: &str, max_bytes: usize) -> Result<Vec<(String, String)>, FormTooLarge> {
    let object = parse(json).ok_or(FormTooLarge)?;
    let mut form = Fields {
        list: Vec::new(),
        bytes_left: max_bytes,
    };
    for (key, value) in entries(&object) {
        let key = key.trim();
        let is_nested = value.is_object_like();
        let single_items = value
            .as_array()
            .filter(|items| key.ends_with("[]") || !items.iter().any(JsValue::is_object_like));
        if is_nested && key.ends_with("{}") {
            // Such a name asks for the value as JSON.
            form.add(key.to_string(), stringify(value))?;
        } else if let Some(items) = single_items {
            let name = format!("{}[]", without_brackets(key));
            for item in items.iter().filter(|item| !item.is_null()) {
                form.add(name.clone(), js_to_string(item))?;
            }
        } else if is_nested {
            form.add_those_in(without_brackets(key), value)?;
        } else if !value.is_null() {
            form.add(key.to_string(), js_to_string(value))?;
        }
    }
    Ok(form.list)
}

struct Fields {
    list: Vec<(String, String)>,
    bytes_left: usize,
}

impl Fields {
    fn add(&mut self, name: String, value: String) -> Result<(), FormTooLarge> {
        self.take(name.len().saturating_add(value.len()))?;
        self.list.push((name, value));
        Ok(())
    }

    /// Adds the fields of `value`, a list or an object that is the field `name`.
    fn add_those_in(&mut self, name: &str, value: &JsValue) -> Result<(), FormTooLarge> {
        for (key, value) in entries(value) {
            if value.is_null() {
                continue;
            }
            let name = format!("{name}[{}]", without_brackets(key.trim()));
            if value.is_object_like() {
                self.take(name.len())?;
                self.add_those_in(&name, value)?;
            } else {
                self.add(name, js_to_string(value))?;
            }
        }
        Ok(())
    }

    fn take(&mut self, bytes: usize) -> Result<(), FormTooLarge> {
        self.bytes_left = self.bytes_left.checked_sub(bytes).ok_or(FormTooLarge)?;
        Ok(())
    }
}

/// An object's fields, or a list's items by their index.
fn entries(value: &JsValue) -> Vec<(String, &JsValue)> {
    match value {
        JsValue::Array(items) => {
            let items = items.iter().enumerate();
            items
                .map(|(index, item)| (index.to_string(), item))
                .collect()
        }
        JsValue::Object(object) => object.iter().collect(),
        _ => Vec::new(),
    }
}

fn without_brackets(name: &str) -> &str {
    name.strip_suffix("[]").unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_have_the_names_that_axios_gives_them() {
        let fields = fields_in(
            r#"{
                " user ": "zoë",
                "age": 41.0,
                "is_active": true,
                "nothing": null,
                "tags": ["a", null, 2],
                "marks[]": [1],
                "empty": [],
                "meta{}": {"a": [1]},
                "address": {"city": "Oslo", "lines": ["x", {"no": 7}], "nothing": null},
                "items": [{"id": 1}, [2]]
            }"#,
            MAX_FORM_BYTES,
        );
        let expected = [
            ("user", "zoë"),
            ("age", "41"),
            ("is_active", "true"),
            ("tags[]", "a"),
            ("tags[]", "2"),
            ("marks[]", "1"),
            ("meta{}", r#"{"a":[1]}"#),
            ("address[city]", "Oslo"),
            ("address[lines][0]", "x"),
            ("address[lines][1][no]", "7"),
            ("items[0][id]", "1"),
            ("items[1][0]", "2"),
        ];
        let expected = expected.map(|(name, value)| (name.to_string(), value.to_string()));
        assert_eq!(fields, Ok(expected.to_vec()));
    }

    #[test]
    fn a_form_has_a_limit_of_size() {
        for (json, bytes) in [
            (r#"{"user":"zoe"}"#, "user".len() + "zoe".len()),
            (
                r#"{"user":{"name":"zoe"}}"#,
                "user[name]".len() + "zoe".len(),
            ),
            (r#"{"tags":[1,2]}"#, 2 * "tags[]1".len()),
        ] {
            assert!(fields_in(json, bytes).is_ok(), "{json}");
            assert_eq!(fields_in(json, bytes - 1), Err(FormTooLarge), "{json}");
        }
    }
}

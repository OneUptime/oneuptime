//! Reads a JSON text from its start to its end without building it: where a value ends, and which
//! field a place in it belongs to.

/// The path of the field or the item whose name or value holds the byte `at` of a valid JSON text,
/// as a monitor's JavaScript expression reads it: `data.items[0].status`. None for a place between
/// two of them (`JsonTextScanner.pathAtIndex`).
pub fn json_path_at(text: &str, at: usize) -> Option<String> {
    enum Place<'a> {
        Field(&'a str),
        Item(usize),
    }
    let bytes = text.as_bytes();
    // What the reading is at in each object and list around it.
    let mut around: Vec<Place<'_>> = Vec::new();
    let mut read = 0;
    while read <= at && read < bytes.len() {
        let end = match bytes[read] {
            b'{' => {
                around.push(Place::Field(""));
                read + 1
            }
            b'[' => {
                around.push(Place::Item(0));
                read + 1
            }
            b'}' | b']' => {
                around.pop();
                read + 1
            }
            b',' => {
                if let Some(Place::Item(number)) = around.last_mut() {
                    *number += 1;
                }
                read + 1
            }
            b':' => read + 1,
            byte if is_json_space(byte) => read + 1,
            _ => {
                let end = json_value_end(bytes, read);
                let is_name = bytes.get(skip_json_whitespace(bytes, end)) == Some(&b':');
                if let Some(Place::Field(name)) = around.last_mut().filter(|_| is_name) {
                    *name = &text[read..end];
                }
                if at < end {
                    let mut path = String::new();
                    for place in &around {
                        match place {
                            Place::Item(number) => path.push_str(&format!("[{number}]")),
                            Place::Field(name) => push_field(&mut path, name),
                        }
                    }
                    return Some(path);
                }
                end
            }
        };
        read = end;
    }
    None
}

/// Adds a field to a path, by its name as the JSON text has it.
fn push_field(path: &mut String, written: &str) {
    let name: String = serde_json::from_str(written).unwrap_or_else(|_| written.to_string());
    let is_letter = |letter: char| letter.is_ascii_alphabetic() || matches!(letter, '_' | '$');
    let is_identifier = name.starts_with(is_letter)
        && name
            .chars()
            .all(|letter| is_letter(letter) || letter.is_ascii_digit());
    if !is_identifier {
        path.push_str(&format!("[{}]", serde_json::Value::String(name)));
        return;
    }
    if !path.is_empty() {
        path.push('.');
    }
    path.push_str(&name);
}

/// Where the string of a valid JSON text that begins at `start` ends, its quote included.
pub(crate) fn json_string_end(bytes: &[u8], start: usize) -> usize {
    let mut at = start + 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
    bytes.len()
}

/// Where the value of a valid JSON text that begins at `start` ends.
pub(crate) fn json_value_end(bytes: &[u8], start: usize) -> usize {
    let mut open = 0usize;
    let mut at = start;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => at = json_string_end(bytes, at),
            b'{' | b'[' => {
                open += 1;
                at += 1;
                continue;
            }
            b'}' | b']' => {
                open = open.saturating_sub(1);
                at += 1;
            }
            _ if open > 0 => {
                at += 1;
                continue;
            }
            _ => {
                let ends = |byte: &u8| matches!(byte, b',' | b'}' | b']') || is_json_space(*byte);
                let length = bytes[at..].iter().position(ends);
                at = length.map_or(bytes.len(), |length| at + length);
            }
        }
        if open == 0 {
            return at;
        }
    }
    bytes.len()
}

pub(crate) fn skip_json_whitespace(bytes: &[u8], start: usize) -> usize {
    let is_text = |byte: &u8| !is_json_space(*byte);
    let length = bytes
        .get(start..)
        .and_then(|rest| rest.iter().position(is_text));
    length.map_or(bytes.len(), |length| start + length)
}

fn is_json_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_in_a_text_belongs_to_a_field_or_an_item() {
        let text = r#" {"data": {"items" : [ {"id": 1}, {"content-type": "a, b"}, [true, null]],
            "sta\u0074us": "do\"wn"}, "0": -1.5e3, "": {}, "_x$1": "é: ]"} "#;
        for (part, path) in [
            ("data", Some("data")),
            ("items", Some("data.items")),
            ("1}", Some("data.items[0].id")),
            ("content", Some("data.items[1][\"content-type\"]")),
            (", b", Some("data.items[1][\"content-type\"]")),
            ("true", Some("data.items[2][0]")),
            ("null", Some("data.items[2][1]")),
            ("wn", Some("data.status")),
            ("5e3", Some("[\"0\"]")),
            (": ]", Some("_x$1")),
            // Between two of them.
            ("{", None),
            (": -", None),
        ] {
            let at = text.find(part).unwrap_or_default();
            assert_eq!(json_path_at(text, at).as_deref(), path, "{part}");
        }
        for (text, path) in [("\"down\"", Some("")), ("[7]", Some("[0]")), ("[]", None)] {
            assert_eq!(json_path_at(text, 1).as_deref(), path);
        }
        assert_eq!(json_path_at("", 0), None);
        assert_eq!(json_path_at("[1]", 9), None);
    }
}

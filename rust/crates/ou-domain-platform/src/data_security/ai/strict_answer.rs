//! OneUptime AI's answer to a Data Security feature, read strictly (Node's
//! `Server/Utils/AI/DataSecurity/StrictAnswer.ts` at `9d77202ce4e`).
//!
//! A feature that asks for a structured answer says its shape, and the answer is the object
//! asked for, or no answer:
//!
//! - The answer is one JSON object, with nothing around it but white space or one code fence
//!   (```` ```json ... ``` ````). A sentence before or after it is no answer.
//! - Every field the shape names is there and of its kind; a field the shape does not name is
//!   left out. Text is held to its length - cut there, or refused where a cut value would mean
//!   something else - and put on one line where the shape says so; a number is finite and within
//!   its bounds; a choice is one of its values.
//! - In a list, an item that is not of its shape is left out by default, and the rest kept; a list
//!   can refuse the whole answer instead. Items past its most are never read.
//!
//! The answer is only parsed, never evaluated: at most [`MAX_STRICT_ANSWER_CHARACTERS`] of it.

use ou_database_agent::js::{js_trim, utf16_len};
use serde_json::{Map, Value};

/// The longest answer read at all (`MAX_STRICT_ANSWER_CHARACTERS`).
pub const MAX_STRICT_ANSWER_CHARACTERS: usize = 100_000;

/// What a text longer than its most comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenTooLong {
    /// Cut to its most.
    Cut,
    /// The value is refused.
    Refuse,
}

/// The shape of an answer, or of a part of one (`StrictShape`).
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    /// A text.
    Text {
        /// Its most, in UTF-16 code units.
        max_length: usize,
        /// What a longer one comes to.
        when_too_long: WhenTooLong,
        /// Every run of white space one space, and none at the ends.
        is_one_line: bool,
        /// When given, one of these exactly.
        one_of: Option<&'static [&'static str]>,
    },
    /// A number.
    Number {
        /// Its least.
        min: f64,
        /// Its most.
        max: f64,
        /// Whether it must be whole.
        is_whole: bool,
    },
    /// `true` or `false`.
    Flag,
    /// A list.
    List {
        /// Each item's shape.
        of: Box<Shape>,
        /// The most items read.
        max_items: usize,
        /// Whether an item not of its shape refuses the answer, rather than being left out.
        refuses_wrong_item: bool,
    },
    /// An object of these fields, each by its name.
    Object(Vec<(&'static str, Shape)>),
    /// Its shape, or `null`.
    Nullable(Box<Shape>),
    /// Its shape, or left out.
    Optional(Box<Shape>),
}

impl Shape {
    /// `StrictAnswer.text`: a text cut at `max_length`, as it was written.
    pub const fn text(max_length: usize) -> Self {
        Self::Text {
            max_length,
            when_too_long: WhenTooLong::Cut,
            is_one_line: false,
            one_of: None,
        }
    }

    /// The same text, on one line.
    pub fn one_line(self) -> Self {
        match self {
            Self::Text {
                max_length,
                when_too_long,
                one_of,
                ..
            } => Self::Text {
                max_length,
                when_too_long,
                is_one_line: true,
                one_of,
            },
            other => other,
        }
    }

    /// The same text, refused when it is too long.
    pub fn refused_when_too_long(self) -> Self {
        match self {
            Self::Text {
                max_length,
                is_one_line,
                one_of,
                ..
            } => Self::Text {
                max_length,
                when_too_long: WhenTooLong::Refuse,
                is_one_line,
                one_of,
            },
            other => other,
        }
    }

    /// The same text, one of `values`.
    pub fn one_of(self, values: &'static [&'static str]) -> Self {
        match self {
            Self::Text {
                max_length,
                when_too_long,
                is_one_line,
                ..
            } => Self::Text {
                max_length,
                when_too_long,
                is_one_line,
                one_of: Some(values),
            },
            other => other,
        }
    }

    /// `StrictAnswer.list`: items of `of`, at most `max_items`, a wrong one left out.
    pub fn list(of: Shape, max_items: usize) -> Self {
        Self::List {
            of: Box::new(of),
            max_items,
            refuses_wrong_item: false,
        }
    }

    /// `StrictAnswer.nullable`.
    pub fn nullable(of: Shape) -> Self {
        Self::Nullable(Box::new(of))
    }

    /// `StrictAnswer.optional`.
    pub fn optional(of: Shape) -> Self {
        Self::Optional(Box::new(of))
    }
}

/// JavaScript's `\s`, which is also what its `trim` strips.
pub fn is_js_space(c: char) -> bool {
    c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace())
}

/// `toOneLine`: every run of white space one space, and none at the ends.
pub fn to_one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars() {
        if is_js_space(c) {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
    }
    out
}

/// `cutText`: the text cut to `max_length` UTF-16 code units, never inside a pair of them.
pub fn cut_text(text: &str, max_length: usize) -> &str {
    let mut units = 0;
    for (index, c) in text.char_indices() {
        let width = c.len_utf16();
        if units + width > max_length {
            return &text[..index];
        }
        units += width;
    }
    text
}

fn read_shape(shape: &Shape, value: Option<&Value>) -> Option<Option<Value>> {
    match shape {
        Shape::Optional(of) => match value {
            None => Some(None),
            Some(value) => read_shape(of, Some(value)),
        },
        Shape::Nullable(of) => match value {
            Some(Value::Null) => Some(Some(Value::Null)),
            other => read_shape(of, other),
        },
        Shape::Text {
            max_length,
            when_too_long,
            is_one_line,
            one_of,
        } => {
            let text = value?.as_str()?;
            let mut text = if *is_one_line {
                to_one_line(text)
            } else {
                text.to_string()
            };
            if utf16_len(&text) > *max_length {
                if *when_too_long == WhenTooLong::Refuse {
                    return None;
                }
                text = cut_text(&text, *max_length).to_string();
            }
            if one_of.is_some_and(|values| !values.contains(&text.as_str())) {
                return None;
            }
            Some(Some(Value::String(text)))
        }
        Shape::Number { min, max, is_whole } => {
            let number = value?.as_f64()?;
            let fits = number.is_finite()
                && number >= *min
                && number <= *max
                && (!*is_whole || number.fract() == 0.0);
            fits.then(|| value.cloned())
        }
        Shape::Flag => value?.is_boolean().then(|| value.cloned()),
        Shape::List {
            of,
            max_items,
            refuses_wrong_item,
        } => {
            let items = value?.as_array()?;
            let mut read = Vec::new();
            for item in items.iter().take(*max_items) {
                match read_shape(of, Some(item)) {
                    Some(Some(item)) => read.push(item),
                    Some(None) => {}
                    None if *refuses_wrong_item => return None,
                    None => {}
                }
            }
            Some(Some(Value::Array(read)))
        }
        Shape::Object(fields) => {
            let object = value?.as_object()?;
            let mut read = Map::new();
            for (name, field) in fields {
                match object.get(*name) {
                    None => {
                        if matches!(field, Shape::Optional(_)) {
                            continue;
                        }
                        return None;
                    }
                    Some(found) => match read_shape(field, Some(found))? {
                        Some(value) => {
                            read.insert((*name).to_string(), value);
                        }
                        None => {}
                    },
                }
            }
            Some(Some(Value::Object(read)))
        }
    }
}

/// `getAnswerJsonText`: the JSON an answer is - the whole of it, or the whole of the one code
/// fence it is, nothing outside the fence but white space.
pub fn answer_json_text(content: &str) -> Option<&str> {
    let text = js_trim(content);
    if text.starts_with('{') {
        return Some(text);
    }
    // `/^```[A-Za-z]*[ \t]*\r?\n/`
    let rest = text.strip_prefix("```")?;
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let rest = rest.trim_start_matches([' ', '\t']);
    let rest = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n'))?;
    // `/\r?\n?```$/`
    let inside = rest.strip_suffix("```")?;
    let inside = inside
        .strip_suffix("\r\n")
        .or_else(|| inside.strip_suffix('\n'))
        .or_else(|| inside.strip_suffix('\r'))
        .unwrap_or(inside);
    let inside = js_trim(inside);
    (inside.starts_with('{') && !inside.contains("```")).then_some(inside)
}

/// `readStrictAnswer`: the answer as `shape` asks for it, or `None`: not one JSON object, too
/// long, or not of the shape.
pub fn read_strict_answer(content: &str, shape: &Shape) -> Option<Value> {
    if utf16_len(content) > MAX_STRICT_ANSWER_CHARACTERS {
        return None;
    }
    let json = answer_json_text(content)?;
    let parsed: Value = serde_json::from_str(json).ok()?;
    read_shape(shape, Some(&parsed))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shape() -> Shape {
        Shape::Object(vec![
            (
                "verdict",
                Shape::text(40)
                    .refused_when_too_long()
                    .one_line()
                    .one_of(&["Real", "CannotTell"]),
            ),
            (
                "reason",
                Shape::optional(Shape::nullable(Shape::Object(vec![
                    ("text", Shape::text(10).one_line()),
                    (
                        "facts",
                        Shape::list(Shape::text(3).refused_when_too_long(), 2),
                    ),
                ]))),
            ),
        ])
    }

    #[test]
    fn the_object_asked_for_is_read_and_nothing_else() {
        let answer = read_strict_answer(
            "```json\n{\"verdict\": \"Real\", \"reason\": {\"text\": \"  a\\n  b  c long text\", \"facts\": [\"S1\", \"TOOLONG\", \"R2\", \"X9\"]}, \"extra\": 1}\n```",
            &shape(),
        );
        assert_eq!(
            answer,
            Some(json!({ "verdict": "Real", "reason": { "text": "a b c long", "facts": ["S1"] } }))
        );
        assert_eq!(
            read_strict_answer(r#"{"verdict": "Real", "reason": null}"#, &shape()),
            Some(json!({ "verdict": "Real", "reason": null }))
        );
        assert_eq!(
            read_strict_answer(r#"{"verdict": "Real"}"#, &shape()),
            Some(json!({ "verdict": "Real" }))
        );
        // Words around it, a verdict of no choice, or a field missing: no answer.
        for content in [
            r#"Here it is: {"verdict": "Real"}"#,
            r#"{"verdict": "Maybe"}"#,
            r#"{"reason": null}"#,
            "```json\n{\"verdict\": \"Real\"}\n``` and more",
            "not json",
        ] {
            assert_eq!(read_strict_answer(content, &shape()), None, "{content}");
        }
    }

    #[test]
    fn a_cut_never_splits_a_character() {
        assert_eq!(cut_text("ab😀c", 3), "ab");
        assert_eq!(cut_text("ab😀c", 4), "ab😀");
        assert_eq!(to_one_line("  a \n\t b\u{a0} "), "a b");
    }
}

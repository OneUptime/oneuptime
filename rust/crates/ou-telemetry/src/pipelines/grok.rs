//! Grok patterns: a regular expression with references by name into a library of them.
//!
//! `%{IPV4:client} - %{WORD:verb}` is an address kept as `client`, ` - ` as it is written, and a
//! word kept as `verb`. What is no reference is JavaScript's syntax, look-aheads and look-behinds
//! included. A pattern finds here what the page of a Grok processor shows when it is tried out there
//! (`packages/Common/Utils/Grok/Grok.ts`), in time that grows with the line alone.

use super::grok_patterns::GROK_PATTERNS;
use ou_config::js::{number_to_string, parse_float, parse_int, trim, utf16_len};
use ou_model_hooks::linear_pattern::{
    describe_pattern_problem_reason, linear_regexp_with_groups, steps_of, JsRegExp, LinearRefusal,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// How long a pattern may be, in UTF-16 code units (`MAX_GROK_PATTERN_LENGTH`).
const MAX_PATTERN_LENGTH: usize = 4_000;
/// How long it may be with its references written out (`MAX_GROK_SOURCE_LENGTH`).
const MAX_SOURCE_LENGTH: usize = 20_000;
/// How many references it may hold, those of the library's patterns included
/// (`MAX_GROK_EXPANSIONS`).
const MAX_REFERENCES: usize = 500;
/// How many fields it may keep (`MAX_GROK_CAPTURES`).
const MAX_FIELDS: usize = 100;
/// How many steps it may compile to (`MAX_GROK_STEPS`).
const MAX_STEPS: u64 = 20_000;
/// How long a line may be to be read (`MAX_GROK_INPUT_LENGTH`).
const MAX_LINE_LENGTH: usize = 32_768;
/// How many patterns are kept compiled (`MAX_CACHED_GROK_PATTERNS`).
const MAX_CACHED_PATTERNS: usize = 500;

/// What a field's text is stored as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldType {
    Text,
    Integer,
    Float,
    Boolean,
}

impl FieldType {
    /// The type a reference names (`parseFieldType`).
    fn named(name: &str) -> Result<Self, String> {
        match trim(name).to_lowercase().as_str() {
            "int" | "integer" | "long" => Ok(Self::Integer),
            "float" | "double" | "number" => Ok(Self::Float),
            "bool" | "boolean" => Ok(Self::Boolean),
            "string" | "text" => Ok(Self::Text),
            _ if name.is_empty() => Ok(Self::Text),
            _ => Err(format!(
                "Unknown grok field type \"{name}\". Supported types are: int, long, float, double, boolean, string."
            )),
        }
    }

    /// `text` as this type writes it, and as it is when it is none of this type (`coerceValue`).
    fn read(self, text: &str) -> String {
        let number = match self {
            Self::Text => return text.to_string(),
            Self::Boolean => {
                return match trim(text).to_lowercase().as_str() {
                    "true" | "yes" | "y" | "1" => "true",
                    "false" | "no" | "n" | "0" => "false",
                    _ => text,
                }
                .to_string();
            }
            Self::Integer => parse_int(text, Some(10)),
            Self::Float => parse_float(text),
        };
        if number.is_finite() {
            number_to_string(number)
        } else {
            text.to_string()
        }
    }
}

/// A field a pattern keeps.
#[derive(Debug)]
struct Field {
    /// The name of the group that captures it.
    group: String,
    name: String,
    field_type: FieldType,
}

/// A Grok pattern, ready to read lines.
#[derive(Debug)]
pub struct CompiledGrok {
    regex: Arc<JsRegExp>,
    steps: usize,
    /// Each field, and the place of its group in a match.
    fields: Vec<(usize, Field)>,
}

impl CompiledGrok {
    /// How many steps the pattern compiles to.
    pub(crate) fn steps(&self) -> usize {
        self.steps
    }

    /// The fields of `line` by name; none when the pattern does not match it
    /// (`matchGrokPattern`).
    pub fn extract(&self, line: &str) -> Option<Vec<(String, String)>> {
        if line.is_empty() || is_longer(line, MAX_LINE_LENGTH) {
            return None;
        }
        let groups = self.regex.first_match(line).ok()??;
        let mut found: Vec<(String, String)> = Vec::new();
        for (place, field) in &self.fields {
            let text = groups
                .get(*place)
                .copied()
                .flatten()
                .map_or("", |(start, end)| &line[start..end]);
            // A name can stand in the pattern twice, as in two choices: the first that is not
            // empty is kept.
            if !text.is_empty() && !found.iter().any(|(name, _)| *name == field.name) {
                found.push((field.name.clone(), field.field_type.read(text)));
            }
        }
        Some(found)
    }
}

/// A pattern as its references are written out.
#[derive(Default)]
struct Expansion {
    references: usize,
    fields: Vec<Field>,
}

impl Expansion {
    /// `pattern` with each of its references as the expression it names (`expandPattern`).
    fn write_out(&mut self, pattern: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut rest = pattern;
        while let Some(at) = rest.find("%{") {
            let Some((reference, after)) = Reference::at_start(&rest[at..]) else {
                // Not a reference: as it is written.
                out.push_str(&rest[..=at]);
                rest = &rest[at + 1..];
                continue;
            };
            out.push_str(&rest[..at]);
            out.push_str(&self.resolve(&reference)?);
            rest = after;
            if is_longer(&out, MAX_SOURCE_LENGTH) {
                return Err(too_long_written_out());
            }
        }
        out.push_str(rest);
        Ok(out)
    }

    /// The expression `reference` names, in a group that captures its field if it has one
    /// (`resolveReference`).
    fn resolve(&mut self, reference: &Reference<'_>) -> Result<String, String> {
        self.references += 1;
        if self.references > MAX_REFERENCES {
            return Err(format!(
                "This grok pattern expands to more than {MAX_REFERENCES} sub-patterns. Please simplify it."
            ));
        }
        let name = reference.name;
        let Some((_, definition)) = GROK_PATTERNS.iter().find(|(known, _)| *known == name) else {
            return Err(format!(
                "Unknown grok pattern \"%{{{name}}}\". Check the list of supported patterns."
            ));
        };
        let expression = self.write_out(definition)?;
        let Some(field) = reference.field else {
            return Ok(format!("(?:{expression})"));
        };
        let field_name = trim(field);
        if !is_field_name(field_name) {
            return Err(format!(
                "\"{field}\" is not a valid grok field name. Use letters, digits, and . _ - @ (starting with a letter or underscore)."
            ));
        }
        if self.fields.len() >= MAX_FIELDS {
            return Err(format!(
                "This grok pattern captures more than {MAX_FIELDS} fields. Please capture fewer fields."
            ));
        }
        let group = format!("oug{}", self.fields.len());
        let expression = format!("(?<{group}>{expression})");
        self.fields.push(Field {
            group,
            name: field_name.to_string(),
            field_type: FieldType::named(reference.field_type.unwrap_or_default())?,
        });
        Ok(expression)
    }
}

/// `%{NAME}`, `%{NAME:field}` or `%{NAME:field:type}`.
struct Reference<'a> {
    name: &'a str,
    field: Option<&'a str>,
    field_type: Option<&'a str>,
}

impl<'a> Reference<'a> {
    /// The reference `text` starts with, and what is after it (`GROK_REFERENCE_SOURCE`).
    fn at_start(text: &'a str) -> Option<(Self, &'a str)> {
        let (inside, after) = text.strip_prefix("%{")?.split_once('}')?;
        let mut parts = inside.split(':');
        let reference = Self {
            name: parts.next()?,
            field: parts.next(),
            field_type: parts.next(),
        };
        let is_name = !reference.name.is_empty()
            && reference
                .name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        (is_name && parts.next().is_none() && !inside.contains('{')).then_some((reference, after))
    }
}

/// Whether a field can have this name (`FIELD_NAME_REGEX`): it becomes the key of an attribute.
fn is_field_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.@-".contains(&byte))
}

fn is_longer(text: &str, limit: usize) -> bool {
    // A code unit takes a byte at least.
    text.len() > limit && utf16_len(text) > limit
}

fn too_long_written_out() -> String {
    format!(
        "This grok pattern expands to more than {MAX_SOURCE_LENGTH} characters of regex. Please simplify it."
    )
}

/// Compiles a Grok pattern (`compileGrokPattern`). A refusal is what the person who wrote the
/// pattern is told.
pub fn compile_grok_pattern_checked(pattern: &str) -> Result<CompiledGrok, String> {
    if trim(pattern).is_empty() {
        return Err("Grok pattern cannot be empty.".to_string());
    }
    if is_longer(pattern, MAX_PATTERN_LENGTH) {
        return Err(format!(
            "Grok pattern cannot be longer than {MAX_PATTERN_LENGTH} characters."
        ));
    }
    let mut expansion = Expansion::default();
    let source = expansion.write_out(pattern)?;
    if is_longer(&source, MAX_SOURCE_LENGTH) {
        return Err(too_long_written_out());
    }
    let regex = linear_regexp_with_groups(&source, MAX_STEPS).map_err(|refusal| match refusal {
        LinearRefusal::Syntax(reason) => format!("This grok pattern is not valid: {reason}"),
        LinearRefusal::Problem(reason) => format!(
            "This grok pattern {}",
            describe_pattern_problem_reason(reason)
        ),
    })?;
    // A reference inside a class, as in `[%{SPACE:s}]`, is no group and keeps nothing.
    let fields = expansion
        .fields
        .into_iter()
        .filter_map(|field| Some((regex.group_named(&field.group)?, field)))
        .collect();
    Ok(CompiledGrok {
        regex,
        steps: steps_of(&source, true),
        fields,
    })
}

/// [`compile_grok_pattern_checked`] without the reason of a refusal.
#[cfg(any(test, feature = "testkit"))]
pub fn compile_grok_pattern(pattern: &str) -> Option<CompiledGrok> {
    compile_grok_pattern_checked(pattern).ok()
}

/// A compiled pattern, or why it was refused.
type GrokOrRefusal = Result<Arc<CompiledGrok>, String>;

/// [`compile_grok_pattern_checked`], each pattern compiled once and a refusal kept too
/// (`compileGrokPatternCached`).
pub(crate) fn compiled_grok_cached(pattern: &str) -> GrokOrRefusal {
    static CACHE: OnceLock<Mutex<HashMap<String, GrokOrRefusal>>> = OnceLock::new();
    if is_longer(pattern, MAX_PATTERN_LENGTH) {
        // Refused at once, and its text is not kept.
        return compile_grok_pattern_checked(pattern).map(Arc::new);
    }
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(kept) = cache.lock().get(pattern) {
        return kept.clone();
    }
    let compiled = compile_grok_pattern_checked(pattern).map(Arc::new);
    let mut cache = cache.lock();
    if cache.len() >= MAX_CACHED_PATTERNS {
        cache.clear();
    }
    cache.insert(pattern.to_string(), compiled.clone());
    compiled
}

//! `Intl` and the methods that write for people (`toLocaleString`, `localeCompare`): `ou-intl`
//! does the work. Here a script's values are handed to it, and its answers are made values.

use std::borrow::Cow;

use super::*;
use crate::js::value::IntlObject;
use ou_intl::{Formatter, Value as Plain};

/// How deep an argument is read. A list of names in a list is the deepest `Intl` knows.
const LEVELS_READ: usize = 4;

/// What a value takes while `Intl` works on it, besides its text.
const VALUE_BYTES: usize = 256;

/// How many copies of a text there are then: the one that is read, its part of the answer, the
/// answer, and the answer as the script's own value.
const TEXT_COPIES: usize = 4;

/// How many formatters a run keeps for the methods that ask for one at every call.
const FORMATTERS_KEPT: usize = 16;

/// The most that locales and options take of which a formatter is kept.
const LARGEST_KEPT_BYTES: usize = 16 * 1024;

/// The constructors of `Intl`.
const SERVICES: [&str; 10] = [
    "Collator",
    "DateTimeFormat",
    "DisplayNames",
    "DurationFormat",
    "ListFormat",
    "Locale",
    "NumberFormat",
    "PluralRules",
    "RelativeTimeFormat",
    "Segmenter",
];

/// What `Intl` has besides its constructors.
const FUNCTIONS: [&str; 2] = ["getCanonicalLocales", "supportedValuesOf"];

/// The properties of an `Intl.Locale` that are values.
const LOCALE_PROPERTIES: [&str; 12] = [
    "language",
    "script",
    "region",
    "variants",
    "baseName",
    "calendar",
    "caseFirst",
    "collation",
    "firstDayOfWeek",
    "hourCycle",
    "numeric",
    "numberingSystem",
];

/// The methods of what `new Intl.<service>()` gives.
pub(super) fn methods_of(service: &str) -> &'static [&'static str] {
    match service {
        "Collator" => &["compare", "resolvedOptions"],
        "DateTimeFormat" | "NumberFormat" => &[
            "format",
            "formatToParts",
            "formatRange",
            "formatRangeToParts",
            "resolvedOptions",
        ],
        "DisplayNames" => &["of", "resolvedOptions"],
        "DurationFormat" | "ListFormat" | "RelativeTimeFormat" => {
            &["format", "formatToParts", "resolvedOptions"]
        }
        "PluralRules" => &["select", "selectRange", "resolvedOptions"],
        "Segmenter" => &["segment", "resolvedOptions"],
        "Locale" => &[
            "toString",
            "maximize",
            "minimize",
            "getCalendars",
            "getCollations",
            "getHourCycles",
            "getNumberingSystems",
            "getTimeZones",
            "getTextInfo",
            "getWeekInfo",
        ],
        _ => &[],
    }
}

/// `Intl.<name>`, or nothing where `Intl` has no such thing.
pub(super) fn is_member_of_intl(name: &str) -> bool {
    SERVICES.contains(&name) || FUNCTIONS.contains(&name)
}

/// The value of `locale.language` and its like.
pub(super) fn property_of(object: &IntlObject, name: &str) -> Option<JsValue> {
    if object.service != "Locale" || !LOCALE_PROPERTIES.contains(&name) {
        return None;
    }
    let value = object.formatter.call(name, &[]).unwrap_or(Plain::Undefined);
    Some(js_value(value))
}

fn failure(error: ou_intl::Error) -> SandboxError {
    SandboxError::RuntimeError(error.to_string())
}

/// Reads a script's values for `ou-intl`, and asks for the memory of all that one call copies
/// before it copies it: a list may name one long text many times, which costs the script nothing.
struct Reader<'a> {
    memory: &'a MemoryTracker,
    /// What the values read so far take.
    bytes: usize,
}

impl<'a> Reader<'a> {
    fn new(memory: &'a MemoryTracker) -> Self {
        Self { memory, bytes: 0 }
    }

    /// Asks for the memory of one more value with a text of this length.
    fn take(&mut self, text: usize) -> Result<(), SandboxError> {
        let bytes = text.saturating_mul(TEXT_COPIES).saturating_add(VALUE_BYTES);
        self.bytes = self.bytes.saturating_add(bytes);
        self.memory.ensure_room(self.bytes)
    }

    /// The argument at a place, `undefined` where there is none.
    fn argument(&mut self, args: &[JsValue], at: usize) -> Result<Plain, SandboxError> {
        args.get(at)
            .map_or(Ok(Plain::Undefined), |value| self.read(value, LEVELS_READ))
    }

    fn read(&mut self, value: &JsValue, levels: usize) -> Result<Plain, SandboxError> {
        self.take(match value {
            JsValue::String(text) => text.len(),
            _ => 0,
        })?;
        Ok(match value {
            JsValue::Undefined => Plain::Undefined,
            JsValue::Null => Plain::Null,
            JsValue::Bool(value) => Plain::Bool(*value),
            JsValue::Number(value) => Plain::Number(*value),
            JsValue::BigInt(value) => Plain::BigInt(value.to_string()),
            JsValue::String(text) => Plain::Text(text.to_string()),
            JsValue::Symbol(_) => {
                return Err(SandboxError::RuntimeError(
                    "TypeError: Cannot convert a Symbol value to a string".to_string(),
                ))
            }
            JsValue::Native(NativeHandle::Date(time)) => Plain::Number(*time.lock()),
            JsValue::Native(NativeHandle::IntlFormat(object)) if object.service == "Locale" => {
                let tag = object.formatter.call("toString", &[]).map_err(failure)?;
                Plain::Object(vec![("locale".to_string(), tag)])
            }
            JsValue::Array(_) | JsValue::Native(NativeHandle::Set(_)) if levels == 0 => {
                Plain::List(Vec::new())
            }
            JsValue::Array(cell) => self.list(&cell.snapshot(), levels)?,
            JsValue::Native(NativeHandle::Set(cell)) => {
                let values: Vec<JsValue> =
                    cell.lock().iter().map(|(value, _)| value.clone()).collect();
                self.list(&values, levels)?
            }
            JsValue::Object(cell) if levels > 0 => {
                let entries = cell.lock().enumerable_entries_cloned();
                let mut read = Vec::new();
                for (name, value) in entries {
                    if !is_symbol_property_key(&name) {
                        self.take(name.len())?;
                        read.push((name, self.read(&value, levels - 1)?));
                    }
                }
                Plain::Object(read)
            }
            _ => Plain::Object(Vec::new()),
        })
    }

    fn list(&mut self, values: &[JsValue], levels: usize) -> Result<Plain, SandboxError> {
        let values = values.iter().map(|value| self.read(value, levels - 1));
        Ok(Plain::List(values.collect::<Result<_, SandboxError>>()?))
    }
}

/// `String(value)`, without a copy of what is a text already.
fn text_of(value: Option<&JsValue>) -> Cow<'_, str> {
    match value {
        Some(JsValue::String(text)) => Cow::Borrowed(text.as_str()),
        Some(value) => Cow::Owned(value.to_js_string()),
        None => Cow::Borrowed("undefined"),
    }
}

/// An answer of `ou-intl` as a script's value.
fn js_value(value: Plain) -> JsValue {
    match value {
        Plain::Undefined => JsValue::Undefined,
        Plain::Null => JsValue::Null,
        Plain::Bool(value) => JsValue::Bool(value),
        Plain::Number(value) => JsValue::Number(value),
        Plain::BigInt(text) | Plain::Text(text) => JsValue::string(text),
        Plain::List(values) => JsValue::array(values.into_iter().map(js_value).collect()),
        Plain::Object(entries) => JsValue::object_from_entries(
            entries
                .into_iter()
                .map(|(name, value)| (name, js_value(value))),
        ),
    }
}

impl Evaluator {
    /// `new Intl.<service>(locales, options)`
    pub(super) fn construct_intl(
        &self,
        service: &str,
        args: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        let Some(service) = SERVICES.into_iter().find(|known| *known == service) else {
            return Err(SandboxError::RuntimeError(format!(
                "TypeError: Intl.{service} is not a constructor"
            )));
        };
        let mut reader = Reader::new(&self.host.memory);
        let (locales, options) = (reader.argument(args, 0)?, reader.argument(args, 1)?);
        let formatter = Formatter::new(service, &locales, &options).map_err(failure)?;
        let object = IntlObject::new(service, formatter);
        Ok(JsValue::Native(NativeHandle::IntlFormat(Arc::new(object))))
    }

    /// `Intl.<name>(…)`
    pub(super) fn call_intl(&self, name: &str, args: &[JsValue]) -> Result<JsValue, SandboxError> {
        let answer: fn(&Plain) -> Result<Plain, ou_intl::Error> = match name {
            "getCanonicalLocales" => ou_intl::canonical_locales,
            "supportedValuesOf" => ou_intl::supported_values_of,
            // Only the oldest three work without `new`.
            "Collator" | "DateTimeFormat" | "NumberFormat" => {
                return self.construct_intl(name, args)
            }
            _ => {
                return Err(SandboxError::RuntimeError(format!(
                    "TypeError: Constructor Intl.{name} requires 'new'"
                )))
            }
        };
        let first = Reader::new(&self.host.memory).argument(args, 0)?;
        answer(&first).map(js_value).map_err(failure)
    }

    /// `Intl.<service>.supportedLocalesOf(locales, options)`
    pub(super) fn supported_locales_of(
        &self,
        service: &str,
        args: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        let mut reader = Reader::new(&self.host.memory);
        let (locales, options) = (reader.argument(args, 0)?, reader.argument(args, 1)?);
        ou_intl::supported_locales_of(service, &locales, &options)
            .map(js_value)
            .map_err(failure)
    }

    /// A method of what `new Intl.<service>()` gave.
    pub(super) fn call_intl_object(
        &self,
        object: &IntlObject,
        method: &str,
        args: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        match (object.service, method) {
            ("Collator", "compare") => {
                let (first, second) = (text_of(args.first()), text_of(args.get(1)));
                return order(object.formatter.compare(&first, &second));
            }
            ("Segmenter", "segment") => return self.segments(object, args),
            _ => {}
        }
        let mut reader = Reader::new(&self.host.memory);
        let mut values = [reader.argument(args, 0)?, reader.argument(args, 1)?];
        // Without a time it is the present one.
        if object.service == "DateTimeFormat"
            && matches!(method, "format" | "formatToParts")
            && values[0] == Plain::Undefined
        {
            values[0] = Plain::Number(Utc::now().timestamp_millis() as f64);
        }
        let answer = object.formatter.call(method, &values).map_err(failure)?;
        match (object.service, method) {
            ("Locale", "maximize" | "minimize") => {
                self.construct_intl("Locale", &[js_value(answer)])
            }
            _ => Ok(js_value(answer)),
        }
    }

    /// `[...segmenter.segment(text)]`
    fn segments(&self, object: &IntlObject, args: &[JsValue]) -> Result<JsValue, SandboxError> {
        let input = match args.first() {
            Some(text @ JsValue::String(_)) => text.clone(),
            other => JsValue::string(text_of(other)),
        };
        let text = text_of(Some(&input));
        let mut pieces = Vec::new();
        for segment in object.formatter.segments(&text).into_iter().flatten() {
            self.host.check_budget(1)?;
            let mut entries = vec![
                ("segment".to_string(), JsValue::string(segment.text)),
                ("index".to_string(), JsValue::Number(segment.index as f64)),
                ("input".to_string(), input.clone()),
            ];
            if let Some(is_word_like) = segment.is_word_like {
                entries.push(("isWordLike".to_string(), JsValue::Bool(is_word_like)));
            }
            pieces.push(JsValue::object_from_entries(entries));
        }
        Ok(JsValue::array(pieces))
    }

    /// `text.toLocaleUpperCase(locales)` and `text.toLocaleLowerCase(locales)`
    pub(super) fn locale_case(
        &self,
        text: &str,
        method: &str,
        args: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        let mut reader = Reader::new(&self.host.memory);
        let locales = reader.argument(args, 0)?;
        if locales != Plain::Undefined {
            // The languages with rules of their own work on copies.
            reader.take(text.len())?;
        }
        if method == "toLocaleUpperCase" {
            ou_intl::upper_case(text, &locales)
        } else {
            ou_intl::lower_case(text, &locales)
        }
        .map(JsValue::string)
        .map_err(failure)
    }

    /// `text.normalize(form)`
    pub(super) fn normalized(&self, text: &str, form: &str) -> Result<JsValue, SandboxError> {
        let mut out = BoundedText {
            text: String::with_capacity(text.len()),
            memory: &self.host.memory,
            error: None,
        };
        match (ou_intl::normalize(text, form, &mut out), out.error) {
            (_, Some(error)) => Err(error),
            (Ok(true), None) => Ok(JsValue::string(out.text)),
            _ => Err(SandboxError::RuntimeError(
                "RangeError: The normalization form should be one of NFC, NFD, NFKC, NFKD."
                    .to_string(),
            )),
        }
    }

    /// What the formatter of a method such as `Date.prototype.toLocaleString` answers. `args` are
    /// the method's locales and options.
    fn for_people(
        &self,
        method: &'static str,
        args: &[JsValue],
        answer: impl FnOnce(&Formatter) -> Result<JsValue, SandboxError>,
    ) -> Result<JsValue, SandboxError> {
        let mut reader = Reader::new(&self.host.memory);
        let (locales, options) = (reader.argument(args, 0)?, reader.argument(args, 1)?);
        let mut kept = self.formatters.lock();
        let known = kept.iter().position(|known| {
            known.method == method && known.locales == locales && known.options == options
        });
        let formatter = match known {
            Some(at) => kept.remove(at),
            None => {
                let formatter = Formatter::for_method(method, &locales, &options)
                    .ok_or_else(|| {
                        SandboxError::RuntimeError(format!("TypeError: {method} is not a function"))
                    })?
                    .map_err(failure)?;
                if reader.bytes > LARGEST_KEPT_BYTES {
                    return answer(&formatter);
                }
                if kept.len() >= FORMATTERS_KEPT {
                    kept.remove(0);
                }
                KeptFormatter {
                    method,
                    locales,
                    options,
                    object: IntlObject::new(method, formatter),
                }
            }
        };
        let answer = answer(&formatter.object.formatter);
        // The one used last stands last.
        kept.push(formatter);
        answer
    }

    /// Such a method that writes one value.
    fn written_for_people(
        &self,
        method: &'static str,
        value: Plain,
        args: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        self.for_people(method, args, |formatter| {
            formatter
                .call("format", &[value])
                .map(js_value)
                .map_err(failure)
        })
    }

    /// `date.toLocaleString(locales, options)` and its like.
    pub(super) fn locale_date(
        &self,
        time: f64,
        method: &str,
        args: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        if !time.is_finite() {
            return Ok(JsValue::string("Invalid Date"));
        }
        let method = match method {
            "toLocaleDateString" => "Date.prototype.toLocaleDateString",
            "toLocaleTimeString" => "Date.prototype.toLocaleTimeString",
            _ => "Date.prototype.toLocaleString",
        };
        self.written_for_people(method, Plain::Number(time), args)
    }

    /// `number.toLocaleString(locales, options)`
    pub(super) fn locale_number(
        &self,
        number: f64,
        args: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        let method = "Number.prototype.toLocaleString";
        self.written_for_people(method, Plain::Number(number), args)
    }

    /// `bigint.toLocaleString(locales, options)`
    pub(super) fn locale_bigint(
        &self,
        number: i128,
        args: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        let method = "BigInt.prototype.toLocaleString";
        self.written_for_people(method, Plain::BigInt(number.to_string()), args)
    }

    /// `text.localeCompare(other, locales, options)`
    pub(super) fn locale_compare(
        &self,
        text: &str,
        args: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        let other = text_of(args.first());
        let method = "String.prototype.localeCompare";
        self.for_people(method, args.get(1..).unwrap_or_default(), |formatter| {
            order(formatter.compare(text, &other))
        })
    }

    /// `array.toLocaleString(locales, options)`: what each item writes for people. One that is
    /// among the `open` ones, which it is part of itself, writes nothing.
    pub(super) fn locale_array(
        &self,
        list: &SharedCell<JsArrayData>,
        args: &[JsValue],
        open: &mut Vec<usize>,
    ) -> Result<String, SandboxError> {
        let mut out = String::new();
        if open.len() >= MAX_VALUE_DEPTH || open.contains(&list.addr()) {
            return Ok(out);
        }
        open.push(list.addr());
        for (at, item) in list.walk() {
            if at > 0 {
                out.push(',');
            }
            let text = match item {
                JsValue::Undefined | JsValue::Null => continue,
                JsValue::Number(number) => self.locale_number(number, args)?.to_js_string(),
                JsValue::BigInt(number) => self.locale_bigint(**number, args)?.to_js_string(),
                JsValue::Native(NativeHandle::Date(time)) => {
                    let time = *time.lock();
                    self.locale_date(time, "toLocaleString", args)?
                        .to_js_string()
                }
                JsValue::Array(list) => self.locale_array(&list, args, open)?,
                other => other.to_js_string(),
            };
            push_str_bounded(&mut out, &text, &self.host.memory)?;
        }
        open.pop();
        Ok(out)
    }
}

/// A formatter kept for the next call with the same locales and options.
#[derive(Debug)]
pub(super) struct KeptFormatter {
    method: &'static str,
    locales: Plain,
    options: Plain,
    object: IntlObject,
}

/// A text that another crate writes, held to the memory the run has left.
struct BoundedText<'a> {
    text: String,
    memory: &'a MemoryTracker,
    /// Why it stopped.
    error: Option<SandboxError>,
}

impl std::fmt::Write for BoundedText<'_> {
    fn write_str(&mut self, chunk: &str) -> std::fmt::Result {
        push_str_bounded(&mut self.text, chunk, self.memory).map_err(|error| {
            self.error = Some(error);
            std::fmt::Error
        })
    }
}

/// The answer of a comparison.
fn order(order: Option<f64>) -> Result<JsValue, SandboxError> {
    order.map(JsValue::Number).ok_or_else(|| {
        SandboxError::RuntimeError("TypeError: compare is not a function".to_string())
    })
}

//! Runtime value representation and ECMAScript coercions for `ou-sandbox`.

use crate::crypto_host::Hasher;
use crate::error::SandboxError;
use crate::host::{MemoryTracker, MAX_LOG_MESSAGE_CHARACTERS};
use crate::js::ast::{Expr, Stmt};
use crate::js::date;
use crate::js::heap::{self, Shared, Tracked, BINDING_BYTES, OBJECT_ENTRY_BYTES};
use crate::js::json;
use parking_lot::Mutex;
use serde_json::{Map, Number, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Bytes a Uint8Array's byte costs as an entry of the JSON object written
/// for it: the entry, and its key of up to eight digits.
const BYTE_ENTRY_BYTES: usize = OBJECT_ENTRY_BYTES + 8;

/// Shared mutable lexical environment frame used by closures.
#[derive(Debug, Default)]
pub struct EnvFrame {
    /// Bindings declared in this lexical scope.
    pub vars: BTreeMap<String, JsValue>,
    /// Optional enclosing scope.
    pub parent: Option<Arc<Mutex<EnvFrame>>>,
    /// Bytes charged for the bindings themselves (their values' payloads are
    /// tracked by the values).
    charged: usize,
}

impl Drop for EnvFrame {
    fn drop(&mut self) {
        heap::release(self.charged);
    }
}

impl EnvFrame {
    /// Creates a child frame pointing to `parent`.
    pub fn child(parent: Arc<Mutex<EnvFrame>>) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            vars: BTreeMap::new(),
            parent: Some(parent),
            charged: 0,
        }))
    }

    /// Declares or overwrites a variable in the current frame.
    pub fn define(
        frame: &Arc<Mutex<Self>>,
        name: String,
        value: JsValue,
    ) -> Result<(), SandboxError> {
        check_nesting(&value)?;
        frame.lock().bind(name, value);
        Ok(())
    }

    /// A frame with `frame`'s parent and a copy of its bindings.
    pub fn copy_of(frame: &Arc<Mutex<Self>>) -> Arc<Mutex<Self>> {
        let source = frame.lock();
        let mut copy = Self {
            vars: BTreeMap::new(),
            parent: source.parent.clone(),
            charged: 0,
        };
        for (name, value) in &source.vars {
            copy.bind(name.clone(), value.clone());
        }
        Arc::new(Mutex::new(copy))
    }

    fn bind(&mut self, name: String, value: JsValue) {
        let bytes = BINDING_BYTES.saturating_add(name.len());
        if self.vars.insert(name, value).is_none() {
            heap::charge(bytes);
            self.charged = self.charged.saturating_add(bytes);
        }
    }

    /// Looks up a variable along the lexical scope chain.
    pub fn get(frame: &Arc<Mutex<Self>>, name: &str) -> Option<JsValue> {
        let mut cursor = Some(Arc::clone(frame));
        while let Some(current) = cursor {
            let guard = current.lock();
            if let Some(val) = guard.vars.get(name) {
                return Some(val.clone());
            }
            cursor = guard.parent.clone();
        }
        None
    }

    /// Runs `change` on the value of the binding `name` along the lexical
    /// scope chain, in place; `None` if no scope has the binding.
    pub fn with_binding<R>(
        frame: &Arc<Mutex<Self>>,
        name: &str,
        change: impl FnOnce(&mut JsValue) -> R,
    ) -> Option<R> {
        Self::with_slot(frame, name, |slot| slot.map(change))
    }

    /// Runs `change` on the value of the binding `name` along the lexical
    /// scope chain, in place, or on `None` if no scope has the binding.
    pub fn with_slot<R>(
        frame: &Arc<Mutex<Self>>,
        name: &str,
        change: impl FnOnce(Option<&mut JsValue>) -> R,
    ) -> R {
        let mut cursor = Some(Arc::clone(frame));
        while let Some(current) = cursor {
            let next = {
                let mut guard = current.lock();
                if let Some(slot) = guard.vars.get_mut(name) {
                    return change(Some(slot));
                }
                guard.parent.clone()
            };
            cursor = next;
        }
        change(None)
    }

    /// Updates an existing binding along the lexical scope chain, or defines it in the root frame.
    pub fn set(frame: &Arc<Mutex<Self>>, name: &str, value: JsValue) -> Result<(), SandboxError> {
        check_nesting(&value)?;
        let mut cursor = Some(Arc::clone(frame));
        while let Some(current) = cursor {
            let next = {
                let mut guard = current.lock();
                if let Some(slot) = guard.vars.get_mut(name) {
                    *slot = value;
                    return Ok(());
                }
                guard.parent.clone()
            };
            cursor = next;
        }
        frame.lock().bind(name.to_string(), value);
        Ok(())
    }
}

/// Deepest nesting of arrays and objects a variable may hold (`1,000`).
///
/// The interpreter copies, compares, prints and drops values by walking them
/// recursively on the native stack, and overflowing it aborts the process.
/// Values only nest deeper across steps through variables (`a = [a]`), so
/// refusing a too-deep value there bounds every walk. V8 builds such values
/// but cannot `JSON.stringify` them either ("Maximum call stack size
/// exceeded"); no script needs a thousand levels.
pub const MAX_VALUE_DEPTH: usize = 1_000;

fn check_nesting(value: &JsValue) -> Result<(), SandboxError> {
    check_nesting_at(value, 0)
}

/// Fails if `value`, put `depth` arrays and objects deep into a variable,
/// would take it past [`MAX_VALUE_DEPTH`].
pub fn check_nesting_at(value: &JsValue, depth: usize) -> Result<(), SandboxError> {
    if value.nesting_exceeds(MAX_VALUE_DEPTH.saturating_sub(depth)) {
        return Err(nesting_too_deep());
    }
    Ok(())
}

/// The RangeError for a value nested deeper than [`MAX_VALUE_DEPTH`].
pub fn nesting_too_deep() -> SandboxError {
    SandboxError::RuntimeError(format!(
        "RangeError: Value nesting exceeds the maximum depth ({MAX_VALUE_DEPTH})"
    ))
}

/// JavaScript's `Number(text)`: decimal, `0x`/`0o`/`0b` integers,
/// `Infinity`, 0 for blank text, NaN for anything else.
pub fn string_to_number(text: &str) -> f64 {
    let text = text.trim();
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        let Some(digits) = text
            .strip_prefix(prefix)
            .or_else(|| text.strip_prefix(&prefix.to_ascii_uppercase()))
        else {
            continue;
        };
        if digits.is_empty() {
            return f64::NAN;
        }
        return digits
            .chars()
            .try_fold(0.0, |value: f64, digit| {
                digit
                    .to_digit(radix)
                    .map(|digit| value * f64::from(radix) + f64::from(digit))
            })
            .unwrap_or(f64::NAN);
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    // Rust also reads "inf" and "nan", which JavaScript does not.
    if !text
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
    {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

/// JavaScript's `Number::toString(n)` (ECMA-262 `Number::toString`, radix
/// 10): the shortest digits that read back as `n`, written out in full from
/// 1e-7 up to 1e21 and in exponential notation (`1e+21`, `1.5e-7`) beyond.
pub fn number_to_js_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n == 0.0 {
        // -0 too.
        return "0".to_string();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let sign = if n < 0.0 { "-" } else { "" };
    // Rust's exponential form has the same shortest round-trip digits:
    // "1.5e-7", "1e21".
    let scientific = format!("{:e}", n.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let mut digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent = exponent.parse::<i64>().unwrap_or(0);
    // When the value lies exactly halfway between the two shortest
    // candidates, JavaScript takes the one whose last digit is even; Rust
    // may take the other: 1114584122027411.25 is "1114584122027411.2".
    if let Some((exact, exact_exponent)) = exact_decimal(n.abs()) {
        if exact_exponent == exponent && exact.len() == digits.len() + 1 && exact.ends_with('5') {
            let below = &exact[..digits.len()];
            let even = below
                .bytes()
                .last()
                .is_some_and(|digit| (digit - b'0').is_multiple_of(2));
            digits = if even {
                below.to_string()
            } else {
                // The digit below is odd, so not 9: adding one carries nowhere.
                let mut above = below.as_bytes().to_vec();
                above.iter_mut().rev().take(1).for_each(|last| *last += 1);
                String::from_utf8_lossy(&above).into_owned()
            };
        }
    }
    let k = digits.len() as i64;
    // Where the decimal point falls after the first `point` digits.
    let point = exponent + 1;
    let written = if k <= point && point <= 21 {
        format!("{digits}{}", "0".repeat((point - k) as usize))
    } else if 0 < point && point <= 21 {
        let (whole, fraction) = digits.split_at(point as usize);
        format!("{whole}.{fraction}")
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", "0".repeat((-point) as usize))
    } else {
        let exponent_sign = if point > 0 { '+' } else { '-' };
        let exponent = (point - 1).abs();
        match digits.split_at(1) {
            (first, "") => format!("{first}e{exponent_sign}{exponent}"),
            (first, rest) => format!("{first}.{rest}e{exponent_sign}{exponent}"),
        }
    };
    format!("{sign}{written}")
}

/// The exact decimal value of a positive finite `n`, as its significant
/// digits (no trailing zeros) and the exponent of the first, when they fit
/// in 128 bits; `None` otherwise. Only a double whose exact value has 17 or
/// 18 significant digits can lie halfway between two shortest forms, and
/// every such double fits: `m · 2^q` with `q` between -20 and 74.
fn exact_decimal(n: f64) -> Option<(String, i64)> {
    let bits = n.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i64;
    let fraction = bits & ((1 << 52) - 1);
    let (mantissa, power) = if biased == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1 << 52), biased - 1075)
    };
    let (value, fraction_digits) = if power >= 0 {
        // m < 2^53, so m · 2^74 still fits.
        let shift = u32::try_from(power).ok().filter(|shift| *shift <= 74)?;
        (u128::from(mantissa) << shift, 0)
    } else {
        // m · 2^-p is m · 5^p over 10^p, and m · 5^20 fits.
        let places = u32::try_from(-power).ok().filter(|places| *places <= 20)?;
        (u128::from(mantissa) * 5u128.pow(places), i64::from(places))
    };
    let all = value.to_string();
    let exponent = all.len() as i64 - 1 - fraction_digits;
    Some((all.trim_end_matches('0').to_string(), exponent))
}

/// The global functions scripts have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    /// `setTimeout(fn, ms, ...args)`
    SetTimeout,
    /// `clearTimeout(handle)`
    ClearTimeout,
    /// `sleep(ms)`
    Sleep,
    /// `Number(value)`
    Number,
    /// `String(value)`
    String,
    /// `Boolean(value)`
    Boolean,
    /// An error constructor (`Error`, `TypeError`, ...), by the name its
    /// errors carry.
    Error(&'static str),
    /// `parseInt(text, radix)`
    ParseInt,
    /// `parseFloat(text)`
    ParseFloat,
    /// `isNaN(value)`
    IsNaN,
    /// `isFinite(value)`
    IsFinite,
    /// `encodeURIComponent(text)`
    EncodeUriComponent,
    /// `decodeURIComponent(text)`
    DecodeUriComponent,
}

impl NativeHandle {
    /// How `String()` prints this handle: a function of the engine's own as
    /// V8 prints one, `Math` and `JSON` by their tags, and an object of
    /// VMRunner's shim as any object. A function the shim defines prints its
    /// source there, which the interpreter has not got.
    fn printed(&self) -> String {
        let native = |name: &str| format!("function {name}() {{ [native code] }}");
        match self {
            Self::Math => "[object Math]".to_string(),
            Self::Json => "[object JSON]".to_string(),
            Self::ObjectNs => native("Object"),
            Self::ArrayNs => native("Array"),
            Self::PromiseNs => native("Promise"),
            Self::DateNs => native("Date"),
            Self::BuiltinFn(Builtin::Error(name)) => native(name),
            Self::BuiltinFn(Builtin::SetTimeout | Builtin::ClearTimeout | Builtin::Sleep) => {
                "[Function]".to_string()
            }
            Self::BuiltinFn(builtin) => native(
                Builtin::GLOBALS
                    .iter()
                    .find(|(_, global)| global == builtin)
                    .map_or("", |(name, _)| name),
            ),
            Self::NativeMethod { receiver, method }
                if matches!(
                    **receiver,
                    Self::Math
                        | Self::Json
                        | Self::ObjectNs
                        | Self::ArrayNs
                        | Self::PromiseNs
                        | Self::DateNs
                        | Self::Date(_)
                ) =>
            {
                native(method)
            }
            Self::Axios(_) | Self::NativeMethod { .. } => "[Function]".to_string(),
            _ => "[object Object]".to_string(),
        }
    }
}

impl Builtin {
    /// Each global function by the name scripts call it by.
    pub const GLOBALS: [(&'static str, Self); 19] = [
        ("setTimeout", Self::SetTimeout),
        ("clearTimeout", Self::ClearTimeout),
        ("sleep", Self::Sleep),
        ("Number", Self::Number),
        ("String", Self::String),
        ("Boolean", Self::Boolean),
        ("Error", Self::Error("Error")),
        ("TypeError", Self::Error("TypeError")),
        ("RangeError", Self::Error("RangeError")),
        ("ReferenceError", Self::Error("ReferenceError")),
        ("SyntaxError", Self::Error("SyntaxError")),
        ("URIError", Self::Error("URIError")),
        ("EvalError", Self::Error("EvalError")),
        ("parseInt", Self::ParseInt),
        ("parseFloat", Self::ParseFloat),
        ("isNaN", Self::IsNaN),
        ("isFinite", Self::IsFinite),
        ("encodeURIComponent", Self::EncodeUriComponent),
        ("decodeURIComponent", Self::DecodeUriComponent),
    ];
}

/// User-defined JavaScript function or closure.
#[derive(Debug, Clone)]
pub struct JsFunction {
    /// Parameter list with optional default expressions.
    pub params: Arc<Vec<(String, Option<Expr>)>>,
    /// Function body statements, shared by every copy of the function.
    pub body: Arc<Vec<Stmt>>,
    /// Captured lexical closure environment.
    pub closure: Arc<Mutex<EnvFrame>>,
}

/// Native host handle exposed as an immutable object/builder inside scripts.
#[derive(Debug, Clone)]
pub enum NativeHandle {
    /// `console` object.
    Console,
    /// `oneuptime` helper object.
    OneUptime,
    /// `axios`, or an instance `axios.create` made, with the defaults it
    /// merges into every request's config.
    Axios(Option<Arc<JsValue>>),
    /// `crypto` helper object.
    Crypto,
    /// What `crypto.createHash` and `crypto.createHmac` return in VMRunner's
    /// shim, shared by every copy of the handle.
    Hash(Arc<HashState>),
    /// What `crypto.randomBytes(size)` returns in VMRunner's shim: an object
    /// whose `toString` checks `size` and makes that many random bytes, as
    /// hex whatever the encoding asked.
    RandomBytes(f64),
    /// `http` / `https` stub namespaces (`http.Agent`, `https.Agent`).
    HttpModule {
        /// `true` for `https`, `false` for `http`.
        is_https: bool,
    },
    /// `JSON` global namespace.
    Json,
    /// `Math` global namespace.
    Math,
    /// `Object` global namespace.
    ObjectNs,
    /// `Array` global namespace.
    ArrayNs,
    /// `Promise` global namespace.
    PromiseNs,
    /// `Date` global namespace.
    DateNs,
    /// A date `new Date(...)` made: its time value, milliseconds since 1970
    /// UTC, NaN if the date is invalid.
    Date(f64),
    /// Built-in global function (e.g., `setTimeout`, `clearTimeout`, `sleep`, `parseInt`, etc.).
    BuiltinFn(Builtin),
    /// Bound method on a native namespace (e.g., `axios.get`, `console.log`, `crypto.createHash`).
    NativeMethod {
        /// Receiver object.
        receiver: Box<NativeHandle>,
        /// Method name.
        method: String,
    },
}

/// A hash or HMAC as VMRunner's shim keeps one: what it was given, all
/// checked only when `digest` hands it to the host.
#[derive(Debug)]
pub struct HashState {
    /// An HMAC's key, as given; `None` for a hash. The host's size limit
    /// counts it.
    pub key: Option<HashInput>,
    /// Every chunk `update` was given, in order.
    pub data: Mutex<HashData>,
}

/// What a hash's `update` calls gave it, as VMRunner's host hashes them: in
/// turn, every one (#13960: the shim once kept the last one only). Each
/// chunk goes into the hasher as it comes, so none is held. The host's size
/// limit counts their length across them all, in UTF-16 code units, and the
/// digest fails on the first chunk Node's crypto refuses.
#[derive(Debug)]
pub struct HashData {
    /// The hasher, or why the host's crypto refuses the algorithm or key.
    pub hasher: Result<Hasher, SandboxError>,
    /// The chunks' length in UTF-16 code units, every chunk counted.
    pub units: usize,
    /// The first chunk Node's crypto refuses, as its TypeError says it
    /// received it.
    pub refused: Option<String>,
}

impl HashData {
    /// No chunk yet, for `hasher`.
    pub fn new(hasher: Result<Hasher, SandboxError>) -> Self {
        Self {
            hasher,
            units: 0,
            refused: None,
        }
    }

    /// Takes the next chunk `update` was given.
    pub fn append(&mut self, chunk: &JsValue) {
        let (bytes, units): (&[u8], usize) = match chunk {
            JsValue::String(text) => (text.as_bytes(), text.encode_utf16().count()),
            JsValue::Bytes(bytes) => (bytes, bytes.len()),
            other => {
                self.refused.get_or_insert_with(|| received_type(other));
                return;
            }
        };
        self.units = self.units.saturating_add(units);
        if let (None, Ok(hasher)) = (&self.refused, &mut self.hasher) {
            hasher.update(bytes);
        }
    }
}

/// The data or key a hash or HMAC is given, as VMRunner's host crypto takes
/// it: a string, or a buffer's bytes; Node's crypto refuses anything else.
#[derive(Debug, Clone)]
pub enum HashInput {
    /// The text's UTF-8 (or the buffer's bytes) and its length in UTF-16
    /// code units, which the host's size limit counts.
    Text(Tracked<Vec<u8>>, usize),
    /// A value Node's crypto refuses, as its TypeError says it received it.
    Refused(String),
}

impl HashInput {
    /// What `value` is as a hash's data or key.
    pub fn of(value: &JsValue) -> Self {
        match value {
            JsValue::String(text) => Self::Text(
                Tracked::new(text.as_bytes().to_vec()),
                text.encode_utf16().count(),
            ),
            JsValue::Bytes(bytes) => Self::Text(Tracked::new(bytes.to_vec()), bytes.len()),
            other => Self::Refused(received_type(other)),
        }
    }
}

/// A value as Node's ERR_INVALID_ARG_TYPE describes what it received
/// (`determineSpecificType`).
pub fn received_type(value: &JsValue) -> String {
    match value {
        JsValue::Undefined => "undefined".to_string(),
        JsValue::Null => "null".to_string(),
        JsValue::Bool(flag) => format!("type boolean ({flag})"),
        JsValue::Number(n) if *n == 0.0 && n.is_sign_negative() => "type number (-0)".to_string(),
        JsValue::Number(n) => format!("type number ({})", number_to_js_string(*n)),
        JsValue::Array(_) => "an instance of Array".to_string(),
        JsValue::Native(NativeHandle::Date(_)) => "an instance of Date".to_string(),
        // Strings and buffers are taken, never refused.
        JsValue::String(_)
        | JsValue::Bytes(_)
        | JsValue::Object(_)
        | JsValue::Function(_)
        | JsValue::Native(_) => "an instance of Object".to_string(),
    }
}

/// Dynamically typed ECMAScript value.
#[derive(Debug, Clone)]
pub enum JsValue {
    /// `undefined`
    Undefined,
    /// `null`
    Null,
    /// Boolean value
    Bool(bool),
    /// IEEE-754 double
    Number(f64),
    /// UTF-8 string
    String(Shared<String>),
    /// Byte buffer (`crypto.randomBytes`, `Buffer.from`)
    Bytes(Shared<Vec<u8>>),
    /// Ordered array
    Array(Shared<Vec<JsValue>>),
    /// Plain object map
    Object(Shared<BTreeMap<String, JsValue>>),
    /// User closure
    Function(JsFunction),
    /// Native host capability or method
    Native(NativeHandle),
}

impl JsValue {
    /// A string value.
    pub fn string(value: impl Into<String>) -> Self {
        Self::String(Shared::new(value.into()))
    }

    /// A byte buffer value.
    pub fn bytes(value: Vec<u8>) -> Self {
        Self::Bytes(Shared::new(value))
    }

    /// An array value.
    pub fn array(items: Vec<JsValue>) -> Self {
        Self::Array(Shared::new(items))
    }

    /// An object value.
    pub fn object(entries: BTreeMap<String, JsValue>) -> Self {
        Self::Object(Shared::new(entries))
    }

    /// JavaScript `typeof` string.
    pub fn type_of(&self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::Null | Self::Bytes(_) | Self::Array(_) | Self::Object(_) => "object",
            Self::Bool(_) => "boolean",
            Self::Number(_) => "number",
            Self::String(_) => "string",
            Self::Function(_) => "function",
            Self::Native(
                NativeHandle::Axios(_)
                | NativeHandle::BuiltinFn(_)
                | NativeHandle::NativeMethod { .. }
                | NativeHandle::ObjectNs
                | NativeHandle::ArrayNs
                | NativeHandle::DateNs
                | NativeHandle::PromiseNs,
            ) => "function",
            Self::Native(_) => "object",
        }
    }

    /// JavaScript truthiness (`Boolean(val)`).
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Undefined | Self::Null => false,
            Self::Bool(b) => *b,
            Self::Number(n) => *n != 0.0 && !n.is_nan(),
            Self::String(s) => !s.is_empty(),
            Self::Bytes(_)
            | Self::Array(_)
            | Self::Object(_)
            | Self::Function(_)
            | Self::Native(_) => true,
        }
    }

    /// JavaScript numeric coercion (`Number(val)`).
    pub fn to_number(&self) -> f64 {
        match self {
            Self::Undefined => f64::NAN,
            Self::Null => 0.0,
            Self::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Number(n) | Self::Native(NativeHandle::Date(n)) => *n,
            Self::String(s) => string_to_number(s),
            // An array is the number its string is: `[]` is 0, `[5]` is 5.
            Self::Array(_) => string_to_number(&self.to_js_string()),
            _ => f64::NAN,
        }
    }

    /// JavaScript string formatting (`String(val)`).
    pub fn to_js_string(&self) -> String {
        match self {
            Self::Undefined => "undefined".to_string(),
            Self::Null => "null".to_string(),
            Self::Bool(b) => b.to_string(),
            Self::Number(n) => number_to_js_string(*n),
            Self::String(s) => s.to_string(),
            // A Uint8Array lists its bytes.
            Self::Bytes(bytes) => bytes
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(","),
            Self::Array(items) => items
                .iter()
                .map(|item| match item {
                    Self::Null | Self::Undefined => String::new(),
                    other => other.to_js_string(),
                })
                .collect::<Vec<_>>()
                .join(","),
            Self::Object(_) => "[object Object]".to_string(),
            Self::Native(NativeHandle::Date(time)) => date::display_string(*time),
            Self::Native(handle) => handle.printed(),
            // VMRunner prints a function's source, which the interpreter
            // does not keep.
            Self::Function(_) => "[Function]".to_string(),
        }
    }

    /// Console log formatting (JSON-stringifies objects/arrays like `VMRunner.ts`).
    /// The JSON is written no further than a console message keeps: VMRunner
    /// cuts each message to 250,000 UTF-16 code units, which take at most
    /// three UTF-8 bytes each.
    pub fn to_console_string(&self) -> String {
        match self {
            Self::Array(_)
            | Self::Object(_)
            | Self::Bytes(_)
            | Self::Native(NativeHandle::Date(_)) => {
                let mut text = String::new();
                // Cut short, the text is the start of the whole, as the message
                // keeps it.
                let _ = json::stringify_into(
                    &mut text,
                    self,
                    "",
                    MAX_LOG_MESSAGE_CHARACTERS.saturating_mul(3),
                );
                text
            }
            other => other.to_js_string(),
        }
    }

    /// Strict equality (`===`).
    pub fn strict_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Undefined, Self::Undefined) | (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a == b,
            (Self::String(a), Self::String(b)) => a.as_str() == b.as_str(),
            (Self::Bytes(a), Self::Bytes(b)) => a.as_slice() == b.as_slice(),
            _ => false,
        }
    }

    /// Loose equality (`==`).
    pub fn loose_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Undefined) | (Self::Undefined, Self::Null) => true,
            (Self::Bool(b), right) => Self::Number(if *b { 1.0 } else { 0.0 }).loose_eq(right),
            (left, Self::Bool(b)) => left.loose_eq(&Self::Number(if *b { 1.0 } else { 0.0 })),
            (Self::Number(a), Self::String(_)) => *a == other.to_number(),
            (Self::String(_), Self::Number(b)) => self.to_number() == *b,
            // An object against a number or a string is the primitive it
            // makes, its string: `valueOf` gives none of these a primitive.
            (Self::Number(_) | Self::String(_), object) if object.is_object() => {
                self.loose_eq(&Self::string(object.to_js_string()))
            }
            (object, Self::Number(_) | Self::String(_)) if object.is_object() => {
                Self::string(object.to_js_string()).loose_eq(other)
            }
            _ => self.strict_eq(other),
        }
    }

    /// Whether arrays and objects nest more than `limit` levels deep in this
    /// value. Stops descending past `limit`, so it never walks deeper itself.
    pub fn nesting_exceeds(&self, limit: usize) -> bool {
        self.nesting_up_to(limit) > limit
    }

    /// How deep arrays and objects nest in this value: 0 for any other
    /// value, 1 for an array or object of none, one more for each level.
    /// The value is under [`MAX_VALUE_DEPTH`], as every value a variable
    /// holds is (see [`check_nesting_at`]).
    pub fn nesting(&self) -> usize {
        self.nesting_up_to(MAX_VALUE_DEPTH)
    }

    /// [`JsValue::nesting`], up to `limit + 1`: a value nested deeper
    /// counts as that, and is not walked further. What is found is kept
    /// with the payload, so a value is walked once, not each time it is
    /// bound.
    fn nesting_up_to(&self, limit: usize) -> usize {
        fn nested<'v, T: heap::Footprint + Clone>(
            payload: &Shared<T>,
            items: impl Iterator<Item = &'v JsValue>,
            limit: usize,
        ) -> usize {
            if let Some(known) = payload.known_nesting() {
                return known.min(limit.saturating_add(1));
            }
            if limit == 0 {
                return 1;
            }
            let deepest = items
                .map(|item| item.nesting_up_to(limit - 1))
                .max()
                .unwrap_or(0);
            let nesting = deepest.saturating_add(1);
            // Past the limit, the walk stopped early: not the whole depth.
            if nesting <= limit {
                payload.note_nesting(nesting);
            }
            nesting
        }
        match self {
            Self::Array(items) => nested(items, items.iter(), limit),
            Self::Object(map) => nested(map, map.values(), limit),
            _ => 0,
        }
    }

    /// Where the first function this value holds sits, named as VMRunner's
    /// `assertNoFunctions` names it from `path`: `path.key` in an object,
    /// `path[i]` in an array. The value itself is not looked at.
    pub fn function_path(&self, path: &str) -> Option<String> {
        let at = |place: String, item: &JsValue| {
            if item.is_function() {
                Some(place)
            } else {
                item.function_path(&place)
            }
        };
        match self {
            Self::Array(items) => items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.may_hold_a_function())
                .find_map(|(index, item)| at(format!("{path}[{index}]"), item)),
            Self::Object(map) => map
                .iter()
                .filter(|(_, item)| item.may_hold_a_function())
                .find_map(|(key, item)| at(format!("{path}.{key}"), item)),
            _ => None,
        }
    }

    /// Whether this value is an object to JavaScript: no primitive.
    fn is_object(&self) -> bool {
        !matches!(
            self,
            Self::Undefined | Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_)
        )
    }

    /// Whether `typeof` this value is `"function"`.
    fn is_function(&self) -> bool {
        self.type_of() == "function"
    }

    /// Whether this value is a function or holds values that may be.
    fn may_hold_a_function(&self) -> bool {
        self.is_function() || matches!(self, Self::Array(_) | Self::Object(_))
    }

    /// Converts a `serde_json::Value` into a `JsValue`.
    pub fn from_json(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Bool(*b),
            Value::Number(n) => Self::Number(n.as_f64().unwrap_or(0.0)),
            Value::String(s) => Self::string(s.as_str()),
            Value::Array(arr) => Self::array(arr.iter().map(Self::from_json).collect()),
            Value::Object(map) => Self::object(
                map.iter()
                    .map(|(k, v)| (k.clone(), Self::from_json(v)))
                    .collect(),
            ),
        }
    }

    /// Converts a `JsValue` into a `serde_json::Value` (`None` for
    /// `Undefined`/functions). A Uint8Array is an object of its bytes, as
    /// JSON writes one: an entry for each byte, which must fit in `memory`
    /// first.
    pub fn to_json(&self, memory: &MemoryTracker) -> Result<Option<Value>, SandboxError> {
        Ok(match self {
            // A date is written by its `toJSON`: its ISO string, or null.
            Self::Native(NativeHandle::Date(time)) => {
                Some(date::iso_string(*time).map_or(Value::Null, Value::String))
            }
            Self::Undefined | Self::Function(_) | Self::Native(_) => None,
            Self::Null => Some(Value::Null),
            Self::Bool(b) => Some(Value::Bool(*b)),
            Self::Number(n) => {
                if !n.is_finite() {
                    Some(Value::Null)
                } else if n.fract() == 0.0 && *n >= (i64::MIN as f64) && *n < (i64::MAX as f64) {
                    // `i64::MAX as f64` is 2^63, one past the last i64.
                    Some(Value::Number(Number::from(*n as i64)))
                } else {
                    Number::from_f64(*n)
                        .map(Value::Number)
                        .or(Some(Value::Null))
                }
            }
            Self::String(s) => Some(Value::String(s.to_string())),
            Self::Bytes(bytes) => {
                memory.ensure_room(bytes.len().saturating_mul(BYTE_ENTRY_BYTES))?;
                Some(Value::Object(
                    bytes
                        .iter()
                        .enumerate()
                        .map(|(index, byte)| (index.to_string(), Value::from(*byte)))
                        .collect(),
                ))
            }
            Self::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items.iter() {
                    out.push(item.to_json(memory)?.unwrap_or(Value::Null));
                }
                Some(Value::Array(out))
            }
            Self::Object(map) => {
                let mut out = Map::new();
                for (k, v) in map.iter() {
                    if let Some(jv) = v.to_json(memory)? {
                        out.insert(k.clone(), jv);
                    }
                }
                Some(Value::Object(out))
            }
        })
    }
}

//! Runtime value representation and ECMAScript coercions for `ou-sandbox`.

use crate::crypto_host::HashAlgorithm;
use crate::error::SandboxError;
use crate::js::ast::{Expr, Stmt};
use crate::js::date;
use crate::js::heap::{self, Tracked, BINDING_BYTES};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use parking_lot::Mutex;
use serde_json::{Map, Number, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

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
        let mut cursor = Some(Arc::clone(frame));
        while let Some(current) = cursor {
            let next = {
                let mut guard = current.lock();
                if let Some(slot) = guard.vars.get_mut(name) {
                    return Some(change(slot));
                }
                guard.parent.clone()
            };
            cursor = next;
        }
        None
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
        return Err(SandboxError::RuntimeError(format!(
            "RangeError: Value nesting exceeds the maximum depth ({MAX_VALUE_DEPTH})"
        )));
    }
    Ok(())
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
    /// `axios` callable object.
    Axios,
    /// `crypto` helper object.
    Crypto,
    /// Stateful `crypto.createHash` accumulator.
    Hasher {
        /// Selected hash algorithm.
        algorithm: HashAlgorithm,
        /// Accumulated bytes.
        buffer: Arc<Mutex<Vec<u8>>>,
    },
    /// Stateful `crypto.createHmac` accumulator.
    Hmac {
        /// Selected HMAC algorithm.
        algorithm: HashAlgorithm,
        /// Secret key bytes.
        key: Vec<u8>,
        /// Accumulated bytes.
        buffer: Arc<Mutex<Vec<u8>>>,
    },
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
    /// `Buffer` global namespace.
    BufferNs,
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
    String(Tracked<String>),
    /// Byte buffer (`crypto.randomBytes`, `Buffer.from`)
    Bytes(Tracked<Vec<u8>>),
    /// Ordered array
    Array(Tracked<Vec<JsValue>>),
    /// Plain object map
    Object(Tracked<BTreeMap<String, JsValue>>),
    /// User closure
    Function(JsFunction),
    /// Native host capability or method
    Native(NativeHandle),
}

impl JsValue {
    /// A string value.
    pub fn string(value: impl Into<String>) -> Self {
        Self::String(Tracked::new(value.into()))
    }

    /// A byte buffer value.
    pub fn bytes(value: Vec<u8>) -> Self {
        Self::Bytes(Tracked::new(value))
    }

    /// An array value.
    pub fn array(items: Vec<JsValue>) -> Self {
        Self::Array(Tracked::new(items))
    }

    /// An object value.
    pub fn object(entries: BTreeMap<String, JsValue>) -> Self {
        Self::Object(Tracked::new(entries))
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
                NativeHandle::Axios
                | NativeHandle::BuiltinFn(_)
                | NativeHandle::NativeMethod { .. },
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
            Self::Number(n) => {
                if n.is_nan() {
                    "NaN".to_string()
                } else if n.is_infinite() {
                    if n.is_sign_positive() {
                        "Infinity".to_string()
                    } else {
                        "-Infinity".to_string()
                    }
                } else if n.fract() == 0.0 && n.abs() < 1e15 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
            Self::String(s) => s.to_string(),
            Self::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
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
            Self::Function(_) | Self::Native(_) => "[Function]".to_string(),
        }
    }

    /// Console log formatting (JSON-stringifies objects/arrays like `VMRunner.ts`).
    pub fn to_console_string(&self) -> String {
        match self {
            Self::Array(_) | Self::Object(_) | Self::Native(NativeHandle::Date(_)) => self
                .to_json()
                .and_then(|v| serde_json::to_string(&v).ok())
                .unwrap_or_else(|| self.to_js_string()),
            other => other.to_js_string(),
        }
    }

    /// Encodes `Bytes` or UTF-8 string bytes according to `"hex"`, `"base64"`, `"base64url"`, or `"utf8"`.
    pub fn encode_bytes(bytes: &[u8], encoding: &str) -> Result<String, SandboxError> {
        match encoding.trim().to_ascii_lowercase().as_str() {
            "hex" => Ok(hex::encode(bytes)),
            "base64" => Ok(STANDARD.encode(bytes)),
            "base64url" => Ok(URL_SAFE_NO_PAD.encode(bytes)),
            "utf8" | "utf-8" => Ok(String::from_utf8_lossy(bytes).into_owned()),
            other => Err(SandboxError::RuntimeError(format!(
                "Unsupported buffer encoding: {other}"
            ))),
        }
    }

    /// Extracts raw bytes for crypto operations.
    pub fn to_raw_bytes(&self) -> Vec<u8> {
        match self {
            Self::Bytes(b) => b.to_vec(),
            other => other.to_js_string().into_bytes(),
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
            _ => self.strict_eq(other),
        }
    }

    /// Whether arrays and objects nest more than `limit` levels deep in this
    /// value. Stops descending past `limit`, so it never walks deeper itself.
    pub fn nesting_exceeds(&self, limit: usize) -> bool {
        match self {
            Self::Array(items) => {
                limit == 0 || items.iter().any(|item| item.nesting_exceeds(limit - 1))
            }
            Self::Object(map) => {
                limit == 0 || map.values().any(|item| item.nesting_exceeds(limit - 1))
            }
            _ => false,
        }
    }

    /// Estimates the heap footprint of a value for memory budget accounting.
    pub fn estimated_bytes(&self) -> usize {
        match self {
            Self::Undefined | Self::Null | Self::Bool(_) | Self::Number(_) => 16,
            Self::String(s) => 24 + s.len(),
            Self::Bytes(b) => 24 + b.len(),
            Self::Array(items) => 24 + items.iter().map(Self::estimated_bytes).sum::<usize>(),
            Self::Object(map) => {
                48 + map
                    .iter()
                    .map(|(k, v)| 24 + k.len() + v.estimated_bytes())
                    .sum::<usize>()
            }
            Self::Function(_) | Self::Native(_) => 64,
        }
    }

    /// Returns `true` if the value or any nested field contains a JS function callback.
    pub fn contains_function(&self) -> bool {
        match self {
            Self::Function(_)
            | Self::Native(NativeHandle::BuiltinFn(_) | NativeHandle::NativeMethod { .. }) => true,
            Self::Array(items) => items.iter().any(Self::contains_function),
            Self::Object(map) => map.values().any(Self::contains_function),
            _ => false,
        }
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

    /// Converts a `JsValue` into a `serde_json::Value` (`None` for `Undefined`/functions).
    pub fn to_json(&self) -> Option<Value> {
        match self {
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
                } else if n.fract() == 0.0 && *n >= (i64::MIN as f64) && *n <= (i64::MAX as f64) {
                    Some(Value::Number(Number::from(*n as i64)))
                } else {
                    Number::from_f64(*n)
                        .map(Value::Number)
                        .or(Some(Value::Null))
                }
            }
            Self::String(s) => Some(Value::String(s.to_string())),
            Self::Bytes(b) => Some(Value::String(STANDARD.encode(b.as_slice()))),
            Self::Array(items) => Some(Value::Array(
                items
                    .iter()
                    .map(|item| item.to_json().unwrap_or(Value::Null))
                    .collect(),
            )),
            Self::Object(map) => {
                let mut out = Map::new();
                for (k, v) in map.iter() {
                    if let Some(jv) = v.to_json() {
                        out.insert(k.clone(), jv);
                    }
                }
                Some(Value::Object(out))
            }
        }
    }
}

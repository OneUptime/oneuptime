//! Runtime value representation and ECMAScript coercions for `ou-sandbox`.

use crate::crypto_host::Hasher;
use crate::error::SandboxError;
use crate::host::{MemoryTracker, MAX_LOG_MESSAGE_CHARACTERS};
use crate::http_bridge::{HttpBridgeResponse, SanitizedAxiosConfig};
use crate::js::ast::{ClassField, Param, Stmt};
use crate::js::date;
use crate::js::heap::{
    self, JsArrayData, JsObjectData, ObjectProto, Shared, SharedCell, Tracked, BINDING_BYTES,
    OBJECT_ENTRY_BYTES,
};
use crate::js::json;
use crate::js::regexp::JsRegExp;
use parking_lot::Mutex;
use serde_json::{Map, Number, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem::size_of;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Instant;

/// Internal prefix used to store Symbol-keyed properties inside `JsObjectData`
/// while filtering them out of string-key enumerations (`Object.keys`, `JSON.stringify`, etc.).
pub const SYMBOL_KEY_PREFIX: &str = "\u{0000}__ou_sym:";

/// Returns `true` if `key` is an internal Symbol property key.
pub fn is_symbol_property_key(key: &str) -> bool {
    key.starts_with(SYMBOL_KEY_PREFIX)
}

/// Unique ECMAScript `Symbol` value.
#[derive(Debug, Clone)]
pub struct JsSymbol {
    /// Unique monotonic symbol identity.
    pub id: u64,
    /// Optional human-readable description (`sym.description`).
    pub description: Option<String>,
    /// Optional key in the global symbol registry (`Symbol.for` / `Symbol.keyFor`).
    pub global_key: Option<String>,
}

static NEXT_SYMBOL_ID: AtomicU64 = AtomicU64::new(1);

fn global_symbol_registry() -> &'static Mutex<HashMap<String, Arc<JsSymbol>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Arc<JsSymbol>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn symbol_id_registry() -> &'static Mutex<HashMap<u64, Arc<JsSymbol>>> {
    static BY_ID: OnceLock<Mutex<HashMap<u64, Arc<JsSymbol>>>> = OnceLock::new();
    BY_ID.get_or_init(|| Mutex::new(HashMap::new()))
}

fn well_known_symbol_registry() -> &'static Mutex<HashMap<&'static str, Arc<JsSymbol>>> {
    static WELL_KNOWN: OnceLock<Mutex<HashMap<&'static str, Arc<JsSymbol>>>> = OnceLock::new();
    WELL_KNOWN.get_or_init(|| Mutex::new(HashMap::new()))
}

impl JsSymbol {
    /// Creates a fresh unique symbol with optional description.
    pub fn new(description: Option<String>) -> Arc<Self> {
        let id = NEXT_SYMBOL_ID.fetch_add(1, Ordering::Relaxed);
        let sym = Arc::new(Self {
            id,
            description,
            global_key: None,
        });
        symbol_id_registry().lock().insert(id, Arc::clone(&sym));
        sym
    }

    /// Looks up or creates a symbol in the global `Symbol.for(key)` registry.
    pub fn for_key(key: &str) -> Arc<Self> {
        let mut reg = global_symbol_registry().lock();
        if let Some(existing) = reg.get(key) {
            return Arc::clone(existing);
        }
        let id = NEXT_SYMBOL_ID.fetch_add(1, Ordering::Relaxed);
        let sym = Arc::new(Self {
            id,
            description: Some(key.to_string()),
            global_key: Some(key.to_string()),
        });
        reg.insert(key.to_string(), Arc::clone(&sym));
        symbol_id_registry().lock().insert(id, Arc::clone(&sym));
        sym
    }

    /// Returns a well-known symbol (`Symbol.iterator`, `Symbol.toStringTag`, etc.).
    pub fn well_known(name: &'static str) -> Arc<Self> {
        let mut reg = well_known_symbol_registry().lock();
        if let Some(existing) = reg.get(name) {
            return Arc::clone(existing);
        }
        let id = NEXT_SYMBOL_ID.fetch_add(1, Ordering::Relaxed);
        let sym = Arc::new(Self {
            id,
            description: Some(format!("Symbol.{name}")),
            global_key: None,
        });
        reg.insert(name, Arc::clone(&sym));
        symbol_id_registry().lock().insert(id, Arc::clone(&sym));
        sym
    }

    /// Resolves an internal symbol property key back to its `JsSymbol`.
    pub fn from_property_key(key: &str) -> Option<Arc<Self>> {
        let id_str = key.strip_prefix(SYMBOL_KEY_PREFIX)?;
        let id = id_str.parse::<u64>().ok()?;
        symbol_id_registry().lock().get(&id).cloned()
    }

    /// Internal property key used to store this symbol on a `JsObjectData`.
    pub fn property_key(&self) -> String {
        format!("{SYMBOL_KEY_PREFIX}{}", self.id)
    }

    /// String representation (`Symbol(desc)`).
    pub fn display(&self) -> String {
        match &self.description {
            Some(desc) => format!("Symbol({desc})"),
            None => "Symbol()".to_string(),
        }
    }
}

/// Element type of an ECMAScript `TypedArray`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypedArrayKind {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

impl TypedArrayKind {
    /// Bytes per element (`BYTES_PER_ELEMENT`).
    pub fn bytes_per_element(self) -> usize {
        match self {
            Self::Int8 | Self::Uint8 | Self::Uint8Clamped => 1,
            Self::Int16 | Self::Uint16 => 2,
            Self::Int32 | Self::Uint32 | Self::Float32 => 4,
            Self::Float64 | Self::BigInt64 | Self::BigUint64 => 8,
        }
    }

    /// Constructor name (`Uint8Array`, `Int32Array`, etc.).
    pub fn name(self) -> &'static str {
        match self {
            Self::Int8 => "Int8Array",
            Self::Uint8 => "Uint8Array",
            Self::Uint8Clamped => "Uint8ClampedArray",
            Self::Int16 => "Int16Array",
            Self::Uint16 => "Uint16Array",
            Self::Int32 => "Int32Array",
            Self::Uint32 => "Uint32Array",
            Self::Float32 => "Float32Array",
            Self::Float64 => "Float64Array",
            Self::BigInt64 => "BigInt64Array",
            Self::BigUint64 => "BigUint64Array",
        }
    }

    /// Reads element at `index` from a byte slice starting at the view's `byte_offset`.
    pub fn read_element(self, bytes: &[u8], byte_offset: usize, index: usize) -> JsValue {
        let size = self.bytes_per_element();
        let start = byte_offset.saturating_add(index.saturating_mul(size));
        let Some(slice) = bytes.get(start..start + size) else {
            return JsValue::Undefined;
        };
        match self {
            Self::Int8 => JsValue::Number(f64::from(slice[0] as i8)),
            Self::Uint8 | Self::Uint8Clamped => JsValue::Number(f64::from(slice[0])),
            Self::Int16 => {
                let mut arr = [0u8; 2];
                arr.copy_from_slice(slice);
                JsValue::Number(f64::from(i16::from_le_bytes(arr)))
            }
            Self::Uint16 => {
                let mut arr = [0u8; 2];
                arr.copy_from_slice(slice);
                JsValue::Number(f64::from(u16::from_le_bytes(arr)))
            }
            Self::Int32 => {
                let mut arr = [0u8; 4];
                arr.copy_from_slice(slice);
                JsValue::Number(f64::from(i32::from_le_bytes(arr)))
            }
            Self::Uint32 => {
                let mut arr = [0u8; 4];
                arr.copy_from_slice(slice);
                JsValue::Number(f64::from(u32::from_le_bytes(arr)))
            }
            Self::Float32 => {
                let mut arr = [0u8; 4];
                arr.copy_from_slice(slice);
                JsValue::Number(f64::from(f32::from_le_bytes(arr)))
            }
            Self::Float64 => {
                let mut arr = [0u8; 8];
                arr.copy_from_slice(slice);
                JsValue::Number(f64::from_le_bytes(arr))
            }
            Self::BigInt64 => {
                let mut arr = [0u8; 8];
                arr.copy_from_slice(slice);
                JsValue::BigInt(Arc::new(i128::from(i64::from_le_bytes(arr))))
            }
            Self::BigUint64 => {
                let mut arr = [0u8; 8];
                arr.copy_from_slice(slice);
                JsValue::BigInt(Arc::new(i128::from(u64::from_le_bytes(arr))))
            }
        }
    }

    /// Writes `value` into `bytes` at `byte_offset + index * bytes_per_element`.
    pub fn write_element(
        self,
        bytes: &mut [u8],
        byte_offset: usize,
        index: usize,
        value: &JsValue,
    ) {
        let size = self.bytes_per_element();
        let start = byte_offset.saturating_add(index.saturating_mul(size));
        let Some(slice) = bytes.get_mut(start..start + size) else {
            return;
        };
        let n = value.to_number();
        let int_val = if n.is_finite() { n.trunc() as i64 } else { 0 };
        match self {
            Self::Int8 => slice[0] = (int_val as i8) as u8,
            Self::Uint8 => slice[0] = int_val as u8,
            Self::Uint8Clamped => {
                let clamped = if n.is_nan() || n <= 0.0 {
                    0u8
                } else if n >= 255.0 {
                    255u8
                } else {
                    n.round_ties_even() as u8
                };
                slice[0] = clamped;
            }
            Self::Int16 => slice.copy_from_slice(&(int_val as i16).to_le_bytes()),
            Self::Uint16 => slice.copy_from_slice(&(int_val as u16).to_le_bytes()),
            Self::Int32 => slice.copy_from_slice(&(int_val as i32).to_le_bytes()),
            Self::Uint32 => slice.copy_from_slice(&(int_val as u32).to_le_bytes()),
            Self::Float32 => slice.copy_from_slice(&(n as f32).to_le_bytes()),
            Self::Float64 => slice.copy_from_slice(&n.to_le_bytes()),
            Self::BigInt64 => {
                let bi = match value {
                    JsValue::BigInt(b) => **b as i64,
                    _ => int_val,
                };
                slice.copy_from_slice(&bi.to_le_bytes());
            }
            Self::BigUint64 => {
                let bi = match value {
                    JsValue::BigInt(b) => **b as u64,
                    _ => int_val as u64,
                };
                slice.copy_from_slice(&bi.to_le_bytes());
            }
        }
    }
}

/// Backing view for a JavaScript `TypedArray`.
#[derive(Debug)]
pub struct TypedArrayData {
    /// Element kind.
    pub kind: TypedArrayKind,
    /// Shared underlying `ArrayBuffer` bytes.
    pub buffer: Arc<Mutex<Vec<u8>>>,
    /// Offset in bytes into `buffer`.
    pub byte_offset: usize,
    /// Number of elements in this view.
    pub length: usize,
}

/// Backing view for a JavaScript `DataView`.
#[derive(Debug)]
pub struct DataViewData {
    /// Shared underlying `ArrayBuffer` bytes.
    pub buffer: Arc<Mutex<Vec<u8>>>,
    /// Offset in bytes into `buffer`.
    pub byte_offset: usize,
    /// Byte length of this view.
    pub byte_length: usize,
}

/// Target + trap handler pair for an ES6 `Proxy`.
#[derive(Debug)]
pub struct ProxyData {
    /// Proxied target value.
    pub target: JsValue,
    /// Trap handler object (`get`, `set`, `has`, `deleteProperty`, `ownKeys`, `apply`, `construct`).
    pub handler: JsValue,
}

/// Collected state of an ECMAScript generator iterator (`function*`).
#[derive(Debug)]
pub struct GeneratorData {
    /// Yielded values in sequence.
    pub items: Vec<JsValue>,
    /// Next unread index into `items`.
    pub index: usize,
    /// Final return value once exhausted.
    pub return_value: JsValue,
    /// Whether the generator has completed.
    pub done: bool,
}

/// Configured `Intl.DateTimeFormat` or `Intl.NumberFormat` instance.
#[derive(Debug, Clone)]
pub enum IntlFormatter {
    /// `new Intl.DateTimeFormat(locale, options)`
    DateTimeFormat {
        locale: String,
        time_zone: Option<String>,
        date_style: Option<String>,
        time_style: Option<String>,
        options: BTreeMap<String, String>,
    },
    /// `new Intl.NumberFormat(locale, options)`
    NumberFormat {
        locale: String,
        style: String,
        currency: Option<String>,
        minimum_fraction_digits: Option<usize>,
        maximum_fraction_digits: Option<usize>,
        use_grouping: bool,
    },
}

/// In-flight background HTTP request owned by a deferred `Promise`.
#[derive(Debug)]
pub struct PendingHttpOp {
    /// Completed bridge result written by the spawned task.
    pub result: Arc<Mutex<Option<Result<HttpBridgeResponse, SandboxError>>>>,
    /// Wakes an `await` waiting directly on this promise.
    pub notify: Arc<tokio::sync::Notify>,
    /// Handle to abort the background HTTP task if the run ends early.
    pub abort: tokio::task::AbortHandle,
    /// Sanitized request config needed to decode the response.
    pub sanitized: SanitizedAxiosConfig,
    /// JS `config` object exposed on response / AxiosError.
    pub response_config: JsValue,
}

/// Bytes a Uint8Array's byte costs as an entry of the JSON object written
/// for it: the entry, and its key of up to eight digits.
const BYTE_ENTRY_BYTES: usize = OBJECT_ENTRY_BYTES + 8;

/// Shared mutable lexical environment frame used by closures and scopes.
#[derive(Debug, Default)]
pub struct EnvFrame {
    /// Bindings declared in this lexical scope.
    pub vars: BTreeMap<String, JsValue>,
    /// Names declared with `const` in this frame (reassignment throws `TypeError`).
    pub const_vars: HashSet<String>,
    /// Optional enclosing scope.
    pub parent: Option<Arc<Mutex<EnvFrame>>>,
    /// `true` for the top-level script scope and function body scopes (`var` target).
    pub is_function_scope: bool,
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
    /// Creates a top-level root function scope frame.
    pub fn root() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            vars: BTreeMap::new(),
            const_vars: HashSet::new(),
            parent: None,
            is_function_scope: true,
            charged: 0,
        }))
    }

    /// Creates a block-scoped child frame pointing to `parent`.
    pub fn child(parent: Arc<Mutex<Self>>) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            vars: BTreeMap::new(),
            const_vars: HashSet::new(),
            parent: Some(parent),
            is_function_scope: false,
            charged: 0,
        }))
    }

    /// Creates a function-scoped child frame pointing to `parent`.
    pub fn function_child(parent: Arc<Mutex<Self>>) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            vars: BTreeMap::new(),
            const_vars: HashSet::new(),
            parent: Some(parent),
            is_function_scope: true,
            charged: 0,
        }))
    }

    /// Finds the nearest enclosing function scope frame (or the root frame).
    pub fn nearest_function_scope(frame: &Arc<Mutex<Self>>) -> Arc<Mutex<Self>> {
        let mut cursor = Arc::clone(frame);
        loop {
            let next = {
                let guard = cursor.lock();
                if guard.is_function_scope {
                    return Arc::clone(&cursor);
                }
                guard.parent.clone()
            };
            match next {
                Some(parent) => cursor = parent,
                None => return cursor,
            }
        }
    }

    /// Walks up to the root environment frame.
    pub fn root_scope(frame: &Arc<Mutex<Self>>) -> Arc<Mutex<Self>> {
        let mut cursor = Arc::clone(frame);
        loop {
            let parent = cursor.lock().parent.clone();
            match parent {
                Some(p) => cursor = p,
                None => return cursor,
            }
        }
    }

    /// Declares or overwrites a mutable variable in the current frame.
    pub fn define(
        frame: &Arc<Mutex<Self>>,
        name: String,
        value: JsValue,
    ) -> Result<(), SandboxError> {
        check_nesting(&value)?;
        let mut guard = frame.lock();
        guard.const_vars.remove(&name);
        guard.bind(name, value);
        Ok(())
    }

    /// Declares a `const` variable in the current frame; reassignment throws `TypeError`.
    pub fn define_const(
        frame: &Arc<Mutex<Self>>,
        name: String,
        value: JsValue,
    ) -> Result<(), SandboxError> {
        check_nesting(&value)?;
        let mut guard = frame.lock();
        guard.const_vars.insert(name.clone());
        guard.bind(name, value);
        Ok(())
    }

    /// Returns `true` if the nearest binding of `name` along the lexical scope chain is `const`.
    pub fn is_const(frame: &Arc<Mutex<Self>>, name: &str) -> bool {
        let mut cursor = Some(Arc::clone(frame));
        while let Some(current) = cursor {
            let guard = current.lock();
            if guard.vars.contains_key(name) {
                return guard.const_vars.contains(name);
            }
            cursor = guard.parent.clone();
        }
        false
    }

    /// Declares a `var` in the nearest enclosing function scope without
    /// overwriting an already-initialized binding if `hoisting_only` is true.
    pub fn define_var(
        frame: &Arc<Mutex<Self>>,
        name: String,
        value: JsValue,
        hoisting_only: bool,
    ) -> Result<(), SandboxError> {
        check_nesting(&value)?;
        let target = Self::nearest_function_scope(frame);
        let mut guard = target.lock();
        if hoisting_only && guard.vars.contains_key(&name) {
            return Ok(());
        }
        guard.const_vars.remove(&name);
        guard.bind(name, value);
        Ok(())
    }

    /// A frame with `frame`'s parent and a copy of its bindings.
    pub fn copy_of(frame: &Arc<Mutex<Self>>) -> Arc<Mutex<Self>> {
        let source = frame.lock();
        let mut copy = Self {
            vars: BTreeMap::new(),
            const_vars: source.const_vars.clone(),
            parent: source.parent.clone(),
            is_function_scope: source.is_function_scope,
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
                if guard.vars.contains_key(name) {
                    if guard.const_vars.contains(name) {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: Assignment to constant variable.".to_string(),
                        ));
                    }
                    if let Some(slot) = guard.vars.get_mut(name) {
                        *slot = value;
                    }
                    return Ok(());
                }
                guard.parent.clone()
            };
            cursor = next;
        }
        let root = Self::root_scope(frame);
        root.lock().bind(name.to_string(), value);
        Ok(())
    }
}

/// Deepest nesting of non-cyclic arrays and objects a variable may hold (`1,000`).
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

/// What V8 throws when a value is too deep for `JSON.stringify` to walk.
pub const TOO_DEEP_TO_COPY: &str = "RangeError: Maximum call stack size exceeded";

/// Appends `text` to `out` unless `out` would pass `room` bytes: then `Err`
/// with the bytes it would need.
pub(crate) fn push_within(out: &mut String, text: &str, room: usize) -> Result<(), usize> {
    let needed = out.len().saturating_add(text.len());
    if needed > room {
        return Err(needed);
    }
    out.push_str(text);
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

/// JavaScript's `Number::toString(n)` (ECMA-262 `Number::toString`, radix
/// 10): the shortest digits that read back as `n`, written out in full from
/// 1e-7 up to 1e21 and in exponential notation (`1e+21`, `1.5e-7`) beyond.
pub fn number_to_js_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n == 0.0 {
        return "0".to_string();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let scientific = format!("{:e}", n.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let mut digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent = exponent.parse::<i64>().unwrap_or(0);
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
                let mut above = below.as_bytes().to_vec();
                above.iter_mut().rev().take(1).for_each(|last| *last += 1);
                String::from_utf8_lossy(&above).into_owned()
            };
        }
    }
    let k = digits.len() as i64;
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
        let shift = u32::try_from(power).ok().filter(|shift| *shift <= 74)?;
        (u128::from(mantissa) << shift, 0)
    } else {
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
    /// `encodeURI(text)`
    EncodeUri,
    /// `decodeURI(text)`
    DecodeUri,
    /// `escape(text)`
    Escape,
    /// `unescape(text)`
    Unescape,
}

impl Builtin {
    /// Each global function by the name scripts call it by.
    pub const GLOBALS: [(&'static str, Self); 24] = [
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
        ("AggregateError", Self::Error("AggregateError")),
        ("parseInt", Self::ParseInt),
        ("parseFloat", Self::ParseFloat),
        ("isNaN", Self::IsNaN),
        ("isFinite", Self::IsFinite),
        ("encodeURIComponent", Self::EncodeUriComponent),
        ("decodeURIComponent", Self::DecodeUriComponent),
        ("encodeURI", Self::EncodeUri),
        ("decodeURI", Self::DecodeUri),
        ("escape", Self::Escape),
        ("unescape", Self::Unescape),
    ];
}

/// Sentinel identity for built-in prototypes (`Object.prototype`, `Error.prototype`, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinProto {
    /// `Object.prototype`
    Object,
    /// `Array.prototype`
    Array,
    /// `Function.prototype`
    Function,
    /// `Promise.prototype`
    Promise,
    /// `Date.prototype`
    Date,
    /// `RegExp.prototype`
    RegExp,
    /// `String.prototype`
    String,
    /// `Number.prototype`
    Number,
    /// `Boolean.prototype`
    Boolean,
    /// `Map.prototype`
    Map,
    /// `Set.prototype`
    Set,
    /// `Symbol.prototype`
    Symbol,
    /// `BigInt.prototype`
    BigInt,
    /// `Error.prototype`, `TypeError.prototype`, etc.
    Error(&'static str),
}

/// Superclass reference for an ES6 `class ... extends ...`.
#[derive(Debug, Clone)]
pub enum SuperClass {
    /// User-defined ES6 superclass.
    User(Arc<JsClass>),
    /// Built-in Error constructor (`class MyError extends Error`).
    Error(&'static str),
}

/// Runtime representation of an ES6 `class`.
#[derive(Debug)]
pub struct JsClass {
    /// Class name.
    pub name: String,
    /// Optional superclass.
    pub super_class: Option<SuperClass>,
    /// Optional explicit constructor.
    pub constructor: Option<Arc<JsFunction>>,
    /// Instance methods.
    pub methods: HashMap<String, Arc<JsFunction>>,
    /// Instance getters.
    pub getters: HashMap<String, Arc<JsFunction>>,
    /// Instance setters.
    pub setters: HashMap<String, Arc<JsFunction>>,
    /// Static properties/methods/getters/setters stored on a shared object cell.
    pub static_obj: SharedCell<JsObjectData>,
    /// Instance fields evaluated on construction.
    pub instance_fields: Vec<ClassField>,
    /// Closure where the class was declared (used to evaluate field initializers).
    pub closure: Arc<Mutex<EnvFrame>>,
    /// Original source text slice for `String(MyClass)`.
    pub source: Option<Arc<String>>,
}

impl JsClass {
    /// Looks up an instance method along this class's prototype chain.
    pub fn find_method(&self, name: &str) -> Option<Arc<JsFunction>> {
        if let Some(m) = self.methods.get(name) {
            return Some(Arc::clone(m));
        }
        if let Some(SuperClass::User(parent)) = &self.super_class {
            return parent.find_method(name);
        }
        None
    }

    /// Looks up an instance getter along this class's prototype chain.
    pub fn find_getter(&self, name: &str) -> Option<Arc<JsFunction>> {
        if let Some(g) = self.getters.get(name) {
            return Some(Arc::clone(g));
        }
        if let Some(SuperClass::User(parent)) = &self.super_class {
            return parent.find_getter(name);
        }
        None
    }

    /// Looks up an instance setter along this class's prototype chain.
    pub fn find_setter(&self, name: &str) -> Option<Arc<JsFunction>> {
        if let Some(s) = self.setters.get(name) {
            return Some(Arc::clone(s));
        }
        if let Some(SuperClass::User(parent)) = &self.super_class {
            return parent.find_setter(name);
        }
        None
    }

    /// Returns `true` if `self` is or extends `target`.
    pub fn inherits_from_class(self: &Arc<Self>, target: &Arc<Self>) -> bool {
        if Arc::ptr_eq(self, target) {
            return true;
        }
        match &self.super_class {
            Some(SuperClass::User(parent)) => parent.inherits_from_class(target),
            _ => false,
        }
    }

    /// Returns the built-in Error superclass name if this class extends an Error.
    pub fn inherited_error_name(&self) -> Option<&'static str> {
        match &self.super_class {
            Some(SuperClass::Error(name)) => Some(*name),
            Some(SuperClass::User(parent)) => parent.inherited_error_name(),
            None => None,
        }
    }
}

/// User-defined JavaScript function or closure.
#[derive(Debug, Clone)]
pub struct JsFunction {
    /// Optional function name (`fn.name`).
    pub name: Option<String>,
    /// Parameter list with optional default expressions and rest parameters.
    pub params: Arc<Vec<Param>>,
    /// Function body statements, shared by every copy of the function.
    pub body: Arc<Vec<Stmt>>,
    /// Captured lexical closure environment.
    pub closure: Arc<Mutex<EnvFrame>>,
    /// `true` for arrow functions (lexical `this`, cannot be called with `new`).
    pub is_arrow: bool,
    /// `true` for `async function` / `async (...) => ...`.
    pub is_async: bool,
    /// `true` for generator functions (`function*`).
    pub is_generator: bool,
    /// Original source text slice for `Function.prototype.toString()`.
    pub source: Option<Arc<String>>,
    /// Bound `this` from `fn.bind(thisArg, ...)`.
    pub bound_this: Option<JsValue>,
    /// Bound leading arguments from `fn.bind(thisArg, ...args)`.
    pub bound_args: Vec<JsValue>,
    /// Superclass context for class methods/constructors using `super`.
    pub super_class: Option<SuperClass>,
    /// Optional constructor `.prototype` object (for ES5 `function Foo() {}` + `instanceof`).
    pub prototype_obj: Option<SharedCell<JsObjectData>>,
    /// Lazily allocated custom own properties set on this function (`fn.prop = x`).
    pub props: Arc<OnceLock<SharedCell<JsObjectData>>>,
}

impl JsFunction {
    /// Returns the function's own property bag, allocating it on first write.
    pub fn own_props(&self) -> &SharedCell<JsObjectData> {
        self.props
            .get_or_init(|| SharedCell::new_object(JsObjectData::new()))
    }

    /// Returns the function's own property bag if any custom property was set.
    pub fn props_if_init(&self) -> Option<&SharedCell<JsObjectData>> {
        self.props.get()
    }
}

/// Reaction registered via `.then(onFulfilled, onRejected)` / `.catch` / `.finally`.
#[derive(Debug, Clone)]
pub struct PromiseReaction {
    /// Callback invoked on fulfillment.
    pub on_fulfilled: Option<JsValue>,
    /// Callback invoked on rejection.
    pub on_rejected: Option<JsValue>,
    /// Derived promise settled by this reaction.
    pub target: Arc<Mutex<PromiseState>>,
}

/// Deferred host operation carried inside a `Promise` until awaited or chained.
#[derive(Debug)]
pub enum DeferredPromiseOp {
    /// `sleep(ms)` registered with `timer_id` firing at `fire_at`.
    Sleep {
        /// Registered host timer id.
        timer_id: u64,
        /// Target wake instant.
        fire_at: Instant,
    },
    /// In-flight concurrent HTTP request spawned by `axios`.
    Http(Box<PendingHttpOp>),
}

/// State machine of a JavaScript `Promise`.
#[derive(Debug)]
pub enum PromiseState {
    /// Waiting to be settled by `resolve`/`reject`.
    Pending {
        /// Attached `.then`/`.catch`/`.finally` reactions.
        reactions: Vec<PromiseReaction>,
    },
    /// Deferred host async operation (such as `sleep(ms)`).
    Deferred {
        /// The host op to execute once awaited.
        op: Option<DeferredPromiseOp>,
        /// Reactions attached before the op ran.
        reactions: Vec<PromiseReaction>,
    },
    /// Fulfilled with `value`.
    Fulfilled(JsValue),
    /// Rejected with `value` (plus optional original host `SandboxError`).
    Rejected {
        /// Rejection value passed to `catch` / `onRejected`.
        value: JsValue,
        /// Original host error if rejection came from a host capability.
        host_error: Option<SandboxError>,
    },
}

impl PromiseState {
    /// Creates a new pending promise cell registered for cycle cleanup.
    pub fn new_pending() -> Arc<Mutex<Self>> {
        let arc = Arc::new(Mutex::new(Self::Pending {
            reactions: Vec::new(),
        }));
        heap::register_promise_cell(&arc);
        arc
    }

    /// Creates a fulfilled promise cell.
    pub fn new_fulfilled(value: JsValue) -> Arc<Mutex<Self>> {
        let arc = Arc::new(Mutex::new(Self::Fulfilled(value)));
        heap::register_promise_cell(&arc);
        arc
    }

    /// Creates a rejected promise cell.
    pub fn new_rejected(value: JsValue, host_error: Option<SandboxError>) -> Arc<Mutex<Self>> {
        let arc = Arc::new(Mutex::new(Self::Rejected { value, host_error }));
        heap::register_promise_cell(&arc);
        arc
    }

    /// Creates a deferred host-op promise cell.
    pub fn new_deferred(op: DeferredPromiseOp) -> Arc<Mutex<Self>> {
        let arc = Arc::new(Mutex::new(Self::Deferred {
            op: Some(op),
            reactions: Vec::new(),
        }));
        heap::register_promise_cell(&arc);
        arc
    }

    /// Breaks reference cycles when the sandbox run drops.
    pub fn clear_for_drop(&mut self) -> Vec<JsValue> {
        let old = std::mem::replace(self, Self::Fulfilled(JsValue::Undefined));
        match old {
            Self::Pending { reactions } | Self::Deferred { reactions, .. } => {
                let mut vals = Vec::new();
                for r in reactions {
                    if let Some(v) = r.on_fulfilled {
                        vals.push(v);
                    }
                    if let Some(v) = r.on_rejected {
                        vals.push(v);
                    }
                }
                vals
            }
            Self::Fulfilled(v) => vec![v],
            Self::Rejected { value, .. } => vec![value],
        }
    }
}

/// Native host handle exposed as an immutable object/builder inside scripts.
#[derive(Debug, Clone)]
pub enum NativeHandle {
    /// `globalThis` pointing weakly to the sandbox root environment.
    GlobalThis(Weak<Mutex<EnvFrame>>),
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
    /// What `crypto.randomBytes(size)` returns in VMRunner's shim.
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
    /// `RegExp` global namespace/constructor.
    RegExpNs,
    /// `Function` global constructor (in-sandbox isolated compilation only).
    FunctionNs,
    /// `Map` global constructor.
    MapNs,
    /// `Set` global constructor.
    SetNs,
    /// `WeakMap` global constructor.
    WeakMapNs,
    /// `WeakSet` global constructor.
    WeakSetNs,
    /// `Symbol` global constructor/namespace.
    SymbolNs,
    /// `BigInt` global constructor/namespace.
    BigIntNs,
    /// `Reflect` global namespace.
    ReflectNs,
    /// `Proxy` global constructor.
    ProxyNs,
    /// `Intl` global namespace.
    IntlNs,
    /// `ArrayBuffer` global constructor.
    ArrayBufferNs,
    /// `Uint8Array`, `Int32Array`, `Float64Array`, etc. constructor.
    TypedArrayNs(TypedArrayKind),
    /// `DataView` global constructor.
    DataViewNs,
    /// `Buffer` global namespace (`Buffer.from`, `Buffer.alloc`, `Buffer.concat`, `Buffer.isBuffer`).
    BufferNs,
    /// `URL` constructor.
    UrlNs,
    /// `URLSearchParams` constructor.
    UrlSearchParamsNs,
    /// `TextEncoder` / `TextDecoder` constructor.
    TextEncoderNs,
    TextDecoderNs,
    /// Built-in prototype sentinel (`Object.prototype`, `Error.prototype`, etc.).
    Prototype(BuiltinProto),
    /// A mutable date `new Date(...)` made: milliseconds since 1970 UTC, NaN if invalid.
    Date(Arc<Mutex<f64>>),
    /// ES6 `Map` instance (insertion-ordered key-value pairs).
    Map(Arc<Mutex<Vec<(JsValue, JsValue)>>>),
    /// ES6 `Set` instance (insertion-ordered unique values).
    Set(Arc<Mutex<Vec<JsValue>>>),
    /// ES6 `WeakMap` instance (keyed by object heap address).
    WeakMap(Arc<Mutex<Vec<(usize, JsValue)>>>),
    /// ES6 `WeakSet` instance (keyed by object heap address).
    WeakSet(Arc<Mutex<Vec<usize>>>),
    /// ES6 `ArrayBuffer` instance.
    ArrayBuffer(Arc<Mutex<Vec<u8>>>),
    /// ES6 `TypedArray` view over an `ArrayBuffer`.
    TypedArray(Arc<TypedArrayData>),
    /// ES6 `DataView` over an `ArrayBuffer`.
    DataView(Arc<DataViewData>),
    /// ES6 `Proxy` instance.
    Proxy(Arc<ProxyData>),
    /// Generator iterator returned by calling a `function*`.
    Generator(Arc<Mutex<GeneratorData>>),
    /// `Intl.DateTimeFormat` or `Intl.NumberFormat` instance.
    IntlFormat(Arc<IntlFormatter>),
    /// Built-in global function (`setTimeout`, `clearTimeout`, `sleep`, `parseInt`, etc.).
    BuiltinFn(Builtin),
    /// Bound `resolve` function for `new Promise((resolve, reject) => ...)`.
    PromiseResolve(Arc<Mutex<PromiseState>>),
    /// Bound `reject` function for `new Promise((resolve, reject) => ...)`.
    PromiseReject(Arc<Mutex<PromiseState>>),
    /// Bound method on a native namespace (boxed to keep `JsValue <= 40` bytes).
    NativeMethod(Box<(NativeHandle, String)>),
    /// Callable method read from a JS value or built-in prototype (`p.then`, `Object.prototype.hasOwnProperty`, etc.).
    ValueMethod(Box<(JsValue, String)>),
}

impl NativeHandle {
    /// Convenience constructor for a boxed `NativeMethod`.
    pub fn method(receiver: NativeHandle, method: impl Into<String>) -> Self {
        Self::NativeMethod(Box::new((receiver, method.into())))
    }

    /// Convenience constructor for a boxed `ValueMethod`.
    pub fn value_method(receiver: JsValue, method: impl Into<String>) -> Self {
        Self::ValueMethod(Box::new((receiver, method.into())))
    }

    /// How `String()` prints this handle.
    fn printed(&self) -> String {
        let native = |name: &str| format!("function {name}() {{ [native code] }}");
        match self {
            Self::GlobalThis(_) => "[object global]".to_string(),
            Self::Math => "[object Math]".to_string(),
            Self::Json => "[object JSON]".to_string(),
            Self::ReflectNs => "[object Reflect]".to_string(),
            Self::IntlNs => "[object Intl]".to_string(),
            Self::ObjectNs => native("Object"),
            Self::ArrayNs => native("Array"),
            Self::PromiseNs => native("Promise"),
            Self::DateNs => native("Date"),
            Self::RegExpNs => native("RegExp"),
            Self::FunctionNs => native("Function"),
            Self::MapNs => native("Map"),
            Self::SetNs => native("Set"),
            Self::WeakMapNs => native("WeakMap"),
            Self::WeakSetNs => native("WeakSet"),
            Self::SymbolNs => native("Symbol"),
            Self::BigIntNs => native("BigInt"),
            Self::ProxyNs => native("Proxy"),
            Self::ArrayBufferNs => native("ArrayBuffer"),
            Self::TypedArrayNs(k) => native(k.name()),
            Self::DataViewNs => native("DataView"),
            Self::BufferNs => native("Buffer"),
            Self::UrlNs => native("URL"),
            Self::UrlSearchParamsNs => native("URLSearchParams"),
            Self::TextEncoderNs => native("TextEncoder"),
            Self::TextDecoderNs => native("TextDecoder"),
            Self::Map(_) => "[object Map]".to_string(),
            Self::Set(_) => "[object Set]".to_string(),
            Self::WeakMap(_) => "[object WeakMap]".to_string(),
            Self::WeakSet(_) => "[object WeakSet]".to_string(),
            Self::ArrayBuffer(_) => "[object ArrayBuffer]".to_string(),
            Self::DataView(_) => "[object DataView]".to_string(),
            Self::TypedArray(ta) => {
                let bytes = ta.buffer.lock();
                (0..ta.length)
                    .map(|i| {
                        ta.kind
                            .read_element(&bytes, ta.byte_offset, i)
                            .to_js_string()
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            }
            Self::Generator(_) => "[object Generator]".to_string(),
            Self::IntlFormat(f) => match f.as_ref() {
                IntlFormatter::DateTimeFormat { .. } => "[object Intl.DateTimeFormat]".to_string(),
                IntlFormatter::NumberFormat { .. } => "[object Intl.NumberFormat]".to_string(),
            },
            Self::PromiseResolve(_) | Self::PromiseReject(_) => native(""),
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
            Self::ValueMethod(pair) => native(&pair.1),
            Self::NativeMethod(pair)
                if matches!(
                    pair.0,
                    Self::Math
                        | Self::Json
                        | Self::ObjectNs
                        | Self::ArrayNs
                        | Self::PromiseNs
                        | Self::DateNs
                        | Self::RegExpNs
                        | Self::FunctionNs
                        | Self::Date(_)
                        | Self::MapNs
                        | Self::SetNs
                        | Self::SymbolNs
                        | Self::BigIntNs
                        | Self::ReflectNs
                        | Self::IntlNs
                        | Self::ArrayBufferNs
                        | Self::TypedArrayNs(_)
                ) =>
            {
                native(&pair.1)
            }
            Self::Axios(_) | Self::NativeMethod(_) => "[Function]".to_string(),
            _ => "[object Object]".to_string(),
        }
    }
}

/// A hash or HMAC as VMRunner's shim keeps one.
#[derive(Debug)]
pub struct HashState {
    /// An HMAC's key, as given; `None` for a hash.
    pub key: Option<HashInput>,
    /// Every chunk `update` was given, in order.
    pub data: Mutex<HashData>,
}

/// Streaming hash accumulator matching VMRunner's chunked semantics.
#[derive(Debug)]
pub struct HashData {
    /// The hasher, or why the host's crypto refuses the algorithm or key.
    pub hasher: Result<Hasher, SandboxError>,
    /// The chunks' length in UTF-16 code units, every chunk counted.
    pub units: usize,
    /// The first chunk Node's crypto refuses, as its TypeError says it received it.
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

/// The data or key a hash or HMAC is given.
#[derive(Debug, Clone)]
pub enum HashInput {
    /// The text's UTF-8 (or the buffer's bytes) and its length in UTF-16 code units.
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

/// A value as Node's ERR_INVALID_ARG_TYPE describes what it received.
pub fn received_type(value: &JsValue) -> String {
    match value {
        JsValue::Undefined => "undefined".to_string(),
        JsValue::Null => "null".to_string(),
        JsValue::Bool(flag) => format!("type boolean ({flag})"),
        JsValue::Number(n) if *n == 0.0 && n.is_sign_negative() => "type number (-0)".to_string(),
        JsValue::Number(n) => format!("type number ({})", number_to_js_string(*n)),
        JsValue::BigInt(b) => format!("type bigint ({b}n)"),
        JsValue::Symbol(s) => format!("type symbol ({})", s.display()),
        JsValue::Array(_) => "an instance of Array".to_string(),
        JsValue::Native(NativeHandle::Date(_)) => "an instance of Date".to_string(),
        JsValue::RegExp(_) => "an instance of RegExp".to_string(),
        JsValue::Promise(_) => "an instance of Promise".to_string(),
        JsValue::String(_)
        | JsValue::Bytes(_)
        | JsValue::Object(_)
        | JsValue::Function(_)
        | JsValue::Class(_)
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
    /// Arbitrary-precision signed integer (128-bit boxed in `Arc` to keep `JsValue <= 40` bytes)
    BigInt(Arc<i128>),
    /// Unique ECMAScript `Symbol`
    Symbol(Arc<JsSymbol>),
    /// Copy-on-write UTF-8 string
    String(Shared<String>),
    /// Byte buffer (`crypto.randomBytes`, `Buffer.from`, `arraybuffer` response)
    Bytes(Shared<Vec<u8>>),
    /// Reference-shared ordered array (#14165)
    Array(SharedCell<JsArrayData>),
    /// Reference-shared insertion-ordered object (#14165, #13959)
    Object(SharedCell<JsObjectData>),
    /// User closure or bound function
    Function(Arc<JsFunction>),
    /// ES6 class constructor
    Class(Arc<JsClass>),
    /// Regular expression instance
    RegExp(Arc<JsRegExp>),
    /// JavaScript `Promise`
    Promise(Arc<Mutex<PromiseState>>),
    /// Native host capability or method
    Native(NativeHandle),
}

impl JsValue {
    /// A mutable `Date` instance holding `ms` milliseconds since 1970 UTC.
    pub fn date(ms: f64) -> Self {
        Self::Native(NativeHandle::Date(Arc::new(Mutex::new(ms))))
    }

    /// Reads the timestamp from a `Date` value, if this is one.
    pub fn date_time(&self) -> Option<f64> {
        match self {
            Self::Native(NativeHandle::Date(t)) => Some(*t.lock()),
            _ => None,
        }
    }

    /// Creates a `BigInt` value.
    pub fn bigint(v: i128) -> Self {
        Self::BigInt(Arc::new(v))
    }

    /// Converts a property key `JsValue` (string, number, or `Symbol`) into the
    /// lookup key used in `JsObjectData`.
    pub fn to_property_key(&self) -> String {
        match self {
            Self::Symbol(sym) => sym.property_key(),
            other => other.to_js_string(),
        }
    }

    /// A string value.
    pub fn string(value: impl Into<String>) -> Self {
        Self::String(Shared::new(value.into()))
    }

    /// A byte buffer value.
    pub fn bytes(value: Vec<u8>) -> Self {
        Self::Bytes(Shared::new(value))
    }

    /// A reference-shared array value.
    pub fn array(items: Vec<JsValue>) -> Self {
        Self::Array(SharedCell::new_array(JsArrayData::new(items)))
    }

    /// A reference-shared array carrying extra properties (e.g. RegExp match result).
    pub fn array_with_extra(items: Vec<JsValue>, extra: BTreeMap<String, JsValue>) -> Self {
        Self::Array(SharedCell::new_array(JsArrayData::with_extra(items, extra)))
    }

    /// A reference-shared empty plain object.
    pub fn empty_object() -> Self {
        Self::Object(SharedCell::new_object(JsObjectData::new()))
    }

    /// A reference-shared plain object populated in insertion order.
    pub fn object_from_entries<I>(entries: I) -> Self
    where
        I: IntoIterator<Item = (String, JsValue)>,
    {
        Self::Object(SharedCell::new_object(JsObjectData::from_entries(entries)))
    }

    /// A reference-shared object from an already-built `JsObjectData`.
    pub fn object_data(data: JsObjectData) -> Self {
        Self::Object(SharedCell::new_object(data))
    }

    /// A real `Error` instance (`new Error(msg)`, `new TypeError(msg)`, etc.)
    /// with prototype `ObjectProto::Error(name)` and non-enumerable `name`,
    /// `message`, and `stack` properties (matching Node's `Error` instances).
    pub fn error_instance(name: &'static str, message: String) -> Self {
        let stack = if message.is_empty() {
            format!("{name}\n    at <script>")
        } else {
            format!("{name}: {message}\n    at <script>")
        };
        let mut data = JsObjectData::with_proto(ObjectProto::Error(name));
        data.insert_non_enumerable("name".to_string(), Self::string(name));
        data.insert_non_enumerable("message".to_string(), Self::string(message));
        data.insert_non_enumerable("stack".to_string(), Self::string(stack));
        Self::Object(SharedCell::new_object(data))
    }

    /// JavaScript `typeof` string.
    pub fn type_of(&self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::Null
            | Self::Bytes(_)
            | Self::Array(_)
            | Self::Object(_)
            | Self::RegExp(_)
            | Self::Promise(_) => "object",
            Self::Bool(_) => "boolean",
            Self::Number(_) => "number",
            Self::BigInt(_) => "bigint",
            Self::Symbol(_) => "symbol",
            Self::String(_) => "string",
            Self::Function(_) | Self::Class(_) => "function",
            Self::Native(
                NativeHandle::Axios(_)
                | NativeHandle::BuiltinFn(_)
                | NativeHandle::NativeMethod(_)
                | NativeHandle::ValueMethod(_)
                | NativeHandle::ObjectNs
                | NativeHandle::ArrayNs
                | NativeHandle::DateNs
                | NativeHandle::PromiseNs
                | NativeHandle::RegExpNs
                | NativeHandle::FunctionNs
                | NativeHandle::MapNs
                | NativeHandle::SetNs
                | NativeHandle::WeakMapNs
                | NativeHandle::WeakSetNs
                | NativeHandle::SymbolNs
                | NativeHandle::BigIntNs
                | NativeHandle::ProxyNs
                | NativeHandle::ArrayBufferNs
                | NativeHandle::TypedArrayNs(_)
                | NativeHandle::DataViewNs
                | NativeHandle::BufferNs
                | NativeHandle::UrlNs
                | NativeHandle::UrlSearchParamsNs
                | NativeHandle::TextEncoderNs
                | NativeHandle::TextDecoderNs
                | NativeHandle::PromiseResolve(_)
                | NativeHandle::PromiseReject(_),
            ) => "function",
            Self::Native(NativeHandle::Proxy(p)) => p.target.type_of(),
            Self::Native(_) => "object",
        }
    }

    /// JavaScript truthiness (`Boolean(val)`).
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Undefined | Self::Null => false,
            Self::Bool(b) => *b,
            Self::Number(n) => *n != 0.0 && !n.is_nan(),
            Self::BigInt(b) => **b != 0,
            Self::String(s) => !s.is_empty(),
            Self::Symbol(_)
            | Self::Bytes(_)
            | Self::Array(_)
            | Self::Object(_)
            | Self::Function(_)
            | Self::Class(_)
            | Self::RegExp(_)
            | Self::Promise(_)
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
            Self::Number(n) => *n,
            Self::BigInt(b) => **b as f64,
            Self::Native(NativeHandle::Date(t)) => *t.lock(),
            Self::String(s) => string_to_number(s),
            Self::Array(_) => string_to_number(&self.to_js_string()),
            _ => f64::NAN,
        }
    }

    /// JavaScript string formatting (`String(val)`).
    ///
    /// The text of an array (or of a byte array) is a new string, made in one
    /// buffer held to the memory the run has left: an array holding one large
    /// string many times is small, but its text is not. Past that room the run
    /// is out of memory from then on ([`heap::exceed`]), so its next step
    /// fails as V8's isolate would, and the text is only as long as it fit.
    pub fn to_js_string(&self) -> String {
        match self {
            Self::Array(_) | Self::Bytes(_) => {
                let mut out = String::new();
                if let Err(needed) = self.write_js_string(&mut out, heap::room()) {
                    heap::exceed(needed);
                }
                out
            }
            other => other.to_js_string_inner(),
        }
    }

    /// [`Self::to_js_string`] written into `out`, which may grow to `room`
    /// bytes: `Err` with the bytes the text needs once it would pass them,
    /// `out` then holding as much of it as fit.
    pub fn write_js_string(&self, out: &mut String, room: usize) -> Result<(), usize> {
        let mut visited = Vec::new();
        self.write_js_string_inner(out, room, &mut visited)
    }

    fn write_js_string_inner(
        &self,
        out: &mut String,
        room: usize,
        visited: &mut Vec<usize>,
    ) -> Result<(), usize> {
        match self {
            Self::String(s) => push_within(out, s, room),
            Self::Bytes(bytes) => {
                for (index, byte) in bytes.iter().enumerate() {
                    if index > 0 {
                        push_within(out, ",", room)?;
                    }
                    push_within(out, &byte.to_string(), room)?;
                }
                Ok(())
            }
            Self::Array(cell) => {
                let addr = cell.addr();
                if visited.contains(&addr) {
                    return Ok(());
                }
                visited.push(addr);
                let items = cell.snapshot();
                let mut written = Ok(());
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        written = push_within(out, ",", room);
                    }
                    if written.is_ok() && !matches!(item, Self::Null | Self::Undefined) {
                        written = item.write_js_string_inner(out, room, visited);
                    }
                    if written.is_err() {
                        break;
                    }
                }
                visited.pop();
                written
            }
            other => push_within(out, &other.to_js_string_inner(), room),
        }
    }

    /// The text of a value that is no array, string or byte array.
    fn to_js_string_inner(&self) -> String {
        match self {
            Self::Undefined => "undefined".to_string(),
            Self::Null => "null".to_string(),
            Self::Bool(b) => b.to_string(),
            Self::Number(n) => number_to_js_string(*n),
            Self::BigInt(b) => b.to_string(),
            Self::Symbol(sym) => sym.display(),
            Self::String(s) => s.to_string(),
            Self::Bytes(_) | Self::Array(_) => self.to_js_string(),
            Self::Object(cell) => {
                let guard = cell.lock();
                if let ObjectProto::Error(default_name) = guard.proto {
                    let name = guard
                        .get("name")
                        .map(|v| match v {
                            Self::Undefined => default_name.to_string(),
                            other => other.to_js_string(),
                        })
                        .unwrap_or_else(|| default_name.to_string());
                    let msg = guard
                        .get("message")
                        .map(|v| match v {
                            Self::Undefined => String::new(),
                            other => other.to_js_string(),
                        })
                        .unwrap_or_default();
                    return if name.is_empty() {
                        msg
                    } else if msg.is_empty() {
                        name
                    } else {
                        format!("{name}: {msg}")
                    };
                }
                "[object Object]".to_string()
            }
            Self::RegExp(re) => re.to_js_string(),
            Self::Promise(_) => "[object Promise]".to_string(),
            Self::Native(NativeHandle::Date(time)) => date::display_string(*time.lock()),
            Self::Native(handle) => handle.printed(),
            Self::Function(func) => func
                .source
                .as_ref()
                .map(|src| src.to_string())
                .unwrap_or_else(|| match &func.name {
                    Some(name) => format!("function {name}() {{ [native code] }}"),
                    None => "[Function]".to_string(),
                }),
            Self::Class(class) => class
                .source
                .as_ref()
                .map(|src| src.to_string())
                .unwrap_or_else(|| format!("class {} {{}}", class.name)),
        }
    }

    /// Console log formatting (JSON-stringifies objects/arrays like `VMRunner.ts`).
    pub fn to_console_string(&self) -> String {
        match self {
            Self::Array(_)
            | Self::Object(_)
            | Self::Bytes(_)
            | Self::Native(NativeHandle::Date(_)) => {
                let mut text = String::new();
                match json::stringify_into(
                    &mut text,
                    self,
                    "",
                    MAX_LOG_MESSAGE_CHARACTERS.saturating_mul(3),
                ) {
                    Ok(_) | Err(json::StringifyError::TooLong) => text,
                    Err(json::StringifyError::Circular) => "[Circular]".to_string(),
                    Err(json::StringifyError::BigInt) => "[BigInt]".to_string(),
                }
            }
            other => other.to_js_string(),
        }
    }

    /// Strict equality (`===`) with JavaScript reference identity for objects,
    /// arrays, functions, classes, regexps, and promises.
    pub fn strict_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Undefined, Self::Undefined) | (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a == b,
            (Self::BigInt(a), Self::BigInt(b)) => a == b,
            (Self::Symbol(a), Self::Symbol(b)) => a.id == b.id,
            (Self::String(a), Self::String(b)) => a.as_str() == b.as_str(),
            (Self::Bytes(a), Self::Bytes(b)) => {
                Shared::ptr_eq(a, b) || a.as_slice() == b.as_slice()
            }
            (Self::Array(a), Self::Array(b)) => SharedCell::ptr_eq(a, b),
            (Self::Object(a), Self::Object(b)) => SharedCell::ptr_eq(a, b),
            (Self::Function(a), Self::Function(b)) => Arc::ptr_eq(a, b),
            (Self::Class(a), Self::Class(b)) => Arc::ptr_eq(a, b),
            (Self::RegExp(a), Self::RegExp(b)) => Arc::ptr_eq(a, b),
            (Self::Promise(a), Self::Promise(b)) => Arc::ptr_eq(a, b),
            (Self::Native(a), Self::Native(b)) => native_strict_eq(a, b),
            _ => false,
        }
    }

    /// Loose equality (`==`).
    pub fn loose_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Undefined) | (Self::Undefined, Self::Null) => true,
            (Self::Bool(b), right) => Self::Number(if *b { 1.0 } else { 0.0 }).loose_eq(right),
            (left, Self::Bool(b)) => left.loose_eq(&Self::Number(if *b { 1.0 } else { 0.0 })),
            (Self::BigInt(a), Self::Number(b)) | (Self::Number(b), Self::BigInt(a)) => {
                b.is_finite() && b.fract() == 0.0 && (**a as f64) == *b
            }
            (Self::BigInt(a), Self::String(s)) | (Self::String(s), Self::BigInt(a)) => {
                s.trim().parse::<i128>().is_ok_and(|v| v == **a)
            }
            (Self::Number(a), Self::String(_)) => *a == other.to_number(),
            (Self::String(_), Self::Number(b)) => self.to_number() == *b,
            (Self::Number(_) | Self::String(_), object) if object.is_object() => {
                self.loose_eq(&Self::string(object.to_js_string()))
            }
            (object, Self::Number(_) | Self::String(_)) if object.is_object() => {
                Self::string(object.to_js_string()).loose_eq(other)
            }
            _ => self.strict_eq(other),
        }
    }

    /// SameValueZero equality used by `Map`, `Set`, `Array.prototype.includes`.
    pub fn same_value_zero(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => (a.is_nan() && b.is_nan()) || a == b,
            _ => self.strict_eq(other),
        }
    }

    /// Heap identity address for objects/functions/arrays/etc. (used by `WeakMap`/`WeakSet`).
    pub fn object_identity_addr(&self) -> Option<usize> {
        match self {
            Self::Array(c) => Some(c.addr()),
            Self::Object(c) => Some(c.addr()),
            Self::Function(f) => Some(Arc::as_ptr(f) as usize),
            Self::Class(c) => Some(Arc::as_ptr(c) as usize),
            Self::RegExp(r) => Some(Arc::as_ptr(r) as usize),
            Self::Promise(p) => Some(Arc::as_ptr(p) as usize),
            Self::Native(NativeHandle::Date(d)) => Some(Arc::as_ptr(d) as usize),
            Self::Native(NativeHandle::Map(m)) => Some(Arc::as_ptr(m) as usize),
            Self::Native(NativeHandle::Set(s)) => Some(Arc::as_ptr(s) as usize),
            Self::Native(NativeHandle::WeakMap(m)) => Some(Arc::as_ptr(m) as usize),
            Self::Native(NativeHandle::WeakSet(s)) => Some(Arc::as_ptr(s) as usize),
            Self::Native(NativeHandle::ArrayBuffer(b)) => Some(Arc::as_ptr(b) as usize),
            Self::Native(NativeHandle::TypedArray(t)) => Some(Arc::as_ptr(t) as usize),
            Self::Native(NativeHandle::DataView(d)) => Some(Arc::as_ptr(d) as usize),
            Self::Native(NativeHandle::Proxy(p)) => Some(Arc::as_ptr(p) as usize),
            _ => None,
        }
    }

    /// Whether arrays and objects nest more than `limit` levels deep in this
    /// value. Stops descending past `limit`, and handles circular references
    /// without recursing infinitely.
    pub fn nesting_exceeds(&self, limit: usize) -> bool {
        let mut visited = Vec::new();
        self.nesting_up_to(limit, &mut visited) > limit
    }

    /// How deep arrays and objects nest in this value.
    pub fn nesting(&self) -> usize {
        let mut visited = Vec::new();
        self.nesting_up_to(MAX_VALUE_DEPTH, &mut visited)
    }

    fn nesting_up_to(&self, limit: usize, visited: &mut Vec<usize>) -> usize {
        match self {
            Self::Array(cell) => {
                let addr = cell.addr();
                if visited.contains(&addr) {
                    return 0;
                }
                if let Some(known) = cell.lock().known_nesting() {
                    return known.min(limit.saturating_add(1));
                }
                if limit == 0 {
                    return 1;
                }
                visited.push(addr);
                let items = cell.snapshot();
                let mut deepest = 0usize;
                for item in &items {
                    deepest = deepest.max(item.nesting_up_to(limit - 1, visited));
                    if deepest >= limit {
                        break;
                    }
                }
                visited.pop();
                let nesting = deepest.saturating_add(1);
                if nesting <= limit {
                    cell.lock().note_nesting(nesting);
                }
                nesting
            }
            Self::Object(cell) => {
                let addr = cell.addr();
                if visited.contains(&addr) {
                    return 0;
                }
                if let Some(known) = cell.lock().known_nesting() {
                    return known.min(limit.saturating_add(1));
                }
                if limit == 0 {
                    return 1;
                }
                visited.push(addr);
                let values = cell.lock().all_values_cloned();
                let mut deepest = 0usize;
                for item in &values {
                    deepest = deepest.max(item.nesting_up_to(limit - 1, visited));
                    if deepest >= limit {
                        break;
                    }
                }
                visited.pop();
                let nesting = deepest.saturating_add(1);
                if nesting <= limit {
                    cell.lock().note_nesting(nesting);
                }
                nesting
            }
            _ => 0,
        }
    }

    /// Where the first function this value holds sits, named as VMRunner's
    /// `assertNoFunctions` names it from `path`: `path.key` in an object,
    /// `path[i]` in an array. Cycle-safe.
    pub fn function_path(&self, path: &str) -> Option<String> {
        let mut seen = HashSet::new();
        self.function_path_inner(path, &mut seen, 0)
    }

    /// Each array and object is looked into once: one held in many places
    /// (`a = [a, a]`, again and again) has as many paths to it as it has
    /// places, which a walk of every path would follow for ever. Nothing
    /// deeper than [`MAX_VALUE_DEPTH`] is looked into: a copy fails there.
    fn function_path_inner(
        &self,
        path: &str,
        seen: &mut HashSet<usize>,
        depth: usize,
    ) -> Option<String> {
        if depth >= MAX_VALUE_DEPTH {
            return None;
        }
        match self {
            Self::Array(cell) => {
                if !seen.insert(cell.addr()) {
                    return None;
                }
                let items = cell.snapshot();
                items
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| item.may_hold_a_function())
                    .find_map(|(index, item)| {
                        let place = format!("{path}[{index}]");
                        if item.is_function() {
                            Some(place)
                        } else {
                            item.function_path_inner(&place, seen, depth + 1)
                        }
                    })
            }
            Self::Object(cell) => {
                if !seen.insert(cell.addr()) {
                    return None;
                }
                let entries = cell.lock().enumerable_entries_cloned();
                entries
                    .iter()
                    .filter(|(_, item)| item.may_hold_a_function())
                    .find_map(|(key, item)| {
                        let place = format!("{path}.{key}");
                        if item.is_function() {
                            Some(place)
                        } else {
                            item.function_path_inner(&place, seen, depth + 1)
                        }
                    })
            }
            _ => None,
        }
    }

    /// Whether this value is an object to JavaScript: no primitive.
    pub fn is_object(&self) -> bool {
        !matches!(
            self,
            Self::Undefined
                | Self::Null
                | Self::Bool(_)
                | Self::Number(_)
                | Self::BigInt(_)
                | Self::Symbol(_)
                | Self::String(_)
        )
    }

    /// Whether `typeof` this value is `"function"`.
    pub fn is_function(&self) -> bool {
        self.type_of() == "function"
    }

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
            Value::Object(map) => {
                Self::object_from_entries(map.iter().map(|(k, v)| (k.clone(), Self::from_json(v))))
            }
        }
    }

    /// Converts a `JsValue` into a `serde_json::Value` (`None` for
    /// `Undefined`/functions). Detects circular references and fails with a
    /// `TypeError` as V8 does.
    ///
    /// The copy is held to the memory the run has left, each of its values
    /// charged as it is made (an array holding one large string many times is
    /// small, but its copy is not), and to [`MAX_VALUE_DEPTH`] levels of arrays
    /// and objects, past which it fails as V8's `JSON.stringify` does on a value
    /// too deep for its stack ([`TOO_DEEP_TO_COPY`]): whoever reads the copy
    /// walks it on a stack of its own.
    pub fn to_json(&self, memory: &MemoryTracker) -> Result<Option<Value>, SandboxError> {
        JsonCopy {
            memory,
            taken: 0,
            visited: Vec::new(),
        }
        .copy(self, 0)
    }
}

/// One [`JsValue::to_json`]: the bytes its copy has taken so far, and the
/// arrays and objects it is inside of.
struct JsonCopy<'a> {
    memory: &'a MemoryTracker,
    taken: usize,
    visited: Vec<usize>,
}

impl JsonCopy<'_> {
    /// Charges `bytes` more of the copy, failing once it would take the run
    /// past its memory.
    fn take(&mut self, bytes: usize) -> Result<(), SandboxError> {
        self.taken = self.taken.saturating_add(bytes);
        self.memory.ensure_room(self.taken)
    }

    /// Enters the array or object at `addr`, `depth` levels down.
    fn enter(&mut self, addr: usize, depth: usize) -> Result<(), SandboxError> {
        if self.visited.contains(&addr) {
            return Err(SandboxError::RuntimeError(
                "TypeError: Converting circular structure to JSON".to_string(),
            ));
        }
        if depth >= MAX_VALUE_DEPTH {
            return Err(SandboxError::RuntimeError(TOO_DEEP_TO_COPY.to_string()));
        }
        self.visited.push(addr);
        Ok(())
    }

    fn copy(&mut self, value: &JsValue, depth: usize) -> Result<Option<Value>, SandboxError> {
        self.take(size_of::<Value>())?;
        Ok(match value {
            JsValue::Native(NativeHandle::Date(time)) => match date::iso_string(*time.lock()) {
                Some(iso) => {
                    self.take(iso.len())?;
                    Some(Value::String(iso))
                }
                None => Some(Value::Null),
            },
            JsValue::BigInt(_) => {
                return Err(SandboxError::RuntimeError(
                    "TypeError: Do not know how to serialize a BigInt".to_string(),
                ));
            }
            JsValue::Undefined | JsValue::Symbol(_) | JsValue::Function(_) | JsValue::Class(_) => {
                None
            }
            JsValue::Native(
                NativeHandle::Map(_)
                | NativeHandle::Set(_)
                | NativeHandle::WeakMap(_)
                | NativeHandle::WeakSet(_)
                | NativeHandle::ArrayBuffer(_)
                | NativeHandle::DataView(_),
            )
            | JsValue::RegExp(_)
            | JsValue::Promise(_) => Some(Value::Object(Map::new())),
            JsValue::Native(NativeHandle::TypedArray(ta)) => {
                if depth >= MAX_VALUE_DEPTH {
                    return Err(SandboxError::RuntimeError(TOO_DEEP_TO_COPY.to_string()));
                }
                let bytes = ta.buffer.lock();
                let mut out = Map::new();
                for i in 0..ta.length {
                    let element = ta.kind.read_element(&bytes, ta.byte_offset, i);
                    if let Some(jv) = self.copy(&element, depth + 1)? {
                        let key = i.to_string();
                        self.take(OBJECT_ENTRY_BYTES.saturating_add(key.len()))?;
                        out.insert(key, jv);
                    }
                }
                Some(Value::Object(out))
            }
            JsValue::Native(NativeHandle::Proxy(p)) => {
                if depth >= MAX_VALUE_DEPTH {
                    return Err(SandboxError::RuntimeError(TOO_DEEP_TO_COPY.to_string()));
                }
                return self.copy(&p.target, depth + 1);
            }
            JsValue::Native(_) => None,
            JsValue::Null => Some(Value::Null),
            JsValue::Bool(b) => Some(Value::Bool(*b)),
            JsValue::Number(n) => {
                if !n.is_finite() {
                    Some(Value::Null)
                } else if n.fract() == 0.0 && *n >= (i64::MIN as f64) && *n < (i64::MAX as f64) {
                    Some(Value::Number(Number::from(*n as i64)))
                } else {
                    Number::from_f64(*n)
                        .map(Value::Number)
                        .or(Some(Value::Null))
                }
            }
            JsValue::String(s) => {
                self.take(s.len())?;
                Some(Value::String(s.to_string()))
            }
            JsValue::Bytes(bytes) => {
                self.take(bytes.len().saturating_mul(BYTE_ENTRY_BYTES))?;
                Some(Value::Object(
                    bytes
                        .iter()
                        .enumerate()
                        .map(|(index, byte)| (index.to_string(), Value::from(*byte)))
                        .collect(),
                ))
            }
            JsValue::Array(cell) => {
                self.enter(cell.addr(), depth)?;
                let items = cell.snapshot();
                let mut out = Vec::with_capacity(items.len());
                for item in &items {
                    out.push(self.copy(item, depth + 1)?.unwrap_or(Value::Null));
                }
                self.visited.pop();
                Some(Value::Array(out))
            }
            JsValue::Object(cell) => {
                self.enter(cell.addr(), depth)?;
                let entries = cell.lock().enumerable_entries_cloned();
                let mut out = Map::new();
                for (k, v) in entries {
                    if is_symbol_property_key(&k) {
                        continue;
                    }
                    if let Some(jv) = self.copy(&v, depth + 1)? {
                        self.take(OBJECT_ENTRY_BYTES.saturating_add(k.len()))?;
                        out.insert(k, jv);
                    }
                }
                self.visited.pop();
                Some(Value::Object(out))
            }
        })
    }
}

fn native_strict_eq(a: &NativeHandle, b: &NativeHandle) -> bool {
    match (a, b) {
        (NativeHandle::Console, NativeHandle::Console)
        | (NativeHandle::OneUptime, NativeHandle::OneUptime)
        | (NativeHandle::Crypto, NativeHandle::Crypto)
        | (NativeHandle::Json, NativeHandle::Json)
        | (NativeHandle::Math, NativeHandle::Math)
        | (NativeHandle::ObjectNs, NativeHandle::ObjectNs)
        | (NativeHandle::ArrayNs, NativeHandle::ArrayNs)
        | (NativeHandle::PromiseNs, NativeHandle::PromiseNs)
        | (NativeHandle::DateNs, NativeHandle::DateNs)
        | (NativeHandle::RegExpNs, NativeHandle::RegExpNs)
        | (NativeHandle::FunctionNs, NativeHandle::FunctionNs)
        | (NativeHandle::MapNs, NativeHandle::MapNs)
        | (NativeHandle::SetNs, NativeHandle::SetNs)
        | (NativeHandle::WeakMapNs, NativeHandle::WeakMapNs)
        | (NativeHandle::WeakSetNs, NativeHandle::WeakSetNs)
        | (NativeHandle::SymbolNs, NativeHandle::SymbolNs)
        | (NativeHandle::BigIntNs, NativeHandle::BigIntNs)
        | (NativeHandle::ReflectNs, NativeHandle::ReflectNs)
        | (NativeHandle::ProxyNs, NativeHandle::ProxyNs)
        | (NativeHandle::IntlNs, NativeHandle::IntlNs)
        | (NativeHandle::ArrayBufferNs, NativeHandle::ArrayBufferNs)
        | (NativeHandle::DataViewNs, NativeHandle::DataViewNs)
        | (NativeHandle::BufferNs, NativeHandle::BufferNs)
        | (NativeHandle::UrlNs, NativeHandle::UrlNs)
        | (NativeHandle::UrlSearchParamsNs, NativeHandle::UrlSearchParamsNs)
        | (NativeHandle::TextEncoderNs, NativeHandle::TextEncoderNs)
        | (NativeHandle::TextDecoderNs, NativeHandle::TextDecoderNs) => true,
        (NativeHandle::TypedArrayNs(x), NativeHandle::TypedArrayNs(y)) => x == y,
        (NativeHandle::Date(x), NativeHandle::Date(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::Map(x), NativeHandle::Map(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::Set(x), NativeHandle::Set(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::WeakMap(x), NativeHandle::WeakMap(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::WeakSet(x), NativeHandle::WeakSet(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::ArrayBuffer(x), NativeHandle::ArrayBuffer(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::TypedArray(x), NativeHandle::TypedArray(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::DataView(x), NativeHandle::DataView(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::Proxy(x), NativeHandle::Proxy(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::Generator(x), NativeHandle::Generator(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::IntlFormat(x), NativeHandle::IntlFormat(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::GlobalThis(x), NativeHandle::GlobalThis(y)) => Weak::ptr_eq(x, y),
        (NativeHandle::HttpModule { is_https: x }, NativeHandle::HttpModule { is_https: y }) => {
            x == y
        }
        (NativeHandle::Prototype(x), NativeHandle::Prototype(y)) => x == y,
        (NativeHandle::BuiltinFn(x), NativeHandle::BuiltinFn(y)) => x == y,
        (NativeHandle::Hash(x), NativeHandle::Hash(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::PromiseResolve(x), NativeHandle::PromiseResolve(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::PromiseReject(x), NativeHandle::PromiseReject(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::Axios(None), NativeHandle::Axios(None)) => true,
        (NativeHandle::Axios(Some(x)), NativeHandle::Axios(Some(y))) => Arc::ptr_eq(x, y),
        _ => false,
    }
}

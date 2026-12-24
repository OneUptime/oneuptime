//! Runtime value representation and ECMAScript coercions for `ou-sandbox`.

pub(super) use crate::crypto_host::Hasher;
pub(super) use crate::error::SandboxError;
pub(super) use crate::host::{MemoryTracker, MAX_LOG_MESSAGE_CHARACTERS};
pub(super) use crate::js::ast::{ClassField, FunctionCode};
pub(super) use crate::js::clock;
pub(super) use crate::js::date;
pub(super) use crate::js::heap::{
    self, allocated, ArrayBufferCell, Charged, Counted, JsArrayData, JsObjectData, MapCell,
    ObjectProto, SetCell, Shared, SharedCell, Tracked,
};
pub(super) use crate::js::json;
pub(super) use crate::js::regexp::JsRegExp;
pub(super) use crate::js::source::SourceText;
pub(super) use ou_config::js_json::{JsObject as JsonObject, JsValue as Json};
pub(super) use parking_lot::Mutex;
pub(super) use std::cell::RefCell;
pub(super) use std::collections::{HashSet, VecDeque};
pub(super) use std::mem::size_of;
pub(super) use std::sync::{Arc, OnceLock, Weak};

mod coroutines;
mod js_value;
mod named;
mod table;

pub use coroutines::*;
pub use js_value::*;
pub use named::*;
pub use table::*;

/// Internal prefix used to store Symbol-keyed properties inside `JsObjectData`
/// while filtering them out of string-key enumerations (`Object.keys`, `JSON.stringify`, etc.).
pub const SYMBOL_KEY_PREFIX: &str = "\u{0000}__ou_sym:";

/// Returns `true` if `key` is an internal Symbol property key.
pub fn is_symbol_property_key(key: &str) -> bool {
    key.starts_with(SYMBOL_KEY_PREFIX)
}

/// The key of a private name of a class (`#count`). It passes for a symbol's, so it is left out
/// wherever those are, and holds the class's number: two classes may both have a `#count`.
pub fn private_key(name: &str, class: u64) -> String {
    format!("{SYMBOL_KEY_PREFIX}{name}\u{0000}{class}")
}

/// The private name (`#count`) that `key` is the key of.
pub fn private_name(key: &str) -> Option<&str> {
    let (name, _) = key
        .strip_prefix(SYMBOL_KEY_PREFIX)?
        .split_once('\u{0000}')?;
    Some(name)
}

/// A key as the script wrote it, private or not.
pub fn written_key(key: &str) -> &str {
    private_name(key).unwrap_or(key)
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

/// Names of the symbols that every script has (`Symbol.iterator` and so on),
/// each one's id being its place here.
pub const WELL_KNOWN_SYMBOLS: [&str; 13] = [
    "asyncIterator",
    "hasInstance",
    "isConcatSpreadable",
    "iterator",
    "match",
    "matchAll",
    "replace",
    "search",
    "species",
    "split",
    "toPrimitive",
    "toStringTag",
    "unscopables",
];

/// The symbols of a run. An object keeps a symbol's id in place of the
/// symbol, so each one is kept as long as the run lasts.
struct Symbols {
    by_id: Vec<Arc<JsSymbol>>,
    by_key: Named<Arc<JsSymbol>>,
}

impl Default for Symbols {
    fn default() -> Self {
        let mut symbols = Self {
            by_id: Vec::new(),
            by_key: Named::default(),
        };
        for name in WELL_KNOWN_SYMBOLS {
            symbols.add(Some(format!("Symbol.{name}")), None);
        }
        symbols
    }
}

impl Symbols {
    fn add(&mut self, description: Option<String>, global_key: Option<String>) -> Arc<JsSymbol> {
        let symbol = Arc::new(JsSymbol {
            id: self.by_id.len() as u64,
            description,
            global_key,
        });
        self.by_id.push(Arc::clone(&symbol));
        symbol
    }
}

thread_local! {
    /// A run has a thread of its own, and so symbols of its own.
    static SYMBOLS: RefCell<Symbols> = RefCell::new(Symbols::default());
}

impl JsSymbol {
    /// Creates a fresh unique symbol with optional description.
    pub fn new(description: Option<String>) -> Arc<Self> {
        Self::charge(&[description.as_deref()]);
        SYMBOLS.with(|symbols| symbols.borrow_mut().add(description, None))
    }

    /// The symbol `Symbol.for(key)` gives, the same for each call.
    pub fn for_key(key: &str) -> Arc<Self> {
        SYMBOLS.with(|symbols| {
            let mut symbols = symbols.borrow_mut();
            if let Some(known) = symbols.by_key.get(key) {
                return Arc::clone(known);
            }
            Self::charge(&[Some(key), Some(key)]);
            let symbol = symbols.add(Some(key.to_string()), Some(key.to_string()));
            let before = symbols.by_key.bytes();
            symbols.by_key.insert(key, Arc::clone(&symbol));
            heap::charge(symbols.by_key.bytes().saturating_sub(before));
            symbol
        })
    }

    /// Charges what the run keeps of a symbol.
    fn charge(texts: &[Option<&str>]) {
        let place = 2 * size_of::<Arc<Self>>();
        let texts = texts
            .iter()
            .flatten()
            .map(|text| heap::allocated(text.len()));
        heap::charge(texts.fold(heap::block_of::<Self>() + place, usize::saturating_add));
    }

    /// Returns a well-known symbol (`Symbol.iterator`, `Symbol.toStringTag`, etc.),
    /// if `name` is one of [`WELL_KNOWN_SYMBOLS`].
    pub fn well_known(name: &str) -> Option<Arc<Self>> {
        let id = WELL_KNOWN_SYMBOLS.iter().position(|known| *known == name)?;
        SYMBOLS.with(|symbols| symbols.borrow().by_id.get(id).cloned())
    }

    /// Property key of a well-known symbol.
    pub fn well_known_key(name: &str) -> String {
        Self::well_known(name).map_or_else(String::new, |symbol| symbol.property_key())
    }

    /// The name of the well-known symbol that `key` is the property key of.
    pub fn well_known_name(key: &str) -> Option<&'static str> {
        let id = key.strip_prefix(SYMBOL_KEY_PREFIX)?.parse::<usize>().ok()?;
        WELL_KNOWN_SYMBOLS.get(id).copied()
    }

    /// Resolves an internal symbol property key back to its `JsSymbol`.
    pub fn from_property_key(key: &str) -> Option<Arc<Self>> {
        let id = key.strip_prefix(SYMBOL_KEY_PREFIX)?.parse::<usize>().ok()?;
        SYMBOLS.with(|symbols| symbols.borrow().by_id.get(id).cloned())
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
                JsValue::bigint(i128::from(i64::from_le_bytes(arr)))
            }
            Self::BigUint64 => {
                let mut arr = [0u8; 8];
                arr.copy_from_slice(slice);
                JsValue::bigint(i128::from(u64::from_le_bytes(arr)))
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
                    JsValue::BigInt(b) => ***b as i64,
                    _ => int_val,
                };
                slice.copy_from_slice(&bi.to_le_bytes());
            }
            Self::BigUint64 => {
                let bi = match value {
                    JsValue::BigInt(b) => ***b as u64,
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
    /// Shared underlying tracked `ArrayBuffer` bytes.
    pub buffer: ArrayBufferCell,
    /// Offset in bytes into `buffer`.
    pub byte_offset: usize,
    /// Number of elements in this view.
    pub length: usize,
}

impl TypedArrayData {
    /// Its elements with their places, each read as its turn comes.
    pub fn walk(&self) -> impl Iterator<Item = (usize, JsValue)> + '_ {
        (0..self.length).map(|place| {
            let bytes = self.buffer.lock();
            let element = self.kind.read_element(&bytes, self.byte_offset, place);
            (place, element)
        })
    }
}

/// Backing view for a JavaScript `DataView`.
#[derive(Debug)]
pub struct DataViewData {
    /// Shared underlying tracked `ArrayBuffer` bytes.
    pub buffer: ArrayBufferCell,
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
    levels: usize,
    _charged: Charged,
}

impl ProxyData {
    /// A proxy for `target`. A proxy of a proxy is followed to the last one,
    /// so there are no more of them than a value has levels.
    pub fn new(target: JsValue, handler: JsValue) -> Result<Arc<Self>, SandboxError> {
        let levels = match &target {
            JsValue::Native(NativeHandle::Proxy(inner)) => inner.levels + 1,
            _ => 1,
        };
        if levels > MAX_VALUE_DEPTH {
            return Err(nesting_too_deep());
        }
        Ok(Arc::new(Self {
            target,
            handler,
            levels,
            _charged: Charged::new(heap::block_of::<Self>()),
        }))
    }
}

impl Drop for ProxyData {
    fn drop(&mut self) {
        heap::let_go_of(std::mem::replace(&mut self.target, JsValue::Undefined));
        heap::let_go_of(std::mem::replace(&mut self.handler, JsValue::Undefined));
    }
}

/// What a formatter of `Intl` is counted with against a run's memory. What a language writes is
/// shared by all of them.
const FORMATTER_BYTES: usize = 8 * 1024;

/// What `new Intl.DateTimeFormat(…)` and its like give.
#[derive(Debug)]
pub struct IntlObject {
    /// The name of its constructor: "DateTimeFormat".
    pub service: &'static str,
    /// What does its work.
    pub formatter: ou_intl::Formatter,
    _charged: Charged,
}

impl IntlObject {
    /// The object that `service` made, counted against this thread's run.
    pub fn new(service: &'static str, formatter: ou_intl::Formatter) -> Self {
        Self {
            service,
            formatter,
            _charged: Charged::new(FORMATTER_BYTES),
        }
    }
}

/// The value of a name in a scope.
#[derive(Debug, Clone)]
pub struct Binding {
    value: JsValue,
    /// Declared with `const`: reassignment throws `TypeError`.
    is_const: bool,
}

/// Shared mutable lexical environment frame used by closures and scopes.
#[derive(Debug)]
pub struct EnvFrame {
    /// Bindings declared in this lexical scope.
    pub vars: Named<Binding>,
    /// Optional enclosing scope.
    pub parent: Option<Arc<Mutex<EnvFrame>>>,
    /// `true` for the top-level script scope and function body scopes (`var` target).
    pub is_function_scope: bool,
    /// Bytes charged for the frame and its bindings (their values' payloads are
    /// tracked by the values).
    charged: usize,
}

impl Drop for EnvFrame {
    fn drop(&mut self) {
        heap::release(self.charged);
        self.let_go_of_bindings();
    }
}

impl Default for EnvFrame {
    fn default() -> Self {
        Self::new(None, false)
    }
}

impl EnvFrame {
    /// Bytes a frame takes without a binding.
    const BYTES: usize = heap::block_of::<Mutex<Self>>() + heap::NOTED_BYTES;

    fn new(parent: Option<Arc<Mutex<Self>>>, is_function_scope: bool) -> Self {
        heap::charge(Self::BYTES);
        Self {
            vars: Named::default(),
            parent,
            is_function_scope,
            charged: Self::BYTES,
        }
    }

    /// Creates a top-level root function scope frame.
    pub fn root() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self::new(None, true)))
    }

    /// Creates a block-scoped child frame pointing to `parent`.
    pub fn child(parent: Arc<Mutex<Self>>) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self::new(Some(parent), false)))
    }

    /// Creates a function-scoped child frame pointing to `parent`.
    pub fn function_child(parent: Arc<Mutex<Self>>) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self::new(Some(parent), true)))
    }

    /// Lets go of the values of its bindings.
    pub fn let_go_of_bindings(&mut self) {
        let bindings = std::mem::take(&mut self.vars);
        if bindings
            .values()
            .any(|binding| binding.value.may_hold_a_cell())
        {
            let values = bindings.into_values().map(|binding| binding.value);
            heap::let_go_of_values(values.filter(JsValue::may_hold_a_cell).collect());
        }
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
        frame.lock().bind(name, value, false);
        Ok(())
    }

    /// Declares a `const` variable in the current frame; reassignment throws `TypeError`.
    pub fn define_const(
        frame: &Arc<Mutex<Self>>,
        name: String,
        value: JsValue,
    ) -> Result<(), SandboxError> {
        check_nesting(&value)?;
        frame.lock().bind(name, value, true);
        Ok(())
    }

    /// Returns `true` if the nearest binding of `name` along the lexical scope chain is `const`.
    pub fn is_const(frame: &Arc<Mutex<Self>>, name: &str) -> bool {
        let mut cursor = Some(Arc::clone(frame));
        while let Some(current) = cursor {
            let guard = current.lock();
            if let Some(binding) = guard.vars.get(name) {
                return binding.is_const;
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
        if hoisting_only && guard.vars.contains(&name) {
            return Ok(());
        }
        guard.bind(name, value, false);
        Ok(())
    }

    /// A frame with `frame`'s parent and a copy of its bindings.
    pub fn copy_of(frame: &Arc<Mutex<Self>>) -> Arc<Mutex<Self>> {
        let source = frame.lock();
        let mut copy = Self::new(source.parent.clone(), source.is_function_scope);
        copy.vars.make_room(source.vars.len());
        for (name, binding) in source.vars.iter() {
            copy.vars.add(name.clone(), binding.clone());
        }
        copy.charge_bindings();
        Arc::new(Mutex::new(copy))
    }

    fn bind(&mut self, name: String, value: JsValue, is_const: bool) {
        let binding = Binding { value, is_const };
        if self.vars.insert(&name, binding).is_none() {
            self.charge_bindings();
        }
    }

    /// Makes room for so many `names`, which are bound next.
    pub fn make_room(&mut self, names: usize) {
        self.vars.make_room(names);
        self.charge_bindings();
    }

    /// Charges what its bindings take more than when this was done last.
    fn charge_bindings(&mut self) {
        let bytes = Self::BYTES.saturating_add(self.vars.bytes());
        heap::charge(bytes.saturating_sub(self.charged));
        self.charged = self.charged.max(bytes);
    }

    /// Looks up a variable along the lexical scope chain.
    pub fn get(frame: &Arc<Mutex<Self>>, name: &str) -> Option<JsValue> {
        let mut cursor = Some(Arc::clone(frame));
        while let Some(current) = cursor {
            let guard = current.lock();
            if let Some(binding) = guard.vars.get(name) {
                return Some(binding.value.clone());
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
                if let Some(binding) = guard.vars.get_mut(name) {
                    return change(Some(&mut binding.value));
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
                if let Some(binding) = guard.vars.get_mut(name) {
                    if binding.is_const {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: Assignment to constant variable.".to_string(),
                        ));
                    }
                    binding.value = value;
                    return Ok(());
                }
                guard.parent.clone()
            };
            cursor = next;
        }
        let root = Self::root_scope(frame);
        root.lock().bind(name.to_string(), value, false);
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

/// Appends `text` to `out` unless `out` would pass `room` bytes or the
/// script's time is over. Then its next step fails as well, so whoever cannot
/// fail itself may go on with what there is.
pub(crate) fn push_within(out: &mut String, text: &str, room: usize) -> Result<(), SandboxError> {
    clock::read(text.len())?;
    let needed = out.len().saturating_add(text.len());
    if needed > room || !heap::may_write(needed) {
        return Err(heap::out_of_room(needed));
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
    pub methods: Named<Arc<JsFunction>>,
    /// Instance getters.
    pub getters: Named<Arc<JsFunction>>,
    /// Instance setters.
    pub setters: Named<Arc<JsFunction>>,
    /// Static properties/methods/getters/setters stored on a shared object cell.
    pub static_obj: SharedCell<JsObjectData>,
    /// Instance fields evaluated on construction.
    pub instance_fields: Vec<Arc<ClassField>>,
    /// Closure where the class was declared (used to evaluate field initializers).
    pub closure: Arc<Mutex<EnvFrame>>,
    /// The class as it is written, for `String(MyClass)`.
    pub text: SourceText,
    /// How many classes it goes back to its first ancestor.
    pub levels: usize,
    /// What the class and the names in it cost, beside its functions.
    pub charged: Charged,
}

impl Drop for JsClass {
    fn drop(&mut self) {
        let_go_of_class(self.super_class.take());
    }
}

/// Lets go of the class another one extends.
fn let_go_of_class(class: Option<SuperClass>) {
    if let Some(SuperClass::User(class)) = class {
        heap::let_go_of(JsValue::Class(class));
    }
}

impl JsClass {
    /// How many classes a class that extends `super_class` goes back to its
    /// first ancestor. Its methods are looked for in each of them, so there
    /// are no more than a value has levels.
    pub fn levels_with(super_class: Option<&SuperClass>) -> Result<usize, SandboxError> {
        let levels = match super_class {
            Some(SuperClass::User(parent)) => parent.levels + 1,
            _ => 1,
        };
        if levels > MAX_VALUE_DEPTH {
            return Err(nesting_too_deep());
        }
        Ok(levels)
    }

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
#[derive(Debug)]
pub struct JsFunction {
    /// Optional function name (`fn.name`).
    pub name: Option<String>,
    /// The function itself, for an expression that has a name: its own code knows it by that.
    pub me: Option<Weak<JsFunction>>,
    /// The first function that `bind` made this one of, which lives as long as this one.
    pub bound_from: Option<Arc<JsFunction>>,
    /// Its parameters and its body, shared by every copy of the function.
    pub code: Arc<FunctionCode>,
    /// Captured lexical closure environment.
    pub closure: Arc<Mutex<EnvFrame>>,
    /// `true` for arrow functions (lexical `this`, cannot be called with `new`).
    pub is_arrow: bool,
    /// `true` for `async function` / `async (...) => ...`.
    pub is_async: bool,
    /// `true` for generator functions (`function*`).
    pub is_generator: bool,
    /// Bound `this` from `fn.bind(thisArg, ...)`.
    pub bound_this: Option<JsValue>,
    /// Bound leading arguments from `fn.bind(thisArg, ...args)`.
    pub bound_args: Vec<JsValue>,
    /// Superclass context for class methods/constructors using `super`.
    pub super_class: Option<SuperClass>,
    /// Optional constructor `.prototype` object (for ES5 `function Foo() {}` + `instanceof`).
    pub prototype_obj: Option<SharedCell<JsObjectData>>,
    /// Lazily allocated custom own properties set on this function (`fn.prop = x`).
    pub props: OnceLock<SharedCell<JsObjectData>>,
    /// What the function costs beside the scope it closes over.
    pub charged: Charged,
}

impl Drop for JsFunction {
    fn drop(&mut self) {
        if let Some(value) = self.bound_this.take() {
            heap::let_go_of(value);
        }
        heap::let_go_of_values(std::mem::take(&mut self.bound_args));
        let_go_of_class(self.super_class.take());
    }
}

impl JsFunction {
    /// Charges what a function costs that has `bytes` of its own (its name,
    /// the arguments it is bound to).
    pub fn charge(bytes: usize) -> Charged {
        Charged::new(heap::block_of::<Self>().saturating_add(heap::allocated(bytes)))
    }

    /// A function of the engine's own, written in JavaScript.
    pub fn of_the_engine(
        name: &str,
        code: Arc<FunctionCode>,
        closure: Arc<Mutex<EnvFrame>>,
    ) -> Self {
        Self {
            name: Some(name.to_string()),
            me: None,
            bound_from: None,
            code,
            closure,
            is_arrow: false,
            is_async: false,
            is_generator: false,
            bound_this: None,
            bound_args: Vec::new(),
            super_class: None,
            prototype_obj: None,
            props: OnceLock::new(),
            charged: Self::charge(name.len()),
        }
    }

    /// The function as it is written, or that it is the engine's own or a bound one.
    pub fn text(&self) -> String {
        let text = self.code.text.as_str();
        let name = match (&self.bound_this, &self.name) {
            (Some(_), _) => "",
            _ if !text.is_empty() => return text.to_string(),
            (None, name) => name.as_deref().unwrap_or_default(),
        };
        format!("function {name}() {{ [native code] }}")
    }

    /// This function as a value of the script.
    pub fn into_value(self) -> JsValue {
        JsValue::Function(Arc::new(self))
    }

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

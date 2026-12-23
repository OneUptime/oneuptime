use super::*;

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
    /// ES6 `Map` instance (insertion-ordered key-value pairs, tracked & cycle-broken).
    Map(MapCell),
    /// ES6 `Set` instance (insertion-ordered unique values, tracked & cycle-broken).
    Set(SetCell),
    /// ES6 `WeakMap` instance (tracked & cycle-broken).
    WeakMap(MapCell),
    /// ES6 `WeakSet` instance (tracked & cycle-broken).
    WeakSet(SetCell),
    /// ES6 `ArrayBuffer` instance (tracked in `MemoryTracker`).
    ArrayBuffer(ArrayBufferCell),
    /// ES6 `TypedArray` view over an `ArrayBuffer`.
    TypedArray(Arc<TypedArrayData>),
    /// ES6 `DataView` over an `ArrayBuffer`.
    DataView(Arc<DataViewData>),
    /// ES6 `Proxy` instance.
    Proxy(Arc<ProxyData>),
    /// What a built-in value's `entries()`, `keys()`, `values()` or `matchAll()` gives.
    Iterator(Arc<Mutex<ListIterator>>),
    /// What calling a `function*` gives.
    Generator(Arc<Generator>),
    /// What calling an `async function*` gives.
    AsyncGenerator(Arc<AsyncGenerator>),
    /// `Intl.DateTimeFormat` or `Intl.NumberFormat` instance.
    IntlFormat(Arc<IntlFormatter>),
    /// Built-in global function (`setTimeout`, `clearTimeout`, `sleep`, `parseInt`, etc.).
    BuiltinFn(Builtin),
    /// Bound `resolve` function for `new Promise((resolve, reject) => ...)`.
    PromiseResolve(Arc<Resolver>),
    /// Bound `reject` function for `new Promise((resolve, reject) => ...)`.
    PromiseReject(Arc<Resolver>),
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
    pub fn printed(&self) -> String {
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
            Self::Iterator(iterator) => format!("[object {}]", iterator.lock().tag),
            Self::Generator(_) => "[object Generator]".to_string(),
            Self::AsyncGenerator(_) => "[object AsyncGenerator]".to_string(),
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
    Promise(Arc<JsPromise>),
    /// Native host capability or method
    Native(NativeHandle),
}

impl JsValue {
    /// A mutable `Date` instance holding `ms` milliseconds since 1970 UTC.
    pub fn date(ms: f64) -> Self {
        Self::Native(NativeHandle::Date(Arc::new(Mutex::new(ms))))
    }

    /// Whether letting go of this value may let go of other values with it
    /// (see `heap::let_go`).
    pub fn may_hold_a_cell(&self) -> bool {
        matches!(
            self,
            Self::Array(_)
                | Self::Object(_)
                | Self::Function(_)
                | Self::Class(_)
                | Self::Promise(_)
                | Self::Native(
                    NativeHandle::Map(_)
                        | NativeHandle::Set(_)
                        | NativeHandle::WeakMap(_)
                        | NativeHandle::WeakSet(_)
                        | NativeHandle::Proxy(_)
                        | NativeHandle::Iterator(_)
                        | NativeHandle::Generator(_)
                        | NativeHandle::AsyncGenerator(_)
                        | NativeHandle::PromiseResolve(_)
                        | NativeHandle::PromiseReject(_)
                        | NativeHandle::NativeMethod(_)
                        | NativeHandle::ValueMethod(_)
                        | NativeHandle::Axios(_)
                )
        )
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
            Self::Array(_) | Self::Bytes(_) | Self::Object(_) => {
                let mut out = String::new();
                if let Err(needed) = self.write_js_string(&mut out, heap::room()) {
                    heap::exceed(needed);
                }
                out
            }
            other => other.single_text(),
        }
    }

    /// [`Self::to_js_string`] written into `out`, which may grow to `room`
    /// bytes: `Err` with the bytes the text needs once it would pass them,
    /// `out` then holding as much of it as fit.
    pub fn write_js_string(&self, out: &mut String, room: usize) -> Result<(), usize> {
        /// An array or an error whose parts are being written.
        struct Open {
            addr: usize,
            parts: std::vec::IntoIter<JsValue>,
            separator: &'static str,
            is_first: bool,
        }

        // Lists in lists go as deep as the script made them, deeper than a
        // stack could follow.
        let mut open: Vec<Open> = Vec::new();
        let mut inside = HashSet::new();
        let mut next = Some(self.clone());
        loop {
            if let Some(value) = next.take() {
                match value.text_parts() {
                    // An array inside itself has no text there.
                    Some((addr, parts, separator)) if inside.insert(addr) => open.push(Open {
                        addr,
                        parts: parts.into_iter(),
                        separator,
                        is_first: true,
                    }),
                    Some(_) => {}
                    None => value.write_single_text(out, room)?,
                }
            }
            let Some(list) = open.last_mut() else {
                return Ok(());
            };
            match list.parts.next() {
                Some(part) => {
                    if !std::mem::take(&mut list.is_first) {
                        push_within(out, list.separator, room)?;
                    }
                    next = Some(part).filter(|part| !matches!(part, Self::Null | Self::Undefined));
                }
                None => {
                    inside.remove(&list.addr);
                    open.pop();
                }
            }
        }
    }

    /// The parts that make up the text of an array or an error, with what is
    /// written between them and the address of the value.
    fn text_parts(&self) -> Option<(usize, Vec<Self>, &'static str)> {
        match self {
            Self::Array(cell) => Some((cell.addr(), cell.snapshot(), ",")),
            Self::Object(cell) => {
                let kind = cell.find_in_chain(|object| match &object.proto {
                    ObjectProto::Error(kind) => Some(*kind),
                    ObjectProto::Class(class) => class.inherited_error_name(),
                    _ => None,
                })?;
                let part = |name: &str| match cell.find_in_chain(|object| object.get(name).cloned())
                {
                    None | Some(Self::Undefined) => None,
                    Some(Self::Null) => Some(Self::string("null")),
                    part => part,
                };
                let name = part("name").unwrap_or_else(|| Self::string(kind));
                let mut parts = vec![name];
                parts.extend(part("message"));
                parts.retain(|part| !matches!(part, Self::String(text) if text.is_empty()));
                Some((cell.addr(), parts, ": "))
            }
            _ => None,
        }
    }

    fn write_single_text(&self, out: &mut String, room: usize) -> Result<(), usize> {
        match self {
            Self::String(text) => push_within(out, text, room),
            Self::Bytes(bytes) => {
                for (index, byte) in bytes.iter().enumerate() {
                    if index > 0 {
                        push_within(out, ",", room)?;
                    }
                    push_within(out, &byte.to_string(), room)?;
                }
                Ok(())
            }
            other => push_within(out, &other.single_text(), room),
        }
    }

    /// The text of a value that no other values are part of.
    fn single_text(&self) -> String {
        match self {
            Self::Undefined => "undefined".to_string(),
            Self::Null => "null".to_string(),
            Self::Bool(b) => b.to_string(),
            Self::Number(n) => number_to_js_string(*n),
            Self::BigInt(b) => b.to_string(),
            Self::Symbol(sym) => sym.display(),
            Self::String(s) => s.to_string(),
            Self::Bytes(_) | Self::Array(_) => self.to_js_string(),
            Self::Object(_) => "[object Object]".to_string(),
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
            Self::Null => "null".to_string(),
            object if object.type_of() == "object" => {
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
            Self::Native(NativeHandle::Iterator(i)) => Some(Arc::as_ptr(i) as usize),
            Self::Native(NativeHandle::Generator(g)) => Some(Arc::as_ptr(g) as usize),
            Self::Native(NativeHandle::AsyncGenerator(g)) => Some(Arc::as_ptr(g) as usize),
            Self::Native(NativeHandle::PromiseResolve(p) | NativeHandle::PromiseReject(p)) => {
                Some(Arc::as_ptr(p) as usize)
            }
            Self::Native(NativeHandle::Hash(h)) => Some(Arc::as_ptr(h) as usize),
            Self::Native(NativeHandle::IntlFormat(f)) => Some(Arc::as_ptr(f) as usize),
            Self::Native(NativeHandle::Axios(Some(a))) => Some(Arc::as_ptr(a) as usize),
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

    pub(super) fn nesting_up_to(&self, limit: usize, visited: &mut Vec<usize>) -> usize {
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
    pub(super) fn function_path_inner(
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

    pub(super) fn may_hold_a_function(&self) -> bool {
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
pub(super) struct JsonCopy<'a> {
    pub(super) memory: &'a MemoryTracker,
    pub(super) taken: usize,
    pub(super) visited: Vec<usize>,
}

impl JsonCopy<'_> {
    /// Charges `bytes` more of the copy, failing once it would take the run
    /// past its memory.
    pub(super) fn take(&mut self, bytes: usize) -> Result<(), SandboxError> {
        self.taken = self.taken.saturating_add(bytes);
        self.memory.ensure_room(self.taken)
    }

    /// Enters the array or object at `addr`, `depth` levels down.
    pub(super) fn enter(&mut self, addr: usize, depth: usize) -> Result<(), SandboxError> {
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

    pub(super) fn copy(
        &mut self,
        value: &JsValue,
        depth: usize,
    ) -> Result<Option<Value>, SandboxError> {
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

pub(super) fn native_strict_eq(a: &NativeHandle, b: &NativeHandle) -> bool {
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
        (NativeHandle::Iterator(x), NativeHandle::Iterator(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::Generator(x), NativeHandle::Generator(y)) => Arc::ptr_eq(x, y),
        (NativeHandle::AsyncGenerator(x), NativeHandle::AsyncGenerator(y)) => Arc::ptr_eq(x, y),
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

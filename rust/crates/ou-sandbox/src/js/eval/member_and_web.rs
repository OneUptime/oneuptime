//! Native handle member resolution, error/descriptor/BigInt helpers, `Intl`, `URL`, and `TextEncoder`/`TextDecoder`.

use super::*;
use std::sync::LazyLock;

/// A function of the engine's own, written in JavaScript: read once, for all scripts.
struct EngineFunction {
    name: &'static str,
    code: Arc<FunctionCode>,
}

impl EngineFunction {
    fn new(name: &'static str, params: &str, body: &str) -> Self {
        let code = parse_engine_function(params, body, false);
        Self {
            name,
            code: Arc::new(code.unwrap_or_default()),
        }
    }

    /// The function over the variables of `closure`.
    fn over(&self, closure: &Arc<Mutex<EnvFrame>>) -> JsValue {
        JsFunction::of_the_engine(self.name, Arc::clone(&self.code), Arc::clone(closure))
            .into_value()
    }
}

/// The methods of a `URLSearchParams`, over its `__pairs`.
static SEARCH_PARAMS_METHODS: LazyLock<[EngineFunction; 10]> = LazyLock::new(|| {
    [
        EngineFunction::new(
            "get",
            "k",
            "const ks = String(k); for (let i = 0; i < __pairs.length; i++) { if (__pairs[i][0] === ks) return __pairs[i][1]; } return null;",
        ),
        EngineFunction::new(
            "getAll",
            "k",
            "const ks = String(k); const r = []; for (let i = 0; i < __pairs.length; i++) { if (__pairs[i][0] === ks) r.push(__pairs[i][1]); } return r;",
        ),
        EngineFunction::new(
            "has",
            "k",
            "const ks = String(k); for (let i = 0; i < __pairs.length; i++) { if (__pairs[i][0] === ks) return true; } return false;",
        ),
        EngineFunction::new("append", "k, v", "__pairs.push([String(k), String(v)]);"),
        EngineFunction::new(
            "set",
            "k, v",
            "const ks = String(k); let seen = false; for (let i = 0; i < __pairs.length; i++) { if (__pairs[i][0] === ks) { if (!seen) { __pairs[i][1] = String(v); seen = true; } else { __pairs.splice(i, 1); i--; } } } if (!seen) __pairs.push([ks, String(v)]);",
        ),
        EngineFunction::new(
            "delete",
            "k",
            "const ks = String(k); for (let i = __pairs.length - 1; i >= 0; i--) { if (__pairs[i][0] === ks) __pairs.splice(i, 1); }",
        ),
        EngineFunction::new("entries", "", "return __pairs.map(p => [p[0], p[1]]);"),
        EngineFunction::new("keys", "", "return __pairs.map(p => p[0]);"),
        EngineFunction::new("values", "", "return __pairs.map(p => p[1]);"),
        EngineFunction::new(
            "toString",
            "",
            "return __pairs.map(p => encodeURIComponent(p[0]).replace(/%20/g, '+') + '=' + encodeURIComponent(p[1]).replace(/%20/g, '+')).join('&');",
        ),
    ]
});

/// `TextEncoder.prototype.encode`.
static ENCODE: LazyLock<EngineFunction> = LazyLock::new(|| {
    EngineFunction::new(
        "encode",
        "input = ''",
        "return Buffer.from(String(input), 'utf8');",
    )
});

/// `TextDecoder.prototype.decode`.
static DECODE: LazyLock<EngineFunction> = LazyLock::new(|| {
    EngineFunction::new(
        "decode",
        "input",
        "if (!input) return ''; return Buffer.decode(input, __enc);",
    )
});

pub(super) fn native_member(handle: &NativeHandle, name: &str) -> JsValue {
    if let Some(value) = native_member_special_property(handle, name) {
        return value;
    }
    if let NativeHandle::Prototype(proto) = handle {
        return native_member_prototype(handle, *proto, name);
    }
    if is_iterator_method(handle, name) {
        return JsValue::Native(NativeHandle::method(handle.clone(), name));
    }
    native_member_methods(handle, name)
}

fn native_member_special_property(handle: &NativeHandle, name: &str) -> Option<JsValue> {
    // `.constructor` on functions/namespaces/objects returns the local sandbox constructor.
    if name == "constructor" {
        return Some(match handle {
            NativeHandle::Axios(_)
            | NativeHandle::ObjectNs
            | NativeHandle::ArrayNs
            | NativeHandle::PromiseNs
            | NativeHandle::DateNs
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
            | NativeHandle::BuiltinFn(_)
            | NativeHandle::NativeMethod(_)
            | NativeHandle::ValueMethod(_)
            | NativeHandle::PromiseResolve(_)
            | NativeHandle::PromiseReject(_) => JsValue::Native(NativeHandle::FunctionNs),
            NativeHandle::Date(_) => JsValue::Native(NativeHandle::DateNs),
            NativeHandle::Map(_) => JsValue::Native(NativeHandle::MapNs),
            NativeHandle::Set(_) => JsValue::Native(NativeHandle::SetNs),
            NativeHandle::WeakMap(_) => JsValue::Native(NativeHandle::WeakMapNs),
            NativeHandle::WeakSet(_) => JsValue::Native(NativeHandle::WeakSetNs),
            NativeHandle::ArrayBuffer(_) => JsValue::Native(NativeHandle::ArrayBufferNs),
            NativeHandle::TypedArray(ta) => JsValue::Native(NativeHandle::TypedArrayNs(ta.kind)),
            NativeHandle::DataView(_) => JsValue::Native(NativeHandle::DataViewNs),
            _ => JsValue::Native(NativeHandle::ObjectNs),
        });
    }
    if name == "prototype" {
        return Some(match handle {
            NativeHandle::ObjectNs => {
                JsValue::Native(NativeHandle::Prototype(BuiltinProto::Object))
            }
            NativeHandle::ArrayNs => JsValue::Native(NativeHandle::Prototype(BuiltinProto::Array)),
            NativeHandle::FunctionNs => {
                JsValue::Native(NativeHandle::Prototype(BuiltinProto::Function))
            }
            NativeHandle::PromiseNs => {
                JsValue::Native(NativeHandle::Prototype(BuiltinProto::Promise))
            }
            NativeHandle::DateNs => JsValue::Native(NativeHandle::Prototype(BuiltinProto::Date)),
            NativeHandle::RegExpNs => {
                JsValue::Native(NativeHandle::Prototype(BuiltinProto::RegExp))
            }
            NativeHandle::MapNs => JsValue::Native(NativeHandle::Prototype(BuiltinProto::Map)),
            NativeHandle::SetNs => JsValue::Native(NativeHandle::Prototype(BuiltinProto::Set)),
            NativeHandle::SymbolNs => {
                JsValue::Native(NativeHandle::Prototype(BuiltinProto::Symbol))
            }
            NativeHandle::BigIntNs => {
                JsValue::Native(NativeHandle::Prototype(BuiltinProto::BigInt))
            }
            NativeHandle::BuiltinFn(Builtin::String) => {
                JsValue::Native(NativeHandle::Prototype(BuiltinProto::String))
            }
            NativeHandle::BuiltinFn(Builtin::Number) => {
                JsValue::Native(NativeHandle::Prototype(BuiltinProto::Number))
            }
            NativeHandle::BuiltinFn(Builtin::Boolean) => {
                JsValue::Native(NativeHandle::Prototype(BuiltinProto::Boolean))
            }
            NativeHandle::BuiltinFn(Builtin::Error(err_name)) => {
                JsValue::Native(NativeHandle::Prototype(BuiltinProto::Error(err_name)))
            }
            _ => JsValue::Undefined,
        });
    }
    if let NativeHandle::GlobalThis(weak) = handle {
        return Some(
            weak.upgrade()
                .and_then(|root| {
                    (name != "this")
                        .then(|| EnvFrame::get(&root, name))
                        .flatten()
                })
                .unwrap_or(JsValue::Undefined),
        );
    }
    // Well-known Symbol properties (`Symbol.iterator`, `Symbol.toStringTag`, etc.)
    if let NativeHandle::SymbolNs = handle {
        if let Some(symbol) = JsSymbol::well_known(name) {
            return Some(JsValue::Symbol(symbol));
        }
    }
    // Value properties on native instances
    match handle {
        NativeHandle::Map(m) if name == "size" => {
            return Some(JsValue::Number(m.lock().size() as f64));
        }
        NativeHandle::Set(s) if name == "size" => {
            return Some(JsValue::Number(s.lock().size() as f64));
        }
        NativeHandle::ArrayBuffer(b) if name == "byteLength" => {
            return Some(JsValue::Number(b.lock().len() as f64));
        }
        NativeHandle::TypedArrayNs(kind) if name == "BYTES_PER_ELEMENT" => {
            return Some(JsValue::Number(kind.bytes_per_element() as f64));
        }
        NativeHandle::TypedArray(ta) => match name {
            "length" => return Some(JsValue::Number(ta.length as f64)),
            "byteLength" => {
                return Some(JsValue::Number(
                    (ta.length * ta.kind.bytes_per_element()) as f64,
                ));
            }
            "byteOffset" => return Some(JsValue::Number(ta.byte_offset as f64)),
            "BYTES_PER_ELEMENT" => {
                return Some(JsValue::Number(ta.kind.bytes_per_element() as f64));
            }
            "buffer" => {
                return Some(JsValue::Native(NativeHandle::ArrayBuffer(Arc::clone(
                    &ta.buffer,
                ))));
            }
            _ => {}
        },
        NativeHandle::DataView(dv) => match name {
            "byteLength" => return Some(JsValue::Number(dv.byte_length as f64)),
            "byteOffset" => return Some(JsValue::Number(dv.byte_offset as f64)),
            "buffer" => {
                return Some(JsValue::Native(NativeHandle::ArrayBuffer(Arc::clone(
                    &dv.buffer,
                ))));
            }
            _ => {}
        },
        _ => {}
    }
    None
}

fn native_member_prototype(handle: &NativeHandle, proto: BuiltinProto, name: &str) -> JsValue {
    let proto_methods: &[&str] = match proto {
        BuiltinProto::Object => &[
            "hasOwnProperty",
            "toString",
            "valueOf",
            "propertyIsEnumerable",
            "isPrototypeOf",
        ],
        BuiltinProto::Array => &[
            "push",
            "pop",
            "shift",
            "unshift",
            "reverse",
            "toReversed",
            "splice",
            "toSpliced",
            "with",
            "copyWithin",
            "entries",
            "keys",
            "values",
            "fill",
            "sort",
            "toSorted",
            "at",
            "toString",
            "join",
            "includes",
            "indexOf",
            "lastIndexOf",
            "slice",
            "concat",
            "flat",
            "flatMap",
            "map",
            "filter",
            "reduce",
            "reduceRight",
            "find",
            "findIndex",
            "findLast",
            "findLastIndex",
            "some",
            "every",
            "forEach",
        ],
        BuiltinProto::String => &[
            "trim",
            "trimStart",
            "trimEnd",
            "toLowerCase",
            "toUpperCase",
            "toString",
            "valueOf",
            "charAt",
            "charCodeAt",
            "codePointAt",
            "at",
            "includes",
            "indexOf",
            "lastIndexOf",
            "startsWith",
            "endsWith",
            "padStart",
            "padEnd",
            "match",
            "matchAll",
            "search",
            "split",
            "replace",
            "replaceAll",
            "repeat",
            "slice",
            "substring",
            "substr",
            "concat",
            "localeCompare",
            "normalize",
        ],
        BuiltinProto::Function => &["call", "apply", "bind", "toString"],
        BuiltinProto::Promise => &["then", "catch", "finally"],
        BuiltinProto::Number => &[
            "toString",
            "toFixed",
            "toExponential",
            "toPrecision",
            "toLocaleString",
            "valueOf",
        ],
        BuiltinProto::Date => &DATE_METHODS,
        BuiltinProto::RegExp => &["test", "exec", "toString"],
        BuiltinProto::Map => &[
            "get", "set", "has", "delete", "clear", "keys", "values", "entries", "forEach",
        ],
        BuiltinProto::Set => &[
            "add", "has", "delete", "clear", "keys", "values", "entries", "forEach",
        ],
        BuiltinProto::Boolean | BuiltinProto::Symbol | BuiltinProto::BigInt => {
            &["toString", "valueOf"]
        }
        BuiltinProto::Error(_) => &["toString"],
    };
    if proto_methods.contains(&name) {
        return JsValue::Native(NativeHandle::value_method(
            JsValue::Native(handle.clone()),
            name,
        ));
    }
    JsValue::Undefined
}

fn native_member_methods(handle: &NativeHandle, name: &str) -> JsValue {
    let methods: &[&str] = match handle {
        NativeHandle::Console => &["log"],
        NativeHandle::OneUptime => &["captureMetric", "getTotpCode"],
        NativeHandle::Axios(_) => &AXIOS_MEMBERS,
        NativeHandle::Crypto => &[
            "createHash",
            "createHmac",
            "randomBytes",
            "randomUUID",
            "randomInt",
        ],
        NativeHandle::Hash(_) => &["update", "digest"],
        NativeHandle::RandomBytes(_) => &["toString"],
        NativeHandle::HttpModule { .. } => &["Agent"],
        NativeHandle::Json => &["parse", "stringify"],
        NativeHandle::Math => {
            let constant = match name {
                "PI" => std::f64::consts::PI,
                "E" => std::f64::consts::E,
                "LN2" => std::f64::consts::LN_2,
                "LN10" => std::f64::consts::LN_10,
                "LOG2E" => std::f64::consts::LOG2_E,
                "LOG10E" => std::f64::consts::LOG10_E,
                "SQRT1_2" => std::f64::consts::FRAC_1_SQRT_2,
                "SQRT2" => std::f64::consts::SQRT_2,
                _ => f64::NAN,
            };
            if !constant.is_nan() {
                return JsValue::Number(constant);
            }
            &[
                "abs", "floor", "ceil", "round", "trunc", "sqrt", "cbrt", "pow", "min", "max",
                "random", "log", "log2", "log10", "log1p", "exp", "expm1", "sin", "cos", "tan",
                "asin", "acos", "atan", "atan2", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh",
                "sign", "hypot", "fround", "imul", "clz32",
            ]
        }
        NativeHandle::BuiltinFn(Builtin::String) => &[
            "fromCharCode",
            "fromCodePoint",
            "raw",
            "call",
            "apply",
            "bind",
            "toString",
        ],
        NativeHandle::BuiltinFn(Builtin::Number) => {
            let constant = match name {
                "MAX_SAFE_INTEGER" => 9_007_199_254_740_991.0,
                "MIN_SAFE_INTEGER" => -9_007_199_254_740_991.0,
                "MAX_VALUE" => f64::MAX,
                "MIN_VALUE" => f64::from_bits(1),
                "EPSILON" => f64::EPSILON,
                "POSITIVE_INFINITY" => f64::INFINITY,
                "NEGATIVE_INFINITY" => f64::NEG_INFINITY,
                "NaN" => return JsValue::Number(f64::NAN),
                _ => f64::NAN,
            };
            if !constant.is_nan() {
                return JsValue::Number(constant);
            }
            &[
                "isNaN",
                "isFinite",
                "isInteger",
                "isSafeInteger",
                "parseInt",
                "parseFloat",
                "call",
                "apply",
                "bind",
                "toString",
            ]
        }
        NativeHandle::ObjectNs => &[
            "keys",
            "values",
            "entries",
            "getOwnPropertyNames",
            "getOwnPropertySymbols",
            "getOwnPropertyDescriptor",
            "getOwnPropertyDescriptors",
            "hasOwn",
            "assign",
            "fromEntries",
            "create",
            "getPrototypeOf",
            "setPrototypeOf",
            "defineProperty",
            "defineProperties",
            "freeze",
            "isFrozen",
            "seal",
            "isSealed",
            "preventExtensions",
            "isExtensible",
            "groupBy",
            "is",
        ],
        NativeHandle::ArrayNs => &["isArray", "from", "of"],
        NativeHandle::PromiseNs => &[
            "all",
            "allSettled",
            "race",
            "any",
            "resolve",
            "reject",
            "withResolvers",
            "try",
        ],
        NativeHandle::DateNs => &["now", "parse", "UTC"],
        NativeHandle::Date(_) => &DATE_METHODS,
        NativeHandle::Map(_) => &[
            "get", "set", "has", "delete", "clear", "keys", "values", "entries", "forEach",
        ],
        NativeHandle::Set(_) => &[
            "add",
            "has",
            "delete",
            "clear",
            "keys",
            "values",
            "entries",
            "forEach",
            "union",
            "intersection",
            "difference",
            "symmetricDifference",
            "isSubsetOf",
            "isSupersetOf",
            "isDisjointFrom",
        ],
        NativeHandle::WeakMap(_) => &["get", "set", "has", "delete"],
        NativeHandle::WeakSet(_) => &["add", "has", "delete"],
        NativeHandle::SymbolNs => &["for", "keyFor"],
        NativeHandle::BigIntNs => &["asIntN", "asUintN"],
        NativeHandle::ReflectNs => &[
            "get",
            "set",
            "has",
            "deleteProperty",
            "ownKeys",
            "apply",
            "construct",
            "getPrototypeOf",
            "setPrototypeOf",
            "defineProperty",
            "getOwnPropertyDescriptor",
            "isExtensible",
            "preventExtensions",
        ],
        NativeHandle::ProxyNs => &["revocable"],
        NativeHandle::IntlNs => &["DateTimeFormat", "NumberFormat"],
        NativeHandle::IntlFormat(_) => &["format", "resolvedOptions"],
        NativeHandle::ArrayBufferNs => &["isView"],
        NativeHandle::ArrayBuffer(_) => &["slice"],
        NativeHandle::TypedArrayNs(_) => &["from", "of"],
        NativeHandle::TypedArray(_) => &[
            "slice", "subarray", "set", "fill", "map", "filter", "reduce", "forEach", "indexOf",
            "includes", "join", "toString", "at", "keys", "values", "entries",
        ],
        NativeHandle::DataView(_) => &[
            "getInt8",
            "setInt8",
            "getUint8",
            "setUint8",
            "getInt16",
            "setInt16",
            "getUint16",
            "setUint16",
            "getInt32",
            "setInt32",
            "getUint32",
            "setUint32",
            "getFloat32",
            "setFloat32",
            "getFloat64",
            "setFloat64",
        ],
        NativeHandle::BufferNs => &[
            "from",
            "alloc",
            "allocUnsafe",
            "concat",
            "isBuffer",
            "byteLength",
        ],
        NativeHandle::NativeMethod(_)
        | NativeHandle::ValueMethod(_)
        | NativeHandle::BuiltinFn(_) => &["call", "apply", "bind", "toString"],
        NativeHandle::GlobalThis(_)
        | NativeHandle::RegExpNs
        | NativeHandle::FunctionNs
        | NativeHandle::MapNs
        | NativeHandle::SetNs
        | NativeHandle::WeakMapNs
        | NativeHandle::WeakSetNs
        | NativeHandle::DataViewNs
        | NativeHandle::UrlNs
        | NativeHandle::UrlSearchParamsNs
        | NativeHandle::TextEncoderNs
        | NativeHandle::TextDecoderNs
        | NativeHandle::Proxy(_)
        | NativeHandle::Prototype(_)
        | NativeHandle::PromiseResolve(_)
        | NativeHandle::PromiseReject(_)
        | NativeHandle::Iterator(_)
        | NativeHandle::Generator(_)
        | NativeHandle::AsyncGenerator(_) => &[],
    };
    if methods.contains(&name) {
        JsValue::Native(NativeHandle::method(handle.clone(), name))
    } else {
        JsValue::Undefined
    }
}

pub(super) const DATE_METHODS: [&str; 46] = [
    "getTime",
    "valueOf",
    "toISOString",
    "toJSON",
    "toString",
    "toDateString",
    "toTimeString",
    "toUTCString",
    "toGMTString",
    "toLocaleString",
    "toLocaleDateString",
    "toLocaleTimeString",
    "getTimezoneOffset",
    "getFullYear",
    "getUTCFullYear",
    "getYear",
    "getMonth",
    "getUTCMonth",
    "getDate",
    "getUTCDate",
    "getDay",
    "getUTCDay",
    "getHours",
    "getUTCHours",
    "getMinutes",
    "getUTCMinutes",
    "getSeconds",
    "getUTCSeconds",
    "getMilliseconds",
    "getUTCMilliseconds",
    "setTime",
    "setFullYear",
    "setUTCFullYear",
    "setYear",
    "setMonth",
    "setUTCMonth",
    "setDate",
    "setUTCDate",
    "setHours",
    "setUTCHours",
    "setMinutes",
    "setUTCMinutes",
    "setSeconds",
    "setUTCSeconds",
    "setMilliseconds",
    "setUTCMilliseconds",
];

pub(super) const AXIOS_MEMBERS: [&str; 10] = [
    "request",
    "get",
    "head",
    "options",
    "post",
    "put",
    "patch",
    "delete",
    "isAxiosError",
    "create",
];

pub(super) fn stack_exceeded() -> SandboxError {
    SandboxError::RuntimeError("RangeError: Maximum call stack size exceeded".to_string())
}

pub(super) fn spread_not_iterable() -> SandboxError {
    SandboxError::RuntimeError(
        "TypeError: Spread syntax requires ...iterable[Symbol.iterator] to be a function"
            .to_string(),
    )
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Callee<'a> {
    Method(&'a Expr, &'a str),
    Value(&'a Expr),
    Callback(&'a JsValue),
}

impl Callee<'_> {
    pub(super) fn not_a_function(self) -> SandboxError {
        match self {
            Self::Method(object, method) => {
                not_a_function(&format!("{}.{method}", source_text(object)))
            }
            Self::Value(callee) => not_a_function(&source_text(callee)),
            Self::Callback(value) => not_a_function(&typed_text(value)),
        }
    }
}

pub(super) fn not_a_function(callee: &str) -> SandboxError {
    SandboxError::RuntimeError(format!("TypeError: {callee} is not a function"))
}

/// How far into an expression an error names it. Each link of a chain
/// (`a.b.b`, `1 + 1 + 1`) is a level, and a script may be one long chain.
const MAX_NAMED_LEVELS: usize = 256;

pub(super) fn source_text(expr: &Expr) -> String {
    text_within(expr, MAX_NAMED_LEVELS)
}

fn text_within(expr: &Expr, levels: usize) -> String {
    let Some(below) = levels.checked_sub(1) else {
        return "(intermediate value)".to_string();
    };
    if let Some(number) = folded_within(expr, levels) {
        return JsValue::Number(number).to_js_string();
    }
    match expr {
        Expr::Ident(name) => name.clone(),
        Expr::This => "this".to_string(),
        Expr::Super => "super".to_string(),
        Expr::Member {
            object, property, ..
        } => format!("{}.{property}", text_within(object, below)),
        Expr::Index { object, index, .. } => match index.as_ref() {
            Expr::String(key) => format!("{}.{key}", text_within(object, below)),
            index => format!(
                "{}[{}]",
                text_within(object, below),
                text_within(index, below)
            ),
        },
        Expr::String(text) => format!("\"{text}\""),
        Expr::Bool(value) => value.to_string(),
        Expr::Null => "null".to_string(),
        Expr::Undefined => "undefined".to_string(),
        Expr::RegExp { pattern, flags } => format!("/{pattern}/{flags}"),
        Expr::Call { callee, .. } => format!("{}(...)", text_within(callee, below)),
        Expr::Object(entries) if entries.is_empty() => "{}".to_string(),
        Expr::Object(_) => "{(intermediate value)}".to_string(),
        Expr::Binary { op, left, right } => {
            let printed = format!(
                "({} {} {})",
                text_within(left, below),
                op.text(),
                text_within(right, below)
            );
            if op.negates() {
                format!("(!{printed})")
            } else {
                printed
            }
        }
        Expr::Unary { op, expr } => format!("({}{})", op.text(), text_within(expr, below)),
        Expr::Sequence(exprs) => format!(
            "({})",
            exprs
                .iter()
                .map(|expr| text_within(expr, below))
                .collect::<Vec<_>>()
                .join(" , ")
        ),
        Expr::Ternary { .. } => "(intermediate value)".repeat(3),
        Expr::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|item| match item {
                    ArrayItem::Hole => String::new(),
                    ArrayItem::Item(expr) => text_within(expr, below),
                    ArrayItem::Spread(expr) => format!("(...{})", text_within(expr, below)),
                })
                .collect::<Vec<_>>()
                .join(",")
        ),
        Expr::BigInt(n) => format!("{n}n"),
        Expr::NewTarget => "new.target".to_string(),
        _ => "(intermediate value)".to_string(),
    }
}

pub(super) fn folded_number(expr: &Expr) -> Option<f64> {
    folded_within(expr, MAX_NAMED_LEVELS)
}

fn folded_within(expr: &Expr, levels: usize) -> Option<f64> {
    let below = levels.checked_sub(1)?;
    match expr {
        Expr::Number(number) => Some(*number),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => folded_within(expr, below).map(|number| -number),
        Expr::Binary { op, left, right } => {
            let (left, right) = (folded_within(left, below)?, folded_within(right, below)?);
            match op {
                BinOp::Add => Some(left + right),
                BinOp::Sub => Some(left - right),
                BinOp::Mul => Some(left * right),
                BinOp::Div => Some(left / right),
                BinOp::Mod => Some(left % right),
                BinOp::Pow => Some(js_pow(left, right)),
                _ => None,
            }
        }
        _ => None,
    }
}

pub(super) fn new_error(name: &'static str, args: &[JsValue]) -> JsValue {
    if name == "AggregateError" {
        let errors = args
            .first()
            .cloned()
            .unwrap_or_else(|| JsValue::array(Vec::new()));
        let message = match args.get(1) {
            None | Some(JsValue::Undefined) => String::new(),
            Some(m) => m.to_js_string(),
        };
        let err = JsValue::error_instance("AggregateError", message);
        if let JsValue::Object(cell) = &err {
            cell.insert_non_enumerable("errors".to_string(), errors);
            if let Some(JsValue::Object(opt)) = args.get(2) {
                if let Some(cause) = opt.get("cause") {
                    cell.insert_non_enumerable("cause".to_string(), cause);
                }
            }
        }
        return err;
    }
    let message = match args.first() {
        None | Some(JsValue::Undefined) => String::new(),
        Some(message) => message.to_js_string(),
    };
    let err = JsValue::error_instance(name, message);
    if let (JsValue::Object(cell), Some(JsValue::Object(opt))) = (&err, args.get(1)) {
        if let Some(cause) = opt.get("cause") {
            cell.insert_non_enumerable("cause".to_string(), cause);
        }
    }
    err
}

pub(super) fn object_to_string_tag(val: &JsValue) -> String {
    match val {
        JsValue::Undefined => "[object Undefined]".to_string(),
        JsValue::Null => "[object Null]".to_string(),
        JsValue::Bool(_) => "[object Boolean]".to_string(),
        JsValue::Number(_) => "[object Number]".to_string(),
        JsValue::BigInt(_) => "[object BigInt]".to_string(),
        JsValue::Symbol(_) => "[object Symbol]".to_string(),
        JsValue::String(_) => "[object String]".to_string(),
        JsValue::Array(_) => "[object Array]".to_string(),
        JsValue::Bytes(_) => "[object Uint8Array]".to_string(),
        JsValue::Function(func) => match (func.is_async, func.is_generator) {
            (false, false) => "[object Function]".to_string(),
            (true, false) => "[object AsyncFunction]".to_string(),
            (false, true) => "[object GeneratorFunction]".to_string(),
            (true, true) => "[object AsyncGeneratorFunction]".to_string(),
        },
        JsValue::Class(_) => "[object Function]".to_string(),
        JsValue::RegExp(_) => "[object RegExp]".to_string(),
        JsValue::Promise(_) => "[object Promise]".to_string(),
        JsValue::Object(cell) => {
            let tag_key = JsSymbol::well_known_key("toStringTag");
            if let JsValue::String(tag) = read_object_property_sync(cell, &tag_key) {
                return format!("[object {}]", tag.as_str());
            }
            if matches!(cell.lock().proto, ObjectProto::Error(_)) {
                return "[object Error]".to_string();
            }
            "[object Object]".to_string()
        }
        JsValue::Native(NativeHandle::Date(_)) => "[object Date]".to_string(),
        JsValue::Native(NativeHandle::Map(_)) => "[object Map]".to_string(),
        JsValue::Native(NativeHandle::Set(_)) => "[object Set]".to_string(),
        JsValue::Native(NativeHandle::WeakMap(_)) => "[object WeakMap]".to_string(),
        JsValue::Native(NativeHandle::WeakSet(_)) => "[object WeakSet]".to_string(),
        JsValue::Native(NativeHandle::ArrayBuffer(_)) => "[object ArrayBuffer]".to_string(),
        JsValue::Native(NativeHandle::DataView(_)) => "[object DataView]".to_string(),
        JsValue::Native(NativeHandle::TypedArray(ta)) => format!("[object {}]", ta.kind.name()),
        JsValue::Native(
            handle @ (NativeHandle::Iterator(_)
            | NativeHandle::Generator(_)
            | NativeHandle::AsyncGenerator(_)),
        ) => handle.printed(),
        JsValue::Native(NativeHandle::Math) => "[object Math]".to_string(),
        JsValue::Native(NativeHandle::Json) => "[object JSON]".to_string(),
        JsValue::Native(_) => "[object Object]".to_string(),
    }
}

/// The names `for…in` goes through: an object's own, then the inherited ones
/// that no object before has.
pub(super) fn enumerable_keys_in_chain(cell: &SharedCell<JsObjectData>) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut seen: Option<HashSet<String>> = None;
    cell.find_in_chain(|object| {
        let mut own = object.enumerable_keys_cloned();
        own.retain(|key| !is_symbol_property_key(key));
        if keys.is_empty() {
            keys = own;
        } else {
            let seen = seen.get_or_insert_with(|| keys.iter().cloned().collect());
            keys.extend(own.into_iter().filter(|key| seen.insert(key.clone())));
        }
        None::<()>
    });
    keys
}

pub(super) fn value_has_to_json(val: &JsValue) -> bool {
    let mut seen = HashSet::new();
    value_has_to_json_inner(val, &mut seen, 0)
}

/// Each array and object is looked into once, however many places hold it
/// (`a = [a, a]`, again and again, has more paths than a walk of each could
/// follow), and none deeper than `MAX_VALUE_DEPTH`.
pub(super) fn value_has_to_json_inner(
    val: &JsValue,
    seen: &mut HashSet<usize>,
    depth: usize,
) -> bool {
    if depth >= MAX_VALUE_DEPTH {
        return false;
    }
    match val {
        JsValue::Object(cell) => {
            if !seen.insert(cell.addr()) {
                return false;
            }
            if has_property_in_chain(cell, "toJSON") {
                return true;
            }
            let vals = cell.lock().all_values_cloned();
            vals.iter()
                .any(|v| value_has_to_json_inner(v, seen, depth + 1))
        }
        JsValue::Array(cell) => {
            if !seen.insert(cell.addr()) {
                return false;
            }
            let items = cell.snapshot();
            items
                .iter()
                .any(|v| value_has_to_json_inner(v, seen, depth + 1))
        }
        _ => false,
    }
}

pub(super) fn build_property_descriptor(obj: &JsValue, key: &str) -> JsValue {
    match obj {
        JsValue::Object(cell) => {
            let guard = cell.lock();
            let getter = guard.own_getter(key);
            let setter = guard.own_setter(key);
            if getter.is_some() || setter.is_some() {
                let mut desc = JsObjectData::new();
                desc.insert(
                    "get".to_string(),
                    getter.map_or(JsValue::Undefined, JsValue::Function),
                );
                desc.insert(
                    "set".to_string(),
                    setter.map_or(JsValue::Undefined, JsValue::Function),
                );
                desc.insert("enumerable".to_string(), JsValue::Bool(true));
                desc.insert(
                    "configurable".to_string(),
                    JsValue::Bool(!guard.is_sealed()),
                );
                return JsValue::object_data(desc);
            }
            let Some(val) = guard.get(key).cloned() else {
                return JsValue::Undefined;
            };
            let enumerable = guard.is_enumerable(key).unwrap_or(true);
            let writable = !guard.frozen;
            let configurable = !guard.is_sealed();
            let mut desc = JsObjectData::new();
            desc.insert("value".to_string(), val);
            desc.insert("writable".to_string(), JsValue::Bool(writable));
            desc.insert("enumerable".to_string(), JsValue::Bool(enumerable));
            desc.insert("configurable".to_string(), JsValue::Bool(configurable));
            JsValue::object_data(desc)
        }
        JsValue::Array(cell) => {
            if key == "length" {
                let mut desc = JsObjectData::new();
                desc.insert("value".to_string(), JsValue::Number(cell.len() as f64));
                desc.insert("writable".to_string(), JsValue::Bool(true));
                desc.insert("enumerable".to_string(), JsValue::Bool(false));
                desc.insert("configurable".to_string(), JsValue::Bool(false));
                return JsValue::object_data(desc);
            }
            if let Some(i) = array_index(&JsValue::string(key)) {
                if let Some(val) = cell.lock().items.get(i).cloned() {
                    let mut desc = JsObjectData::new();
                    desc.insert("value".to_string(), val);
                    desc.insert("writable".to_string(), JsValue::Bool(true));
                    desc.insert("enumerable".to_string(), JsValue::Bool(true));
                    desc.insert("configurable".to_string(), JsValue::Bool(true));
                    return JsValue::object_data(desc);
                }
            }
            JsValue::Undefined
        }
        _ => JsValue::Undefined,
    }
}

pub(super) fn apply_property_descriptor(
    cell: &SharedCell<JsObjectData>,
    key: String,
    desc: JsValue,
) -> Result<(), SandboxError> {
    if let JsValue::Object(desc_cell) = desc {
        let enumerable = desc_cell.get("enumerable").is_some_and(|v| v.is_truthy());
        let getter = desc_cell.get("get");
        let setter = desc_cell.get("set");
        if matches!(getter, Some(JsValue::Function(_)))
            || matches!(setter, Some(JsValue::Function(_)))
        {
            let [getter, setter] = [getter, setter].map(|function| match function {
                Some(JsValue::Function(function)) => Some(function),
                _ => None,
            });
            cell.lock()
                .define_accessor(key, AccessorPair { getter, setter });
        } else {
            let val = desc_cell.get("value").unwrap_or(JsValue::Undefined);
            check_nesting_at(&val, 1)?;
            cell.lock().insert_with_enumerable(key, val, enumerable);
        }
    }
    Ok(())
}

pub(super) fn parse_bigint_arg(v: &JsValue) -> Result<i128, SandboxError> {
    match v {
        JsValue::BigInt(b) => Ok(**b),
        JsValue::Bool(b) => Ok(i128::from(*b)),
        JsValue::Number(n) => {
            if !n.is_finite() || n.fract() != 0.0 {
                return Err(SandboxError::RuntimeError(format!(
                    "RangeError: The number {} cannot be converted to a BigInt because it is not an integer",
                    v.to_js_string()
                )));
            }
            Ok(*n as i128)
        }
        JsValue::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return Ok(0);
            }
            let (neg, body) = match t.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, t.strip_prefix('+').unwrap_or(t)),
            };
            let parsed = if let Some(hex) =
                body.strip_prefix("0x").or_else(|| body.strip_prefix("0X"))
            {
                i128::from_str_radix(hex, 16)
            } else if let Some(bin) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B")) {
                i128::from_str_radix(bin, 2)
            } else if let Some(oct) = body.strip_prefix("0o").or_else(|| body.strip_prefix("0O")) {
                i128::from_str_radix(oct, 8)
            } else {
                body.parse::<i128>()
            };
            let val = parsed.map_err(|_| {
                SandboxError::RuntimeError(format!("SyntaxError: Cannot convert {t} to a BigInt"))
            })?;
            Ok(if neg { val.wrapping_neg() } else { val })
        }
        _ => Err(SandboxError::RuntimeError(format!(
            "TypeError: Cannot convert {} to a BigInt",
            v.to_js_string()
        ))),
    }
}

pub(super) fn format_bigint_radix(val: i128, radix: u32) -> String {
    if radix == 10 {
        return val.to_string();
    }
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if val == 0 {
        return "0".to_string();
    }
    let neg = val < 0;
    let mut mag = val.unsigned_abs();
    let base = u128::from(radix);
    let mut buf = Vec::new();
    while mag > 0 {
        buf.push(DIGITS[(mag % base) as usize]);
        mag /= base;
    }
    if neg {
        buf.push(b'-');
    }
    buf.reverse();
    String::from_utf8_lossy(&buf).into_owned()
}

pub(super) fn push_str_bounded(
    out: &mut String,
    chunk: &str,
    memory: &MemoryTracker,
) -> Result<(), SandboxError> {
    memory.ensure_room(out.len().saturating_add(chunk.len()))?;
    out.push_str(chunk);
    Ok(())
}

pub(super) fn append_string_replacement(
    out: &mut String,
    template: &str,
    input: &str,
    start: usize,
    end: usize,
    memory: &MemoryTracker,
) -> Result<(), SandboxError> {
    let bytes = template.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'$' => {
                    push_str_bounded(out, "$", memory)?;
                    i += 2;
                    continue;
                }
                b'&' => {
                    push_str_bounded(out, &input[start..end], memory)?;
                    i += 2;
                    continue;
                }
                b'`' => {
                    push_str_bounded(out, &input[..start], memory)?;
                    i += 2;
                    continue;
                }
                b'\'' => {
                    push_str_bounded(out, &input[end..], memory)?;
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        let ch = template[i..].chars().next().unwrap_or_default();
        let next = i + ch.len_utf8();
        push_str_bounded(out, &template[i..next], memory)?;
        i = next;
    }
    Ok(())
}

impl Evaluator {
    /// A formatter as `new Intl.DateTimeFormat(locale, options)` gives it. None if `Intl` has
    /// none of that name.
    pub(super) fn construct_intl_format(
        &self,
        name: &str,
        args: &[JsValue],
    ) -> Result<Option<JsValue>, SandboxError> {
        let locale = match args.first() {
            None | Some(JsValue::Undefined) => "en-US".to_string(),
            Some(locale) => locale.to_js_string(),
        };
        let formatter = match name {
            "DateTimeFormat" => self.build_intl_date_time_format(locale, args.get(1))?,
            "NumberFormat" => build_intl_number_format(locale, args.get(1)),
            _ => return Ok(None),
        };
        let formatter = NativeHandle::IntlFormat(Arc::new(formatter));
        Ok(Some(JsValue::Native(formatter)))
    }

    fn build_intl_date_time_format(
        &self,
        locale: String,
        opts: Option<&JsValue>,
    ) -> Result<IntlFormatter, SandboxError> {
        let mut charged = Charged::new(size_of::<IntlFormatter>().saturating_add(locale.len()));
        let mut time_zone = None;
        let mut date_style = None;
        let mut time_style = None;
        let mut options = BTreeMap::new();
        if let Some(JsValue::Object(cell)) = opts {
            // The text of a value can lead back to this object, so its lock is not kept.
            let entries = cell.lock().enumerable_entries_cloned();
            for (k, v) in entries {
                if matches!(v, JsValue::Undefined) {
                    continue;
                }
                let s = v.to_js_string();
                charged.add(
                    OBJECT_ENTRY_BYTES
                        .saturating_add(k.len())
                        .saturating_add(s.len()),
                );
                self.host.memory.check()?;
                match k.as_str() {
                    "timeZone" => time_zone = Some(s),
                    "dateStyle" => date_style = Some(s),
                    "timeStyle" => time_style = Some(s),
                    _ => {
                        options.insert(k, s);
                    }
                }
            }
        }
        Ok(IntlFormatter::DateTimeFormat {
            locale,
            time_zone,
            date_style,
            time_style,
            options,
            charged,
        })
    }
}

pub(super) fn build_intl_number_format(locale: String, opts: Option<&JsValue>) -> IntlFormatter {
    let mut style = "decimal".to_string();
    let mut currency = None;
    let mut minimum_fraction_digits = None;
    let mut maximum_fraction_digits = None;
    let mut use_grouping = true;
    if let Some(JsValue::Object(cell)) = opts {
        if let Some(v) = cell
            .get("style")
            .filter(|v| !matches!(v, JsValue::Undefined))
        {
            style = v.to_js_string();
        }
        if let Some(v) = cell
            .get("currency")
            .filter(|v| !matches!(v, JsValue::Undefined))
        {
            currency = Some(v.to_js_string());
        }
        if let Some(v) = cell
            .get("minimumFractionDigits")
            .filter(|v| !matches!(v, JsValue::Undefined))
        {
            minimum_fraction_digits = Some(v.to_number().clamp(0.0, 20.0) as usize);
        }
        if let Some(v) = cell
            .get("maximumFractionDigits")
            .filter(|v| !matches!(v, JsValue::Undefined))
        {
            maximum_fraction_digits = Some(v.to_number().clamp(0.0, 20.0) as usize);
        }
        if let Some(v) = cell
            .get("useGrouping")
            .filter(|v| !matches!(v, JsValue::Undefined))
        {
            use_grouping = v.is_truthy();
        }
    }
    let texts = [Some(&locale), Some(&style), currency.as_ref()];
    let bytes: usize = texts.into_iter().flatten().map(String::len).sum();
    IntlFormatter::NumberFormat {
        charged: Charged::new(size_of::<IntlFormatter>().saturating_add(bytes)),
        locale,
        style,
        currency,
        minimum_fraction_digits,
        maximum_fraction_digits,
        use_grouping,
    }
}

impl Evaluator {
    pub(super) fn construct_url(&self, args: &[JsValue]) -> Result<JsValue, SandboxError> {
        let raw = args.first().map(JsValue::to_js_string).unwrap_or_default();
        // Its parts are copies of it, in which a byte may take three.
        self.host.memory.ensure_room(raw.len().saturating_mul(12))?;
        let parsed = match args.get(1).filter(|v| !matches!(v, JsValue::Undefined)) {
            Some(base_val) => {
                let base = url::Url::parse(&base_val.to_js_string()).map_err(|_| {
                    SandboxError::RuntimeError("TypeError: Invalid base URL".to_string())
                })?;
                base.join(&raw)
                    .map_err(|_| SandboxError::RuntimeError("TypeError: Invalid URL".to_string()))?
            }
            None => url::Url::parse(&raw)
                .map_err(|_| SandboxError::RuntimeError("TypeError: Invalid URL".to_string()))?,
        };
        let mut obj = JsObjectData::new();
        let href = parsed.as_str().to_string();
        let protocol = format!("{}:", parsed.scheme());
        let hostname = parsed.host_str().unwrap_or_default().to_string();
        let port = parsed.port().map_or_else(String::new, |p| p.to_string());
        let host = if port.is_empty() {
            hostname.clone()
        } else {
            format!("{hostname}:{port}")
        };
        let origin = if parsed.scheme() == "http" || parsed.scheme() == "https" {
            format!("{protocol}//{host}")
        } else {
            "null".to_string()
        };
        let pathname = parsed.path().to_string();
        let search = parsed.query().map_or_else(String::new, |q| format!("?{q}"));
        let hash = parsed
            .fragment()
            .map_or_else(String::new, |f| format!("#{f}"));
        let search = JsValue::string(search);
        let search_params = self.construct_url_search_params(std::slice::from_ref(&search))?;
        obj.insert("href".to_string(), JsValue::string(href));
        obj.insert("origin".to_string(), JsValue::string(origin));
        obj.insert("protocol".to_string(), JsValue::string(protocol));
        obj.insert("username".to_string(), JsValue::string(parsed.username()));
        obj.insert(
            "password".to_string(),
            JsValue::string(parsed.password().unwrap_or_default()),
        );
        obj.insert("host".to_string(), JsValue::string(host));
        obj.insert("hostname".to_string(), JsValue::string(hostname));
        obj.insert("port".to_string(), JsValue::string(port));
        obj.insert("pathname".to_string(), JsValue::string(pathname));
        obj.insert("search".to_string(), search);
        obj.insert("hash".to_string(), JsValue::string(hash));
        obj.insert("searchParams".to_string(), search_params);
        Ok(JsValue::object_data(obj))
    }

    pub(super) fn construct_url_search_params(
        &self,
        args: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        let mut pairs = Vec::new();
        let mut add = |name: Shared<String>, value: Shared<String>| {
            let pair = [name, value].map(JsValue::String);
            pairs.push(JsValue::array(pair.to_vec()));
            self.host.check_budget(1)
        };
        match args.first() {
            Some(JsValue::String(text)) => {
                let query = text.strip_prefix('?').unwrap_or(text.as_str());
                for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
                    add(
                        Shared::new(name.into_owned()),
                        Shared::new(value.into_owned()),
                    )?;
                }
            }
            Some(JsValue::Object(cell)) => {
                let entries = cell.lock().enumerable_entries_cloned();
                for (name, value) in entries {
                    if !is_symbol_property_key(&name) {
                        add(Shared::new(name), value.shared_text())?;
                    }
                }
            }
            Some(JsValue::Array(cell)) => {
                for item in cell.snapshot() {
                    if let JsValue::Array(pair) = item {
                        if let [name, value, ..] = pair.snapshot().as_slice() {
                            add(name.shared_text(), value.shared_text())?;
                        }
                    }
                }
            }
            _ => {}
        }
        let closure = EnvFrame::root();
        let _ = EnvFrame::define(&closure, "__pairs".to_string(), JsValue::array(pairs));
        let _ = EnvFrame::define(
            &closure,
            "encodeURIComponent".to_string(),
            JsValue::Native(NativeHandle::BuiltinFn(Builtin::EncodeUriComponent)),
        );
        let _ = EnvFrame::define(
            &closure,
            "String".to_string(),
            JsValue::Native(NativeHandle::BuiltinFn(Builtin::String)),
        );
        let mut data = JsObjectData::new();
        for method in SEARCH_PARAMS_METHODS.iter() {
            data.insert(method.name.to_string(), method.over(&closure));
        }
        Ok(JsValue::object_data(data))
    }
}

pub(super) fn construct_text_encoder() -> JsValue {
    let closure = EnvFrame::root();
    let _ = EnvFrame::define(
        &closure,
        "Buffer".to_string(),
        JsValue::Native(NativeHandle::BufferNs),
    );
    let _ = EnvFrame::define(
        &closure,
        "String".to_string(),
        JsValue::Native(NativeHandle::BuiltinFn(Builtin::String)),
    );
    let mut data = JsObjectData::new();
    data.insert("encoding".to_string(), JsValue::string("utf-8"));
    data.insert("encode".to_string(), ENCODE.over(&closure));
    JsValue::object_data(data)
}

pub(super) fn construct_text_decoder(args: &[JsValue]) -> JsValue {
    let enc = args
        .first()
        .filter(|v| !matches!(v, JsValue::Undefined))
        .map(JsValue::to_js_string)
        .unwrap_or_else(|| "utf-8".to_string());
    let closure = EnvFrame::root();
    let _ = EnvFrame::define(
        &closure,
        "Buffer".to_string(),
        JsValue::Native(NativeHandle::BufferNs),
    );
    let _ = EnvFrame::define(&closure, "__enc".to_string(), JsValue::string(enc.clone()));
    let mut data = JsObjectData::new();
    data.insert("encoding".to_string(), JsValue::string(enc));
    data.insert("decode".to_string(), DECODE.over(&closure));
    JsValue::object_data(data)
}

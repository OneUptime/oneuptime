//! Bounded async ECMAScript evaluator enforcing wall-clock deadlines, instruction fuel,
//! memory budgets, recursion limits, and host capability bridges.

mod array_methods;
mod calls;
mod collections;
mod event_loop;
mod expressions;
mod intl;
mod iteration;
mod iterator_methods;
mod member_and_web;
mod native_methods;
mod native_runtime;
mod private_names;
mod promises;
mod properties;
mod statements;
mod string_methods;

pub(crate) use properties::{invalid_assignment_target, is_valid_assignment_target, parse_int};

use array_methods::JsonPrepareOptions;
use event_loop::{Microtask, PendingRequest, ScheduledTimer};
use intl::KeptFormatter;
use iteration::GeneratorBody;
use iterator_methods::{is_iterator_method, method_of_symbol};
use member_and_web::*;
use private_names::define_field;
use properties::*;

use crate::crypto_host::{
    random_bytes, random_bytes_size_error, random_int, random_uuid, HashAlgorithm, Hasher,
    MAX_CRYPTO_INPUT_CHARS, MAX_RANDOM_BYTES,
};
use crate::error::SandboxError;
use crate::host::{HostRuntime, MemoryTracker, MAX_LOG_MESSAGE_CHARACTERS};
use crate::http_bridge::{
    json_is_truthy, query_of_params, refusal_of, resolve_request_target, validate_and_strip_config,
    HttpBridgeAnswer, HttpBridgeRequest, HttpBridgeResponse, HttpCallSize, SanitizedAxiosConfig,
};
use crate::js::ast::{
    ArrayItem, ArrayPatternItem, AssignOp, BinOp, BindingPattern, ClassDef, Expr, FnDef,
    FunctionCode, MemberKind, ObjEntry, ObjectPatternItem, PropertyKey, Stmt, TemplatePart,
    UnaryOp, VarKind,
};
use crate::js::axios;
use crate::js::builtins;
use crate::js::clock;
use crate::js::date;
use crate::js::heap::{
    self, bump_nesting_epoch, AccessorPair, ArrayBufferCell, Charged, Counted, Footprint,
    JsArrayData, JsObjectData, MapCell, Noted, ObjectProto, SetCell, Shared, SharedCell, Tracked,
};
use crate::js::json;
use crate::js::parser::{parse_engine_function, parse_function};
use crate::js::regexp::{expand_replacement_into, JsRegExp, RegExpMatch};
use crate::js::source::Source;
use crate::js::utf16::{
    char_string_at, code_point_at, code_unit_at, utf16_cmp, utf16_ends_with, utf16_index_of,
    utf16_last_index_of, utf16_len, utf16_slice, utf16_starts_with, utf16_units_as_strings,
};
use crate::js::value::{
    check_nesting_at, is_symbol_property_key, private_name, push_within, string_to_number,
    written_key, AsyncGenerator, AsyncGeneratorState, Builtin, BuiltinProto, Code, Combined,
    CombinedKind, Coroutine, Cursor, DataViewData, EntryTable, EnvFrame, Exchange, Generator,
    GeneratorState, HashData, HashInput, HashState, JsClass, JsFunction, JsPromise, JsSymbol,
    JsValue, ListIterator, Named, NativeHandle, Part, PromiseReaction, ProxyData, ReactionKind,
    Rejection, Request, Resolver, Sent, Settled, SuperClass, TypedArrayData, TypedArrayKind,
    Waiter, MAX_VALUE_DEPTH,
};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::Utc;
use ou_config::js_json;
use parking_lot::Mutex;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::mem::{size_of, size_of_val};
use std::pin::Pin;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize};
use std::sync::{Arc, OnceLock, Weak};
use std::task::Poll;
use std::time::{Duration, Instant};

/// What `oneuptime.getTotpCode` fails with in a run given no TOTP provider
/// (`VMRunner`'s `NO_TOTP_CODES_MESSAGE`).
pub const NO_TOTP_CODES_MESSAGE: &str = "oneuptime.getTotpCode works only in a monitor's script, where the monitor's one-time code (TOTP) secrets are.";

/// How deep the evaluator nests statements and expressions, through calls,
/// before the script gets V8's RangeError "Maximum call stack size exceeded".
pub const MAX_RECURSION_DEPTH: usize = 4_000;

/// How many levels more what is called counts. A call of what another call
/// gave (`a()()`, `a.b().c()`) takes more of the stack than any other level,
/// and a script may be one long row of them.
const CALLEE_LEVELS: usize = 2;

const URI_COMPONENT_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

type IterFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<Tracked<Vec<JsValue>>>, SandboxError>> + Send + 'a>>;

#[derive(Debug)]
enum ControlFlow {
    None,
    Return(JsValue),
    Break(Option<String>),
    Continue(Option<String>),
    Throw(JsValue),
}

/// Async bounded JavaScript evaluator instance for one sandbox execution.
#[derive(Debug)]
pub struct Evaluator {
    /// Itself, for the code it keeps to run on later.
    this: Weak<Self>,
    host: Arc<HostRuntime>,
    root_env: Mutex<Option<Weak<Mutex<EnvFrame>>>>,
    closure_scopes: Mutex<Noted<Weak<Mutex<EnvFrame>>>>,
    /// The value thrown last, with its text, which is what a
    /// [`SandboxError`] carries of it.
    thrown: Mutex<Option<(String, JsValue)>>,
    microtasks: Mutex<VecDeque<Microtask>>,
    timers: Mutex<Vec<ScheduledTimer>>,
    requests: Mutex<Vec<PendingRequest>>,
    /// Told of each answer to a request.
    answered: Arc<tokio::sync::Notify>,
    /// Coroutines that wait at an `await`.
    coroutines: Mutex<HashMap<u64, Coroutine>>,
    next_coroutine: AtomicU64,
    /// The coroutine that runs.
    running: AtomicU64,
    /// See [`event_loop::Position`].
    lift: AtomicIsize,
    /// How deep the stack was at most, and what that is charged with.
    deepest: AtomicIsize,
    stack: Mutex<Charged>,
    /// How deep the code was that waits since last.
    waits_at: AtomicUsize,
    /// The generators whose bodies run, the innermost last.
    generators: Mutex<Vec<GeneratorBody>>,
    /// Whether the script has not waited for the host yet.
    is_first_turn: AtomicBool,
    /// Promises rejected in the first turn while nothing waited for them.
    rejected: Mutex<Vec<Arc<JsPromise>>>,
    /// The formatters of `toLocaleString` and its like, the one used last at the end.
    formatters: Mutex<Vec<KeptFormatter>>,
}

type ChainFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(JsValue, bool), SandboxError>> + Send + 'a>>;

impl Evaluator {
    /// Creates a new evaluator bound to `host`. It is to be told of the
    /// [`end`](Self::end) of the run.
    pub fn new(host: Arc<HostRuntime>) -> Arc<Self> {
        Arc::new_cyclic(|this| Self {
            this: Weak::clone(this),
            host,
            root_env: Mutex::new(None),
            closure_scopes: Mutex::new(Noted::new()),
            thrown: Mutex::new(None),
            microtasks: Mutex::new(VecDeque::new()),
            timers: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
            answered: Arc::new(tokio::sync::Notify::new()),
            coroutines: Mutex::new(HashMap::new()),
            next_coroutine: AtomicU64::new(1),
            running: AtomicU64::new(0),
            lift: AtomicIsize::new(0),
            deepest: AtomicIsize::new(0),
            stack: Mutex::new(Charged::new(0)),
            waits_at: AtomicUsize::new(0),
            generators: Mutex::new(Vec::new()),
            is_first_turn: AtomicBool::new(true),
            rejected: Mutex::new(Vec::new()),
            formatters: Mutex::new(Vec::new()),
        })
    }

    /// Itself, for code that runs on later.
    fn shared(&self) -> Result<Arc<Self>, SandboxError> {
        self.this
            .upgrade()
            .ok_or_else(|| SandboxError::RuntimeError("The script has ended".to_string()))
    }

    fn throw_value(&self, value: JsValue) -> SandboxError {
        let message = thrown_message(&value);
        *self.thrown.lock() = Some((message.clone(), value));
        SandboxError::RuntimeError(message)
    }

    fn caught_value(&self, message: &str) -> JsValue {
        match self.thrown.lock().take() {
            Some((thrown_message, value)) if thrown_message == message => value,
            _ => {
                let (name, msg) = error_name_and_message(message);
                JsValue::error_instance(name, msg.to_string())
            }
        }
    }

    /// Maps a runtime error to VMRunner's reported message (stripping internal
    /// error-name prefixes on uncaught engine errors).
    pub fn report_error(&self, error: SandboxError) -> SandboxError {
        self.reported(error)
    }

    fn reported(&self, error: SandboxError) -> SandboxError {
        match error {
            SandboxError::RuntimeError(message) => match self.thrown.lock().take() {
                Some((thrown_message, _)) if thrown_message == message => {
                    SandboxError::RuntimeError(message)
                }
                _ => SandboxError::RuntimeError(error_name_and_message(&message).1.to_string()),
            },
            other => other,
        }
    }

    fn closure_over(&self, scope: &Arc<Mutex<EnvFrame>>) -> Arc<Mutex<EnvFrame>> {
        let mut scopes = self.closure_scopes.lock();
        if !scopes
            .last()
            .is_some_and(|last| last.as_ptr() == Arc::as_ptr(scope))
        {
            scopes.add(Arc::downgrade(scope), |known| known.strong_count() > 0);
        }
        Arc::clone(scope)
    }

    fn make_function(
        &self,
        def: &FnDef,
        env: &Arc<Mutex<EnvFrame>>,
        super_class: Option<SuperClass>,
    ) -> Arc<JsFunction> {
        Arc::new(self.function_of(def, env, super_class))
    }

    /// A function expression with a name, which its own code knows it by. It holds itself weakly,
    /// so that it goes with the last one who uses it.
    fn make_named_function(&self, def: &FnDef, env: &Arc<Mutex<EnvFrame>>) -> Arc<JsFunction> {
        let mut func = self.function_of(def, env, None);
        Arc::new_cyclic(|me| {
            func.me = Some(Weak::clone(me));
            func
        })
    }

    fn function_of(
        &self,
        def: &FnDef,
        env: &Arc<Mutex<EnvFrame>>,
        super_class: Option<SuperClass>,
    ) -> JsFunction {
        let prototype_obj = (!def.is_arrow).then(|| SharedCell::new_object(JsObjectData::new()));
        JsFunction {
            name: def.name.clone(),
            me: None,
            bound_from: None,
            code: Arc::clone(&def.code),
            closure: self.closure_over(env),
            is_arrow: def.is_arrow,
            is_async: def.is_async,
            is_generator: def.is_generator,
            bound_this: None,
            bound_args: Vec::new(),
            super_class,
            prototype_obj,
            props: OnceLock::new(),
            charged: JsFunction::charge(def.name.as_ref().map_or(0, String::len)),
        }
    }

    /// Populates the root lexical environment with allowed host globals and `args`.
    pub fn create_root_env(
        &self,
        args: &js_json::JsValue,
    ) -> Result<Arc<Mutex<EnvFrame>>, SandboxError> {
        let env = EnvFrame::root();
        *self.root_env.lock() = Some(Arc::downgrade(&env));
        let js_args = JsValue::from_json(args);
        EnvFrame::define(&env, "args".to_string(), js_args)?;
        self.host.memory.check()?;

        EnvFrame::define(
            &env,
            "globalThis".to_string(),
            JsValue::Native(NativeHandle::GlobalThis(Arc::downgrade(&env))),
        )?;
        EnvFrame::define(
            &env,
            "global".to_string(),
            JsValue::Native(NativeHandle::GlobalThis(Arc::downgrade(&env))),
        )?;
        EnvFrame::define(
            &env,
            "console".to_string(),
            JsValue::Native(NativeHandle::Console),
        )?;
        EnvFrame::define(
            &env,
            "oneuptime".to_string(),
            JsValue::Native(NativeHandle::OneUptime),
        )?;
        EnvFrame::define(
            &env,
            "crypto".to_string(),
            JsValue::Native(NativeHandle::Crypto),
        )?;
        if self.host.http_bridge.is_enabled() {
            EnvFrame::define(
                &env,
                "axios".to_string(),
                JsValue::Native(NativeHandle::Axios(None)),
            )?;
            EnvFrame::define(
                &env,
                "http".to_string(),
                JsValue::Native(NativeHandle::HttpModule { is_https: false }),
            )?;
            EnvFrame::define(
                &env,
                "https".to_string(),
                JsValue::Native(NativeHandle::HttpModule { is_https: true }),
            )?;
        }
        EnvFrame::define(
            &env,
            "JSON".to_string(),
            JsValue::Native(NativeHandle::Json),
        )?;
        EnvFrame::define(
            &env,
            "Math".to_string(),
            JsValue::Native(NativeHandle::Math),
        )?;
        EnvFrame::define(
            &env,
            "Object".to_string(),
            JsValue::Native(NativeHandle::ObjectNs),
        )?;
        EnvFrame::define(
            &env,
            "Array".to_string(),
            JsValue::Native(NativeHandle::ArrayNs),
        )?;
        EnvFrame::define(
            &env,
            "Promise".to_string(),
            JsValue::Native(NativeHandle::PromiseNs),
        )?;
        EnvFrame::define(
            &env,
            "Date".to_string(),
            JsValue::Native(NativeHandle::DateNs),
        )?;
        EnvFrame::define(
            &env,
            "RegExp".to_string(),
            JsValue::Native(NativeHandle::RegExpNs),
        )?;
        EnvFrame::define(
            &env,
            "Function".to_string(),
            JsValue::Native(NativeHandle::FunctionNs),
        )?;
        for (name, handle) in [
            ("Map", NativeHandle::MapNs),
            ("Set", NativeHandle::SetNs),
            ("WeakMap", NativeHandle::WeakMapNs),
            ("WeakSet", NativeHandle::WeakSetNs),
            ("Symbol", NativeHandle::SymbolNs),
            ("BigInt", NativeHandle::BigIntNs),
            ("Reflect", NativeHandle::ReflectNs),
            ("Proxy", NativeHandle::ProxyNs),
            ("Intl", NativeHandle::IntlNs),
            ("ArrayBuffer", NativeHandle::ArrayBufferNs),
            ("DataView", NativeHandle::DataViewNs),
            ("URL", NativeHandle::UrlNs),
            ("URLSearchParams", NativeHandle::UrlSearchParamsNs),
            ("TextEncoder", NativeHandle::TextEncoderNs),
            ("TextDecoder", NativeHandle::TextDecoderNs),
            (
                "Int8Array",
                NativeHandle::TypedArrayNs(TypedArrayKind::Int8),
            ),
            (
                "Uint8Array",
                NativeHandle::TypedArrayNs(TypedArrayKind::Uint8),
            ),
            (
                "Uint8ClampedArray",
                NativeHandle::TypedArrayNs(TypedArrayKind::Uint8Clamped),
            ),
            (
                "Int16Array",
                NativeHandle::TypedArrayNs(TypedArrayKind::Int16),
            ),
            (
                "Uint16Array",
                NativeHandle::TypedArrayNs(TypedArrayKind::Uint16),
            ),
            (
                "Int32Array",
                NativeHandle::TypedArrayNs(TypedArrayKind::Int32),
            ),
            (
                "Uint32Array",
                NativeHandle::TypedArrayNs(TypedArrayKind::Uint32),
            ),
            (
                "Float32Array",
                NativeHandle::TypedArrayNs(TypedArrayKind::Float32),
            ),
            (
                "Float64Array",
                NativeHandle::TypedArrayNs(TypedArrayKind::Float64),
            ),
            (
                "BigInt64Array",
                NativeHandle::TypedArrayNs(TypedArrayKind::BigInt64),
            ),
            (
                "BigUint64Array",
                NativeHandle::TypedArrayNs(TypedArrayKind::BigUint64),
            ),
        ] {
            EnvFrame::define(&env, name.to_string(), JsValue::Native(handle))?;
        }
        for (name, builtin) in Builtin::GLOBALS {
            EnvFrame::define(
                &env,
                name.to_string(),
                JsValue::Native(NativeHandle::BuiltinFn(builtin)),
            )?;
        }
        EnvFrame::define(&env, "NaN".to_string(), JsValue::Number(f64::NAN))?;
        EnvFrame::define(&env, "Infinity".to_string(), JsValue::Number(f64::INFINITY))?;
        EnvFrame::define(&env, "this".to_string(), JsValue::Undefined)?;
        Ok(env)
    }

    /// Executes a parsed program and returns its top-level return value, or
    /// its error as VMRunner reports it.
    pub async fn run_program(
        &self,
        stmts: &[Stmt],
        env: Arc<Mutex<EnvFrame>>,
    ) -> Result<JsValue, SandboxError> {
        let returned = self.run_to_the_end(stmts, env).await;
        self.cancel_all_timers();
        returned
    }

    async fn run_statements(
        &self,
        stmts: &[Stmt],
        env: Arc<Mutex<EnvFrame>>,
    ) -> Result<JsValue, SandboxError> {
        self.hoist_scope_declarations(stmts, &env)?;
        for stmt in stmts {
            match self.exec_stmt(stmt, Arc::clone(&env), 0).await? {
                ControlFlow::None | ControlFlow::Break(_) | ControlFlow::Continue(_) => {}
                ControlFlow::Return(value) if value.is_object() => {
                    // The script is an async function: what it returns is
                    // awaited, if that is a promise.
                    let promise = JsPromise::pending();
                    self.resolve(&promise, value, 0).await?;
                    return self.await_value(JsValue::Promise(promise), 0).await;
                }
                ControlFlow::Return(value) => return Ok(value),
                ControlFlow::Throw(err) => return Err(self.throw_value(err)),
            }
        }
        Ok(JsValue::Undefined)
    }

    /// Hoists top-level/function-scope `function` declarations and `var`
    /// declarations (recursing into blocks/loops/branches, stopping at
    /// function/class boundaries).
    fn hoist_scope_declarations(
        &self,
        stmts: &[Stmt],
        fn_env: &Arc<Mutex<EnvFrame>>,
    ) -> Result<(), SandboxError> {
        self.hoist_vars_recursive(stmts, fn_env)?;
        self.hoist_functions(stmts, fn_env)?;
        Ok(())
    }

    fn hoist_vars_recursive(
        &self,
        stmts: &[Stmt],
        fn_env: &Arc<Mutex<EnvFrame>>,
    ) -> Result<(), SandboxError> {
        for stmt in stmts {
            match stmt {
                Stmt::Declarations(decls) => self.hoist_vars_recursive(decls, fn_env)?,
                Stmt::VarDecl {
                    kind: VarKind::Var,
                    pattern,
                    ..
                } => {
                    hoist_pattern_names(pattern, fn_env)?;
                }
                Stmt::ForIter {
                    binding_kind: Some(VarKind::Var),
                    binding,
                    body,
                    ..
                } => {
                    hoist_pattern_names(binding, fn_env)?;
                    self.hoist_vars_recursive(std::slice::from_ref(body.as_ref()), fn_env)?;
                }
                Stmt::Block(inner) => self.hoist_vars_recursive(inner, fn_env)?,
                Stmt::If {
                    then_branch,
                    else_branch,
                    ..
                } => {
                    self.hoist_vars_recursive(std::slice::from_ref(then_branch.as_ref()), fn_env)?;
                    if let Some(el) = else_branch {
                        self.hoist_vars_recursive(std::slice::from_ref(el.as_ref()), fn_env)?;
                    }
                }
                Stmt::While { body, .. }
                | Stmt::DoWhile { body, .. }
                | Stmt::ForIter { body, .. }
                | Stmt::Labeled { body, .. } => {
                    self.hoist_vars_recursive(std::slice::from_ref(body.as_ref()), fn_env)?;
                }
                Stmt::For { init, body, .. } => {
                    if let Some(init_stmt) = init {
                        self.hoist_vars_recursive(
                            std::slice::from_ref(init_stmt.as_ref()),
                            fn_env,
                        )?;
                    }
                    self.hoist_vars_recursive(std::slice::from_ref(body.as_ref()), fn_env)?;
                }
                Stmt::Switch { cases, .. } => {
                    for c in cases {
                        self.hoist_vars_recursive(&c.body, fn_env)?;
                    }
                }
                Stmt::Try {
                    try_block,
                    catch_clause,
                    finally_block,
                } => {
                    self.hoist_vars_recursive(try_block, fn_env)?;
                    if let Some((_, cb)) = catch_clause {
                        self.hoist_vars_recursive(cb, fn_env)?;
                    }
                    if let Some(fb) = finally_block {
                        self.hoist_vars_recursive(fb, fn_env)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn hoist_functions(
        &self,
        stmts: &[Stmt],
        env: &Arc<Mutex<EnvFrame>>,
    ) -> Result<(), SandboxError> {
        for stmt in stmts {
            if let Stmt::FnDecl { name, def } = stmt {
                let func = self.make_function(def, env, None);
                EnvFrame::define(env, name.clone(), JsValue::Function(func))?;
            }
        }
        Ok(())
    }

    fn timer_delay(&self, ms: Option<&JsValue>) -> Duration {
        let ms = ms.map_or(0.0, JsValue::to_number);
        let ms = if ms.is_finite() { ms.max(0.0) } else { 0.0 };
        Duration::from_millis((ms as u64).min(self.host.timeout_ms))
    }

    fn caught_from_error(&self, err: &SandboxError) -> JsValue {
        match err {
            SandboxError::RuntimeError(msg) | SandboxError::HttpError(msg) => {
                self.caught_value(msg)
            }
            other => JsValue::error_instance("Error", other.to_string()),
        }
    }

    /// What a function gives whose body ended so.
    fn call_result(
        &self,
        ended: Result<ControlFlow, SandboxError>,
    ) -> Result<JsValue, SandboxError> {
        match ended? {
            ControlFlow::Return(value) => Ok(value),
            ControlFlow::Throw(value) => Err(self.throw_value(value)),
            _ => Ok(JsValue::Undefined),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::parser::parse_program;
    use ou_http_kit::SsrfPolicy;

    fn evaluator() -> Arc<Evaluator> {
        Evaluator::new(Arc::new(HostRuntime::new(
            1_000,
            100_000,
            1024 * 1024,
            SsrfPolicy::default(),
            None,
            None,
        )))
    }

    #[tokio::test]
    async fn a_run_lets_go_of_every_scope_its_functions_closed_over() -> Result<(), SandboxError> {
        let program = parse_program(
            "function declared() { return 1; }
             const arrow = () => declared();
             const kept = [];
             for (let i = 0; i < 3; i++) { const inner = () => i; kept.push(inner); }
             { function nested() { return arrow(); } kept.push(nested); }
             return kept.length;",
        )?;
        let evaluator = evaluator();
        let root = evaluator.create_root_env(&js_json::JsValue::Null)?;
        let watched = Arc::downgrade(&root);
        let returned = evaluator.run_program(&program.body, root).await?;
        assert!(returned.strict_eq(&JsValue::Number(4.0)));
        assert!(
            watched.upgrade().is_some(),
            "the functions keep the scope while the run lasts"
        );
        evaluator.end();
        assert!(watched.upgrade().is_none(), "the run's scopes outlived it");
        Ok(())
    }

    #[test]
    fn scopes_already_gone_are_forgotten_before_the_list_grows() {
        let evaluator = evaluator();
        let kept = Arc::new(Mutex::new(EnvFrame::default()));
        let _ = evaluator.closure_over(&kept);
        let _ = evaluator.closure_over(&kept);
        for _ in 0..64 {
            let gone = Arc::new(Mutex::new(EnvFrame::default()));
            let _ = evaluator.closure_over(&gone);
        }
        let scopes = evaluator.closure_scopes.lock();
        assert!(scopes.len() < 64, "{} scopes remembered", scopes.len());
        assert_eq!(
            scopes
                .iter()
                .filter(|scope| scope.strong_count() > 0)
                .count(),
            1
        );
    }
}

//! Bounded async ECMAScript evaluator enforcing wall-clock deadlines, instruction fuel,
//! memory budgets, recursion limits, and host capability bridges.

mod array_methods;
mod calls;
mod collections;
mod expressions;
mod member_and_web;
mod native_methods;
mod native_runtime;
mod properties;
mod statements;
mod string_methods;

pub(crate) use properties::{invalid_assignment_target, is_valid_assignment_target, parse_int};

use array_methods::JsonPrepareOptions;
use member_and_web::*;
use properties::*;

use crate::crypto_host::{
    random_bytes, random_bytes_size_error, random_int, random_uuid, HashAlgorithm, Hasher,
    MAX_CRYPTO_INPUT_CHARS, MAX_RANDOM_BYTES,
};
use crate::error::SandboxError;
use crate::host::{HostRuntime, MemoryTracker, MAX_LOG_MESSAGE_CHARACTERS};
use crate::http_bridge::{
    json_is_truthy, resolve_request_target, validate_and_strip_config, HttpBridgeRequest,
    HttpBridgeResponse, HttpCallSize,
};
use crate::js::ast::{
    ArrayItem, ArrayPatternItem, AssignOp, BinOp, BindingPattern, ClassDef, Expr, FnDef,
    MemberKind, ObjEntry, ObjectPatternItem, Param, Stmt, TemplatePart, UnaryOp, VarKind,
};
use crate::js::axios;
use crate::js::builtins;
use crate::js::date;
use crate::js::heap::{
    self, bump_nesting_epoch, ArrayBufferCell, JsArrayData, JsObjectData, MapCell, ObjectProto,
    SetCell, Shared, SharedCell, Tracked, WeakMapCell, WeakSetCell, OBJECT_ENTRY_BYTES,
};
use crate::js::json;
use crate::js::parser::{parse_param_list_str, parse_program};
use crate::js::regexp::{expand_replacement_into, JsRegExp, RegExpMatch};
use crate::js::utf16::{
    char_string_at, code_point_at, code_unit_at, utf16_ends_with, utf16_index_of,
    utf16_last_index_of, utf16_len, utf16_slice, utf16_starts_with, utf16_units_as_strings,
};
use crate::js::value::{
    check_nesting_at, is_symbol_property_key, push_within, string_to_number, Builtin, BuiltinProto,
    DataViewData, DeferredPromiseOp, EnvFrame, GeneratorData, HashData, HashInput, HashState,
    IntlFormatter, JsClass, JsFunction, JsSymbol, JsValue, NativeHandle, PendingHttpOp,
    PromiseReaction, PromiseState, ProxyData, SuperClass, TypedArrayData, TypedArrayKind,
    MAX_VALUE_DEPTH,
};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::Utc;
use parking_lot::Mutex;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::mem::size_of;
use std::pin::Pin;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

/// What `oneuptime.getTotpCode` fails with in a run given no TOTP provider
/// (`VMRunner`'s `NO_TOTP_CODES_MESSAGE`).
pub const NO_TOTP_CODES_MESSAGE: &str = "oneuptime.getTotpCode works only in a monitor's script, where the monitor's one-time code (TOTP) secrets are.";

/// How deep the evaluator nests statements and expressions, through calls,
/// before the script gets V8's RangeError "Maximum call stack size exceeded".
pub const MAX_RECURSION_DEPTH: usize = 4_000;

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
    Pin<Box<dyn Future<Output = Result<Option<Vec<JsValue>>, SandboxError>> + Send + 'a>>;

#[derive(Debug)]
enum ControlFlow {
    None,
    Return(JsValue),
    Break(Option<String>),
    Continue(Option<String>),
    Throw(JsValue),
}

#[derive(Debug)]
struct ScheduledTimer {
    id: u64,
    fire_at: Instant,
    callback: JsValue,
    args: Vec<JsValue>,
}

#[derive(Debug)]
struct Microtask {
    reaction: PromiseReaction,
    is_fulfilled: bool,
    value: JsValue,
    host_error: Option<SandboxError>,
}

/// Async bounded JavaScript evaluator instance for one sandbox execution.
#[derive(Debug)]
pub struct Evaluator {
    host: Arc<HostRuntime>,
    pending_timers: Mutex<Vec<ScheduledTimer>>,
    microtasks: Mutex<VecDeque<Microtask>>,
    closure_scopes: Mutex<Vec<Weak<Mutex<EnvFrame>>>>,
    root_env: Mutex<Option<Weak<Mutex<EnvFrame>>>>,
    thrown: Mutex<Option<(String, JsValue)>>,
    http_notify: Arc<tokio::sync::Notify>,
    bg_http_aborts: Mutex<Vec<tokio::task::AbortHandle>>,
    yield_stack: Mutex<Vec<Vec<JsValue>>>,
}

impl Drop for Evaluator {
    fn drop(&mut self) {
        for abort in self.bg_http_aborts.get_mut().drain(..) {
            abort.abort();
        }
        self.microtasks.get_mut().clear();
        self.pending_timers.get_mut().clear();
        self.yield_stack.get_mut().clear();
        for scope in self.closure_scopes.get_mut().drain(..) {
            if let Some(scope) = scope.upgrade() {
                let bindings = std::mem::take(&mut scope.lock().vars);
                drop(bindings);
            }
        }
    }
}

type ChainFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(JsValue, bool), SandboxError>> + Send + 'a>>;

impl Evaluator {
    /// Creates a new evaluator bound to `host`.
    pub fn new(host: Arc<HostRuntime>) -> Self {
        Self {
            host,
            pending_timers: Mutex::new(Vec::new()),
            microtasks: Mutex::new(VecDeque::new()),
            closure_scopes: Mutex::new(Vec::new()),
            root_env: Mutex::new(None),
            thrown: Mutex::new(None),
            http_notify: Arc::new(tokio::sync::Notify::new()),
            bg_http_aborts: Mutex::new(Vec::new()),
            yield_stack: Mutex::new(Vec::new()),
        }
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
            if scopes.len() == scopes.capacity() {
                scopes.retain(|known| known.strong_count() > 0);
            }
            scopes.push(Arc::downgrade(scope));
        }
        Arc::clone(scope)
    }

    fn make_function(
        &self,
        def: &FnDef,
        env: &Arc<Mutex<EnvFrame>>,
        super_class: Option<SuperClass>,
    ) -> Arc<JsFunction> {
        let prototype_obj = (!def.is_arrow).then(|| SharedCell::new_object(JsObjectData::new()));
        Arc::new(JsFunction {
            name: def.name.clone(),
            params: Arc::clone(&def.params),
            body: Arc::clone(&def.body),
            closure: self.closure_over(env),
            is_arrow: def.is_arrow,
            is_async: def.is_async,
            is_generator: def.is_generator,
            source: def.source.clone(),
            bound_this: None,
            bound_args: Vec::new(),
            super_class,
            prototype_obj,
            props: Arc::new(OnceLock::new()),
        })
    }

    /// Populates the root lexical environment with allowed host globals and `args`.
    pub fn create_root_env(&self, args: &Value) -> Result<Arc<Mutex<EnvFrame>>, SandboxError> {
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
        self.run_statements(stmts, env)
            .await
            .map_err(|error| self.reported(error))
    }

    async fn run_statements(
        &self,
        stmts: &[Stmt],
        env: Arc<Mutex<EnvFrame>>,
    ) -> Result<JsValue, SandboxError> {
        self.hoist_scope_declarations(stmts, &env)?;

        let mut last_value = JsValue::Undefined;
        for stmt in stmts {
            match self.exec_stmt(stmt, Arc::clone(&env), 0).await? {
                ControlFlow::None | ControlFlow::Break(_) | ControlFlow::Continue(_) => {}
                ControlFlow::Return(val) => {
                    last_value = val;
                    break;
                }
                ControlFlow::Throw(err) => {
                    self.cancel_all_timers();
                    return Err(self.throw_value(err));
                }
            }
        }
        self.drain_microtasks(0).await?;
        if matches!(last_value, JsValue::Promise(_)) {
            last_value = self.await_value(last_value, 0).await?;
        }
        Ok(last_value)
    }

    /// Cancels all pending timers immediately.
    pub fn cancel_all_timers(&self) {
        self.pending_timers.lock().clear();
        self.host.timers.cancel_all();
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

    async fn fire_due_timers(&self, depth: usize) -> Result<(), SandboxError> {
        loop {
            let due = {
                let now = Instant::now();
                let mut list = self.pending_timers.lock();
                list.retain(|t| self.host.timers.is_active(t.id));
                list.iter()
                    .position(|t| t.fire_at <= now)
                    .map(|idx| list.remove(idx))
            };
            let Some(timer) = due else {
                self.drain_microtasks(depth + 1).await?;
                return Ok(());
            };
            self.host.check_budget(1)?;
            self.host.timers.finish(timer.id);
            let _ = self
                .call_value(
                    &timer.callback,
                    JsValue::Undefined,
                    timer.args,
                    depth + 1,
                    Callee::Callback(&timer.callback),
                )
                .await?;
            self.drain_microtasks(depth + 1).await?;
        }
    }

    fn next_timer_instant(&self) -> Option<Instant> {
        let mut list = self.pending_timers.lock();
        list.retain(|t| self.host.timers.is_active(t.id));
        list.iter().map(|t| t.fire_at).min()
    }

    fn settle_promise_fulfilled(&self, promise: &Arc<Mutex<PromiseState>>, value: JsValue) {
        let reactions = {
            let mut state = promise.lock();
            match &mut *state {
                PromiseState::Pending { reactions } | PromiseState::Deferred { reactions, .. } => {
                    let taken = std::mem::take(reactions);
                    *state = PromiseState::Fulfilled(value.clone());
                    taken
                }
                PromiseState::Fulfilled(_) | PromiseState::Rejected { .. } => return,
            }
        };
        let mut queue = self.microtasks.lock();
        for reaction in reactions {
            queue.push_back(Microtask {
                reaction,
                is_fulfilled: true,
                value: value.clone(),
                host_error: None,
            });
        }
    }

    fn settle_promise_rejected(
        &self,
        promise: &Arc<Mutex<PromiseState>>,
        value: JsValue,
        host_error: Option<SandboxError>,
    ) {
        let reactions = {
            let mut state = promise.lock();
            match &mut *state {
                PromiseState::Pending { reactions } | PromiseState::Deferred { reactions, .. } => {
                    let taken = std::mem::take(reactions);
                    *state = PromiseState::Rejected {
                        value: value.clone(),
                        host_error: host_error.clone(),
                    };
                    taken
                }
                PromiseState::Fulfilled(_) | PromiseState::Rejected { .. } => return,
            }
        };
        let mut queue = self.microtasks.lock();
        for reaction in reactions {
            queue.push_back(Microtask {
                reaction,
                is_fulfilled: false,
                value: value.clone(),
                host_error: host_error.clone(),
            });
        }
    }

    fn drain_microtasks<'a>(
        &'a self,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<(), SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            if depth > MAX_RECURSION_DEPTH {
                return Err(stack_exceeded());
            }
            loop {
                let next = self.microtasks.lock().pop_front();
                let Some(task) = next else {
                    return Ok(());
                };
                self.host.check_budget(1)?;
                let handler = if task.is_fulfilled {
                    task.reaction.on_fulfilled
                } else {
                    task.reaction.on_rejected
                };
                match handler {
                    Some(cb) if cb.is_function() => {
                        match self
                            .call_value(
                                &cb,
                                JsValue::Undefined,
                                vec![task.value],
                                depth + 1,
                                Callee::Callback(&cb),
                            )
                            .await
                        {
                            Ok(JsValue::Promise(inner)) => match self
                                .await_value(JsValue::Promise(inner), depth + 1)
                                .await
                            {
                                Ok(v) => self.settle_promise_fulfilled(&task.reaction.target, v),
                                Err(err) if is_catchable(&err) => {
                                    let val = self.caught_from_error(&err);
                                    self.settle_promise_rejected(
                                        &task.reaction.target,
                                        val,
                                        Some(err),
                                    );
                                }
                                Err(fatal) => return Err(fatal),
                            },
                            Ok(val) => self.settle_promise_fulfilled(&task.reaction.target, val),
                            Err(err) if is_catchable(&err) => {
                                let val = self.caught_from_error(&err);
                                self.settle_promise_rejected(&task.reaction.target, val, Some(err));
                            }
                            Err(fatal) => return Err(fatal),
                        }
                    }
                    _ => {
                        if task.is_fulfilled {
                            self.settle_promise_fulfilled(&task.reaction.target, task.value);
                        } else {
                            self.settle_promise_rejected(
                                &task.reaction.target,
                                task.value,
                                task.host_error,
                            );
                        }
                    }
                }
            }
        })
    }

    fn caught_from_error(&self, err: &SandboxError) -> JsValue {
        match err {
            SandboxError::RuntimeError(msg) | SandboxError::HttpError(msg) => {
                self.caught_value(msg)
            }
            other => JsValue::error_instance("Error", other.to_string()),
        }
    }

    fn await_value<'a>(
        &'a self,
        val: JsValue,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            if depth > MAX_RECURSION_DEPTH {
                return Err(stack_exceeded());
            }
            self.drain_microtasks(depth + 1).await?;
            let JsValue::Promise(mut promise) = val else {
                return Ok(val);
            };
            loop {
                self.host.check_budget(1)?;
                let deferred_op = {
                    let mut state = promise.lock();
                    match &mut *state {
                        PromiseState::Deferred { op, .. } => op.take(),
                        _ => None,
                    }
                };
                match deferred_op {
                    Some(DeferredPromiseOp::Sleep { timer_id, fire_at }) => {
                        self.host.begin_wait();
                        let remaining = fire_at.saturating_duration_since(Instant::now());
                        if remaining > self.host.remaining_duration() {
                            self.cancel_all_timers();
                            return Err(self.host.overall_timeout());
                        }
                        if !remaining.is_zero() {
                            tokio::time::sleep(remaining).await;
                        }
                        self.host.timers.finish(timer_id);
                        self.host.check_budget(1)?;
                        self.fire_due_timers(depth + 1).await?;
                        self.settle_promise_fulfilled(&promise, JsValue::Undefined);
                    }
                    Some(DeferredPromiseOp::Http(http_op)) => {
                        self.host.begin_wait();
                        let bridge_res = loop {
                            let notified = http_op.notify.notified();
                            if let Some(res) = http_op.result.lock().take() {
                                break res;
                            }
                            let rem = self.host.remaining_duration();
                            if rem.is_zero() {
                                http_op.abort.abort();
                                self.cancel_all_timers();
                                return Err(self.host.overall_timeout());
                            }
                            if tokio::time::timeout(rem, notified).await.is_err() {
                                http_op.abort.abort();
                                self.cancel_all_timers();
                                return Err(self.host.overall_timeout());
                            }
                        };
                        match self.finalize_http_response(
                            bridge_res,
                            &http_op.sanitized,
                            http_op.response_config,
                        ) {
                            Ok(resp) => self.settle_promise_fulfilled(&promise, resp),
                            Err(err) if is_catchable(&err) => {
                                let val = self.caught_from_error(&err);
                                self.settle_promise_rejected(&promise, val, Some(err));
                            }
                            Err(fatal) => return Err(fatal),
                        }
                    }
                    None => {}
                }

                self.drain_microtasks(depth + 1).await?;

                let snapshot = {
                    let state = promise.lock();
                    match &*state {
                        PromiseState::Fulfilled(v) => Some(Ok(v.clone())),
                        PromiseState::Rejected { value, host_error } => {
                            Some(Err((value.clone(), host_error.clone())))
                        }
                        PromiseState::Pending { .. } | PromiseState::Deferred { .. } => None,
                    }
                };

                match snapshot {
                    Some(Ok(JsValue::Promise(chained))) => {
                        promise = chained;
                        continue;
                    }
                    Some(Ok(v)) => return Ok(v),
                    Some(Err((value, host_error))) => {
                        return match host_error {
                            Some(SandboxError::HttpError(msg)) => Err(SandboxError::HttpError(msg)),
                            Some(err) if !is_catchable(&err) => Err(err),
                            _ => Err(self.throw_value(value)),
                        };
                    }
                    None => {
                        self.fire_due_timers(depth + 1).await?;
                        // Re-check whether firing due timers settled the promise.
                        let still_pending = matches!(
                            &*promise.lock(),
                            PromiseState::Pending { .. } | PromiseState::Deferred { .. }
                        );
                        if !still_pending {
                            continue;
                        }
                        if let Some(next_at) = self.next_timer_instant() {
                            self.host.begin_wait();
                            let wait = next_at.saturating_duration_since(Instant::now());
                            if wait > self.host.remaining_duration() {
                                self.cancel_all_timers();
                                return Err(self.host.overall_timeout());
                            }
                            if !wait.is_zero() {
                                tokio::time::sleep(wait).await;
                            }
                            continue;
                        }
                        // Unresolved promise with no active timers: wait for deadline.
                        self.host.begin_wait();
                        let rem = self.host.remaining_duration();
                        if !rem.is_zero() {
                            tokio::time::sleep(rem).await;
                        }
                        self.cancel_all_timers();
                        return Err(self.host.overall_timeout());
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::parser::parse_program;
    use ou_http_kit::SsrfPolicy;

    fn evaluator() -> Evaluator {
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
        let root = evaluator.create_root_env(&Value::Null)?;
        let watched = Arc::downgrade(&root);
        let returned = evaluator.run_program(&program, root).await?;
        assert!(returned.strict_eq(&JsValue::Number(4.0)));
        assert!(
            watched.upgrade().is_some(),
            "the functions keep the scope while the run lasts"
        );
        drop(evaluator);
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

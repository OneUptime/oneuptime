//! Bounded async ECMAScript evaluator enforcing wall-clock deadlines, instruction fuel,
//! memory budgets, recursion limits, and host capability bridges.

use crate::crypto_host::{
    random_bytes, random_bytes_size_error, random_int, random_uuid, HashAlgorithm, Hasher,
    MAX_CRYPTO_INPUT_CHARS, MAX_RANDOM_BYTES,
};
use crate::error::SandboxError;
use crate::host::{HostRuntime, MAX_LOG_MESSAGE_CHARACTERS};
use crate::http_bridge::{
    json_is_truthy, resolve_request_target, validate_and_strip_config, HttpBridgeRequest,
    HttpBridgeResponse, HttpCallSize,
};
use crate::js::ast::{
    ArrayItem, ArrayPatternItem, AssignOp, BinOp, BindingPattern, ClassDef, Expr, FnDef,
    MemberKind, ObjEntry, ObjectPatternItem, Param, Stmt, TemplatePart, UnaryOp, VarKind,
};
use crate::js::axios;
use crate::js::date;
use crate::js::heap::{
    bump_nesting_epoch, JsArrayData, JsObjectData, ObjectProto, Shared, SharedCell, Tracked,
    OBJECT_ENTRY_BYTES,
};
use crate::js::json;
use crate::js::parser::{parse_param_list_str, parse_program};
use crate::js::regexp::{expand_replacement, JsRegExp, RegExpMatch};
use crate::js::utf16::{
    char_string_at, code_point_at, code_unit_at, utf16_ends_with, utf16_index_of,
    utf16_last_index_of, utf16_len, utf16_slice, utf16_starts_with, utf16_units_as_strings,
};
use crate::js::value::{
    check_nesting_at, string_to_number, Builtin, BuiltinProto, DeferredPromiseOp, EnvFrame,
    HashData, HashInput, HashState, JsClass, JsFunction, JsValue, NativeHandle, PromiseReaction,
    PromiseState, SuperClass,
};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::Utc;
use parking_lot::Mutex;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::mem::size_of;
use std::pin::Pin;
use std::sync::{Arc, Weak};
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

#[derive(Debug)]
enum ControlFlow {
    None,
    Return(JsValue),
    Break,
    Continue,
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
}

impl Drop for Evaluator {
    fn drop(&mut self) {
        self.microtasks.get_mut().clear();
        self.pending_timers.get_mut().clear();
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
            source: def.source.clone(),
            bound_this: None,
            bound_args: Vec::new(),
            super_class,
            prototype_obj,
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
            "axios".to_string(),
            JsValue::Native(NativeHandle::Axios(None)),
        )?;
        EnvFrame::define(
            &env,
            "crypto".to_string(),
            JsValue::Native(NativeHandle::Crypto),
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
                ControlFlow::None | ControlFlow::Break | ControlFlow::Continue => {}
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
                | Stmt::ForIter { body, .. } => {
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
                if let Some(DeferredPromiseOp::Sleep { timer_id, fire_at }) = deferred_op {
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

    fn exec_stmt<'a>(
        &'a self,
        stmt: &'a Stmt,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<ControlFlow, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            if depth > MAX_RECURSION_DEPTH {
                return Err(stack_exceeded());
            }
            self.host.check_budget(1)?;

            match stmt {
                Stmt::Declarations(declarations) => {
                    for declaration in declarations {
                        self.exec_stmt(declaration, Arc::clone(&env), depth + 1)
                            .await?;
                    }
                    Ok(ControlFlow::None)
                }
                Stmt::VarDecl {
                    kind,
                    pattern,
                    init,
                } => {
                    let val = match init {
                        Some(expr) => self.eval_expr(expr, Arc::clone(&env), depth + 1).await?,
                        None => {
                            // `var x;` without initializer must NOT overwrite an existing value.
                            if *kind == VarKind::Var {
                                if let BindingPattern::Ident(name) = pattern {
                                    EnvFrame::define_var(
                                        &env,
                                        name.clone(),
                                        JsValue::Undefined,
                                        true,
                                    )?;
                                    return Ok(ControlFlow::None);
                                }
                            }
                            JsValue::Undefined
                        }
                    };
                    self.bind_pattern(pattern, val, init.as_ref(), Some(*kind), &env, depth + 1)
                        .await?;
                    Ok(ControlFlow::None)
                }
                Stmt::FnDecl { name, def } => {
                    let func = self.make_function(def, &env, None);
                    EnvFrame::define(&env, name.clone(), JsValue::Function(func))?;
                    Ok(ControlFlow::None)
                }
                Stmt::ClassDecl(class_def) => {
                    let class = self
                        .eval_class(class_def, Arc::clone(&env), depth + 1)
                        .await?;
                    if let Some(name) = &class_def.name {
                        EnvFrame::define(&env, name.clone(), JsValue::Class(class))?;
                    }
                    Ok(ControlFlow::None)
                }
                Stmt::Block(stmts) => {
                    let child = EnvFrame::child(env);
                    self.exec_block(stmts, child, depth + 1).await
                }
                Stmt::Expr(expr) => {
                    let _ = self.eval_expr(expr, env, depth + 1).await?;
                    Ok(ControlFlow::None)
                }
                Stmt::If {
                    cond,
                    then_branch,
                    else_branch,
                } => {
                    let c = self.eval_expr(cond, Arc::clone(&env), depth + 1).await?;
                    if c.is_truthy() {
                        self.exec_stmt(then_branch, env, depth + 1).await
                    } else if let Some(else_stmt) = else_branch {
                        self.exec_stmt(else_stmt, env, depth + 1).await
                    } else {
                        Ok(ControlFlow::None)
                    }
                }
                Stmt::While { cond, body } => {
                    loop {
                        self.host.check_budget(1)?;
                        let c = self.eval_expr(cond, Arc::clone(&env), depth + 1).await?;
                        if !c.is_truthy() {
                            break;
                        }
                        match self.exec_stmt(body, Arc::clone(&env), depth + 1).await? {
                            ControlFlow::None | ControlFlow::Continue => {}
                            ControlFlow::Break => break,
                            cf @ (ControlFlow::Return(_) | ControlFlow::Throw(_)) => {
                                return Ok(cf);
                            }
                        }
                    }
                    Ok(ControlFlow::None)
                }
                Stmt::DoWhile { body, cond } => {
                    loop {
                        self.host.check_budget(1)?;
                        match self.exec_stmt(body, Arc::clone(&env), depth + 1).await? {
                            ControlFlow::None | ControlFlow::Continue => {}
                            ControlFlow::Break => break,
                            cf @ (ControlFlow::Return(_) | ControlFlow::Throw(_)) => {
                                return Ok(cf);
                            }
                        }
                        let c = self.eval_expr(cond, Arc::clone(&env), depth + 1).await?;
                        if !c.is_truthy() {
                            break;
                        }
                    }
                    Ok(ControlFlow::None)
                }
                Stmt::For {
                    init,
                    cond,
                    update,
                    body,
                } => {
                    let mut loop_env = EnvFrame::child(env);
                    if let Some(init_stmt) = init {
                        self.exec_stmt(init_stmt, Arc::clone(&loop_env), depth + 1)
                            .await?;
                    }
                    loop {
                        self.host.check_budget(1)?;
                        if let Some(cond_expr) = cond {
                            let c = self
                                .eval_expr(cond_expr, Arc::clone(&loop_env), depth + 1)
                                .await?;
                            if !c.is_truthy() {
                                break;
                            }
                        }
                        match self
                            .exec_stmt(body, Arc::clone(&loop_env), depth + 1)
                            .await?
                        {
                            ControlFlow::None | ControlFlow::Continue => {}
                            ControlFlow::Break => break,
                            cf @ (ControlFlow::Return(_) | ControlFlow::Throw(_)) => {
                                return Ok(cf);
                            }
                        }
                        // Only block-scoped `let`/`const` bindings in `loop_env` get
                        // fresh per-iteration copies; `var` bindings live in the
                        // enclosing function scope and are naturally shared.
                        if !loop_env.lock().vars.is_empty() {
                            loop_env = EnvFrame::copy_of(&loop_env);
                        }
                        if let Some(upd) = update {
                            let _ = self
                                .eval_expr(upd, Arc::clone(&loop_env), depth + 1)
                                .await?;
                        }
                    }
                    Ok(ControlFlow::None)
                }
                Stmt::ForIter {
                    binding_kind,
                    binding,
                    is_of,
                    target,
                    body,
                } => {
                    let val = self.eval_expr(target, Arc::clone(&env), depth + 1).await?;
                    let items: Vec<JsValue> = if *is_of {
                        self.iterated(val)?.ok_or_else(|| not_iterable(target))?
                    } else {
                        match val {
                            JsValue::Object(cell) => {
                                let keys = cell.lock().enumerable_keys_cloned();
                                let bytes: usize = keys.iter().map(String::len).sum();
                                self.ensure_room_for_strings(bytes, keys.len())?;
                                keys.into_iter().map(JsValue::string).collect()
                            }
                            other => {
                                let count = match other {
                                    JsValue::Array(cell) => cell.len(),
                                    JsValue::String(s) => utf16_len(&s),
                                    _ => 0,
                                };
                                let digits = count.to_string().len();
                                self.ensure_room_for_strings(digits.saturating_mul(count), count)?;
                                (0..count).map(|i| JsValue::string(i.to_string())).collect()
                            }
                        }
                    };
                    let item_name = Expr::Ident(".for".to_string());
                    for item in items {
                        self.host.check_budget(1)?;
                        let iter_env = match binding_kind {
                            Some(VarKind::Const | VarKind::Let) => {
                                EnvFrame::child(Arc::clone(&env))
                            }
                            Some(VarKind::Var) | None => Arc::clone(&env),
                        };
                        self.bind_pattern(
                            binding,
                            item,
                            Some(&item_name),
                            *binding_kind,
                            &iter_env,
                            depth + 1,
                        )
                        .await?;
                        match self.exec_stmt(body, iter_env, depth + 1).await? {
                            ControlFlow::None | ControlFlow::Continue => {}
                            ControlFlow::Break => break,
                            cf @ (ControlFlow::Return(_) | ControlFlow::Throw(_)) => {
                                return Ok(cf);
                            }
                        }
                    }
                    Ok(ControlFlow::None)
                }
                Stmt::Switch {
                    discriminant,
                    cases,
                } => {
                    let disc = self
                        .eval_expr(discriminant, Arc::clone(&env), depth + 1)
                        .await?;
                    let mut matched_idx = None;
                    let mut default_idx = None;
                    for (idx, arm) in cases.iter().enumerate() {
                        if let Some(test_expr) = &arm.test {
                            let test_val = self
                                .eval_expr(test_expr, Arc::clone(&env), depth + 1)
                                .await?;
                            if disc.strict_eq(&test_val) {
                                matched_idx = Some(idx);
                                break;
                            }
                        } else {
                            default_idx = Some(idx);
                        }
                    }
                    if let Some(start) = matched_idx.or(default_idx) {
                        for arm in &cases[start..] {
                            match self
                                .exec_block(&arm.body, Arc::clone(&env), depth + 1)
                                .await?
                            {
                                ControlFlow::None => {}
                                ControlFlow::Break => break,
                                cf => return Ok(cf),
                            }
                        }
                    }
                    Ok(ControlFlow::None)
                }
                Stmt::Try {
                    try_block,
                    catch_clause,
                    finally_block,
                } => {
                    let try_env = EnvFrame::child(Arc::clone(&env));
                    let mut outcome = self.exec_block(try_block, try_env, depth + 1).await;
                    if let Some((binding, catch_body)) = catch_clause {
                        let caught = match outcome {
                            Ok(ControlFlow::Throw(ref mut thrown)) => {
                                Some(std::mem::replace(thrown, JsValue::Undefined))
                            }
                            Err(
                                SandboxError::RuntimeError(ref message)
                                | SandboxError::HttpError(ref message),
                            ) => Some(self.caught_value(message)),
                            _ => None,
                        };
                        if let Some(caught) = caught {
                            let catch_env = EnvFrame::child(Arc::clone(&env));
                            outcome = async {
                                if let Some(name) = binding {
                                    EnvFrame::define(&catch_env, name.clone(), caught)?;
                                }
                                self.exec_block(catch_body, catch_env, depth + 1).await
                            }
                            .await;
                        }
                    }
                    let Some(fin_body) = finally_block else {
                        return outcome;
                    };
                    if matches!(outcome, Err(ref error) if !is_catchable(error)) {
                        return outcome;
                    }
                    let in_flight = self.thrown.lock().take();
                    let fin_env = EnvFrame::child(env);
                    match self.exec_block(fin_body, fin_env, depth + 1).await? {
                        ControlFlow::None => {
                            *self.thrown.lock() = in_flight;
                            outcome
                        }
                        fin_cf => Ok(fin_cf),
                    }
                }
                Stmt::Return(expr) => {
                    let val = match expr {
                        Some(e) => self.eval_expr(e, env, depth + 1).await?,
                        None => JsValue::Undefined,
                    };
                    Ok(ControlFlow::Return(val))
                }
                Stmt::Throw(expr) => {
                    let val = self.eval_expr(expr, env, depth + 1).await?;
                    Ok(ControlFlow::Throw(val))
                }
                Stmt::Break => Ok(ControlFlow::Break),
                Stmt::Continue => Ok(ControlFlow::Continue),
            }
        })
    }

    async fn exec_block(
        &self,
        stmts: &[Stmt],
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<ControlFlow, SandboxError> {
        self.hoist_functions(stmts, &env)?;
        for stmt in stmts {
            let cf = self.exec_stmt(stmt, Arc::clone(&env), depth + 1).await?;
            if !matches!(cf, ControlFlow::None) {
                return Ok(cf);
            }
        }
        Ok(ControlFlow::None)
    }

    /// Binds or assigns `pattern` to `value`.
    /// `kind = Some(VarKind::Const | Let)` defines in `env`;
    /// `kind = Some(VarKind::Var)` writes in nearest enclosing function scope;
    /// `kind = None` assigns to existing variables (`EnvFrame::set`).
    fn bind_pattern<'a>(
        &'a self,
        pattern: &'a BindingPattern,
        value: JsValue,
        source: Option<&'a Expr>,
        kind: Option<VarKind>,
        env: &'a Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<(), SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            if depth > MAX_RECURSION_DEPTH {
                return Err(stack_exceeded());
            }
            match pattern {
                BindingPattern::Ident(name) => match kind {
                    Some(VarKind::Const | VarKind::Let) => {
                        EnvFrame::define(env, name.clone(), value)
                    }
                    Some(VarKind::Var) => EnvFrame::define_var(env, name.clone(), value, false),
                    None => EnvFrame::set(env, name, value),
                },
                BindingPattern::Object(items) => {
                    if matches!(value, JsValue::Null | JsValue::Undefined) {
                        let named = source.map(source_text).unwrap_or_default();
                        let kind_str = value.to_js_string();
                        let first_key = items.iter().find_map(|item| match item {
                            ObjectPatternItem::Prop { key, .. } => Some(key.as_str()),
                            ObjectPatternItem::Rest(_) => None,
                        });
                        return Err(SandboxError::RuntimeError(match first_key {
                            Some(key) => format!(
                                "TypeError: Cannot destructure property '{key}' of '{named}' as it is {kind_str}."
                            ),
                            None => format!(
                                "TypeError: Cannot destructure '{named}' as it is {kind_str}."
                            ),
                        }));
                    }
                    let mut excluded: Vec<&str> = Vec::new();
                    for item in items {
                        match item {
                            ObjectPatternItem::Prop {
                                key,
                                pattern: sub_pat,
                                default,
                            } => {
                                excluded.push(key.as_str());
                                let mut prop_val =
                                    self.get_property_async(&value, key, depth + 1).await?;
                                if matches!(prop_val, JsValue::Undefined) {
                                    if let Some(def_expr) = default {
                                        prop_val = self
                                            .eval_expr(def_expr, Arc::clone(env), depth + 1)
                                            .await?;
                                    }
                                }
                                self.bind_pattern(sub_pat, prop_val, None, kind, env, depth + 1)
                                    .await?;
                            }
                            ObjectPatternItem::Rest(rest_name) => {
                                let mut rest_data = JsObjectData::new();
                                for (k, v) in self.own_entries(&value)? {
                                    if !excluded.contains(&k.as_str()) {
                                        rest_data.insert(k, v);
                                    }
                                }
                                let rest_obj = JsValue::object_data(rest_data);
                                self.bind_pattern(
                                    &BindingPattern::Ident(rest_name.clone()),
                                    rest_obj,
                                    None,
                                    kind,
                                    env,
                                    depth + 1,
                                )
                                .await?;
                            }
                        }
                    }
                    Ok(())
                }
                BindingPattern::Array(items_pat) => {
                    let has_rest = items_pat
                        .iter()
                        .any(|item| matches!(item, ArrayPatternItem::Rest(_)));
                    let elements: Vec<JsValue> = match value {
                        JsValue::Array(cell) => cell.snapshot(),
                        JsValue::String(text) => {
                            if has_rest {
                                self.chars_of(&text)?
                            } else {
                                text.chars()
                                    .take(items_pat.len())
                                    .map(|c| JsValue::string(c.to_string()))
                                    .collect()
                            }
                        }
                        JsValue::Bytes(bytes) => {
                            let take_n = if has_rest {
                                bytes.len()
                            } else {
                                items_pat.len()
                            };
                            bytes
                                .iter()
                                .take(take_n)
                                .map(|b| JsValue::Number(f64::from(*b)))
                                .collect()
                        }
                        other => return Err(not_destructurable(&other, source)),
                    };
                    let mut iter = elements.into_iter();
                    for item in items_pat {
                        match item {
                            ArrayPatternItem::Hole => {
                                let _ = iter.next();
                            }
                            ArrayPatternItem::Item {
                                pattern: sub_pat,
                                default,
                            } => {
                                let mut elem = iter.next().unwrap_or(JsValue::Undefined);
                                if matches!(elem, JsValue::Undefined) {
                                    if let Some(def_expr) = default {
                                        elem = self
                                            .eval_expr(def_expr, Arc::clone(env), depth + 1)
                                            .await?;
                                    }
                                }
                                self.bind_pattern(sub_pat, elem, None, kind, env, depth + 1)
                                    .await?;
                            }
                            ArrayPatternItem::Rest(rest_pat) => {
                                let rest_arr = JsValue::array(iter.collect());
                                self.bind_pattern(rest_pat, rest_arr, None, kind, env, depth + 1)
                                    .await?;
                                break;
                            }
                        }
                    }
                    Ok(())
                }
            }
        })
    }

    async fn eval_class(
        &self,
        def: &ClassDef,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<Arc<JsClass>, SandboxError> {
        let super_class = match &def.super_class {
            Some(expr) => {
                let super_val = self.eval_expr(expr, Arc::clone(&env), depth + 1).await?;
                match super_val {
                    JsValue::Class(parent) => Some(SuperClass::User(parent)),
                    JsValue::Native(NativeHandle::BuiltinFn(Builtin::Error(name))) => {
                        Some(SuperClass::Error(name))
                    }
                    JsValue::Null => None,
                    _ => {
                        return Err(SandboxError::RuntimeError(format!(
                            "TypeError: Class extends value {} is not a constructor or null",
                            source_text(expr)
                        )));
                    }
                }
            }
            None => None,
        };

        let constructor = def
            .constructor
            .as_ref()
            .map(|c| self.make_function(c, &env, super_class.clone()));

        let mut methods = HashMap::new();
        let mut getters = HashMap::new();
        let mut setters = HashMap::new();
        let mut static_data = JsObjectData::new();

        for member in &def.members {
            let func = self.make_function(&member.func, &env, super_class.clone());
            if member.is_static {
                match member.kind {
                    MemberKind::Method => {
                        static_data.insert(member.name.clone(), JsValue::Function(func));
                    }
                    MemberKind::Getter => {
                        static_data.define_getter(member.name.clone(), func);
                    }
                    MemberKind::Setter => {
                        static_data.define_setter(member.name.clone(), func);
                    }
                }
            } else {
                match member.kind {
                    MemberKind::Method => {
                        methods.insert(member.name.clone(), func);
                    }
                    MemberKind::Getter => {
                        getters.insert(member.name.clone(), func);
                    }
                    MemberKind::Setter => {
                        setters.insert(member.name.clone(), func);
                    }
                }
            }
        }

        let static_obj = SharedCell::new_object(static_data);
        let mut instance_fields = Vec::new();
        for field in &def.fields {
            if field.is_static {
                let val = match &field.init {
                    Some(init) => self.eval_expr(init, Arc::clone(&env), depth + 1).await?,
                    None => JsValue::Undefined,
                };
                static_obj.insert(field.name.clone(), val);
            } else {
                instance_fields.push(field.clone());
            }
        }

        Ok(Arc::new(JsClass {
            name: def.name.clone().unwrap_or_default(),
            super_class,
            constructor,
            methods,
            getters,
            setters,
            static_obj,
            instance_fields,
            closure: self.closure_over(&env),
            source: def.source.clone(),
        }))
    }

    fn eval_expr<'a>(
        &'a self,
        expr: &'a Expr,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            let (val, _) = self.eval_chain(expr, env, depth).await?;
            Ok(val)
        })
    }

    /// Evaluates `expr`, returning `(value, short_circuited)` where
    /// `short_circuited` is `true` when an optional-chaining step (`?.`)
    /// short-circuited on `null`/`undefined` so enclosing `.prop`/`[k]`/`()`
    /// steps in the same optional chain also yield `undefined`.
    fn eval_chain<'a>(
        &'a self,
        expr: &'a Expr,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> ChainFuture<'a> {
        Box::pin(async move {
            if depth > MAX_RECURSION_DEPTH {
                return Err(stack_exceeded());
            }
            self.host.check_budget(1)?;

            let value = match expr {
                Expr::Undefined => JsValue::Undefined,
                Expr::Null => JsValue::Null,
                Expr::Bool(b) => JsValue::Bool(*b),
                Expr::Number(n) => JsValue::Number(*n),
                Expr::String(s) => {
                    self.host.memory.ensure_room(s.len())?;
                    JsValue::string(s.clone())
                }
                Expr::RegExp { pattern, flags } => {
                    let re = JsRegExp::compile(pattern, flags)?;
                    JsValue::RegExp(re)
                }
                Expr::Template(parts) => {
                    let mut out = String::new();
                    for part in parts {
                        match part {
                            TemplatePart::Text(t) => out.push_str(t),
                            TemplatePart::Expr(e) => {
                                let v = self.eval_expr(e, Arc::clone(&env), depth + 1).await?;
                                out.push_str(&v.to_js_string());
                            }
                        }
                        self.host.memory.ensure_room(out.len())?;
                    }
                    JsValue::string(out)
                }
                Expr::Sequence(exprs) => {
                    let mut value = JsValue::Undefined;
                    for expr in exprs {
                        value = self.eval_expr(expr, Arc::clone(&env), depth + 1).await?;
                    }
                    value
                }
                Expr::Ident(name) => EnvFrame::get(&env, name).ok_or_else(|| not_defined(name))?,
                Expr::This => EnvFrame::get(&env, "this").unwrap_or(JsValue::Undefined),
                Expr::Super => {
                    return Err(SandboxError::SyntaxError(
                        "'super' keyword unexpected here".to_string(),
                    ));
                }
                Expr::Array(items) => {
                    let cell = SharedCell::new_array(JsArrayData::default());
                    for item in items {
                        match item {
                            ArrayItem::Item(e) => {
                                let v = self.eval_expr(e, Arc::clone(&env), depth + 1).await?;
                                cell.edit(|d| d.items.push(v));
                            }
                            ArrayItem::Spread(e) => {
                                let v = self.eval_expr(e, Arc::clone(&env), depth + 1).await?;
                                let items = self.iterated(v)?.ok_or_else(|| not_iterable(e))?;
                                cell.edit(|d| d.items.extend(items));
                            }
                        }
                        self.host.memory.check()?;
                    }
                    JsValue::Array(cell)
                }
                Expr::Object(entries) => {
                    let cell = SharedCell::new_object(JsObjectData::new());
                    for entry in entries {
                        match entry {
                            ObjEntry::Prop(k, e) => {
                                let v = self.eval_expr(e, Arc::clone(&env), depth + 1).await?;
                                cell.insert(k.clone(), v);
                            }
                            ObjEntry::ComputedProp(key_expr, val_expr) => {
                                let key = self
                                    .eval_expr(key_expr, Arc::clone(&env), depth + 1)
                                    .await?
                                    .to_js_string();
                                let v = self
                                    .eval_expr(val_expr, Arc::clone(&env), depth + 1)
                                    .await?;
                                cell.insert(key, v);
                            }
                            ObjEntry::Getter(k, def) => {
                                let func = self.make_function(def, &env, None);
                                cell.edit(|d| d.define_getter(k.clone(), func));
                            }
                            ObjEntry::Setter(k, def) => {
                                let func = self.make_function(def, &env, None);
                                cell.edit(|d| d.define_setter(k.clone(), func));
                            }
                            ObjEntry::Spread(e) => {
                                let spread_entries: Vec<(String, JsValue)> = match self
                                    .eval_expr(e, Arc::clone(&env), depth + 1)
                                    .await?
                                {
                                    JsValue::Object(src) => src.lock().enumerable_entries_cloned(),
                                    other => match self.iterated(other)? {
                                        Some(items) => items
                                            .into_iter()
                                            .enumerate()
                                            .map(|(index, item)| (index.to_string(), item))
                                            .collect(),
                                        None => Vec::new(),
                                    },
                                };
                                for (k, v) in spread_entries {
                                    cell.insert(k, v);
                                }
                            }
                        }
                        self.host.memory.check()?;
                    }
                    JsValue::Object(cell)
                }
                Expr::Function(def) => {
                    let func = self.make_function(def, &env, None);
                    JsValue::Function(func)
                }
                Expr::Class(class_def) => {
                    let class = self
                        .eval_class(class_def, Arc::clone(&env), depth + 1)
                        .await?;
                    JsValue::Class(class)
                }
                Expr::Unary { op, expr } => {
                    if *op == UnaryOp::TypeOf {
                        if let Expr::Ident(name) = expr.as_ref() {
                            let val = EnvFrame::get(&env, name).unwrap_or(JsValue::Undefined);
                            return Ok((JsValue::string(val.type_of().to_string()), false));
                        }
                    }
                    if *op == UnaryOp::Delete {
                        return Ok((self.eval_delete(expr, env, depth + 1).await?, false));
                    }
                    let val = self.eval_expr(expr, env, depth + 1).await?;
                    match op {
                        UnaryOp::Not => JsValue::Bool(!val.is_truthy()),
                        UnaryOp::Neg => JsValue::Number(-val.to_number()),
                        UnaryOp::Plus => JsValue::Number(val.to_number()),
                        UnaryOp::BitNot => JsValue::Number(f64::from(!to_int32(&val))),
                        UnaryOp::TypeOf => JsValue::string(val.type_of().to_string()),
                        UnaryOp::Void => JsValue::Undefined,
                        UnaryOp::Delete => JsValue::Bool(true),
                    }
                }
                Expr::Update {
                    target,
                    increment,
                    prefix,
                } => {
                    self.eval_update(target, *increment, *prefix, env, depth + 1)
                        .await?
                }
                Expr::Binary { op, left, right } => {
                    self.eval_binary(*op, left, right, env, depth + 1).await?
                }
                Expr::Ternary {
                    cond,
                    then_expr,
                    else_expr,
                } => {
                    let c = self.eval_expr(cond, Arc::clone(&env), depth + 1).await?;
                    if c.is_truthy() {
                        self.eval_expr(then_expr, env, depth + 1).await?
                    } else {
                        self.eval_expr(else_expr, env, depth + 1).await?
                    }
                }
                Expr::Assign { target, op, value } => {
                    self.eval_assign(target, *op, value, env, depth + 1).await?
                }
                Expr::DestructureAssign { pattern, value } => {
                    let val = self.eval_expr(value, Arc::clone(&env), depth + 1).await?;
                    self.bind_pattern(pattern, val.clone(), Some(value), None, &env, depth + 1)
                        .await?;
                    val
                }
                Expr::Member {
                    object,
                    property,
                    optional,
                } => {
                    if matches!(object.as_ref(), Expr::Super) {
                        let super_val = self.read_super_property(property, &env, depth + 1).await?;
                        return Ok((super_val, false));
                    }
                    let (obj, short) = self.eval_chain(object, env, depth + 1).await?;
                    if short || (*optional && matches!(obj, JsValue::Null | JsValue::Undefined)) {
                        return Ok((JsValue::Undefined, true));
                    }
                    let val = self.get_property_async(&obj, property, depth + 1).await?;
                    return Ok((val, false));
                }
                Expr::Index {
                    object,
                    index,
                    optional,
                } => {
                    let (obj, short) = self.eval_chain(object, Arc::clone(&env), depth + 1).await?;
                    if short || (*optional && matches!(obj, JsValue::Null | JsValue::Undefined)) {
                        return Ok((JsValue::Undefined, true));
                    }
                    let idx = self.eval_expr(index, env, depth + 1).await?;
                    let val = self.get_index_async(&obj, &idx, depth + 1).await?;
                    return Ok((val, false));
                }
                Expr::Call {
                    callee,
                    args,
                    optional,
                } => {
                    return self
                        .eval_call(callee, args, *optional, env, depth + 1)
                        .await;
                }
                Expr::New { callee, args } => {
                    let target = self.eval_expr(callee, Arc::clone(&env), depth + 1).await?;
                    let eval_args = self.eval_arg_list(args, env, depth + 1).await?;
                    self.eval_new(callee, target, eval_args, depth + 1).await?
                }
                Expr::Await(inner) => {
                    let val = self.eval_expr(inner, env, depth + 1).await?;
                    self.await_value(val, depth + 1).await?
                }
            };
            Ok((value, false))
        })
    }

    async fn eval_delete(
        &self,
        expr: &Expr,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        match expr {
            Expr::Member {
                object, property, ..
            } => {
                let obj = self.eval_expr(object, env, depth).await?;
                Ok(JsValue::Bool(delete_property(&obj, property)))
            }
            Expr::Index { object, index, .. } => {
                let obj = self.eval_expr(object, Arc::clone(&env), depth).await?;
                let idx = self.eval_expr(index, env, depth).await?;
                if let JsValue::Array(cell) = &obj {
                    if let Some(i) = array_index(&idx) {
                        cell.edit(|d| {
                            if let Some(slot) = d.items.get_mut(i) {
                                *slot = JsValue::Undefined;
                            }
                        });
                    }
                    return Ok(JsValue::Bool(true));
                }
                Ok(JsValue::Bool(delete_property(&obj, &idx.to_js_string())))
            }
            _ => {
                let _ = self.eval_expr(expr, env, depth).await?;
                Ok(JsValue::Bool(true))
            }
        }
    }

    async fn eval_update(
        &self,
        target: &Expr,
        increment: bool,
        prefix: bool,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let delta = if increment { 1.0 } else { -1.0 };
        match target {
            Expr::Ident(name) => {
                let old = EnvFrame::get(&env, name)
                    .ok_or_else(|| not_defined(name))?
                    .to_number();
                let next = old + delta;
                EnvFrame::set(&env, name, JsValue::Number(next))?;
                Ok(JsValue::Number(if prefix { next } else { old }))
            }
            Expr::Member {
                object,
                property,
                optional: false,
            } => {
                let obj = self.eval_expr(object, env, depth).await?;
                let old = self
                    .get_property_async(&obj, property, depth)
                    .await?
                    .to_number();
                let next = old + delta;
                self.set_property_async(&obj, property, JsValue::Number(next), 1, depth)
                    .await?;
                Ok(JsValue::Number(if prefix { next } else { old }))
            }
            Expr::Index {
                object,
                index,
                optional: false,
            } => {
                let obj = self.eval_expr(object, Arc::clone(&env), depth).await?;
                let key = self.eval_expr(index, env, depth).await?;
                let old = self.get_index_async(&obj, &key, depth).await?.to_number();
                let next = old + delta;
                self.set_index_async(&obj, &key, JsValue::Number(next), 1, depth)
                    .await?;
                Ok(JsValue::Number(if prefix { next } else { old }))
            }
            _ => Err(invalid_assignment_target()),
        }
    }

    async fn eval_binary(
        &self,
        op: BinOp,
        left_expr: &Expr,
        right_expr: &Expr,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let left = self.eval_expr(left_expr, Arc::clone(&env), depth).await?;
        let decided = match op {
            BinOp::And => !left.is_truthy(),
            BinOp::Or => left.is_truthy(),
            BinOp::Nullish => !matches!(left, JsValue::Null | JsValue::Undefined),
            _ => false,
        };
        if decided {
            return Ok(left);
        }
        let right = self.eval_expr(right_expr, env, depth).await?;
        self.apply_binary_op(op, &left, &right)
    }

    fn apply_binary_op(
        &self,
        op: BinOp,
        left: &JsValue,
        right: &JsValue,
    ) -> Result<JsValue, SandboxError> {
        Ok(match op {
            BinOp::Add => match (left, right) {
                (
                    JsValue::String(_)
                    | JsValue::Array(_)
                    | JsValue::Object(_)
                    | JsValue::RegExp(_)
                    | JsValue::Native(NativeHandle::Date(_)),
                    _,
                )
                | (
                    _,
                    JsValue::String(_)
                    | JsValue::Array(_)
                    | JsValue::Object(_)
                    | JsValue::RegExp(_)
                    | JsValue::Native(NativeHandle::Date(_)),
                ) => {
                    let a = left.to_js_string();
                    let b = right.to_js_string();
                    let total = a.len().saturating_add(b.len());
                    self.host.memory.ensure_room(total)?;
                    let mut out = String::with_capacity(total);
                    out.push_str(&a);
                    out.push_str(&b);
                    JsValue::string(out)
                }
                _ => JsValue::Number(left.to_number() + right.to_number()),
            },
            BinOp::Sub => JsValue::Number(left.to_number() - right.to_number()),
            BinOp::Mul => JsValue::Number(left.to_number() * right.to_number()),
            BinOp::Div => JsValue::Number(left.to_number() / right.to_number()),
            BinOp::Mod => JsValue::Number(left.to_number() % right.to_number()),
            BinOp::Pow => JsValue::Number(js_pow(left.to_number(), right.to_number())),
            BinOp::StrictEq => JsValue::Bool(left.strict_eq(right)),
            BinOp::StrictNe => JsValue::Bool(!left.strict_eq(right)),
            BinOp::LooseEq => JsValue::Bool(left.loose_eq(right)),
            BinOp::LooseNe => JsValue::Bool(!left.loose_eq(right)),
            BinOp::Lt => match (left, right) {
                (JsValue::String(a), JsValue::String(b)) => {
                    JsValue::Bool(utf16_cmp(a, b) == Ordering::Less)
                }
                _ => JsValue::Bool(left.to_number() < right.to_number()),
            },
            BinOp::Le => match (left, right) {
                (JsValue::String(a), JsValue::String(b)) => {
                    JsValue::Bool(utf16_cmp(a, b) != Ordering::Greater)
                }
                _ => JsValue::Bool(left.to_number() <= right.to_number()),
            },
            BinOp::Gt => match (left, right) {
                (JsValue::String(a), JsValue::String(b)) => {
                    JsValue::Bool(utf16_cmp(a, b) == Ordering::Greater)
                }
                _ => JsValue::Bool(left.to_number() > right.to_number()),
            },
            BinOp::Ge => match (left, right) {
                (JsValue::String(a), JsValue::String(b)) => {
                    JsValue::Bool(utf16_cmp(a, b) != Ordering::Less)
                }
                _ => JsValue::Bool(left.to_number() >= right.to_number()),
            },
            BinOp::In => {
                let key = left.to_js_string();
                JsValue::Bool(match right {
                    JsValue::Object(cell) => has_property_in_chain(cell, &key),
                    JsValue::Array(cell) => {
                        key == "length"
                            || array_index(left).is_some_and(|index| index < cell.len())
                            || cell
                                .lock()
                                .extra
                                .as_ref()
                                .is_some_and(|m| m.contains_key(&key))
                    }
                    JsValue::Native(NativeHandle::GlobalThis(weak)) => weak
                        .upgrade()
                        .is_some_and(|env| key != "this" && env.lock().vars.contains_key(&key)),
                    JsValue::Class(class) => class.static_obj.contains_key(&key),
                    JsValue::Function(_)
                    | JsValue::RegExp(_)
                    | JsValue::Promise(_)
                    | JsValue::Native(_)
                    | JsValue::Bytes(_) => false,
                    primitive => {
                        return Err(SandboxError::RuntimeError(format!(
                            "TypeError: Cannot use 'in' operator to search for '{key}' in {}",
                            primitive.to_js_string()
                        )));
                    }
                })
            }
            BinOp::InstanceOf => JsValue::Bool(eval_instanceof(left, right)?),
            BinOp::BitAnd => JsValue::Number(f64::from(to_int32(left) & to_int32(right))),
            BinOp::BitOr => JsValue::Number(f64::from(to_int32(left) | to_int32(right))),
            BinOp::BitXor => JsValue::Number(f64::from(to_int32(left) ^ to_int32(right))),
            BinOp::Shl => JsValue::Number(f64::from(
                to_int32(left).wrapping_shl(to_uint32(right) & 31),
            )),
            BinOp::Shr => JsValue::Number(f64::from(to_int32(left) >> (to_uint32(right) & 31))),
            BinOp::Ushr => JsValue::Number(f64::from(to_uint32(left) >> (to_uint32(right) & 31))),
            BinOp::And | BinOp::Or | BinOp::Nullish => right.clone(),
        })
    }

    async fn eval_assign(
        &self,
        target: &Expr,
        op: AssignOp,
        value_expr: &Expr,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        match target {
            Expr::Ident(name) => {
                if op == AssignOp::Assign {
                    let next = self.eval_expr(value_expr, Arc::clone(&env), depth).await?;
                    EnvFrame::set(&env, name, next.clone())?;
                    return Ok(next);
                }
                let current = EnvFrame::get(&env, name).ok_or_else(|| not_defined(name))?;
                if let (AssignOp::AddAssign, JsValue::String(text)) = (op, &current) {
                    let text = text.clone();
                    drop(current);
                    let added = self.eval_expr(value_expr, Arc::clone(&env), depth).await?;
                    return self.append_var_in_place(name, text, &added, &env);
                }
                let next = self
                    .compute_assigned(current, op, value_expr, Arc::clone(&env), depth)
                    .await?;
                EnvFrame::set(&env, name, next.clone())?;
                Ok(next)
            }
            Expr::Member {
                object,
                property,
                optional: false,
            } => {
                let obj = self.eval_expr(object, Arc::clone(&env), depth).await?;
                let prop_key = JsValue::string(property.as_str());
                let nest_depth = member_chain_depth(target);
                if op == AssignOp::Assign {
                    if matches!(obj, JsValue::Null | JsValue::Undefined) {
                        return Err(cannot_set(&obj, &prop_key));
                    }
                    let next = self.eval_expr(value_expr, env, depth).await?;
                    self.set_property_async(&obj, property, next.clone(), nest_depth, depth)
                        .await?;
                    return Ok(next);
                }
                let current = self.get_property_async(&obj, property, depth).await?;
                if let (AssignOp::AddAssign, JsValue::String(text), JsValue::Object(cell)) =
                    (op, &current, &obj)
                {
                    let has_setter = self.find_setter_for_object(cell, property).is_some();
                    if !has_setter {
                        let text = text.clone();
                        drop(current);
                        let added = self.eval_expr(value_expr, env, depth).await?;
                        return self.append_object_prop_in_place(cell, property, text, &added);
                    }
                }
                let next = self
                    .compute_assigned(current, op, value_expr, env, depth)
                    .await?;
                self.set_property_async(&obj, property, next.clone(), nest_depth, depth)
                    .await?;
                Ok(next)
            }
            Expr::Index {
                object,
                index,
                optional: false,
            } => {
                let obj = self.eval_expr(object, Arc::clone(&env), depth).await?;
                let key = self.eval_expr(index, Arc::clone(&env), depth).await?;
                let nest_depth = member_chain_depth(target);
                if op == AssignOp::Assign {
                    if matches!(obj, JsValue::Null | JsValue::Undefined) {
                        return Err(cannot_set(&obj, &key));
                    }
                    let next = self.eval_expr(value_expr, env, depth).await?;
                    self.set_index_async(&obj, &key, next.clone(), nest_depth, depth)
                        .await?;
                    return Ok(next);
                }
                let current = self.get_index_async(&obj, &key, depth).await?;
                if let (AssignOp::AddAssign, JsValue::String(text)) = (op, &current) {
                    match &obj {
                        JsValue::Object(cell) => {
                            let name = key.to_js_string();
                            if self.find_setter_for_object(cell, &name).is_none() {
                                let text = text.clone();
                                drop(current);
                                let added = self.eval_expr(value_expr, env, depth).await?;
                                return self.append_object_prop_in_place(cell, &name, text, &added);
                            }
                        }
                        JsValue::Array(cell) => {
                            if let Some(idx) = array_index(&key) {
                                let text = text.clone();
                                drop(current);
                                let added = self.eval_expr(value_expr, env, depth).await?;
                                return self.append_array_item_in_place(cell, idx, text, &added);
                            }
                        }
                        _ => {}
                    }
                }
                let next = self
                    .compute_assigned(current, op, value_expr, env, depth)
                    .await?;
                self.set_index_async(&obj, &key, next.clone(), nest_depth, depth)
                    .await?;
                Ok(next)
            }
            _ => Err(invalid_assignment_target()),
        }
    }

    fn append_var_in_place(
        &self,
        name: &str,
        text: Shared<String>,
        added: &JsValue,
        env: &Arc<Mutex<EnvFrame>>,
    ) -> Result<JsValue, SandboxError> {
        let suffix = added.to_js_string();
        self.host
            .memory
            .ensure_room(text.len().saturating_add(suffix.len()))?;
        let res = EnvFrame::with_slot(env, name, |slot| match slot {
            Some(JsValue::String(place)) if Shared::ptr_eq(place, &text) => {
                drop(text);
                place.edit(|s| s.push_str(&suffix));
                Ok(JsValue::String(place.clone()))
            }
            _ => Err(text),
        });
        let next = match res {
            Ok(next) => next,
            Err(text) => {
                let next = self.apply_binary_op(BinOp::Add, &JsValue::String(text), added)?;
                EnvFrame::set(env, name, next.clone())?;
                next
            }
        };
        self.host.memory.check()?;
        Ok(next)
    }

    fn append_object_prop_in_place(
        &self,
        cell: &SharedCell<JsObjectData>,
        key: &str,
        text: Shared<String>,
        added: &JsValue,
    ) -> Result<JsValue, SandboxError> {
        let suffix = added.to_js_string();
        self.host
            .memory
            .ensure_room(text.len().saturating_add(suffix.len()))?;
        let mut guard = cell.lock();
        if guard.frozen {
            return self.apply_binary_op(BinOp::Add, &JsValue::String(text), added);
        }
        let next = match guard.entry_mut(key) {
            Some(JsValue::String(place)) if Shared::ptr_eq(place, &text) => {
                drop(text);
                place.edit(|s| s.push_str(&suffix));
                JsValue::String(place.clone())
            }
            _ => {
                drop(guard);
                let next = self.apply_binary_op(BinOp::Add, &JsValue::String(text), added)?;
                cell.insert(key.to_string(), next.clone());
                next
            }
        };
        self.host.memory.check()?;
        Ok(next)
    }

    fn append_array_item_in_place(
        &self,
        cell: &SharedCell<JsArrayData>,
        idx: usize,
        text: Shared<String>,
        added: &JsValue,
    ) -> Result<JsValue, SandboxError> {
        let suffix = added.to_js_string();
        self.host
            .memory
            .ensure_room(text.len().saturating_add(suffix.len()))?;
        let mut guard = cell.lock();
        let updated = guard.edit(|data| match data.items.get_mut(idx) {
            Some(JsValue::String(place)) if Shared::ptr_eq(place, &text) => {
                drop(text);
                place.edit(|s| s.push_str(&suffix));
                Ok(JsValue::String(place.clone()))
            }
            _ => Err(text),
        });
        drop(guard);
        let next = match updated {
            Ok(val) => val,
            Err(text) => {
                let next = self.apply_binary_op(BinOp::Add, &JsValue::String(text), added)?;
                cell.edit(|data| {
                    if idx >= data.items.len() {
                        data.items.resize(idx + 1, JsValue::Undefined);
                    }
                    data.items[idx] = next.clone();
                });
                next
            }
        };
        self.host.memory.check()?;
        Ok(next)
    }

    async fn compute_assigned(
        &self,
        current: JsValue,
        op: AssignOp,
        value_expr: &Expr,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        match op {
            AssignOp::Assign => self.eval_expr(value_expr, env, depth).await,
            AssignOp::NullishAssign => {
                if matches!(current, JsValue::Null | JsValue::Undefined) {
                    self.eval_expr(value_expr, env, depth).await
                } else {
                    Ok(current)
                }
            }
            AssignOp::OrAssign => {
                if current.is_truthy() {
                    Ok(current)
                } else {
                    self.eval_expr(value_expr, env, depth).await
                }
            }
            AssignOp::AndAssign => {
                if current.is_truthy() {
                    self.eval_expr(value_expr, env, depth).await
                } else {
                    Ok(current)
                }
            }
            AssignOp::AddAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op(BinOp::Add, &current, &rhs)
            }
            AssignOp::SubAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op(BinOp::Sub, &current, &rhs)
            }
            AssignOp::MulAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op(BinOp::Mul, &current, &rhs)
            }
            AssignOp::DivAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op(BinOp::Div, &current, &rhs)
            }
            AssignOp::ModAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op(BinOp::Mod, &current, &rhs)
            }
        }
    }

    fn find_getter_for_object(
        &self,
        cell: &SharedCell<JsObjectData>,
        prop: &str,
    ) -> Option<Arc<JsFunction>> {
        let guard = cell.lock();
        if let Some(g) = guard.own_getter(prop) {
            return Some(g);
        }
        match &guard.proto {
            ObjectProto::Class(class) => class.find_getter(prop),
            ObjectProto::Custom(proto_cell) => {
                let proto = proto_cell.clone();
                drop(guard);
                self.find_getter_for_object(&proto, prop)
            }
            _ => None,
        }
    }

    fn find_setter_for_object(
        &self,
        cell: &SharedCell<JsObjectData>,
        prop: &str,
    ) -> Option<Arc<JsFunction>> {
        let guard = cell.lock();
        if let Some(s) = guard.own_setter(prop) {
            return Some(s);
        }
        match &guard.proto {
            ObjectProto::Class(class) => class.find_setter(prop),
            ObjectProto::Custom(proto_cell) => {
                let proto = proto_cell.clone();
                drop(guard);
                self.find_setter_for_object(&proto, prop)
            }
            _ => None,
        }
    }

    fn get_property_async<'a>(
        &'a self,
        obj: &'a JsValue,
        prop: &'a str,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            if depth > MAX_RECURSION_DEPTH {
                return Err(stack_exceeded());
            }
            match obj {
                JsValue::Null | JsValue::Undefined => Err(SandboxError::RuntimeError(format!(
                    "TypeError: Cannot read properties of {} (reading '{prop}')",
                    obj.to_js_string()
                ))),
                JsValue::Object(cell) => {
                    if let Some(getter) = self.find_getter_for_object(cell, prop) {
                        return self
                            .call_user_fn(&getter, obj.clone(), Vec::new(), depth + 1)
                            .await;
                    }
                    Ok(read_object_property_sync(cell, prop))
                }
                JsValue::Array(cell) => {
                    if prop == "length" {
                        return Ok(JsValue::Number(cell.len() as f64));
                    }
                    if prop == "constructor" {
                        return Ok(JsValue::Native(NativeHandle::ArrayNs));
                    }
                    if let Some(extra) = cell.lock().extra.as_ref().and_then(|m| m.get(prop)) {
                        return Ok(extra.clone());
                    }
                    Ok(JsValue::Undefined)
                }
                JsValue::String(s) => {
                    if prop == "length" {
                        Ok(JsValue::Number(utf16_len(s) as f64))
                    } else if prop == "constructor" {
                        Ok(JsValue::Native(NativeHandle::BuiltinFn(Builtin::String)))
                    } else {
                        Ok(JsValue::Undefined)
                    }
                }
                JsValue::Bytes(b) => {
                    if prop == "length" {
                        Ok(JsValue::Number(b.len() as f64))
                    } else {
                        Ok(JsValue::Undefined)
                    }
                }
                JsValue::RegExp(re) => Ok(match prop {
                    "source" => JsValue::string(re.source.clone()),
                    "flags" => JsValue::string(re.flags.clone()),
                    "global" => JsValue::Bool(re.global),
                    "ignoreCase" => JsValue::Bool(re.ignore_case),
                    "multiline" => JsValue::Bool(re.multiline),
                    "dotAll" => JsValue::Bool(re.dot_all),
                    "unicode" => JsValue::Bool(re.unicode),
                    "sticky" => JsValue::Bool(re.sticky),
                    "lastIndex" => JsValue::Number(re.get_last_index() as f64),
                    "constructor" => JsValue::Native(NativeHandle::RegExpNs),
                    _ => JsValue::Undefined,
                }),
                JsValue::Promise(_) => Ok(match prop {
                    "constructor" => JsValue::Native(NativeHandle::PromiseNs),
                    _ => JsValue::Undefined,
                }),
                JsValue::Function(func) => Ok(match prop {
                    "name" => JsValue::string(func.name.clone().unwrap_or_default()),
                    "length" => JsValue::Number(
                        func.params
                            .iter()
                            .take_while(|p| p.default.is_none() && !p.rest)
                            .count() as f64,
                    ),
                    "constructor" => JsValue::Native(NativeHandle::FunctionNs),
                    "prototype" => func
                        .prototype_obj
                        .as_ref()
                        .map_or(JsValue::Undefined, |cell| JsValue::Object(cell.clone())),
                    _ => JsValue::Undefined,
                }),
                JsValue::Class(class) => {
                    if prop == "name" {
                        return Ok(JsValue::string(class.name.clone()));
                    }
                    if prop == "constructor" {
                        return Ok(JsValue::Native(NativeHandle::FunctionNs));
                    }
                    let static_val = JsValue::Object(class.static_obj.clone());
                    if let Some(getter) = self.find_getter_for_object(&class.static_obj, prop) {
                        return self
                            .call_user_fn(
                                &getter,
                                JsValue::Class(Arc::clone(class)),
                                Vec::new(),
                                depth + 1,
                            )
                            .await;
                    }
                    if let Some(v) = class.static_obj.get(prop) {
                        return Ok(v);
                    }
                    if let Some(SuperClass::User(parent)) = &class.super_class {
                        let parent_val = JsValue::Class(Arc::clone(parent));
                        return self.get_property_async(&parent_val, prop, depth + 1).await;
                    }
                    drop(static_val);
                    Ok(JsValue::Undefined)
                }
                JsValue::Native(handle) => Ok(native_member(handle, prop)),
                JsValue::Number(_) => Ok(if prop == "constructor" {
                    JsValue::Native(NativeHandle::BuiltinFn(Builtin::Number))
                } else {
                    JsValue::Undefined
                }),
                JsValue::Bool(_) => Ok(if prop == "constructor" {
                    JsValue::Native(NativeHandle::BuiltinFn(Builtin::Boolean))
                } else {
                    JsValue::Undefined
                }),
            }
        })
    }

    async fn get_index_async(
        &self,
        obj: &JsValue,
        idx: &JsValue,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        match obj {
            JsValue::Null | JsValue::Undefined => Err(SandboxError::RuntimeError(format!(
                "TypeError: Cannot read properties of {} (reading '{}')",
                obj.to_js_string(),
                idx.to_js_string()
            ))),
            JsValue::Array(cell) => match array_index(idx) {
                Some(index) => Ok(cell
                    .lock()
                    .items
                    .get(index)
                    .cloned()
                    .unwrap_or(JsValue::Undefined)),
                None => {
                    self.get_property_async(obj, &idx.to_js_string(), depth)
                        .await
                }
            },
            JsValue::String(s) => match array_index(idx) {
                Some(index) => Ok(char_string_at(s, index)
                    .map(JsValue::string)
                    .unwrap_or(JsValue::Undefined)),
                None => {
                    self.get_property_async(obj, &idx.to_js_string(), depth)
                        .await
                }
            },
            JsValue::Bytes(b) => match array_index(idx) {
                Some(index) => Ok(b
                    .get(index)
                    .map(|byte| JsValue::Number(f64::from(*byte)))
                    .unwrap_or(JsValue::Undefined)),
                None => {
                    self.get_property_async(obj, &idx.to_js_string(), depth)
                        .await
                }
            },
            _ => {
                self.get_property_async(obj, &idx.to_js_string(), depth)
                    .await
            }
        }
    }

    async fn set_property_async(
        &self,
        obj: &JsValue,
        prop: &str,
        value: JsValue,
        nest_depth: usize,
        depth: usize,
    ) -> Result<(), SandboxError> {
        match obj {
            JsValue::Null | JsValue::Undefined => Err(cannot_set(obj, &JsValue::string(prop))),
            JsValue::Object(cell) => {
                if let Some(setter) = self.find_setter_for_object(cell, prop) {
                    let _ = self
                        .call_user_fn(&setter, obj.clone(), vec![value], depth + 1)
                        .await?;
                    return Ok(());
                }
                if cell.lock().frozen {
                    return Ok(());
                }
                check_nesting_at(&value, nest_depth)?;
                cell.insert(prop.to_string(), value);
                self.host.memory.check()
            }
            JsValue::Array(cell) => {
                if prop == "length" {
                    let n = value.to_number();
                    if !n.is_finite() || n.fract() != 0.0 || !(0.0..=4_294_967_295.0).contains(&n) {
                        return Err(SandboxError::RuntimeError(
                            "RangeError: Invalid array length".to_string(),
                        ));
                    }
                    let new_len = n as usize;
                    let cur_len = cell.len();
                    if new_len > cur_len {
                        self.host.memory.ensure_room(
                            (new_len - cur_len).saturating_mul(size_of::<JsValue>()),
                        )?;
                    }
                    cell.edit(|d| d.items.resize(new_len, JsValue::Undefined));
                    return self.host.memory.check();
                }
                if let Some(index) = array_index(&JsValue::string(prop)) {
                    return self.set_array_index(cell, index, value, nest_depth);
                }
                Ok(())
            }
            JsValue::RegExp(re) => {
                if prop == "lastIndex" {
                    let n = value.to_number();
                    let idx = if n.is_finite() && n >= 0.0 {
                        n as usize
                    } else {
                        0
                    };
                    re.set_last_index(idx);
                }
                Ok(())
            }
            JsValue::Class(class) => {
                if let Some(setter) = self.find_setter_for_object(&class.static_obj, prop) {
                    let _ = self
                        .call_user_fn(&setter, obj.clone(), vec![value], depth + 1)
                        .await?;
                    return Ok(());
                }
                check_nesting_at(&value, nest_depth)?;
                class.static_obj.insert(prop.to_string(), value);
                self.host.memory.check()
            }
            JsValue::Native(NativeHandle::GlobalThis(weak)) => {
                if let Some(root) = weak.upgrade() {
                    EnvFrame::define(&root, prop.to_string(), value)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    async fn set_index_async(
        &self,
        obj: &JsValue,
        key: &JsValue,
        value: JsValue,
        nest_depth: usize,
        depth: usize,
    ) -> Result<(), SandboxError> {
        match obj {
            JsValue::Null | JsValue::Undefined => Err(cannot_set(obj, key)),
            JsValue::Array(cell) => {
                if let Some(index) = array_index(key) {
                    self.set_array_index(cell, index, value, nest_depth)
                } else {
                    self.set_property_async(obj, &key.to_js_string(), value, nest_depth, depth)
                        .await
                }
            }
            _ => {
                self.set_property_async(obj, &key.to_js_string(), value, nest_depth, depth)
                    .await
            }
        }
    }

    fn set_array_index(
        &self,
        cell: &SharedCell<JsArrayData>,
        index: usize,
        value: JsValue,
        nest_depth: usize,
    ) -> Result<(), SandboxError> {
        check_nesting_at(&value, nest_depth)?;
        let cur_len = cell.len();
        if index >= cur_len {
            self.host
                .memory
                .ensure_room((index + 1 - cur_len).saturating_mul(size_of::<JsValue>()))?;
        }
        let is_cont = matches!(value, JsValue::Array(_) | JsValue::Object(_));
        cell.edit(|d| {
            if index >= d.items.len() {
                d.items.resize(index + 1, JsValue::Undefined);
            }
            d.items[index] = value;
        });
        if is_cont {
            bump_nesting_epoch();
        }
        self.host.memory.check()
    }

    async fn read_super_property(
        &self,
        prop: &str,
        env: &Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let this_val = EnvFrame::get(env, "this").unwrap_or(JsValue::Undefined);
        let Some(super_val) = EnvFrame::get(env, "__super__") else {
            return Err(SandboxError::RuntimeError(
                "ReferenceError: Must call super in derived class".to_string(),
            ));
        };
        match super_val {
            JsValue::Class(parent) => {
                if matches!(this_val, JsValue::Class(_)) {
                    let parent_val = JsValue::Class(parent);
                    return self.get_property_async(&parent_val, prop, depth).await;
                }
                if let Some(getter) = parent.find_getter(prop) {
                    return self
                        .call_user_fn(&getter, this_val, Vec::new(), depth)
                        .await;
                }
                if let Some(method) = parent.find_method(prop) {
                    return Ok(JsValue::Function(method));
                }
                Ok(JsValue::Undefined)
            }
            _ => Ok(JsValue::Undefined),
        }
    }

    async fn eval_arg_list(
        &self,
        items: &[ArrayItem],
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<Vec<JsValue>, SandboxError> {
        let mut out = Vec::new();
        for item in items {
            match item {
                ArrayItem::Item(e) => {
                    out.push(self.eval_expr(e, Arc::clone(&env), depth).await?);
                }
                ArrayItem::Spread(e) => {
                    let v = self.eval_expr(e, Arc::clone(&env), depth).await?;
                    out.extend(self.iterated(v)?.ok_or_else(spread_not_iterable)?);
                }
            }
        }
        Ok(out)
    }

    async fn eval_call(
        &self,
        callee: &Expr,
        arg_exprs: &[ArrayItem],
        optional: bool,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<(JsValue, bool), SandboxError> {
        // `super(...args)` inside a derived class constructor
        if matches!(callee, Expr::Super) {
            let args = self
                .eval_arg_list(arg_exprs, Arc::clone(&env), depth)
                .await?;
            let this_val = EnvFrame::get(&env, "this").unwrap_or(JsValue::Undefined);
            let Some(super_val) = EnvFrame::get(&env, "__super__") else {
                return Err(SandboxError::RuntimeError(
                    "ReferenceError: super() called outside derived class constructor".to_string(),
                ));
            };
            match super_val {
                JsValue::Class(parent) => {
                    self.run_class_constructor(&parent, this_val.clone(), args, depth + 1)
                        .await?;
                }
                JsValue::Native(NativeHandle::BuiltinFn(Builtin::Error(_))) => {
                    if let JsValue::Object(cell) = &this_val {
                        let msg = args
                            .first()
                            .filter(|v| !matches!(v, JsValue::Undefined))
                            .map(JsValue::to_js_string)
                            .unwrap_or_default();
                        cell.insert_non_enumerable("message".to_string(), JsValue::string(msg));
                    }
                }
                _ => {}
            }
            return Ok((this_val, false));
        }

        // Member call: `obj.method(args...)` / `obj?.method(args...)` / `obj.method?.(args...)`
        // Evaluates `obj` BEFORE `args` (exact ECMAScript order, #14165).
        if let Expr::Member {
            object,
            property,
            optional: mem_opt,
        } = callee
        {
            if matches!(object.as_ref(), Expr::Super) {
                let method_val = self.read_super_property(property, &env, depth + 1).await?;
                if optional && matches!(method_val, JsValue::Null | JsValue::Undefined) {
                    return Ok((JsValue::Undefined, true));
                }
                let this_val = EnvFrame::get(&env, "this").unwrap_or(JsValue::Undefined);
                let args = self.eval_arg_list(arg_exprs, env, depth).await?;
                let res = self
                    .call_value(
                        &method_val,
                        this_val,
                        args,
                        depth,
                        Callee::Method(object, property),
                    )
                    .await?;
                return Ok((res, false));
            }

            let (target, short) = self.eval_chain(object, Arc::clone(&env), depth).await?;
            if short || (*mem_opt && matches!(target, JsValue::Null | JsValue::Undefined)) {
                return Ok((JsValue::Undefined, true));
            }
            if matches!(target, JsValue::Null | JsValue::Undefined) {
                return Err(SandboxError::RuntimeError(format!(
                    "TypeError: Cannot read properties of {} (reading '{property}')",
                    target.to_js_string()
                )));
            }
            // For objects and classes, resolve the callable property BEFORE evaluating args
            // (matching V8 evaluation order and `o.f?.()` short-circuiting).
            if let JsValue::Object(_) | JsValue::Class(_) = &target {
                let prop_val = self.get_property_async(&target, property, depth).await?;
                if optional && matches!(prop_val, JsValue::Null | JsValue::Undefined) {
                    return Ok((JsValue::Undefined, true));
                }
                let args = self.eval_arg_list(arg_exprs, env, depth).await?;
                if prop_val.is_function() {
                    let res = self
                        .call_value(
                            &prop_val,
                            target,
                            args,
                            depth,
                            Callee::Method(object, property),
                        )
                        .await?;
                    return Ok((res, false));
                }
                // Fall through to Object.prototype methods (hasOwnProperty, toString, valueOf)
                if let JsValue::Object(_) = &target {
                    if let Some(res) = self.try_call_object_proto(&target, property, &args)? {
                        return Ok((res, false));
                    }
                }
                return Err(Callee::Method(object, property).not_a_function());
            }
            // Optional call check for primitive/native methods (`d.missing?.()`)
            if optional && !has_builtin_method(&target, property) {
                return Ok((JsValue::Undefined, true));
            }
            let args = self.eval_arg_list(arg_exprs, env, depth).await?;
            let res = self
                .call_method(object, target, property, args, depth)
                .await?;
            return Ok((res, false));
        }

        // Computed method call: `obj[key](args...)` — preserves `this = obj` and eval order!
        if let Expr::Index {
            object,
            index,
            optional: idx_opt,
        } = callee
        {
            let (target, short) = self.eval_chain(object, Arc::clone(&env), depth).await?;
            if short || (*idx_opt && matches!(target, JsValue::Null | JsValue::Undefined)) {
                return Ok((JsValue::Undefined, true));
            }
            if matches!(target, JsValue::Null | JsValue::Undefined) {
                let key = self.eval_expr(index, env, depth).await?;
                return Err(SandboxError::RuntimeError(format!(
                    "TypeError: Cannot read properties of {} (reading '{}')",
                    target.to_js_string(),
                    key.to_js_string()
                )));
            }
            let key = self.eval_expr(index, Arc::clone(&env), depth).await?;
            let key_str = key.to_js_string();
            // For arrays indexed by number (e.g. `arr[0]()`), fetch element and call directly.
            if let JsValue::Array(_) = &target {
                if array_index(&key).is_some() {
                    let elem = self.get_index_async(&target, &key, depth).await?;
                    if optional && matches!(elem, JsValue::Null | JsValue::Undefined) {
                        return Ok((JsValue::Undefined, true));
                    }
                    let args = self.eval_arg_list(arg_exprs, env, depth).await?;
                    let res = self
                        .call_value(&elem, target, args, depth, Callee::Value(callee))
                        .await?;
                    return Ok((res, false));
                }
            }
            if let JsValue::Object(_) | JsValue::Class(_) = &target {
                let prop_val = self.get_property_async(&target, &key_str, depth).await?;
                if optional && matches!(prop_val, JsValue::Null | JsValue::Undefined) {
                    return Ok((JsValue::Undefined, true));
                }
                let args = self.eval_arg_list(arg_exprs, env, depth).await?;
                if prop_val.is_function() {
                    let res = self
                        .call_value(&prop_val, target, args, depth, Callee::Value(callee))
                        .await?;
                    return Ok((res, false));
                }
                if let JsValue::Object(_) = &target {
                    if let Some(res) = self.try_call_object_proto(&target, &key_str, &args)? {
                        return Ok((res, false));
                    }
                }
                return Err(Callee::Value(callee).not_a_function());
            }
            if optional && !has_builtin_method(&target, &key_str) {
                return Ok((JsValue::Undefined, true));
            }
            let args = self.eval_arg_list(arg_exprs, env, depth).await?;
            let res = self
                .call_method_with_callee(target, &key_str, args, depth, Callee::Value(callee))
                .await?;
            return Ok((res, false));
        }

        let (func_val, short) = self.eval_chain(callee, Arc::clone(&env), depth).await?;
        if short || (optional && matches!(func_val, JsValue::Null | JsValue::Undefined)) {
            return Ok((JsValue::Undefined, true));
        }
        let args = self.eval_arg_list(arg_exprs, env, depth).await?;
        let res = self
            .call_value(
                &func_val,
                JsValue::Undefined,
                args,
                depth,
                Callee::Value(callee),
            )
            .await?;
        Ok((res, false))
    }

    fn try_call_object_proto(
        &self,
        target: &JsValue,
        method: &str,
        args: &[JsValue],
    ) -> Result<Option<JsValue>, SandboxError> {
        let JsValue::Object(cell) = target else {
            return Ok(None);
        };
        if matches!(cell.lock().proto, ObjectProto::Null) {
            return Ok(None);
        }
        Ok(match method {
            "hasOwnProperty" => {
                let key = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                Some(JsValue::Bool(cell.contains_key(&key)))
            }
            "toString" => Some(JsValue::string(target.to_js_string())),
            "valueOf" => Some(target.clone()),
            _ => None,
        })
    }

    fn call_value<'a>(
        &'a self,
        func: &'a JsValue,
        this_val: JsValue,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            match func {
                JsValue::Function(func) => self.call_user_fn(func, this_val, args, depth + 1).await,
                JsValue::Class(class) => Err(SandboxError::RuntimeError(format!(
                    "TypeError: Class constructor {} cannot be invoked without 'new'",
                    class.name
                ))),
                JsValue::Native(NativeHandle::Axios(defaults)) => {
                    let mut args = args.into_iter();
                    let config = match args.next() {
                        Some(config @ (JsValue::Object(_) | JsValue::Array(_) | JsValue::Null)) => {
                            config
                        }
                        url => {
                            let mut data = match args.next() {
                                Some(JsValue::Object(cell)) => JsObjectData::from_entries(
                                    cell.lock().enumerable_entries_cloned(),
                                ),
                                _ => JsObjectData::new(),
                            };
                            data.insert("url".to_string(), url.unwrap_or(JsValue::Undefined));
                            JsValue::object_data(data)
                        }
                    };
                    self.call_axios_promise(defaults.as_deref(), "request", vec![config])
                        .await
                }
                JsValue::Native(NativeHandle::ArrayNs) => self.construct_array(args),
                JsValue::Native(NativeHandle::ObjectNs) => Ok(match args.into_iter().next() {
                    None | Some(JsValue::Undefined | JsValue::Null) => JsValue::empty_object(),
                    Some(v) => v,
                }),
                JsValue::Native(NativeHandle::RegExpNs) => self.construct_regexp(args),
                JsValue::Native(NativeHandle::FunctionNs) => self.construct_function(args),
                JsValue::Native(NativeHandle::DateNs) => Ok(JsValue::string(date::display_string(
                    Utc::now().timestamp_millis() as f64,
                ))),
                JsValue::Native(NativeHandle::PromiseResolve(promise)) => {
                    let val = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    self.settle_promise_fulfilled(promise, val);
                    Ok(JsValue::Undefined)
                }
                JsValue::Native(NativeHandle::PromiseReject(promise)) => {
                    let val = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    self.settle_promise_rejected(promise, val, None);
                    Ok(JsValue::Undefined)
                }
                JsValue::Native(NativeHandle::BuiltinFn(name)) => {
                    self.call_builtin_fn(*name, args, depth).await
                }
                JsValue::Native(NativeHandle::NativeMethod(pair)) => {
                    let (receiver, method) = pair.as_ref();
                    self.call_native_method(receiver, method, args, depth, callee)
                        .await
                }
                _ => Err(callee.not_a_function()),
            }
        })
    }

    fn construct_array(&self, args: Vec<JsValue>) -> Result<JsValue, SandboxError> {
        if args.len() == 1 {
            if let JsValue::Number(n) = args[0] {
                if !n.is_finite() || n.fract() != 0.0 || !(0.0..=4_294_967_295.0).contains(&n) {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Invalid array length".to_string(),
                    ));
                }
                let len = n as usize;
                self.host
                    .memory
                    .ensure_room(len.saturating_mul(size_of::<JsValue>()))?;
                let arr = JsValue::array(vec![JsValue::Undefined; len]);
                self.host.memory.check()?;
                return Ok(arr);
            }
        }
        Ok(JsValue::array(args))
    }

    fn construct_regexp(&self, args: Vec<JsValue>) -> Result<JsValue, SandboxError> {
        let (pattern, flags) = match (args.first(), args.get(1)) {
            (Some(JsValue::RegExp(re)), None | Some(JsValue::Undefined)) => {
                (re.source.clone(), re.flags.clone())
            }
            (Some(JsValue::RegExp(re)), Some(f)) => (re.source.clone(), f.to_js_string()),
            (None | Some(JsValue::Undefined), f) => (
                String::new(),
                f.filter(|v| !matches!(v, JsValue::Undefined))
                    .map(JsValue::to_js_string)
                    .unwrap_or_default(),
            ),
            (Some(p), f) => (
                p.to_js_string(),
                f.filter(|v| !matches!(v, JsValue::Undefined))
                    .map(JsValue::to_js_string)
                    .unwrap_or_default(),
            ),
        };
        Ok(JsValue::RegExp(JsRegExp::compile(&pattern, &flags)?))
    }

    fn construct_function(&self, args: Vec<JsValue>) -> Result<JsValue, SandboxError> {
        let (params_src, body_src) = match args.split_last() {
            None => (String::new(), String::new()),
            Some((body, param_args)) => {
                let params = param_args
                    .iter()
                    .map(JsValue::to_js_string)
                    .collect::<Vec<_>>()
                    .join(",");
                (params, body.to_js_string())
            }
        };
        let params = parse_param_list_str(&params_src)?;
        let body = parse_program(&body_src)?;
        let root_env = self
            .root_env
            .lock()
            .as_ref()
            .and_then(Weak::upgrade)
            .unwrap_or_else(EnvFrame::root);
        let source = format!("function anonymous({params_src}\n) {{\n{body_src}\n}}");
        let func = Arc::new(JsFunction {
            name: Some("anonymous".to_string()),
            params: Arc::new(params),
            body: Arc::new(body),
            closure: self.closure_over(&root_env),
            is_arrow: false,
            is_async: false,
            source: Some(Arc::new(source)),
            bound_this: None,
            bound_args: Vec::new(),
            super_class: None,
            prototype_obj: Some(SharedCell::new_object(JsObjectData::new())),
        });
        Ok(JsValue::Function(func))
    }

    async fn eval_new(
        &self,
        callee_expr: &Expr,
        target: JsValue,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        match target {
            JsValue::Native(NativeHandle::NativeMethod(pair))
                if matches!(pair.0, NativeHandle::HttpModule { .. }) =>
            {
                let tag = if matches!(pair.0, NativeHandle::HttpModule { is_https: true }) {
                    "__https_agent__"
                } else {
                    "__http_agent__"
                };
                let options = args
                    .into_iter()
                    .next()
                    .filter(JsValue::is_truthy)
                    .unwrap_or_else(JsValue::empty_object);
                let mut obj = JsObjectData::new();
                obj.insert("__agentType".to_string(), JsValue::string(tag.to_string()));
                obj.insert("options".to_string(), options);
                Ok(JsValue::object_data(obj))
            }
            JsValue::Native(NativeHandle::BuiltinFn(Builtin::Error(name))) => {
                Ok(new_error(name, &args))
            }
            JsValue::Native(NativeHandle::DateNs) => {
                Ok(JsValue::Native(NativeHandle::Date(match args.as_slice() {
                    [] => Utc::now().timestamp_millis() as f64,
                    [JsValue::Native(NativeHandle::Date(time))] => *time,
                    [value @ (JsValue::Number(_)
                    | JsValue::Bool(_)
                    | JsValue::Null
                    | JsValue::Undefined)] => date::time_clip(value.to_number()),
                    [value] => date::parse(&value.to_js_string()),
                    numbers => date::from_components(
                        &numbers.iter().map(JsValue::to_number).collect::<Vec<_>>(),
                    ),
                })))
            }
            JsValue::Native(NativeHandle::ArrayNs) => self.construct_array(args),
            JsValue::Native(NativeHandle::ObjectNs) => Ok(match args.into_iter().next() {
                None | Some(JsValue::Undefined | JsValue::Null) => JsValue::empty_object(),
                Some(v) => v,
            }),
            JsValue::Native(NativeHandle::RegExpNs) => self.construct_regexp(args),
            JsValue::Native(NativeHandle::FunctionNs) => self.construct_function(args),
            JsValue::Native(NativeHandle::PromiseNs) => {
                let executor = args.into_iter().next().unwrap_or(JsValue::Undefined);
                if !executor.is_function() {
                    return Err(SandboxError::RuntimeError(format!(
                        "TypeError: Promise resolver {} is not a function",
                        executor.to_js_string()
                    )));
                }
                let promise = PromiseState::new_pending();
                let resolve_fn =
                    JsValue::Native(NativeHandle::PromiseResolve(Arc::clone(&promise)));
                let reject_fn = JsValue::Native(NativeHandle::PromiseReject(Arc::clone(&promise)));
                match self
                    .call_value(
                        &executor,
                        JsValue::Undefined,
                        vec![resolve_fn, reject_fn],
                        depth + 1,
                        Callee::Callback(&executor),
                    )
                    .await
                {
                    Ok(_) => {}
                    Err(err) if is_catchable(&err) => {
                        let val = self.caught_from_error(&err);
                        self.settle_promise_rejected(&promise, val, Some(err));
                    }
                    Err(fatal) => return Err(fatal),
                }
                Ok(JsValue::Promise(promise))
            }
            JsValue::Class(class) => {
                let mut data = JsObjectData::with_proto(ObjectProto::Class(Arc::clone(&class)));
                if let Some(err_name) = class.inherited_error_name() {
                    data.insert_non_enumerable("name".to_string(), JsValue::string(err_name));
                    data.insert_non_enumerable("message".to_string(), JsValue::string(""));
                    data.insert_non_enumerable("stack".to_string(), JsValue::string(err_name));
                }
                let instance = JsValue::object_data(data);
                let result = self
                    .run_class_constructor(&class, instance.clone(), args, depth + 1)
                    .await?;
                if result.is_object() {
                    Ok(result)
                } else {
                    Ok(instance)
                }
            }
            JsValue::Function(func) if !func.is_arrow => {
                let proto = func
                    .prototype_obj
                    .as_ref()
                    .map_or(ObjectProto::Object, |p| ObjectProto::Custom(p.clone()));
                let instance = JsValue::object_data(JsObjectData::with_proto(proto));
                let result = self
                    .call_user_fn(&func, instance.clone(), args, depth + 1)
                    .await?;
                if result.is_object() {
                    Ok(result)
                } else {
                    Ok(instance)
                }
            }
            _ => Err(SandboxError::RuntimeError(format!(
                "TypeError: {} is not a constructor",
                source_text(callee_expr)
            ))),
        }
    }

    fn run_class_constructor<'a>(
        &'a self,
        class: &'a Arc<JsClass>,
        instance: JsValue,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            if depth > MAX_RECURSION_DEPTH {
                return Err(stack_exceeded());
            }
            if class.super_class.is_none() {
                self.init_instance_fields(class, &instance, depth + 1)
                    .await?;
            }
            let result = match &class.constructor {
                Some(ctor) => {
                    let res = self
                        .call_user_fn(ctor, instance.clone(), args, depth + 1)
                        .await?;
                    if class.super_class.is_some() {
                        self.init_instance_fields(class, &instance, depth + 1)
                            .await?;
                    }
                    res
                }
                None => {
                    match &class.super_class {
                        Some(SuperClass::User(parent)) => {
                            let _ = self
                                .run_class_constructor(parent, instance.clone(), args, depth + 1)
                                .await?;
                        }
                        Some(SuperClass::Error(_)) => {
                            if let JsValue::Object(cell) = &instance {
                                let msg = args
                                    .first()
                                    .filter(|v| !matches!(v, JsValue::Undefined))
                                    .map(JsValue::to_js_string)
                                    .unwrap_or_default();
                                cell.insert_non_enumerable(
                                    "message".to_string(),
                                    JsValue::string(msg),
                                );
                            }
                        }
                        None => {}
                    }
                    if class.super_class.is_some() {
                        self.init_instance_fields(class, &instance, depth + 1)
                            .await?;
                    }
                    JsValue::Undefined
                }
            };
            Ok(result)
        })
    }

    async fn init_instance_fields(
        &self,
        class: &Arc<JsClass>,
        instance: &JsValue,
        depth: usize,
    ) -> Result<(), SandboxError> {
        if class.instance_fields.is_empty() {
            return Ok(());
        }
        let field_env = EnvFrame::function_child(Arc::clone(&class.closure));
        EnvFrame::define(&field_env, "this".to_string(), instance.clone())?;
        for field in &class.instance_fields {
            if let JsValue::Object(cell) = instance {
                // Don't overwrite a field already assigned inside the constructor.
                if cell.contains_key(&field.name) {
                    continue;
                }
            }
            let val = match &field.init {
                Some(expr) => {
                    self.eval_expr(expr, Arc::clone(&field_env), depth + 1)
                        .await?
                }
                None => JsValue::Undefined,
            };
            self.set_property_async(instance, &field.name, val, 1, depth + 1)
                .await?;
        }
        Ok(())
    }

    fn call_user_fn<'a>(
        &'a self,
        func: &'a JsFunction,
        this_val: JsValue,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            if depth > MAX_RECURSION_DEPTH {
                return Err(stack_exceeded());
            }
            let fn_env = EnvFrame::function_child(Arc::clone(&func.closure));
            let effective_this = func.bound_this.clone().unwrap_or(this_val);
            if !func.is_arrow {
                EnvFrame::define(&fn_env, "this".to_string(), effective_this)?;
                if let Some(super_cls) = &func.super_class {
                    let super_val = match super_cls {
                        SuperClass::User(parent) => JsValue::Class(Arc::clone(parent)),
                        SuperClass::Error(name) => {
                            JsValue::Native(NativeHandle::BuiltinFn(Builtin::Error(name)))
                        }
                    };
                    EnvFrame::define(&fn_env, "__super__".to_string(), super_val)?;
                }
            }

            let all_args: Vec<JsValue> = if func.bound_args.is_empty() {
                args
            } else {
                let mut combined = Vec::with_capacity(func.bound_args.len() + args.len());
                combined.extend(func.bound_args.iter().cloned());
                combined.extend(args);
                combined
            };

            if !func.is_arrow {
                EnvFrame::define(
                    &fn_env,
                    "arguments".to_string(),
                    JsValue::array(all_args.clone()),
                )?;
            }

            let mut arg_iter = all_args.into_iter();
            for param in func.params.iter() {
                if param.rest {
                    let rest_arr = JsValue::array(arg_iter.collect());
                    self.bind_pattern(
                        &param.pattern,
                        rest_arr,
                        None,
                        Some(VarKind::Let),
                        &fn_env,
                        depth + 1,
                    )
                    .await?;
                    break;
                }
                let val = match arg_iter.next() {
                    Some(v) if !matches!(v, JsValue::Undefined) => v,
                    _ => match &param.default {
                        Some(def) => self.eval_expr(def, Arc::clone(&fn_env), depth + 1).await?,
                        None => JsValue::Undefined,
                    },
                };
                self.bind_pattern(
                    &param.pattern,
                    val,
                    None,
                    Some(VarKind::Let),
                    &fn_env,
                    depth + 1,
                )
                .await?;
            }

            self.hoist_scope_declarations(&func.body, &fn_env)?;
            let outcome = self.exec_block(&func.body, fn_env, depth + 1).await;

            if func.is_async {
                return match outcome {
                    Ok(ControlFlow::Return(JsValue::Promise(p))) => Ok(JsValue::Promise(p)),
                    Ok(ControlFlow::Return(v)) => {
                        Ok(JsValue::Promise(PromiseState::new_fulfilled(v)))
                    }
                    Ok(ControlFlow::Throw(err)) => {
                        Ok(JsValue::Promise(PromiseState::new_rejected(err, None)))
                    }
                    Ok(_) => Ok(JsValue::Promise(PromiseState::new_fulfilled(
                        JsValue::Undefined,
                    ))),
                    Err(err) if is_catchable(&err) => {
                        let val = self.caught_from_error(&err);
                        Ok(JsValue::Promise(PromiseState::new_rejected(val, Some(err))))
                    }
                    Err(fatal) => Err(fatal),
                };
            }

            match outcome? {
                ControlFlow::Return(v) => Ok(v),
                ControlFlow::Throw(err) => Err(self.throw_value(err)),
                _ => Ok(JsValue::Undefined),
            }
        })
    }

    async fn call_builtin_fn(
        &self,
        builtin: Builtin,
        args: Vec<JsValue>,
        _depth: usize,
    ) -> Result<JsValue, SandboxError> {
        match builtin {
            Builtin::SetTimeout => {
                let mut args = args.into_iter();
                let Some(cb) = args.next().filter(JsValue::is_function) else {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: setTimeout callback must be a function".to_string(),
                    ));
                };
                let delay = self.timer_delay(args.next().as_ref());
                let args: Vec<JsValue> = args.collect();
                let Ok(id) = self.host.timers.register(delay) else {
                    return Ok(JsValue::Number(0.0));
                };
                self.pending_timers.lock().push(ScheduledTimer {
                    id,
                    fire_at: Instant::now() + delay,
                    callback: cb,
                    args,
                });
                Ok(JsValue::Number(id as f64))
            }
            Builtin::ClearTimeout => {
                if let Some(id_val) = args.first() {
                    let id = id_val.to_number();
                    if id.is_finite() && id >= 0.0 {
                        let id_u64 = id as u64;
                        self.host.timers.clear(id_u64);
                        self.pending_timers.lock().retain(|t| t.id != id_u64);
                    }
                }
                Ok(JsValue::Undefined)
            }
            Builtin::Sleep => {
                let delay = self.timer_delay(args.first());
                let timer_id = match self.host.timers.register(delay) {
                    Ok(id) => id,
                    Err(err) => {
                        let val = self.caught_from_error(&err);
                        return Ok(JsValue::Promise(PromiseState::new_rejected(val, Some(err))));
                    }
                };
                let fire_at = Instant::now() + delay;
                Ok(JsValue::Promise(PromiseState::new_deferred(
                    DeferredPromiseOp::Sleep { timer_id, fire_at },
                )))
            }
            Builtin::Number => Ok(JsValue::Number(
                args.first().map(JsValue::to_number).unwrap_or(0.0),
            )),
            Builtin::String => Ok(JsValue::string(
                args.first().map(JsValue::to_js_string).unwrap_or_default(),
            )),
            Builtin::Boolean => Ok(JsValue::Bool(args.first().is_some_and(JsValue::is_truthy))),
            Builtin::Error(name) => Ok(new_error(name, &args)),
            Builtin::ParseInt => Ok(JsValue::Number(parse_int(
                &args.first().map(JsValue::to_js_string).unwrap_or_default(),
                args.get(1),
            ))),
            Builtin::ParseFloat => Ok(JsValue::Number(parse_float(
                &args.first().map(JsValue::to_js_string).unwrap_or_default(),
            ))),
            Builtin::IsNaN => Ok(JsValue::Bool(
                args.first().map(JsValue::to_number).is_none_or(f64::is_nan),
            )),
            Builtin::IsFinite => Ok(JsValue::Bool(
                args.first()
                    .map(JsValue::to_number)
                    .is_some_and(f64::is_finite),
            )),
            Builtin::EncodeUriComponent => {
                let s = args.first().map(JsValue::to_js_string).unwrap_or_default();
                Ok(JsValue::string(
                    utf8_percent_encode(&s, URI_COMPONENT_SET).to_string(),
                ))
            }
            Builtin::DecodeUriComponent => {
                let s = args.first().map(JsValue::to_js_string).unwrap_or_default();
                let escapes_whole = s.split('%').skip(1).all(|after| {
                    after.len() >= 2 && after.as_bytes()[..2].iter().all(u8::is_ascii_hexdigit)
                });
                match percent_decode_str(&s).decode_utf8() {
                    Ok(decoded) if escapes_whole => Ok(JsValue::string(decoded.into_owned())),
                    _ => Err(SandboxError::RuntimeError(
                        "URIError: URI malformed".to_string(),
                    )),
                }
            }
        }
    }

    async fn call_method(
        &self,
        object_expr: &Expr,
        target: JsValue,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        self.call_method_with_callee(
            target,
            method,
            args,
            depth,
            Callee::Method(object_expr, method),
        )
        .await
    }

    async fn call_method_with_callee(
        &self,
        target: JsValue,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        if method == "constructor" {
            let ctor = self
                .get_property_async(&target, "constructor", depth)
                .await?;
            return self
                .call_value(&ctor, JsValue::Undefined, args, depth, callee)
                .await;
        }
        match target {
            JsValue::Native(handle) => {
                self.call_native_method(&handle, method, args, depth, callee)
                    .await
            }
            JsValue::String(s) => {
                self.call_string_method(&s, method, args, depth, callee)
                    .await
            }
            JsValue::Bytes(_) => self.call_bytes_method(&target, method, callee),
            JsValue::Array(cell) => {
                self.call_array_method(&cell, method, args, depth, callee)
                    .await
            }
            JsValue::RegExp(re) => self.call_regexp_method(&re, method, args, callee),
            JsValue::Promise(promise) => self.call_promise_method(&promise, method, args, callee),
            JsValue::Function(func) => {
                self.call_function_method(&func, method, args, depth, callee)
                    .await
            }
            JsValue::Number(n) => self.call_number_method(n, method, args, callee),
            JsValue::Bool(b) => match method {
                "toString" => Ok(JsValue::string(b.to_string())),
                "valueOf" => Ok(JsValue::Bool(b)),
                _ => Err(callee.not_a_function()),
            },
            JsValue::Null | JsValue::Undefined => Err(SandboxError::RuntimeError(format!(
                "TypeError: Cannot read properties of {} (reading '{method}')",
                target.to_js_string()
            ))),
            _ => Err(callee.not_a_function()),
        }
    }

    fn call_number_method(
        &self,
        n: f64,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "toString" => {
                let radix = match args.first() {
                    None | Some(JsValue::Undefined) => 10,
                    Some(v) => {
                        let r = v.to_number();
                        if !r.is_finite() || !(2.0..=36.0).contains(&r) {
                            return Err(SandboxError::RuntimeError(
                                "RangeError: toString() radix argument must be between 2 and 36"
                                    .to_string(),
                            ));
                        }
                        r as u32
                    }
                };
                if radix == 10 || !n.is_finite() {
                    return Ok(JsValue::string(JsValue::Number(n).to_js_string()));
                }
                Ok(JsValue::string(format_radix_int(n, radix)))
            }
            "toFixed" => {
                let digits = args.first().map_or(0.0, JsValue::to_number);
                if !(0.0..=100.0).contains(&digits) {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: toFixed() digits argument must be between 0 and 100"
                            .to_string(),
                    ));
                }
                Ok(JsValue::string(format!(
                    "{n:.prec$}",
                    prec = digits as usize
                )))
            }
            "valueOf" => Ok(JsValue::Number(n)),
            _ => Err(callee.not_a_function()),
        }
    }

    async fn call_function_method(
        &self,
        func: &Arc<JsFunction>,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "call" => {
                let mut iter = args.into_iter();
                let this_arg = iter.next().unwrap_or(JsValue::Undefined);
                let call_args: Vec<JsValue> = iter.collect();
                self.call_user_fn(func, this_arg, call_args, depth + 1)
                    .await
            }
            "apply" => {
                let this_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
                let call_args = match args.get(1) {
                    None | Some(JsValue::Undefined | JsValue::Null) => Vec::new(),
                    Some(JsValue::Array(cell)) => cell.snapshot(),
                    Some(_) => {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: CreateListFromArrayLike called on non-object".to_string(),
                        ));
                    }
                };
                self.call_user_fn(func, this_arg, call_args, depth + 1)
                    .await
            }
            "bind" => {
                let mut iter = args.into_iter();
                let bound_this = iter.next().unwrap_or(JsValue::Undefined);
                let mut bound_args = func.bound_args.clone();
                bound_args.extend(iter);
                let bound = Arc::new(JsFunction {
                    name: func.name.as_ref().map(|n| format!("bound {n}")),
                    params: Arc::clone(&func.params),
                    body: Arc::clone(&func.body),
                    closure: Arc::clone(&func.closure),
                    is_arrow: func.is_arrow,
                    is_async: func.is_async,
                    source: Some(Arc::new("function () { [native code] }".to_string())),
                    bound_this: Some(func.bound_this.clone().unwrap_or(bound_this)),
                    bound_args,
                    super_class: func.super_class.clone(),
                    prototype_obj: None,
                });
                Ok(JsValue::Function(bound))
            }
            "toString" => Ok(JsValue::string(
                JsValue::Function(Arc::clone(func)).to_js_string(),
            )),
            _ => Err(callee.not_a_function()),
        }
    }

    fn call_regexp_method(
        &self,
        re: &Arc<JsRegExp>,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "test" => {
                let text = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                Ok(JsValue::Bool(re.test(&text)))
            }
            "exec" => {
                let text = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                Ok(match re.exec(&text) {
                    Some(m) => match_to_js_array(m, &text),
                    None => JsValue::Null,
                })
            }
            "toString" => Ok(JsValue::string(re.to_js_string())),
            _ => Err(callee.not_a_function()),
        }
    }

    fn call_promise_method(
        &self,
        promise: &Arc<Mutex<PromiseState>>,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "then" => {
                let on_fulfilled = args.first().cloned().filter(JsValue::is_function);
                let on_rejected = args.get(1).cloned().filter(JsValue::is_function);
                Ok(self.attach_promise_reaction(promise, on_fulfilled, on_rejected))
            }
            "catch" => {
                let on_rejected = args.first().cloned().filter(JsValue::is_function);
                Ok(self.attach_promise_reaction(promise, None, on_rejected))
            }
            "finally" => {
                let on_finally = args.first().cloned().filter(JsValue::is_function);
                match on_finally {
                    Some(cb) => Ok(self.attach_promise_finally(promise, cb)),
                    None => Ok(self.attach_promise_reaction(promise, None, None)),
                }
            }
            _ => Err(callee.not_a_function()),
        }
    }

    fn attach_promise_reaction(
        &self,
        promise: &Arc<Mutex<PromiseState>>,
        on_fulfilled: Option<JsValue>,
        on_rejected: Option<JsValue>,
    ) -> JsValue {
        let target = PromiseState::new_pending();
        let reaction = PromiseReaction {
            on_fulfilled,
            on_rejected,
            target: Arc::clone(&target),
        };
        let immediate = {
            let mut state = promise.lock();
            match &mut *state {
                PromiseState::Pending { reactions } | PromiseState::Deferred { reactions, .. } => {
                    reactions.push(reaction);
                    None
                }
                PromiseState::Fulfilled(v) => Some((true, v.clone(), None, reaction)),
                PromiseState::Rejected { value, host_error } => {
                    Some((false, value.clone(), host_error.clone(), reaction))
                }
            }
        };
        if let Some((is_fulfilled, value, host_error, reaction)) = immediate {
            self.microtasks.lock().push_back(Microtask {
                reaction,
                is_fulfilled,
                value,
                host_error,
            });
        }
        JsValue::Promise(target)
    }

    fn attach_promise_finally(
        &self,
        promise: &Arc<Mutex<PromiseState>>,
        on_finally: JsValue,
    ) -> JsValue {
        // Wrap `on_finally` in two tiny user closures that preserve the original
        // fulfilled value or rethrow the original rejection.
        let env = EnvFrame::function_child(
            self.root_env
                .lock()
                .as_ref()
                .and_then(Weak::upgrade)
                .unwrap_or_else(EnvFrame::root),
        );
        let _ = EnvFrame::define(&env, "__cb".to_string(), on_finally);
        let on_ful_stmts = parse_program("await __cb(); return __v;").unwrap_or_default();
        let on_rej_stmts = parse_program("await __cb(); throw __e;").unwrap_or_default();
        let on_ful = JsValue::Function(Arc::new(JsFunction {
            name: None,
            params: Arc::new(vec![Param {
                pattern: BindingPattern::Ident("__v".to_string()),
                default: None,
                rest: false,
            }]),
            body: Arc::new(on_ful_stmts),
            closure: self.closure_over(&env),
            is_arrow: true,
            is_async: true,
            source: None,
            bound_this: None,
            bound_args: Vec::new(),
            super_class: None,
            prototype_obj: None,
        }));
        let on_rej = JsValue::Function(Arc::new(JsFunction {
            name: None,
            params: Arc::new(vec![Param {
                pattern: BindingPattern::Ident("__e".to_string()),
                default: None,
                rest: false,
            }]),
            body: Arc::new(on_rej_stmts),
            closure: self.closure_over(&env),
            is_arrow: true,
            is_async: true,
            source: None,
            bound_this: None,
            bound_args: Vec::new(),
            super_class: None,
            prototype_obj: None,
        }));
        self.attach_promise_reaction(promise, Some(on_ful), Some(on_rej))
    }

    async fn call_native_method(
        &self,
        handle: &NativeHandle,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match handle {
            NativeHandle::Console => {
                if method == "log" {
                    let msg = args
                        .iter()
                        .map(JsValue::to_console_string)
                        .collect::<Vec<_>>()
                        .join(" ");
                    self.host
                        .record_log(cut_to_utf16_units(msg, MAX_LOG_MESSAGE_CHARACTERS));
                    Ok(JsValue::Undefined)
                } else {
                    Err(callee.not_a_function())
                }
            }
            NativeHandle::OneUptime => match method {
                "captureMetric" => {
                    let (Some(JsValue::String(name)), Some(JsValue::Number(val))) =
                        (args.first(), args.get(1))
                    else {
                        return Ok(JsValue::Undefined);
                    };
                    let (name, val) = (name.to_string(), *val);
                    if name.is_empty() || val.is_nan() {
                        return Ok(JsValue::Undefined);
                    }
                    let attrs = args
                        .get(2)
                        .map(|attrs| attrs.to_json(&self.host.memory))
                        .transpose()?
                        .flatten()
                        .and_then(|v| match v {
                            Value::Object(map) => Some(map),
                            _ => None,
                        });
                    let kept = attrs.as_ref().map_or(0, |attrs| {
                        attrs.iter().fold(0, |total: usize, (key, value)| {
                            total
                                .saturating_add(OBJECT_ENTRY_BYTES + key.len())
                                .saturating_add(json_footprint(value))
                        })
                    });
                    self.host.memory.allocate(kept)?;
                    if !self.host.record_metric(&name, val, attrs) {
                        self.host.memory.release(kept);
                    }
                    Ok(JsValue::Undefined)
                }
                "getTotpCode" => {
                    let name = match args.first() {
                        Some(JsValue::String(name)) => name.as_str(),
                        _ => "",
                    };
                    let provider = self.host.totp_provider.as_ref().ok_or_else(|| {
                        SandboxError::RuntimeError(NO_TOTP_CODES_MESSAGE.to_string())
                    })?;
                    let code = provider.get_code(name)?;
                    Ok(JsValue::string(code))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::Axios(defaults) if AXIOS_MEMBERS.contains(&method) => {
                if method == "isAxiosError" || method == "create" {
                    self.call_axios(defaults.as_deref(), method, args).await
                } else {
                    self.call_axios_promise(defaults.as_deref(), method, args)
                        .await
                }
            }
            NativeHandle::Crypto => match method {
                "createHash" | "createHmac" => {
                    let key = (method == "createHmac")
                        .then(|| HashInput::of(args.get(1).unwrap_or(&JsValue::Undefined)));
                    let algorithm = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                    let hasher = host_hasher(&algorithm, key.as_ref());
                    Ok(JsValue::Native(NativeHandle::Hash(Arc::new(HashState {
                        key,
                        data: Mutex::new(HashData::new(hasher)),
                    }))))
                }
                "randomBytes" => Ok(JsValue::Native(NativeHandle::RandomBytes(
                    string_to_number(&args.first().unwrap_or(&JsValue::Undefined).to_js_string()),
                ))),
                "randomUUID" => Ok(JsValue::string(random_uuid())),
                "randomInt" => {
                    let mut args = args.into_iter();
                    let first = args.next().unwrap_or(JsValue::Undefined);
                    let (min, max) = match args.next().unwrap_or(JsValue::Undefined) {
                        JsValue::Undefined => (JsValue::Number(0.0), first),
                        max => (first, max),
                    };
                    let min = safe_integer("min", parse_int(&min.to_js_string(), None))?;
                    let max = safe_integer("max", parse_int(&max.to_js_string(), None))?;
                    Ok(JsValue::Number(random_int(min, max)? as f64))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::Hash(state) => match method {
                "update" => {
                    state
                        .data
                        .lock()
                        .append(args.first().unwrap_or(&JsValue::Undefined));
                    Ok(JsValue::Native(handle.clone()))
                }
                "digest" => {
                    let digest = host_digest(state.key.as_ref(), &state.data.lock())?;
                    Ok(digest_value(digest, args.first()))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::RandomBytes(size) => match method {
                "toString" => {
                    if size.fract() != 0.0 || !(0.0..=MAX_RANDOM_BYTES as f64).contains(size) {
                        return Err(random_bytes_size_error());
                    }
                    let bytes = random_bytes(*size as usize)?;
                    self.host
                        .memory
                        .ensure_room(bytes.len().saturating_mul(2))?;
                    Ok(JsValue::string(hex::encode(bytes)))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::Json => match method {
                "stringify" => {
                    let value = args.first().unwrap_or(&JsValue::Undefined);
                    let gap = json::gap_of(args.get(2));
                    let room = self.host.memory.room();
                    let mut text = String::new();
                    match json::stringify_into(&mut text, value, &gap, room) {
                        Ok(true) => {
                            text.shrink_to_fit();
                            Ok(JsValue::string(text))
                        }
                        Ok(false) => Ok(JsValue::Undefined),
                        Err(json::StringifyError::TooLong) => {
                            drop(text);
                            Err(self.host.memory.out_of_room(room.saturating_add(1)))
                        }
                        Err(json::StringifyError::Circular) => {
                            drop(text);
                            Err(SandboxError::RuntimeError(
                                "TypeError: Converting circular structure to JSON".to_string(),
                            ))
                        }
                    }
                }
                "parse" => {
                    let parsed = match args.first().unwrap_or(&JsValue::Undefined) {
                        JsValue::String(text) => json::parse(text, &self.host.memory),
                        other => json::parse(&other.to_js_string(), &self.host.memory),
                    };
                    parsed.map_err(json::ParseError::into_sandbox_error)
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::Math => {
                let n = args.first().map(JsValue::to_number).unwrap_or(f64::NAN);
                let out = match method {
                    "abs" => n.abs(),
                    "floor" => n.floor(),
                    "ceil" => n.ceil(),
                    "round" => js_round(n),
                    "trunc" => n.trunc(),
                    "sqrt" => n.sqrt(),
                    "pow" => js_pow(n, args.get(1).map_or(f64::NAN, JsValue::to_number)),
                    "log" => n.ln(),
                    "log2" => n.log2(),
                    "log10" => n.log10(),
                    "exp" => n.exp(),
                    "sin" => n.sin(),
                    "cos" => n.cos(),
                    "tan" => n.tan(),
                    "sign" => {
                        if n.is_nan() || n == 0.0 {
                            n
                        } else if n > 0.0 {
                            1.0
                        } else {
                            -1.0
                        }
                    }
                    "min" => args
                        .iter()
                        .map(JsValue::to_number)
                        .fold(f64::INFINITY, |least, n| {
                            if least.is_nan() || n.is_nan() {
                                f64::NAN
                            } else if n < least || (n == least && n.is_sign_negative()) {
                                n
                            } else {
                                least
                            }
                        }),
                    "max" => {
                        args.iter()
                            .map(JsValue::to_number)
                            .fold(f64::NEG_INFINITY, |most, n| {
                                if most.is_nan() || n.is_nan() {
                                    f64::NAN
                                } else if n > most || (n == most && most.is_sign_negative()) {
                                    n
                                } else {
                                    most
                                }
                            })
                    }
                    "random" => rand::random::<f64>(),
                    _ => return Err(callee.not_a_function()),
                };
                Ok(JsValue::Number(out))
            }
            NativeHandle::BuiltinFn(Builtin::String) => match method {
                "fromCharCode" => {
                    let units: Vec<u16> = args
                        .iter()
                        .map(|v| (to_uint32(v) & 0xffff) as u16)
                        .collect();
                    let s: String = char::decode_utf16(units)
                        .map(|r| r.unwrap_or('\u{fffd}'))
                        .collect();
                    Ok(JsValue::string(s))
                }
                "fromCodePoint" => {
                    let mut out = String::new();
                    for v in &args {
                        let n = v.to_number();
                        if !n.is_finite()
                            || n.fract() != 0.0
                            || !(0.0..=0x10_ffff as f64).contains(&n)
                        {
                            return Err(SandboxError::RuntimeError(format!(
                                "RangeError: Invalid code point {}",
                                v.to_js_string()
                            )));
                        }
                        let ch = char::from_u32(n as u32).unwrap_or('\u{fffd}');
                        out.push(ch);
                    }
                    Ok(JsValue::string(out))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::BuiltinFn(Builtin::Number) => match method {
                "isNaN" => Ok(JsValue::Bool(
                    matches!(args.first(), Some(JsValue::Number(n)) if n.is_nan()),
                )),
                "isFinite" => Ok(JsValue::Bool(
                    matches!(args.first(), Some(JsValue::Number(n)) if n.is_finite()),
                )),
                "isInteger" => Ok(JsValue::Bool(
                    matches!(args.first(), Some(JsValue::Number(n)) if n.is_finite() && n.fract() == 0.0),
                )),
                "isSafeInteger" => Ok(JsValue::Bool(
                    matches!(args.first(), Some(JsValue::Number(n)) if n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0),
                )),
                "parseInt" => Ok(JsValue::Number(parse_int(
                    &args.first().map(JsValue::to_js_string).unwrap_or_default(),
                    args.get(1),
                ))),
                "parseFloat" => Ok(JsValue::Number(parse_float(
                    &args.first().map(JsValue::to_js_string).unwrap_or_default(),
                ))),
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::ObjectNs => match method {
                "keys" | "values" | "entries" => {
                    let entries = self.own_entries(args.first().unwrap_or(&JsValue::Undefined))?;
                    let listed = entries
                        .into_iter()
                        .map(|(key, value)| match method {
                            "keys" => JsValue::string(key),
                            "values" => value,
                            _ => JsValue::array(vec![JsValue::string(key), value]),
                        })
                        .collect();
                    Ok(JsValue::array(listed))
                }
                "getOwnPropertyNames" => {
                    let val = args.first().unwrap_or(&JsValue::Undefined);
                    match val {
                        JsValue::Null | JsValue::Undefined => Err(not_an_object()),
                        JsValue::Object(cell) => Ok(JsValue::array(
                            cell.lock()
                                .all_own_keys_cloned()
                                .into_iter()
                                .map(JsValue::string)
                                .collect(),
                        )),
                        JsValue::Array(cell) => {
                            let len = cell.len();
                            let mut keys: Vec<JsValue> =
                                (0..len).map(|i| JsValue::string(i.to_string())).collect();
                            keys.push(JsValue::string("length"));
                            Ok(JsValue::array(keys))
                        }
                        JsValue::String(s) => {
                            let len = utf16_len(s);
                            let mut keys: Vec<JsValue> =
                                (0..len).map(|i| JsValue::string(i.to_string())).collect();
                            keys.push(JsValue::string("length"));
                            Ok(JsValue::array(keys))
                        }
                        _ => Ok(JsValue::array(Vec::new())),
                    }
                }
                "hasOwn" => {
                    let obj = args.first().unwrap_or(&JsValue::Undefined);
                    let key = args.get(1).unwrap_or(&JsValue::Undefined).to_js_string();
                    match obj {
                        JsValue::Null | JsValue::Undefined => Err(not_an_object()),
                        JsValue::Object(cell) => Ok(JsValue::Bool(cell.contains_key(&key))),
                        JsValue::Array(cell) => Ok(JsValue::Bool(
                            key == "length"
                                || array_index(&JsValue::string(key))
                                    .is_some_and(|i| i < cell.len()),
                        )),
                        _ => Ok(JsValue::Bool(false)),
                    }
                }
                "assign" => {
                    let mut args = args.into_iter();
                    let target = args.next().unwrap_or(JsValue::Undefined);
                    match &target {
                        JsValue::Null | JsValue::Undefined => Err(not_an_object()),
                        JsValue::Object(cell) => {
                            for source in args {
                                if !matches!(source, JsValue::Null | JsValue::Undefined) {
                                    for (k, v) in self.own_entries(&source)? {
                                        check_nesting_at(&v, 1)?;
                                        if !cell.lock().frozen {
                                            cell.insert(k, v);
                                        }
                                    }
                                }
                            }
                            self.host.memory.check()?;
                            Ok(target)
                        }
                        _ => Ok(target),
                    }
                }
                "fromEntries" => {
                    let entries = match args.into_iter().next().unwrap_or(JsValue::Undefined) {
                        JsValue::Null | JsValue::Undefined => {
                            return Err(SandboxError::RuntimeError(
                                "TypeError: undefined is not iterable".to_string(),
                            ));
                        }
                        source => {
                            let unread = not_iterable_value(&source);
                            self.iterated(source)?.ok_or(unread)?
                        }
                    };
                    let mut out = JsObjectData::new();
                    for entry in entries {
                        if matches!(
                            entry,
                            JsValue::Null
                                | JsValue::Undefined
                                | JsValue::Bool(_)
                                | JsValue::Number(_)
                                | JsValue::String(_)
                        ) {
                            return Err(SandboxError::RuntimeError(format!(
                                "TypeError: Iterator value {} is not an entry object",
                                entry.to_js_string()
                            )));
                        }
                        let key = self
                            .get_index_async(&entry, &JsValue::Number(0.0), depth + 1)
                            .await?;
                        let value = self
                            .get_index_async(&entry, &JsValue::Number(1.0), depth + 1)
                            .await?;
                        out.insert(key.to_js_string(), value);
                    }
                    Ok(JsValue::object_data(out))
                }
                "create" => {
                    let proto_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
                    let proto = match proto_arg {
                        JsValue::Null => ObjectProto::Null,
                        JsValue::Object(cell) => ObjectProto::Custom(cell),
                        JsValue::Native(NativeHandle::Prototype(BuiltinProto::Object)) => {
                            ObjectProto::Object
                        }
                        JsValue::Native(NativeHandle::Prototype(BuiltinProto::Error(name))) => {
                            ObjectProto::Error(name)
                        }
                        _ => {
                            return Err(SandboxError::RuntimeError(
                                "TypeError: Object prototype may only be an Object or null"
                                    .to_string(),
                            ));
                        }
                    };
                    Ok(JsValue::object_data(JsObjectData::with_proto(proto)))
                }
                "getPrototypeOf" => {
                    let val = args.first().unwrap_or(&JsValue::Undefined);
                    match val {
                        JsValue::Null | JsValue::Undefined => Err(not_an_object()),
                        JsValue::Object(cell) => Ok(match &cell.lock().proto {
                            ObjectProto::Object => {
                                JsValue::Native(NativeHandle::Prototype(BuiltinProto::Object))
                            }
                            ObjectProto::Null => JsValue::Null,
                            ObjectProto::Error(name) => {
                                JsValue::Native(NativeHandle::Prototype(BuiltinProto::Error(name)))
                            }
                            ObjectProto::Class(class) => match &class.super_class {
                                Some(SuperClass::Error(name)) => JsValue::Native(
                                    NativeHandle::Prototype(BuiltinProto::Error(name)),
                                ),
                                _ => JsValue::Native(NativeHandle::Prototype(BuiltinProto::Object)),
                            },
                            ObjectProto::Custom(proto_cell) => JsValue::Object(proto_cell.clone()),
                        }),
                        JsValue::Array(_) => Ok(JsValue::Native(NativeHandle::Prototype(
                            BuiltinProto::Array,
                        ))),
                        JsValue::Function(_) | JsValue::Class(_) => Ok(JsValue::Native(
                            NativeHandle::Prototype(BuiltinProto::Function),
                        )),
                        JsValue::Promise(_) => Ok(JsValue::Native(NativeHandle::Prototype(
                            BuiltinProto::Promise,
                        ))),
                        JsValue::RegExp(_) => Ok(JsValue::Native(NativeHandle::Prototype(
                            BuiltinProto::RegExp,
                        ))),
                        JsValue::Native(NativeHandle::Date(_)) => {
                            Ok(JsValue::Native(NativeHandle::Prototype(BuiltinProto::Date)))
                        }
                        JsValue::Native(NativeHandle::Prototype(BuiltinProto::Object)) => {
                            Ok(JsValue::Null)
                        }
                        JsValue::Native(NativeHandle::Prototype(BuiltinProto::Error(name))) => {
                            if *name == "Error" {
                                Ok(JsValue::Native(NativeHandle::Prototype(
                                    BuiltinProto::Object,
                                )))
                            } else {
                                Ok(JsValue::Native(NativeHandle::Prototype(
                                    BuiltinProto::Error("Error"),
                                )))
                            }
                        }
                        JsValue::Native(NativeHandle::Prototype(_)) => Ok(JsValue::Native(
                            NativeHandle::Prototype(BuiltinProto::Object),
                        )),
                        _ => Ok(JsValue::Native(NativeHandle::Prototype(
                            BuiltinProto::Object,
                        ))),
                    }
                }
                "setPrototypeOf" => {
                    let obj = args.first().cloned().unwrap_or(JsValue::Undefined);
                    let proto_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                    if let JsValue::Object(cell) = &obj {
                        let proto = match proto_arg {
                            JsValue::Null => ObjectProto::Null,
                            JsValue::Object(p) => ObjectProto::Custom(p),
                            JsValue::Native(NativeHandle::Prototype(BuiltinProto::Object)) => {
                                ObjectProto::Object
                            }
                            JsValue::Native(NativeHandle::Prototype(BuiltinProto::Error(name))) => {
                                ObjectProto::Error(name)
                            }
                            _ => {
                                return Err(SandboxError::RuntimeError(
                                    "TypeError: Object prototype may only be an Object or null"
                                        .to_string(),
                                ));
                            }
                        };
                        cell.edit(|d| d.proto = proto);
                    }
                    Ok(obj)
                }
                "defineProperty" => {
                    let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                    let key = args.get(1).unwrap_or(&JsValue::Undefined).to_js_string();
                    let desc = args.get(2).cloned().unwrap_or(JsValue::Undefined);
                    let JsValue::Object(cell) = &target else {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: Object.defineProperty called on non-object".to_string(),
                        ));
                    };
                    if let JsValue::Object(desc_cell) = desc {
                        let enumerable = desc_cell.get("enumerable").is_some_and(|v| v.is_truthy());
                        let getter = desc_cell.get("get");
                        let setter = desc_cell.get("set");
                        if matches!(getter, Some(JsValue::Function(_)))
                            || matches!(setter, Some(JsValue::Function(_)))
                        {
                            cell.edit(|d| {
                                if let Some(JsValue::Function(g)) = getter {
                                    d.define_getter(key.clone(), g);
                                }
                                if let Some(JsValue::Function(s)) = setter {
                                    d.define_setter(key.clone(), s);
                                }
                            });
                        } else {
                            let val = desc_cell.get("value").unwrap_or(JsValue::Undefined);
                            check_nesting_at(&val, 1)?;
                            cell.lock().insert_with_enumerable(key, val, enumerable);
                        }
                    }
                    Ok(target)
                }
                "freeze" => {
                    let target = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    if let JsValue::Object(cell) = &target {
                        cell.edit(|d| d.frozen = true);
                    }
                    Ok(target)
                }
                "isFrozen" => {
                    let target = args.first().unwrap_or(&JsValue::Undefined);
                    Ok(JsValue::Bool(match target {
                        JsValue::Object(cell) => cell.lock().frozen,
                        JsValue::Array(_) => false,
                        _ => true,
                    }))
                }
                "is" => {
                    let a = args.first().unwrap_or(&JsValue::Undefined);
                    let b = args.get(1).unwrap_or(&JsValue::Undefined);
                    let same = match (a, b) {
                        (JsValue::Number(x), JsValue::Number(y)) => {
                            if x.is_nan() && y.is_nan() {
                                true
                            } else if *x == 0.0 && *y == 0.0 {
                                x.is_sign_positive() == y.is_sign_positive()
                            } else {
                                x == y
                            }
                        }
                        _ => a.strict_eq(b),
                    };
                    Ok(JsValue::Bool(same))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::ArrayNs => match method {
                "isArray" => Ok(JsValue::Bool(matches!(
                    args.first(),
                    Some(JsValue::Array(_))
                ))),
                "of" => Ok(JsValue::array(args)),
                "from" => {
                    let mut args = args.into_iter();
                    let source = args.next().unwrap_or(JsValue::Undefined);
                    let map_fn = args.next().filter(|f| !matches!(f, JsValue::Undefined));
                    if let Some(map_fn) = &map_fn {
                        callback(Some(map_fn))?;
                    }
                    let items: Vec<JsValue> = match source {
                        JsValue::Null | JsValue::Undefined => {
                            return Err(not_iterable_value(&source));
                        }
                        JsValue::Object(cell) => {
                            let length =
                                cell.get("length").as_ref().map_or(0.0, JsValue::to_number);
                            let length = if length > 0.0 { length.floor() } else { 0.0 };
                            if length > 4_294_967_295.0 {
                                return Err(SandboxError::RuntimeError(
                                    "RangeError: Invalid array length".to_string(),
                                ));
                            }
                            let length = length as usize;
                            self.host
                                .memory
                                .ensure_room(length.saturating_mul(size_of::<JsValue>()))?;
                            (0..length)
                                .map(|index| {
                                    cell.get(&index.to_string()).unwrap_or(JsValue::Undefined)
                                })
                                .collect()
                        }
                        other => self.iterated(other)?.unwrap_or_default(),
                    };
                    match map_fn {
                        Some(map_fn) => {
                            let arr_cell = SharedCell::new_array(JsArrayData::new(items));
                            Box::pin(self.call_array_method(
                                &arr_cell,
                                "map",
                                vec![map_fn],
                                depth,
                                callee,
                            ))
                            .await
                        }
                        None => Ok(JsValue::array(items)),
                    }
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::PromiseNs => match method {
                "resolve" => {
                    let val = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    if matches!(val, JsValue::Promise(_)) {
                        Ok(val)
                    } else {
                        Ok(JsValue::Promise(PromiseState::new_fulfilled(val)))
                    }
                }
                "reject" => {
                    let val = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    Ok(JsValue::Promise(PromiseState::new_rejected(val, None)))
                }
                "all" => {
                    let source = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    let Some(items) = self.iterated(source)? else {
                        return Ok(JsValue::Promise(PromiseState::new_rejected(
                            JsValue::error_instance(
                                "TypeError",
                                "Promise.all argument is not iterable".to_string(),
                            ),
                            None,
                        )));
                    };
                    let mut results = Vec::with_capacity(items.len());
                    for item in items {
                        match self.await_value(item, depth + 1).await {
                            Ok(v) => results.push(v),
                            Err(err) if is_catchable(&err) => {
                                let val = self.caught_from_error(&err);
                                return Ok(JsValue::Promise(PromiseState::new_rejected(
                                    val,
                                    Some(err),
                                )));
                            }
                            Err(fatal) => return Err(fatal),
                        }
                    }
                    Ok(JsValue::Promise(PromiseState::new_fulfilled(
                        JsValue::array(results),
                    )))
                }
                "allSettled" => {
                    let source = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    let items = self.iterated(source)?.unwrap_or_default();
                    let mut results = Vec::with_capacity(items.len());
                    for item in items {
                        let mut entry = JsObjectData::new();
                        match self.await_value(item, depth + 1).await {
                            Ok(v) => {
                                entry.insert("status".to_string(), JsValue::string("fulfilled"));
                                entry.insert("value".to_string(), v);
                            }
                            Err(err) if is_catchable(&err) => {
                                let reason = self.caught_from_error(&err);
                                entry.insert("status".to_string(), JsValue::string("rejected"));
                                entry.insert("reason".to_string(), reason);
                            }
                            Err(fatal) => return Err(fatal),
                        }
                        results.push(JsValue::object_data(entry));
                    }
                    Ok(JsValue::Promise(PromiseState::new_fulfilled(
                        JsValue::array(results),
                    )))
                }
                "race" => {
                    let source = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    let items = self.iterated(source)?.unwrap_or_default();
                    if items.is_empty() {
                        return Ok(JsValue::Promise(PromiseState::new_pending()));
                    }
                    // Check for already-settled or non-promise values first.
                    for item in &items {
                        match item {
                            JsValue::Promise(p) => {
                                let settled = {
                                    let guard = p.lock();
                                    match &*guard {
                                        PromiseState::Fulfilled(v) => Some(Ok(v.clone())),
                                        PromiseState::Rejected { value, host_error } => {
                                            Some(Err((value.clone(), host_error.clone())))
                                        }
                                        _ => None,
                                    }
                                };
                                if let Some(Ok(v)) = settled {
                                    return Ok(JsValue::Promise(PromiseState::new_fulfilled(v)));
                                }
                                if let Some(Err((v, he))) = settled {
                                    return Ok(JsValue::Promise(PromiseState::new_rejected(v, he)));
                                }
                            }
                            other => {
                                return Ok(JsValue::Promise(PromiseState::new_fulfilled(
                                    other.clone(),
                                )));
                            }
                        }
                    }
                    // Drive timers/microtasks until the first promise settles.
                    let promises: Vec<Arc<Mutex<PromiseState>>> = items
                        .into_iter()
                        .filter_map(|v| match v {
                            JsValue::Promise(p) => Some(p),
                            _ => None,
                        })
                        .collect();
                    loop {
                        self.host.check_budget(1)?;
                        self.drain_microtasks(depth + 1).await?;
                        for p in &promises {
                            let guard = p.lock();
                            match &*guard {
                                PromiseState::Fulfilled(v) => {
                                    return Ok(JsValue::Promise(PromiseState::new_fulfilled(
                                        v.clone(),
                                    )));
                                }
                                PromiseState::Rejected { value, host_error } => {
                                    return Ok(JsValue::Promise(PromiseState::new_rejected(
                                        value.clone(),
                                        host_error.clone(),
                                    )));
                                }
                                _ => {}
                            }
                        }
                        self.fire_due_timers(depth + 1).await?;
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
                        } else {
                            return Ok(JsValue::Promise(PromiseState::new_pending()));
                        }
                    }
                }
                "any" => {
                    let source = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    let items = self.iterated(source)?.unwrap_or_default();
                    let mut errors = Vec::new();
                    for item in items {
                        match self.await_value(item, depth + 1).await {
                            Ok(v) => {
                                return Ok(JsValue::Promise(PromiseState::new_fulfilled(v)));
                            }
                            Err(err) if is_catchable(&err) => {
                                errors.push(self.caught_from_error(&err));
                            }
                            Err(fatal) => return Err(fatal),
                        }
                    }
                    let agg = new_error(
                        "AggregateError",
                        &[
                            JsValue::array(errors),
                            JsValue::string("All promises were rejected"),
                        ],
                    );
                    Ok(JsValue::Promise(PromiseState::new_rejected(agg, None)))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::Date(time) => match method {
                "getTime" | "valueOf" => Ok(JsValue::Number(*time)),
                "toISOString" | "toJSON" => {
                    date::iso_string(*time).map(JsValue::string).ok_or_else(|| {
                        SandboxError::RuntimeError("RangeError: Invalid time value".to_string())
                    })
                }
                "toString" => Ok(JsValue::string(date::display_string(*time))),
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::DateNs => match method {
                "now" => Ok(JsValue::Number(Utc::now().timestamp_millis() as f64)),
                "parse" => Ok(JsValue::Number(date::parse(
                    &args.first().unwrap_or(&JsValue::Undefined).to_js_string(),
                ))),
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::GlobalThis(weak) => {
                if let Some(root) = weak.upgrade() {
                    if let Some(val) = EnvFrame::get(&root, method) {
                        return self
                            .call_value(&val, JsValue::Undefined, args, depth, callee)
                            .await;
                    }
                }
                Err(callee.not_a_function())
            }
            _ => Err(callee.not_a_function()),
        }
    }

    async fn call_axios_promise(
        &self,
        defaults: Option<&JsValue>,
        method_name: &str,
        args: Vec<JsValue>,
    ) -> Result<JsValue, SandboxError> {
        match self.call_axios(defaults, method_name, args).await {
            Ok(resp) => Ok(JsValue::Promise(PromiseState::new_fulfilled(resp))),
            Err(err) if is_catchable(&err) => {
                let val = self.caught_from_error(&err);
                Ok(JsValue::Promise(PromiseState::new_rejected(val, Some(err))))
            }
            Err(fatal) => Err(fatal),
        }
    }

    async fn call_axios(
        &self,
        defaults: Option<&JsValue>,
        method_name: &str,
        args: Vec<JsValue>,
    ) -> Result<JsValue, SandboxError> {
        if method_name == "isAxiosError" {
            return Ok(JsValue::Bool(matches!(
                args.first(),
                Some(JsValue::Object(cell))
                    if matches!(cell.get("isAxiosError"), Some(JsValue::Bool(true)))
            )));
        }
        if method_name == "create" {
            let given = args.first().filter(|given| given.is_truthy());
            if let Some(path) = given.and_then(|given| given.function_path("defaults")) {
                return Err(axios::function_refused(&path));
            }
            let merged = axios::merge_config(defaults, given);
            return Ok(JsValue::Native(NativeHandle::Axios(merged.map(Arc::new))));
        }
        let lower_method = method_name.to_ascii_lowercase();

        let has_body_arg = matches!(lower_method.as_str(), "post" | "put" | "patch");
        let (positional_url, raw_body_val, given_config) = if lower_method == "request" {
            (None, None, args.first())
        } else if has_body_arg {
            (
                args.first().map(JsValue::to_js_string),
                args.get(1),
                args.get(2),
            )
        } else {
            (args.first().map(JsValue::to_js_string), None, args.get(1))
        };
        let merged_config = axios::merge_config(defaults, given_config);
        let raw_config_val = merged_config.as_ref();

        let function_at = raw_body_val
            .and_then(|body| body.function_path("data"))
            .or_else(|| raw_config_val.and_then(|config| config.function_path("config")));
        if let Some(path) = function_at {
            return Err(axios::function_refused(&path));
        }
        self.host.begin_wait();
        let data_json = match raw_body_val.filter(|body| body.is_truthy()) {
            Some(body) => body.to_json(&self.host.memory)?,
            None => None,
        };
        let config_json = match raw_config_val {
            Some(config) => config.to_json(&self.host.memory)?,
            None => None,
        };
        let config_map: Option<&Map<String, Value>> =
            config_json.as_ref().and_then(Value::as_object);

        let url_bytes = positional_url.as_deref().map_or(0, str::len);
        let config_bytes = config_json.as_ref().map_or(0, json_len);
        let call = if has_body_arg {
            HttpCallSize::WithBody {
                url: url_bytes,
                data: data_json.as_ref().map_or(0, json_len),
                config: config_bytes,
            }
        } else if lower_method == "request" {
            let mut without_data = config_map.cloned().unwrap_or_default();
            without_data.remove("data");
            HttpCallSize::Request {
                config: config_bytes,
                config_without_data: json_len(&Value::Object(without_data)),
            }
        } else {
            HttpCallSize::WithoutBody {
                url: url_bytes,
                config: config_bytes,
            }
        };
        let _in_flight_guard = self.host.http_budget.reserve_request(call)?;

        let mut sanitized = validate_and_strip_config(config_map)?;
        let (effective_url, mut target) =
            resolve_request_target(&lower_method, positional_url.as_deref(), config_map)?;
        let response_config =
            axios::response_config(&lower_method, config_map, &target, &sanitized);

        let final_url = if sanitized.query_params.is_empty() {
            effective_url
        } else {
            target
                .query_pairs_mut()
                .extend_pairs(&sanitized.query_params);
            target.into()
        };

        let effective_verb = if lower_method == "request" {
            match config_map.and_then(|m| m.get("method")) {
                Some(Value::String(method)) if !method.is_empty() => method.to_uppercase(),
                Some(method) if json_is_truthy(method) => {
                    return Err(SandboxError::HttpError(
                        "(utils$1.getSafeProp(...) || utils$1.getSafeProp(...) || \"get\").toLowerCase is not a function"
                            .to_string(),
                    ));
                }
                _ => "GET".to_string(),
            }
        } else {
            lower_method.to_ascii_uppercase()
        };

        let body_value: Option<Value> = if has_body_arg {
            data_json
        } else {
            config_map.and_then(|m| m.get("data")).cloned()
        };

        let mut headers = std::mem::take(&mut sanitized.headers);
        let has_content_type = |headers: &BTreeMap<String, String>| {
            headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("content-type"))
        };
        let body_bytes: Option<Vec<u8>> = match body_value.filter(json_is_truthy) {
            None => None,
            Some(Value::String(s)) => Some(s.into_bytes()),
            Some(Value::Number(_) | Value::Bool(_)) => {
                return Err(SandboxError::HttpError(
                    "Data after transformation must be a string, an ArrayBuffer, a Buffer, or a Stream"
                        .to_string(),
                ));
            }
            Some(other) => {
                if !has_content_type(&headers) {
                    headers.insert("content-type".to_string(), "application/json".to_string());
                }
                Some(other.to_string().into_bytes())
            }
        };
        if matches!(effective_verb.as_str(), "POST" | "PUT" | "PATCH")
            && !has_content_type(&headers)
        {
            headers.insert(
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            );
        }

        if body_bytes
            .as_ref()
            .is_some_and(|body| body.len() > sanitized.max_body_length)
        {
            return Err(SandboxError::HttpError(
                "Request body larger than maxBodyLength limit".to_string(),
            ));
        }

        let remaining_ms = self.host.remaining_duration().as_millis() as u64;
        let request_timeout = sanitized.timeout_ms.filter(|t| *t < remaining_ms);
        let timeout_message = config_map
            .and_then(|m| m.get("timeoutErrorMessage"))
            .and_then(Value::as_str)
            .filter(|message| !message.is_empty())
            .map_or_else(
                || format!("timeout of {}ms exceeded", sanitized.timeout_text),
                str::to_string,
            );

        let remaining_resp = self.host.http_budget.remaining_response_bytes();
        let req = HttpBridgeRequest {
            method: effective_verb,
            url: final_url,
            headers,
            body: body_bytes,
            timeout_ms: remaining_ms.max(1),
            max_response_bytes: remaining_resp.min(sanitized.max_content_length),
            reject_unauthorized: sanitized.reject_unauthorized,
            tls_options: sanitized.tls_options.clone(),
        };

        let HttpBridgeResponse {
            status,
            status_text,
            headers,
            body,
            body_failure,
        } = match request_timeout {
            Some(ms) => tokio::time::timeout(
                Duration::from_millis(ms),
                self.host.http_bridge.execute(req),
            )
            .await
            .map_err(|_| SandboxError::HttpError(timeout_message))??,
            None => self.host.http_bridge.execute(req).await?,
        };
        let refusal = self.host.http_budget.charge_response(
            body.len(),
            body_failure,
            sanitized.max_content_length,
        );
        let body = refusal.as_ref().map_or(body, |_| Vec::new());
        self.host.memory.ensure_room(body.len())?;

        let mut out = JsObjectData::new();
        out.insert("status".to_string(), JsValue::Number(f64::from(status)));
        out.insert("statusText".to_string(), JsValue::string(status_text));
        out.insert("headers".to_string(), axios::header_object(&headers));
        out.insert("config".to_string(), response_config.clone());
        out.insert("request".to_string(), axios::opaque_request());
        match axios::response_data(body, &sanitized, &self.host.memory) {
            Ok(data) => {
                out.insert("data".to_string(), data);
            }
            Err(axios::DataError::Limit(error)) => return Err(error),
            Err(axios::DataError::Refused {
                name,
                message,
                code,
                data,
            }) => {
                if let Some(data) = data {
                    out.insert("data".to_string(), data);
                }
                let response = JsValue::object_data(out);
                let error = axios::error(name, message, code, status, response_config, response);
                return Err(self.throw_value(error));
            }
        }
        let response = JsValue::object_data(out);
        if let Some(message) = refusal {
            let error = axios::body_error(&message, status, response_config, response);
            return Err(self.throw_value(error));
        }
        if sanitized.accepts_status(status) {
            return Ok(response);
        }
        Err(self.throw_value(axios::status_error(status, response_config, response)))
    }

    fn call_bytes_method(
        &self,
        bytes: &JsValue,
        method: &str,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        if method != "toString" {
            return Err(callee.not_a_function());
        }
        let text = bytes.to_js_string();
        self.host.memory.ensure_room(text.len())?;
        Ok(JsValue::string(text))
    }

    fn iterated(&self, value: JsValue) -> Result<Option<Vec<JsValue>>, SandboxError> {
        Ok(Some(match value {
            JsValue::Array(cell) => cell.snapshot(),
            JsValue::String(text) => self.chars_of(&text)?,
            JsValue::Bytes(bytes) => {
                self.host
                    .memory
                    .ensure_room(bytes.len().saturating_mul(size_of::<JsValue>()))?;
                bytes
                    .iter()
                    .map(|byte| JsValue::Number(f64::from(*byte)))
                    .collect()
            }
            _ => return Ok(None),
        }))
    }

    fn own_entries(&self, value: &JsValue) -> Result<Vec<(String, JsValue)>, SandboxError> {
        match value {
            JsValue::Null | JsValue::Undefined => Err(not_an_object()),
            JsValue::Object(cell) => Ok(cell.lock().enumerable_entries_cloned()),
            JsValue::Array(cell) => {
                let items = cell.snapshot();
                let count = items.len();
                self.ensure_room_for_strings(count.saturating_mul(10), count.saturating_mul(2))?;
                Ok(items
                    .into_iter()
                    .enumerate()
                    .map(|(index, element)| (index.to_string(), element))
                    .collect())
            }
            JsValue::String(text) => {
                let units = utf16_units_as_strings(text);
                let count = units.len();
                self.ensure_room_for_strings(count.saturating_mul(10), count.saturating_mul(2))?;
                Ok(units
                    .into_iter()
                    .enumerate()
                    .map(|(index, unit)| (index.to_string(), JsValue::string(unit)))
                    .collect())
            }
            JsValue::Bytes(bytes) => {
                let count = bytes.len();
                self.ensure_room_for_strings(count.saturating_mul(10), count.saturating_mul(2))?;
                Ok(bytes
                    .iter()
                    .enumerate()
                    .map(|(index, byte)| (index.to_string(), JsValue::Number(f64::from(*byte))))
                    .collect())
            }
            _ => Ok(Vec::new()),
        }
    }

    fn chars_of(&self, s: &str) -> Result<Vec<JsValue>, SandboxError> {
        self.ensure_room_for_strings(s.len(), s.chars().count())?;
        Ok(s.chars().map(|c| JsValue::string(c.to_string())).collect())
    }

    fn ensure_room_for_strings(&self, bytes: usize, count: usize) -> Result<(), SandboxError> {
        let each = size_of::<JsValue>().saturating_add(Tracked::<String>::HOLDER_BYTES);
        self.host
            .memory
            .ensure_room(bytes.saturating_add(count.saturating_mul(each)))
    }

    async fn call_string_method(
        &self,
        s: &str,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        Ok(match method {
            "trim" => JsValue::string(s.trim().to_string()),
            "trimStart" | "trimLeft" => JsValue::string(s.trim_start().to_string()),
            "trimEnd" | "trimRight" => JsValue::string(s.trim_end().to_string()),
            "toLowerCase" => JsValue::string(s.to_lowercase()),
            "toUpperCase" => JsValue::string(s.to_uppercase()),
            "toString" | "valueOf" => JsValue::string(s.to_string()),
            "charAt" => {
                let idx = args.first().map_or(0.0, JsValue::to_number);
                let out = if idx.is_finite() && idx >= 0.0 {
                    char_string_at(s, idx as usize).unwrap_or_default()
                } else {
                    String::new()
                };
                JsValue::string(out)
            }
            "charCodeAt" => {
                let idx = args.first().map_or(0.0, JsValue::to_number);
                let val = if idx.is_finite() && idx >= 0.0 {
                    code_unit_at(s, idx as usize).map_or(f64::NAN, f64::from)
                } else {
                    f64::NAN
                };
                JsValue::Number(val)
            }
            "codePointAt" => {
                let idx = args.first().map_or(0.0, JsValue::to_number);
                if idx.is_finite() && idx >= 0.0 {
                    code_point_at(s, idx as usize)
                        .map_or(JsValue::Undefined, |cp| JsValue::Number(f64::from(cp)))
                } else {
                    JsValue::Undefined
                }
            }
            "at" => {
                let len = utf16_len(s) as isize;
                let idx = args.first().map_or(0, |v| v.to_number() as isize);
                let resolved = if idx < 0 { len + idx } else { idx };
                if resolved >= 0 && resolved < len {
                    char_string_at(s, resolved as usize)
                        .map(JsValue::string)
                        .unwrap_or(JsValue::Undefined)
                } else {
                    JsValue::Undefined
                }
            }
            "includes" | "indexOf" => {
                if method == "includes" && matches!(args.first(), Some(JsValue::RegExp(_))) {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: First argument to String.prototype.includes must not be a regular expression"
                            .to_string(),
                    ));
                }
                let needle = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                let from = utf16_position(s, args.get(1), 0);
                let found = utf16_index_of(s, &needle, from);
                match (method, found) {
                    ("includes", found) => JsValue::Bool(found.is_some()),
                    (_, Some(index)) => JsValue::Number(index as f64),
                    (_, None) => JsValue::Number(-1.0),
                }
            }
            "lastIndexOf" => {
                let needle = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                let from = match args.get(1) {
                    None | Some(JsValue::Undefined) => None,
                    Some(v) => {
                        let n = v.to_number();
                        if n.is_nan() {
                            None
                        } else if n <= 0.0 {
                            Some(0)
                        } else {
                            Some((n as usize).min(utf16_len(s)))
                        }
                    }
                };
                match utf16_last_index_of(s, &needle, from) {
                    Some(idx) => JsValue::Number(idx as f64),
                    None => JsValue::Number(-1.0),
                }
            }
            "startsWith" => {
                if matches!(args.first(), Some(JsValue::RegExp(_))) {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: First argument to String.prototype.startsWith must not be a regular expression"
                            .to_string(),
                    ));
                }
                let needle = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                let from = utf16_position(s, args.get(1), 0);
                JsValue::Bool(utf16_starts_with(s, &needle, from))
            }
            "endsWith" => {
                if matches!(args.first(), Some(JsValue::RegExp(_))) {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: First argument to String.prototype.endsWith must not be a regular expression"
                            .to_string(),
                    ));
                }
                let needle = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                let end = utf16_position(s, args.get(1), usize::MAX);
                JsValue::Bool(utf16_ends_with(s, &needle, end))
            }
            "padStart" | "padEnd" => {
                let target_len = args.first().map_or(0.0, JsValue::to_number).max(0.0) as usize;
                let cur_len = utf16_len(s);
                if target_len <= cur_len {
                    return Ok(JsValue::string(s.to_string()));
                }
                let pad_str = match args.get(1) {
                    None | Some(JsValue::Undefined) => " ".to_string(),
                    Some(v) => v.to_js_string(),
                };
                if pad_str.is_empty() {
                    return Ok(JsValue::string(s.to_string()));
                }
                let fill_len = target_len - cur_len;
                let pad_unit_len = utf16_len(&pad_str).max(1);
                let repeats = fill_len.div_ceil(pad_unit_len);
                let total_bytes = s
                    .len()
                    .saturating_add(pad_str.len().saturating_mul(repeats));
                self.host.memory.ensure_room(total_bytes)?;
                let repeated = pad_str.repeat(repeats);
                let filler = utf16_slice(&repeated, 0, fill_len);
                let out = if method == "padStart" {
                    format!("{filler}{s}")
                } else {
                    format!("{s}{filler}")
                };
                JsValue::string(out)
            }
            "match" => {
                let re = match args.first() {
                    Some(JsValue::RegExp(re)) => Arc::clone(re),
                    None | Some(JsValue::Undefined) => JsRegExp::compile("", "")?,
                    Some(v) => JsRegExp::compile(&v.to_js_string(), "")?,
                };
                if re.global {
                    re.set_last_index(0);
                    let matches = re.find_all(s);
                    if matches.is_empty() {
                        JsValue::Null
                    } else {
                        let out: Vec<JsValue> = matches
                            .into_iter()
                            .map(|m| JsValue::string(&s[m.byte_start..m.byte_end]))
                            .collect();
                        JsValue::array(out)
                    }
                } else {
                    match re.exec(s) {
                        Some(m) => match_to_js_array(m, s),
                        None => JsValue::Null,
                    }
                }
            }
            "matchAll" => {
                let re = match args.first() {
                    Some(JsValue::RegExp(re)) => {
                        if !re.global {
                            return Err(SandboxError::RuntimeError(
                                "TypeError: String.prototype.matchAll called with a non-global RegExp argument"
                                    .to_string(),
                            ));
                        }
                        Arc::clone(re)
                    }
                    None | Some(JsValue::Undefined) => JsRegExp::compile("", "g")?,
                    Some(v) => JsRegExp::compile(&v.to_js_string(), "g")?,
                };
                let matches = re.find_all(s);
                let out: Vec<JsValue> = matches
                    .into_iter()
                    .map(|m| match_to_js_array(m, s))
                    .collect();
                JsValue::array(out)
            }
            "search" => {
                let re = match args.first() {
                    Some(JsValue::RegExp(re)) => Arc::clone(re),
                    None | Some(JsValue::Undefined) => JsRegExp::compile("", "")?,
                    Some(v) => JsRegExp::compile(&v.to_js_string(), "")?,
                };
                match re.match_at(s, 0, false) {
                    Some(m) => JsValue::Number(m.utf16_index as f64),
                    None => JsValue::Number(-1.0),
                }
            }
            "split" => {
                let limit = match args.get(1) {
                    None | Some(JsValue::Undefined) => u32::MAX,
                    Some(limit) => to_uint32(limit),
                } as usize;
                if limit == 0 {
                    return Ok(JsValue::array(Vec::new()));
                }
                match args.first() {
                    None | Some(JsValue::Undefined) => {
                        JsValue::array(vec![JsValue::string(s.to_string())])
                    }
                    Some(JsValue::RegExp(re)) => {
                        let matches = re.find_all(s);
                        let mut parts: Vec<JsValue> = Vec::new();
                        let mut last_end = 0usize;
                        for m in matches {
                            if parts.len() >= limit {
                                break;
                            }
                            if m.byte_start == m.byte_end && m.byte_start == last_end {
                                continue;
                            }
                            parts.push(JsValue::string(&s[last_end..m.byte_start]));
                            for cap in m.groups.into_iter().skip(1) {
                                if parts.len() >= limit {
                                    break;
                                }
                                parts.push(match cap {
                                    Some(text) => JsValue::string(text),
                                    None => JsValue::Undefined,
                                });
                            }
                            last_end = m.byte_end;
                        }
                        if parts.len() < limit {
                            parts.push(JsValue::string(&s[last_end..]));
                        }
                        self.ensure_room_for_strings(s.len(), parts.len())?;
                        JsValue::array(parts)
                    }
                    Some(sep_val) => {
                        let arg0 = sep_val.to_js_string();
                        let parts: Vec<JsValue> = if arg0.is_empty() {
                            let units = utf16_units_as_strings(s);
                            self.ensure_room_for_strings(s.len(), units.len())?;
                            units.into_iter().map(JsValue::string).collect()
                        } else {
                            let count = s.matches(arg0.as_str()).count() + 1;
                            self.ensure_room_for_strings(s.len(), count)?;
                            s.split(&arg0)
                                .map(|p| JsValue::string(p.to_string()))
                                .collect()
                        };
                        JsValue::array(parts.into_iter().take(limit).collect())
                    }
                }
            }
            "replace" | "replaceAll" => {
                let is_all = method == "replaceAll";
                let replacer = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                match args.first() {
                    Some(JsValue::RegExp(re)) => {
                        if is_all && !re.global {
                            return Err(SandboxError::RuntimeError(
                                "TypeError: String.prototype.replaceAll called with a non-global RegExp argument"
                                    .to_string(),
                            ));
                        }
                        let matches = if re.global {
                            re.set_last_index(0);
                            re.find_all(s)
                        } else {
                            re.match_at(s, 0, false).into_iter().collect()
                        };
                        let mut out = String::with_capacity(s.len());
                        let mut last_end = 0usize;
                        for m in matches {
                            self.host.check_budget(1)?;
                            out.push_str(&s[last_end..m.byte_start]);
                            let replacement = if replacer.is_function() {
                                let mut cb_args: Vec<JsValue> = m
                                    .groups
                                    .iter()
                                    .map(|g| match g {
                                        Some(t) => JsValue::string(t.clone()),
                                        None => JsValue::Undefined,
                                    })
                                    .collect();
                                cb_args.push(JsValue::Number(m.utf16_index as f64));
                                cb_args.push(JsValue::string(s.to_string()));
                                self.call_value(
                                    &replacer,
                                    JsValue::Undefined,
                                    cb_args,
                                    depth + 1,
                                    Callee::Callback(&replacer),
                                )
                                .await?
                                .to_js_string()
                            } else {
                                expand_replacement(&replacer.to_js_string(), s, &m)
                            };
                            out.push_str(&replacement);
                            self.host.memory.ensure_room(out.len())?;
                            last_end = m.byte_end;
                        }
                        out.push_str(&s[last_end..]);
                        self.host.memory.ensure_room(out.len())?;
                        JsValue::string(out)
                    }
                    other => {
                        let search = other.unwrap_or(&JsValue::Undefined).to_js_string();
                        if replacer.is_function() {
                            let mut out = String::with_capacity(s.len());
                            if is_all {
                                if search.is_empty() {
                                    let mut u16_pos = 0usize;
                                    for ch in s.chars() {
                                        self.host.check_budget(1)?;
                                        let rep = self
                                            .call_value(
                                                &replacer,
                                                JsValue::Undefined,
                                                vec![
                                                    JsValue::string(""),
                                                    JsValue::Number(u16_pos as f64),
                                                    JsValue::string(s.to_string()),
                                                ],
                                                depth + 1,
                                                Callee::Callback(&replacer),
                                            )
                                            .await?
                                            .to_js_string();
                                        out.push_str(&rep);
                                        out.push(ch);
                                        u16_pos += ch.len_utf16();
                                    }
                                    let rep = self
                                        .call_value(
                                            &replacer,
                                            JsValue::Undefined,
                                            vec![
                                                JsValue::string(""),
                                                JsValue::Number(u16_pos as f64),
                                                JsValue::string(s.to_string()),
                                            ],
                                            depth + 1,
                                            Callee::Callback(&replacer),
                                        )
                                        .await?
                                        .to_js_string();
                                    out.push_str(&rep);
                                } else {
                                    let mut last = 0usize;
                                    for (pos, matched) in s.match_indices(&search) {
                                        self.host.check_budget(1)?;
                                        out.push_str(&s[last..pos]);
                                        let u16_idx = s[..pos].encode_utf16().count();
                                        let rep = self
                                            .call_value(
                                                &replacer,
                                                JsValue::Undefined,
                                                vec![
                                                    JsValue::string(matched),
                                                    JsValue::Number(u16_idx as f64),
                                                    JsValue::string(s.to_string()),
                                                ],
                                                depth + 1,
                                                Callee::Callback(&replacer),
                                            )
                                            .await?
                                            .to_js_string();
                                        out.push_str(&rep);
                                        last = pos + matched.len();
                                    }
                                    out.push_str(&s[last..]);
                                }
                            } else if let Some(pos) = s.find(&search) {
                                out.push_str(&s[..pos]);
                                let u16_idx = s[..pos].encode_utf16().count();
                                let rep = self
                                    .call_value(
                                        &replacer,
                                        JsValue::Undefined,
                                        vec![
                                            JsValue::string(search.clone()),
                                            JsValue::Number(u16_idx as f64),
                                            JsValue::string(s.to_string()),
                                        ],
                                        depth + 1,
                                        Callee::Callback(&replacer),
                                    )
                                    .await?
                                    .to_js_string();
                                out.push_str(&rep);
                                out.push_str(&s[pos + search.len()..]);
                            } else {
                                out.push_str(s);
                            }
                            self.host.memory.ensure_room(out.len())?;
                            JsValue::string(out)
                        } else {
                            let arg1 = replacer.to_js_string();
                            if is_all {
                                let matches = if search.is_empty() {
                                    s.chars().count() + 1
                                } else {
                                    s.matches(search.as_str()).count()
                                };
                                self.host.memory.ensure_room(
                                    s.len().saturating_add(matches.saturating_mul(arg1.len())),
                                )?;
                                JsValue::string(s.replace(&search, &arg1))
                            } else {
                                let out = s.replacen(&search, &arg1, 1);
                                self.host.memory.ensure_room(out.len())?;
                                JsValue::string(out)
                            }
                        }
                    }
                }
            }
            "repeat" => {
                let count = args.first().map_or(0.0, JsValue::to_number);
                if count.is_infinite() || count <= -1.0 {
                    return Err(SandboxError::RuntimeError(format!(
                        "RangeError: Invalid count value: {}",
                        JsValue::Number(count).to_js_string()
                    )));
                }
                let count = count as usize;
                let total = s.len().saturating_mul(count);
                self.host.memory.ensure_room(total)?;
                JsValue::string(s.repeat(count))
            }
            "slice" | "substring" => {
                let len = utf16_len(s);
                let (start, end) = slice_bounds(len, &args, method == "slice");
                let (start, end) = if method == "substring" && start > end {
                    (end, start)
                } else {
                    (start, end)
                };
                JsValue::string(utf16_slice(s, start, end))
            }
            "substr" => {
                let len = utf16_len(s) as isize;
                let raw_start = args.first().map_or(0, |v| v.to_number() as isize);
                let start = if raw_start < 0 {
                    (len + raw_start).max(0) as usize
                } else {
                    raw_start.min(len) as usize
                };
                let count = match args.get(1) {
                    None | Some(JsValue::Undefined) => (len as usize).saturating_sub(start),
                    Some(v) => {
                        (v.to_number().max(0.0) as usize).min((len as usize).saturating_sub(start))
                    }
                };
                JsValue::string(utf16_slice(s, start, start.saturating_add(count)))
            }
            "concat" => {
                let mut out = s.to_string();
                for a in &args {
                    out.push_str(&a.to_js_string());
                }
                self.host.memory.ensure_room(out.len())?;
                JsValue::string(out)
            }
            _ => return Err(callee.not_a_function()),
        })
    }

    async fn call_array_method(
        &self,
        cell: &SharedCell<JsArrayData>,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let arr_val = JsValue::Array(cell.clone());
        match method {
            "push" => {
                for value in &args {
                    check_nesting_at(value, 1)?;
                }
                let len = cell.push_all(args);
                self.host.memory.check()?;
                Ok(JsValue::Number(len as f64))
            }
            "pop" => Ok(cell.edit(|d| d.items.pop()).unwrap_or(JsValue::Undefined)),
            "shift" => Ok(cell.edit(|d| {
                if d.items.is_empty() {
                    JsValue::Undefined
                } else {
                    d.items.remove(0)
                }
            })),
            "unshift" => {
                for value in &args {
                    check_nesting_at(value, 1)?;
                }
                let has_cont = args
                    .iter()
                    .any(|v| matches!(v, JsValue::Array(_) | JsValue::Object(_)));
                let len = cell.edit(|d| {
                    d.items.splice(0..0, args);
                    d.items.len()
                });
                if has_cont {
                    bump_nesting_epoch();
                }
                self.host.memory.check()?;
                Ok(JsValue::Number(len as f64))
            }
            "reverse" => {
                cell.edit(|d| d.items.reverse());
                Ok(arr_val)
            }
            "toReversed" => {
                let mut copy = cell.snapshot();
                copy.reverse();
                Ok(JsValue::array(copy))
            }
            "splice" => {
                let len = cell.len();
                let start = match args.first() {
                    None | Some(JsValue::Undefined) => return Ok(JsValue::array(Vec::new())),
                    Some(v) => {
                        let i = v.to_number() as isize;
                        if i < 0 {
                            (len as isize + i).max(0) as usize
                        } else {
                            (i as usize).min(len)
                        }
                    }
                };
                let delete_count = match args.get(1) {
                    None | Some(JsValue::Undefined) => len.saturating_sub(start),
                    Some(v) => (v.to_number().max(0.0) as usize).min(len.saturating_sub(start)),
                };
                let insert_items: Vec<JsValue> = args.into_iter().skip(2).collect();
                for v in &insert_items {
                    check_nesting_at(v, 1)?;
                }
                let has_cont = insert_items
                    .iter()
                    .any(|v| matches!(v, JsValue::Array(_) | JsValue::Object(_)));
                let removed: Vec<JsValue> = cell.edit(|d| {
                    let end = (start + delete_count).min(d.items.len());
                    d.items.splice(start..end, insert_items).collect()
                });
                if has_cont {
                    bump_nesting_epoch();
                }
                self.host.memory.check()?;
                Ok(JsValue::array(removed))
            }
            "fill" => {
                let fill_val = args.first().cloned().unwrap_or(JsValue::Undefined);
                check_nesting_at(&fill_val, 1)?;
                let len = cell.len();
                let slice_args: Vec<JsValue> = args.into_iter().skip(1).collect();
                let (start, end) = slice_bounds(len, &slice_args, true);
                let has_cont = matches!(fill_val, JsValue::Array(_) | JsValue::Object(_));
                cell.edit(|d| {
                    let end = end.min(d.items.len());
                    for slot in d.items.get_mut(start..end).into_iter().flatten() {
                        *slot = fill_val.clone();
                    }
                });
                if has_cont {
                    bump_nesting_epoch();
                }
                Ok(arr_val)
            }
            "sort" | "toSorted" => {
                let compare_fn = args.first().filter(|v| !matches!(v, JsValue::Undefined));
                if let Some(cb) = compare_fn {
                    callback(Some(cb))?;
                }
                let snapshot = cell.snapshot();
                let sorted = self.sort_items(snapshot, compare_fn, depth + 1).await?;
                if method == "toSorted" {
                    Ok(JsValue::array(sorted))
                } else {
                    cell.edit(|d| d.items = sorted);
                    Ok(arr_val)
                }
            }
            "at" => {
                let len = cell.len() as isize;
                let idx = args.first().map_or(0, |v| v.to_number() as isize);
                let resolved = if idx < 0 { len + idx } else { idx };
                if resolved >= 0 && resolved < len {
                    Ok(cell
                        .lock()
                        .items
                        .get(resolved as usize)
                        .cloned()
                        .unwrap_or(JsValue::Undefined))
                } else {
                    Ok(JsValue::Undefined)
                }
            }
            "toString" => Ok(JsValue::string(arr_val.to_js_string())),
            "join" => {
                let sep = match args.first() {
                    None | Some(JsValue::Undefined) => ",".to_string(),
                    Some(v) => v.to_js_string(),
                };
                let arr = cell.snapshot();
                let parts = arr
                    .iter()
                    .map(|v| match v {
                        JsValue::Null | JsValue::Undefined => String::new(),
                        other => other.to_js_string(),
                    })
                    .collect::<Vec<_>>();
                let total = parts.iter().map(String::len).fold(
                    sep.len().saturating_mul(parts.len().saturating_sub(1)),
                    usize::saturating_add,
                );
                self.host.memory.ensure_room(total)?;
                Ok(JsValue::string(parts.join(&sep)))
            }
            "includes" => {
                let needle = args.first().unwrap_or(&JsValue::Undefined);
                let arr = cell.snapshot();
                let start = args.get(1).map_or(0, |v| {
                    slice_bounds(arr.len(), std::slice::from_ref(v), true).0
                });
                Ok(JsValue::Bool(arr[start..].iter().any(|item| {
                    item.strict_eq(needle)
                        || matches!((item, needle), (JsValue::Number(a), JsValue::Number(b)) if a.is_nan() && b.is_nan())
                })))
            }
            "indexOf" => {
                let needle = args.first().unwrap_or(&JsValue::Undefined);
                let arr = cell.snapshot();
                let start = args.get(1).map_or(0, |v| {
                    slice_bounds(arr.len(), std::slice::from_ref(v), true).0
                });
                let idx = arr[start..]
                    .iter()
                    .position(|item| item.strict_eq(needle))
                    .map_or(-1.0, |i| (start + i) as f64);
                Ok(JsValue::Number(idx))
            }
            "lastIndexOf" => {
                let needle = args.first().unwrap_or(&JsValue::Undefined);
                let arr = cell.snapshot();
                if arr.is_empty() {
                    return Ok(JsValue::Number(-1.0));
                }
                let from = match args.get(1) {
                    None | Some(JsValue::Undefined) => arr.len() - 1,
                    Some(v) => {
                        let i = v.to_number() as isize;
                        let resolved = if i < 0 { arr.len() as isize + i } else { i };
                        if resolved < 0 {
                            return Ok(JsValue::Number(-1.0));
                        }
                        (resolved as usize).min(arr.len() - 1)
                    }
                };
                let idx = arr[..=from]
                    .iter()
                    .rposition(|item| item.strict_eq(needle))
                    .map_or(-1.0, |i| i as f64);
                Ok(JsValue::Number(idx))
            }
            "slice" => {
                let arr = cell.snapshot();
                let (start, end) = slice_bounds(arr.len(), &args, true);
                let slice = if start < end {
                    arr[start..end].to_vec()
                } else {
                    Vec::new()
                };
                Ok(JsValue::array(slice))
            }
            "concat" => {
                let mut out = cell.snapshot();
                for a in args {
                    match a {
                        JsValue::Array(other) => out.extend(other.snapshot()),
                        other => out.push(other),
                    }
                }
                self.host
                    .memory
                    .ensure_room(out.len().saturating_mul(size_of::<JsValue>()))?;
                Ok(JsValue::array(out))
            }
            "flat" => {
                let d = match args.first() {
                    None | Some(JsValue::Undefined) => 1.0,
                    Some(depth) => depth.to_number(),
                };
                let arr = cell.snapshot();
                let mut out = Vec::new();
                flatten_into(&mut out, &arr, if d >= 1.0 { d as usize } else { 0 });
                self.host
                    .memory
                    .ensure_room(out.len().saturating_mul(size_of::<JsValue>()))?;
                Ok(JsValue::array(out))
            }
            "flatMap" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                let mut out = Vec::new();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    let mapped = self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                    match mapped {
                        JsValue::Array(inner) => out.extend(inner.snapshot()),
                        other => out.push(other),
                    }
                }
                Ok(JsValue::array(out))
            }
            "map" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                let mut out = Vec::with_capacity(arr.len());
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    let mapped = self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                    out.push(mapped);
                }
                Ok(JsValue::array(out))
            }
            "filter" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                let mut out = Vec::new();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    let keep = self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                    if keep.is_truthy() {
                        out.push(item.clone());
                    }
                }
                Ok(JsValue::array(out))
            }
            "reduce" => {
                let cb = callback(args.first())?;
                let arr = cell.snapshot();
                let (mut acc, start_idx) = if let Some(init) = args.get(1) {
                    (init.clone(), 0usize)
                } else if let Some(first) = arr.first() {
                    (first.clone(), 1usize)
                } else {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: Reduce of empty array with no initial value".to_string(),
                    ));
                };
                for (i, item) in arr.iter().enumerate().skip(start_idx) {
                    self.host.check_budget(1)?;
                    acc = self
                        .call_value(
                            cb,
                            JsValue::Undefined,
                            vec![
                                acc,
                                item.clone(),
                                JsValue::Number(i as f64),
                                arr_val.clone(),
                            ],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                }
                Ok(acc)
            }
            "reduceRight" => {
                let cb = callback(args.first())?;
                let arr = cell.snapshot();
                let (mut acc, end_len) = if let Some(init) = args.get(1) {
                    (init.clone(), arr.len())
                } else if let Some(last) = arr.last() {
                    (last.clone(), arr.len() - 1)
                } else {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: Reduce of empty array with no initial value".to_string(),
                    ));
                };
                for (i, item) in arr[..end_len].iter().enumerate().rev() {
                    self.host.check_budget(1)?;
                    acc = self
                        .call_value(
                            cb,
                            JsValue::Undefined,
                            vec![
                                acc,
                                item.clone(),
                                JsValue::Number(i as f64),
                                arr_val.clone(),
                            ],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                }
                Ok(acc)
            }
            "find" | "findIndex" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    if self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?
                        .is_truthy()
                    {
                        return Ok(if method == "find" {
                            item.clone()
                        } else {
                            JsValue::Number(i as f64)
                        });
                    }
                }
                Ok(if method == "find" {
                    JsValue::Undefined
                } else {
                    JsValue::Number(-1.0)
                })
            }
            "findLast" | "findLastIndex" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                for (i, item) in arr.iter().enumerate().rev() {
                    self.host.check_budget(1)?;
                    if self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?
                        .is_truthy()
                    {
                        return Ok(if method == "findLast" {
                            item.clone()
                        } else {
                            JsValue::Number(i as f64)
                        });
                    }
                }
                Ok(if method == "findLast" {
                    JsValue::Undefined
                } else {
                    JsValue::Number(-1.0)
                })
            }
            "some" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    if self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?
                        .is_truthy()
                    {
                        return Ok(JsValue::Bool(true));
                    }
                }
                Ok(JsValue::Bool(false))
            }
            "every" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    if !self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?
                        .is_truthy()
                    {
                        return Ok(JsValue::Bool(false));
                    }
                }
                Ok(JsValue::Bool(true))
            }
            "forEach" => {
                let cb = callback(args.first())?;
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arr = cell.snapshot();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    let _ = self
                        .call_value(
                            cb,
                            this_arg.clone(),
                            vec![item.clone(), JsValue::Number(i as f64), arr_val.clone()],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                }
                Ok(JsValue::Undefined)
            }
            _ => Err(callee.not_a_function()),
        }
    }

    /// Stable ECMAScript `Array.prototype.sort` (ES2019): `undefined` elements
    /// sort to the end; non-undefined elements sort via UTF-16 lexicographical
    /// order by default or an async merge sort when a `compareFn` is provided.
    async fn sort_items(
        &self,
        items: Vec<JsValue>,
        compare_fn: Option<&JsValue>,
        depth: usize,
    ) -> Result<Vec<JsValue>, SandboxError> {
        let mut defined = Vec::with_capacity(items.len());
        let mut undef_count = 0usize;
        for item in items {
            if matches!(item, JsValue::Undefined) {
                undef_count += 1;
            } else {
                defined.push(item);
            }
        }
        match compare_fn {
            None => {
                let mut keyed: Vec<(Vec<u16>, JsValue)> = defined
                    .into_iter()
                    .map(|v| (v.to_js_string().encode_utf16().collect(), v))
                    .collect();
                keyed.sort_by(|a, b| a.0.cmp(&b.0));
                let mut out: Vec<JsValue> = keyed.into_iter().map(|(_, v)| v).collect();
                out.resize(out.len() + undef_count, JsValue::Undefined);
                Ok(out)
            }
            Some(cb) => {
                let mut sorted = self.merge_sort(defined, cb, depth).await?;
                sorted.resize(sorted.len() + undef_count, JsValue::Undefined);
                Ok(sorted)
            }
        }
    }

    fn merge_sort<'a>(
        &'a self,
        mut items: Vec<JsValue>,
        cb: &'a JsValue,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<JsValue>, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            if items.len() <= 1 {
                return Ok(items);
            }
            let mid = items.len() / 2;
            let right = items.split_off(mid);
            let left = self.merge_sort(items, cb, depth).await?;
            let right = self.merge_sort(right, cb, depth).await?;
            let mut merged = Vec::with_capacity(left.len() + right.len());
            let mut li = 0usize;
            let mut ri = 0usize;
            while li < left.len() && ri < right.len() {
                self.host.check_budget(1)?;
                let cmp = self
                    .call_value(
                        cb,
                        JsValue::Undefined,
                        vec![left[li].clone(), right[ri].clone()],
                        depth,
                        Callee::Callback(cb),
                    )
                    .await?
                    .to_number();
                // Stable: keep left element first when cmp <= 0 or NaN.
                if cmp > 0.0 {
                    merged.push(right[ri].clone());
                    ri += 1;
                } else {
                    merged.push(left[li].clone());
                    li += 1;
                }
            }
            merged.extend_from_slice(&left[li..]);
            merged.extend_from_slice(&right[ri..]);
            Ok(merged)
        })
    }
}

fn hoist_pattern_names(
    pattern: &BindingPattern,
    fn_env: &Arc<Mutex<EnvFrame>>,
) -> Result<(), SandboxError> {
    match pattern {
        BindingPattern::Ident(name) => {
            EnvFrame::define_var(fn_env, name.clone(), JsValue::Undefined, true)
        }
        BindingPattern::Object(items) => {
            for item in items {
                match item {
                    ObjectPatternItem::Prop { pattern, .. } => {
                        hoist_pattern_names(pattern, fn_env)?;
                    }
                    ObjectPatternItem::Rest(name) => {
                        EnvFrame::define_var(fn_env, name.clone(), JsValue::Undefined, true)?;
                    }
                }
            }
            Ok(())
        }
        BindingPattern::Array(items) => {
            for item in items {
                match item {
                    ArrayPatternItem::Hole => {}
                    ArrayPatternItem::Item { pattern, .. } | ArrayPatternItem::Rest(pattern) => {
                        hoist_pattern_names(pattern, fn_env)?;
                    }
                }
            }
            Ok(())
        }
    }
}

fn read_object_property_sync(cell: &SharedCell<JsObjectData>, prop: &str) -> JsValue {
    let guard = cell.lock();
    if let Some(val) = guard.get(prop) {
        return val.clone();
    }
    match &guard.proto {
        ObjectProto::Object => {
            if prop == "constructor" {
                JsValue::Native(NativeHandle::ObjectNs)
            } else {
                JsValue::Undefined
            }
        }
        ObjectProto::Null => JsValue::Undefined,
        ObjectProto::Error(err_name) => {
            if prop == "name" {
                JsValue::string(*err_name)
            } else if prop == "constructor" {
                JsValue::Native(NativeHandle::BuiltinFn(Builtin::Error(err_name)))
            } else {
                JsValue::Undefined
            }
        }
        ObjectProto::Class(class) => {
            if prop == "constructor" {
                return JsValue::Class(Arc::clone(class));
            }
            if let Some(m) = class.find_method(prop) {
                return JsValue::Function(m);
            }
            if prop == "name" {
                if let Some(err_name) = class.inherited_error_name() {
                    return JsValue::string(err_name);
                }
            }
            JsValue::Undefined
        }
        ObjectProto::Custom(proto_cell) => {
            let next = proto_cell.clone();
            drop(guard);
            read_object_property_sync(&next, prop)
        }
    }
}

fn has_property_in_chain(cell: &SharedCell<JsObjectData>, key: &str) -> bool {
    let guard = cell.lock();
    if guard.contains_key(key) {
        return true;
    }
    match &guard.proto {
        ObjectProto::Class(class) => {
            class.find_method(key).is_some()
                || class.find_getter(key).is_some()
                || class.find_setter(key).is_some()
        }
        ObjectProto::Custom(proto_cell) => {
            let next = proto_cell.clone();
            drop(guard);
            has_property_in_chain(&next, key)
        }
        _ => false,
    }
}

fn delete_property(obj: &JsValue, prop: &str) -> bool {
    match obj {
        JsValue::Object(cell) => {
            let mut guard = cell.lock();
            if guard.frozen {
                return false;
            }
            guard.edit(|d| d.remove(prop));
            true
        }
        JsValue::Class(class) => {
            class.static_obj.edit(|d| d.remove(prop));
            true
        }
        _ => true,
    }
}

fn eval_instanceof(left: &JsValue, right: &JsValue) -> Result<bool, SandboxError> {
    if !right.is_function() {
        return Err(SandboxError::RuntimeError(
            "TypeError: Right-hand side of 'instanceof' is not callable".to_string(),
        ));
    }
    if !left.is_object() {
        return Ok(false);
    }
    Ok(match right {
        JsValue::Native(NativeHandle::ObjectNs) => true,
        JsValue::Native(NativeHandle::ArrayNs) => matches!(left, JsValue::Array(_)),
        JsValue::Native(NativeHandle::DateNs) => {
            matches!(left, JsValue::Native(NativeHandle::Date(_)))
        }
        JsValue::Native(NativeHandle::RegExpNs) => matches!(left, JsValue::RegExp(_)),
        JsValue::Native(NativeHandle::PromiseNs) => matches!(left, JsValue::Promise(_)),
        JsValue::Native(NativeHandle::FunctionNs) => left.is_function(),
        JsValue::Native(NativeHandle::BuiltinFn(Builtin::Error(expected))) => match left {
            JsValue::Object(cell) => {
                let guard = cell.lock();
                match &guard.proto {
                    ObjectProto::Error(actual) => *expected == "Error" || *actual == *expected,
                    ObjectProto::Class(class) => class
                        .inherited_error_name()
                        .is_some_and(|actual| *expected == "Error" || actual == *expected),
                    _ => false,
                }
            }
            _ => false,
        },
        JsValue::Class(target_class) => match left {
            JsValue::Object(cell) => match &cell.lock().proto {
                ObjectProto::Class(inst_class) => inst_class.inherits_from_class(target_class),
                _ => false,
            },
            _ => false,
        },
        JsValue::Function(ctor) => match (left, &ctor.prototype_obj) {
            (JsValue::Object(cell), Some(ctor_proto)) => {
                let mut cursor = cell.clone();
                for _ in 0..64 {
                    let next = match &cursor.lock().proto {
                        ObjectProto::Custom(p) => {
                            if SharedCell::ptr_eq(p, ctor_proto) {
                                return Ok(true);
                            }
                            p.clone()
                        }
                        _ => return Ok(false),
                    };
                    cursor = next;
                }
                false
            }
            _ => false,
        },
        _ => false,
    })
}

fn match_to_js_array(m: RegExpMatch, input: &str) -> JsValue {
    let items: Vec<JsValue> = m
        .groups
        .into_iter()
        .map(|g| match g {
            Some(text) => JsValue::string(text),
            None => JsValue::Undefined,
        })
        .collect();
    let mut extra = BTreeMap::new();
    extra.insert("index".to_string(), JsValue::Number(m.utf16_index as f64));
    extra.insert("input".to_string(), JsValue::string(input.to_string()));
    extra.insert(
        "groups".to_string(),
        match m.named_groups {
            Some(map) => JsValue::object_from_entries(map),
            None => JsValue::Undefined,
        },
    );
    JsValue::array_with_extra(items, extra)
}

fn utf16_cmp(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn format_radix_int(n: f64, radix: u32) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let neg = n < 0.0;
    let mut int = n.abs().trunc() as u128;
    if int == 0 {
        return "0".to_string();
    }
    let mut buf = Vec::new();
    let base = u128::from(radix);
    while int > 0 {
        let d = (int % base) as usize;
        buf.push(DIGITS[d]);
        int /= base;
    }
    if neg {
        buf.push(b'-');
    }
    buf.reverse();
    String::from_utf8_lossy(&buf).into_owned()
}

fn has_builtin_method(target: &JsValue, method: &str) -> bool {
    match target {
        JsValue::Native(handle) => !matches!(native_member(handle, method), JsValue::Undefined),
        JsValue::String(_) => matches!(
            method,
            "trim"
                | "trimStart"
                | "trimLeft"
                | "trimEnd"
                | "trimRight"
                | "toLowerCase"
                | "toUpperCase"
                | "toString"
                | "valueOf"
                | "charAt"
                | "charCodeAt"
                | "codePointAt"
                | "at"
                | "includes"
                | "indexOf"
                | "lastIndexOf"
                | "startsWith"
                | "endsWith"
                | "padStart"
                | "padEnd"
                | "match"
                | "matchAll"
                | "search"
                | "split"
                | "replace"
                | "replaceAll"
                | "repeat"
                | "slice"
                | "substring"
                | "substr"
                | "concat"
        ),
        JsValue::Bytes(_) => method == "toString",
        JsValue::Array(_) => matches!(
            method,
            "push"
                | "pop"
                | "shift"
                | "unshift"
                | "reverse"
                | "toReversed"
                | "splice"
                | "fill"
                | "sort"
                | "toSorted"
                | "at"
                | "toString"
                | "join"
                | "includes"
                | "indexOf"
                | "lastIndexOf"
                | "slice"
                | "concat"
                | "flat"
                | "flatMap"
                | "map"
                | "filter"
                | "reduce"
                | "reduceRight"
                | "find"
                | "findIndex"
                | "findLast"
                | "findLastIndex"
                | "some"
                | "every"
                | "forEach"
        ),
        JsValue::RegExp(_) => matches!(method, "test" | "exec" | "toString"),
        JsValue::Promise(_) => matches!(method, "then" | "catch" | "finally"),
        JsValue::Function(_) => matches!(method, "call" | "apply" | "bind" | "toString"),
        JsValue::Number(_) => matches!(method, "toString" | "toFixed" | "valueOf"),
        JsValue::Bool(_) => matches!(method, "toString" | "valueOf"),
        _ => false,
    }
}

/// Counts how many `.prop` / `[idx]` steps `target` descends from a root expression.
fn member_chain_depth(expr: &Expr) -> usize {
    match expr {
        Expr::Member { object, .. } | Expr::Index { object, .. } => {
            1usize.saturating_add(member_chain_depth(object))
        }
        _ => 0,
    }
}

/// Whether `expr` is a syntactically valid assignment or `++`/`--` target.
pub(crate) fn is_valid_assignment_target(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Ident(_)
            | Expr::Member {
                optional: false,
                ..
            }
            | Expr::Index {
                optional: false,
                ..
            }
    )
}

fn cut_to_utf16_units(text: String, limit: usize) -> String {
    let mut units = 0usize;
    for (index, character) in text.char_indices() {
        units += character.len_utf16();
        if units > limit {
            let mut text = text;
            text.truncate(index);
            return text;
        }
    }
    text
}

fn thrown_message(value: &JsValue) -> String {
    match value {
        JsValue::String(text) => text.to_string(),
        JsValue::Object(cell) => match cell.get("message") {
            Some(JsValue::String(message)) => message.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

const ERROR_NAMES: [&str; 8] = [
    "Error",
    "TypeError",
    "RangeError",
    "ReferenceError",
    "SyntaxError",
    "URIError",
    "EvalError",
    "AggregateError",
];

fn error_name_and_message(error: &str) -> (&'static str, &str) {
    ERROR_NAMES
        .iter()
        .find_map(|name| {
            let message = error.strip_prefix(name)?.strip_prefix(": ")?;
            Some((*name, message))
        })
        .unwrap_or(("Error", error))
}

fn is_catchable(error: &SandboxError) -> bool {
    matches!(
        error,
        SandboxError::RuntimeError(_) | SandboxError::HttpError(_)
    )
}

fn not_destructurable(value: &JsValue, source: Option<&Expr>) -> SandboxError {
    match source {
        Some(expr)
            if folded_number(expr).is_some()
                || matches!(
                    expr,
                    Expr::Ident(_)
                        | Expr::String(_)
                        | Expr::Bool(_)
                        | Expr::Null
                        | Expr::Undefined
                        | Expr::Object(_)
                ) =>
        {
            SandboxError::RuntimeError(format!("TypeError: {} is not iterable", source_text(expr)))
        }
        _ => not_iterable_value(value),
    }
}

fn not_an_object() -> SandboxError {
    SandboxError::RuntimeError("TypeError: Cannot convert undefined or null to object".to_string())
}

fn not_iterable_value(value: &JsValue) -> SandboxError {
    SandboxError::RuntimeError(format!(
        "TypeError: {} is not iterable (cannot read property Symbol(Symbol.iterator))",
        typed_text(value)
    ))
}

fn typed_text(value: &JsValue) -> String {
    match value {
        JsValue::Null => "object null".to_string(),
        JsValue::Bool(_) | JsValue::Number(_) => {
            format!("{} {}", value.type_of(), value.to_js_string())
        }
        JsValue::String(text) => format!("string \"{}\"", text.as_str()),
        other => other.type_of().to_string(),
    }
}

fn not_iterable(expr: &Expr) -> SandboxError {
    let message = match expr {
        Expr::Call { callee, .. } => format!(
            "{} is not a function or its return value is not iterable",
            source_text(callee)
        ),
        _ => format!("{} is not iterable", source_text(expr)),
    };
    SandboxError::RuntimeError(format!("TypeError: {message}"))
}

fn host_hasher(algorithm: &str, key: Option<&HashInput>) -> Result<Hasher, SandboxError> {
    match key {
        None => {
            let algorithm = HashAlgorithm::parse(algorithm).map_err(|_| {
                SandboxError::RuntimeError("Digest method not supported".to_string())
            })?;
            Ok(Hasher::hash(algorithm))
        }
        Some(key) => {
            let key = taken(
                key,
                "key",
                "ArrayBuffer, Buffer, TypedArray, DataView, KeyObject, or CryptoKey",
            )?;
            let algorithm = HashAlgorithm::parse(algorithm).map_err(|_| {
                SandboxError::RuntimeError(format!("TypeError: Invalid digest: {algorithm}"))
            })?;
            Hasher::hmac(algorithm, key)
        }
    }
}

fn host_digest(key: Option<&HashInput>, data: &HashData) -> Result<Vec<u8>, SandboxError> {
    let kind = if key.is_some() {
        "createHmac"
    } else {
        "createHash"
    };
    let too_long = |input: &HashInput| matches!(input, HashInput::Text(_, units) if *units > MAX_CRYPTO_INPUT_CHARS);
    if key.is_some_and(too_long) || data.units > MAX_CRYPTO_INPUT_CHARS {
        return Err(SandboxError::RuntimeError(format!(
            "crypto.{kind} input exceeds maximum allowed size ({MAX_CRYPTO_INPUT_CHARS} characters)."
        )));
    }
    let hasher = data.hasher.as_ref().map_err(Clone::clone)?;
    match &data.refused {
        Some(received) => Err(refused_argument(
            "data",
            "Buffer, TypedArray, or DataView",
            received,
        )),
        None => Ok(hasher.clone().finish()),
    }
}

fn taken<'a>(input: &'a HashInput, argument: &str, types: &str) -> Result<&'a [u8], SandboxError> {
    match input {
        HashInput::Text(bytes, _) => Ok(bytes),
        HashInput::Refused(received) => Err(refused_argument(argument, types, received)),
    }
}

fn refused_argument(argument: &str, types: &str, received: &str) -> SandboxError {
    SandboxError::RuntimeError(format!(
        "TypeError: The \"{argument}\" argument must be of type string or an instance of {types}. Received {received}"
    ))
}

fn digest_value(digest: Vec<u8>, encoding: Option<&JsValue>) -> JsValue {
    let encoding = match encoding {
        Some(encoding) if encoding.is_truthy() => encoding.to_js_string().to_ascii_lowercase(),
        _ => "hex".to_string(),
    };
    let text = match encoding.as_str() {
        "hex" => hex::encode(&digest),
        "base64" => STANDARD.encode(&digest),
        "base64url" => URL_SAFE_NO_PAD.encode(&digest),
        "latin1" | "binary" => digest.iter().map(|&byte| char::from(byte)).collect(),
        "ascii" => digest.iter().map(|&byte| char::from(byte & 0x7f)).collect(),
        "utf8" | "utf-8" => String::from_utf8_lossy(&digest).into_owned(),
        "ucs2" | "ucs-2" | "utf16le" | "utf-16le" => char::decode_utf16(
            digest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair)),
        )
        .map(|unit| unit.unwrap_or('\u{fffd}'))
        .collect(),
        _ => return JsValue::bytes(digest),
    };
    JsValue::string(text)
}

fn js_round(n: f64) -> f64 {
    let floor = n.floor();
    let rounded = if n - floor >= 0.5 { floor + 1.0 } else { floor };
    if rounded == 0.0 && n.is_sign_negative() {
        -0.0
    } else {
        rounded
    }
}

fn js_pow(base: f64, exponent: f64) -> f64 {
    if exponent.is_nan() || (base.abs() == 1.0 && exponent.is_infinite()) {
        f64::NAN
    } else {
        base.powf(exponent)
    }
}

fn safe_integer(name: &str, number: f64) -> Result<i64, SandboxError> {
    if number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0 {
        return Ok(number as i64);
    }
    Err(SandboxError::RuntimeError(format!(
        "TypeError: The \"{name}\" argument must be a safe integer. Received type number ({})",
        JsValue::Number(number).to_js_string()
    )))
}

fn json_len(value: &Value) -> usize {
    struct Counter(usize);
    impl std::fmt::Write for Counter {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0 += text.len();
            Ok(())
        }
    }
    let mut counter = Counter(0);
    let _ = std::fmt::Write::write_fmt(&mut counter, format_args!("{value}"));
    counter.0
}

pub(crate) fn parse_int(text: &str, radix: Option<&JsValue>) -> f64 {
    let text = text.trim_start();
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(text)),
    };
    let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
    let (radix, text) = match (radix.map_or(0, to_int32), hex) {
        (0 | 16, Some(rest)) => (16, rest),
        (0, None) => (10, text),
        (radix @ 2..=36, _) => (radix.unsigned_abs(), text),
        _ => return f64::NAN,
    };
    let digits = text
        .char_indices()
        .find(|(_, digit)| !digit.is_digit(radix))
        .map_or(text, |(end, _)| &text[..end]);
    if digits.is_empty() {
        return f64::NAN;
    }
    let value = if radix == 10 {
        digits.parse::<f64>().unwrap_or(f64::NAN)
    } else {
        digits.chars().fold(0.0, |value, digit| {
            value * f64::from(radix) + f64::from(digit.to_digit(radix).unwrap_or(0))
        })
    };
    sign * value
}

fn parse_float(text: &str) -> f64 {
    let text = text.trim_start();
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if unsigned.starts_with("Infinity") {
        return if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let bytes = text.as_bytes();
    let digits_from = |start: usize| {
        bytes[start..]
            .iter()
            .position(|byte| !byte.is_ascii_digit())
            .map_or(bytes.len(), |offset| start + offset)
    };
    let sign = text.len() - unsigned.len();
    let mut end = digits_from(sign);
    let mut has_digits = end > sign;
    if bytes.get(end) == Some(&b'.') {
        let fraction_end = digits_from(end + 1);
        has_digits |= fraction_end > end + 1;
        end = fraction_end;
    }
    if !has_digits {
        return f64::NAN;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let exponent = end + 1 + usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent_end = digits_from(exponent);
        if exponent_end > exponent {
            end = exponent_end;
        }
    }
    text[..end].parse::<f64>().unwrap_or(f64::NAN)
}

fn flatten_into(out: &mut Vec<JsValue>, items: &[JsValue], depth: usize) {
    for item in items {
        match item {
            JsValue::Array(inner) if depth > 0 => flatten_into(out, &inner.snapshot(), depth - 1),
            other => out.push(other.clone()),
        }
    }
}

fn callback(arg: Option<&JsValue>) -> Result<&JsValue, SandboxError> {
    match arg {
        Some(func) if func.type_of() == "function" => Ok(func),
        other => Err(Callee::Callback(other.unwrap_or(&JsValue::Undefined)).not_a_function()),
    }
}

fn slice_bounds(len: usize, args: &[JsValue], from_end: bool) -> (usize, usize) {
    let bound = |arg: Option<&JsValue>, default: usize| match arg {
        None | Some(JsValue::Undefined) => default,
        Some(index) => {
            let index = index.to_number() as isize;
            let len = len as isize;
            if index < 0 && from_end {
                (len + index).max(0) as usize
            } else {
                index.clamp(0, len) as usize
            }
        }
    };
    (bound(args.first(), 0), bound(args.get(1), len))
}

fn utf16_position(s: &str, position: Option<&JsValue>, default: usize) -> usize {
    let len = utf16_len(s);
    match position {
        None | Some(JsValue::Undefined) => default.min(len),
        Some(position) => (position.to_number().max(0.0) as usize).min(len),
    }
}

fn to_int32(value: &JsValue) -> i32 {
    to_uint32(value) as i32
}

fn to_uint32(value: &JsValue) -> u32 {
    let number = value.to_number();
    if number.is_finite() {
        number.trunc().rem_euclid(4_294_967_296.0) as u32
    } else {
        0
    }
}

pub(crate) fn invalid_assignment_target() -> SandboxError {
    SandboxError::SyntaxError("Invalid left-hand side in assignment".to_string())
}

fn not_defined(name: &str) -> SandboxError {
    SandboxError::RuntimeError(format!("ReferenceError: {name} is not defined"))
}

fn cannot_set(target: &JsValue, key: &JsValue) -> SandboxError {
    SandboxError::RuntimeError(format!(
        "TypeError: Cannot set properties of {} (setting '{}')",
        target.to_js_string(),
        key.to_js_string()
    ))
}

fn array_index(key: &JsValue) -> Option<usize> {
    let canonical = |text: &str| {
        text.parse::<u32>()
            .ok()
            .filter(|index| *index < u32::MAX && index.to_string() == text)
            .map(|index| index as usize)
    };
    match key {
        JsValue::Number(n) if *n >= 0.0 && n.fract() == 0.0 && *n < 4_294_967_295.0 => {
            Some(*n as usize)
        }
        JsValue::String(text) => canonical(text),
        other => canonical(&other.to_js_string()),
    }
}

fn json_footprint(value: &Value) -> usize {
    let own = size_of::<Value>();
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => own,
        Value::String(text) => own.saturating_add(text.len()),
        Value::Array(items) => items.iter().fold(own, |total, item| {
            total.saturating_add(json_footprint(item))
        }),
        Value::Object(map) => map.iter().fold(own, |total, (key, item)| {
            total
                .saturating_add(OBJECT_ENTRY_BYTES + key.len())
                .saturating_add(json_footprint(item))
        }),
    }
}

fn native_member(handle: &NativeHandle, name: &str) -> JsValue {
    // `.constructor` on functions/namespaces/objects returns the local sandbox constructor.
    if name == "constructor" {
        return match handle {
            NativeHandle::Axios(_)
            | NativeHandle::ObjectNs
            | NativeHandle::ArrayNs
            | NativeHandle::PromiseNs
            | NativeHandle::DateNs
            | NativeHandle::RegExpNs
            | NativeHandle::FunctionNs
            | NativeHandle::BuiltinFn(_)
            | NativeHandle::NativeMethod(_)
            | NativeHandle::PromiseResolve(_)
            | NativeHandle::PromiseReject(_) => JsValue::Native(NativeHandle::FunctionNs),
            NativeHandle::Date(_) => JsValue::Native(NativeHandle::DateNs),
            _ => JsValue::Native(NativeHandle::ObjectNs),
        };
    }
    if name == "prototype" {
        return match handle {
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
            NativeHandle::BuiltinFn(Builtin::Error(err_name)) => {
                JsValue::Native(NativeHandle::Prototype(BuiltinProto::Error(err_name)))
            }
            _ => JsValue::Undefined,
        };
    }
    if let NativeHandle::GlobalThis(weak) = handle {
        return weak
            .upgrade()
            .and_then(|root| {
                (name != "this")
                    .then(|| EnvFrame::get(&root, name))
                    .flatten()
            })
            .unwrap_or(JsValue::Undefined);
    }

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
                "abs", "floor", "ceil", "round", "trunc", "sqrt", "pow", "min", "max", "random",
                "log", "log2", "log10", "exp", "sin", "cos", "tan", "sign",
            ]
        }
        NativeHandle::BuiltinFn(Builtin::String) => &["fromCharCode", "fromCodePoint"],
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
            ]
        }
        NativeHandle::ObjectNs => &[
            "keys",
            "values",
            "entries",
            "getOwnPropertyNames",
            "hasOwn",
            "assign",
            "fromEntries",
            "create",
            "getPrototypeOf",
            "setPrototypeOf",
            "defineProperty",
            "freeze",
            "isFrozen",
            "is",
        ],
        NativeHandle::ArrayNs => &["isArray", "from", "of"],
        NativeHandle::PromiseNs => &["all", "allSettled", "race", "any", "resolve", "reject"],
        NativeHandle::DateNs => &["now", "parse"],
        NativeHandle::Date(_) => &["getTime", "toISOString", "toJSON", "toString", "valueOf"],
        NativeHandle::GlobalThis(_)
        | NativeHandle::RegExpNs
        | NativeHandle::FunctionNs
        | NativeHandle::Prototype(_)
        | NativeHandle::BuiltinFn(_)
        | NativeHandle::PromiseResolve(_)
        | NativeHandle::PromiseReject(_)
        | NativeHandle::NativeMethod(_) => &[],
    };
    if methods.contains(&name) {
        JsValue::Native(NativeHandle::method(handle.clone(), name))
    } else {
        JsValue::Undefined
    }
}

const AXIOS_MEMBERS: [&str; 10] = [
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

fn stack_exceeded() -> SandboxError {
    SandboxError::RuntimeError("RangeError: Maximum call stack size exceeded".to_string())
}

fn spread_not_iterable() -> SandboxError {
    SandboxError::RuntimeError(
        "TypeError: Spread syntax requires ...iterable[Symbol.iterator] to be a function"
            .to_string(),
    )
}

#[derive(Debug, Clone, Copy)]
enum Callee<'a> {
    Method(&'a Expr, &'a str),
    Value(&'a Expr),
    Callback(&'a JsValue),
}

impl Callee<'_> {
    fn not_a_function(self) -> SandboxError {
        match self {
            Self::Method(object, method) => {
                not_a_function(&format!("{}.{method}", source_text(object)))
            }
            Self::Value(callee) => not_a_function(&source_text(callee)),
            Self::Callback(value) => not_a_function(&typed_text(value)),
        }
    }
}

fn not_a_function(callee: &str) -> SandboxError {
    SandboxError::RuntimeError(format!("TypeError: {callee} is not a function"))
}

fn source_text(expr: &Expr) -> String {
    if let Some(number) = folded_number(expr) {
        return JsValue::Number(number).to_js_string();
    }
    match expr {
        Expr::Ident(name) => name.clone(),
        Expr::This => "this".to_string(),
        Expr::Super => "super".to_string(),
        Expr::Member {
            object, property, ..
        } => format!("{}.{property}", source_text(object)),
        Expr::Index { object, index, .. } => match index.as_ref() {
            Expr::String(key) => format!("{}.{key}", source_text(object)),
            index => format!("{}[{}]", source_text(object), source_text(index)),
        },
        Expr::String(text) => format!("\"{text}\""),
        Expr::Bool(value) => value.to_string(),
        Expr::Null => "null".to_string(),
        Expr::Undefined => "undefined".to_string(),
        Expr::RegExp { pattern, flags } => format!("/{pattern}/{flags}"),
        Expr::Call { callee, .. } => format!("{}(...)", source_text(callee)),
        Expr::Object(entries) if entries.is_empty() => "{}".to_string(),
        Expr::Object(_) => "{(intermediate value)}".to_string(),
        Expr::Binary { op, left, right } => {
            let printed = format!(
                "({} {} {})",
                source_text(left),
                op.text(),
                source_text(right)
            );
            if op.negates() {
                format!("(!{printed})")
            } else {
                printed
            }
        }
        Expr::Unary { op, expr } => format!("({}{})", op.text(), source_text(expr)),
        Expr::Sequence(exprs) => format!(
            "({})",
            exprs
                .iter()
                .map(source_text)
                .collect::<Vec<_>>()
                .join(" , ")
        ),
        Expr::Ternary { .. } => "(intermediate value)".repeat(3),
        Expr::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|item| match item {
                    ArrayItem::Item(expr) => source_text(expr),
                    ArrayItem::Spread(expr) => format!("(...{})", source_text(expr)),
                })
                .collect::<Vec<_>>()
                .join(",")
        ),
        _ => "(intermediate value)".to_string(),
    }
}

fn folded_number(expr: &Expr) -> Option<f64> {
    match expr {
        Expr::Number(number) => Some(*number),
        Expr::Unary {
            op: UnaryOp::Neg,
            expr,
        } => folded_number(expr).map(|number| -number),
        Expr::Binary { op, left, right } => {
            let (left, right) = (folded_number(left)?, folded_number(right)?);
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

fn new_error(name: &'static str, args: &[JsValue]) -> JsValue {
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
        }
        return err;
    }
    let message = match args.first() {
        None | Some(JsValue::Undefined) => String::new(),
        Some(message) => message.to_js_string(),
    };
    JsValue::error_instance(name, message)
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

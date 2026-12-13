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
    ArrayItem, AssignOp, BinOp, BindingPattern, Expr, ObjEntry, Stmt, TemplatePart, UnaryOp,
};
use crate::js::axios;
use crate::js::date;
use crate::js::heap::{Shared, Tracked, OBJECT_ENTRY_BYTES};
use crate::js::json;
use crate::js::value::{
    check_nesting_at, string_to_number, Builtin, EnvFrame, HashData, HashInput, HashState,
    JsFunction, JsValue, NativeHandle,
};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::Utc;
use parking_lot::Mutex;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::mem::size_of;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// What `oneuptime.getTotpCode` fails with in a run given no TOTP provider
/// (`VMRunner`'s `NO_TOTP_CODES_MESSAGE`).
pub const NO_TOTP_CODES_MESSAGE: &str = "oneuptime.getTotpCode works only in a monitor's script, where the monitor's one-time code (TOTP) secrets are.";

/// How deep the evaluator nests statements and expressions, through calls,
/// before the script gets V8's RangeError "Maximum call stack size
/// exceeded", which it can catch. That is some 800 calls of a plain
/// recursive function, or 400 through an array callback, where Node allows
/// about 10,000: the interpreter needs far more native stack per call.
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
    callback: JsFunction,
    /// What `setTimeout` was given after the delay, passed to the callback.
    args: Vec<JsValue>,
}

/// Async bounded JavaScript evaluator instance for one sandbox execution.
#[derive(Debug)]
pub struct Evaluator {
    host: Arc<HostRuntime>,
    pending_timers: Mutex<Vec<ScheduledTimer>>,
    /// Scopes functions were made in. A function bound in the scope it
    /// closes over (every function declaration is) keeps that scope alive and
    /// the scope keeps it: a cycle nothing outside the run can see. Dropping
    /// the evaluator empties these scopes, which breaks every such cycle.
    closure_scopes: Mutex<Vec<Weak<Mutex<EnvFrame>>>>,
    /// A value the script threw, while it leaves a function as an error: the
    /// message that error carries, and the value a `catch` gets back.
    thrown: Mutex<Option<(String, JsValue)>>,
}

impl Drop for Evaluator {
    fn drop(&mut self) {
        for scope in self.closure_scopes.get_mut().drain(..) {
            if let Some(scope) = scope.upgrade() {
                let bindings = std::mem::take(&mut scope.lock().vars);
                drop(bindings);
            }
        }
    }
}

impl Evaluator {
    /// Creates a new evaluator bound to `host`.
    pub fn new(host: Arc<HostRuntime>) -> Self {
        Self {
            host,
            pending_timers: Mutex::new(Vec::new()),
            closure_scopes: Mutex::new(Vec::new()),
            thrown: Mutex::new(None),
        }
    }

    /// The error a thrown `value` leaves a function as. A `catch` it reaches
    /// gets `value` itself back.
    fn throw_value(&self, value: JsValue) -> SandboxError {
        let message = thrown_message(&value);
        *self.thrown.lock() = Some((message.clone(), value));
        SandboxError::RuntimeError(message)
    }

    /// What a `catch` binds for the error `message`: the value the script
    /// threw, or for an error the sandbox raised, an error object.
    fn caught_value(&self, message: &str) -> JsValue {
        match self.thrown.lock().take() {
            Some((thrown_message, value)) if thrown_message == message => value,
            _ => {
                let (name, message) = error_name_and_message(message);
                error_object(name, message.to_string())
            }
        }
    }

    /// `error` as VMRunner reports a script's error: a thrown value by its
    /// message, an error the sandbox raised by its message without its name.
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

    /// `scope`, as the closure of a function made in it, remembered so that
    /// dropping the evaluator can break the cycles the function may form.
    fn closure_over(&self, scope: &Arc<Mutex<EnvFrame>>) -> Arc<Mutex<EnvFrame>> {
        let mut scopes = self.closure_scopes.lock();
        if !scopes
            .last()
            .is_some_and(|last| last.as_ptr() == Arc::as_ptr(scope))
        {
            if scopes.len() == scopes.capacity() {
                // Forget scopes already gone before the list grows.
                scopes.retain(|known| known.strong_count() > 0);
            }
            scopes.push(Arc::downgrade(scope));
        }
        Arc::clone(scope)
    }

    /// Populates the root lexical environment with allowed host globals and `args`.
    pub fn create_root_env(&self, args: &Value) -> Result<Arc<Mutex<EnvFrame>>, SandboxError> {
        let env = Arc::new(Mutex::new(EnvFrame::default()));
        let js_args = JsValue::from_json(args);
        EnvFrame::define(&env, "args".to_string(), js_args)?;
        self.host.memory.check()?;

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
        for (name, builtin) in Builtin::GLOBALS {
            EnvFrame::define(
                &env,
                name.to_string(),
                JsValue::Native(NativeHandle::BuiltinFn(builtin)),
            )?;
        }
        EnvFrame::define(&env, "NaN".to_string(), JsValue::Number(f64::NAN))?;
        EnvFrame::define(&env, "Infinity".to_string(), JsValue::Number(f64::INFINITY))?;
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
        // Hoist top-level function declarations.
        self.hoist_functions(stmts, &env)?;

        let mut last_value = JsValue::Undefined;
        for stmt in stmts {
            match self.exec_stmt(stmt, Arc::clone(&env), 0).await? {
                // The parser refuses `break` and `continue` outside loops
                // and switches, which take them.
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

        // As in VMRunner, the result does not wait for timers still pending:
        // they never fire (the caller cancels them).
        Ok(last_value)
    }

    /// Cancels all pending timers immediately.
    pub fn cancel_all_timers(&self) {
        self.pending_timers.lock().clear();
        self.host.timers.cancel_all();
    }

    fn hoist_functions(
        &self,
        stmts: &[Stmt],
        env: &Arc<Mutex<EnvFrame>>,
    ) -> Result<(), SandboxError> {
        for stmt in stmts {
            if let Stmt::FnDecl { name, params, body } = stmt {
                let func = JsFunction {
                    params: params.clone(),
                    body: body.clone(),
                    closure: self.closure_over(env),
                };
                EnvFrame::define(env, name.clone(), JsValue::Function(func))?;
            }
        }
        Ok(())
    }

    /// How long a timer asked to wait `ms` waits in VMRunner: a finite
    /// number of milliseconds, at least none and at most the run's timeout.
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
                return Ok(());
            };
            self.host.check_budget(1)?;
            self.host.timers.finish(timer.id);
            let _ = self
                .call_user_fn(&timer.callback, timer.args, depth + 1)
                .await?;
        }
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
                Stmt::VarDecl { pattern, init } => {
                    let val = match init {
                        Some(expr) => self.eval_expr(expr, Arc::clone(&env), depth + 1).await?,
                        None => JsValue::Undefined,
                    };
                    self.bind_pattern(pattern, val, init.as_ref(), &env)?;
                    Ok(ControlFlow::None)
                }
                Stmt::FnDecl { name, params, body } => {
                    let func = JsFunction {
                        params: params.clone(),
                        body: body.clone(),
                        closure: self.closure_over(&env),
                    };
                    EnvFrame::define(&env, name.clone(), JsValue::Function(func))?;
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
                        // As with `let` in JavaScript, each iteration has
                        // bindings of its own: a function made in one keeps
                        // that iteration's values.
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
                            JsValue::Object(map) => {
                                self.ensure_room_for_strings(
                                    map.keys().map(String::len).sum(),
                                    map.len(),
                                )?;
                                map.keys().map(|k| JsValue::string(k.clone())).collect()
                            }
                            // A buffer's indices are not listed: Node would
                            // list them and Buffer.prototype's methods.
                            other => {
                                let count = match other {
                                    JsValue::Array(arr) => arr.len(),
                                    JsValue::String(s) => s.chars().count(),
                                    _ => 0,
                                };
                                let digits = count.to_string().len();
                                self.ensure_room_for_strings(digits.saturating_mul(count), count)?;
                                (0..count).map(|i| JsValue::string(i.to_string())).collect()
                            }
                        }
                    };
                    // V8 names the item it takes apart `.for`.
                    let item_name = Expr::Ident(".for".to_string());
                    for item in items {
                        self.host.check_budget(1)?;
                        let iter_env = EnvFrame::child(Arc::clone(&env));
                        self.bind_pattern(binding, item, Some(&item_name), &iter_env)?;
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
                    // A `finally` runs however its `try` and `catch` end,
                    // unless the run itself is ending (timeout, fuel, memory,
                    // stack), as VMRunner's isolate stops running anything.
                    let Some(fin_body) = finally_block else {
                        return outcome;
                    };
                    if matches!(outcome, Err(ref error) if !is_catchable(error)) {
                        return outcome;
                    }
                    // The value an error in flight carries waits out the
                    // `finally`, which may throw and catch values of its own.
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

    /// Binds `pattern` to `value`, which `source` gave, failing as V8 does
    /// where the value cannot be taken apart.
    fn bind_pattern(
        &self,
        pattern: &BindingPattern,
        value: JsValue,
        source: Option<&Expr>,
        env: &Arc<Mutex<EnvFrame>>,
    ) -> Result<(), SandboxError> {
        match pattern {
            BindingPattern::Ident(name) => EnvFrame::define(env, name.clone(), value),
            BindingPattern::Object(pairs) => {
                if matches!(value, JsValue::Null | JsValue::Undefined) {
                    // A pattern always has the initializer it takes apart:
                    // the parser refuses one without.
                    let named = source.map(source_text).unwrap_or_default();
                    let kind = value.to_js_string();
                    return Err(SandboxError::RuntimeError(match pairs.first() {
                        Some((key, _)) => format!(
                            "TypeError: Cannot destructure property '{key}' of '{named}' as it is {kind}."
                        ),
                        None => format!("TypeError: Cannot destructure '{named}' as it is {kind}."),
                    }));
                }
                for (key, alias) in pairs {
                    let val = self.get_index(&value, &JsValue::string(key.as_str()))?;
                    EnvFrame::define(env, alias.clone(), val)?;
                }
                Ok(())
            }
            BindingPattern::Array(names) => {
                let items: Vec<JsValue> = match value {
                    JsValue::Array(items) => items.into_inner(),
                    // Only as many characters as there are names are taken.
                    JsValue::String(text) => text
                        .chars()
                        .take(names.len())
                        .map(|c| JsValue::string(c.to_string()))
                        .collect(),
                    JsValue::Bytes(bytes) => bytes
                        .iter()
                        .take(names.len())
                        .map(|byte| JsValue::Number(f64::from(*byte)))
                        .collect(),
                    other => return Err(not_destructurable(&other, source)),
                };
                let mut items = items.into_iter();
                for name in names {
                    EnvFrame::define(
                        env,
                        name.clone(),
                        items.next().unwrap_or(JsValue::Undefined),
                    )?;
                }
                Ok(())
            }
        }
    }

    fn eval_expr<'a>(
        &'a self,
        expr: &'a Expr,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            if depth > MAX_RECURSION_DEPTH {
                return Err(stack_exceeded());
            }
            self.host.check_budget(1)?;

            match expr {
                Expr::Undefined => Ok(JsValue::Undefined),
                Expr::Null => Ok(JsValue::Null),
                Expr::Bool(b) => Ok(JsValue::Bool(*b)),
                Expr::Number(n) => Ok(JsValue::Number(*n)),
                Expr::String(s) => {
                    self.host.memory.ensure_room(s.len())?;
                    Ok(JsValue::string(s.clone()))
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
                    Ok(JsValue::string(out))
                }
                Expr::Sequence(exprs) => {
                    let mut value = JsValue::Undefined;
                    for expr in exprs {
                        value = self.eval_expr(expr, Arc::clone(&env), depth + 1).await?;
                    }
                    Ok(value)
                }
                Expr::Ident(name) => EnvFrame::get(&env, name).ok_or_else(|| not_defined(name)),
                Expr::Array(items) => {
                    let mut out = Shared::new(Vec::new());
                    for item in items {
                        match item {
                            ArrayItem::Item(e) => {
                                let v = self.eval_expr(e, Arc::clone(&env), depth + 1).await?;
                                out.edit(|out| out.push(v));
                            }
                            ArrayItem::Spread(e) => {
                                let v = self.eval_expr(e, Arc::clone(&env), depth + 1).await?;
                                let items = self.iterated(v)?.ok_or_else(|| not_iterable(e))?;
                                out.edit(|out| out.extend(items));
                            }
                        }
                        self.host.memory.check()?;
                    }
                    Ok(JsValue::Array(out))
                }
                Expr::Object(entries) => {
                    let mut map = Shared::new(BTreeMap::new());
                    for entry in entries {
                        match entry {
                            ObjEntry::Prop(k, e) => {
                                let v = self.eval_expr(e, Arc::clone(&env), depth + 1).await?;
                                map.insert(k.clone(), v);
                            }
                            ObjEntry::Spread(e) => {
                                // An array or string spreads its elements
                                // by index; anything else but an object,
                                // nothing.
                                let entries: Vec<(String, JsValue)> = match self
                                    .eval_expr(e, Arc::clone(&env), depth + 1)
                                    .await?
                                {
                                    JsValue::Object(src) => src.into_inner().into_iter().collect(),
                                    other => match self.iterated(other)? {
                                        Some(items) => items
                                            .into_iter()
                                            .enumerate()
                                            .map(|(index, item)| (index.to_string(), item))
                                            .collect(),
                                        None => Vec::new(),
                                    },
                                };
                                map.edit(|map| map.extend(entries));
                            }
                        }
                        self.host.memory.check()?;
                    }
                    Ok(JsValue::Object(map))
                }
                Expr::Function { params, body } => Ok(JsValue::Function(JsFunction {
                    params: params.clone(),
                    body: body.clone(),
                    closure: self.closure_over(&env),
                })),
                Expr::Unary { op, expr } => {
                    if *op == UnaryOp::TypeOf {
                        if let Expr::Ident(name) = expr.as_ref() {
                            let val = EnvFrame::get(&env, name).unwrap_or(JsValue::Undefined);
                            return Ok(JsValue::string(val.type_of().to_string()));
                        }
                    }
                    let val = self.eval_expr(expr, env, depth + 1).await?;
                    Ok(match op {
                        UnaryOp::Not => JsValue::Bool(!val.is_truthy()),
                        UnaryOp::Neg => JsValue::Number(-val.to_number()),
                        UnaryOp::Plus => JsValue::Number(val.to_number()),
                        UnaryOp::TypeOf => JsValue::string(val.type_of().to_string()),
                        UnaryOp::Void => JsValue::Undefined,
                    })
                }
                Expr::Update {
                    target,
                    increment,
                    prefix,
                } => {
                    let (root, steps) = place_of(target).ok_or_else(invalid_assignment_target)?;
                    let keys = self.place_keys(&steps, &env, depth + 1).await?;
                    let old = self.read_place(root, &keys, true, &env)?.to_number();
                    let next = if *increment { old + 1.0 } else { old - 1.0 };
                    self.write_place(root, &keys, JsValue::Number(next), &env)?;
                    Ok(JsValue::Number(if *prefix { next } else { old }))
                }
                Expr::Binary { op, left, right } => {
                    self.eval_binary(*op, left, right, env, depth + 1).await
                }
                Expr::Ternary {
                    cond,
                    then_expr,
                    else_expr,
                } => {
                    let c = self.eval_expr(cond, Arc::clone(&env), depth + 1).await?;
                    if c.is_truthy() {
                        self.eval_expr(then_expr, env, depth + 1).await
                    } else {
                        self.eval_expr(else_expr, env, depth + 1).await
                    }
                }
                Expr::Assign { target, op, value } => {
                    self.eval_assign(target, *op, value, env, depth + 1).await
                }
                Expr::Member {
                    object,
                    property,
                    optional,
                } => {
                    let obj = self.eval_expr(object, env, depth + 1).await?;
                    if *optional && matches!(obj, JsValue::Null | JsValue::Undefined) {
                        return Ok(JsValue::Undefined);
                    }
                    self.get_property(&obj, property)
                }
                Expr::Index {
                    object,
                    index,
                    optional,
                } => {
                    let obj = self.eval_expr(object, Arc::clone(&env), depth + 1).await?;
                    if *optional && matches!(obj, JsValue::Null | JsValue::Undefined) {
                        return Ok(JsValue::Undefined);
                    }
                    let idx = self.eval_expr(index, env, depth + 1).await?;
                    self.get_index(&obj, &idx)
                }
                Expr::Call {
                    callee,
                    args,
                    optional,
                } => {
                    self.eval_call(callee, args, *optional, env, depth + 1)
                        .await
                }
                Expr::New { callee, args } => {
                    let target = self.eval_expr(callee, Arc::clone(&env), depth + 1).await?;
                    let eval_args = self.eval_arg_list(args, env, depth + 1).await?;
                    self.eval_new(target, eval_args).ok_or_else(|| {
                        SandboxError::RuntimeError(format!(
                            "TypeError: {} is not a constructor",
                            source_text(callee)
                        ))
                    })
                }
                Expr::Await(inner) => self.eval_expr(inner, env, depth + 1).await,
            }
        })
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
        // `&&`, `||` and `??` evaluate their right side only if the left
        // does not decide the result.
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
                // An array or object is added as its string, as JavaScript's
                // ToPrimitive makes it.
                (
                    JsValue::String(_)
                    | JsValue::Array(_)
                    | JsValue::Object(_)
                    | JsValue::Native(NativeHandle::Date(_)),
                    _,
                )
                | (
                    _,
                    JsValue::String(_)
                    | JsValue::Array(_)
                    | JsValue::Object(_)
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
                (JsValue::String(a), JsValue::String(b)) => JsValue::Bool(a.as_str() < b.as_str()),
                _ => JsValue::Bool(left.to_number() < right.to_number()),
            },
            BinOp::Le => match (left, right) {
                (JsValue::String(a), JsValue::String(b)) => JsValue::Bool(a.as_str() <= b.as_str()),
                _ => JsValue::Bool(left.to_number() <= right.to_number()),
            },
            BinOp::Gt => match (left, right) {
                (JsValue::String(a), JsValue::String(b)) => JsValue::Bool(a.as_str() > b.as_str()),
                _ => JsValue::Bool(left.to_number() > right.to_number()),
            },
            BinOp::Ge => match (left, right) {
                (JsValue::String(a), JsValue::String(b)) => JsValue::Bool(a.as_str() >= b.as_str()),
                _ => JsValue::Bool(left.to_number() >= right.to_number()),
            },
            BinOp::In => {
                let key = left.to_js_string();
                JsValue::Bool(match right {
                    JsValue::Object(map) => map.contains_key(&key),
                    JsValue::Array(items) => {
                        key == "length"
                            || array_index(left).is_some_and(|index| index < items.len())
                    }
                    JsValue::Function(_) | JsValue::Native(_) | JsValue::Bytes(_) => false,
                    primitive => {
                        return Err(SandboxError::RuntimeError(format!(
                            "TypeError: Cannot use 'in' operator to search for '{key}' in {}",
                            primitive.to_js_string()
                        )));
                    }
                })
            }
            BinOp::BitAnd => JsValue::Number(f64::from(to_int32(left) & to_int32(right))),
            BinOp::BitOr => JsValue::Number(f64::from(to_int32(left) | to_int32(right))),
            BinOp::BitXor => JsValue::Number(f64::from(to_int32(left) ^ to_int32(right))),
            BinOp::Shl => JsValue::Number(f64::from(
                to_int32(left).wrapping_shl(to_uint32(right) & 31),
            )),
            BinOp::Shr => JsValue::Number(f64::from(to_int32(left) >> (to_uint32(right) & 31))),
            // The left side did not decide the result: the right side is it.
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
        let (root, steps) = place_of(target).ok_or_else(invalid_assignment_target)?;
        let keys = self.place_keys(&steps, &env, depth).await?;
        let current = match keys.split_last() {
            // Plain assignment reads nothing, though the object it assigns
            // a property of must be there, as in JavaScript.
            Some((_, parents)) if op == AssignOp::Assign => {
                self.read_place(root, parents, false, &env)?;
                JsValue::Undefined
            }
            None if op == AssignOp::Assign => JsValue::Undefined,
            _ => self.read_place(root, &keys, true, &env)?,
        };
        // Added to a string, the string grows where it is.
        if let (AssignOp::AddAssign, JsValue::String(text)) = (op, &current) {
            let text = text.clone();
            drop(current);
            let added = self.eval_expr(value_expr, Arc::clone(&env), depth).await?;
            return self.append_in_place(root, &keys, text, &added, &env);
        }
        let next = self
            .compute_assigned(current, op, value_expr, Arc::clone(&env), depth)
            .await?;
        self.write_place(root, &keys, next.clone(), &env)?;
        Ok(next)
    }

    /// `place += added` for a place that held `text`: `added` appended to
    /// the string where it is, so that building a string piece by piece
    /// does not copy it each time (a string another value shares is copied
    /// first).
    fn append_in_place(
        &self,
        root: &str,
        keys: &[JsValue],
        text: Shared<String>,
        added: &JsValue,
        env: &Arc<Mutex<EnvFrame>>,
    ) -> Result<JsValue, SandboxError> {
        let suffix = added.to_js_string();
        // Room for the whole sum: a string that grows may move.
        self.host
            .memory
            .ensure_room(text.len().saturating_add(suffix.len()))?;
        let append =
            |slot: Option<&mut JsValue>| match slot.and_then(|value| place_mut(value, keys)) {
                Some(JsValue::String(place)) if Shared::ptr_eq(place, &text) => {
                    // Let go of the copy read before: the place's string is
                    // then its own, and grows where it is.
                    drop(text);
                    place.edit(|place| place.push_str(&suffix));
                    Ok(JsValue::String(place.clone()))
                }
                // What was added put another value where the string was.
                _ => Err(text),
            };
        let next = match EnvFrame::with_slot(env, root, append) {
            Ok(next) => next,
            // The sum is of the string read, as V8 adds them.
            Err(text) => {
                let next = self.apply_binary_op(BinOp::Add, &JsValue::String(text), added)?;
                self.write_place(root, keys, next.clone(), env)?;
                next
            }
        };
        self.host.memory.check()?;
        Ok(next)
    }

    /// The keys a place's steps name, evaluated in order.
    async fn place_keys(
        &self,
        steps: &[PlaceStep<'_>],
        env: &Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<Vec<JsValue>, SandboxError> {
        let mut keys = Vec::with_capacity(steps.len());
        for step in steps {
            keys.push(match step {
                PlaceStep::Name(name) => JsValue::string((*name).to_string()),
                PlaceStep::Index(index) => self.eval_expr(index, Arc::clone(env), depth).await?,
            });
        }
        Ok(keys)
    }

    /// Reads `root[k1][k2]...` as JavaScript does: the value there if
    /// `copy`, else only whether the path can be read.
    fn read_place(
        &self,
        root: &str,
        keys: &[JsValue],
        copy: bool,
        env: &Arc<Mutex<EnvFrame>>,
    ) -> Result<JsValue, SandboxError> {
        EnvFrame::with_binding(env, root, |value| self.read_within(value, keys, copy))
            .ok_or_else(|| not_defined(root))?
    }

    fn read_within(
        &self,
        value: &JsValue,
        keys: &[JsValue],
        copy: bool,
    ) -> Result<JsValue, SandboxError> {
        let Some((key, rest)) = keys.split_first() else {
            return Ok(if copy {
                value.clone()
            } else {
                JsValue::Undefined
            });
        };
        let child = match value {
            JsValue::Object(map) => map.get(&key.to_js_string()),
            JsValue::Array(items) => array_index(key).and_then(|index| items.get(index)),
            _ => None,
        };
        match child {
            Some(child) => self.read_within(child, rest, copy),
            None => self.read_within(&self.get_index(value, key)?, rest, copy),
        }
    }

    /// Puts `next` at `root[k1][k2]...`, in the variable itself: a value
    /// is copied when read, so a change made to a copy would be lost.
    fn write_place(
        &self,
        root: &str,
        keys: &[JsValue],
        next: JsValue,
        env: &Arc<Mutex<EnvFrame>>,
    ) -> Result<(), SandboxError> {
        if keys.is_empty() {
            return EnvFrame::set(env, root, next);
        }
        check_nesting_at(&next, keys.len())?;
        // The root was read before anything is written within it, so it is
        // bound.
        EnvFrame::with_binding(env, root, |value| self.write_within(value, keys, next))
            .unwrap_or(Ok(()))?;
        self.host.memory.check()
    }

    fn write_within(
        &self,
        value: &mut JsValue,
        keys: &[JsValue],
        next: JsValue,
    ) -> Result<(), SandboxError> {
        let Some((key, rest)) = keys.split_first() else {
            *value = next;
            return Ok(());
        };
        match value {
            JsValue::Object(map) => {
                let name = key.to_js_string();
                if let Some(child) = map.entry_mut(&name) {
                    return self.write_within(child, rest, next);
                }
                match rest.first() {
                    None => {
                        map.insert(name, next);
                        Ok(())
                    }
                    Some(first) => Err(cannot_set(&JsValue::Undefined, first)),
                }
            }
            JsValue::Array(items) => {
                // Other properties of an array are not kept.
                let Some(index) = array_index(key) else {
                    return Ok(());
                };
                if index >= items.len() && rest.is_empty() {
                    self.host.memory.ensure_room(
                        (index + 1 - items.len()).saturating_mul(size_of::<JsValue>()),
                    )?;
                    items.edit(|items| items.resize(index + 1, JsValue::Undefined));
                }
                items.edit(|items| match items.get_mut(index) {
                    Some(child) => self.write_within(child, rest, next),
                    None => Err(cannot_set(&JsValue::Undefined, rest.first().unwrap_or(key))),
                })
            }
            JsValue::Null | JsValue::Undefined => Err(cannot_set(value, key)),
            // As in JavaScript outside strict mode, a property put on a
            // string, number or other primitive is dropped.
            _ => Ok(()),
        }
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

    fn get_property(&self, obj: &JsValue, prop: &str) -> Result<JsValue, SandboxError> {
        match obj {
            JsValue::Null | JsValue::Undefined => Err(SandboxError::RuntimeError(format!(
                "TypeError: Cannot read properties of {} (reading '{prop}')",
                obj.to_js_string()
            ))),
            JsValue::Object(map) => Ok(map.get(prop).cloned().unwrap_or(JsValue::Undefined)),
            JsValue::Array(items) => {
                if prop == "length" {
                    Ok(JsValue::Number(items.len() as f64))
                } else {
                    Ok(JsValue::Undefined)
                }
            }
            JsValue::String(s) => {
                if prop == "length" {
                    Ok(JsValue::Number(s.chars().count() as f64))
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
            JsValue::Native(handle) => Ok(native_member(handle, prop)),
            _ => Ok(JsValue::Undefined),
        }
    }

    fn get_index(&self, obj: &JsValue, idx: &JsValue) -> Result<JsValue, SandboxError> {
        match obj {
            JsValue::Null | JsValue::Undefined => Err(SandboxError::RuntimeError(format!(
                "TypeError: Cannot read properties of {} (reading '{}')",
                obj.to_js_string(),
                idx.to_js_string()
            ))),
            // An element is named by its index alone: `[1, 2][null]` is the
            // property "null", none.
            JsValue::Array(items) => match array_index(idx) {
                Some(index) => Ok(items.get(index).cloned().unwrap_or(JsValue::Undefined)),
                None => self.get_property(obj, &idx.to_js_string()),
            },
            JsValue::String(s) => match array_index(idx) {
                Some(index) => Ok(s
                    .chars()
                    .nth(index)
                    .map(|c| JsValue::string(c.to_string()))
                    .unwrap_or(JsValue::Undefined)),
                None => self.get_property(obj, &idx.to_js_string()),
            },
            JsValue::Bytes(b) => match array_index(idx) {
                Some(index) => Ok(b
                    .get(index)
                    .map(|byte| JsValue::Number(f64::from(*byte)))
                    .unwrap_or(JsValue::Undefined)),
                None => self.get_property(obj, &idx.to_js_string()),
            },
            JsValue::Object(map) => Ok(map
                .get(&idx.to_js_string())
                .cloned()
                .unwrap_or(JsValue::Undefined)),
            JsValue::Native(handle) => Ok(native_member(handle, &idx.to_js_string())),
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
    ) -> Result<JsValue, SandboxError> {
        // Method call on values (Array / String / Bytes / Object / Native)
        if let Expr::Member {
            object,
            property,
            optional: mem_opt,
        } = callee
        {
            let place = match place_of(object) {
                Some((root, steps)) => Some((root, self.place_keys(&steps, &env, depth).await?)),
                None => None,
            };
            // A method called on a variable, property or element works on
            // it as it is once the arguments are evaluated, as it would on
            // the object itself in JavaScript: `Err` is a place read late.
            let early = match &place {
                Some((root, keys)) if !(*mem_opt || optional) => Err((*root, keys)),
                Some((root, keys)) => Ok(self.read_place(root, keys, true, &env)?),
                None => Ok(self.eval_expr(object, Arc::clone(&env), depth).await?),
            };
            if (*mem_opt || optional) && matches!(early, Ok(JsValue::Null | JsValue::Undefined)) {
                return Ok(JsValue::Undefined);
            }
            // `o.f?.()` is undefined when `o.f` is null or undefined.
            if let (true, Ok(JsValue::Object(map))) = (optional, &early) {
                if matches!(
                    map.get(property.as_str()),
                    None | Some(JsValue::Null | JsValue::Undefined)
                ) {
                    return Ok(JsValue::Undefined);
                }
            }
            let args = self
                .eval_arg_list(arg_exprs, Arc::clone(&env), depth)
                .await?;
            let target = match early {
                Ok(target) => target,
                Err((root, keys)) => self.read_place(root, keys, true, &env)?,
            };
            let place = place.as_ref().map(|(root, keys)| (*root, keys.as_slice()));
            return self
                .call_method(object, place, target, property, args, env, depth)
                .await;
        }

        let func_val = self.eval_expr(callee, Arc::clone(&env), depth).await?;
        if optional && matches!(func_val, JsValue::Null | JsValue::Undefined) {
            return Ok(JsValue::Undefined);
        }
        let args = self.eval_arg_list(arg_exprs, env, depth).await?;
        self.call_value(&func_val, args, depth, Callee::Value(callee))
            .await
    }

    /// Calls `func` with `args`, or fails as V8 does, naming `callee`, if it
    /// is no function.
    async fn call_value(
        &self,
        func: &JsValue,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match func {
            JsValue::Function(func) => self.call_user_fn(func, args, depth + 1).await,
            // `axios(config)`, or `axios(url, config)`: the config with the url.
            JsValue::Native(NativeHandle::Axios(defaults)) => {
                let mut args = args.into_iter();
                let config = match args.next() {
                    Some(config @ (JsValue::Object(_) | JsValue::Array(_) | JsValue::Null)) => {
                        config
                    }
                    url => {
                        let mut config = match args.next() {
                            Some(JsValue::Object(config)) => config.into_inner(),
                            _ => BTreeMap::new(),
                        };
                        config.insert("url".to_string(), url.unwrap_or(JsValue::Undefined));
                        JsValue::object(config)
                    }
                };
                self.call_axios(defaults.as_deref(), "request", vec![config])
                    .await
            }
            JsValue::Native(NativeHandle::BuiltinFn(name)) => {
                self.call_builtin_fn(*name, args, depth).await
            }
            JsValue::Native(NativeHandle::NativeMethod { receiver, method }) => {
                self.call_native_method(receiver, method, args, depth, callee)
                    .await
            }
            _ => Err(callee.not_a_function()),
        }
    }

    /// What `new target(...args)` makes, or `None` if `target` is not a
    /// constructor.
    fn eval_new(&self, target: JsValue, args: Vec<JsValue>) -> Option<JsValue> {
        match target {
            // `http.Agent` and `https.Agent`, the only member those have:
            // VMRunner's marker object, with the options given or `{}`.
            JsValue::Native(NativeHandle::NativeMethod { receiver, .. })
                if matches!(*receiver, NativeHandle::HttpModule { .. }) =>
            {
                let tag = if matches!(*receiver, NativeHandle::HttpModule { is_https: true }) {
                    "__https_agent__"
                } else {
                    "__http_agent__"
                };
                let options = args
                    .into_iter()
                    .next()
                    .filter(JsValue::is_truthy)
                    .unwrap_or_else(|| JsValue::object(BTreeMap::new()));
                let mut obj = BTreeMap::new();
                obj.insert("__agentType".to_string(), JsValue::string(tag.to_string()));
                obj.insert("options".to_string(), options);
                Some(JsValue::object(obj))
            }
            JsValue::Native(NativeHandle::BuiltinFn(Builtin::Error(name))) => {
                Some(new_error(name, args.first()))
            }
            JsValue::Native(NativeHandle::DateNs) => {
                Some(JsValue::Native(NativeHandle::Date(match args.as_slice() {
                    [] => Utc::now().timestamp_millis() as f64,
                    [JsValue::Native(NativeHandle::Date(time))] => *time,
                    // A primitive is a time value; anything else is read as
                    // its string, as ToPrimitive makes it.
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
            _ => None,
        }
    }

    async fn call_user_fn(
        &self,
        func: &JsFunction,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let fn_env = EnvFrame::child(Arc::clone(&func.closure));
        // Each argument is moved into its parameter, which is then its only
        // holder: a function that changes an argument it was given (a
        // `reduce` callback adding to its accumulator) changes it in place.
        let mut args = args.into_iter();
        for (param_name, default_expr) in func.params.iter() {
            let val = match args.next() {
                Some(v) if !matches!(v, JsValue::Undefined) => v,
                _ => match default_expr {
                    Some(def) => self.eval_expr(def, Arc::clone(&fn_env), depth + 1).await?,
                    None => JsValue::Undefined,
                },
            };
            EnvFrame::define(&fn_env, param_name.clone(), val)?;
        }
        match self.exec_block(&func.body, fn_env, depth + 1).await? {
            ControlFlow::Return(v) => Ok(v),
            ControlFlow::Throw(err) => Err(self.throw_value(err)),
            _ => Ok(JsValue::Undefined),
        }
    }

    async fn call_builtin_fn(
        &self,
        builtin: Builtin,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        match builtin {
            // VMRunner's shim, except that the handle is a number where
            // VMRunner's is an empty object: either serves clearTimeout.
            Builtin::SetTimeout => {
                let mut args = args.into_iter();
                let Some(JsValue::Function(cb)) = args.next() else {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: setTimeout callback must be a function".to_string(),
                    ));
                };
                let delay = self.timer_delay(args.next().as_ref());
                let args: Vec<JsValue> = args.collect();
                // Past the cap VMRunner's timer is dropped: its callback never
                // runs, and nothing is thrown.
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
                self.host.begin_wait();
                let delay = self.timer_delay(args.first());
                let id = self.host.timers.register(delay)?;
                // A sleep past the overall deadline ends the run when the
                // deadline comes; nothing can happen before then.
                if delay > self.host.remaining_duration() {
                    self.cancel_all_timers();
                    return Err(self.host.overall_timeout());
                }
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                self.host.timers.finish(id);
                self.host.check_budget(1)?;
                self.fire_due_timers(depth + 1).await?;
                Ok(JsValue::Undefined)
            }
            Builtin::Number => Ok(JsValue::Number(
                args.first().map(JsValue::to_number).unwrap_or(0.0),
            )),
            Builtin::String => Ok(JsValue::string(
                args.first().map(JsValue::to_js_string).unwrap_or_default(),
            )),
            Builtin::Boolean => Ok(JsValue::Bool(args.first().is_some_and(JsValue::is_truthy))),
            Builtin::Error(name) => Ok(new_error(name, args.first())),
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
                // Every `%` starts an escape of two hex digits, and the
                // bytes they make are UTF-8, or the URI is malformed.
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

    /// Calls `target.method(...args)`. A method that changes an array
    /// changes it at `place`, the variable, property or element it was read
    /// from, if it was read from one.
    #[allow(clippy::too_many_arguments)]
    async fn call_method(
        &self,
        object_expr: &Expr,
        place: Option<(&str, &[JsValue])>,
        target: JsValue,
        method: &str,
        args: Vec<JsValue>,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        match target {
            JsValue::Native(handle) => {
                let callee = Callee::Method(object_expr, method);
                self.call_native_method(&handle, method, args, depth, callee)
                    .await
            }
            JsValue::String(s) => {
                self.call_string_method(&s, method, args, Callee::Method(object_expr, method))
            }
            JsValue::Bytes(_) => {
                self.call_bytes_method(&target, method, Callee::Method(object_expr, method))
            }
            JsValue::Array(mut arr) if CHANGING_ARRAY_METHODS.contains(&method) => match place {
                // The array is changed where it is, as JavaScript changes the
                // array itself.
                Some((root, keys)) => {
                    self.change_array_in_place(root, keys, arr, method, args, &env)
                }
                // An array in no variable: only what the method returns is
                // seen of the change.
                None => self.change_array(&mut arr, method, args),
            },
            JsValue::Array(arr) => {
                self.call_array_method(
                    &arr,
                    method,
                    args,
                    depth,
                    Callee::Method(object_expr, method),
                )
                .await
            }
            JsValue::Object(map) => {
                if let Some(JsValue::Function(func)) = map.get(method) {
                    return self.call_user_fn(func, args, depth + 1).await;
                }
                Err(not_a_function(&format!(
                    "{}.{method}",
                    source_text(object_expr)
                )))
            }
            JsValue::Null | JsValue::Undefined => Err(SandboxError::RuntimeError(format!(
                "TypeError: Cannot read properties of {} (reading '{method}')",
                target.to_js_string()
            ))),
            _ => Err(not_a_function(&format!(
                "{}.{method}",
                source_text(object_expr)
            ))),
        }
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
                // VMRunner's console has `log` alone.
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
                    // VMRunner's shim ignores a metric unless its name is a
                    // non-empty string and its value a number other than NaN.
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
                    // The host keeps a metric's attributes until the run ends.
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
                    // As in VMRunner, a name that is not a string is asked for
                    // as "", and a run without the monitor's secrets fails.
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
                self.call_axios(defaults.as_deref(), method, args).await
            }
            NativeHandle::Crypto => match method {
                // As in VMRunner's shim, nothing is checked until the digest
                // is made.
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
                // The host reads the size as `Number(String(size))` when the
                // bytes are made.
                "randomBytes" => Ok(JsValue::Native(NativeHandle::RandomBytes(
                    string_to_number(&args.first().unwrap_or(&JsValue::Undefined).to_js_string()),
                ))),
                "randomUUID" => Ok(JsValue::string(random_uuid())),
                // VMRunner's shim: one argument is the maximum; the host
                // reads each as `parseInt(String(arg))`.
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
                // The shim keeps every chunk, hashed in turn by the digest.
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
                // Hex whatever the encoding asked, as VMRunner's host makes it.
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
                    // The text is held to the memory the run has left while it
                    // is written: indentation can make it far larger than the
                    // value it prints.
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
                        Err(json::TooLong) => {
                            drop(text);
                            Err(self.host.memory.out_of_room(room.saturating_add(1)))
                        }
                    }
                }
                "parse" => {
                    // The text is read where it is held; `JSON.parse()`
                    // reads "undefined".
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
                    // NaN wins, and -0 is less than +0.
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
                    // 53 random bits, as V8's; this gave one of a million values.
                    "random" => rand::random::<f64>(),
                    _ => {
                        return Err(callee.not_a_function());
                    }
                };
                Ok(JsValue::Number(out))
            }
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
                "assign" => {
                    let mut args = args.into_iter();
                    let mut target = match args.next().unwrap_or(JsValue::Undefined) {
                        JsValue::Null | JsValue::Undefined => return Err(not_an_object()),
                        JsValue::Object(map) => map.into_inner(),
                        // What is no plain object keeps nothing a source has here.
                        other => return Ok(other),
                    };
                    for source in args {
                        if !matches!(source, JsValue::Null | JsValue::Undefined) {
                            target.extend(self.own_entries(&source)?);
                        }
                    }
                    Ok(JsValue::object(target))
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
                    let mut out = BTreeMap::new();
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
                        let key = self.get_index(&entry, &JsValue::Number(0.0))?;
                        let value = self.get_index(&entry, &JsValue::Number(1.0))?;
                        out.insert(key.to_js_string(), value);
                    }
                    Ok(JsValue::object(out))
                }
                "freeze" => Ok(args.into_iter().next().unwrap_or(JsValue::Undefined)),
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::ArrayNs => match method {
                "isArray" => Ok(JsValue::Bool(matches!(
                    args.first(),
                    Some(JsValue::Array(_))
                ))),
                "from" => {
                    let mut args = args.into_iter();
                    let source = args.next().unwrap_or(JsValue::Undefined);
                    // The map function is checked before the source is read.
                    let map_fn = args.next().filter(|f| !matches!(f, JsValue::Undefined));
                    if let Some(map_fn) = &map_fn {
                        callback(Some(map_fn))?;
                    }
                    let items: Vec<JsValue> = match source {
                        JsValue::Null | JsValue::Undefined => {
                            return Err(not_iterable_value(&source));
                        }
                        // An object is read as array-like, by its length.
                        JsValue::Object(map) => {
                            let length = map.get("length").map_or(0.0, JsValue::to_number);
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
                                    map.get(&index.to_string())
                                        .cloned()
                                        .unwrap_or(JsValue::Undefined)
                                })
                                .collect()
                        }
                        other => self.iterated(other)?.unwrap_or_default(),
                    };
                    match map_fn {
                        Some(map_fn) => {
                            // Boxed: the map function may call back into here.
                            Box::pin(self.call_array_method(
                                &items,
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
                "all" => Ok(args
                    .into_iter()
                    .next()
                    .unwrap_or(JsValue::array(Vec::new()))),
                "resolve" => Ok(args.into_iter().next().unwrap_or(JsValue::Undefined)),
                "reject" => {
                    Err(self.throw_value(args.into_iter().next().unwrap_or(JsValue::Undefined)))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::Date(time) => match method {
                "getTime" => Ok(JsValue::Number(*time)),
                "toISOString" => date::iso_string(*time).map(JsValue::string).ok_or_else(|| {
                    SandboxError::RuntimeError("RangeError: Invalid time value".to_string())
                }),
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::DateNs => match method {
                "now" => Ok(JsValue::Number(Utc::now().timestamp_millis() as f64)),
                _ => Err(callee.not_a_function()),
            },
            _ => Err(callee.not_a_function()),
        }
    }

    async fn call_axios(
        &self,
        defaults: Option<&JsValue>,
        method_name: &str,
        args: Vec<JsValue>,
    ) -> Result<JsValue, SandboxError> {
        if method_name == "isAxiosError" {
            // VMRunner's shim: `Boolean(payload && payload.isAxiosError === true)`.
            return Ok(JsValue::Bool(matches!(
                args.first(),
                Some(JsValue::Object(map))
                    if matches!(map.get("isAxiosError"), Some(JsValue::Bool(true)))
            )));
        }
        if method_name == "create" {
            // An instance whose defaults are these merged over this one's.
            let given = args.first().filter(|given| given.is_truthy());
            if let Some(path) = given.and_then(|given| given.function_path("defaults")) {
                return Err(axios::function_refused(&path));
            }
            let merged = axios::merge_config(defaults, given);
            return Ok(JsValue::Native(NativeHandle::Axios(merged.map(Arc::new))));
        }
        // One of the shim's request methods (`AXIOS_MEMBERS`).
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

        // VMRunner's shim refuses a function anywhere in the body, then in
        // the config, naming where it found it.
        let function_at = raw_body_val
            .and_then(|body| body.function_path("data"))
            .or_else(|| raw_config_val.and_then(|config| config.function_path("config")));
        if let Some(path) = function_at {
            return Err(axios::function_refused(&path));
        }
        // Here VMRunner's shim hands the request to the host and waits: the
        // data of post, put and patch, when it is truthy, and the config.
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

        // Counted against the run's limits before anything is read from it.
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

        // axios's `(config.method || defaults.method || "get")`, which it
        // lower-cases and Node's http module sends upper-cased; anything else
        // truthy fails there as V8 words axios's call of `toLowerCase`.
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

        // The data of post, put and patch; any other call sends its config's.
        let body_value: Option<Value> = if has_body_arg {
            data_json
        } else {
            config_map.and_then(|m| m.get("data")).cloned()
        };

        // As VMRunner's axios sends it: nothing for falsy data, a string as
        // it is, an object or an array as JSON, and a number or a boolean not
        // at all. Post, put and patch say they send a form unless told
        // otherwise.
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

        // axios refuses a body over `maxBodyLength` before it sends anything.
        if body_bytes
            .as_ref()
            .is_some_and(|body| body.len() > sanitized.max_body_length)
        {
            return Err(SandboxError::HttpError(
                "Request body larger than maxBodyLength limit".to_string(),
            ));
        }

        // Past the run's deadline, the run itself ends where the request is
        // awaited.
        let remaining_ms = self.host.remaining_duration().as_millis() as u64;
        // The script's own timeout is axios's, worded as axios words it; the
        // bridge is held to what is left of the run.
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
        // A body refused here is not handed over: VMHttpBridge sends the
        // response with an empty body and the error, which rejects once the
        // shim has decoded that body.
        let refusal = self.host.http_budget.charge_response(
            body.len(),
            body_failure,
            sanitized.max_content_length,
        );
        let body = refusal.map_or(body, |_| Vec::new());
        self.host.memory.ensure_room(body.len())?;

        let mut out = BTreeMap::new();
        out.insert("status".to_string(), JsValue::Number(f64::from(status)));
        out.insert("statusText".to_string(), JsValue::string(status_text));
        out.insert("headers".to_string(), axios::header_object(&headers));
        out.insert("config".to_string(), response_config.clone());
        out.insert("request".to_string(), axios::opaque_request());
        // The body is decoded before the status is judged: a body that cannot
        // be read rejects first, as in VMRunner's shim.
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
                let response = JsValue::object(out);
                let error = axios::error(name, message, code, status, response_config, response);
                return Err(self.throw_value(error));
            }
        }
        let response = JsValue::object(out);
        if let Some(message) = refusal {
            let error = axios::body_error(message, status, response_config, response);
            return Err(self.throw_value(error));
        }
        if sanitized.accepts_status(status) {
            return Ok(response);
        }
        Err(self.throw_value(axios::status_error(status, response_config, response)))
    }

    /// A method of the Uint8Array an `arraybuffer` response's data is in
    /// VMRunner: `toString` lists its bytes, whatever it is asked.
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

    /// The characters of `s` as one-character strings, once they fit in the
    /// memory limit: a script can ask for this of a string near the limit.
    /// The values `for (x of value)` and `...value` go over: an array's
    /// elements, a string's characters, a buffer's bytes. `None` if `value`
    /// cannot be iterated.
    fn iterated(&self, value: JsValue) -> Result<Option<Vec<JsValue>>, SandboxError> {
        Ok(Some(match value {
            JsValue::Array(items) => items.into_inner(),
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

    /// The keys and values `Object.keys`, `Object.values` and
    /// `Object.entries` list, and `Object.assign` copies: an object's
    /// entries; an array's, a string's or a Uint8Array's elements by index;
    /// nothing of any other value. Null and undefined are no objects.
    fn own_entries(&self, value: &JsValue) -> Result<Vec<(String, JsValue)>, SandboxError> {
        let count = match value {
            JsValue::Null | JsValue::Undefined => return Err(not_an_object()),
            JsValue::Object(map) => {
                return Ok(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            }
            JsValue::Array(items) => items.len(),
            JsValue::String(text) => text.chars().count(),
            JsValue::Bytes(bytes) => bytes.len(),
            _ => return Ok(Vec::new()),
        };
        // Each element's index becomes a key of up to ten digits.
        self.ensure_room_for_strings(count.saturating_mul(10), count.saturating_mul(2))?;
        let elements = self.iterated(value.clone())?.unwrap_or_default();
        Ok(elements
            .into_iter()
            .enumerate()
            .map(|(index, element)| (index.to_string(), element))
            .collect())
    }

    fn chars_of(&self, s: &str) -> Result<Vec<JsValue>, SandboxError> {
        self.ensure_room_for_strings(s.len(), s.chars().count())?;
        Ok(s.chars().map(|c| JsValue::string(c.to_string())).collect())
    }

    /// Fails unless `count` new strings of `bytes` characters in all, each
    /// in its holder, and the array slots holding them, fit in the memory
    /// limit.
    fn ensure_room_for_strings(&self, bytes: usize, count: usize) -> Result<(), SandboxError> {
        let each = size_of::<JsValue>().saturating_add(Tracked::<String>::HOLDER_BYTES);
        self.host
            .memory
            .ensure_room(bytes.saturating_add(count.saturating_mul(each)))
    }

    fn call_string_method(
        &self,
        s: &str,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let arg0 = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
        Ok(match method {
            "trim" => JsValue::string(s.trim().to_string()),
            "trimStart" => JsValue::string(s.trim_start().to_string()),
            "trimEnd" => JsValue::string(s.trim_end().to_string()),
            "toLowerCase" => JsValue::string(s.to_lowercase()),
            "toUpperCase" => JsValue::string(s.to_uppercase()),
            "includes" | "indexOf" => {
                let from = char_position(s, args.get(1), 0);
                let rest = &s[byte_at(s, from)..];
                let found = rest
                    .find(&arg0)
                    .map(|byte_i| from + rest[..byte_i].chars().count());
                match (method, found) {
                    ("includes", found) => JsValue::Bool(found.is_some()),
                    (_, Some(index)) => JsValue::Number(index as f64),
                    (_, None) => JsValue::Number(-1.0),
                }
            }
            "startsWith" => {
                let from = char_position(s, args.get(1), 0);
                JsValue::Bool(s[byte_at(s, from)..].starts_with(&arg0))
            }
            "endsWith" => {
                let end = char_position(s, args.get(1), usize::MAX);
                JsValue::Bool(s[..byte_at(s, end)].ends_with(&arg0))
            }
            "split" => {
                // A limit keeps the first parts; no separator keeps the
                // string whole.
                let limit = match args.get(1) {
                    None | Some(JsValue::Undefined) => u32::MAX,
                    Some(limit) => to_uint32(limit),
                } as usize;
                let parts = match args.first() {
                    None | Some(JsValue::Undefined) => vec![JsValue::string(s.to_string())],
                    Some(_) if arg0.is_empty() => self.chars_of(s)?,
                    Some(_) => {
                        let count = s.matches(arg0.as_str()).count() + 1;
                        self.ensure_room_for_strings(s.len(), count)?;
                        s.split(&arg0)
                            .map(|p| JsValue::string(p.to_string()))
                            .collect()
                    }
                };
                JsValue::array(parts.into_iter().take(limit).collect())
            }
            "replace" => {
                let arg1 = args.get(1).unwrap_or(&JsValue::Undefined).to_js_string();
                let out = s.replacen(&arg0, &arg1, 1);
                self.host.memory.ensure_room(out.len())?;
                JsValue::string(out)
            }
            "replaceAll" => {
                let arg1 = args.get(1).unwrap_or(&JsValue::Undefined).to_js_string();
                let matches = if arg0.is_empty() {
                    s.chars().count() + 1
                } else {
                    s.matches(arg0.as_str()).count()
                };
                self.host
                    .memory
                    .ensure_room(s.len().saturating_add(matches.saturating_mul(arg1.len())))?;
                let out = s.replace(&arg0, &arg1);
                JsValue::string(out)
            }
            "repeat" => {
                let count = args.first().map_or(0.0, JsValue::to_number);
                if count.is_infinite() || count <= -1.0 {
                    return Err(SandboxError::RuntimeError(format!(
                        "RangeError: Invalid count value: {}",
                        JsValue::Number(count).to_js_string()
                    )));
                }
                // NaN and what lies between -1 and 0 repeat no times.
                let count = count as usize;
                let total = s.len().saturating_mul(count);
                self.host.memory.ensure_room(total)?;
                JsValue::string(s.repeat(count))
            }
            "slice" | "substring" => {
                // The bounds are found by walking the string, not by copying
                // its characters out (four bytes each, untracked).
                let (start, end) = slice_bounds(s.chars().count(), &args, method == "slice");
                // `substring` takes its bounds either way round.
                let (start, end) = if method == "substring" && start > end {
                    (end, start)
                } else {
                    (start, end)
                };
                let out = if start < end {
                    &s[byte_at(s, start)..byte_at(s, end)]
                } else {
                    ""
                };
                JsValue::string(out)
            }
            "concat" => {
                let mut out = s.to_string();
                for a in &args {
                    out.push_str(&a.to_js_string());
                }
                self.host.memory.ensure_room(out.len())?;
                JsValue::string(out)
            }
            _ => {
                return Err(callee.not_a_function());
            }
        })
    }

    /// Changes `arr`, the array read at `root[k1][k2]...`, by `method` (one
    /// of [`CHANGING_ARRAY_METHODS`]) where it is, as JavaScript changes the
    /// array itself: pushing onto an array does not copy it.
    fn change_array_in_place(
        &self,
        root: &str,
        keys: &[JsValue],
        arr: Shared<Vec<JsValue>>,
        method: &str,
        args: Vec<JsValue>,
        env: &Arc<Mutex<EnvFrame>>,
    ) -> Result<JsValue, SandboxError> {
        // What is pushed sits one level below the array.
        for value in &args {
            check_nesting_at(value, keys.len().saturating_add(1))?;
        }
        let change = |slot: Option<&mut JsValue>| {
            let mut arr = arr;
            match slot.and_then(|value| place_mut(value, keys)) {
                Some(JsValue::Array(place)) if Shared::ptr_eq(place, &arr) => {
                    // Let go of the copy read before: the place's array is
                    // then its own, and is changed without being copied.
                    drop(arr);
                    self.change_array(place, method, args)
                }
                // The arguments put another value where the array was: the
                // array read changes, as V8 changes it, where nothing holds
                // it any more.
                _ => self.change_array(&mut arr, method, args),
            }
        };
        let changed = EnvFrame::with_slot(env, root, change)?;
        self.host.memory.check()?;
        Ok(changed)
    }

    /// Changes `arr` by `method`, one of [`CHANGING_ARRAY_METHODS`].
    fn change_array(
        &self,
        arr: &mut Shared<Vec<JsValue>>,
        method: &str,
        args: Vec<JsValue>,
    ) -> Result<JsValue, SandboxError> {
        Ok(match method {
            "push" => JsValue::Number(arr.push_all(args) as f64),
            "pop" => arr.edit(Vec::pop).unwrap_or(JsValue::Undefined),
            // "reverse": the array, reversed.
            _ => {
                arr.edit(|items| items.reverse());
                JsValue::Array(arr.clone())
            }
        })
    }

    async fn call_array_method(
        &self,
        arr: &[JsValue],
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "join" => {
                let sep = args
                    .first()
                    .map(JsValue::to_js_string)
                    .unwrap_or_else(|| ",".to_string());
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
                // SameValueZero: as `===`, except that NaN is NaN.
                let needle = args.first().unwrap_or(&JsValue::Undefined);
                Ok(JsValue::Bool(arr.iter().any(|item| {
                    item.strict_eq(needle)
                        || matches!((item, needle), (JsValue::Number(a), JsValue::Number(b)) if a.is_nan() && b.is_nan())
                })))
            }
            "indexOf" => {
                let needle = args.first().unwrap_or(&JsValue::Undefined);
                let idx = arr
                    .iter()
                    .position(|item| item.strict_eq(needle))
                    .map_or(-1.0, |i| i as f64);
                Ok(JsValue::Number(idx))
            }
            "slice" => {
                let (start, end) = slice_bounds(arr.len(), &args, true);
                let slice = if start < end {
                    arr[start..end].to_vec()
                } else {
                    Vec::new()
                };
                Ok(JsValue::array(slice))
            }
            "concat" => {
                let mut out = arr.to_vec();
                for a in args {
                    match a {
                        JsValue::Array(items) => out.extend(items.iter().cloned()),
                        other => out.push(other),
                    }
                }
                self.host
                    .memory
                    .ensure_room(out.len().saturating_mul(size_of::<JsValue>()))?;
                Ok(JsValue::array(out))
            }
            "flat" => {
                // As deep as asked, 1 if not; NaN and below 1 not at all.
                let depth = match args.first() {
                    None | Some(JsValue::Undefined) => 1.0,
                    Some(depth) => depth.to_number(),
                };
                let mut out = Vec::new();
                flatten_into(&mut out, arr, if depth >= 1.0 { depth as usize } else { 0 });
                self.host
                    .memory
                    .ensure_room(out.len().saturating_mul(size_of::<JsValue>()))?;
                Ok(JsValue::array(out))
            }
            "map" => {
                let cb = callback(args.first())?;
                let mut out = Vec::with_capacity(arr.len());
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    let mapped = self
                        .call_value(
                            cb,
                            vec![item.clone(), JsValue::Number(i as f64)],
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
                let mut out = Vec::new();
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    let keep = self
                        .call_value(
                            cb,
                            vec![item.clone(), JsValue::Number(i as f64)],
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
                            vec![acc, item.clone(), JsValue::Number(i as f64)],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?;
                }
                Ok(acc)
            }
            "find" => {
                let cb = callback(args.first())?;
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    if self
                        .call_value(
                            cb,
                            vec![item.clone(), JsValue::Number(i as f64)],
                            depth,
                            Callee::Callback(cb),
                        )
                        .await?
                        .is_truthy()
                    {
                        return Ok(item.clone());
                    }
                }
                Ok(JsValue::Undefined)
            }
            "some" => {
                let cb = callback(args.first())?;
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    if self
                        .call_value(
                            cb,
                            vec![item.clone(), JsValue::Number(i as f64)],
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
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    if !self
                        .call_value(
                            cb,
                            vec![item.clone(), JsValue::Number(i as f64)],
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
                for (i, item) in arr.iter().enumerate() {
                    self.host.check_budget(1)?;
                    let _ = self
                        .call_value(
                            cb,
                            vec![item.clone(), JsValue::Number(i as f64)],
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
}

/// `text` cut to its first `limit` UTF-16 code units, as JavaScript's
/// `substring(0, limit)` cuts it, except that a character split by the limit
/// is left out whole (Rust strings cannot hold half of one).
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

/// The message VMRunner reports a thrown value by: a string itself, an
/// object's `message` if that is a string. Anything else has none, and is
/// reported as "Sandbox script failed".
fn thrown_message(value: &JsValue) -> String {
    match value {
        JsValue::String(text) => text.to_string(),
        JsValue::Object(map) => match map.get("message") {
            Some(JsValue::String(message)) => message.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// The error constructors scripts have, by the names their errors carry.
const ERROR_NAMES: [&str; 7] = [
    "Error",
    "TypeError",
    "RangeError",
    "ReferenceError",
    "SyntaxError",
    "URIError",
    "EvalError",
];

/// An error the sandbox raised, as the name its message starts with (as in
/// "TypeError: x is not a function") and the message after it.
fn error_name_and_message(error: &str) -> (&str, &str) {
    ERROR_NAMES
        .iter()
        .find_map(|name| {
            let message = error.strip_prefix(name)?.strip_prefix(": ")?;
            Some((*name, message))
        })
        .unwrap_or(("Error", error))
}

/// Whether a script can catch `error`. The rest end the run.
fn is_catchable(error: &SandboxError) -> bool {
    matches!(
        error,
        SandboxError::RuntimeError(_) | SandboxError::HttpError(_)
    )
}

/// The TypeError for `for (... of expr)` over what cannot be iterated, as
/// V8 words it.
/// V8's TypeError for taking apart as an array `value`, which `source` gave:
/// named as written when it is a name or a literal, else by its type.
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

/// V8's TypeError for making an object of null or undefined.
fn not_an_object() -> SandboxError {
    SandboxError::RuntimeError("TypeError: Cannot convert undefined or null to object".to_string())
}

/// V8's TypeError for iterating `value`, named by its type, when a built-in
/// is given what cannot be iterated.
fn not_iterable_value(value: &JsValue) -> SandboxError {
    SandboxError::RuntimeError(format!(
        "TypeError: {} is not iterable (cannot read property Symbol(Symbol.iterator))",
        typed_text(value)
    ))
}

/// How V8 names a value by its type in a TypeError: `number 5`,
/// `object null`, `string "a"`; an object or function by its type alone.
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

/// The hasher for a hash (no `key`) or an HMAC, as the host's crypto makes
/// one when the digest is asked for: Node's error for an algorithm or a key
/// it refuses, the key's first.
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

/// The digest VMRunner's host makes of every chunk a hash was given: the
/// size limit first, across the key and all the chunks, then the algorithm
/// and key, then the first chunk Node's crypto refuses.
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

/// The bytes of a hash's data or key, or Node's TypeError for an
/// `argument` it refuses: it takes a string or one of `types`.
fn taken<'a>(input: &'a HashInput, argument: &str, types: &str) -> Result<&'a [u8], SandboxError> {
    match input {
        HashInput::Text(bytes, _) => Ok(bytes),
        HashInput::Refused(received) => Err(refused_argument(argument, types, received)),
    }
}

/// Node's ERR_INVALID_ARG_TYPE for a hash's data or key.
fn refused_argument(argument: &str, types: &str, received: &str) -> SandboxError {
    SandboxError::RuntimeError(format!(
        "TypeError: The \"{argument}\" argument must be of type string or an instance of {types}. Received {received}"
    ))
}

/// A digest as Node's `digest(encoding)` writes it: a string in a Buffer
/// encoding Node knows (in any case), the bytes themselves for any other;
/// VMRunner's shim asks for hex when the encoding is falsy.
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

/// `Math.round`: the nearest integer, a tie rounded up (`Math.round(-2.5)`
/// is -2), and -0 for what rounds to zero from below.
fn js_round(n: f64) -> f64 {
    let floor = n.floor();
    // Exact: a double's distance to its floor is a double.
    let rounded = if n - floor >= 0.5 { floor + 1.0 } else { floor };
    if rounded == 0.0 && n.is_sign_negative() {
        -0.0
    } else {
        rounded
    }
}

/// JavaScript's `base ** exponent`: C's `pow` but for a NaN exponent and for
/// 1 or -1 to an infinite power, which are NaN.
fn js_pow(base: f64, exponent: f64) -> f64 {
    if exponent.is_nan() || (base.abs() == 1.0 && exponent.is_infinite()) {
        f64::NAN
    } else {
        base.powf(exponent)
    }
}

/// `number` as the integer Node's `crypto.randomInt` takes for `name`, or
/// its TypeError (ERR_INVALID_ARG_TYPE) for what is no safe integer.
fn safe_integer(name: &str, number: f64) -> Result<i64, SandboxError> {
    if number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0 {
        return Ok(number as i64);
    }
    Err(SandboxError::RuntimeError(format!(
        "TypeError: The \"{name}\" argument must be a safe integer. Received type number ({})",
        JsValue::Number(number).to_js_string()
    )))
}

/// JavaScript's `parseInt(text, radix)`: the integer the longest run of
/// digits after any sign reads as.
/// The bytes `value` takes as JSON, counted without writing it out.
fn json_len(value: &Value) -> usize {
    struct Counter(usize);
    impl std::fmt::Write for Counter {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0 += text.len();
            Ok(())
        }
    }
    let mut counter = Counter(0);
    // Counting cannot fail.
    let _ = std::fmt::Write::write_fmt(&mut counter, format_args!("{value}"));
    counter.0
}

pub(crate) fn parse_int(text: &str, radix: Option<&JsValue>) -> f64 {
    let text = text.trim_start();
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(text)),
    };
    // No radix (or 0) means 10, or 16 after a `0x`, which only base 16
    // otherwise takes.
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
        // Rust reads decimals rounded correctly, as JavaScript does.
        digits.parse::<f64>().unwrap_or(f64::NAN)
    } else {
        digits.chars().fold(0.0, |value, digit| {
            value * f64::from(radix) + f64::from(digit.to_digit(radix).unwrap_or(0))
        })
    };
    sign * value
}

/// JavaScript's `parseFloat(text)`: the number the longest decimal literal
/// (or `Infinity`) after any sign reads as.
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

/// `items` pushed onto `out`, with arrays among them, `depth` levels deep,
/// replaced by their items.
fn flatten_into(out: &mut Vec<JsValue>, items: &[JsValue], depth: usize) {
    for item in items {
        match item {
            JsValue::Array(inner) if depth > 0 => flatten_into(out, inner, depth - 1),
            other => out.push(other.clone()),
        }
    }
}

/// The function a built-in was given to call back, or V8's TypeError if
/// it is none. Array methods call it with an item and its index, but not
/// with the array, which JavaScript passes too: values are copied here, so
/// passing the array would copy it for every item.
fn callback(arg: Option<&JsValue>) -> Result<&JsValue, SandboxError> {
    match arg {
        Some(func) if func.type_of() == "function" => Ok(func),
        other => Err(Callee::Callback(other.unwrap_or(&JsValue::Undefined)).not_a_function()),
    }
}

/// Where `slice(start, end)` and `substring(start, end)` start and end in
/// `len` items: an index left out is the start or the end; one past either
/// end is cut to it; and for `slice`, one below zero counts from the end.
fn slice_bounds(len: usize, args: &[JsValue], from_end: bool) -> (usize, usize) {
    let bound = |arg: Option<&JsValue>, default: usize| match arg {
        None | Some(JsValue::Undefined) => default,
        Some(index) => {
            // `as` takes NaN to 0 and saturates, as ToIntegerOrInfinity
            // followed by the clamp does.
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

/// The character index a string method's position argument names, cut to
/// the string's length, or `default` (also cut) when it is left out.
fn char_position(s: &str, position: Option<&JsValue>, default: usize) -> usize {
    let len = s.chars().count();
    match position {
        None | Some(JsValue::Undefined) => default.min(len),
        // `as` takes NaN to 0 and saturates, as ToIntegerOrInfinity does.
        Some(position) => (position.to_number().max(0.0) as usize).min(len),
    }
}

/// The byte offset in `s` of the character at `index`, or `s.len()` past
/// the last.
fn byte_at(s: &str, index: usize) -> usize {
    s.char_indices()
        .nth(index)
        .map_or(s.len(), |(byte, _)| byte)
}

/// JavaScript's ToInt32: the number modulo 2^32, as a signed integer.
fn to_int32(value: &JsValue) -> i32 {
    to_uint32(value) as i32
}

/// JavaScript's ToUint32: the number modulo 2^32.
fn to_uint32(value: &JsValue) -> u32 {
    let number = value.to_number();
    if number.is_finite() {
        number.trunc().rem_euclid(4_294_967_296.0) as u32
    } else {
        0
    }
}

/// One step from a variable to a place within it: `.name` or `[index]`.
pub(crate) enum PlaceStep<'a> {
    Name(&'a str),
    Index(&'a Expr),
}

/// The variable `expr` names a place in, and the steps to that place:
/// `o.a[k]` is `.a` then `[k]` in `o`. `None` for what is no place.
pub(crate) fn place_of(expr: &Expr) -> Option<(&str, Vec<PlaceStep<'_>>)> {
    match expr {
        Expr::Ident(name) => Some((name, Vec::new())),
        Expr::Member {
            object,
            property,
            optional: false,
        } => {
            let (root, mut steps) = place_of(object)?;
            steps.push(PlaceStep::Name(property));
            Some((root, steps))
        }
        Expr::Index {
            object,
            index,
            optional: false,
        } => {
            let (root, mut steps) = place_of(object)?;
            steps.push(PlaceStep::Index(index));
            Some((root, steps))
        }
        _ => None,
    }
}

/// The array methods that change the array they are called on.
const CHANGING_ARRAY_METHODS: [&str; 3] = ["push", "pop", "reverse"];

/// The value at `value[k1][k2]...`, to change in place: each object or array
/// on the way becomes its holder's own (see [`Shared`]). `None` if a key
/// names nothing there.
fn place_mut<'v>(value: &'v mut JsValue, keys: &[JsValue]) -> Option<&'v mut JsValue> {
    let Some((key, rest)) = keys.split_first() else {
        return Some(value);
    };
    let child = match value {
        JsValue::Object(map) => map.entry_mut(&key.to_js_string()),
        JsValue::Array(items) => items.item_mut(array_index(key)?),
        _ => None,
    }?;
    place_mut(child, rest)
}

/// V8's error for assigning to what is no variable, property or element.
pub(crate) fn invalid_assignment_target() -> SandboxError {
    SandboxError::SyntaxError("Invalid left-hand side in assignment".to_string())
}

/// The ReferenceError for a variable no scope has.
fn not_defined(name: &str) -> SandboxError {
    SandboxError::RuntimeError(format!("ReferenceError: {name} is not defined"))
}

/// The TypeError for setting a property of null or undefined.
fn cannot_set(target: &JsValue, key: &JsValue) -> SandboxError {
    SandboxError::RuntimeError(format!(
        "TypeError: Cannot set properties of {} (setting '{}')",
        target.to_js_string(),
        key.to_js_string()
    ))
}

/// `key` as an index into an array, if it is one: an integer from 0 to
/// 2^32 - 2, as a number or as the string it prints as (any other key is
/// the string it prints as). JavaScript's array indices stop there; a
/// larger integer names an ordinary property.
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

/// Bytes the host holds for `value`, kept as a metric's attribute.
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

/// What a script reads as `handle[name]`: one of the built-in's methods, or
/// a constant of `Math`; undefined for a name the built-in does not have, as
/// in VMRunner, where `typeof Math.foo` is "undefined".
fn native_member(handle: &NativeHandle, name: &str) -> JsValue {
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
            ]
        }
        NativeHandle::ObjectNs => &[
            "keys",
            "values",
            "entries",
            "assign",
            "fromEntries",
            "freeze",
        ],
        NativeHandle::ArrayNs => &["isArray", "from"],
        NativeHandle::PromiseNs => &["all", "resolve", "reject"],
        NativeHandle::DateNs => &["now"],
        NativeHandle::Date(_) => &["getTime", "toISOString"],
        NativeHandle::BuiltinFn(_) | NativeHandle::NativeMethod { .. } => &[],
    };
    if methods.contains(&name) {
        JsValue::Native(NativeHandle::NativeMethod {
            receiver: Box::new(handle.clone()),
            method: name.to_string(),
        })
    } else {
        JsValue::Undefined
    }
}

/// The methods of VMRunner's `axios` and of the instances `axios.create`
/// makes.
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

/// V8's RangeError for recursing too deep, which a script can catch.
fn stack_exceeded() -> SandboxError {
    SandboxError::RuntimeError("RangeError: Maximum call stack size exceeded".to_string())
}

/// V8's TypeError for spreading what cannot be iterated into a call.
fn spread_not_iterable() -> SandboxError {
    SandboxError::RuntimeError(
        "TypeError: Spread syntax requires ...iterable[Symbol.iterator] to be a function"
            .to_string(),
    )
}

/// The callee of a call, for naming it as V8 does when it is no function.
#[derive(Debug, Clone, Copy)]
enum Callee<'a> {
    /// `object.method(...)`
    Method(&'a Expr, &'a str),
    /// `callee(...)`
    Value(&'a Expr),
    /// A value a built-in calls back, which V8 names by its type.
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

/// The TypeError for calling what is not a function, named as V8 names it.
fn not_a_function(callee: &str) -> SandboxError {
    SandboxError::RuntimeError(format!("TypeError: {callee} is not a function"))
}

/// How V8 names the value of `expr` in a TypeError, as in "o.f is not a
/// function": names, property chains and literals as written, anything else
/// as "(intermediate value)".
fn source_text(expr: &Expr) -> String {
    // V8 folds arithmetic on number literals as it parses: `(1 + 1)()` is
    // "2 is not a function".
    if let Some(number) = folded_number(expr) {
        return JsValue::Number(number).to_js_string();
    }
    match expr {
        Expr::Ident(name) => name.clone(),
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
        Expr::Call { callee, .. } => format!("{}(...)", source_text(callee)),
        Expr::Object(entries) if entries.is_empty() => "{}".to_string(),
        Expr::Object(_) => "{(intermediate value)}".to_string(),
        // V8's CallPrinter: operations in parentheses, operands as written.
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

/// The number V8's parser makes of `expr`, if it is arithmetic on number
/// literals.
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

/// The error `new Error(message)` makes (or `new TypeError(message)` and so
/// on, as `name` says), called with or without `new`.
fn new_error(name: &str, message: Option<&JsValue>) -> JsValue {
    let message = match message {
        None | Some(JsValue::Undefined) => String::new(),
        Some(message) => message.to_js_string(),
    };
    error_object(name, message)
}

/// An error object, as `new TypeError(message)` makes: its name and message.
fn error_object(name: &str, message: String) -> JsValue {
    let mut fields = BTreeMap::new();
    fields.insert("name".to_string(), JsValue::string(name.to_string()));
    fields.insert("message".to_string(), JsValue::string(message));
    JsValue::object(fields)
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

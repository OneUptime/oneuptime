//! Statement execution, loops, block scoping, pattern binding, and class evaluation.

use super::iteration::Iteration;
use super::*;

#[derive(Clone, Copy)]
pub(super) struct ForLoopSpec<'a> {
    pub(super) label: Option<&'a str>,
    pub(super) init: Option<&'a Stmt>,
    pub(super) cond: Option<&'a Expr>,
    pub(super) update: Option<&'a Expr>,
    pub(super) body: &'a Stmt,
}

#[derive(Clone, Copy)]
pub(super) struct ForIterLoopSpec<'a> {
    pub(super) label: Option<&'a str>,
    pub(super) binding_kind: Option<VarKind>,
    pub(super) binding: &'a BindingPattern,
    pub(super) is_of: bool,
    pub(super) is_await: bool,
    pub(super) target: &'a Expr,
    pub(super) body: &'a Stmt,
}

impl Evaluator {
    pub(super) fn exec_stmt<'a>(
        &'a self,
        stmt: &'a Stmt,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<ControlFlow, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            self.check_depth(depth)?;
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
                Stmt::Labeled { label, body } => {
                    self.exec_labeled_stmt(label, body, env, depth + 1).await
                }
                Stmt::While { cond, body } => {
                    self.exec_while(None, cond, body, env, depth + 1).await
                }
                Stmt::DoWhile { body, cond } => {
                    self.exec_do_while(None, body, cond, env, depth + 1).await
                }
                Stmt::For {
                    init,
                    cond,
                    update,
                    body,
                } => {
                    self.exec_for(
                        ForLoopSpec {
                            label: None,
                            init: init.as_deref(),
                            cond: cond.as_ref(),
                            update: update.as_ref(),
                            body,
                        },
                        env,
                        depth + 1,
                    )
                    .await
                }
                Stmt::ForIter {
                    binding_kind,
                    binding,
                    is_of,
                    is_await,
                    target,
                    body,
                } => {
                    self.exec_for_iter(
                        ForIterLoopSpec {
                            label: None,
                            binding_kind: *binding_kind,
                            binding,
                            is_of: *is_of,
                            is_await: *is_await,
                            target,
                            body,
                        },
                        env,
                        depth + 1,
                    )
                    .await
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
                        let switch_env = EnvFrame::child(Arc::clone(&env));
                        for arm in &cases[start..] {
                            match self
                                .exec_block(&arm.body, Arc::clone(&switch_env), depth + 1)
                                .await?
                            {
                                ControlFlow::None => {}
                                ControlFlow::Break(None) => break,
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
                                if let Some(pat) = binding {
                                    self.bind_pattern(
                                        pat,
                                        caught,
                                        None,
                                        Some(VarKind::Let),
                                        &catch_env,
                                        depth + 1,
                                    )
                                    .await?;
                                }
                                self.exec_block(catch_body, catch_env, depth + 1).await
                            }
                            .await;
                        }
                    }
                    let Some(fin_body) = finally_block else {
                        return outcome;
                    };
                    if matches!(outcome, Err(ref error) if ends_the_run(error)) {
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
                Stmt::Break(label) => Ok(ControlFlow::Break(label.clone())),
                Stmt::Continue(label) => Ok(ControlFlow::Continue(label.clone())),
            }
        })
    }

    pub(super) async fn exec_labeled_stmt(
        &self,
        label: &str,
        body: &Stmt,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<ControlFlow, SandboxError> {
        match body {
            Stmt::While { cond, body } => {
                self.exec_while(Some(label), cond, body, env, depth).await
            }
            Stmt::DoWhile { body, cond } => {
                self.exec_do_while(Some(label), body, cond, env, depth)
                    .await
            }
            Stmt::For {
                init,
                cond,
                update,
                body,
            } => {
                self.exec_for(
                    ForLoopSpec {
                        label: Some(label),
                        init: init.as_deref(),
                        cond: cond.as_ref(),
                        update: update.as_ref(),
                        body,
                    },
                    env,
                    depth,
                )
                .await
            }
            Stmt::ForIter {
                binding_kind,
                binding,
                is_of,
                is_await,
                target,
                body,
            } => {
                self.exec_for_iter(
                    ForIterLoopSpec {
                        label: Some(label),
                        binding_kind: *binding_kind,
                        binding,
                        is_of: *is_of,
                        is_await: *is_await,
                        target,
                        body,
                    },
                    env,
                    depth,
                )
                .await
            }
            other => match self.exec_stmt(other, env, depth).await? {
                ControlFlow::Break(Some(ref lbl)) if lbl == label => Ok(ControlFlow::None),
                cf => Ok(cf),
            },
        }
    }

    pub(super) async fn exec_while(
        &self,
        label: Option<&str>,
        cond: &Expr,
        body: &Stmt,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<ControlFlow, SandboxError> {
        loop {
            self.host.check_budget(1)?;
            let c = self.eval_expr(cond, Arc::clone(&env), depth + 1).await?;
            if !c.is_truthy() {
                break;
            }
            match self.exec_stmt(body, Arc::clone(&env), depth + 1).await? {
                ControlFlow::None | ControlFlow::Continue(None) => {}
                ControlFlow::Continue(Some(ref l)) if label == Some(l.as_str()) => {}
                ControlFlow::Break(None) => break,
                ControlFlow::Break(Some(ref l)) if label == Some(l.as_str()) => break,
                cf => return Ok(cf),
            }
        }
        Ok(ControlFlow::None)
    }

    pub(super) async fn exec_do_while(
        &self,
        label: Option<&str>,
        body: &Stmt,
        cond: &Expr,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<ControlFlow, SandboxError> {
        loop {
            self.host.check_budget(1)?;
            match self.exec_stmt(body, Arc::clone(&env), depth + 1).await? {
                ControlFlow::None | ControlFlow::Continue(None) => {}
                ControlFlow::Continue(Some(ref l)) if label == Some(l.as_str()) => {}
                ControlFlow::Break(None) => break,
                ControlFlow::Break(Some(ref l)) if label == Some(l.as_str()) => break,
                cf => return Ok(cf),
            }
            let c = self.eval_expr(cond, Arc::clone(&env), depth + 1).await?;
            if !c.is_truthy() {
                break;
            }
        }
        Ok(ControlFlow::None)
    }

    pub(super) async fn exec_for(
        &self,
        spec: ForLoopSpec<'_>,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<ControlFlow, SandboxError> {
        let ForLoopSpec {
            label,
            init,
            cond,
            update,
            body,
        } = spec;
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
                ControlFlow::None | ControlFlow::Continue(None) => {}
                ControlFlow::Continue(Some(ref l)) if label == Some(l.as_str()) => {}
                ControlFlow::Break(None) => break,
                ControlFlow::Break(Some(ref l)) if label == Some(l.as_str()) => break,
                cf => return Ok(cf),
            }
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

    pub(super) async fn exec_for_iter(
        &self,
        spec: ForIterLoopSpec<'_>,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<ControlFlow, SandboxError> {
        let ForIterLoopSpec {
            label,
            binding_kind,
            binding,
            is_of,
            is_await,
            target,
            body,
        } = spec;
        let val = self.eval_expr(target, Arc::clone(&env), depth + 1).await?;
        let mut iteration = if is_of {
            self.iteration(val, is_await, depth + 1)
                .await?
                .ok_or_else(|| not_iterable(target, is_await))?
        } else {
            Iteration::List(self.enumerated_keys(val)?.into())
        };
        let awaits_items = is_await && !iteration.awaits_its_steps();
        let item_name = Expr::Ident(".for".to_string());
        while let Some(mut item) = self.next_item(&mut iteration, depth + 1).await? {
            if awaits_items {
                item = self.await_value(item, depth + 1).await?;
            }
            let iter_env = match binding_kind {
                Some(VarKind::Const | VarKind::Let) => EnvFrame::child(Arc::clone(&env)),
                Some(VarKind::Var) | None => Arc::clone(&env),
            };
            let bound = self
                .bind_pattern(
                    binding,
                    item,
                    Some(&item_name),
                    binding_kind,
                    &iter_env,
                    depth + 1,
                )
                .await;
            let ran = match bound {
                Ok(()) => self.exec_stmt(body, iter_env, depth + 1).await,
                Err(error) => Err(error),
            };
            let is_own = |given: &Option<String>| given.is_none() || given.as_deref() == label;
            let left_with = match ran {
                Ok(ControlFlow::None) => continue,
                Ok(ControlFlow::Continue(ref to)) if is_own(to) => continue,
                Ok(ControlFlow::Break(ref from)) if is_own(from) => ControlFlow::None,
                Ok(ControlFlow::Throw(value)) => {
                    let error = self.throw_value(value);
                    return Err(self.close_after(&iteration, error, depth + 1).await);
                }
                Ok(flow) => flow,
                Err(error) => return Err(self.close_after(&iteration, error, depth + 1).await),
            };
            self.close(&iteration, depth + 1).await?;
            return Ok(left_with);
        }
        Ok(ControlFlow::None)
    }

    /// The keys a `for…in` goes through.
    fn enumerated_keys(&self, value: JsValue) -> Result<Vec<JsValue>, SandboxError> {
        let count = match value {
            JsValue::Object(cell) => {
                let keys = enumerable_keys_in_chain(&cell);
                let bytes: usize = keys.iter().map(String::len).sum();
                self.ensure_room_for_strings(bytes, keys.len())?;
                return Ok(keys.into_iter().map(JsValue::string).collect());
            }
            JsValue::Array(cell) => cell.len(),
            JsValue::String(text) => utf16_len(&text),
            JsValue::Native(NativeHandle::TypedArray(array)) => array.length,
            _ => 0,
        };
        let digits = count.to_string().len();
        self.ensure_room_for_strings(digits.saturating_mul(count), count)?;
        Ok((0..count).map(|i| JsValue::string(i.to_string())).collect())
    }

    pub(super) async fn exec_block(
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
    pub(super) fn bind_pattern<'a>(
        &'a self,
        pattern: &'a BindingPattern,
        value: JsValue,
        source: Option<&'a Expr>,
        kind: Option<VarKind>,
        env: &'a Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<(), SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            self.check_depth(depth)?;
            match pattern {
                BindingPattern::Ident(name) => match kind {
                    Some(VarKind::Const) => EnvFrame::define_const(env, name.clone(), value),
                    Some(VarKind::Let) => EnvFrame::define(env, name.clone(), value),
                    Some(VarKind::Var) => EnvFrame::define_var(env, name.clone(), value, false),
                    None => EnvFrame::set(env, name, value),
                },
                BindingPattern::Target(target_expr) => match target_expr.as_ref() {
                    Expr::Ident(name) => EnvFrame::set(env, name, value),
                    Expr::Member {
                        object,
                        property,
                        optional: false,
                    } => {
                        let obj = self.eval_expr(object, Arc::clone(env), depth + 1).await?;
                        self.set_property_async(
                            &obj,
                            property,
                            value,
                            member_chain_depth(target_expr),
                            depth + 1,
                        )
                        .await
                    }
                    Expr::Index {
                        object,
                        index,
                        optional: false,
                    } => {
                        let obj = self.eval_expr(object, Arc::clone(env), depth + 1).await?;
                        let key = self.eval_expr(index, Arc::clone(env), depth + 1).await?;
                        self.set_index_async(
                            &obj,
                            &key,
                            value,
                            member_chain_depth(target_expr),
                            depth + 1,
                        )
                        .await
                    }
                    _ => Err(invalid_assignment_target()),
                },
                BindingPattern::Object(items) => {
                    if matches!(value, JsValue::Null | JsValue::Undefined) {
                        let named = source.map(source_text).unwrap_or_default();
                        let kind_str = value.to_js_string();
                        let first_key = items.iter().find_map(|item| match item {
                            ObjectPatternItem::Prop { key, .. } => Some(key.as_str()),
                            ObjectPatternItem::ComputedProp { .. } | ObjectPatternItem::Rest(_) => {
                                None
                            }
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
                    let mut excluded: Vec<Shared<String>> = Vec::new();
                    for item in items {
                        match item {
                            ObjectPatternItem::Prop {
                                key,
                                pattern: sub_pat,
                                default,
                            } => {
                                excluded.push(Shared::new(key.clone()));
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
                            ObjectPatternItem::ComputedProp {
                                key_expr,
                                pattern: sub_pat,
                                default,
                            } => {
                                let k = self
                                    .eval_expr(key_expr, Arc::clone(env), depth + 1)
                                    .await?
                                    .to_property_key();
                                excluded.push(k.clone());
                                let mut prop_val =
                                    self.get_property_async(&value, &k, depth + 1).await?;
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
                                    if !excluded.iter().any(|name| **name == k) {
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
                BindingPattern::Array(items) => {
                    let Some(mut iteration) =
                        self.pattern_items(value.clone(), items, depth + 1).await?
                    else {
                        return Err(not_destructurable(&value, source));
                    };
                    let mut is_done = false;
                    let bound = self
                        .bind_items(items, &mut iteration, &mut is_done, kind, env, depth + 1)
                        .await;
                    match bound {
                        // What the iterator itself failed with leaves it done.
                        bound if is_done => bound,
                        Ok(()) => self.close(&iteration, depth + 1).await,
                        Err(error) => Err(self.close_after(&iteration, error, depth + 1).await),
                    }
                }
            }
        })
    }

    /// How to go through a value for an array pattern. Of a text or of bytes,
    /// only as many as the pattern takes are read.
    async fn pattern_items(
        &self,
        value: JsValue,
        pattern: &[ArrayPatternItem],
        depth: usize,
    ) -> Result<Option<Iteration>, SandboxError> {
        let takes_all = pattern
            .iter()
            .any(|item| matches!(item, ArrayPatternItem::Rest(_)));
        let items = match &value {
            JsValue::String(text) if !takes_all => text
                .chars()
                .take(pattern.len())
                .map(|c| JsValue::string(c.to_string()))
                .collect(),
            JsValue::Bytes(bytes) if !takes_all => bytes
                .iter()
                .take(pattern.len())
                .map(|byte| JsValue::Number(f64::from(*byte)))
                .collect(),
            _ => return self.iteration(value, false, depth).await,
        };
        let items: Vec<JsValue> = items;
        Ok(Some(Iteration::List(items.into())))
    }

    /// Binds each item of an array pattern to the next one of `iteration`.
    async fn bind_items(
        &self,
        pattern: &[ArrayPatternItem],
        iteration: &mut Iteration,
        is_done: &mut bool,
        kind: Option<VarKind>,
        env: &Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<(), SandboxError> {
        for place in pattern {
            let (sub_pattern, default) = match place {
                ArrayPatternItem::Hole => {
                    self.next_unless_done(iteration, is_done, depth).await?;
                    continue;
                }
                ArrayPatternItem::Item { pattern, default } => (pattern, default),
                ArrayPatternItem::Rest(rest) => {
                    let mut items = Tracked::new(Vec::new());
                    while let Some(item) = self.next_unless_done(iteration, is_done, depth).await? {
                        items.edit(|items| items.push(item));
                        self.host.memory.check()?;
                    }
                    let items = JsValue::array(items.into_inner());
                    self.bind_pattern(rest, items, None, kind, env, depth)
                        .await?;
                    continue;
                }
            };
            let mut item = self
                .next_unless_done(iteration, is_done, depth)
                .await?
                .unwrap_or(JsValue::Undefined);
            if let (JsValue::Undefined, Some(default)) = (&item, default) {
                item = self.eval_expr(default, Arc::clone(env), depth).await?;
            }
            self.bind_pattern(sub_pattern, item, None, kind, env, depth)
                .await?;
        }
        Ok(())
    }

    async fn next_unless_done(
        &self,
        iteration: &mut Iteration,
        is_done: &mut bool,
        depth: usize,
    ) -> Result<Option<JsValue>, SandboxError> {
        if *is_done {
            return Ok(None);
        }
        // Whatever ends it, the iterator is not told of an end again.
        *is_done = true;
        let item = self.next_item(iteration, depth).await?;
        *is_done = item.is_none();
        Ok(item)
    }

    pub(super) async fn eval_class(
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

        let levels = JsClass::levels_with(super_class.as_ref())?;

        let constructor = def
            .constructor
            .as_ref()
            .map(|c| self.make_function(c, &env, super_class.clone()));

        let mut methods = Named::default();
        let mut getters = Named::default();
        let mut setters = Named::default();
        let static_obj = SharedCell::new_object(JsObjectData::new());
        let name = def.name.clone().unwrap_or_default();
        let mut charged = Charged::new(heap::block_of::<JsClass>());
        charged.add(heap::allocated(name.capacity()));

        for member in &def.members {
            let member_key = if let Some(key_expr) = &member.computed_key {
                self.eval_expr(key_expr, Arc::clone(&env), depth + 1)
                    .await?
                    .to_property_key()
                    .to_string()
            } else {
                member.name.clone()
            };
            let func = self.make_function(&member.func, &env, super_class.clone());
            if member.is_static {
                let (getter, setter) = match member.kind {
                    MemberKind::Method => {
                        static_obj.insert_non_enumerable(member_key, JsValue::Function(func));
                        continue;
                    }
                    MemberKind::Getter => (Some(func), None),
                    MemberKind::Setter => (None, Some(func)),
                };
                let accessor = AccessorPair { getter, setter };
                static_obj.lock().define_accessor(member_key, accessor);
            } else {
                match member.kind {
                    MemberKind::Method => {
                        methods.insert(&member_key, func);
                    }
                    MemberKind::Getter => {
                        getters.insert(&member_key, func);
                    }
                    MemberKind::Setter => {
                        setters.insert(&member_key, func);
                    }
                }
            }
        }

        let mut instance_fields = Vec::new();
        for field in &def.fields {
            if field.is_static {
                let field_key = if let Some(key_expr) = &field.computed_key {
                    self.eval_expr(key_expr, Arc::clone(&env), depth + 1)
                        .await?
                        .to_property_key()
                } else {
                    Shared::new(field.name.clone())
                };
                let val = match &field.init {
                    Some(init) => self.eval_expr(init, Arc::clone(&env), depth + 1).await?,
                    None => JsValue::Undefined,
                };
                define_field(&static_obj, field_key.to_string(), val);
            } else {
                instance_fields.push(Arc::clone(field));
            }
        }
        charged.add(heap::allocated(size_of_val(instance_fields.as_slice())));
        for named in [&methods, &getters, &setters] {
            charged.add(named.bytes());
        }

        let class = Arc::new(JsClass {
            name,
            super_class,
            constructor,
            methods,
            getters,
            setters,
            static_obj,
            instance_fields,
            closure: self.closure_over(&env),
            text: def.text.clone(),
            levels,
            charged,
        });

        for block in &def.static_blocks {
            let block_env = EnvFrame::function_child(Arc::clone(&env));
            EnvFrame::define(
                &block_env,
                "this".to_string(),
                JsValue::Class(Arc::clone(&class)),
            )?;
            if !class.name.is_empty() {
                EnvFrame::define(
                    &block_env,
                    class.name.clone(),
                    JsValue::Class(Arc::clone(&class)),
                )?;
            }
            self.hoist_scope_declarations(block, &block_env)?;
            if let ControlFlow::Throw(err) = self.exec_block(block, block_env, depth + 1).await? {
                return Err(self.throw_value(err));
            }
        }

        Ok(class)
    }
}

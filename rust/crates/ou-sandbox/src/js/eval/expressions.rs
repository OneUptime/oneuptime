//! Expression evaluation, operators, coercion, assignments, and in-place appends.

use super::*;

impl Evaluator {
    pub(super) fn eval_expr<'a>(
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
    pub(super) fn eval_chain<'a>(
        &'a self,
        expr: &'a Expr,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> ChainFuture<'a> {
        Box::pin(async move {
            self.check_depth(depth)?;
            self.host.check_budget(1)?;

            let value = match expr {
                Expr::Undefined => JsValue::Undefined,
                Expr::Null => JsValue::Null,
                Expr::Bool(b) => JsValue::Bool(*b),
                Expr::Number(n) => JsValue::Number(*n),
                Expr::BigInt(n) => JsValue::bigint(*n),
                Expr::String(s) => {
                    self.host.memory.ensure_room(s.len())?;
                    JsValue::string(s.clone())
                }
                Expr::RegExp { pattern, flags } => {
                    JsValue::RegExp(JsRegExp::compile_with_host(pattern, flags, &self.host)?)
                }
                Expr::Template(parts) => {
                    let mut out = Tracked::new(String::new());
                    for part in parts {
                        match part {
                            TemplatePart::Text(t) => out.edit(|out| out.push_str(t)),
                            TemplatePart::Expr(e) => {
                                let v = self.eval_expr(e, Arc::clone(&env), depth + 1).await?;
                                let s = self.to_string_async(&v, depth + 1).await?;
                                self.host.memory.ensure_room(s.len())?;
                                out.edit(|out| out.push_str(&s));
                            }
                        }
                        self.host.memory.check()?;
                    }
                    JsValue::string(out.into_inner())
                }
                Expr::TaggedTemplate {
                    tag,
                    raw,
                    cooked,
                    exprs,
                } => {
                    self.eval_tagged_template(tag, raw, cooked, exprs, env, depth)
                        .await?
                }
                Expr::NewTarget => {
                    EnvFrame::get(&env, "__new_target__").unwrap_or(JsValue::Undefined)
                }
                Expr::Yield { value, delegate } => {
                    let val = match value {
                        Some(expr) => self.eval_expr(expr, Arc::clone(&env), depth + 1).await?,
                        None => JsValue::Undefined,
                    };
                    if *delegate {
                        self.yield_each(val, depth + 1).await?
                    } else {
                        let sent = self.yield_value(val, depth + 1).await?;
                        self.received(sent, depth + 1).await?
                    }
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
                            ArrayItem::Hole => {
                                cell.edit(|d| d.items.push(JsValue::Undefined));
                            }
                            ArrayItem::Item(e) => {
                                let v = self.eval_expr(e, Arc::clone(&env), depth + 1).await?;
                                cell.edit(|d| d.items.push(v));
                            }
                            ArrayItem::Spread(e) => {
                                let v = self.eval_expr(e, Arc::clone(&env), depth + 1).await?;
                                let items = self
                                    .iterated_async(v, false, depth + 1)
                                    .await?
                                    .ok_or_else(|| not_iterable(e, false))?;
                                cell.edit(|d| d.items.extend(items.into_inner()));
                            }
                        }
                        self.host.memory.check()?;
                    }
                    JsValue::Array(cell)
                }
                Expr::Object(entries) => self.eval_object_literal(entries, env, depth).await?,
                Expr::Function(def) => {
                    let func = self.make_function(def, &env, None);
                    JsValue::Function(func)
                }
                Expr::NamedFunction(def) => JsValue::Function(self.make_named_function(def, &env)),
                Expr::Class(class_def) => {
                    let class = self
                        .eval_class(class_def, Arc::clone(&env), depth + 1)
                        .await?;
                    JsValue::Class(class)
                }
                Expr::Unary { op, expr } => self.eval_unary(*op, expr, env, depth).await?,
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
                    let (eval_args, _held) = self.eval_arg_list(args, env, depth + 1).await?;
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

    pub(super) async fn eval_tagged_template(
        &self,
        tag: &Expr,
        raw: &[String],
        cooked: &[String],
        exprs: &[Expr],
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        Ok({
            let cooked_arr: Vec<JsValue> =
                cooked.iter().map(|s| JsValue::string(s.clone())).collect();
            let raw_arr: Vec<JsValue> = raw.iter().map(|s| JsValue::string(s.clone())).collect();
            let extra = [("raw", JsValue::array(raw_arr))];
            let template_obj = JsValue::array_with_extra(cooked_arr, extra);
            let mut call_args = Vec::with_capacity(1 + exprs.len());
            call_args.push(template_obj);
            let _held = Charged::new(call_args.footprint());
            for e in exprs {
                call_args.push(self.eval_expr(e, Arc::clone(&env), depth + 1).await?);
            }
            match tag {
                Expr::Member {
                    object, property, ..
                } => {
                    let target = self
                        .eval_expr(object, Arc::clone(&env), depth + 1 + CALLEE_LEVELS)
                        .await?;
                    if let JsValue::Object(_) | JsValue::Class(_) = &target {
                        let func = self
                            .get_property_async(&target, property, depth + 1)
                            .await?;
                        self.call_value(
                            &func,
                            target,
                            call_args,
                            depth + 1,
                            Callee::Method(object, property),
                        )
                        .await?
                    } else {
                        self.call_method(object, target, property, call_args, depth + 1)
                            .await?
                    }
                }
                _ => {
                    let tag_fn = self
                        .eval_expr(tag, Arc::clone(&env), depth + 1 + CALLEE_LEVELS)
                        .await?;
                    self.call_value(
                        &tag_fn,
                        JsValue::Undefined,
                        call_args,
                        depth + 1,
                        Callee::Value(tag),
                    )
                    .await?
                }
            }
        })
    }

    pub(super) async fn eval_object_literal(
        &self,
        entries: &[ObjEntry],
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        Ok({
            let cell = SharedCell::new_object(JsObjectData::with_room_for(entries.len()));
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
                            .to_property_key();
                        let v = self
                            .eval_expr(val_expr, Arc::clone(&env), depth + 1)
                            .await?;
                        cell.insert(key.to_string(), v);
                    }
                    ObjEntry::Getter(key, def) | ObjEntry::Setter(key, def) => {
                        let key = match key {
                            PropertyKey::Named(name) => name.clone(),
                            PropertyKey::Computed(expr) => self
                                .eval_expr(expr, Arc::clone(&env), depth + 1)
                                .await?
                                .to_property_key()
                                .to_string(),
                        };
                        let func = Some(self.make_function(def, &env, None));
                        let (getter, setter) = match entry {
                            ObjEntry::Getter(..) => (func, None),
                            _ => (None, func),
                        };
                        cell.lock()
                            .define_accessor(key, AccessorPair { getter, setter });
                    }
                    ObjEntry::Spread(e) => {
                        let spread_entries: Vec<(String, JsValue)> =
                            match self.eval_expr(e, Arc::clone(&env), depth + 1).await? {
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
        })
    }

    pub(super) async fn eval_unary(
        &self,
        op: UnaryOp,
        expr: &Expr,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        Ok({
            if op == UnaryOp::TypeOf {
                if let Expr::Ident(name) = expr {
                    let val = EnvFrame::get(&env, name).unwrap_or(JsValue::Undefined);
                    return Ok(JsValue::string(val.type_of().to_string()));
                }
            }
            if op == UnaryOp::Delete {
                return self.eval_delete(expr, env, depth + 1).await;
            }
            let val = self.eval_expr(expr, env, depth + 1).await?;
            match op {
                UnaryOp::Not => JsValue::Bool(!val.is_truthy()),
                UnaryOp::Neg => match val {
                    JsValue::BigInt(b) => JsValue::bigint(b.wrapping_neg()),
                    _ => {
                        let prim = self.to_primitive_async(&val, true, depth + 1).await?;
                        JsValue::Number(-prim.to_number())
                    }
                },
                UnaryOp::Plus => match val {
                    JsValue::BigInt(_) => {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: Cannot convert a BigInt value to a number".to_string(),
                        ));
                    }
                    _ => {
                        let prim = self.to_primitive_async(&val, true, depth + 1).await?;
                        JsValue::Number(prim.to_number())
                    }
                },
                UnaryOp::BitNot => match val {
                    JsValue::BigInt(b) => JsValue::bigint(!**b),
                    _ => JsValue::Number(f64::from(!to_int32(&val))),
                },
                UnaryOp::TypeOf => JsValue::string(val.type_of().to_string()),
                UnaryOp::Void => JsValue::Undefined,
                UnaryOp::Delete => JsValue::Bool(true),
            }
        })
    }

    pub(super) async fn eval_delete(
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
                if let JsValue::Native(NativeHandle::Proxy(p)) = &obj {
                    let trap = self
                        .get_property_async(&p.handler, "deleteProperty", depth + 1)
                        .await?;
                    if trap.is_function() {
                        let res = self
                            .call_value(
                                &trap,
                                p.handler.clone(),
                                vec![p.target.clone(), JsValue::string(property.clone())],
                                depth + 1,
                                Callee::Callback(&trap),
                            )
                            .await?;
                        return Ok(JsValue::Bool(res.is_truthy()));
                    }
                    return Ok(JsValue::Bool(delete_property(&p.target, property)));
                }
                Ok(JsValue::Bool(delete_property(&obj, property)))
            }
            Expr::Index { object, index, .. } => {
                let obj = self.eval_expr(object, Arc::clone(&env), depth).await?;
                let idx = self.eval_expr(index, env, depth).await?;
                if let JsValue::Native(NativeHandle::Proxy(p)) = &obj {
                    let trap = self
                        .get_property_async(&p.handler, "deleteProperty", depth + 1)
                        .await?;
                    if trap.is_function() {
                        let res = self
                            .call_value(
                                &trap,
                                p.handler.clone(),
                                vec![p.target.clone(), idx.clone()],
                                depth + 1,
                                Callee::Callback(&trap),
                            )
                            .await?;
                        return Ok(JsValue::Bool(res.is_truthy()));
                    }
                    return Ok(JsValue::Bool(delete_property(
                        &p.target,
                        &idx.to_property_key(),
                    )));
                }
                if let JsValue::Array(cell) = &obj {
                    if let Some(i) = array_index(&idx) {
                        cell.edit(|d| {
                            if let Some(slot) = d.items.get_mut(i) {
                                *slot = JsValue::Undefined;
                            }
                        });
                        return Ok(JsValue::Bool(true));
                    }
                    let key = idx.to_property_key();
                    cell.edit(|d| {
                        d.remove_extra(&key);
                    });
                    return Ok(JsValue::Bool(true));
                }
                Ok(JsValue::Bool(delete_property(&obj, &idx.to_property_key())))
            }
            _ => {
                let _ = self.eval_expr(expr, env, depth).await?;
                Ok(JsValue::Bool(true))
            }
        }
    }

    pub(super) async fn eval_update(
        &self,
        target: &Expr,
        increment: bool,
        prefix: bool,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let delta = if increment { 1.0 } else { -1.0 };
        let delta_bi = if increment { 1i128 } else { -1i128 };
        match target {
            Expr::Ident(name) => {
                let cur = EnvFrame::get(&env, name).ok_or_else(|| not_defined(name))?;
                if let JsValue::BigInt(b) = cur {
                    let next = JsValue::bigint(b.wrapping_add(delta_bi));
                    EnvFrame::set(&env, name, next.clone())?;
                    return Ok(if prefix { next } else { JsValue::BigInt(b) });
                }
                let old = cur.to_number();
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
                let cur = self.get_property_async(&obj, property, depth).await?;
                if let JsValue::BigInt(b) = cur {
                    let next = JsValue::bigint(b.wrapping_add(delta_bi));
                    self.set_property_async(&obj, property, next.clone(), 1, depth)
                        .await?;
                    return Ok(if prefix { next } else { JsValue::BigInt(b) });
                }
                let old = cur.to_number();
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
                let cur = self.get_index_async(&obj, &key, depth).await?;
                if let JsValue::BigInt(b) = cur {
                    let next = JsValue::bigint(b.wrapping_add(delta_bi));
                    self.set_index_async(&obj, &key, next.clone(), 1, depth)
                        .await?;
                    return Ok(if prefix { next } else { JsValue::BigInt(b) });
                }
                let old = cur.to_number();
                let next = old + delta;
                self.set_index_async(&obj, &key, JsValue::Number(next), 1, depth)
                    .await?;
                Ok(JsValue::Number(if prefix { next } else { old }))
            }
            _ => Err(invalid_assignment_target()),
        }
    }

    /// Converts an object to a primitive value honoring `[Symbol.toPrimitive]`,
    /// custom `valueOf()`, and custom `toString()` (ECMA-262 `ToPrimitive`).
    pub(super) fn to_primitive_async<'a>(
        &'a self,
        val: &'a JsValue,
        prefer_number: bool,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            let JsValue::Object(cell) = val else {
                return Ok(val.clone());
            };
            self.check_depth(depth)?;
            // Check `[Symbol.toPrimitive]` first.
            let to_prim_key = JsSymbol::well_known_key("toPrimitive");
            if has_property_in_chain(cell, &to_prim_key) {
                let method = self
                    .get_property_async(val, &to_prim_key, depth + 1)
                    .await?;
                if method.is_function() {
                    let hint = if prefer_number { "number" } else { "default" };
                    let res = self
                        .call_value(
                            &method,
                            val.clone(),
                            vec![JsValue::string(hint)],
                            depth + 1,
                            Callee::Callback(&method),
                        )
                        .await?;
                    if !res.is_object() {
                        return Ok(res);
                    }
                    return Err(SandboxError::RuntimeError(
                        "TypeError: Cannot convert object to primitive value".to_string(),
                    ));
                }
            }
            let order = if prefer_number {
                ["valueOf", "toString"]
            } else {
                ["toString", "valueOf"]
            };
            for method_name in order {
                if has_property_in_chain(cell, method_name) {
                    let method = self.get_property_async(val, method_name, depth + 1).await?;
                    if method.is_function() {
                        let res = self
                            .call_value(
                                &method,
                                val.clone(),
                                Vec::new(),
                                depth + 1,
                                Callee::Callback(&method),
                            )
                            .await?;
                        if !res.is_object() {
                            return Ok(res);
                        }
                    }
                }
            }
            Ok(val.clone())
        })
    }

    /// Converts `val` to a JS string honoring custom `toString()` / `[Symbol.toPrimitive]`.
    pub(super) fn to_string_async<'a>(
        &'a self,
        val: &'a JsValue,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<String, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            if let JsValue::Object(cell) = val {
                if self.check_depth(depth).is_ok() {
                    let to_prim_key = JsSymbol::well_known_key("toPrimitive");
                    if has_property_in_chain(cell, &to_prim_key) {
                        let method = self
                            .get_property_async(val, &to_prim_key, depth + 1)
                            .await?;
                        if method.is_function() {
                            let res = self
                                .call_value(
                                    &method,
                                    val.clone(),
                                    vec![JsValue::string("string")],
                                    depth + 1,
                                    Callee::Callback(&method),
                                )
                                .await?;
                            return Ok(res.to_js_string());
                        }
                    }
                    if has_property_in_chain(cell, "toString") {
                        let method = self.get_property_async(val, "toString", depth + 1).await?;
                        if method.is_function() {
                            let res = self
                                .call_value(
                                    &method,
                                    val.clone(),
                                    Vec::new(),
                                    depth + 1,
                                    Callee::Callback(&method),
                                )
                                .await?;
                            if !res.is_object() {
                                return Ok(res.to_js_string());
                            }
                        }
                    }
                    if has_property_in_chain(cell, "valueOf") {
                        let method = self.get_property_async(val, "valueOf", depth + 1).await?;
                        if method.is_function() {
                            let res = self
                                .call_value(
                                    &method,
                                    val.clone(),
                                    Vec::new(),
                                    depth + 1,
                                    Callee::Callback(&method),
                                )
                                .await?;
                            if !res.is_object() {
                                return Ok(res.to_js_string());
                            }
                        }
                    }
                }
            }
            Ok(val.to_js_string())
        })
    }

    pub(super) async fn eval_binary(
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
        self.apply_binary_op_async(op, &left, &right, depth).await
    }

    pub(super) async fn apply_binary_op_async(
        &self,
        op: BinOp,
        left: &JsValue,
        right: &JsValue,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        if op == BinOp::In {
            if let JsValue::Native(NativeHandle::Proxy(p)) = right {
                let trap = self
                    .get_property_async(&p.handler, "has", depth + 1)
                    .await?;
                if trap.is_function() {
                    let res = self
                        .call_value(
                            &trap,
                            p.handler.clone(),
                            vec![p.target.clone(), left.clone()],
                            depth + 1,
                            Callee::Callback(&trap),
                        )
                        .await?;
                    return Ok(JsValue::Bool(res.is_truthy()));
                }
                return self.apply_binary_op(op, left, &p.target);
            }
        }
        if matches!(
            op,
            BinOp::Add
                | BinOp::Sub
                | BinOp::Mul
                | BinOp::Div
                | BinOp::Mod
                | BinOp::Pow
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::LooseEq
                | BinOp::LooseNe
        ) && (matches!(left, JsValue::Object(_)) || matches!(right, JsValue::Object(_)))
        {
            if matches!(op, BinOp::LooseEq | BinOp::LooseNe)
                && matches!(left, JsValue::Object(_))
                && matches!(right, JsValue::Object(_))
            {
                return self.apply_binary_op(op, left, right);
            }
            let prefer_num = op != BinOp::Add;
            let l_prim = if matches!(left, JsValue::Object(_)) {
                self.to_primitive_async(left, prefer_num, depth + 1).await?
            } else {
                left.clone()
            };
            let r_prim = if matches!(right, JsValue::Object(_)) {
                self.to_primitive_async(right, prefer_num, depth + 1)
                    .await?
            } else {
                right.clone()
            };
            return self.apply_binary_op(op, &l_prim, &r_prim);
        }
        self.apply_binary_op(op, left, right)
    }

    pub(super) fn apply_binary_op(
        &self,
        op: BinOp,
        left: &JsValue,
        right: &JsValue,
    ) -> Result<JsValue, SandboxError> {
        // BigInt arithmetic / bitwise / comparison operations
        if matches!(left, JsValue::BigInt(_)) || matches!(right, JsValue::BigInt(_)) {
            match op {
                BinOp::StrictEq => return Ok(JsValue::Bool(left.strict_eq(right))),
                BinOp::StrictNe => return Ok(JsValue::Bool(!left.strict_eq(right))),
                BinOp::LooseEq => return Ok(JsValue::Bool(left.loose_eq(right))),
                BinOp::LooseNe => return Ok(JsValue::Bool(!left.loose_eq(right))),
                BinOp::Add
                    if matches!(left, JsValue::String(_))
                        || matches!(right, JsValue::String(_)) => {}
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let cmp = match (left, right) {
                        (JsValue::BigInt(a), JsValue::BigInt(b)) => Some((***a).cmp(b)),
                        (JsValue::BigInt(a), JsValue::Number(b)) if !b.is_nan() => {
                            (***a as f64).partial_cmp(b)
                        }
                        (JsValue::Number(a), JsValue::BigInt(b)) if !a.is_nan() => {
                            a.partial_cmp(&(***b as f64))
                        }
                        _ => None,
                    };
                    return Ok(JsValue::Bool(matches!(
                        (op, cmp),
                        (BinOp::Lt, Some(Ordering::Less))
                            | (BinOp::Le, Some(Ordering::Less | Ordering::Equal))
                            | (BinOp::Gt, Some(Ordering::Greater))
                            | (BinOp::Ge, Some(Ordering::Greater | Ordering::Equal))
                    )));
                }
                BinOp::Add
                | BinOp::Sub
                | BinOp::Mul
                | BinOp::Div
                | BinOp::Mod
                | BinOp::Pow
                | BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor
                | BinOp::Shl
                | BinOp::Shr
                | BinOp::Ushr => {
                    let (JsValue::BigInt(a), JsValue::BigInt(b)) = (left, right) else {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: Cannot mix BigInt and other types, use explicit conversions"
                                .to_string(),
                        ));
                    };
                    let (a, b) = (&**a, &**b);
                    let res = match op {
                        BinOp::Add => a.wrapping_add(**b),
                        BinOp::Sub => a.wrapping_sub(**b),
                        BinOp::Mul => a.wrapping_mul(**b),
                        BinOp::Div => {
                            if **b == 0 {
                                return Err(SandboxError::RuntimeError(
                                    "RangeError: Division by zero".to_string(),
                                ));
                            }
                            a.wrapping_div(**b)
                        }
                        BinOp::Mod => {
                            if **b == 0 {
                                return Err(SandboxError::RuntimeError(
                                    "RangeError: Division by zero".to_string(),
                                ));
                            }
                            a.wrapping_rem(**b)
                        }
                        BinOp::Pow => {
                            if **b < 0 {
                                return Err(SandboxError::RuntimeError(
                                    "RangeError: Exponent must be positive".to_string(),
                                ));
                            }
                            a.wrapping_pow(**b as u32)
                        }
                        BinOp::BitAnd => **a & **b,
                        BinOp::BitOr => **a | **b,
                        BinOp::BitXor => **a ^ **b,
                        BinOp::Shl => a.wrapping_shl(**b as u32),
                        BinOp::Shr => a.wrapping_shr(**b as u32),
                        BinOp::Ushr => {
                            return Err(SandboxError::RuntimeError(
                                "TypeError: BigInts have no unsigned right shift, use >> instead"
                                    .to_string(),
                            ));
                        }
                        _ => 0,
                    };
                    return Ok(JsValue::bigint(res));
                }
                _ => {}
            }
        }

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
                let name = left.to_property_key();
                let key = name.as_str();
                JsValue::Bool(match right {
                    JsValue::Object(cell) => has_property_in_chain(cell, key),
                    JsValue::Array(cell) => {
                        key == "length"
                            || array_index(left).is_some_and(|index| index < cell.len())
                            || cell
                                .lock()
                                .extra
                                .as_ref()
                                .is_some_and(|extra| extra.contains(key))
                    }
                    JsValue::Native(NativeHandle::TypedArray(ta)) => {
                        key == "length" || array_index(left).is_some_and(|i| i < ta.length)
                    }
                    JsValue::Native(NativeHandle::GlobalThis(weak)) => weak
                        .upgrade()
                        .is_some_and(|env| key != "this" && env.lock().vars.contains(key)),
                    JsValue::Class(class) => class.static_obj.contains_key(key),
                    JsValue::Function(f) => {
                        key == "name"
                            || key == "length"
                            || f.props_if_init().is_some_and(|p| p.contains_key(key))
                    }
                    JsValue::RegExp(_)
                    | JsValue::Promise(_)
                    | JsValue::Native(_)
                    | JsValue::Bytes(_) => false,
                    primitive => {
                        return Err(SandboxError::RuntimeError(format!(
                            "TypeError: Cannot use 'in' operator to search for '{}' in {}",
                            written_key(&left.to_js_string()),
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

    pub(super) async fn eval_assign(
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
                if EnvFrame::is_const(&env, name) {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: Assignment to constant variable.".to_string(),
                    ));
                }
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
                            let name = key.shared_text();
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

    pub(super) fn append_var_in_place(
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

    pub(super) fn append_object_prop_in_place(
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

    pub(super) fn append_array_item_in_place(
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

    pub(super) async fn compute_assigned(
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
                self.apply_binary_op_async(BinOp::Add, &current, &rhs, depth)
                    .await
            }
            AssignOp::SubAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op_async(BinOp::Sub, &current, &rhs, depth)
                    .await
            }
            AssignOp::MulAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op_async(BinOp::Mul, &current, &rhs, depth)
                    .await
            }
            AssignOp::DivAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op_async(BinOp::Div, &current, &rhs, depth)
                    .await
            }
            AssignOp::ModAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op_async(BinOp::Mod, &current, &rhs, depth)
                    .await
            }
            AssignOp::PowAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op_async(BinOp::Pow, &current, &rhs, depth)
                    .await
            }
            AssignOp::BitAndAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op_async(BinOp::BitAnd, &current, &rhs, depth)
                    .await
            }
            AssignOp::BitOrAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op_async(BinOp::BitOr, &current, &rhs, depth)
                    .await
            }
            AssignOp::BitXorAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op_async(BinOp::BitXor, &current, &rhs, depth)
                    .await
            }
            AssignOp::ShlAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op_async(BinOp::Shl, &current, &rhs, depth)
                    .await
            }
            AssignOp::ShrAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op_async(BinOp::Shr, &current, &rhs, depth)
                    .await
            }
            AssignOp::UshrAssign => {
                let rhs = self.eval_expr(value_expr, env, depth).await?;
                self.apply_binary_op_async(BinOp::Ushr, &current, &rhs, depth)
                    .await
            }
        }
    }
}

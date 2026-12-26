//! Function/method call dispatch, constructors, class instantiation, and primitive methods.

use super::event_loop::TimerAction;
use super::*;

/// A SyntaxError in a text that a running script makes code of, which it can catch.
fn thrown(error: SandboxError) -> SandboxError {
    match error {
        SandboxError::SyntaxError(message) => {
            SandboxError::RuntimeError(format!("SyntaxError: {message}"))
        }
        other => other,
    }
}

impl Evaluator {
    /// The arguments of a call, and what they count for until it ends: a built-in has them while
    /// it runs the script's functions.
    pub(super) async fn eval_arg_list(
        &self,
        items: &[ArrayItem],
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<(Vec<JsValue>, Charged), SandboxError> {
        let mut out = Tracked::new(Vec::with_capacity(items.len()));
        for item in items {
            match item {
                ArrayItem::Hole => out.edit(|out| out.push(JsValue::Undefined)),
                ArrayItem::Item(e) => {
                    let item = self.eval_expr(e, Arc::clone(&env), depth).await?;
                    out.edit(|out| out.push(item));
                }
                ArrayItem::Spread(e) => {
                    let v = self.eval_expr(e, Arc::clone(&env), depth).await?;
                    let items = self
                        .iterated_async(v, false, depth)
                        .await?
                        .ok_or_else(spread_not_iterable)?;
                    out.edit(|out| out.extend(items.into_inner()));
                }
            }
        }
        let held = Charged::new(out.footprint());
        Ok((out.into_inner(), held))
    }

    pub(super) async fn eval_call(
        &self,
        callee: &Expr,
        arg_exprs: &[ArrayItem],
        optional: bool,
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<(JsValue, bool), SandboxError> {
        // `super(...args)` inside a derived class constructor
        if matches!(callee, Expr::Super) {
            let (args, _held) = self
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
                    let new_target = EnvFrame::get(&env, "__new_target__");
                    self.run_class_constructor(
                        &parent,
                        this_val.clone(),
                        args,
                        new_target,
                        depth + 1,
                    )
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
                        if let Some(JsValue::Object(opt)) = args.get(1) {
                            if let Some(cause) = opt.get("cause") {
                                cell.insert_non_enumerable("cause".to_string(), cause);
                            }
                        }
                    }
                }
                _ => {}
            }
            // ECMA-262: initialize derived class instance fields IMMEDIATELY after `super(...)`
            // so subclass fields override parent fields and are visible to the rest of the constructor.
            if let Some(JsValue::Class(derived)) = EnvFrame::get(&env, "__current_class__") {
                self.init_instance_fields(&derived, &this_val, depth + 1)
                    .await?;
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
                let (args, _held) = self.eval_arg_list(arg_exprs, env, depth).await?;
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

            let (target, short) = self
                .eval_chain(object, Arc::clone(&env), depth + CALLEE_LEVELS)
                .await?;
            if short || (*mem_opt && matches!(target, JsValue::Null | JsValue::Undefined)) {
                return Ok((JsValue::Undefined, true));
            }
            if matches!(target, JsValue::Null | JsValue::Undefined) {
                return Err(SandboxError::RuntimeError(format!(
                    "TypeError: Cannot read properties of {} (reading '{}')",
                    target.to_js_string(),
                    written_key(property)
                )));
            }
            // For arrays with custom function properties (e.g. `arr.customFn()`), or objects/classes/proxies:
            if let JsValue::Native(NativeHandle::Proxy(_)) = &target {
                let prop_val = self.get_property_async(&target, property, depth).await?;
                if optional && matches!(prop_val, JsValue::Null | JsValue::Undefined) {
                    return Ok((JsValue::Undefined, true));
                }
                let (args, _held) = self.eval_arg_list(arg_exprs, env, depth).await?;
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
            if let JsValue::Function(f) = &target {
                if let Some(prop_val) = f.props_if_init().and_then(|bag| bag.get(property)) {
                    if optional && matches!(prop_val, JsValue::Null | JsValue::Undefined) {
                        return Ok((JsValue::Undefined, true));
                    }
                    let (args, _held) = self.eval_arg_list(arg_exprs, env, depth).await?;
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
            }
            if let JsValue::Array(cell) = &target {
                let extra_prop = cell.lock().get_extra(property).cloned();
                if let Some(prop_val) = extra_prop {
                    if optional && matches!(prop_val, JsValue::Null | JsValue::Undefined) {
                        return Ok((JsValue::Undefined, true));
                    }
                    let (args, _held) = self.eval_arg_list(arg_exprs, env, depth).await?;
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
            }
            // For objects and classes, resolve the callable property BEFORE evaluating args
            // (matching V8 evaluation order and `o.f?.()` short-circuiting).
            if matches!(target, JsValue::Object(_) | JsValue::Class(_))
                || private_name(property).is_some()
            {
                let prop_val = self.get_property_async(&target, property, depth).await?;
                if optional && matches!(prop_val, JsValue::Null | JsValue::Undefined) {
                    return Ok((JsValue::Undefined, true));
                }
                let (args, _held) = self.eval_arg_list(arg_exprs, env, depth).await?;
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
            let (args, _held) = self.eval_arg_list(arg_exprs, env, depth).await?;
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
            let (target, short) = self
                .eval_chain(object, Arc::clone(&env), depth + CALLEE_LEVELS)
                .await?;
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
            let mut key_str = key.to_property_key();
            if let Some(method) = method_of_symbol(&target, &key_str) {
                key_str = Shared::new(method.to_string());
            }
            // For arrays indexed by number (e.g. `arr[0]()`), fetch element and call directly.
            if let JsValue::Array(_) = &target {
                if array_index(&key).is_some() {
                    let elem = self.get_index_async(&target, &key, depth).await?;
                    if optional && matches!(elem, JsValue::Null | JsValue::Undefined) {
                        return Ok((JsValue::Undefined, true));
                    }
                    let (args, _held) = self.eval_arg_list(arg_exprs, env, depth).await?;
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
                let (args, _held) = self.eval_arg_list(arg_exprs, env, depth).await?;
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
            let (args, _held) = self.eval_arg_list(arg_exprs, env, depth).await?;
            let res = self
                .call_method_with_callee(target, &key_str, args, depth, Callee::Value(callee))
                .await?;
            return Ok((res, false));
        }

        let (func_val, short) = self
            .eval_chain(callee, Arc::clone(&env), depth + CALLEE_LEVELS)
            .await?;
        if short || (optional && matches!(func_val, JsValue::Null | JsValue::Undefined)) {
            return Ok((JsValue::Undefined, true));
        }
        let (args, _held) = self.eval_arg_list(arg_exprs, env, depth).await?;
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

    pub(super) fn try_call_object_proto(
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
                let key = args
                    .first()
                    .unwrap_or(&JsValue::Undefined)
                    .to_property_key();
                Some(JsValue::Bool(cell.contains_key(&key)))
            }
            "propertyIsEnumerable" => {
                let key = args
                    .first()
                    .unwrap_or(&JsValue::Undefined)
                    .to_property_key();
                Some(JsValue::Bool(
                    cell.lock().is_enumerable(&key).unwrap_or(false),
                ))
            }
            "isPrototypeOf" => {
                let other = args.first().unwrap_or(&JsValue::Undefined);
                let is_proto = match other {
                    JsValue::Object(other_cell) => other_cell.inherits_from(cell),
                    _ => false,
                };
                Some(JsValue::Bool(is_proto))
            }
            "toString" => Some(JsValue::string(object_to_string_tag(target))),
            "valueOf" => Some(target.clone()),
            _ => None,
        })
    }

    pub(super) fn call_value<'a>(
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
                JsValue::Native(NativeHandle::SymbolNs) => {
                    let desc = match args.first() {
                        None | Some(JsValue::Undefined) => None,
                        Some(v) => Some(self.to_string_async(v, depth + 1).await?),
                    };
                    Ok(JsValue::Symbol(JsSymbol::new(desc)))
                }
                JsValue::Native(NativeHandle::BigIntNs) => {
                    let v = args.first().unwrap_or(&JsValue::Undefined);
                    parse_bigint_arg(v).map(JsValue::bigint)
                }
                JsValue::Native(NativeHandle::Proxy(p)) => {
                    let trap = self
                        .get_property_async(&p.handler, "apply", depth + 1)
                        .await?;
                    if trap.is_function() {
                        return self
                            .call_value(
                                &trap,
                                p.handler.clone(),
                                vec![p.target.clone(), this_val, JsValue::array(args)],
                                depth + 1,
                                Callee::Callback(&trap),
                            )
                            .await;
                    }
                    self.call_value(&p.target, this_val, args, depth + 1, callee)
                        .await
                }
                JsValue::Native(NativeHandle::PromiseResolve(resolver)) => {
                    let value = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    if let Some(promise) = resolver.first_use() {
                        self.resolve(promise, value, depth + 1).await?;
                    }
                    Ok(JsValue::Undefined)
                }
                JsValue::Native(NativeHandle::PromiseReject(resolver)) => {
                    let reason = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    if let Some(promise) = resolver.first_use() {
                        self.settle(promise, Err(Rejection::new(reason)));
                    }
                    Ok(JsValue::Undefined)
                }
                JsValue::Native(NativeHandle::PromiseNs) => Err(SandboxError::RuntimeError(
                    "TypeError: Promise constructor cannot be invoked without 'new'".to_string(),
                )),
                JsValue::Native(NativeHandle::BuiltinFn(name)) => {
                    self.call_builtin_fn(*name, args, depth).await
                }
                JsValue::Native(NativeHandle::NativeMethod(pair)) => {
                    let (receiver, method, _) = pair.as_ref();
                    self.call_native_method(receiver, method, args, depth, callee)
                        .await
                }
                JsValue::Native(NativeHandle::ValueMethod(pair)) => {
                    let (receiver, method, _) = pair.as_ref();
                    let effective_receiver = match receiver {
                        JsValue::Native(NativeHandle::Prototype(_)) => this_val,
                        _ if !matches!(this_val, JsValue::Undefined) => this_val,
                        other => other.clone(),
                    };
                    self.call_value_method_dispatch(effective_receiver, method, args, depth, callee)
                        .await
                }
                _ => Err(callee.not_a_function()),
            }
        })
    }

    pub(super) fn construct_array(&self, args: Vec<JsValue>) -> Result<JsValue, SandboxError> {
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

    pub(super) fn construct_regexp(&self, args: Vec<JsValue>) -> Result<JsValue, SandboxError> {
        let (pattern, flags) = match (args.first(), args.get(1)) {
            (Some(JsValue::RegExp(re)), None | Some(JsValue::Undefined)) => {
                (re.source.to_string(), re.flags.clone())
            }
            (Some(JsValue::RegExp(re)), Some(f)) => (re.source.to_string(), f.to_js_string()),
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
        let re = JsRegExp::compile_with_host(&pattern, &flags, &self.host);
        Ok(JsValue::RegExp(re.map_err(thrown)?))
    }

    pub(super) fn construct_function(&self, args: Vec<JsValue>) -> Result<JsValue, SandboxError> {
        const NAME: &str = "anonymous";
        let mut text = format!("function {NAME}");
        let params_start = text.len();
        text.push('(');
        let (body, params) = match args.split_last() {
            Some((body, params)) => (Some(body), params),
            None => (None, args.as_slice()),
        };
        for (index, param) in params.iter().enumerate() {
            if index > 0 {
                text.push(',');
            }
            self.push_text_of(&mut text, param)?;
        }
        text.push_str("\n)");
        let params = params_start..text.len();
        text.push_str(" {");
        let body_start = text.len();
        text.push('\n');
        if let Some(body) = body {
            self.push_text_of(&mut text, body)?;
        }
        text.push('\n');
        let body = body_start..text.len();
        text.push('}');
        let code = parse_function(&Source::new(text), params, body).map_err(thrown)?;
        let root_env = self
            .root_env
            .lock()
            .as_ref()
            .and_then(Weak::upgrade)
            .unwrap_or_else(EnvFrame::root);
        let func = Arc::new(JsFunction {
            name: Some(NAME.to_string()),
            me: None,
            bound_from: None,
            code: Arc::new(code),
            closure: self.closure_over(&root_env),
            is_arrow: false,
            is_async: false,
            is_generator: false,
            bound_this: None,
            bound_args: Vec::new(),
            super_class: None,
            prototype_obj: Some(SharedCell::new_object(JsObjectData::new())),
            props: OnceLock::new(),
            charged: JsFunction::charge(NAME.len()),
        });
        Ok(JsValue::Function(func))
    }

    pub(super) async fn eval_new(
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
            JsValue::Native(NativeHandle::DateNs) => Ok(JsValue::date(match args.as_slice() {
                [] => Utc::now().timestamp_millis() as f64,
                [JsValue::Native(NativeHandle::Date(time))] => *time.lock(),
                [value @ (JsValue::Number(_)
                | JsValue::Bool(_)
                | JsValue::Null
                | JsValue::Undefined)] => date::time_clip(value.to_number()),
                [value] => date::parse(&value.to_js_string()),
                numbers => date::from_components(
                    &numbers.iter().map(JsValue::to_number).collect::<Vec<_>>(),
                ),
            })),
            JsValue::Native(
                handle @ (NativeHandle::MapNs
                | NativeHandle::SetNs
                | NativeHandle::WeakMapNs
                | NativeHandle::WeakSetNs
                | NativeHandle::ArrayBufferNs
                | NativeHandle::TypedArrayNs(_)
                | NativeHandle::DataViewNs),
            ) => {
                self.construct_collection_or_buffer(handle, args, depth)
                    .await
            }
            JsValue::Native(
                handle @ (NativeHandle::ProxyNs | NativeHandle::Proxy(_) | NativeHandle::PromiseNs),
            ) => {
                self.construct_proxy_or_promise(callee_expr, handle, args, depth)
                    .await
            }
            JsValue::Native(handle @ NativeHandle::NativeMethod(_))
                if matches!(
                    &handle,
                    NativeHandle::NativeMethod(pair) if matches!(pair.0, NativeHandle::IntlNs)
                ) =>
            {
                self.construct_proxy_or_promise(callee_expr, handle, args, depth)
                    .await
            }
            JsValue::Native(NativeHandle::UrlNs) => self.construct_url(&args),
            JsValue::Native(NativeHandle::UrlSearchParamsNs) => {
                self.construct_url_search_params(&args)
            }
            JsValue::Native(NativeHandle::TextEncoderNs) => Ok(construct_text_encoder()),
            JsValue::Native(NativeHandle::TextDecoderNs) => Ok(construct_text_decoder(&args)),
            JsValue::Native(NativeHandle::ArrayNs) => self.construct_array(args),
            JsValue::Native(NativeHandle::ObjectNs) => Ok(match args.into_iter().next() {
                None | Some(JsValue::Undefined | JsValue::Null) => JsValue::empty_object(),
                Some(v) => v,
            }),
            JsValue::Native(NativeHandle::RegExpNs) => self.construct_regexp(args),
            JsValue::Native(NativeHandle::FunctionNs) => self.construct_function(args),
            JsValue::Class(class) => {
                let mut data = JsObjectData::with_proto(ObjectProto::Class(Arc::clone(&class)));
                if let Some(err_name) = class.inherited_error_name() {
                    data.insert_non_enumerable("name".to_string(), JsValue::string(err_name));
                    data.insert_non_enumerable("message".to_string(), JsValue::string(""));
                    data.insert_non_enumerable("stack".to_string(), JsValue::string(err_name));
                }
                let instance = JsValue::object_data(data);
                let result = self
                    .run_class_constructor(
                        &class,
                        instance.clone(),
                        args,
                        Some(JsValue::Class(Arc::clone(&class))),
                        depth + 1,
                    )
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
                    .call_user_fn_with_meta(
                        &func,
                        instance.clone(),
                        args,
                        Some(JsValue::Function(Arc::clone(&func))),
                        None,
                        depth + 1,
                    )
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

    pub(super) async fn construct_collection_or_buffer(
        &self,
        handle: NativeHandle,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        match JsValue::Native(handle) {
            JsValue::Native(NativeHandle::MapNs) => self.construct_map(false, args, depth).await,
            JsValue::Native(NativeHandle::WeakMapNs) => self.construct_map(true, args, depth).await,
            JsValue::Native(NativeHandle::SetNs) => self.construct_set(false, args, depth).await,
            JsValue::Native(NativeHandle::WeakSetNs) => self.construct_set(true, args, depth).await,
            JsValue::Native(NativeHandle::ArrayBufferNs) => {
                let len = args.first().map_or(0.0, JsValue::to_number);
                if !len.is_finite() || len < 0.0 || len > 128.0 * 1024.0 * 1024.0 {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Invalid array buffer length".to_string(),
                    ));
                }
                let byte_len = len.trunc() as usize;
                let buf = self.alloc_zeroed_array_buffer(byte_len)?;
                Ok(JsValue::Native(NativeHandle::ArrayBuffer(buf)))
            }
            JsValue::Native(NativeHandle::TypedArrayNs(kind)) => {
                self.construct_typed_array(kind, args, depth).await
            }
            JsValue::Native(NativeHandle::DataViewNs) => {
                let Some(JsValue::Native(NativeHandle::ArrayBuffer(buf))) = args.first() else {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: First argument to DataView constructor must be an ArrayBuffer"
                            .to_string(),
                    ));
                };
                let total = buf.lock().len();
                let byte_offset = args
                    .get(1)
                    .map_or(0, |v| v.to_number().max(0.0).trunc() as usize);
                if byte_offset > total {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Start offset is outside the bounds of the buffer".to_string(),
                    ));
                }
                let byte_length = match args.get(2) {
                    None | Some(JsValue::Undefined) => total - byte_offset,
                    Some(v) => v.to_number().max(0.0).trunc() as usize,
                };
                if byte_offset.saturating_add(byte_length) > total {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Invalid DataView length".to_string(),
                    ));
                }
                Ok(JsValue::Native(NativeHandle::DataView(Counted::shared(
                    DataViewData {
                        buffer: Arc::clone(buf),
                        byte_offset,
                        byte_length,
                    },
                ))))
            }
            _ => Err(SandboxError::RuntimeError(
                "TypeError: constructor mismatch".to_string(),
            )),
        }
    }

    pub(super) async fn construct_proxy_or_promise(
        &self,
        callee_expr: &Expr,
        handle: NativeHandle,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        match JsValue::Native(handle) {
            JsValue::Native(NativeHandle::ProxyNs) => native_runtime::new_proxy(args),
            JsValue::Native(NativeHandle::Proxy(p)) => {
                let trap = self
                    .get_property_async(&p.handler, "construct", depth + 1)
                    .await?;
                if trap.is_function() {
                    return self
                        .call_value(
                            &trap,
                            p.handler.clone(),
                            vec![
                                p.target.clone(),
                                JsValue::array(args),
                                JsValue::Native(NativeHandle::Proxy(p)),
                            ],
                            depth + 1,
                            Callee::Callback(&trap),
                        )
                        .await;
                }
                Box::pin(self.eval_new(callee_expr, p.target.clone(), args, depth + 1)).await
            }
            JsValue::Native(NativeHandle::NativeMethod(pair))
                if matches!(pair.0, NativeHandle::IntlNs) =>
            {
                self.construct_intl(&pair.1, &args)
            }
            JsValue::Native(NativeHandle::PromiseNs) => {
                let executor = args.into_iter().next().unwrap_or(JsValue::Undefined);
                self.construct_promise(executor, depth + 1).await
            }
            _ => Err(SandboxError::RuntimeError(
                "TypeError: constructor mismatch".to_string(),
            )),
        }
    }

    pub(super) fn run_class_constructor<'a>(
        &'a self,
        class: &'a Arc<JsClass>,
        instance: JsValue,
        args: Vec<JsValue>,
        new_target: Option<JsValue>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            self.check_depth(depth)?;
            if class.super_class.is_none() {
                self.init_instance_fields(class, &instance, depth + 1)
                    .await?;
            }
            let result = match &class.constructor {
                Some(ctor) => {
                    // For derived classes, `super(...)` triggers `init_instance_fields` immediately
                    // after parent construction via `__current_class__`.
                    let derived_marker = class.super_class.is_some().then(|| Arc::clone(class));
                    self.call_user_fn_with_meta(
                        ctor,
                        instance.clone(),
                        args,
                        new_target,
                        derived_marker,
                        depth + 1,
                    )
                    .await?
                }
                None => {
                    match &class.super_class {
                        Some(SuperClass::User(parent)) => {
                            let _ = self
                                .run_class_constructor(
                                    parent,
                                    instance.clone(),
                                    args,
                                    new_target,
                                    depth + 1,
                                )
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
                                if let Some(JsValue::Object(opt)) = args.get(1) {
                                    if let Some(cause) = opt.get("cause") {
                                        cell.insert_non_enumerable("cause".to_string(), cause);
                                    }
                                }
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

    pub(super) async fn init_instance_fields(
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
            let field_name = if let Some(key_expr) = &field.computed_key {
                self.eval_expr(key_expr, Arc::clone(&field_env), depth + 1)
                    .await?
                    .to_property_key()
            } else {
                Shared::new(field.name.clone())
            };
            let val = match &field.init {
                Some(expr) => {
                    self.eval_expr(expr, Arc::clone(&field_env), depth + 1)
                        .await?
                }
                None => JsValue::Undefined,
            };
            if let JsValue::Object(cell) = instance {
                check_nesting_at(&val, 1)?;
                define_field(cell, field_name.to_string(), val);
                self.host.memory.check()?;
            } else {
                self.set_property_async(instance, &field_name, val, 1, depth + 1)
                    .await?;
            }
        }
        Ok(())
    }

    pub(super) fn call_user_fn<'a>(
        &'a self,
        func: &'a JsFunction,
        this_val: JsValue,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        self.call_user_fn_with_meta(func, this_val, args, None, None, depth)
    }

    pub(super) fn call_user_fn_with_meta<'a>(
        &'a self,
        func: &'a JsFunction,
        this_val: JsValue,
        args: Vec<JsValue>,
        new_target: Option<JsValue>,
        current_class: Option<Arc<JsClass>>,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            self.check_depth(depth)?;
            let scope = EnvFrame::function_child(Arc::clone(&func.closure));
            let bound = self
                .bind_call(
                    func,
                    &scope,
                    this_val,
                    args,
                    new_target,
                    current_class,
                    depth,
                )
                .await;
            if func.is_async && !func.is_generator {
                let promise = JsPromise::pending();
                match bound {
                    Ok(()) => {
                        self.start_async(func, scope, Arc::clone(&promise), depth)
                            .await?;
                    }
                    Err(error) => self.settle(&promise, Err(self.rejection(error)?)),
                }
                return Ok(JsValue::Promise(promise));
            }
            bound?;
            if func.is_generator {
                return self.new_generator(func, scope, depth);
            }
            let ended = self.exec_block(&func.code.body, scope, depth + 1).await;
            self.call_result(ended)
        })
    }

    /// Runs the body of an `async` function until it first waits. `promise`
    /// settles as the body ends.
    async fn start_async(
        &self,
        func: &JsFunction,
        scope: Arc<Mutex<EnvFrame>>,
        promise: Arc<JsPromise>,
        depth: usize,
    ) -> Result<(), SandboxError> {
        let evaluator = self.shared()?;
        let code = Arc::clone(&func.code);
        let code = Code::new(async move {
            let ended = evaluator.exec_block(&code.body, scope, depth + 1).await;
            let ended = evaluator.call_result(ended);
            evaluator.settle_with(&promise, ended, depth + 1).await?;
            Ok(JsValue::Undefined)
        });
        let lift = self.lift.load(Relaxed);
        self.run_coroutine(self.coroutine(code, depth), lift).await
    }

    /// Declares in `scope` what a call of `func` gives its body: `this`, the
    /// arguments, and its own variables and functions.
    #[allow(clippy::too_many_arguments)]
    async fn bind_call(
        &self,
        func: &JsFunction,
        scope: &Arc<Mutex<EnvFrame>>,
        this_val: JsValue,
        args: Vec<JsValue>,
        new_target: Option<JsValue>,
        current_class: Option<Arc<JsClass>>,
        depth: usize,
    ) -> Result<(), SandboxError> {
        let effective_this = func.bound_this.clone().unwrap_or(this_val);
        let own_names = match func.is_arrow {
            true => 0,
            false => {
                3 + usize::from(current_class.is_some()) + usize::from(func.super_class.is_some())
            }
        };
        scope.lock().make_room(own_names + func.code.params.len());
        if !func.is_arrow {
            EnvFrame::define(scope, "this".to_string(), effective_this)?;
            EnvFrame::define(
                scope,
                "__new_target__".to_string(),
                new_target.unwrap_or(JsValue::Undefined),
            )?;
            if let Some(cls) = current_class {
                EnvFrame::define(scope, "__current_class__".to_string(), JsValue::Class(cls))?;
            }
            if let Some(super_cls) = &func.super_class {
                let super_val = match super_cls {
                    SuperClass::User(parent) => JsValue::Class(Arc::clone(parent)),
                    SuperClass::Error(name) => {
                        JsValue::Native(NativeHandle::BuiltinFn(Builtin::Error(name)))
                    }
                };
                EnvFrame::define(scope, "__super__".to_string(), super_val)?;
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
                scope,
                "arguments".to_string(),
                JsValue::array(all_args.clone()),
            )?;
        }

        if let Some(itself) = func.me.as_ref().and_then(Weak::upgrade) {
            let name = itself.name.clone().unwrap_or_default();
            EnvFrame::define(scope, name, JsValue::Function(itself))?;
        }

        let mut arg_iter = all_args.into_iter();
        for param in &func.code.params {
            if param.rest {
                let rest_arr = JsValue::array(arg_iter.collect());
                self.bind_pattern(
                    &param.pattern,
                    rest_arr,
                    None,
                    Some(VarKind::Let),
                    scope,
                    depth + 1,
                )
                .await?;
                break;
            }
            let val = match arg_iter.next() {
                Some(v) if !matches!(v, JsValue::Undefined) => v,
                _ => match &param.default {
                    Some(def) => self.eval_expr(def, Arc::clone(scope), depth + 1).await?,
                    None => JsValue::Undefined,
                },
            };
            self.bind_pattern(
                &param.pattern,
                val,
                None,
                Some(VarKind::Let),
                scope,
                depth + 1,
            )
            .await?;
        }

        self.hoist_scope_declarations(&func.code.body, scope)
    }

    pub(super) async fn call_builtin_fn(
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
                let Ok(id) = self.host.timers.register(delay) else {
                    return Ok(JsValue::Number(0.0));
                };
                let handle = JsValue::empty_object();
                self.timers.lock().push(ScheduledTimer {
                    id,
                    fire_at: Instant::now() + delay,
                    action: TimerAction::Call {
                        callback: cb,
                        args: args.collect(),
                        handle: handle.clone(),
                    },
                });
                Ok(handle)
            }
            Builtin::ClearTimeout => {
                let given = args.into_iter().next().unwrap_or(JsValue::Undefined);
                let mut timers = self.timers.lock();
                let found = timers.iter().position(|timer| {
                    matches!(&timer.action, TimerAction::Call { handle, .. } if handle.strict_eq(&given))
                });
                let cleared = found.map(|index| timers.remove(index));
                drop(timers);
                if let Some(timer) = cleared {
                    self.host.timers.clear(timer.id);
                }
                Ok(JsValue::Undefined)
            }
            Builtin::Sleep => {
                let delay = self.timer_delay(args.first());
                let promise = JsPromise::pending();
                match self.host.timers.register(delay) {
                    Ok(id) => self.timers.lock().push(ScheduledTimer {
                        id,
                        fire_at: Instant::now() + delay,
                        action: TimerAction::Wake(Arc::clone(&promise)),
                    }),
                    Err(error) => self.settle(&promise, Err(self.rejection(error)?)),
                }
                Ok(JsValue::Promise(promise))
            }
            Builtin::Number => match args.first() {
                None => Ok(JsValue::Number(0.0)),
                Some(v) => {
                    let prim = self.to_primitive_async(v, true, _depth + 1).await?;
                    Ok(JsValue::Number(prim.to_number()))
                }
            },
            Builtin::String => match args.first() {
                None => Ok(JsValue::string("")),
                Some(v) => Ok(JsValue::string(self.to_string_async(v, _depth + 1).await?)),
            },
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
            Builtin::EncodeUri => {
                let s = args.first().map(JsValue::to_js_string).unwrap_or_default();
                Ok(JsValue::string(builtins::encode_uri(&s)))
            }
            Builtin::DecodeUri => {
                let s = args.first().map(JsValue::to_js_string).unwrap_or_default();
                Ok(JsValue::string(builtins::decode_uri(&s)?))
            }
            Builtin::Escape => {
                let s = args.first().map(JsValue::to_js_string).unwrap_or_default();
                Ok(JsValue::string(builtins::js_escape(&s)))
            }
            Builtin::Unescape => {
                let s = args.first().map(JsValue::to_js_string).unwrap_or_default();
                Ok(JsValue::string(builtins::js_unescape(&s)))
            }
        }
    }

    pub(super) async fn call_method(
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

    pub(super) async fn call_method_with_callee(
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
            JsValue::Bytes(_) => self.call_bytes_method(&target, method, &args, callee),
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
            JsValue::BigInt(b) => match method {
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
                    Ok(JsValue::string(format_bigint_radix(**b, radix)))
                }
                "toLocaleString" => self.locale_bigint(**b, &args),
                "valueOf" => Ok(JsValue::BigInt(b)),
                _ => Err(callee.not_a_function()),
            },
            JsValue::Symbol(sym) => match method {
                "toString" => Ok(JsValue::string(sym.display())),
                "valueOf" => Ok(JsValue::Symbol(sym)),
                _ => Err(callee.not_a_function()),
            },
            JsValue::Bool(b) => match method {
                "toString" | "toLocaleString" => Ok(JsValue::string(b.to_string())),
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

    pub(super) async fn call_value_method_dispatch(
        &self,
        receiver: JsValue,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        if let JsValue::Object(_) = &receiver {
            if let Some(res) = self.try_call_object_proto(&receiver, method, &args)? {
                return Ok(res);
            }
        }
        if method == "toString"
            && args.is_empty()
            && !matches!(
                receiver,
                JsValue::String(_)
                    | JsValue::Number(_)
                    | JsValue::Bool(_)
                    | JsValue::BigInt(_)
                    | JsValue::Symbol(_)
                    | JsValue::Bytes(_)
                    | JsValue::Array(_)
                    | JsValue::RegExp(_)
                    | JsValue::Function(_)
                    | JsValue::Native(NativeHandle::Date(_))
            )
        {
            return Ok(JsValue::string(object_to_string_tag(&receiver)));
        }
        Box::pin(self.call_method_with_callee(receiver, method, args, depth, callee)).await
    }

    pub(super) fn call_number_method(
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
                Ok(JsValue::string(builtins::format_number_radix(n, radix)))
            }
            "toFixed" => {
                let digits = args.first().map_or(0.0, JsValue::to_number);
                if !(0.0..=100.0).contains(&digits) {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: toFixed() digits argument must be between 0 and 100"
                            .to_string(),
                    ));
                }
                Ok(JsValue::string(builtins::format_number_to_fixed(
                    n,
                    digits as usize,
                )))
            }
            "toExponential" => {
                let digits = match args.first() {
                    None | Some(JsValue::Undefined) => None,
                    Some(v) => {
                        let d = v.to_number();
                        if !(0.0..=100.0).contains(&d) {
                            return Err(SandboxError::RuntimeError(
                                "RangeError: toExponential() argument must be between 0 and 100"
                                    .to_string(),
                            ));
                        }
                        Some(d as usize)
                    }
                };
                Ok(JsValue::string(builtins::format_number_exponential(
                    n, digits,
                )))
            }
            "toPrecision" => match args.first() {
                None | Some(JsValue::Undefined) => {
                    Ok(JsValue::string(JsValue::Number(n).to_js_string()))
                }
                Some(v) => {
                    let p = v.to_number();
                    if !(1.0..=100.0).contains(&p) {
                        return Err(SandboxError::RuntimeError(
                            "RangeError: toPrecision() argument must be between 1 and 100"
                                .to_string(),
                        ));
                    }
                    Ok(JsValue::string(builtins::format_number_precision(
                        n, p as usize,
                    )))
                }
            },
            "toLocaleString" => self.locale_number(n, &args),
            "valueOf" => Ok(JsValue::Number(n)),
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_function_method(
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
                let name = func.name.as_ref().map(|name| format!("bound {name}"));
                let charged = JsFunction::charge(
                    bound_args
                        .len()
                        .saturating_mul(size_of::<JsValue>())
                        .saturating_add(name.as_ref().map_or(0, String::len)),
                );
                let bound = Arc::new(JsFunction {
                    name,
                    me: func.me.clone(),
                    bound_from: Some(Arc::clone(func.bound_from.as_ref().unwrap_or(func))),
                    code: Arc::clone(&func.code),
                    closure: Arc::clone(&func.closure),
                    is_arrow: func.is_arrow,
                    is_async: func.is_async,
                    is_generator: func.is_generator,
                    bound_this: Some(func.bound_this.clone().unwrap_or(bound_this)),
                    bound_args,
                    super_class: func.super_class.clone(),
                    prototype_obj: None,
                    props: OnceLock::new(),
                    charged,
                });
                Ok(JsValue::Function(bound))
            }
            "toString" => Ok(JsValue::string(
                JsValue::Function(Arc::clone(func)).to_js_string(),
            )),
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) fn call_regexp_method(
        &self,
        re: &Arc<JsRegExp>,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "test" => {
                let text = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                Ok(JsValue::Bool(re.test_with_host(&text, &self.host)?))
            }
            "exec" => {
                let text = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                Ok(match re.exec_with_host(&text, &self.host)? {
                    Some(m) => match_to_js_array(m, JsValue::string(text)),
                    None => JsValue::Null,
                })
            }
            "toString" => Ok(JsValue::string(re.to_js_string())),
            _ => Err(callee.not_a_function()),
        }
    }
}

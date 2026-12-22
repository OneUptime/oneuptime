//! Function/method call dispatch, constructors, class instantiation, and primitive/promise methods.

use super::*;

impl Evaluator {
    pub(super) async fn eval_arg_list(
        &self,
        items: &[ArrayItem],
        env: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<Vec<JsValue>, SandboxError> {
        let mut out = Vec::new();
        for item in items {
            match item {
                ArrayItem::Hole => out.push(JsValue::Undefined),
                ArrayItem::Item(e) => {
                    out.push(self.eval_expr(e, Arc::clone(&env), depth).await?);
                }
                ArrayItem::Spread(e) => {
                    let v = self.eval_expr(e, Arc::clone(&env), depth).await?;
                    out.extend(
                        self.iterated_async(v, false, depth)
                            .await?
                            .ok_or_else(spread_not_iterable)?,
                    );
                }
            }
        }
        Ok(out)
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
            // For arrays with custom function properties (e.g. `arr.customFn()`), or objects/classes/proxies:
            if let JsValue::Native(NativeHandle::Proxy(_)) = &target {
                let prop_val = self.get_property_async(&target, property, depth).await?;
                if optional && matches!(prop_val, JsValue::Null | JsValue::Undefined) {
                    return Ok((JsValue::Undefined, true));
                }
                let args = self.eval_arg_list(arg_exprs, env, depth).await?;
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
                    let args = self.eval_arg_list(arg_exprs, env, depth).await?;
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
                    let args = self.eval_arg_list(arg_exprs, env, depth).await?;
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
            let key_str = key.to_property_key();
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
                    JsValue::Object(other_cell) => {
                        let mut cursor = other_cell.clone();
                        let mut found = false;
                        for _ in 0..64 {
                            let next = match &cursor.lock().proto {
                                ObjectProto::Custom(p) => {
                                    if SharedCell::ptr_eq(p, cell) {
                                        found = true;
                                        break;
                                    }
                                    p.clone()
                                }
                                _ => break,
                            };
                            cursor = next;
                        }
                        found
                    }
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
                JsValue::Native(NativeHandle::ValueMethod(pair)) => {
                    let (receiver, method) = pair.as_ref();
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
        let re = JsRegExp::compile(&pattern, &flags).map_err(|err| match err {
            SandboxError::SyntaxError(msg) => {
                SandboxError::RuntimeError(format!("SyntaxError: {msg}"))
            }
            other => other,
        })?;
        Ok(JsValue::RegExp(re))
    }

    pub(super) fn construct_function(&self, args: Vec<JsValue>) -> Result<JsValue, SandboxError> {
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
            is_generator: false,
            source: Some(Arc::new(source)),
            bound_this: None,
            bound_args: Vec::new(),
            super_class: None,
            prototype_obj: Some(SharedCell::new_object(JsObjectData::new())),
            props: Arc::new(OnceLock::new()),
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
            JsValue::Native(NativeHandle::UrlNs) => construct_url(&args),
            JsValue::Native(NativeHandle::UrlSearchParamsNs) => construct_url_search_params(&args),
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
            JsValue::Native(NativeHandle::MapNs) => {
                let mut entries: Vec<(JsValue, JsValue)> = Vec::new();
                if let Some(src) = args
                    .into_iter()
                    .next()
                    .filter(|v| !matches!(v, JsValue::Undefined | JsValue::Null))
                {
                    let items = self
                        .iterated_async(src, false, depth + 1)
                        .await?
                        .ok_or_else(|| {
                            SandboxError::RuntimeError(
                                "TypeError: Map constructor argument is not iterable".to_string(),
                            )
                        })?;
                    for pair in items {
                        self.host.check_budget(1)?;
                        let k = self
                            .get_index_async(&pair, &JsValue::Number(0.0), depth + 1)
                            .await?;
                        let v = self
                            .get_index_async(&pair, &JsValue::Number(1.0), depth + 1)
                            .await?;
                        if let Some(idx) =
                            self.find_in_slice(&entries, |(ek, _)| ek.same_value_zero(&k))?
                        {
                            entries[idx].1 = v;
                        } else {
                            let needed = entries
                                .len()
                                .saturating_add(1)
                                .saturating_mul(size_of::<(JsValue, JsValue)>());
                            self.host.memory.ensure_room(needed)?;
                            entries.push((k, v));
                        }
                    }
                }
                let cell = self.alloc_map_cell(entries)?;
                Ok(JsValue::Native(NativeHandle::Map(cell)))
            }
            JsValue::Native(NativeHandle::SetNs) => {
                let mut values: Vec<JsValue> = Vec::new();
                if let Some(src) = args
                    .into_iter()
                    .next()
                    .filter(|v| !matches!(v, JsValue::Undefined | JsValue::Null))
                {
                    let items = self
                        .iterated_async(src, false, depth + 1)
                        .await?
                        .ok_or_else(|| {
                            SandboxError::RuntimeError(
                                "TypeError: Set constructor argument is not iterable".to_string(),
                            )
                        })?;
                    for item in items {
                        self.host.check_budget(1)?;
                        if self
                            .find_in_slice(&values, |v| v.same_value_zero(&item))?
                            .is_none()
                        {
                            let needed = values
                                .len()
                                .saturating_add(1)
                                .saturating_mul(size_of::<JsValue>());
                            self.host.memory.ensure_room(needed)?;
                            values.push(item);
                        }
                    }
                }
                let cell = self.alloc_set_cell(values)?;
                Ok(JsValue::Native(NativeHandle::Set(cell)))
            }
            JsValue::Native(NativeHandle::WeakMapNs) => {
                let mut entries: Vec<(usize, JsValue)> = Vec::new();
                if let Some(src) = args
                    .into_iter()
                    .next()
                    .filter(|v| !matches!(v, JsValue::Undefined | JsValue::Null))
                {
                    if let Some(items) = self.iterated_async(src, false, depth + 1).await? {
                        for pair in items {
                            self.host.check_budget(1)?;
                            let k = self
                                .get_index_async(&pair, &JsValue::Number(0.0), depth + 1)
                                .await?;
                            let v = self
                                .get_index_async(&pair, &JsValue::Number(1.0), depth + 1)
                                .await?;
                            let Some(addr) = k.object_identity_addr() else {
                                return Err(SandboxError::RuntimeError(
                                    "TypeError: Invalid value used as weak map key".to_string(),
                                ));
                            };
                            if let Some(idx) =
                                self.find_in_slice(&entries, |(ek, _)| *ek == addr)?
                            {
                                entries[idx].1 = v;
                            } else {
                                let needed = entries
                                    .len()
                                    .saturating_add(1)
                                    .saturating_mul(size_of::<(usize, JsValue)>());
                                self.host.memory.ensure_room(needed)?;
                                entries.push((addr, v));
                            }
                        }
                    }
                }
                let cell = self.alloc_weak_map_cell(entries)?;
                Ok(JsValue::Native(NativeHandle::WeakMap(cell)))
            }
            JsValue::Native(NativeHandle::WeakSetNs) => {
                let mut values: Vec<usize> = Vec::new();
                if let Some(src) = args
                    .into_iter()
                    .next()
                    .filter(|v| !matches!(v, JsValue::Undefined | JsValue::Null))
                {
                    if let Some(items) = self.iterated_async(src, false, depth + 1).await? {
                        for item in items {
                            self.host.check_budget(1)?;
                            let Some(addr) = item.object_identity_addr() else {
                                return Err(SandboxError::RuntimeError(
                                    "TypeError: Invalid value used in weak set".to_string(),
                                ));
                            };
                            if self.find_in_slice(&values, |ek| *ek == addr)?.is_none() {
                                let needed = values
                                    .len()
                                    .saturating_add(1)
                                    .saturating_mul(size_of::<usize>());
                                self.host.memory.ensure_room(needed)?;
                                values.push(addr);
                            }
                        }
                    }
                }
                let cell = self.alloc_weak_set_cell(values)?;
                Ok(JsValue::Native(NativeHandle::WeakSet(cell)))
            }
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
                Ok(JsValue::Native(NativeHandle::DataView(Arc::new(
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
            JsValue::Native(NativeHandle::ProxyNs) => {
                let target_obj = args.first().cloned().unwrap_or(JsValue::Undefined);
                let handler_obj = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                if !target_obj.is_object() || !handler_obj.is_object() {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: Cannot create proxy with a non-object as target or handler"
                            .to_string(),
                    ));
                }
                Ok(JsValue::Native(NativeHandle::Proxy(Arc::new(ProxyData {
                    target: target_obj,
                    handler: handler_obj,
                }))))
            }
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
                let locale = args
                    .first()
                    .filter(|v| !matches!(v, JsValue::Undefined))
                    .map(JsValue::to_js_string)
                    .unwrap_or_else(|| "en-US".to_string());
                let opts = args.get(1);
                match pair.1.as_str() {
                    "DateTimeFormat" => Ok(JsValue::Native(NativeHandle::IntlFormat(Arc::new(
                        build_intl_date_time_format(locale, opts),
                    )))),
                    "NumberFormat" => Ok(JsValue::Native(NativeHandle::IntlFormat(Arc::new(
                        build_intl_number_format(locale, opts),
                    )))),
                    _ => Err(SandboxError::RuntimeError(format!(
                        "TypeError: Intl.{} is not a constructor",
                        pair.1
                    ))),
                }
            }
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
            if depth > MAX_RECURSION_DEPTH {
                return Err(stack_exceeded());
            }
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
                field.name.clone()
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
                cell.insert(field_name, val);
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
            if depth > MAX_RECURSION_DEPTH {
                return Err(stack_exceeded());
            }
            let fn_env = EnvFrame::function_child(Arc::clone(&func.closure));
            let effective_this = func.bound_this.clone().unwrap_or(this_val);
            if !func.is_arrow {
                EnvFrame::define(&fn_env, "this".to_string(), effective_this)?;
                EnvFrame::define(
                    &fn_env,
                    "__new_target__".to_string(),
                    new_target.unwrap_or(JsValue::Undefined),
                )?;
                if let Some(cls) = current_class {
                    EnvFrame::define(
                        &fn_env,
                        "__current_class__".to_string(),
                        JsValue::Class(cls),
                    )?;
                }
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
            if func.is_generator {
                self.yield_stack.lock().push(Vec::new());
                let outcome = self.exec_block(&func.body, fn_env, depth + 1).await;
                let items = self.yield_stack.lock().pop().unwrap_or_default();
                let return_value = match outcome? {
                    ControlFlow::Return(v) => v,
                    ControlFlow::Throw(err) => return Err(self.throw_value(err)),
                    _ => JsValue::Undefined,
                };
                return Ok(JsValue::Native(NativeHandle::Generator(Arc::new(
                    Mutex::new(GeneratorData {
                        items,
                        index: 0,
                        return_value,
                        done: false,
                    }),
                ))));
            }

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
                    Ok(JsValue::string(format_bigint_radix(*b, radix)))
                }
                "valueOf" => Ok(JsValue::BigInt(b)),
                _ => Err(callee.not_a_function()),
            },
            JsValue::Symbol(sym) => match method {
                "toString" => Ok(JsValue::string(sym.display())),
                "valueOf" => Ok(JsValue::Symbol(sym)),
                _ => Err(callee.not_a_function()),
            },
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
            "toLocaleString" => {
                let locale = args
                    .first()
                    .filter(|v| !matches!(v, JsValue::Undefined))
                    .map(JsValue::to_js_string)
                    .unwrap_or_else(|| "en-US".to_string());
                let fmt = build_intl_number_format(locale, args.get(1));
                Ok(JsValue::string(builtins::format_intl_number(&fmt, n)))
            }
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
                let bound = Arc::new(JsFunction {
                    name: func.name.as_ref().map(|n| format!("bound {n}")),
                    params: Arc::clone(&func.params),
                    body: Arc::clone(&func.body),
                    closure: Arc::clone(&func.closure),
                    is_arrow: func.is_arrow,
                    is_async: func.is_async,
                    is_generator: func.is_generator,
                    source: Some(Arc::new("function () { [native code] }".to_string())),
                    bound_this: Some(func.bound_this.clone().unwrap_or(bound_this)),
                    bound_args,
                    super_class: func.super_class.clone(),
                    prototype_obj: None,
                    props: Arc::new(OnceLock::new()),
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
                    Some(m) => match_to_js_array(m, &text),
                    None => JsValue::Null,
                })
            }
            "toString" => Ok(JsValue::string(re.to_js_string())),
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) fn call_promise_method(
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

    pub(super) fn attach_promise_reaction(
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

    pub(super) fn attach_promise_finally(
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
            is_generator: false,
            source: None,
            bound_this: None,
            bound_args: Vec::new(),
            super_class: None,
            prototype_obj: None,
            props: Arc::new(OnceLock::new()),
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
            is_generator: false,
            source: None,
            bound_this: None,
            bound_args: Vec::new(),
            super_class: None,
            prototype_obj: None,
            props: Arc::new(OnceLock::new()),
        }));
        self.attach_promise_reaction(promise, Some(on_ful), Some(on_rej))
    }
}

//! Property access, prototype chain lookups, assignment target checks, and conversion/crypto helpers.

use super::*;

impl Evaluator {
    pub(super) fn find_getter_for_object(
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

    pub(super) fn find_setter_for_object(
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

    pub(super) fn get_property_async<'a>(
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
                JsValue::Native(NativeHandle::Proxy(p)) => {
                    let trap = self
                        .get_property_async(&p.handler, "get", depth + 1)
                        .await?;
                    if trap.is_function() {
                        let prop_val = match JsSymbol::from_property_key(prop) {
                            Some(sym) => JsValue::Symbol(sym),
                            None => JsValue::string(prop),
                        };
                        return self
                            .call_value(
                                &trap,
                                p.handler.clone(),
                                vec![p.target.clone(), prop_val, obj.clone()],
                                depth + 1,
                                Callee::Callback(&trap),
                            )
                            .await;
                    }
                    self.get_property_async(&p.target, prop, depth + 1).await
                }
                JsValue::Object(cell) => {
                    if let Some(getter) = self.find_getter_for_object(cell, prop) {
                        return self
                            .call_user_fn(&getter, obj.clone(), Vec::new(), depth + 1)
                            .await;
                    }
                    let val = read_object_property_sync(cell, prop);
                    if !matches!(val, JsValue::Undefined) {
                        return Ok(val);
                    }
                    if !matches!(cell.lock().proto, ObjectProto::Null)
                        && matches!(
                            prop,
                            "hasOwnProperty"
                                | "toString"
                                | "valueOf"
                                | "propertyIsEnumerable"
                                | "isPrototypeOf"
                        )
                    {
                        return Ok(JsValue::Native(NativeHandle::value_method(
                            obj.clone(),
                            prop,
                        )));
                    }
                    Ok(JsValue::Undefined)
                }
                JsValue::Array(cell) => {
                    if prop == "length" {
                        return Ok(JsValue::Number(cell.len() as f64));
                    }
                    if prop == "constructor" {
                        return Ok(JsValue::Native(NativeHandle::ArrayNs));
                    }
                    if let Some(extra) = cell.lock().get_extra(prop) {
                        return Ok(extra.clone());
                    }
                    if has_builtin_method(obj, prop) {
                        return Ok(JsValue::Native(NativeHandle::value_method(
                            obj.clone(),
                            prop,
                        )));
                    }
                    Ok(JsValue::Undefined)
                }
                JsValue::String(s) => {
                    if prop == "length" {
                        Ok(JsValue::Number(utf16_len(s) as f64))
                    } else if prop == "constructor" {
                        Ok(JsValue::Native(NativeHandle::BuiltinFn(Builtin::String)))
                    } else if has_builtin_method(obj, prop) {
                        Ok(JsValue::Native(NativeHandle::value_method(
                            obj.clone(),
                            prop,
                        )))
                    } else {
                        Ok(JsValue::Undefined)
                    }
                }
                JsValue::Bytes(b) => {
                    if prop == "length" || prop == "byteLength" {
                        Ok(JsValue::Number(b.len() as f64))
                    } else if prop == "byteOffset" {
                        Ok(JsValue::Number(0.0))
                    } else if prop == "buffer" {
                        self.host.memory.ensure_room(
                            b.len().saturating_add(Tracked::<Vec<u8>>::HOLDER_BYTES),
                        )?;
                        let cell = self.alloc_array_buffer(b.to_vec())?;
                        Ok(JsValue::Native(NativeHandle::ArrayBuffer(cell)))
                    } else if has_builtin_method(obj, prop) {
                        Ok(JsValue::Native(NativeHandle::value_method(
                            obj.clone(),
                            prop,
                        )))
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
                    _ if has_builtin_method(obj, prop) => {
                        JsValue::Native(NativeHandle::value_method(obj.clone(), prop))
                    }
                    _ => JsValue::Undefined,
                }),
                JsValue::Promise(_) => Ok(match prop {
                    "constructor" => JsValue::Native(NativeHandle::PromiseNs),
                    _ if has_builtin_method(obj, prop) => {
                        JsValue::Native(NativeHandle::value_method(obj.clone(), prop))
                    }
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
                    _ => {
                        if let Some(v) = func.props_if_init().and_then(|bag| bag.get(prop)) {
                            v
                        } else if has_builtin_method(obj, prop) {
                            JsValue::Native(NativeHandle::value_method(obj.clone(), prop))
                        } else {
                            JsValue::Undefined
                        }
                    }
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
                } else if has_builtin_method(obj, prop) {
                    JsValue::Native(NativeHandle::value_method(obj.clone(), prop))
                } else {
                    JsValue::Undefined
                }),
                JsValue::Bool(_) => Ok(if prop == "constructor" {
                    JsValue::Native(NativeHandle::BuiltinFn(Builtin::Boolean))
                } else if has_builtin_method(obj, prop) {
                    JsValue::Native(NativeHandle::value_method(obj.clone(), prop))
                } else {
                    JsValue::Undefined
                }),
                JsValue::BigInt(_) => Ok(if prop == "constructor" {
                    JsValue::Native(NativeHandle::BigIntNs)
                } else if matches!(prop, "toString" | "valueOf") {
                    JsValue::Native(NativeHandle::value_method(obj.clone(), prop))
                } else {
                    JsValue::Undefined
                }),
                JsValue::Symbol(sym) => Ok(match prop {
                    "description" => sym
                        .description
                        .clone()
                        .map_or(JsValue::Undefined, JsValue::string),
                    "constructor" => JsValue::Native(NativeHandle::SymbolNs),
                    "toString" | "valueOf" => {
                        JsValue::Native(NativeHandle::value_method(obj.clone(), prop))
                    }
                    _ => JsValue::Undefined,
                }),
            }
        })
    }

    pub(super) fn get_index_async<'a>(
        &'a self,
        obj: &'a JsValue,
        idx: &'a JsValue,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<JsValue, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            match obj {
                JsValue::Null | JsValue::Undefined => Err(SandboxError::RuntimeError(format!(
                    "TypeError: Cannot read properties of {} (reading '{}')",
                    obj.to_js_string(),
                    idx.to_js_string()
                ))),
                JsValue::Native(NativeHandle::Proxy(_)) => {
                    self.get_property_async(obj, &idx.to_property_key(), depth)
                        .await
                }
                JsValue::Native(NativeHandle::TypedArray(ta)) => match array_index(idx) {
                    Some(index) if index < ta.length => {
                        let bytes = ta.buffer.lock();
                        Ok(ta.kind.read_element(&bytes, ta.byte_offset, index))
                    }
                    Some(_) => Ok(JsValue::Undefined),
                    None => {
                        self.get_property_async(obj, &idx.to_property_key(), depth)
                            .await
                    }
                },
                JsValue::Array(cell) => match array_index(idx) {
                    Some(index) => Ok(cell
                        .lock()
                        .items
                        .get(index)
                        .cloned()
                        .unwrap_or(JsValue::Undefined)),
                    None => {
                        self.get_property_async(obj, &idx.to_property_key(), depth)
                            .await
                    }
                },
                JsValue::String(s) => match array_index(idx) {
                    Some(index) => Ok(char_string_at(s, index)
                        .map(JsValue::string)
                        .unwrap_or(JsValue::Undefined)),
                    None => {
                        self.get_property_async(obj, &idx.to_property_key(), depth)
                            .await
                    }
                },
                JsValue::Bytes(b) => match array_index(idx) {
                    Some(index) => Ok(b
                        .get(index)
                        .map(|byte| JsValue::Number(f64::from(*byte)))
                        .unwrap_or(JsValue::Undefined)),
                    None => {
                        self.get_property_async(obj, &idx.to_property_key(), depth)
                            .await
                    }
                },
                _ => {
                    self.get_property_async(obj, &idx.to_property_key(), depth)
                        .await
                }
            }
        })
    }

    pub(super) fn set_property_async<'a>(
        &'a self,
        obj: &'a JsValue,
        prop: &'a str,
        value: JsValue,
        nest_depth: usize,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<(), SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            match obj {
                JsValue::Null | JsValue::Undefined => Err(cannot_set(obj, &JsValue::string(prop))),
                JsValue::Native(NativeHandle::Proxy(p)) => {
                    let trap = self
                        .get_property_async(&p.handler, "set", depth + 1)
                        .await?;
                    if trap.is_function() {
                        let prop_val = match JsSymbol::from_property_key(prop) {
                            Some(sym) => JsValue::Symbol(sym),
                            None => JsValue::string(prop),
                        };
                        let _ = self
                            .call_value(
                                &trap,
                                p.handler.clone(),
                                vec![p.target.clone(), prop_val, value, obj.clone()],
                                depth + 1,
                                Callee::Callback(&trap),
                            )
                            .await?;
                        return Ok(());
                    }
                    self.set_property_async(&p.target, prop, value, nest_depth, depth + 1)
                        .await
                }
                JsValue::Object(cell) => {
                    if let Some(setter) = self.find_setter_for_object(cell, prop) {
                        let _ = self
                            .call_user_fn(&setter, obj.clone(), vec![value], depth + 1)
                            .await?;
                        return Ok(());
                    }
                    {
                        let guard = cell.lock();
                        if guard.frozen {
                            return Ok(());
                        }
                        if !guard.is_extensible() && !guard.contains_key(prop) {
                            return Ok(());
                        }
                    }
                    check_nesting_at(&value, nest_depth)?;
                    cell.insert(prop.to_string(), value);
                    self.host.memory.check()
                }
                JsValue::Array(cell) => {
                    if prop == "length" {
                        let n = value.to_number();
                        if !n.is_finite()
                            || n.fract() != 0.0
                            || !(0.0..=4_294_967_295.0).contains(&n)
                        {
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
                    check_nesting_at(&value, nest_depth)?;
                    cell.edit(|d| d.set_extra(prop.to_string(), value));
                    self.host.memory.check()
                }
                JsValue::Function(func) => {
                    if !matches!(prop, "name" | "length" | "prototype") {
                        check_nesting_at(&value, nest_depth)?;
                        func.own_props().insert(prop.to_string(), value);
                    }
                    self.host.memory.check()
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
        })
    }

    pub(super) async fn set_index_async(
        &self,
        obj: &JsValue,
        key: &JsValue,
        value: JsValue,
        nest_depth: usize,
        depth: usize,
    ) -> Result<(), SandboxError> {
        match obj {
            JsValue::Null | JsValue::Undefined => Err(cannot_set(obj, key)),
            JsValue::Native(NativeHandle::TypedArray(ta)) => {
                if let Some(index) = array_index(key) {
                    if index < ta.length {
                        let mut bytes = ta.buffer.lock();
                        ta.kind
                            .write_element(bytes.slice_mut(), ta.byte_offset, index, &value);
                    }
                    Ok(())
                } else {
                    Ok(())
                }
            }
            JsValue::Array(cell) => {
                if let Some(index) = array_index(key) {
                    self.set_array_index(cell, index, value, nest_depth)
                } else {
                    self.set_property_async(obj, &key.to_property_key(), value, nest_depth, depth)
                        .await
                }
            }
            _ => {
                self.set_property_async(obj, &key.to_property_key(), value, nest_depth, depth)
                    .await
            }
        }
    }

    pub(super) fn set_array_index(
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

    pub(super) async fn read_super_property(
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
}

pub(super) fn hoist_pattern_names(
    pattern: &BindingPattern,
    fn_env: &Arc<Mutex<EnvFrame>>,
) -> Result<(), SandboxError> {
    match pattern {
        BindingPattern::Ident(name) => {
            EnvFrame::define_var(fn_env, name.clone(), JsValue::Undefined, true)
        }
        BindingPattern::Target(_) => Ok(()),
        BindingPattern::Object(items) => {
            for item in items {
                match item {
                    ObjectPatternItem::Prop { pattern, .. }
                    | ObjectPatternItem::ComputedProp { pattern, .. } => {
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

pub(super) fn read_object_property_sync(cell: &SharedCell<JsObjectData>, prop: &str) -> JsValue {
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

pub(super) fn has_property_in_chain(cell: &SharedCell<JsObjectData>, key: &str) -> bool {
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

pub(super) fn delete_property(obj: &JsValue, prop: &str) -> bool {
    match obj {
        JsValue::Object(cell) => {
            let mut guard = cell.lock();
            if guard.frozen || guard.is_sealed() {
                return false;
            }
            guard.edit(|d| d.remove(prop));
            true
        }
        JsValue::Array(cell) => {
            cell.edit(|d| {
                d.remove_extra(prop);
            });
            true
        }
        JsValue::Function(func) => {
            if let Some(bag) = func.props_if_init() {
                bag.edit(|d| {
                    d.remove(prop);
                });
            }
            true
        }
        JsValue::Class(class) => {
            class.static_obj.edit(|d| d.remove(prop));
            true
        }
        _ => true,
    }
}

pub(super) fn eval_instanceof(left: &JsValue, right: &JsValue) -> Result<bool, SandboxError> {
    if !right.is_function() {
        return Err(SandboxError::RuntimeError(
            "TypeError: Right-hand side of 'instanceof' is not callable".to_string(),
        ));
    }
    if !left.is_object() {
        return Ok(false);
    }
    if let JsValue::Native(NativeHandle::Proxy(p)) = left {
        return eval_instanceof(&p.target, right);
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
        JsValue::Native(NativeHandle::MapNs) => {
            matches!(left, JsValue::Native(NativeHandle::Map(_)))
        }
        JsValue::Native(NativeHandle::SetNs) => {
            matches!(left, JsValue::Native(NativeHandle::Set(_)))
        }
        JsValue::Native(NativeHandle::WeakMapNs) => {
            matches!(left, JsValue::Native(NativeHandle::WeakMap(_)))
        }
        JsValue::Native(NativeHandle::WeakSetNs) => {
            matches!(left, JsValue::Native(NativeHandle::WeakSet(_)))
        }
        JsValue::Native(NativeHandle::ArrayBufferNs) => {
            matches!(left, JsValue::Native(NativeHandle::ArrayBuffer(_)))
        }
        JsValue::Native(NativeHandle::TypedArrayNs(kind)) => {
            matches!(
                left,
                JsValue::Native(NativeHandle::TypedArray(ta)) if ta.kind == *kind
            ) || (*kind == TypedArrayKind::Uint8 && matches!(left, JsValue::Bytes(_)))
        }
        JsValue::Native(NativeHandle::DataViewNs) => {
            matches!(left, JsValue::Native(NativeHandle::DataView(_)))
        }
        JsValue::Native(NativeHandle::BufferNs) => matches!(left, JsValue::Bytes(_)),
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

pub(super) fn match_to_js_array(m: RegExpMatch, input: &str) -> JsValue {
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

pub(super) fn utf16_cmp(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

pub(super) fn has_builtin_method(target: &JsValue, method: &str) -> bool {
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
                | "toLocaleLowerCase"
                | "toUpperCase"
                | "toLocaleUpperCase"
                | "localeCompare"
                | "normalize"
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
        JsValue::Bytes(_) => matches!(method, "toString" | "slice" | "subarray" | "toJSON"),
        JsValue::Array(_) => matches!(
            method,
            "push"
                | "pop"
                | "shift"
                | "unshift"
                | "reverse"
                | "toReversed"
                | "splice"
                | "toSpliced"
                | "with"
                | "copyWithin"
                | "entries"
                | "keys"
                | "values"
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
        JsValue::Number(_) => matches!(
            method,
            "toString" | "toFixed" | "toExponential" | "toPrecision" | "toLocaleString" | "valueOf"
        ),
        JsValue::BigInt(_) | JsValue::Symbol(_) | JsValue::Bool(_) => {
            matches!(method, "toString" | "valueOf")
        }
        _ => false,
    }
}

/// Counts how many `.prop` / `[idx]` steps `target` descends from a root expression.
pub(super) fn member_chain_depth(expr: &Expr) -> usize {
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

pub(super) fn cut_to_utf16_units(text: String, limit: usize) -> String {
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

pub(super) fn thrown_message(value: &JsValue) -> String {
    match value {
        JsValue::String(text) => text.to_string(),
        JsValue::Object(cell) => match cell.get("message") {
            Some(JsValue::String(message)) => message.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

pub(super) const ERROR_NAMES: [&str; 8] = [
    "Error",
    "TypeError",
    "RangeError",
    "ReferenceError",
    "SyntaxError",
    "URIError",
    "EvalError",
    "AggregateError",
];

pub(super) fn error_name_and_message(error: &str) -> (&'static str, &str) {
    ERROR_NAMES
        .iter()
        .find_map(|name| {
            let message = error.strip_prefix(name)?.strip_prefix(": ")?;
            Some((*name, message))
        })
        .unwrap_or(("Error", error))
}

pub(super) fn is_catchable(error: &SandboxError) -> bool {
    matches!(
        error,
        SandboxError::RuntimeError(_) | SandboxError::HttpError(_)
    )
}

pub(super) fn not_destructurable(value: &JsValue, source: Option<&Expr>) -> SandboxError {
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

pub(super) fn not_an_object() -> SandboxError {
    SandboxError::RuntimeError("TypeError: Cannot convert undefined or null to object".to_string())
}

pub(super) fn not_iterable_value(value: &JsValue) -> SandboxError {
    SandboxError::RuntimeError(format!(
        "TypeError: {} is not iterable (cannot read property Symbol(Symbol.iterator))",
        typed_text(value)
    ))
}

pub(super) fn typed_text(value: &JsValue) -> String {
    match value {
        JsValue::Null => "object null".to_string(),
        JsValue::Bool(_) | JsValue::Number(_) => {
            format!("{} {}", value.type_of(), value.to_js_string())
        }
        JsValue::String(text) => format!("string \"{}\"", text.as_str()),
        other => other.type_of().to_string(),
    }
}

pub(super) fn not_iterable(expr: &Expr) -> SandboxError {
    let message = match expr {
        Expr::Call { callee, .. } => format!(
            "{} is not a function or its return value is not iterable",
            source_text(callee)
        ),
        _ => format!("{} is not iterable", source_text(expr)),
    };
    SandboxError::RuntimeError(format!("TypeError: {message}"))
}

pub(super) fn host_hasher(
    algorithm: &str,
    key: Option<&HashInput>,
) -> Result<Hasher, SandboxError> {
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

pub(super) fn host_digest(
    key: Option<&HashInput>,
    data: &HashData,
) -> Result<Vec<u8>, SandboxError> {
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

pub(super) fn taken<'a>(
    input: &'a HashInput,
    argument: &str,
    types: &str,
) -> Result<&'a [u8], SandboxError> {
    match input {
        HashInput::Text(bytes, _) => Ok(bytes),
        HashInput::Refused(received) => Err(refused_argument(argument, types, received)),
    }
}

pub(super) fn refused_argument(argument: &str, types: &str, received: &str) -> SandboxError {
    SandboxError::RuntimeError(format!(
        "TypeError: The \"{argument}\" argument must be of type string or an instance of {types}. Received {received}"
    ))
}

pub(super) fn digest_value(digest: Vec<u8>, encoding: Option<&JsValue>) -> JsValue {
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

pub(super) fn js_round(n: f64) -> f64 {
    let floor = n.floor();
    let rounded = if n - floor >= 0.5 { floor + 1.0 } else { floor };
    if rounded == 0.0 && n.is_sign_negative() {
        -0.0
    } else {
        rounded
    }
}

pub(super) fn js_pow(base: f64, exponent: f64) -> f64 {
    if exponent.is_nan() || (base.abs() == 1.0 && exponent.is_infinite()) {
        f64::NAN
    } else {
        base.powf(exponent)
    }
}

pub(super) fn safe_integer(name: &str, number: f64) -> Result<i64, SandboxError> {
    if number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0 {
        return Ok(number as i64);
    }
    Err(SandboxError::RuntimeError(format!(
        "TypeError: The \"{name}\" argument must be a safe integer. Received type number ({})",
        JsValue::Number(number).to_js_string()
    )))
}

pub(super) fn json_len(value: &Value) -> usize {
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

pub(super) fn parse_float(text: &str) -> f64 {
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

pub(super) fn flatten_into(
    out: &mut Vec<JsValue>,
    items: &[JsValue],
    remaining_depth: usize,
    call_depth: usize,
    host: &HostRuntime,
) -> Result<(), SandboxError> {
    if call_depth > MAX_RECURSION_DEPTH {
        return Err(SandboxError::RuntimeError(
            "RangeError: Maximum call stack size exceeded".to_string(),
        ));
    }
    for item in items {
        host.check_budget(1)?;
        match item {
            JsValue::Array(inner) if remaining_depth > 0 => {
                let snapshot = inner.snapshot();
                flatten_into(out, &snapshot, remaining_depth - 1, call_depth + 1, host)?;
            }
            other => {
                host.memory.ensure_room(
                    out.len()
                        .saturating_add(1)
                        .saturating_mul(size_of::<JsValue>()),
                )?;
                out.push(other.clone());
            }
        }
    }
    Ok(())
}

pub(super) fn callback(arg: Option<&JsValue>) -> Result<&JsValue, SandboxError> {
    match arg {
        Some(func) if func.type_of() == "function" => Ok(func),
        other => Err(Callee::Callback(other.unwrap_or(&JsValue::Undefined)).not_a_function()),
    }
}

pub(super) fn slice_bounds(len: usize, args: &[JsValue], from_end: bool) -> (usize, usize) {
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

pub(super) fn utf16_position(s: &str, position: Option<&JsValue>, default: usize) -> usize {
    let len = utf16_len(s);
    match position {
        None | Some(JsValue::Undefined) => default.min(len),
        Some(position) => (position.to_number().max(0.0) as usize).min(len),
    }
}

pub(super) fn to_int32(value: &JsValue) -> i32 {
    to_uint32(value) as i32
}

pub(super) fn to_uint32(value: &JsValue) -> u32 {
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

pub(super) fn not_defined(name: &str) -> SandboxError {
    SandboxError::RuntimeError(format!("ReferenceError: {name} is not defined"))
}

pub(super) fn cannot_set(target: &JsValue, key: &JsValue) -> SandboxError {
    SandboxError::RuntimeError(format!(
        "TypeError: Cannot set properties of {} (setting '{}')",
        target.to_js_string(),
        key.to_js_string()
    ))
}

pub(super) fn array_index(key: &JsValue) -> Option<usize> {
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

pub(super) fn json_footprint(value: &Value) -> usize {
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

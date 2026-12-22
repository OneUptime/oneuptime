//! `Map`, `Set`, `Reflect`, `TypedArray`, `DataView`, and `Buffer` namespace methods.

use super::*;

impl Evaluator {
    pub(super) async fn call_map_method(
        &self,
        entries_cell: &Arc<Mutex<Vec<(JsValue, JsValue)>>>,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "get" => {
                let key = args.first().unwrap_or(&JsValue::Undefined);
                let val = entries_cell
                    .lock()
                    .iter()
                    .find(|(k, _)| k.same_value_zero(key))
                    .map(|(_, v)| v.clone())
                    .unwrap_or(JsValue::Undefined);
                Ok(val)
            }
            "has" => {
                let key = args.first().unwrap_or(&JsValue::Undefined);
                Ok(JsValue::Bool(
                    entries_cell
                        .lock()
                        .iter()
                        .any(|(k, _)| k.same_value_zero(key)),
                ))
            }
            "set" => {
                let key = args.first().cloned().unwrap_or(JsValue::Undefined);
                let val = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                {
                    let mut guard = entries_cell.lock();
                    if let Some(existing) = guard.iter_mut().find(|(k, _)| k.same_value_zero(&key))
                    {
                        existing.1 = val;
                    } else {
                        guard.push((key, val));
                    }
                }
                Ok(JsValue::Native(NativeHandle::Map(Arc::clone(entries_cell))))
            }
            "delete" => {
                let key = args.first().unwrap_or(&JsValue::Undefined);
                let mut guard = entries_cell.lock();
                let before = guard.len();
                guard.retain(|(k, _)| !k.same_value_zero(key));
                Ok(JsValue::Bool(guard.len() < before))
            }
            "clear" => {
                entries_cell.lock().clear();
                Ok(JsValue::Undefined)
            }
            "keys" => {
                let items: Vec<JsValue> =
                    entries_cell.lock().iter().map(|(k, _)| k.clone()).collect();
                Ok(JsValue::Native(NativeHandle::Generator(Arc::new(
                    Mutex::new(GeneratorData {
                        items,
                        index: 0,
                        return_value: JsValue::Undefined,
                        done: false,
                    }),
                ))))
            }
            "values" => {
                let items: Vec<JsValue> =
                    entries_cell.lock().iter().map(|(_, v)| v.clone()).collect();
                Ok(JsValue::Native(NativeHandle::Generator(Arc::new(
                    Mutex::new(GeneratorData {
                        items,
                        index: 0,
                        return_value: JsValue::Undefined,
                        done: false,
                    }),
                ))))
            }
            "entries" => {
                let items: Vec<JsValue> = entries_cell
                    .lock()
                    .iter()
                    .map(|(k, v)| JsValue::array(vec![k.clone(), v.clone()]))
                    .collect();
                Ok(JsValue::Native(NativeHandle::Generator(Arc::new(
                    Mutex::new(GeneratorData {
                        items,
                        index: 0,
                        return_value: JsValue::Undefined,
                        done: false,
                    }),
                ))))
            }
            "forEach" => {
                let cb = callback(args.first())?.clone();
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let snapshot = entries_cell.lock().clone();
                let map_val = JsValue::Native(NativeHandle::Map(Arc::clone(entries_cell)));
                for (k, v) in snapshot {
                    self.host.check_budget(1)?;
                    let _ = self
                        .call_value(
                            &cb,
                            this_arg.clone(),
                            vec![v, k, map_val.clone()],
                            depth + 1,
                            Callee::Callback(&cb),
                        )
                        .await?;
                }
                Ok(JsValue::Undefined)
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_set_method(
        &self,
        values_cell: &Arc<Mutex<Vec<JsValue>>>,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "has" => {
                let val = args.first().unwrap_or(&JsValue::Undefined);
                Ok(JsValue::Bool(
                    values_cell.lock().iter().any(|v| v.same_value_zero(val)),
                ))
            }
            "add" => {
                let val = args.first().cloned().unwrap_or(JsValue::Undefined);
                {
                    let mut guard = values_cell.lock();
                    if !guard.iter().any(|v| v.same_value_zero(&val)) {
                        guard.push(val);
                    }
                }
                Ok(JsValue::Native(NativeHandle::Set(Arc::clone(values_cell))))
            }
            "delete" => {
                let val = args.first().unwrap_or(&JsValue::Undefined);
                let mut guard = values_cell.lock();
                let before = guard.len();
                guard.retain(|v| !v.same_value_zero(val));
                Ok(JsValue::Bool(guard.len() < before))
            }
            "clear" => {
                values_cell.lock().clear();
                Ok(JsValue::Undefined)
            }
            "keys" | "values" => {
                let items = values_cell.lock().clone();
                Ok(JsValue::Native(NativeHandle::Generator(Arc::new(
                    Mutex::new(GeneratorData {
                        items,
                        index: 0,
                        return_value: JsValue::Undefined,
                        done: false,
                    }),
                ))))
            }
            "entries" => {
                let items: Vec<JsValue> = values_cell
                    .lock()
                    .iter()
                    .map(|v| JsValue::array(vec![v.clone(), v.clone()]))
                    .collect();
                Ok(JsValue::Native(NativeHandle::Generator(Arc::new(
                    Mutex::new(GeneratorData {
                        items,
                        index: 0,
                        return_value: JsValue::Undefined,
                        done: false,
                    }),
                ))))
            }
            "forEach" => {
                let cb = callback(args.first())?.clone();
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let snapshot = values_cell.lock().clone();
                let set_val = JsValue::Native(NativeHandle::Set(Arc::clone(values_cell)));
                for v in snapshot {
                    self.host.check_budget(1)?;
                    let _ = self
                        .call_value(
                            &cb,
                            this_arg.clone(),
                            vec![v.clone(), v, set_val.clone()],
                            depth + 1,
                            Callee::Callback(&cb),
                        )
                        .await?;
                }
                Ok(JsValue::Undefined)
            }
            "union" | "intersection" | "difference" => {
                let other = args.first().cloned().unwrap_or(JsValue::Undefined);
                let other_items = self
                    .iterated_async(other, false, depth + 1)
                    .await?
                    .unwrap_or_default();
                let mine = values_cell.lock().clone();
                let mut out: Vec<JsValue> = Vec::new();
                match method {
                    "union" => {
                        for v in mine.into_iter().chain(other_items) {
                            if !out.iter().any(|x| x.same_value_zero(&v)) {
                                out.push(v);
                            }
                        }
                    }
                    "intersection" => {
                        for v in mine {
                            if other_items.iter().any(|x| x.same_value_zero(&v)) {
                                out.push(v);
                            }
                        }
                    }
                    _ => {
                        for v in mine {
                            if !other_items.iter().any(|x| x.same_value_zero(&v)) {
                                out.push(v);
                            }
                        }
                    }
                }
                Ok(JsValue::Native(NativeHandle::Set(Arc::new(Mutex::new(
                    out,
                )))))
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_reflect_method(
        &self,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "get" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined);
                self.get_index_async(target, key, depth + 1).await
            }
            "set" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined);
                let val = args.get(2).cloned().unwrap_or(JsValue::Undefined);
                self.set_index_async(target, key, val, 1, depth + 1).await?;
                Ok(JsValue::Bool(true))
            }
            "has" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined);
                self.apply_binary_op_async(BinOp::In, key, target, depth + 1)
                    .await
            }
            "deleteProperty" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined).to_property_key();
                Ok(JsValue::Bool(delete_property(target, &key)))
            }
            "ownKeys" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                match target {
                    JsValue::Object(cell) => Ok(JsValue::array(
                        cell.lock()
                            .all_own_keys_cloned()
                            .into_iter()
                            .map(|k| match JsSymbol::from_property_key(&k) {
                                Some(sym) => JsValue::Symbol(sym),
                                None => JsValue::string(k),
                            })
                            .collect(),
                    )),
                    JsValue::Array(cell) => {
                        let mut keys: Vec<JsValue> = (0..cell.len())
                            .map(|i| JsValue::string(i.to_string()))
                            .collect();
                        keys.push(JsValue::string("length"));
                        Ok(JsValue::array(keys))
                    }
                    _ => Err(SandboxError::RuntimeError(
                        "TypeError: Reflect.ownKeys called on non-object".to_string(),
                    )),
                }
            }
            "apply" => {
                let func = args.first().unwrap_or(&JsValue::Undefined);
                let this_arg = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let arg_list = match args.get(2) {
                    Some(JsValue::Array(cell)) => cell.snapshot(),
                    Some(other) => self
                        .iterated_async(other.clone(), false, depth + 1)
                        .await?
                        .unwrap_or_default(),
                    None => Vec::new(),
                };
                self.call_value(func, this_arg, arg_list, depth + 1, Callee::Callback(func))
                    .await
            }
            "construct" => {
                let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                let arg_list = match args.get(1) {
                    Some(JsValue::Array(cell)) => cell.snapshot(),
                    Some(other) => self
                        .iterated_async(other.clone(), false, depth + 1)
                        .await?
                        .unwrap_or_default(),
                    None => Vec::new(),
                };
                let dummy = Expr::Ident("Reflect.construct".to_string());
                Box::pin(self.eval_new(&dummy, target, arg_list, depth + 1)).await
            }
            "getPrototypeOf" => {
                Box::pin(self.call_native_method(
                    &NativeHandle::ObjectNs,
                    "getPrototypeOf",
                    args,
                    depth + 1,
                    callee,
                ))
                .await
            }
            "setPrototypeOf" => {
                let _ = Box::pin(self.call_native_method(
                    &NativeHandle::ObjectNs,
                    "setPrototypeOf",
                    args,
                    depth + 1,
                    callee,
                ))
                .await?;
                Ok(JsValue::Bool(true))
            }
            "defineProperty" => {
                let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined).to_property_key();
                let desc = args.get(2).cloned().unwrap_or(JsValue::Undefined);
                if let JsValue::Object(cell) = target {
                    apply_property_descriptor(&cell, key, desc)?;
                    Ok(JsValue::Bool(true))
                } else {
                    Ok(JsValue::Bool(false))
                }
            }
            "getOwnPropertyDescriptor" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined).to_property_key();
                Ok(build_property_descriptor(target, &key))
            }
            "isExtensible" => {
                Box::pin(self.call_native_method(
                    &NativeHandle::ObjectNs,
                    "isExtensible",
                    args,
                    depth + 1,
                    callee,
                ))
                .await
            }
            "preventExtensions" => {
                let _ = Box::pin(self.call_native_method(
                    &NativeHandle::ObjectNs,
                    "preventExtensions",
                    args,
                    depth + 1,
                    callee,
                ))
                .await?;
                Ok(JsValue::Bool(true))
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn construct_typed_array(
        &self,
        kind: TypedArrayKind,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let bpe = kind.bytes_per_element();
        match args.first() {
            None | Some(JsValue::Undefined) => Ok(JsValue::Native(NativeHandle::TypedArray(
                Arc::new(TypedArrayData {
                    kind,
                    buffer: Arc::new(Mutex::new(Vec::new())),
                    byte_offset: 0,
                    length: 0,
                }),
            ))),
            Some(JsValue::Native(NativeHandle::ArrayBuffer(buf))) => {
                let total = buf.lock().len();
                let byte_offset = args
                    .get(1)
                    .map_or(0, |v| v.to_number().max(0.0).trunc() as usize);
                if byte_offset > total || !byte_offset.is_multiple_of(bpe) {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Invalid typed array byteOffset".to_string(),
                    ));
                }
                let length = match args.get(2) {
                    None | Some(JsValue::Undefined) => (total - byte_offset) / bpe,
                    Some(v) => v.to_number().max(0.0).trunc() as usize,
                };
                if byte_offset.saturating_add(length.saturating_mul(bpe)) > total {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Invalid typed array length".to_string(),
                    ));
                }
                Ok(JsValue::Native(NativeHandle::TypedArray(Arc::new(
                    TypedArrayData {
                        kind,
                        buffer: Arc::clone(buf),
                        byte_offset,
                        length,
                    },
                ))))
            }
            Some(JsValue::Number(n)) => {
                let len = if n.is_finite() && *n >= 0.0 {
                    n.trunc() as usize
                } else {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Invalid typed array length".to_string(),
                    ));
                };
                let byte_len = len.saturating_mul(bpe);
                self.host.memory.ensure_room(byte_len)?;
                Ok(JsValue::Native(NativeHandle::TypedArray(Arc::new(
                    TypedArrayData {
                        kind,
                        buffer: Arc::new(Mutex::new(vec![0u8; byte_len])),
                        byte_offset: 0,
                        length: len,
                    },
                ))))
            }
            Some(other) => {
                let items = self
                    .iterated_async(other.clone(), false, depth + 1)
                    .await?
                    .unwrap_or_default();
                self.typed_array_from_values(kind, &items)
            }
        }
    }

    pub(super) fn typed_array_from_values(
        &self,
        kind: TypedArrayKind,
        values: &[JsValue],
    ) -> Result<JsValue, SandboxError> {
        let bpe = kind.bytes_per_element();
        let byte_len = values.len().saturating_mul(bpe);
        self.host.memory.ensure_room(byte_len)?;
        let mut bytes = vec![0u8; byte_len];
        for (i, v) in values.iter().enumerate() {
            kind.write_element(&mut bytes, 0, i, v);
        }
        Ok(JsValue::Native(NativeHandle::TypedArray(Arc::new(
            TypedArrayData {
                kind,
                buffer: Arc::new(Mutex::new(bytes)),
                byte_offset: 0,
                length: values.len(),
            },
        ))))
    }

    pub(super) async fn call_typed_array_method(
        &self,
        ta: &Arc<TypedArrayData>,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "slice" => {
                let (start, end) = slice_bounds(ta.length, &args, true);
                let vals: Vec<JsValue> = {
                    let bytes = ta.buffer.lock();
                    (start..end)
                        .map(|i| ta.kind.read_element(&bytes, ta.byte_offset, i))
                        .collect()
                };
                self.typed_array_from_values(ta.kind, &vals)
            }
            "subarray" => {
                let (start, end) = slice_bounds(ta.length, &args, true);
                let bpe = ta.kind.bytes_per_element();
                Ok(JsValue::Native(NativeHandle::TypedArray(Arc::new(
                    TypedArrayData {
                        kind: ta.kind,
                        buffer: Arc::clone(&ta.buffer),
                        byte_offset: ta.byte_offset + start * bpe,
                        length: end.saturating_sub(start),
                    },
                ))))
            }
            "set" => {
                let src = args.first().cloned().unwrap_or(JsValue::Undefined);
                let offset = args
                    .get(1)
                    .map_or(0, |v| v.to_number().max(0.0).trunc() as usize);
                let items = self
                    .iterated_async(src, false, depth + 1)
                    .await?
                    .unwrap_or_default();
                if offset.saturating_add(items.len()) > ta.length {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: offset is out of bounds".to_string(),
                    ));
                }
                let mut bytes = ta.buffer.lock();
                for (i, item) in items.iter().enumerate() {
                    ta.kind
                        .write_element(&mut bytes, ta.byte_offset, offset + i, item);
                }
                Ok(JsValue::Undefined)
            }
            "fill" => {
                let val = args.first().cloned().unwrap_or(JsValue::Number(0.0));
                let slice_args: Vec<JsValue> = args.into_iter().skip(1).collect();
                let (start, end) = slice_bounds(ta.length, &slice_args, true);
                let mut bytes = ta.buffer.lock();
                for i in start..end {
                    ta.kind.write_element(&mut bytes, ta.byte_offset, i, &val);
                }
                Ok(JsValue::Native(NativeHandle::TypedArray(Arc::clone(ta))))
            }
            "map" => {
                let cb = callback(args.first())?.clone();
                let snapshot: Vec<JsValue> = {
                    let bytes = ta.buffer.lock();
                    (0..ta.length)
                        .map(|i| ta.kind.read_element(&bytes, ta.byte_offset, i))
                        .collect()
                };
                let mut out = Vec::with_capacity(snapshot.len());
                let self_val = JsValue::Native(NativeHandle::TypedArray(Arc::clone(ta)));
                for (i, v) in snapshot.into_iter().enumerate() {
                    out.push(
                        self.call_value(
                            &cb,
                            JsValue::Undefined,
                            vec![v, JsValue::Number(i as f64), self_val.clone()],
                            depth + 1,
                            Callee::Callback(&cb),
                        )
                        .await?,
                    );
                }
                self.typed_array_from_values(ta.kind, &out)
            }
            "filter" => {
                let cb = callback(args.first())?.clone();
                let snapshot: Vec<JsValue> = {
                    let bytes = ta.buffer.lock();
                    (0..ta.length)
                        .map(|i| ta.kind.read_element(&bytes, ta.byte_offset, i))
                        .collect()
                };
                let mut out = Vec::new();
                let self_val = JsValue::Native(NativeHandle::TypedArray(Arc::clone(ta)));
                for (i, v) in snapshot.into_iter().enumerate() {
                    if self
                        .call_value(
                            &cb,
                            JsValue::Undefined,
                            vec![v.clone(), JsValue::Number(i as f64), self_val.clone()],
                            depth + 1,
                            Callee::Callback(&cb),
                        )
                        .await?
                        .is_truthy()
                    {
                        out.push(v);
                    }
                }
                self.typed_array_from_values(ta.kind, &out)
            }
            "reduce" => {
                let cb = callback(args.first())?.clone();
                let snapshot: Vec<JsValue> = {
                    let bytes = ta.buffer.lock();
                    (0..ta.length)
                        .map(|i| ta.kind.read_element(&bytes, ta.byte_offset, i))
                        .collect()
                };
                let mut iter = snapshot.into_iter().enumerate();
                let mut acc = if args.len() >= 2 {
                    args[1].clone()
                } else {
                    match iter.next() {
                        Some((_, first)) => first,
                        None => {
                            return Err(SandboxError::RuntimeError(
                                "TypeError: Reduce of empty array with no initial value"
                                    .to_string(),
                            ));
                        }
                    }
                };
                let self_val = JsValue::Native(NativeHandle::TypedArray(Arc::clone(ta)));
                for (i, v) in iter {
                    acc = self
                        .call_value(
                            &cb,
                            JsValue::Undefined,
                            vec![acc, v, JsValue::Number(i as f64), self_val.clone()],
                            depth + 1,
                            Callee::Callback(&cb),
                        )
                        .await?;
                }
                Ok(acc)
            }
            "forEach" => {
                let cb = callback(args.first())?.clone();
                let snapshot: Vec<JsValue> = {
                    let bytes = ta.buffer.lock();
                    (0..ta.length)
                        .map(|i| ta.kind.read_element(&bytes, ta.byte_offset, i))
                        .collect()
                };
                let self_val = JsValue::Native(NativeHandle::TypedArray(Arc::clone(ta)));
                for (i, v) in snapshot.into_iter().enumerate() {
                    let _ = self
                        .call_value(
                            &cb,
                            JsValue::Undefined,
                            vec![v, JsValue::Number(i as f64), self_val.clone()],
                            depth + 1,
                            Callee::Callback(&cb),
                        )
                        .await?;
                }
                Ok(JsValue::Undefined)
            }
            "indexOf" | "includes" => {
                let needle = args.first().unwrap_or(&JsValue::Undefined);
                let bytes = ta.buffer.lock();
                let found = (0..ta.length).position(|i| {
                    let elem = ta.kind.read_element(&bytes, ta.byte_offset, i);
                    if method == "includes" {
                        elem.same_value_zero(needle)
                    } else {
                        elem.strict_eq(needle)
                    }
                });
                if method == "includes" {
                    Ok(JsValue::Bool(found.is_some()))
                } else {
                    Ok(JsValue::Number(found.map_or(-1.0, |i| i as f64)))
                }
            }
            "join" | "toString" => {
                let sep = if method == "join" {
                    args.first()
                        .filter(|v| !matches!(v, JsValue::Undefined))
                        .map(JsValue::to_js_string)
                        .unwrap_or_else(|| ",".to_string())
                } else {
                    ",".to_string()
                };
                let bytes = ta.buffer.lock();
                let room = self.host.memory.room();
                let mut joined = String::new();
                for i in 0..ta.length {
                    if i > 0 {
                        push_within(&mut joined, &sep, room)
                            .map_err(|needed| self.host.memory.out_of_room(needed))?;
                    }
                    let element = ta.kind.read_element(&bytes, ta.byte_offset, i);
                    push_within(&mut joined, &element.to_js_string(), room)
                        .map_err(|needed| self.host.memory.out_of_room(needed))?;
                }
                Ok(JsValue::string(joined))
            }
            "at" => {
                let idx = args.first().map_or(0, |v| v.to_number().trunc() as isize);
                let len = ta.length as isize;
                let resolved = if idx < 0 { len + idx } else { idx };
                if resolved < 0 || resolved >= len {
                    Ok(JsValue::Undefined)
                } else {
                    let bytes = ta.buffer.lock();
                    Ok(ta
                        .kind
                        .read_element(&bytes, ta.byte_offset, resolved as usize))
                }
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) fn call_data_view_method(
        &self,
        dv: &Arc<DataViewData>,
        method: &str,
        args: &[JsValue],
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let offset = args
            .first()
            .map_or(0, |v| v.to_number().max(0.0).trunc() as usize);
        let bounds_err = || {
            SandboxError::RuntimeError(
                "RangeError: Offset is outside the bounds of the DataView".to_string(),
            )
        };
        let mut bytes = dv.buffer.lock();
        let abs = dv.byte_offset.saturating_add(offset);
        let end_limit = dv
            .byte_offset
            .saturating_add(dv.byte_length)
            .min(bytes.len());
        match method {
            "getInt8" => {
                if abs + 1 > end_limit {
                    return Err(bounds_err());
                }
                Ok(JsValue::Number(f64::from(bytes[abs] as i8)))
            }
            "getUint8" => {
                if abs + 1 > end_limit {
                    return Err(bounds_err());
                }
                Ok(JsValue::Number(f64::from(bytes[abs])))
            }
            "setInt8" | "setUint8" => {
                if abs + 1 > end_limit {
                    return Err(bounds_err());
                }
                let v = args.get(1).map_or(0.0, JsValue::to_number).trunc() as i32;
                bytes[abs] = v as u8;
                Ok(JsValue::Undefined)
            }
            "getInt16" | "getUint16" => {
                if abs + 2 > end_limit {
                    return Err(bounds_err());
                }
                let le = args.get(1).is_some_and(JsValue::is_truthy);
                let arr = [bytes[abs], bytes[abs + 1]];
                let val = if method == "getInt16" {
                    f64::from(if le {
                        i16::from_le_bytes(arr)
                    } else {
                        i16::from_be_bytes(arr)
                    })
                } else {
                    f64::from(if le {
                        u16::from_le_bytes(arr)
                    } else {
                        u16::from_be_bytes(arr)
                    })
                };
                Ok(JsValue::Number(val))
            }
            "setInt16" | "setUint16" => {
                if abs + 2 > end_limit {
                    return Err(bounds_err());
                }
                let v = args.get(1).map_or(0.0, JsValue::to_number).trunc() as i32;
                let le = args.get(2).is_some_and(JsValue::is_truthy);
                let raw = if le {
                    (v as u16).to_le_bytes()
                } else {
                    (v as u16).to_be_bytes()
                };
                bytes[abs..abs + 2].copy_from_slice(&raw);
                Ok(JsValue::Undefined)
            }
            "getInt32" | "getUint32" | "getFloat32" => {
                if abs + 4 > end_limit {
                    return Err(bounds_err());
                }
                let le = args.get(1).is_some_and(JsValue::is_truthy);
                let arr = [bytes[abs], bytes[abs + 1], bytes[abs + 2], bytes[abs + 3]];
                let val = match method {
                    "getInt32" => f64::from(if le {
                        i32::from_le_bytes(arr)
                    } else {
                        i32::from_be_bytes(arr)
                    }),
                    "getUint32" => f64::from(if le {
                        u32::from_le_bytes(arr)
                    } else {
                        u32::from_be_bytes(arr)
                    }),
                    _ => f64::from(if le {
                        f32::from_le_bytes(arr)
                    } else {
                        f32::from_be_bytes(arr)
                    }),
                };
                Ok(JsValue::Number(val))
            }
            "setInt32" | "setUint32" | "setFloat32" => {
                if abs + 4 > end_limit {
                    return Err(bounds_err());
                }
                let v = args.get(1).map_or(0.0, JsValue::to_number);
                let le = args.get(2).is_some_and(JsValue::is_truthy);
                let raw = match method {
                    "setFloat32" => {
                        if le {
                            (v as f32).to_le_bytes()
                        } else {
                            (v as f32).to_be_bytes()
                        }
                    }
                    _ => {
                        let i = v.trunc() as i64 as u32;
                        if le {
                            i.to_le_bytes()
                        } else {
                            i.to_be_bytes()
                        }
                    }
                };
                bytes[abs..abs + 4].copy_from_slice(&raw);
                Ok(JsValue::Undefined)
            }
            "getFloat64" => {
                if abs + 8 > end_limit {
                    return Err(bounds_err());
                }
                let le = args.get(1).is_some_and(JsValue::is_truthy);
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&bytes[abs..abs + 8]);
                Ok(JsValue::Number(if le {
                    f64::from_le_bytes(arr)
                } else {
                    f64::from_be_bytes(arr)
                }))
            }
            "setFloat64" => {
                if abs + 8 > end_limit {
                    return Err(bounds_err());
                }
                let v = args.get(1).map_or(0.0, JsValue::to_number);
                let le = args.get(2).is_some_and(JsValue::is_truthy);
                let raw = if le { v.to_le_bytes() } else { v.to_be_bytes() };
                bytes[abs..abs + 8].copy_from_slice(&raw);
                Ok(JsValue::Undefined)
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) fn call_buffer_ns_method(
        &self,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "from" => {
                let first = args.first().unwrap_or(&JsValue::Undefined);
                let enc = args
                    .get(1)
                    .filter(|v| !matches!(v, JsValue::Undefined))
                    .map(|v| v.to_js_string().to_ascii_lowercase());
                let bytes: Vec<u8> = match first {
                    JsValue::String(s) => {
                        let estimated = match enc.as_deref() {
                            Some("hex") => s.len() / 2,
                            Some("base64" | "base64url") => (s.len() / 4).saturating_mul(3),
                            _ => s.len(),
                        };
                        self.host.memory.ensure_room(estimated)?;
                        match enc.as_deref() {
                            Some("hex") => hex::decode(s.as_str()).unwrap_or_default(),
                            Some("base64") => STANDARD.decode(s.as_str()).unwrap_or_default(),
                            Some("base64url") => {
                                URL_SAFE_NO_PAD.decode(s.as_str()).unwrap_or_default()
                            }
                            Some("latin1" | "binary") => s.chars().map(|c| c as u8).collect(),
                            _ => s.as_bytes().to_vec(),
                        }
                    }
                    JsValue::Bytes(b) => {
                        self.host.memory.ensure_room(b.len())?;
                        b.to_vec()
                    }
                    JsValue::Array(cell) => {
                        self.host.memory.ensure_room(cell.len())?;
                        cell.snapshot()
                            .iter()
                            .map(|v| v.to_number().trunc() as u8)
                            .collect()
                    }
                    JsValue::Native(NativeHandle::ArrayBuffer(buf)) => {
                        let guard = buf.lock();
                        self.host.memory.ensure_room(guard.len())?;
                        guard.clone()
                    }
                    JsValue::Native(NativeHandle::TypedArray(ta)) => {
                        let b = ta.buffer.lock();
                        let end =
                            (ta.byte_offset + ta.length * ta.kind.bytes_per_element()).min(b.len());
                        let slice = b.get(ta.byte_offset..end).unwrap_or_default();
                        self.host.memory.ensure_room(slice.len())?;
                        slice.to_vec()
                    }
                    _ => {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array"
                                .to_string(),
                        ));
                    }
                };
                self.host.memory.ensure_room(bytes.len())?;
                Ok(JsValue::bytes(bytes))
            }
            "alloc" | "allocUnsafe" => {
                let size = args.first().map_or(0.0, JsValue::to_number);
                if !size.is_finite() || size < 0.0 || size > 128.0 * 1024.0 * 1024.0 {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: Invalid buffer size".to_string(),
                    ));
                }
                let len = size.trunc() as usize;
                self.host.memory.ensure_room(len)?;
                let fill = args.get(1).map_or(0u8, |v| v.to_number().trunc() as u8);
                Ok(JsValue::bytes(vec![fill; len]))
            }
            "concat" => {
                let Some(JsValue::Array(list)) = args.first() else {
                    return Ok(JsValue::bytes(Vec::new()));
                };
                let items = list.snapshot();
                let mut total_len = 0usize;
                for item in &items {
                    let added = match item {
                        JsValue::Bytes(b) => b.len(),
                        JsValue::Native(NativeHandle::TypedArray(ta)) => {
                            let b = ta.buffer.lock();
                            let end = (ta.byte_offset
                                + ta.length.saturating_mul(ta.kind.bytes_per_element()))
                            .min(b.len());
                            end.saturating_sub(ta.byte_offset)
                        }
                        _ => 0,
                    };
                    total_len = total_len.saturating_add(added);
                    self.host.memory.ensure_room(total_len)?;
                }
                let mut out = Vec::with_capacity(total_len);
                for item in items {
                    match item {
                        JsValue::Bytes(b) => out.extend_from_slice(&b),
                        JsValue::Native(NativeHandle::TypedArray(ta)) => {
                            let b = ta.buffer.lock();
                            let end = (ta.byte_offset
                                + ta.length.saturating_mul(ta.kind.bytes_per_element()))
                            .min(b.len());
                            out.extend_from_slice(b.get(ta.byte_offset..end).unwrap_or_default());
                        }
                        _ => {}
                    }
                }
                Ok(JsValue::bytes(out))
            }
            "isBuffer" => Ok(JsValue::Bool(matches!(
                args.first(),
                Some(JsValue::Bytes(_))
            ))),
            "byteLength" => {
                let len = match args.first() {
                    Some(JsValue::String(s)) => s.len(),
                    Some(JsValue::Bytes(b)) => b.len(),
                    Some(JsValue::Native(NativeHandle::ArrayBuffer(b))) => b.lock().len(),
                    _ => 0,
                };
                Ok(JsValue::Number(len as f64))
            }
            "decode" => {
                let raw: Vec<u8> = match args.first() {
                    Some(JsValue::Bytes(b)) => b.to_vec(),
                    Some(JsValue::Native(NativeHandle::TypedArray(ta))) => {
                        let b = ta.buffer.lock();
                        let end =
                            (ta.byte_offset + ta.length * ta.kind.bytes_per_element()).min(b.len());
                        b.get(ta.byte_offset..end).unwrap_or_default().to_vec()
                    }
                    Some(JsValue::Native(NativeHandle::ArrayBuffer(b))) => b.lock().clone(),
                    _ => Vec::new(),
                };
                let enc = args
                    .get(1)
                    .filter(|v| !matches!(v, JsValue::Undefined))
                    .map(|v| v.to_js_string().to_ascii_lowercase())
                    .unwrap_or_else(|| "utf-8".to_string());
                let text = match enc.as_str() {
                    "latin1" | "binary" | "iso-8859-1" => {
                        raw.iter().map(|&b| char::from(b)).collect()
                    }
                    "ascii" => raw.iter().map(|&b| char::from(b & 0x7f)).collect(),
                    _ => String::from_utf8_lossy(&raw).into_owned(),
                };
                self.host.memory.ensure_room(text.len())?;
                Ok(JsValue::string(text))
            }
            _ => Err(callee.not_a_function()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::SsrfPolicy;

    #[test]
    fn buffer_concat_and_from_check_memory_before_allocating() {
        let host = Arc::new(HostRuntime::new(
            5_000,
            1_000_000,
            4 * 1024 * 1024,
            SsrfPolicy::default(),
            None,
            None,
        ));
        let _scope = crate::js::heap::track_on_this_thread(Arc::clone(&host.memory));
        let evaluator = Evaluator::new(Arc::clone(&host));

        let buf_expr = Expr::Ident("Buffer".to_string());
        // 2 MiB buffer fits; concatenating 3 copies (6 MiB) must fail before allocating 6 MiB.
        let chunk = JsValue::bytes(vec![0xab; 2 * 1024 * 1024]);
        let list = JsValue::array(vec![chunk.clone(), chunk.clone(), chunk.clone()]);
        let err = evaluator.call_buffer_ns_method(
            "concat",
            vec![list],
            Callee::Method(&buf_expr, "concat"),
        );
        assert!(
            matches!(err, Err(SandboxError::MemoryLimitExceeded { .. })),
            "expected MemoryLimitExceeded, got {err:?}"
        );
        assert!(
            host.memory.peak_bytes() < 4 * 1024 * 1024,
            "peak bytes should stay below limit, got {}",
            host.memory.peak_bytes()
        );

        // `Buffer.from` when remaining room is smaller than source must fail before copying.
        let big_str = JsValue::string("x".repeat(1_500_000));
        let over_err = evaluator.call_buffer_ns_method(
            "from",
            vec![big_str],
            Callee::Method(&buf_expr, "from"),
        );
        assert!(
            matches!(over_err, Err(SandboxError::MemoryLimitExceeded { .. })),
            "expected MemoryLimitExceeded, got {over_err:?}"
        );
    }

    #[test]
    fn buffer_namespace_methods_cover_all_encodings_inputs_and_errors() {
        let host = Arc::new(HostRuntime::new(
            5_000,
            1_000_000,
            16 * 1024 * 1024,
            SsrfPolicy::default(),
            None,
            None,
        ));
        let _scope = crate::js::heap::track_on_this_thread(Arc::clone(&host.memory));
        let evaluator = Evaluator::new(Arc::clone(&host));
        let buf_expr = Expr::Ident("Buffer".to_string());
        let call = |method: &str, args: Vec<JsValue>| {
            evaluator.call_buffer_ns_method(method, args, Callee::Method(&buf_expr, method))
        };

        let expect_bytes = |method: &str, args: Vec<JsValue>, expected: &[u8]| {
            let val = call(method, args).ok();
            let got = match val {
                Some(JsValue::Bytes(b)) => Some(b.to_vec()),
                _ => None,
            };
            assert_eq!(got.as_deref(), Some(expected), "method={method}");
        };

        expect_bytes(
            "from",
            vec![JsValue::string("6869"), JsValue::string("hex")],
            b"hi",
        );
        expect_bytes(
            "from",
            vec![JsValue::string("aGk="), JsValue::string("base64")],
            b"hi",
        );
        expect_bytes(
            "from",
            vec![JsValue::string("aGk"), JsValue::string("base64url")],
            b"hi",
        );
        expect_bytes(
            "from",
            vec![JsValue::string("A\u{e9}"), JsValue::string("latin1")],
            &[0x41, 0xe9],
        );
        expect_bytes("from", vec![JsValue::bytes(vec![1, 2])], &[1, 2]);
        expect_bytes(
            "from",
            vec![JsValue::array(vec![
                JsValue::Number(65.0),
                JsValue::Number(66.0),
            ])],
            b"AB",
        );
        let ab = JsValue::Native(NativeHandle::ArrayBuffer(Arc::new(Mutex::new(vec![9, 8]))));
        expect_bytes("from", vec![ab.clone()], &[9, 8]);
        let ta = JsValue::Native(NativeHandle::TypedArray(Arc::new(TypedArrayData {
            kind: TypedArrayKind::Uint8,
            buffer: Arc::new(Mutex::new(vec![10, 20, 30])),
            byte_offset: 1,
            length: 2,
        })));
        expect_bytes("from", vec![ta.clone()], &[20, 30]);
        assert!(call("from", vec![JsValue::Number(1.0)]).is_err());

        expect_bytes(
            "alloc",
            vec![JsValue::Number(3.0), JsValue::Number(65.0)],
            b"AAA",
        );
        expect_bytes("allocUnsafe", vec![JsValue::Number(2.0)], &[0, 0]);
        assert!(call("alloc", vec![JsValue::Number(-1.0)]).is_err());

        expect_bytes(
            "concat",
            vec![JsValue::array(vec![
                JsValue::bytes(vec![1]),
                ta.clone(),
                JsValue::Number(9.0),
            ])],
            &[1, 20, 30],
        );
        expect_bytes("concat", vec![JsValue::Undefined], &[]);

        assert!(matches!(
            call("isBuffer", vec![JsValue::bytes(vec![1])]),
            Ok(JsValue::Bool(true))
        ));
        assert!(matches!(
            call("isBuffer", vec![JsValue::Number(1.0)]),
            Ok(JsValue::Bool(false))
        ));
        assert_eq!(
            call("byteLength", vec![JsValue::string("abc")])
                .ok()
                .map(|v| v.to_number()),
            Some(3.0)
        );
        assert_eq!(
            call("byteLength", vec![JsValue::bytes(vec![1, 2])])
                .ok()
                .map(|v| v.to_number()),
            Some(2.0)
        );
        assert_eq!(
            call("byteLength", vec![ab.clone()])
                .ok()
                .map(|v| v.to_number()),
            Some(2.0)
        );
        assert_eq!(
            call("byteLength", vec![JsValue::Undefined])
                .ok()
                .map(|v| v.to_number()),
            Some(0.0)
        );

        assert_eq!(
            call("decode", vec![JsValue::bytes(b"hi".to_vec())])
                .ok()
                .map(|v| v.to_js_string()),
            Some("hi".to_string())
        );
        assert_eq!(
            call("decode", vec![ta, JsValue::string("latin1")])
                .ok()
                .map(|v| v.to_js_string()),
            Some("\u{14}\u{1e}".to_string())
        );
        assert_eq!(
            call("decode", vec![ab, JsValue::string("ascii")])
                .ok()
                .map(|v| v.to_js_string()),
            Some("\t\u{8}".to_string())
        );
        assert_eq!(
            call("decode", vec![JsValue::Undefined])
                .ok()
                .map(|v| v.to_js_string()),
            Some(String::new())
        );
        assert!(call("noSuchMethod", vec![]).is_err());
    }
}

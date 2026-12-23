//! Native runtime methods (`Date`, `WeakMap`/`WeakSet`, `Symbol`/`BigInt`/`Reflect`/`Proxy`, binary/Intl/Generator, bound methods).

use super::*;

/// `new Proxy(target, handler)`
pub(super) fn new_proxy(args: Vec<JsValue>) -> Result<JsValue, SandboxError> {
    let mut args = args.into_iter();
    match (args.next(), args.next()) {
        (Some(target), Some(handler)) if target.is_object() && handler.is_object() => {
            ProxyData::new(target, handler).map(|proxy| JsValue::Native(NativeHandle::Proxy(proxy)))
        }
        _ => Err(SandboxError::RuntimeError(
            "TypeError: Cannot create proxy with a non-object as target or handler".to_string(),
        )),
    }
}

impl Evaluator {
    pub(super) fn call_date_native_method(
        &self,
        handle: &NativeHandle,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match handle {
            NativeHandle::Date(time_cell) => {
                let current = *time_cell.lock();
                if let Some(res) = builtins::format_date_method(current, method, &args) {
                    return res;
                }
                if let Some(updated) = builtins::compute_date_setter(current, method, &args) {
                    *time_cell.lock() = updated;
                    return Ok(JsValue::Number(updated));
                }
                Err(callee.not_a_function())
            }
            NativeHandle::DateNs => match method {
                "now" => Ok(JsValue::Number(Utc::now().timestamp_millis() as f64)),
                "parse" => Ok(JsValue::Number(date::parse(
                    &args.first().unwrap_or(&JsValue::Undefined).to_js_string(),
                ))),
                "UTC" => {
                    let nums: Vec<f64> = args.iter().map(JsValue::to_number).collect();
                    let t = if nums.is_empty() {
                        f64::NAN
                    } else if nums.len() == 1 {
                        date::from_components(&[nums[0], 0.0])
                    } else {
                        date::from_components(&nums)
                    };
                    Ok(JsValue::Number(t))
                }
                _ => Err(callee.not_a_function()),
            },
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_meta_ns_method(
        &self,
        handle: &NativeHandle,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match handle {
            NativeHandle::SymbolNs => match method {
                "for" => {
                    let key = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                    Ok(JsValue::Symbol(JsSymbol::for_key(&key)))
                }
                "keyFor" => {
                    let Some(JsValue::Symbol(sym)) = args.first() else {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: Symbol.keyFor requires a symbol".to_string(),
                        ));
                    };
                    Ok(sym
                        .global_key
                        .clone()
                        .map_or(JsValue::Undefined, JsValue::string))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::BigIntNs => match method {
                "asIntN" => {
                    let bits = args.first().map_or(0.0, JsValue::to_number).max(0.0) as u32;
                    let val = parse_bigint_arg(args.get(1).unwrap_or(&JsValue::Undefined))?;
                    if bits == 0 {
                        Ok(JsValue::bigint(0))
                    } else if bits >= 128 {
                        Ok(JsValue::bigint(val))
                    } else {
                        let shift = 128 - bits;
                        Ok(JsValue::bigint((val << shift) >> shift))
                    }
                }
                "asUintN" => {
                    let bits = args.first().map_or(0.0, JsValue::to_number).max(0.0) as u32;
                    let val = parse_bigint_arg(args.get(1).unwrap_or(&JsValue::Undefined))?;
                    if bits == 0 {
                        Ok(JsValue::bigint(0))
                    } else if bits >= 127 {
                        Ok(JsValue::bigint(val & i128::MAX))
                    } else {
                        let mask = (1i128 << bits) - 1;
                        Ok(JsValue::bigint(val & mask))
                    }
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::ReflectNs => self.call_reflect_method(method, args, depth, callee).await,
            NativeHandle::ProxyNs => match method {
                "revocable" => {
                    let proxy = new_proxy(args)?;
                    let revoke = JsFunction::of_the_engine(
                        "revoke",
                        Arc::default(),
                        Arc::default(),
                        EnvFrame::root(),
                    )
                    .into_value();
                    let mut out = JsObjectData::new();
                    out.insert("proxy".to_string(), proxy);
                    out.insert("revoke".to_string(), revoke);
                    Ok(JsValue::object_data(out))
                }
                _ => Err(callee.not_a_function()),
            },
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_binary_intl_or_gen_method(
        &self,
        handle: &NativeHandle,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match handle {
            NativeHandle::ArrayBufferNs => match method {
                "isView" => Ok(JsValue::Bool(matches!(
                    args.first(),
                    Some(
                        JsValue::Bytes(_)
                            | JsValue::Native(
                                NativeHandle::TypedArray(_) | NativeHandle::DataView(_)
                            )
                    )
                ))),
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::ArrayBuffer(buf) => match method {
                "slice" => {
                    let bytes = buf.lock();
                    let (start, end) = slice_bounds(bytes.len(), &args, true);
                    let slice_len = end.saturating_sub(start);
                    self.host
                        .memory
                        .ensure_room(slice_len.saturating_add(Tracked::<Vec<u8>>::HOLDER_BYTES))?;
                    let sliced = bytes.get(start..end).unwrap_or_default().to_vec();
                    drop(bytes);
                    let cell = self.alloc_array_buffer(sliced)?;
                    Ok(JsValue::Native(NativeHandle::ArrayBuffer(cell)))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::TypedArrayNs(kind) => match method {
                "from" => {
                    let src = args.first().cloned().unwrap_or(JsValue::Undefined);
                    let map_fn = args
                        .get(1)
                        .cloned()
                        .filter(|v| !matches!(v, JsValue::Undefined));
                    let items = self
                        .iterated_async(src, false, depth + 1)
                        .await?
                        .unwrap_or_default();
                    let mut mapped = Vec::with_capacity(items.len());
                    for (idx, item) in items.into_iter().enumerate() {
                        if let Some(cb) = &map_fn {
                            mapped.push(
                                self.call_value(
                                    cb,
                                    JsValue::Undefined,
                                    vec![item, JsValue::Number(idx as f64)],
                                    depth + 1,
                                    Callee::Callback(cb),
                                )
                                .await?,
                            );
                        } else {
                            mapped.push(item);
                        }
                    }
                    self.typed_array_from_values(*kind, &mapped)
                }
                "of" => self.typed_array_from_values(*kind, &args),
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::TypedArray(ta) => {
                self.call_typed_array_method(ta, method, args, depth, callee)
                    .await
            }
            NativeHandle::DataView(dv) => self.call_data_view_method(dv, method, &args, callee),
            NativeHandle::BufferNs => self.call_buffer_ns_method(method, args, callee),
            NativeHandle::IntlNs => {
                let locale = args
                    .first()
                    .filter(|v| !matches!(v, JsValue::Undefined))
                    .map(JsValue::to_js_string)
                    .unwrap_or_else(|| "en-US".to_string());
                let opts = args.get(1);
                match method {
                    "DateTimeFormat" => Ok(JsValue::Native(NativeHandle::IntlFormat(Arc::new(
                        build_intl_date_time_format(locale, opts),
                    )))),
                    "NumberFormat" => Ok(JsValue::Native(NativeHandle::IntlFormat(Arc::new(
                        build_intl_number_format(locale, opts),
                    )))),
                    _ => Err(callee.not_a_function()),
                }
            }
            NativeHandle::IntlFormat(fmt) => match method {
                "format" => match fmt.as_ref() {
                    IntlFormatter::DateTimeFormat { .. } => {
                        let ms = match args.first() {
                            None | Some(JsValue::Undefined) => Utc::now().timestamp_millis() as f64,
                            Some(JsValue::Native(NativeHandle::Date(t))) => *t.lock(),
                            Some(v) => v.to_number(),
                        };
                        Ok(JsValue::string(builtins::format_intl_date(fmt, ms)?))
                    }
                    IntlFormatter::NumberFormat { .. } => {
                        let n = args.first().map_or(f64::NAN, JsValue::to_number);
                        Ok(JsValue::string(builtins::format_intl_number(fmt, n)))
                    }
                },
                "resolvedOptions" => {
                    let mut out = JsObjectData::new();
                    match fmt.as_ref() {
                        IntlFormatter::DateTimeFormat {
                            locale, time_zone, ..
                        } => {
                            out.insert("locale".to_string(), JsValue::string(locale.clone()));
                            out.insert(
                                "timeZone".to_string(),
                                JsValue::string(
                                    time_zone.clone().unwrap_or_else(|| "UTC".to_string()),
                                ),
                            );
                        }
                        IntlFormatter::NumberFormat {
                            locale,
                            style,
                            currency,
                            use_grouping,
                            ..
                        } => {
                            out.insert("locale".to_string(), JsValue::string(locale.clone()));
                            out.insert("style".to_string(), JsValue::string(style.clone()));
                            if let Some(c) = currency {
                                out.insert("currency".to_string(), JsValue::string(c.clone()));
                            }
                            out.insert("useGrouping".to_string(), JsValue::Bool(*use_grouping));
                        }
                    }
                    Ok(JsValue::object_data(out))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::Iterator(_)
            | NativeHandle::Generator(_)
            | NativeHandle::AsyncGenerator(_) => {
                self.call_iterator_method(handle, method, args, depth, callee)
                    .await
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_bound_or_global_native_method(
        &self,
        handle: &NativeHandle,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match handle {
            NativeHandle::ValueMethod(pair) => {
                let (orig_receiver, meth_name) = pair.as_ref();
                match method {
                    "call" => {
                        let mut iter = args.into_iter();
                        let this_arg = iter.next().unwrap_or(JsValue::Undefined);
                        let call_args: Vec<JsValue> = iter.collect();
                        let recv =
                            if matches!(orig_receiver, JsValue::Native(NativeHandle::Prototype(_)))
                                || !matches!(this_arg, JsValue::Undefined)
                            {
                                this_arg
                            } else {
                                orig_receiver.clone()
                            };
                        self.call_value_method_dispatch(recv, meth_name, call_args, depth, callee)
                            .await
                    }
                    "apply" => {
                        let this_arg = args.first().cloned().unwrap_or(JsValue::Undefined);
                        let call_args = match args.get(1) {
                            None | Some(JsValue::Undefined | JsValue::Null) => Vec::new(),
                            Some(JsValue::Array(cell)) => cell.snapshot(),
                            Some(other) => self
                                .iterated_async(other.clone(), false, depth + 1)
                                .await?
                                .unwrap_or_default(),
                        };
                        let recv =
                            if matches!(orig_receiver, JsValue::Native(NativeHandle::Prototype(_)))
                                || !matches!(this_arg, JsValue::Undefined)
                            {
                                this_arg
                            } else {
                                orig_receiver.clone()
                            };
                        self.call_value_method_dispatch(recv, meth_name, call_args, depth, callee)
                            .await
                    }
                    "bind" => {
                        let bound_this = args
                            .first()
                            .cloned()
                            .unwrap_or_else(|| orig_receiver.clone());
                        Ok(JsValue::Native(NativeHandle::value_method(
                            bound_this,
                            meth_name.clone(),
                        )))
                    }
                    "toString" => Ok(JsValue::string(format!(
                        "function {meth_name}() {{ [native code] }}"
                    ))),
                    _ => Err(callee.not_a_function()),
                }
            }
            NativeHandle::NativeMethod(pair) => {
                let (orig_receiver, meth_name) = pair.as_ref();
                match method {
                    "call" => {
                        let call_args: Vec<JsValue> = args.into_iter().skip(1).collect();
                        Box::pin(self.call_native_method(
                            orig_receiver,
                            meth_name,
                            call_args,
                            depth,
                            callee,
                        ))
                        .await
                    }
                    "apply" => {
                        let call_args = match args.get(1) {
                            None | Some(JsValue::Undefined | JsValue::Null) => Vec::new(),
                            Some(JsValue::Array(cell)) => cell.snapshot(),
                            Some(other) => self
                                .iterated_async(other.clone(), false, depth + 1)
                                .await?
                                .unwrap_or_default(),
                        };
                        Box::pin(self.call_native_method(
                            orig_receiver,
                            meth_name,
                            call_args,
                            depth,
                            callee,
                        ))
                        .await
                    }
                    "bind" => Ok(JsValue::Native(NativeHandle::method(
                        orig_receiver.clone(),
                        meth_name.clone(),
                    ))),
                    "toString" => Ok(JsValue::string(format!(
                        "function {meth_name}() {{ [native code] }}"
                    ))),
                    _ => Err(callee.not_a_function()),
                }
            }
            NativeHandle::BuiltinFn(b) => match method {
                "call" => {
                    let call_args: Vec<JsValue> = args.into_iter().skip(1).collect();
                    self.call_builtin_fn(*b, call_args, depth).await
                }
                "apply" => {
                    let call_args = match args.get(1) {
                        None | Some(JsValue::Undefined | JsValue::Null) => Vec::new(),
                        Some(JsValue::Array(cell)) => cell.snapshot(),
                        Some(_) => Vec::new(),
                    };
                    self.call_builtin_fn(*b, call_args, depth).await
                }
                "bind" => Ok(JsValue::Native(NativeHandle::BuiltinFn(*b))),
                "toString" => Ok(JsValue::string(
                    JsValue::Native(handle.clone()).to_js_string(),
                )),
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
}

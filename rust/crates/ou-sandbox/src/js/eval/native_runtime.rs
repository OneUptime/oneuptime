//! Native runtime methods (`Promise`, `Date`, `WeakMap`/`WeakSet`, `Symbol`/`BigInt`/`Reflect`/`Proxy`, binary/Intl/Generator, bound methods).

use super::*;

impl Evaluator {
    pub(super) async fn call_promise_ns_method(
        &self,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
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
            "race" => self.call_promise_race(args, depth).await,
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
        }
    }

    pub(super) async fn call_promise_race(
        &self,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let source = args.into_iter().next().unwrap_or(JsValue::Undefined);
        let items = self
            .iterated_async(source, false, depth + 1)
            .await?
            .unwrap_or_default();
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
                    return Ok(JsValue::Promise(PromiseState::new_fulfilled(other.clone())));
                }
            }
        }
        // Race all promises (timers, sleep(), and concurrent HTTP ops) simultaneously!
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
            let now = Instant::now();
            let mut earliest_sleep: Option<Instant> = None;
            let mut has_pending_http = false;
            for p in &promises {
                let ready_op = {
                    let mut guard = p.lock();
                    match &mut *guard {
                        PromiseState::Fulfilled(v) => {
                            return Ok(JsValue::Promise(PromiseState::new_fulfilled(v.clone())));
                        }
                        PromiseState::Rejected { value, host_error } => {
                            return Ok(JsValue::Promise(PromiseState::new_rejected(
                                value.clone(),
                                host_error.clone(),
                            )));
                        }
                        PromiseState::Deferred { op, .. } => match op {
                            Some(DeferredPromiseOp::Sleep { fire_at, .. }) => {
                                if *fire_at <= now {
                                    op.take()
                                } else {
                                    earliest_sleep = Some(match earliest_sleep {
                                        Some(cur) => cur.min(*fire_at),
                                        None => *fire_at,
                                    });
                                    None
                                }
                            }
                            Some(DeferredPromiseOp::Http(http)) => {
                                if http.result.lock().is_some() {
                                    op.take()
                                } else {
                                    has_pending_http = true;
                                    None
                                }
                            }
                            None => None,
                        },
                        PromiseState::Pending { .. } => None,
                    }
                };
                match ready_op {
                    Some(DeferredPromiseOp::Sleep { timer_id, .. }) => {
                        self.host.timers.finish(timer_id);
                        self.settle_promise_fulfilled(p, JsValue::Undefined);
                        return Ok(JsValue::Promise(PromiseState::new_fulfilled(
                            JsValue::Undefined,
                        )));
                    }
                    Some(DeferredPromiseOp::Http(http_op)) => {
                        if let Some(bridge_res) = http_op.result.lock().take() {
                            match self.finalize_http_response(
                                bridge_res,
                                &http_op.sanitized,
                                http_op.response_config,
                            ) {
                                Ok(resp) => {
                                    self.settle_promise_fulfilled(p, resp.clone());
                                    return Ok(JsValue::Promise(PromiseState::new_fulfilled(resp)));
                                }
                                Err(err) if is_catchable(&err) => {
                                    let val = self.caught_from_error(&err);
                                    self.settle_promise_rejected(p, val.clone(), Some(err.clone()));
                                    return Ok(JsValue::Promise(PromiseState::new_rejected(
                                        val,
                                        Some(err),
                                    )));
                                }
                                Err(fatal) => return Err(fatal),
                            }
                        }
                    }
                    None => {}
                }
            }
            self.fire_due_timers(depth + 1).await?;
            // Re-check if firing timers settled a promise before sleeping.
            let any_settled = promises.iter().any(|p| {
                matches!(
                    &*p.lock(),
                    PromiseState::Fulfilled(_) | PromiseState::Rejected { .. }
                )
            });
            if any_settled {
                continue;
            }
            let next_timer = match (self.next_timer_instant(), earliest_sleep) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if !has_pending_http && next_timer.is_none() {
                return Ok(JsValue::Promise(PromiseState::new_pending()));
            }
            self.host.begin_wait();
            let notified = self.http_notify.notified();
            let rem = self.host.remaining_duration();
            if rem.is_zero() {
                self.cancel_all_timers();
                return Err(self.host.overall_timeout());
            }
            match next_timer {
                Some(next_at) => {
                    let wait = next_at.saturating_duration_since(Instant::now());
                    if !has_pending_http && wait > rem {
                        self.cancel_all_timers();
                        return Err(self.host.overall_timeout());
                    }
                    let cap = wait.min(rem);
                    if !cap.is_zero() {
                        tokio::select! {
                            () = notified => {}
                            () = tokio::time::sleep(cap) => {}
                        }
                    }
                }
                None => {
                    if tokio::time::timeout(rem, notified).await.is_err() {
                        self.cancel_all_timers();
                        return Err(self.host.overall_timeout());
                    }
                }
            }
        }
    }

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

    pub(super) fn call_weak_collection_method(
        &self,
        handle: &NativeHandle,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match handle {
            NativeHandle::WeakMap(entries_cell) => match method {
                "get" => {
                    let key = args.first().unwrap_or(&JsValue::Undefined);
                    let Some(addr) = key.object_identity_addr() else {
                        return Ok(JsValue::Undefined);
                    };
                    let guard = entries_cell.lock();
                    let val = self
                        .find_in_slice(&guard, |(k, _)| *k == addr)?
                        .and_then(|idx| guard.get(idx))
                        .map(|(_, v)| v.clone())
                        .unwrap_or(JsValue::Undefined);
                    Ok(val)
                }
                "has" => {
                    let key = args.first().unwrap_or(&JsValue::Undefined);
                    let Some(addr) = key.object_identity_addr() else {
                        return Ok(JsValue::Bool(false));
                    };
                    let guard = entries_cell.lock();
                    let found = self.find_in_slice(&guard, |(k, _)| *k == addr)?;
                    Ok(JsValue::Bool(found.is_some()))
                }
                "set" => {
                    let key = args.first().unwrap_or(&JsValue::Undefined);
                    let val = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                    let Some(addr) = key.object_identity_addr() else {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: Invalid value used as weak map key".to_string(),
                        ));
                    };
                    {
                        let mut guard = entries_cell.lock();
                        if let Some(idx) = self.find_in_slice(&guard, |(k, _)| *k == addr)? {
                            guard.edit(|entries| entries[idx].1 = val);
                        } else {
                            if guard.len() == guard.capacity() {
                                let growth = guard.capacity().max(4).saturating_mul(size_of::<(
                                    usize,
                                    JsValue,
                                )>(
                                ));
                                self.host.memory.ensure_room(growth)?;
                            }
                            guard.edit(|entries| entries.push((addr, val)));
                        }
                    }
                    self.host.memory.check()?;
                    Ok(JsValue::Native(NativeHandle::WeakMap(Arc::clone(
                        entries_cell,
                    ))))
                }
                "delete" => {
                    let key = args.first().unwrap_or(&JsValue::Undefined);
                    let Some(addr) = key.object_identity_addr() else {
                        return Ok(JsValue::Bool(false));
                    };
                    let mut guard = entries_cell.lock();
                    let before = guard.len();
                    if let Some(idx) = self.find_in_slice(&guard, |(k, _)| *k == addr)? {
                        guard.edit(|entries| {
                            entries.remove(idx);
                        });
                    }
                    Ok(JsValue::Bool(guard.len() < before))
                }
                _ => Err(callee.not_a_function()),
            },
            NativeHandle::WeakSet(values_cell) => match method {
                "has" => {
                    let key = args.first().unwrap_or(&JsValue::Undefined);
                    let Some(addr) = key.object_identity_addr() else {
                        return Ok(JsValue::Bool(false));
                    };
                    let guard = values_cell.lock();
                    let found = self.find_in_slice(&guard, |k| *k == addr)?;
                    Ok(JsValue::Bool(found.is_some()))
                }
                "add" => {
                    let key = args.first().unwrap_or(&JsValue::Undefined);
                    let Some(addr) = key.object_identity_addr() else {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: Invalid value used in weak set".to_string(),
                        ));
                    };
                    {
                        let mut guard = values_cell.lock();
                        if self.find_in_slice(&guard, |k| *k == addr)?.is_none() {
                            if guard.len() == guard.capacity() {
                                let growth =
                                    guard.capacity().max(4).saturating_mul(size_of::<usize>());
                                self.host.memory.ensure_room(growth)?;
                            }
                            guard.edit(|values| values.push(addr));
                        }
                    }
                    self.host.memory.check()?;
                    Ok(JsValue::Native(NativeHandle::WeakSet(Arc::clone(
                        values_cell,
                    ))))
                }
                "delete" => {
                    let key = args.first().unwrap_or(&JsValue::Undefined);
                    let Some(addr) = key.object_identity_addr() else {
                        return Ok(JsValue::Bool(false));
                    };
                    let mut guard = values_cell.lock();
                    let before = guard.len();
                    if let Some(idx) = self.find_in_slice(&guard, |k| *k == addr)? {
                        guard.edit(|values| {
                            values.remove(idx);
                        });
                    }
                    Ok(JsValue::Bool(guard.len() < before))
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
                    let target_obj = args.first().cloned().unwrap_or(JsValue::Undefined);
                    let handler_obj = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                    let proxy = JsValue::Native(NativeHandle::Proxy(Arc::new(ProxyData {
                        target: target_obj,
                        handler: handler_obj,
                    })));
                    let revoke = JsValue::Function(Arc::new(JsFunction {
                        name: Some("revoke".to_string()),
                        params: Arc::new(Vec::new()),
                        body: Arc::new(Vec::new()),
                        closure: EnvFrame::root(),
                        is_arrow: false,
                        is_async: false,
                        is_generator: false,
                        source: None,
                        bound_this: None,
                        bound_args: Vec::new(),
                        super_class: None,
                        prototype_obj: None,
                        props: Arc::new(OnceLock::new()),
                    }));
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
            NativeHandle::Generator(gen_cell) => match method {
                "next" => {
                    let mut guard = gen_cell.lock();
                    let mut res = JsObjectData::new();
                    if guard.done {
                        res.insert("value".to_string(), JsValue::Undefined);
                        res.insert("done".to_string(), JsValue::Bool(true));
                    } else if guard.index < guard.items.len() {
                        let v = guard.items[guard.index].clone();
                        guard.index += 1;
                        res.insert("value".to_string(), v);
                        res.insert("done".to_string(), JsValue::Bool(false));
                    } else {
                        guard.done = true;
                        let ret = std::mem::replace(&mut guard.return_value, JsValue::Undefined);
                        res.insert("value".to_string(), ret);
                        res.insert("done".to_string(), JsValue::Bool(true));
                    }
                    Ok(JsValue::object_data(res))
                }
                "return" => {
                    let mut guard = gen_cell.lock();
                    guard.done = true;
                    let val = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    let mut res = JsObjectData::new();
                    res.insert("value".to_string(), val);
                    res.insert("done".to_string(), JsValue::Bool(true));
                    Ok(JsValue::object_data(res))
                }
                "throw" => {
                    let mut guard = gen_cell.lock();
                    guard.done = true;
                    let err = args.into_iter().next().unwrap_or(JsValue::Undefined);
                    Err(self.throw_value(err))
                }
                _ => Err(callee.not_a_function()),
            },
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

//! Native namespace and host method dispatch (`Console`, `OneUptime`, `Crypto`, `JSON`, `Math`, `Object`, `Array`).

use super::*;

impl Evaluator {
    pub(super) async fn call_native_method(
        &self,
        handle: &NativeHandle,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match handle {
            NativeHandle::Console
            | NativeHandle::OneUptime
            | NativeHandle::Axios(_)
            | NativeHandle::Crypto
            | NativeHandle::Hash(_)
            | NativeHandle::RandomBytes(_) => {
                self.call_host_or_crypto_method(handle, method, args, callee)
                    .await
            }
            NativeHandle::Json => self.call_json_method(method, args, depth, callee).await,
            NativeHandle::Math => self.call_math_method(method, args, callee),
            NativeHandle::BuiltinFn(Builtin::String | Builtin::Number) => {
                self.call_string_or_number_ns_method(handle, method, args, depth, callee)
                    .await
            }
            NativeHandle::ObjectNs => {
                self.call_object_ns_method(method, args, depth, callee)
                    .await
            }
            NativeHandle::ArrayNs => self.call_array_ns_method(method, args, depth, callee).await,
            NativeHandle::PromiseNs => {
                self.call_promise_ns_method(method, args, depth, callee)
                    .await
            }
            NativeHandle::Date(_) | NativeHandle::DateNs => {
                self.call_date_native_method(handle, method, args, callee)
            }
            NativeHandle::Map(entries_cell) => {
                self.call_map_method(entries_cell, method, args, depth, callee)
                    .await
            }
            NativeHandle::Set(values_cell) => {
                self.call_set_method(values_cell, method, args, depth, callee)
                    .await
            }
            NativeHandle::WeakMap(_) | NativeHandle::WeakSet(_) => {
                self.call_weak_collection_method(handle, method, args, callee)
            }
            NativeHandle::SymbolNs
            | NativeHandle::BigIntNs
            | NativeHandle::ReflectNs
            | NativeHandle::ProxyNs => {
                self.call_meta_ns_method(handle, method, args, depth, callee)
                    .await
            }
            NativeHandle::ArrayBufferNs
            | NativeHandle::ArrayBuffer(_)
            | NativeHandle::TypedArrayNs(_)
            | NativeHandle::TypedArray(_)
            | NativeHandle::DataView(_)
            | NativeHandle::BufferNs
            | NativeHandle::IntlNs
            | NativeHandle::IntlFormat(_)
            | NativeHandle::Iterator(_)
            | NativeHandle::Generator(_)
            | NativeHandle::AsyncGenerator(_) => {
                self.call_binary_intl_or_gen_method(handle, method, args, depth, callee)
                    .await
            }
            NativeHandle::ValueMethod(_)
            | NativeHandle::NativeMethod(_)
            | NativeHandle::BuiltinFn(_)
            | NativeHandle::GlobalThis(_) => {
                self.call_bound_or_global_native_method(handle, method, args, depth, callee)
                    .await
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_host_or_crypto_method(
        &self,
        handle: &NativeHandle,
        method: &str,
        args: Vec<JsValue>,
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
                        .and_then(|attrs| match attrs {
                            js_json::JsValue::Object(attrs) => Some(Map::from(attrs)),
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
                self.call_axios_promise(defaults.as_deref(), method, args)
                    .await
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
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_json_method(
        &self,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "stringify" => {
                let value = args.first().cloned().unwrap_or(JsValue::Undefined);
                let replacer = args.get(1);
                let gap = json::gap_of(args.get(2));
                let replacer_fn = replacer.filter(|r| r.is_function());
                let whitelist: Option<Vec<String>> = match replacer {
                    Some(JsValue::Array(arr)) => Some(
                        arr.snapshot()
                            .into_iter()
                            .filter_map(|v| match v {
                                JsValue::String(s) => Some(s.to_string()),
                                JsValue::Number(n) => Some(JsValue::Number(n).to_js_string()),
                                _ => None,
                            })
                            .collect(),
                    ),
                    _ => None,
                };
                if replacer_fn.is_some() || value_has_to_json(&value) {
                    let transformed = self
                        .prepare_json_value(
                            &JsValue::empty_object(),
                            "",
                            value,
                            JsonPrepareOptions {
                                replacer: replacer_fn,
                                whitelist: whitelist.as_deref(),
                            },
                            &mut Vec::new(),
                            depth + 1,
                        )
                        .await?;
                    let room = self.host.memory.room();
                    let mut text = String::new();
                    match json::stringify_with_whitelist(
                        &mut text,
                        &transformed,
                        whitelist.as_deref(),
                        &gap,
                        room,
                    ) {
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
                        Err(json::StringifyError::BigInt) => {
                            drop(text);
                            Err(SandboxError::RuntimeError(
                                "TypeError: Do not know how to serialize a BigInt".to_string(),
                            ))
                        }
                    }
                } else {
                    let room = self.host.memory.room();
                    let mut text = String::new();
                    match json::stringify_with_whitelist(
                        &mut text,
                        &value,
                        whitelist.as_deref(),
                        &gap,
                        room,
                    ) {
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
                        Err(json::StringifyError::BigInt) => {
                            drop(text);
                            Err(SandboxError::RuntimeError(
                                "TypeError: Do not know how to serialize a BigInt".to_string(),
                            ))
                        }
                    }
                }
            }
            "parse" => {
                let parsed = match args.first().unwrap_or(&JsValue::Undefined) {
                    JsValue::String(text) => json::parse(text, &self.host.memory),
                    other => json::parse(&other.to_js_string(), &self.host.memory),
                };
                let val = parsed.map_err(json::ParseError::into_sandbox_error)?;
                if let Some(reviver) = args.get(1).filter(|f| f.is_function()) {
                    let root = JsValue::object_from_entries([("".to_string(), val)]);
                    return self.revive_json_value(&root, "", reviver, depth + 1).await;
                }
                Ok(val)
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) fn call_math_method(
        &self,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let n = args.first().map(JsValue::to_number).unwrap_or(f64::NAN);
        let out = match method {
            "abs" => n.abs(),
            "floor" => n.floor(),
            "ceil" => n.ceil(),
            "round" => js_round(n),
            "trunc" => n.trunc(),
            "sqrt" => n.sqrt(),
            "cbrt" => n.cbrt(),
            "pow" => js_pow(n, args.get(1).map_or(f64::NAN, JsValue::to_number)),
            "log" => n.ln(),
            "log2" => n.log2(),
            "log10" => n.log10(),
            "log1p" => n.ln_1p(),
            "exp" => n.exp(),
            "expm1" => n.exp_m1(),
            "sin" => n.sin(),
            "cos" => n.cos(),
            "tan" => n.tan(),
            "asin" => n.asin(),
            "acos" => n.acos(),
            "atan" => n.atan(),
            "atan2" => n.atan2(args.get(1).map_or(f64::NAN, JsValue::to_number)),
            "sinh" => n.sinh(),
            "cosh" => n.cosh(),
            "tanh" => n.tanh(),
            "asinh" => n.asinh(),
            "acosh" => n.acosh(),
            "atanh" => n.atanh(),
            "fround" => f64::from(n as f32),
            "imul" => {
                let a = to_int32(args.first().unwrap_or(&JsValue::Undefined));
                let b = to_int32(args.get(1).unwrap_or(&JsValue::Undefined));
                f64::from(a.wrapping_mul(b))
            }
            "clz32" => {
                let a = to_uint32(args.first().unwrap_or(&JsValue::Undefined));
                f64::from(a.leading_zeros())
            }
            "hypot" => {
                if args.is_empty() {
                    0.0
                } else {
                    let nums: Vec<f64> = args.iter().map(JsValue::to_number).collect();
                    if nums.iter().any(|x| x.is_infinite()) {
                        f64::INFINITY
                    } else if nums.iter().any(|x| x.is_nan()) {
                        f64::NAN
                    } else {
                        let max_abs = nums.iter().map(|x| x.abs()).fold(0.0f64, f64::max);
                        if max_abs == 0.0 {
                            0.0
                        } else {
                            max_abs
                                * nums
                                    .iter()
                                    .map(|x| (x / max_abs).powi(2))
                                    .sum::<f64>()
                                    .sqrt()
                        }
                    }
                }
            }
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
            "max" => args
                .iter()
                .map(JsValue::to_number)
                .fold(f64::NEG_INFINITY, |most, n| {
                    if most.is_nan() || n.is_nan() {
                        f64::NAN
                    } else if n > most || (n == most && most.is_sign_negative()) {
                        n
                    } else {
                        most
                    }
                }),
            "random" => rand::random::<f64>(),
            _ => return Err(callee.not_a_function()),
        };
        Ok(JsValue::Number(out))
    }

    pub(super) async fn call_string_or_number_ns_method(
        &self,
        handle: &NativeHandle,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        if matches!(method, "call" | "apply" | "bind" | "toString") {
            return self
                .call_bound_or_global_native_method(handle, method, args, depth, callee)
                .await;
        }
        match handle {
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
                "raw" => {
                    let template = args.first().unwrap_or(&JsValue::Undefined);
                    let raw_val = self.get_property_async(template, "raw", depth + 1).await?;
                    let raw_len = self
                        .get_property_async(&raw_val, "length", depth + 1)
                        .await?
                        .to_number()
                        .max(0.0) as usize;
                    let mut out = String::new();
                    for i in 0..raw_len {
                        let seg = self
                            .get_index_async(&raw_val, &JsValue::Number(i as f64), depth + 1)
                            .await?
                            .to_js_string();
                        out.push_str(&seg);
                        if i + 1 < raw_len {
                            if let Some(sub) = args.get(i + 1) {
                                out.push_str(&sub.to_js_string());
                            }
                        }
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
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_object_ns_method(
        &self,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
            "keys"
            | "values"
            | "entries"
            | "getOwnPropertyNames"
            | "getOwnPropertySymbols"
            | "getOwnPropertyDescriptor"
            | "getOwnPropertyDescriptors"
            | "defineProperties"
            | "hasOwn"
            | "groupBy" => {
                self.call_object_ns_inspection(method, args, depth, callee)
                    .await
            }
            _ => {
                self.call_object_ns_mutation(method, args, depth, callee)
                    .await
            }
        }
    }

    pub(super) async fn call_object_ns_inspection(
        &self,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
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
                            .filter(|k| !is_symbol_property_key(k))
                            .map(JsValue::string)
                            .collect(),
                    )),
                    JsValue::Array(cell) => {
                        let len = cell.len();
                        let mut keys: Vec<JsValue> =
                            (0..len).map(|i| JsValue::string(i.to_string())).collect();
                        keys.push(JsValue::string("length"));
                        if let Some(extra) = cell.lock().extra.as_ref() {
                            for k in extra.keys() {
                                if !is_symbol_property_key(k) {
                                    keys.push(JsValue::string(k.clone()));
                                }
                            }
                        }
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
            "getOwnPropertySymbols" => {
                let val = args.first().unwrap_or(&JsValue::Undefined);
                match val {
                    JsValue::Null | JsValue::Undefined => Err(not_an_object()),
                    JsValue::Object(cell) => Ok(JsValue::array(
                        cell.lock()
                            .all_own_keys_cloned()
                            .into_iter()
                            .filter_map(|k| JsSymbol::from_property_key(&k).map(JsValue::Symbol))
                            .collect(),
                    )),
                    _ => Ok(JsValue::array(Vec::new())),
                }
            }
            "getOwnPropertyDescriptor" => {
                let obj = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined).to_property_key();
                Ok(build_property_descriptor(obj, &key))
            }
            "getOwnPropertyDescriptors" => {
                let obj = args.first().unwrap_or(&JsValue::Undefined);
                match obj {
                    JsValue::Null | JsValue::Undefined => Err(not_an_object()),
                    JsValue::Object(cell) => {
                        let keys = cell.lock().all_own_keys_cloned();
                        let mut out = JsObjectData::new();
                        for k in keys {
                            out.insert(k.clone(), build_property_descriptor(obj, &k));
                        }
                        Ok(JsValue::object_data(out))
                    }
                    _ => Ok(JsValue::empty_object()),
                }
            }
            "defineProperties" => {
                let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                let props = args.get(1).cloned().unwrap_or(JsValue::Undefined);
                let JsValue::Object(cell) = &target else {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: Object.defineProperties called on non-object".to_string(),
                    ));
                };
                if let JsValue::Object(props_cell) = props {
                    let entries = props_cell.lock().enumerable_entries_cloned();
                    for (k, desc) in entries {
                        apply_property_descriptor(cell, k, desc)?;
                    }
                }
                Ok(target)
            }
            "hasOwn" => {
                let obj = args.first().unwrap_or(&JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined).to_property_key();
                match obj {
                    JsValue::Null | JsValue::Undefined => Err(not_an_object()),
                    JsValue::Object(cell) => Ok(JsValue::Bool(cell.contains_key(&key))),
                    JsValue::Array(cell) => Ok(JsValue::Bool(
                        key == "length"
                            || array_index(&JsValue::string(key.clone()))
                                .is_some_and(|i| i < cell.len())
                            || cell.lock().get_extra(&key).is_some(),
                    )),
                    _ => Ok(JsValue::Bool(false)),
                }
            }
            "groupBy" => {
                let source = args.first().cloned().unwrap_or(JsValue::Undefined);
                let cb = callback(args.get(1))?.clone();
                let items = self
                    .iterated_async(source.clone(), false, depth + 1)
                    .await?
                    .ok_or_else(|| not_iterable_value(&source))?;
                let mut grouped = JsObjectData::with_proto(ObjectProto::Null);
                for (idx, item) in items.into_iter().enumerate() {
                    let key = self
                        .call_value(
                            &cb,
                            JsValue::Undefined,
                            vec![item.clone(), JsValue::Number(idx as f64)],
                            depth + 1,
                            Callee::Callback(&cb),
                        )
                        .await?
                        .to_property_key();
                    if let Some(JsValue::Array(arr)) = grouped.get(&key) {
                        arr.push_all(vec![item]);
                    } else {
                        grouped.insert(key, JsValue::array(vec![item]));
                    }
                }
                Ok(JsValue::object_data(grouped))
            }
            _ => Err(callee.not_a_function()),
        }
    }

    pub(super) async fn call_object_ns_mutation(
        &self,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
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
                        self.iterated_async(source, false, depth + 1)
                            .await?
                            .ok_or(unread)?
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
                            "TypeError: Object prototype may only be an Object or null".to_string(),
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
                            Some(SuperClass::Error(name)) => {
                                JsValue::Native(NativeHandle::Prototype(BuiltinProto::Error(name)))
                            }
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
                    let is_cyclic = matches!(&proto, ObjectProto::Custom(proto)
                        if SharedCell::ptr_eq(proto, cell) || proto.inherits_from(cell));
                    if is_cyclic {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: Cyclic __proto__ value".to_string(),
                        ));
                    }
                    cell.edit(|d| d.proto = proto);
                }
                Ok(obj)
            }
            "defineProperty" => {
                let target = args.first().cloned().unwrap_or(JsValue::Undefined);
                let key = args.get(1).unwrap_or(&JsValue::Undefined).to_property_key();
                let desc = args.get(2).cloned().unwrap_or(JsValue::Undefined);
                let JsValue::Object(cell) = &target else {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: Object.defineProperty called on non-object".to_string(),
                    ));
                };
                apply_property_descriptor(cell, key, desc)?;
                Ok(target)
            }
            "freeze" => {
                let target = args.into_iter().next().unwrap_or(JsValue::Undefined);
                if let JsValue::Object(cell) = &target {
                    cell.edit(JsObjectData::freeze);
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
            "seal" => {
                let target = args.into_iter().next().unwrap_or(JsValue::Undefined);
                if let JsValue::Object(cell) = &target {
                    cell.edit(JsObjectData::seal);
                }
                Ok(target)
            }
            "isSealed" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                Ok(JsValue::Bool(match target {
                    JsValue::Object(cell) => cell.lock().is_sealed(),
                    JsValue::Array(_) => false,
                    _ => true,
                }))
            }
            "preventExtensions" => {
                let target = args.into_iter().next().unwrap_or(JsValue::Undefined);
                if let JsValue::Object(cell) = &target {
                    cell.edit(JsObjectData::prevent_extensions);
                }
                Ok(target)
            }
            "isExtensible" => {
                let target = args.first().unwrap_or(&JsValue::Undefined);
                Ok(JsValue::Bool(match target {
                    JsValue::Object(cell) => cell.lock().is_extensible(),
                    JsValue::Array(_) | JsValue::Function(_) => true,
                    _ => false,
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
        }
    }

    pub(super) async fn call_array_ns_method(
        &self,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        match method {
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
                if matches!(source, JsValue::Null | JsValue::Undefined) {
                    return Err(not_iterable_value(&source));
                }
                let iterated = self
                    .iterated_async(source.clone(), false, depth + 1)
                    .await?;
                let items: Vec<JsValue> = match (iterated, source) {
                    (Some(items), _) => items,
                    (None, JsValue::Object(cell)) => {
                        let length = cell.get("length").as_ref().map_or(0.0, JsValue::to_number);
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
                            .map(|index| cell.get(&index.to_string()).unwrap_or(JsValue::Undefined))
                            .collect()
                    }
                    _ => Vec::new(),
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
        }
    }
}

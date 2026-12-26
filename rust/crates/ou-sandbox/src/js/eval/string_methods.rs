//! HTTP/Axios bridge, `Buffer`/bytes methods, iteration helpers, and `String.prototype` methods.

use super::event_loop::{Answering, PendingRequest, RequestAnswer};
use super::*;
use crate::js::by_deadline;

impl Evaluator {
    pub(super) async fn call_axios_promise(
        &self,
        defaults: Option<&JsValue>,
        method_name: &str,
        args: Vec<JsValue>,
    ) -> Result<JsValue, SandboxError> {
        if method_name == "isAxiosError" {
            return Ok(JsValue::Bool(matches!(
                args.first(),
                Some(JsValue::Object(cell))
                    if matches!(cell.get("isAxiosError"), Some(JsValue::Bool(true)))
            )));
        }
        if method_name == "create" {
            let given = args.first().filter(|given| given.is_truthy());
            if let Some(path) = given.and_then(|given| given.function_path("defaults")) {
                return Err(axios::function_refused(&path));
            }
            let merged = axios::merge_config(defaults, given);
            return Ok(JsValue::Native(NativeHandle::Axios(merged.map(Arc::new))));
        }
        Ok(JsValue::Promise(
            match self.send_request(defaults, method_name, args) {
                Ok(promise) => promise,
                Err(error) => {
                    let promise = JsPromise::pending();
                    self.settle(&promise, Err(self.rejection(error)?));
                    promise
                }
            },
        ))
    }

    /// Sends a request on its way. Gives the promise of its answer.
    fn send_request(
        &self,
        defaults: Option<&JsValue>,
        method_name: &str,
        args: Vec<JsValue>,
    ) -> Result<Arc<JsPromise>, SandboxError> {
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
        // An address made of an array's text the run had no room for is no
        // address to send to.
        self.host.memory.check()?;
        let merged_config = axios::merge_config(defaults, given_config);
        let raw_config_val = merged_config.as_ref();

        let function_at = raw_body_val
            .and_then(|body| body.function_path("data"))
            .or_else(|| raw_config_val.and_then(|config| config.function_path("config")));
        if let Some(path) = function_at {
            return Err(axios::function_refused(&path));
        }
        let data_json = match raw_body_val.filter(|body| body.is_truthy()) {
            Some(body) => body.to_json(&self.host.memory)?.map(Value::from),
            None => None,
        };
        let config_json = match raw_config_val {
            Some(config) => config.to_json(&self.host.memory)?.map(Value::from),
            None => None,
        };
        let config_map: Option<&Map<String, Value>> =
            config_json.as_ref().and_then(Value::as_object);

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
        let in_flight_guard = self.host.http_budget.reserve_request(call)?;

        let mut sanitized = validate_and_strip_config(config_map)?;
        let (effective_url, mut target) =
            resolve_request_target(&lower_method, positional_url.as_deref(), config_map)?;
        let response_config =
            axios::response_config(&lower_method, config_map, &target, &sanitized);

        let query = query_of_config(config_map, &self.host.http_budget)?;
        let final_url = if query.is_empty() {
            effective_url
        } else {
            target.query_pairs_mut().extend_pairs(query);
            target.into()
        };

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

        // Pick raw JsValue body directly so JS object key insertion order is preserved!
        let config_data_js: Option<JsValue> = if has_body_arg {
            None
        } else if let Some(JsValue::Object(cfg_cell)) = raw_config_val {
            cfg_cell.get("data")
        } else {
            None
        };
        // `post`, `put` and `patch` send no body for `null`, `0`, `false` and
        // an empty text, as VMRunner's did; a config's `data` is sent as it is.
        let body_js: Option<&JsValue> = if has_body_arg {
            raw_body_val.filter(|body| body.is_truthy())
        } else {
            config_data_js.as_ref()
        };

        let mut headers = std::mem::take(&mut sanitized.headers);
        let body_bytes =
            builtins::encode_axios_body(body_js, &mut headers, &effective_verb, &self.host)?;

        if body_bytes
            .as_ref()
            .is_some_and(|body| body.len() > sanitized.max_body_length)
        {
            return Err(SandboxError::HttpError(
                "Request body larger than maxBodyLength limit".to_string(),
            ));
        }

        let sent_bytes = final_url.len() + body_bytes.as_ref().map_or(0, Vec::len);
        self.host.memory.send_or_read(sent_bytes)?;

        let remaining_ms = self.host.remaining_duration().as_millis() as u64;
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
            // The script's own time stands still while it waits for memory.
            timeout_ms: remaining_ms
                .saturating_add(self.host.memory.longest_wait().as_millis() as u64)
                .max(1),
            max_response_bytes: remaining_resp.min(sanitized.max_content_length),
            reject_unauthorized: sanitized.reject_unauthorized,
            tls_options: sanitized.tls_options.clone(),
            connect_within_ms: request_timeout.unwrap_or(remaining_ms),
        };

        // The request goes on while the script does: many can be on their way
        // at once, and a timer can come before any of them.
        let answer = Arc::new(Mutex::new(None));
        let answering = Answering {
            place: Arc::clone(&answer),
            answered: Arc::clone(&self.answered),
        };
        let bridge = Arc::clone(&self.host.http_bridge);
        let budget = Arc::clone(&self.host.http_budget);
        let memory = Arc::clone(&self.host.memory);
        let sent = tokio::spawn(async move {
            let _in_flight = in_flight_guard;
            let asked = bridge.execute_within(req, budget.answers());
            let result = match request_timeout.map(Duration::from_millis) {
                Some(timeout) => {
                    let (sent_at, waited) = (Instant::now(), memory.waited());
                    let deadline = || sent_at + timeout + memory.waited().saturating_sub(waited);
                    by_deadline(deadline, asked)
                        .await
                        .unwrap_or(Err(SandboxError::HttpError(timeout_message)))
                }
                None => asked.await,
            };
            *answering.place.lock() = Some(RequestAnswer {
                at: Instant::now(),
                result,
            });
        });
        let promise = JsPromise::pending();
        self.requests.lock().push(PendingRequest {
            promise: Arc::clone(&promise),
            answer,
            abort: sent.abort_handle(),
            sanitized,
            response_config,
        });
        Ok(promise)
    }

    pub(super) fn finalize_http_response(
        &self,
        answer: Result<HttpBridgeAnswer, SandboxError>,
        sanitized: &SanitizedAxiosConfig,
        response_config: JsValue,
    ) -> Result<JsValue, SandboxError> {
        let HttpBridgeAnswer {
            response,
            is_counted,
        } = answer?;
        let HttpBridgeResponse {
            status,
            status_text,
            headers,
            body,
            body_failure,
        } = response;
        let refusal = if is_counted {
            refusal_of(body.len(), body_failure)
        } else {
            self.host.http_budget.charge_response(
                body.len(),
                body_failure,
                sanitized.max_content_length,
            )
        };
        let body = refusal.as_ref().map_or(body, |_| Vec::new());
        self.host.memory.ensure_room(body.len())?;

        let mut out = JsObjectData::new();
        out.insert("status".to_string(), JsValue::Number(f64::from(status)));
        out.insert("statusText".to_string(), JsValue::string(status_text));
        out.insert("headers".to_string(), axios::header_object(&headers));
        out.insert("config".to_string(), response_config.clone());
        out.insert("request".to_string(), axios::opaque_request());
        match axios::response_data(body, sanitized, &self.host.memory) {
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
                let response = JsValue::object_data(out);
                let error = axios::error(name, message, code, status, response_config, response);
                return Err(self.throw_value(error));
            }
        }
        let response = JsValue::object_data(out);
        if let Some(message) = refusal {
            let error = axios::body_error(&message, status, response_config, response);
            return Err(self.throw_value(error));
        }
        if sanitized.accepts_status(status) {
            return Ok(response);
        }
        Err(self.throw_value(axios::status_error(status, response_config, response)))
    }

    pub(super) fn call_bytes_method(
        &self,
        bytes: &JsValue,
        method: &str,
        args: &[JsValue],
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let JsValue::Bytes(raw) = bytes else {
            return Err(callee.not_a_function());
        };
        match method {
            "toString" => {
                // `Uint8Array.prototype.toString` ignores arguments and joins bytes as decimal.
                let text = bytes.to_js_string();
                self.host.memory.ensure_room(text.len())?;
                Ok(JsValue::string(text))
            }
            "slice" | "subarray" => {
                let (start, end) = slice_bounds(raw.len(), args, true);
                let slice = raw.get(start..end).unwrap_or_default().to_vec();
                Ok(JsValue::bytes(slice))
            }
            "keys" => self.iterator_of_items(JsValue::Bytes(raw.clone()), Part::Keys),
            "values" => self.iterator_of_items(JsValue::Bytes(raw.clone()), Part::Values),
            "entries" => self.iterator_of_items(JsValue::Bytes(raw.clone()), Part::Entries),
            "toJSON" => {
                let mut out = JsObjectData::new();
                out.insert("type".to_string(), JsValue::string("Buffer"));
                out.insert(
                    "data".to_string(),
                    JsValue::array(raw.iter().map(|b| JsValue::Number(f64::from(*b))).collect()),
                );
                Ok(JsValue::object_data(out))
            }
            _ => Err(callee.not_a_function()),
        }
    }

    /// Every item of a built-in value that is no iterator.
    pub(super) fn iterated(&self, value: JsValue) -> Result<Option<Vec<JsValue>>, SandboxError> {
        Ok(Some(match value {
            JsValue::Array(cell) => cell.snapshot(),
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
            JsValue::Native(NativeHandle::Set(values)) => {
                let count = values.lock().size();
                self.charge_scan_count(count)?;
                self.host
                    .memory
                    .ensure_room(count.saturating_mul(size_of::<JsValue>()))?;
                ListIterator::over_set(&values, Part::Values).collect()
            }
            JsValue::Native(NativeHandle::Map(entries)) => {
                let count = entries.lock().size();
                self.charge_scan_count(count)?;
                self.host
                    .memory
                    .ensure_room(count.saturating_mul(size_of::<JsValue>().saturating_mul(3)))?;
                ListIterator::over_map(&entries, Part::Entries).collect()
            }
            JsValue::Native(NativeHandle::TypedArray(ta)) => {
                self.charge_scan_count(ta.length)?;
                self.host
                    .memory
                    .ensure_room(ta.length.saturating_mul(size_of::<JsValue>()))?;
                let bytes = ta.buffer.lock();
                (0..ta.length)
                    .map(|i| ta.kind.read_element(&bytes, ta.byte_offset, i))
                    .collect()
            }
            _ => return Ok(None),
        }))
    }

    pub(super) fn own_entries(
        &self,
        value: &JsValue,
    ) -> Result<Vec<(String, JsValue)>, SandboxError> {
        match value {
            JsValue::Null | JsValue::Undefined => Err(not_an_object()),
            JsValue::Object(cell) => Ok(cell
                .lock()
                .enumerable_entries_cloned()
                .into_iter()
                .filter(|(k, _)| !is_symbol_property_key(k))
                .collect()),
            JsValue::Native(NativeHandle::Proxy(p)) => self.own_entries(&p.target),
            JsValue::Native(NativeHandle::TypedArray(ta)) => {
                let count = ta.length;
                self.ensure_room_for_strings(count.saturating_mul(10), count.saturating_mul(2))?;
                let bytes = ta.buffer.lock();
                Ok((0..count)
                    .map(|i| {
                        (
                            i.to_string(),
                            ta.kind.read_element(&bytes, ta.byte_offset, i),
                        )
                    })
                    .collect())
            }
            JsValue::Array(cell) => {
                let items = cell.snapshot();
                let count = items.len();
                self.ensure_room_for_strings(count.saturating_mul(10), count.saturating_mul(2))?;
                Ok(items
                    .into_iter()
                    .enumerate()
                    .map(|(index, element)| (index.to_string(), element))
                    .collect())
            }
            JsValue::String(text) => {
                let count = utf16_len(text);
                self.ensure_room_for_strings(count.saturating_mul(10), count.saturating_mul(2))?;
                Ok(utf16_units_as_strings(text)
                    .enumerate()
                    .map(|(index, unit)| (index.to_string(), JsValue::string(unit)))
                    .collect())
            }
            JsValue::Bytes(bytes) => {
                let count = bytes.len();
                self.ensure_room_for_strings(count.saturating_mul(10), count.saturating_mul(2))?;
                Ok(bytes
                    .iter()
                    .enumerate()
                    .map(|(index, byte)| (index.to_string(), JsValue::Number(f64::from(*byte))))
                    .collect())
            }
            _ => Ok(Vec::new()),
        }
    }

    pub(super) fn chars_of(&self, s: &str) -> Result<Vec<JsValue>, SandboxError> {
        self.ensure_room_for_strings(s.len(), s.chars().count())?;
        Ok(s.chars().map(|c| JsValue::string(c.to_string())).collect())
    }

    /// The names "0", "1" and so on of the first `count` places of a list.
    pub(super) fn names_of_places(&self, count: usize) -> Result<Vec<JsValue>, SandboxError> {
        self.ensure_room_for_strings(count.saturating_mul(10), count)?;
        Ok((0..count)
            .map(|place| JsValue::string(place.to_string()))
            .collect())
    }

    /// Adds the text of `value` to `out`, which holds no more than the script has memory for.
    pub(super) fn push_text_of(
        &self,
        out: &mut String,
        value: &JsValue,
    ) -> Result<(), SandboxError> {
        let memory = &self.host.memory;
        value
            .write_js_string(out, memory.room())
            .map_err(|needed| memory.out_of_room(needed))
    }

    pub(super) fn ensure_room_for_strings(
        &self,
        bytes: usize,
        count: usize,
    ) -> Result<(), SandboxError> {
        let each = size_of::<JsValue>().saturating_add(Tracked::<String>::HOLDER_BYTES);
        self.host
            .memory
            .ensure_room(bytes.saturating_add(count.saturating_mul(each)))
    }

    pub(super) async fn call_string_method(
        &self,
        s: &str,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        Ok(match method {
            "trim" => JsValue::string(s.trim().to_string()),
            "trimStart" | "trimLeft" => JsValue::string(s.trim_start().to_string()),
            "trimEnd" | "trimRight" => JsValue::string(s.trim_end().to_string()),
            "toLowerCase" | "toLocaleLowerCase" => JsValue::string(s.to_lowercase()),
            "toUpperCase" | "toLocaleUpperCase" => JsValue::string(s.to_uppercase()),
            "localeCompare" => {
                let other = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                let ord = s
                    .to_lowercase()
                    .cmp(&other.to_lowercase())
                    .then_with(|| s.cmp(&other));
                JsValue::Number(match ord {
                    Ordering::Less => -1.0,
                    Ordering::Equal => 0.0,
                    Ordering::Greater => 1.0,
                })
            }
            "normalize" => {
                let form = args
                    .first()
                    .filter(|v| !matches!(v, JsValue::Undefined))
                    .map(JsValue::to_js_string)
                    .unwrap_or_else(|| "NFC".to_string());
                if !matches!(form.as_str(), "NFC" | "NFD" | "NFKC" | "NFKD") {
                    return Err(SandboxError::RuntimeError(
                        "RangeError: The normalization form should be one of NFC, NFD, NFKC, NFKD."
                            .to_string(),
                    ));
                }
                JsValue::string(s.to_string())
            }
            "toString" | "valueOf" => JsValue::string(s.to_string()),
            "charAt" => {
                let idx = args.first().map_or(0.0, JsValue::to_number);
                let out = if idx.is_finite() && idx >= 0.0 {
                    char_string_at(s, idx as usize).unwrap_or_default()
                } else {
                    String::new()
                };
                JsValue::string(out)
            }
            "charCodeAt" => {
                let idx = args.first().map_or(0.0, JsValue::to_number);
                let val = if idx.is_finite() && idx >= 0.0 {
                    code_unit_at(s, idx as usize).map_or(f64::NAN, f64::from)
                } else {
                    f64::NAN
                };
                JsValue::Number(val)
            }
            "codePointAt" => {
                let idx = args.first().map_or(0.0, JsValue::to_number);
                if idx.is_finite() && idx >= 0.0 {
                    code_point_at(s, idx as usize)
                        .map_or(JsValue::Undefined, |cp| JsValue::Number(f64::from(cp)))
                } else {
                    JsValue::Undefined
                }
            }
            "at" => {
                let len = utf16_len(s) as isize;
                let idx = args.first().map_or(0, |v| v.to_number() as isize);
                let resolved = if idx < 0 { len + idx } else { idx };
                if resolved >= 0 && resolved < len {
                    char_string_at(s, resolved as usize)
                        .map(JsValue::string)
                        .unwrap_or(JsValue::Undefined)
                } else {
                    JsValue::Undefined
                }
            }
            "includes" | "indexOf" => {
                if method == "includes" && matches!(args.first(), Some(JsValue::RegExp(_))) {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: First argument to String.prototype.includes must not be a regular expression"
                            .to_string(),
                    ));
                }
                let needle = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                let from = utf16_position(s, args.get(1), 0);
                let found = utf16_index_of(s, &needle, from);
                match (method, found) {
                    ("includes", found) => JsValue::Bool(found.is_some()),
                    (_, Some(index)) => JsValue::Number(index as f64),
                    (_, None) => JsValue::Number(-1.0),
                }
            }
            "lastIndexOf" => {
                let needle = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                let from = match args.get(1) {
                    None | Some(JsValue::Undefined) => None,
                    Some(v) => {
                        let n = v.to_number();
                        if n.is_nan() {
                            None
                        } else if n <= 0.0 {
                            Some(0)
                        } else {
                            Some((n as usize).min(utf16_len(s)))
                        }
                    }
                };
                match utf16_last_index_of(s, &needle, from) {
                    Some(idx) => JsValue::Number(idx as f64),
                    None => JsValue::Number(-1.0),
                }
            }
            "startsWith" => {
                if matches!(args.first(), Some(JsValue::RegExp(_))) {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: First argument to String.prototype.startsWith must not be a regular expression"
                            .to_string(),
                    ));
                }
                let needle = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                let from = utf16_position(s, args.get(1), 0);
                JsValue::Bool(utf16_starts_with(s, &needle, from))
            }
            "endsWith" => {
                if matches!(args.first(), Some(JsValue::RegExp(_))) {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: First argument to String.prototype.endsWith must not be a regular expression"
                            .to_string(),
                    ));
                }
                let needle = args.first().unwrap_or(&JsValue::Undefined).to_js_string();
                let end = utf16_position(s, args.get(1), usize::MAX);
                JsValue::Bool(utf16_ends_with(s, &needle, end))
            }
            "padStart" | "padEnd" => {
                let target_len = args.first().map_or(0.0, JsValue::to_number).max(0.0) as usize;
                let cur_len = utf16_len(s);
                if target_len <= cur_len {
                    return Ok(JsValue::string(s.to_string()));
                }
                let pad_str = match args.get(1) {
                    None | Some(JsValue::Undefined) => " ".to_string(),
                    Some(v) => v.to_js_string(),
                };
                if pad_str.is_empty() {
                    return Ok(JsValue::string(s.to_string()));
                }
                let fill_len = target_len - cur_len;
                let pad_unit_len = utf16_len(&pad_str).max(1);
                let repeats = fill_len.div_ceil(pad_unit_len);
                let total_bytes = s
                    .len()
                    .saturating_add(pad_str.len().saturating_mul(repeats));
                self.host.memory.ensure_room(total_bytes)?;
                let repeated = pad_str.repeat(repeats);
                let filler = utf16_slice(&repeated, 0, fill_len);
                let out = if method == "padStart" {
                    format!("{filler}{s}")
                } else {
                    format!("{s}{filler}")
                };
                JsValue::string(out)
            }
            "match" | "matchAll" | "search" | "split" => {
                return self
                    .call_string_regex_or_split(s, method, args, callee)
                    .await;
            }
            "replace" | "replaceAll" => {
                return self.call_string_replace(s, method, args, depth).await;
            }
            "repeat" => {
                let count = args.first().map_or(0.0, JsValue::to_number);
                if count.is_infinite() || count <= -1.0 {
                    return Err(SandboxError::RuntimeError(format!(
                        "RangeError: Invalid count value: {}",
                        JsValue::Number(count).to_js_string()
                    )));
                }
                let count = count as usize;
                let total = s.len().saturating_mul(count);
                self.host.memory.ensure_room(total)?;
                JsValue::string(s.repeat(count))
            }
            "slice" | "substring" => {
                let len = utf16_len(s);
                let (start, end) = slice_bounds(len, &args, method == "slice");
                let (start, end) = if method == "substring" && start > end {
                    (end, start)
                } else {
                    (start, end)
                };
                JsValue::string(utf16_slice(s, start, end))
            }
            "substr" => {
                let len = utf16_len(s) as isize;
                let raw_start = args.first().map_or(0, |v| v.to_number() as isize);
                let start = if raw_start < 0 {
                    (len + raw_start).max(0) as usize
                } else {
                    raw_start.min(len) as usize
                };
                let count = match args.get(1) {
                    None | Some(JsValue::Undefined) => (len as usize).saturating_sub(start),
                    Some(v) => {
                        (v.to_number().max(0.0) as usize).min((len as usize).saturating_sub(start))
                    }
                };
                JsValue::string(utf16_slice(s, start, start.saturating_add(count)))
            }
            "concat" => {
                let mut out = String::new();
                push_str_bounded(&mut out, s, &self.host.memory)?;
                for value in &args {
                    self.push_text_of(&mut out, value)?;
                }
                JsValue::string(out)
            }
            _ => return Err(callee.not_a_function()),
        })
    }

    pub(super) async fn call_string_regex_or_split(
        &self,
        s: &str,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        Ok(match method {
            "match" => {
                let re = match args.first() {
                    Some(JsValue::RegExp(re)) => Arc::clone(re),
                    None | Some(JsValue::Undefined) => JsRegExp::compile("", "")?,
                    Some(v) => JsRegExp::compile_with_host(&v.to_js_string(), "", &self.host)?,
                };
                if re.global {
                    re.set_last_index(0);
                    let mut out = Vec::new();
                    let mut matches = re.matches(s, Some(&self.host));
                    while let Some(m) = matches.next_match()? {
                        out.push(JsValue::string(&s[m.byte_start..m.byte_end]));
                    }
                    if out.is_empty() {
                        JsValue::Null
                    } else {
                        JsValue::array(out)
                    }
                } else {
                    match re.exec_with_host(s, &self.host)? {
                        Some(m) => match_to_js_array(m, JsValue::string(s)),
                        None => JsValue::Null,
                    }
                }
            }
            "[Symbol.iterator]" => {
                ListIterator::over("String Iterator", self.chars_of(s)?).into_value()
            }
            "matchAll" => {
                let re = match args.first() {
                    Some(JsValue::RegExp(re)) => {
                        if !re.global {
                            return Err(SandboxError::RuntimeError(
                                "TypeError: String.prototype.matchAll called with a non-global RegExp argument"
                                    .to_string(),
                            ));
                        }
                        Arc::clone(re)
                    }
                    None | Some(JsValue::Undefined) => JsRegExp::compile("", "g")?,
                    Some(v) => JsRegExp::compile_with_host(&v.to_js_string(), "g", &self.host)?,
                };
                let input = JsValue::string(s);
                let mut items = Vec::new();
                let mut matches = re.matches(s, Some(&self.host));
                while let Some(m) = matches.next_match()? {
                    items.push(match_to_js_array(m, input.clone()));
                }
                ListIterator::over("RegExp String Iterator", items).into_value()
            }
            "search" => {
                let re = match args.first() {
                    Some(JsValue::RegExp(re)) => Arc::clone(re),
                    None | Some(JsValue::Undefined) => JsRegExp::compile("", "")?,
                    Some(v) => JsRegExp::compile_with_host(&v.to_js_string(), "", &self.host)?,
                };
                match re.match_at_with_host(s, 0, false, &self.host)? {
                    Some(m) => JsValue::Number(m.utf16_index as f64),
                    None => JsValue::Number(-1.0),
                }
            }
            "split" => {
                let limit = match args.get(1) {
                    None | Some(JsValue::Undefined) => u32::MAX,
                    Some(limit) => to_uint32(limit),
                } as usize;
                if limit == 0 {
                    return Ok(JsValue::array(Vec::new()));
                }
                match args.first() {
                    None | Some(JsValue::Undefined) => {
                        JsValue::array(vec![JsValue::string(s.to_string())])
                    }
                    Some(JsValue::RegExp(re)) => {
                        let mut matches = re.matches(s, Some(&self.host));
                        let mut parts: Vec<JsValue> = Vec::new();
                        let mut last_end = 0usize;
                        while let Some(m) = matches.next_match()? {
                            if parts.len() >= limit {
                                break;
                            }
                            if m.byte_start == m.byte_end && m.byte_start == last_end {
                                continue;
                            }
                            self.ensure_room_for_strings(s.len(), parts.len().saturating_add(1))?;
                            parts.push(JsValue::string(&s[last_end..m.byte_start]));
                            for cap in m.groups.into_iter().skip(1) {
                                if parts.len() >= limit {
                                    break;
                                }
                                self.ensure_room_for_strings(
                                    s.len(),
                                    parts.len().saturating_add(1),
                                )?;
                                parts.push(match cap {
                                    Some(text) => JsValue::string(text),
                                    None => JsValue::Undefined,
                                });
                            }
                            last_end = m.byte_end;
                        }
                        if parts.len() < limit {
                            self.ensure_room_for_strings(s.len(), parts.len().saturating_add(1))?;
                            parts.push(JsValue::string(&s[last_end..]));
                        }
                        JsValue::array(parts)
                    }
                    Some(sep_val) => {
                        let arg0 = sep_val.to_js_string();
                        let parts: Vec<JsValue> = if arg0.is_empty() {
                            let count = utf16_len(s).min(limit);
                            self.ensure_room_for_strings(count.saturating_mul(3), count)?;
                            let units = utf16_units_as_strings(s).take(limit);
                            units.map(JsValue::string).collect()
                        } else {
                            let count = s.matches(arg0.as_str()).count().saturating_add(1);
                            self.ensure_room_for_strings(s.len(), count.min(limit))?;
                            let parts = s.split(&arg0).take(limit);
                            parts.map(JsValue::string).collect()
                        };
                        JsValue::array(parts)
                    }
                }
            }
            _ => return Err(callee.not_a_function()),
        })
    }

    pub(super) async fn call_string_replace(
        &self,
        s: &str,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        Ok({
            let is_all = method == "replaceAll";
            let replacer = args.get(1).cloned().unwrap_or(JsValue::Undefined);
            match args.first() {
                Some(JsValue::RegExp(re)) => {
                    if is_all && !re.global {
                        return Err(SandboxError::RuntimeError(
                            "TypeError: String.prototype.replaceAll called with a non-global RegExp argument"
                                .to_string(),
                        ));
                    }
                    let mut matches = re.global.then(|| {
                        re.set_last_index(0);
                        re.matches(s, Some(&self.host))
                    });
                    let mut next = match &mut matches {
                        Some(matches) => matches.next_match()?,
                        None => re.match_at_with_host(s, 0, false, &self.host)?,
                    };
                    self.host.memory.ensure_room(s.len())?;
                    let mut out = String::with_capacity(s.len());
                    let mut last_end = 0usize;
                    let template = (!replacer.is_function()).then(|| replacer.to_js_string());
                    let input = JsValue::string(s);
                    while let Some(m) = next {
                        self.host.check_budget(1)?;
                        push_str_bounded(&mut out, &s[last_end..m.byte_start], &self.host.memory)?;
                        if let Some(ref tpl) = template {
                            expand_replacement_into(&mut out, tpl, s, &m, &self.host.memory)?;
                        } else {
                            let mut cb_args: Vec<JsValue> = m
                                .groups
                                .iter()
                                .map(|g| match g {
                                    Some(t) => JsValue::string(t.clone()),
                                    None => JsValue::Undefined,
                                })
                                .collect();
                            cb_args.push(JsValue::Number(m.utf16_index as f64));
                            cb_args.push(input.clone());
                            let replacement = self
                                .call_value(
                                    &replacer,
                                    JsValue::Undefined,
                                    cb_args,
                                    depth + 1,
                                    Callee::Callback(&replacer),
                                )
                                .await?
                                .to_js_string();
                            push_str_bounded(&mut out, &replacement, &self.host.memory)?;
                        }
                        last_end = m.byte_end;
                        next = match &mut matches {
                            Some(matches) => matches.next_match()?,
                            None => None,
                        };
                    }
                    push_str_bounded(&mut out, &s[last_end..], &self.host.memory)?;
                    JsValue::string(out)
                }
                other => {
                    let search = other.unwrap_or(&JsValue::Undefined).to_js_string();
                    if replacer.is_function() {
                        self.host.memory.ensure_room(s.len())?;
                        let mut out = String::with_capacity(s.len());
                        if is_all {
                            if search.is_empty() {
                                let mut u16_pos = 0usize;
                                let mut ch_buf = [0u8; 4];
                                for ch in s.chars() {
                                    self.host.check_budget(1)?;
                                    let rep = self
                                        .call_value(
                                            &replacer,
                                            JsValue::Undefined,
                                            vec![
                                                JsValue::string(""),
                                                JsValue::Number(u16_pos as f64),
                                                JsValue::string(s.to_string()),
                                            ],
                                            depth + 1,
                                            Callee::Callback(&replacer),
                                        )
                                        .await?
                                        .to_js_string();
                                    push_str_bounded(&mut out, &rep, &self.host.memory)?;
                                    push_str_bounded(
                                        &mut out,
                                        ch.encode_utf8(&mut ch_buf),
                                        &self.host.memory,
                                    )?;
                                    u16_pos += ch.len_utf16();
                                }
                                let rep = self
                                    .call_value(
                                        &replacer,
                                        JsValue::Undefined,
                                        vec![
                                            JsValue::string(""),
                                            JsValue::Number(u16_pos as f64),
                                            JsValue::string(s.to_string()),
                                        ],
                                        depth + 1,
                                        Callee::Callback(&replacer),
                                    )
                                    .await?
                                    .to_js_string();
                                push_str_bounded(&mut out, &rep, &self.host.memory)?;
                            } else {
                                let mut last = 0usize;
                                for (pos, matched) in s.match_indices(&search) {
                                    self.host.check_budget(1)?;
                                    push_str_bounded(&mut out, &s[last..pos], &self.host.memory)?;
                                    let u16_idx = s[..pos].encode_utf16().count();
                                    let rep = self
                                        .call_value(
                                            &replacer,
                                            JsValue::Undefined,
                                            vec![
                                                JsValue::string(matched),
                                                JsValue::Number(u16_idx as f64),
                                                JsValue::string(s.to_string()),
                                            ],
                                            depth + 1,
                                            Callee::Callback(&replacer),
                                        )
                                        .await?
                                        .to_js_string();
                                    push_str_bounded(&mut out, &rep, &self.host.memory)?;
                                    last = pos + matched.len();
                                }
                                push_str_bounded(&mut out, &s[last..], &self.host.memory)?;
                            }
                        } else if let Some(pos) = s.find(&search) {
                            push_str_bounded(&mut out, &s[..pos], &self.host.memory)?;
                            let u16_idx = s[..pos].encode_utf16().count();
                            let rep = self
                                .call_value(
                                    &replacer,
                                    JsValue::Undefined,
                                    vec![
                                        JsValue::string(search.clone()),
                                        JsValue::Number(u16_idx as f64),
                                        JsValue::string(s.to_string()),
                                    ],
                                    depth + 1,
                                    Callee::Callback(&replacer),
                                )
                                .await?
                                .to_js_string();
                            push_str_bounded(&mut out, &rep, &self.host.memory)?;
                            push_str_bounded(
                                &mut out,
                                &s[pos + search.len()..],
                                &self.host.memory,
                            )?;
                        } else {
                            push_str_bounded(&mut out, s, &self.host.memory)?;
                        }
                        JsValue::string(out)
                    } else {
                        let arg1 = replacer.to_js_string();
                        let has_dollar = arg1.contains('$');
                        if is_all {
                            if has_dollar {
                                self.host.memory.ensure_room(s.len())?;
                                let mut out = String::with_capacity(s.len());
                                if search.is_empty() {
                                    let mut byte_pos = 0usize;
                                    let mut ch_buf = [0u8; 4];
                                    for ch in s.chars() {
                                        self.host.check_budget(1)?;
                                        append_string_replacement(
                                            &mut out,
                                            &arg1,
                                            s,
                                            byte_pos,
                                            byte_pos,
                                            &self.host.memory,
                                        )?;
                                        push_str_bounded(
                                            &mut out,
                                            ch.encode_utf8(&mut ch_buf),
                                            &self.host.memory,
                                        )?;
                                        byte_pos += ch.len_utf8();
                                    }
                                    append_string_replacement(
                                        &mut out,
                                        &arg1,
                                        s,
                                        byte_pos,
                                        byte_pos,
                                        &self.host.memory,
                                    )?;
                                } else {
                                    let mut last = 0usize;
                                    for (pos, matched) in s.match_indices(&search) {
                                        self.host.check_budget(1)?;
                                        push_str_bounded(
                                            &mut out,
                                            &s[last..pos],
                                            &self.host.memory,
                                        )?;
                                        let end = pos + matched.len();
                                        append_string_replacement(
                                            &mut out,
                                            &arg1,
                                            s,
                                            pos,
                                            end,
                                            &self.host.memory,
                                        )?;
                                        last = end;
                                    }
                                    push_str_bounded(&mut out, &s[last..], &self.host.memory)?;
                                }
                                JsValue::string(out)
                            } else {
                                let matches = if search.is_empty() {
                                    s.chars().count() + 1
                                } else {
                                    s.matches(search.as_str()).count()
                                };
                                let out_len = s
                                    .len()
                                    .saturating_sub(matches.saturating_mul(search.len()))
                                    .saturating_add(matches.saturating_mul(arg1.len()));
                                self.host.memory.ensure_room(out_len)?;
                                JsValue::string(s.replace(&search, &arg1))
                            }
                        } else if has_dollar {
                            if let Some(pos) = s.find(&search) {
                                let end = pos + search.len();
                                self.host.memory.ensure_room(s.len())?;
                                let mut out = String::with_capacity(s.len());
                                push_str_bounded(&mut out, &s[..pos], &self.host.memory)?;
                                append_string_replacement(
                                    &mut out,
                                    &arg1,
                                    s,
                                    pos,
                                    end,
                                    &self.host.memory,
                                )?;
                                push_str_bounded(&mut out, &s[end..], &self.host.memory)?;
                                JsValue::string(out)
                            } else {
                                JsValue::string(s.to_string())
                            }
                        } else {
                            let out_len = if s.contains(&search) {
                                s.len()
                                    .saturating_sub(search.len())
                                    .saturating_add(arg1.len())
                            } else {
                                s.len()
                            };
                            self.host.memory.ensure_room(out_len)?;
                            JsValue::string(s.replacen(&search, &arg1, 1))
                        }
                    }
                }
            }
        })
    }
}

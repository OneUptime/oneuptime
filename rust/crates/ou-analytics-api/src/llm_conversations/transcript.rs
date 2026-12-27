//! GenAI log event correlation, call counting, and transcript building.

use super::*;

// ============================================================================
// GenAI Log Events (LlmLogEvents.ts + LlmLogEventReader.ts)
// ============================================================================

#[derive(Debug, Clone)]
pub(super) struct LlmLogEventRecord {
    pub(super) trace_id: String,
    pub(super) span_id: String,
    pub(super) time_unix_nano: String,
    pub(super) observed_time_unix_nano: String,
    pub(super) row_offset: String,
    pub(super) attributes: Map<String, Value>,
    pub(super) body: String,
}

#[derive(Debug, Clone)]
pub(super) struct LlmLogEventCall {
    pub(super) span_id: String,
    pub(super) trace_id: String,
    pub(super) start_ms: i64,
    pub(super) end_ms: i64,
    pub(super) is_model_call: bool,
}

impl From<&LlmConversationCall> for LlmLogEventCall {
    fn from(call: &LlmConversationCall) -> Self {
        Self {
            span_id: call.span_id.clone(),
            trace_id: call.trace_id.clone(),
            start_ms: call.start_ms,
            end_ms: call.end_ms,
            is_model_call: call.kind == LlmCallKind::Answer,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct LlmLogEventWindow {
    pub(super) start_ms: i64,
    pub(super) end_ms: i64,
    pub(super) trace_ids: Vec<String>,
}

pub(super) fn is_empty_log_value(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => matches!(s.trim(), "" | "[]" | "{}" | "\"\"" | "null"),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

pub(super) fn to_nano_digits(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return String::new();
    }
    let stripped = trimmed.trim_start_matches('0');
    if stripped.is_empty() {
        String::new()
    } else {
        stripped.to_string()
    }
}

pub(super) fn compare_nano_digits(left: &str, right: &str) -> std::cmp::Ordering {
    match (left.is_empty(), right.is_empty()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) => left.len().cmp(&right.len()).then_with(|| left.cmp(right)),
    }
}

pub(super) fn log_event_time_digits(rec: &LlmLogEventRecord) -> String {
    let t = to_nano_digits(&rec.time_unix_nano);
    let obs = to_nano_digits(&rec.observed_time_unix_nano);
    if t.is_empty() {
        return obs;
    }
    if obs.is_empty() {
        return t;
    }
    if compare_nano_digits(&t, &obs) != std::cmp::Ordering::Greater {
        t
    } else {
        obs
    }
}

pub(super) fn log_event_time_ms(rec: &LlmLogEventRecord) -> Option<i64> {
    let digits = log_event_time_digits(rec);
    if digits.is_empty() {
        return None;
    }
    let millis_str = if digits.len() > 6 {
        &digits[..digits.len() - 6]
    } else {
        "0"
    };
    millis_str.parse::<i64>().ok()
}

pub(super) fn log_record_content_event_name(rec: &LlmLogEventRecord) -> Option<&'static str> {
    if let Some(name) = rec
        .attributes
        .get(LLM_LOG_EVENT_NAME_ATTR)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return LLM_CONTENT_EVENT_NAMES.iter().copied().find(|&c| c == name);
    }
    let has_details_attr = LLM_INFERENCE_DETAILS_CONTENT_ATTRS.iter().any(|&k| {
        rec.attributes
            .get(k)
            .is_some_and(|v| !is_empty_log_value(v))
    });
    has_details_attr.then_some(LLM_INFERENCE_DETAILS_EVENT_NAME)
}

pub(super) fn is_otlp_any_value(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj.is_empty() || (obj.len() == 1 && obj.contains_key("value")) {
        return true;
    }
    const FIELDS: &[&str] = &[
        "stringValue",
        "string_value",
        "boolValue",
        "bool_value",
        "intValue",
        "int_value",
        "doubleValue",
        "double_value",
        "arrayValue",
        "array_value",
        "kvlistValue",
        "kvlist_value",
        "bytesValue",
        "bytes_value",
    ];
    FIELDS.iter().any(|&f| obj.contains_key(f))
}

pub(super) fn read_otlp_any_value(val: &Value, depth: usize) -> Option<Value> {
    if depth > 32 {
        return None;
    }
    let Some(obj) = val.as_object() else {
        return Some(val.clone());
    };
    if let Some(v) = obj.get("stringValue").or_else(|| obj.get("string_value")) {
        return Some(Value::String(scalar_to_string(v)));
    }
    if let Some(v) = obj.get("boolValue").or_else(|| obj.get("bool_value")) {
        let b = v.as_bool().unwrap_or_else(|| v.as_str() == Some("true"));
        return Some(Value::Bool(b));
    }
    if let Some(v) = obj.get("intValue").or_else(|| obj.get("int_value")) {
        if let Some(n) = v.as_i64() {
            return Some(Value::Number(n.into()));
        }
        if let Some(s) = v.as_str() {
            if let Ok(n) = s.parse::<i64>() {
                return Some(Value::Number(n.into()));
            }
            return Some(Value::String(s.to_string()));
        }
        return Some(v.clone());
    }
    if let Some(v) = obj.get("doubleValue").or_else(|| obj.get("double_value")) {
        if let Some(n) = v
            .as_f64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        {
            return serde_json::Number::from_f64(n).map(Value::Number);
        }
        return None;
    }
    if let Some(list) = obj
        .get("arrayValue")
        .or_else(|| obj.get("array_value"))
        .and_then(Value::as_object)
    {
        let vals = list
            .get("values")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|el| read_otlp_any_value(el, depth + 1))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        return Some(Value::Array(vals));
    }
    if let Some(list) = obj
        .get("kvlistValue")
        .or_else(|| obj.get("kvlist_value"))
        .and_then(Value::as_object)
    {
        let mut out = Map::new();
        if let Some(arr) = list.get("values").and_then(Value::as_array) {
            for entry in arr {
                let Some(pair) = entry.as_object() else {
                    continue;
                };
                let Some(k) = pair
                    .get("key")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if let Some(inner) = pair
                    .get("value")
                    .and_then(|v| read_otlp_any_value(v, depth + 1))
                {
                    out.insert(k.to_string(), inner);
                }
            }
        }
        return Some(Value::Object(out));
    }
    if let Some(v) = obj.get("bytesValue").or_else(|| obj.get("bytes_value")) {
        return v.as_str().map(|s| Value::String(s.to_string()));
    }
    None
}

pub(super) fn read_log_body(body: &str) -> Option<Value> {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.len() > LLM_MESSAGE_MAX_JSON_LENGTH {
        return None;
    }
    let first = trimmed.as_bytes()[0];
    if !matches!(first, b'{' | b'[' | b'"') {
        return Some(Value::String(body.to_string()));
    }
    let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
        return Some(Value::String(body.to_string()));
    };
    if let Value::String(s) = parsed {
        return (!s.is_empty()).then_some(Value::String(s));
    }
    if is_otlp_any_value(&parsed) {
        read_otlp_any_value(&parsed, 0)
    } else {
        Some(parsed)
    }
}

pub(super) fn sort_log_records(records: &[LlmLogEventRecord]) -> Vec<&LlmLogEventRecord> {
    let mut keyed: Vec<(String, String, String, usize, &LlmLogEventRecord)> = records
        .iter()
        .enumerate()
        .map(|(i, r)| {
            (
                log_event_time_digits(r),
                to_nano_digits(&r.observed_time_unix_nano),
                to_nano_digits(&r.row_offset),
                i,
                r,
            )
        })
        .collect();
    keyed.sort_by(|a, b| {
        compare_nano_digits(&a.0, &b.0)
            .then_with(|| compare_nano_digits(&a.1, &b.1))
            .then_with(|| compare_nano_digits(&a.2, &b.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    keyed.into_iter().map(|e| e.4).collect()
}

pub(super) fn log_records_to_events(records: &[LlmLogEventRecord]) -> Vec<Value> {
    let mut prompts: Vec<Value> = Vec::new();
    let mut choices: Vec<(i64, usize, Value)> = Vec::new();
    let mut details: Option<Map<String, Value>> = None;

    for (pos, rec) in sort_log_records(records).into_iter().enumerate() {
        let Some(name) = log_record_content_event_name(rec) else {
            continue;
        };
        let mut attrs = rec.attributes.clone();
        attrs.remove(LLM_LOG_EVENT_NAME_ATTR);
        let body = read_log_body(&rec.body);

        if name == LLM_INFERENCE_DETAILS_EVENT_NAME {
            let det = details.get_or_insert_with(Map::new);
            for (k, v) in &attrs {
                if !is_empty_log_value(v) && det.get(k).is_none_or(is_empty_log_value) {
                    det.insert(k.clone(), v.clone());
                }
            }
            if let Some(Value::Object(bo)) = body {
                for (k, v) in bo {
                    if !is_empty_log_value(&v) && det.get(&k).is_none_or(is_empty_log_value) {
                        det.insert(k, v);
                    }
                }
            }
            continue;
        }

        let mut msg = attrs;
        match body {
            Some(Value::Object(bo)) => {
                for (k, v) in bo {
                    msg.insert(k, v);
                }
            }
            Some(other) => {
                msg.insert("content".into(), other);
            }
            None => {}
        }

        let choice_idx = msg
            .get("index")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
            })
            .unwrap_or(i64::MAX);
        let ev = json!({ "name": name, "attributes": Value::Object(msg) });
        if LLM_COMPLETION_EVENT_NAMES.contains(&name) {
            choices.push((choice_idx, pos, ev));
        } else if LLM_PROMPT_EVENT_NAMES.contains(&name) {
            prompts.push(ev);
        }
    }

    choices.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut events = prompts;
    events.extend(choices.into_iter().map(|(_, _, ev)| ev));
    if let Some(det) = details {
        events.push(json!({
            "name": LLM_INFERENCE_DETAILS_EVENT_NAME,
            "attributes": Value::Object(det),
        }));
    }
    events
}

pub(super) fn part_says_something(part: &LlmMessagePart) -> bool {
    match part.part_type {
        LlmMessagePartType::ToolCall => part
            .arguments
            .as_deref()
            .is_some_and(|a| !a.trim().is_empty()),
        LlmMessagePartType::Media => {
            part.uri.as_deref().is_some_and(|u| !u.trim().is_empty())
                || part
                    .mime_type
                    .as_deref()
                    .is_some_and(|m| !m.trim().is_empty())
                || !part.text.trim().is_empty()
        }
        _ => !part.text.trim().is_empty(),
    }
}

pub(super) fn read_log_events_content(records: &[LlmLogEventRecord]) -> LlmCallContent {
    let events = log_records_to_events(records);
    let mut content = read_call_content(None, &events);
    let filter_said = |msgs: Vec<LlmMessage>| -> Vec<LlmMessage> {
        msgs.into_iter()
            .filter_map(|mut m| {
                m.parts.retain(part_says_something);
                (!m.parts.is_empty()).then_some(m)
            })
            .collect()
    };
    content.input = filter_said(content.input);
    content.output = filter_said(content.output);
    content
}

pub(super) fn merge_call_content(span: LlmCallContent, logs: LlmCallContent) -> LlmCallContent {
    let (system_instructions, instructions_cut_off) = if span.system_instructions.is_empty() {
        (logs.system_instructions, logs.instructions_cut_off)
    } else {
        (span.system_instructions, span.instructions_cut_off)
    };
    LlmCallContent {
        prompt_name: span.prompt_name,
        system_instructions,
        instructions_cut_off,
        input: if !span.input.is_empty() {
            span.input
        } else {
            logs.input
        },
        output: if !span.output.is_empty() {
            span.output
        } else {
            logs.output
        },
        finish_reasons: if !span.finish_reasons.is_empty() {
            span.finish_reasons
        } else {
            logs.finish_reasons
        },
        tool: span.tool.or(logs.tool),
        evaluations: span.evaluations,
        error_type: if !span.error_type.is_empty() {
            span.error_type
        } else {
            logs.error_type
        },
    }
}

pub(super) fn call_lacks_content(content: &LlmCallContent) -> bool {
    content.input.is_empty() || content.output.is_empty()
}

pub(super) fn assign_log_records_to_calls(
    calls: &[LlmLogEventCall],
    records: &[LlmLogEventRecord],
) -> HashMap<String, Vec<LlmLogEventRecord>> {
    let mut by_span: HashMap<String, &LlmLogEventCall> = HashMap::new();
    let mut model_calls_by_trace: HashMap<String, Vec<&LlmLogEventCall>> = HashMap::new();

    for call in calls {
        let sid = call.span_id.to_ascii_lowercase();
        if !sid.is_empty() {
            by_span.insert(sid, call);
        }
        if call.is_model_call {
            model_calls_by_trace
                .entry(call.trace_id.to_ascii_lowercase())
                .or_default()
                .push(call);
        }
    }

    let mut result: HashMap<String, Vec<LlmLogEventRecord>> = HashMap::new();
    for rec in records {
        if log_record_content_event_name(rec).is_none() {
            continue;
        }
        let sid = rec.span_id.to_ascii_lowercase();
        let tid = rec.trace_id.to_ascii_lowercase();
        let matched = if !sid.is_empty() {
            by_span
                .get(&sid)
                .copied()
                .filter(|c| tid.is_empty() || c.trace_id.eq_ignore_ascii_case(&tid))
        } else if !tid.is_empty() {
            model_calls_by_trace.get(&tid).and_then(|cands| {
                if cands.len() == 1 {
                    return Some(cands[0]);
                }
                let at_ms = log_event_time_ms(rec)?;
                let during: Vec<&LlmLogEventCall> = cands
                    .iter()
                    .copied()
                    .filter(|c| c.start_ms <= at_ms && at_ms <= c.end_ms.max(c.start_ms))
                    .collect();
                (during.len() == 1).then(|| during[0])
            })
        } else {
            None
        };

        if let Some(call) = matched {
            result
                .entry(call.span_id.clone())
                .or_default()
                .push(rec.clone());
        }
    }
    result
}

pub(super) fn get_log_event_windows(
    calls: &[LlmLogEventCall],
    max_windows: usize,
) -> Vec<LlmLogEventWindow> {
    let mut by_trace: HashMap<String, (i64, i64)> = HashMap::new();
    for call in calls {
        let tid = call.trace_id.to_ascii_lowercase();
        if tid.is_empty() {
            continue;
        }
        let start = call.start_ms.saturating_sub(LLM_LOG_EVENT_BEFORE_CALL_MS);
        let end = call
            .end_ms
            .max(call.start_ms)
            .saturating_add(LLM_LOG_EVENT_AFTER_CALL_MS);
        by_trace
            .entry(tid)
            .and_modify(|(s, e)| {
                *s = (*s).min(start);
                *e = (*e).max(end);
            })
            .or_insert((start, end));
    }

    let mut windows: Vec<LlmLogEventWindow> = by_trace
        .into_iter()
        .map(|(tid, (start_ms, end_ms))| LlmLogEventWindow {
            start_ms,
            end_ms,
            trace_ids: vec![tid],
        })
        .collect();
    windows.sort_by(|a, b| {
        a.start_ms
            .cmp(&b.start_ms)
            .then_with(|| a.end_ms.cmp(&b.end_ms))
    });

    let mut merged: Vec<LlmLogEventWindow> = Vec::new();
    for w in windows {
        if let Some(last) = merged.last_mut() {
            if w.start_ms <= last.end_ms {
                last.end_ms = last.end_ms.max(w.end_ms);
                last.trace_ids.extend(w.trace_ids);
                continue;
            }
        }
        merged.push(w);
    }

    let limit = max_windows.max(1);
    while merged.len() > limit {
        let mut closest = 0usize;
        let mut smallest_gap = i64::MAX;
        for idx in 0..merged.len().saturating_sub(1) {
            let gap = merged[idx + 1].start_ms.saturating_sub(merged[idx].end_ms);
            if gap < smallest_gap {
                smallest_gap = gap;
                closest = idx;
            }
        }
        let right = merged.remove(closest + 1);
        let left = &mut merged[closest];
        left.start_ms = left.start_ms.min(right.start_ms);
        left.end_ms = left.end_ms.max(right.end_ms);
        left.trace_ids.extend(right.trace_ids);
    }
    merged
}

pub(super) fn title_from_log_records(records: &[LlmLogEventRecord]) -> String {
    let mut by_span: BTreeMap<(usize, String), Vec<LlmLogEventRecord>> = BTreeMap::new();
    let mut first_order: HashMap<String, usize> = HashMap::new();
    for (idx, rec) in sort_log_records(records).into_iter().enumerate() {
        let sid = rec.span_id.to_ascii_lowercase();
        let ord = *first_order.entry(sid.clone()).or_insert(idx);
        by_span.entry((ord, sid)).or_default().push(rec.clone());
    }
    by_span
        .values()
        .map(|records| newest_question(&read_log_events_content(records).input))
        .find(|question| !question.is_empty())
        .or_else(|| {
            let logged = records.iter().filter_map(LoggedQuestion::of_record);
            let first = logged.min_by_key(|question| question.at_ms)?;
            Some(first_line_title(&first.text, LLM_TRANSCRIPT_TITLE_LENGTH))
        })
        .unwrap_or_default()
}

// ============================================================================
// Call Counting (Common/Utils/Telemetry/LlmCallCounting.ts + LlmCountedCallsSql.ts)
// ============================================================================

#[derive(Debug, Clone, Copy)]
pub(super) struct CountedFigures {
    pub(super) tokens: bool,
    pub(super) cost: bool,
}

pub(super) fn call_key(trace_id: &str, span_id: &str) -> String {
    format!("{trace_id}/{span_id}")
}

pub(super) fn carries_tokens(call: &LlmConversationCall) -> bool {
    call.input_tokens > 0 || call.output_tokens > 0
}

/// Whether a model answered in a call. One of no known kind names a model or its tokens then.
fn is_model_call(call: &LlmConversationCall) -> bool {
    match call.kind {
        LlmCallKind::Answer | LlmCallKind::Agent => true,
        LlmCallKind::Other => !call.model.is_empty() || carries_tokens(call),
        LlmCallKind::Tool | LlmCallKind::Embedding | LlmCallKind::Retrieval => false,
    }
}

pub(super) fn carries_cost(call: &LlmConversationCall) -> bool {
    call.cost_usd.is_finite() && call.cost_usd > 0.0
}

pub(super) fn compute_counted_figures(
    calls: &[LlmConversationCall],
) -> HashMap<String, CountedFigures> {
    let mut parents_of_tokens: HashSet<String> = HashSet::new();
    let mut parents_of_cost: HashSet<String> = HashSet::new();
    let mut token_starts: HashMap<&str, Vec<i64>> = HashMap::new();
    let mut cost_starts: HashMap<&str, Vec<i64>> = HashMap::new();

    for call in calls {
        let has_tokens = carries_tokens(call);
        let has_cost = carries_cost(call);

        if !call.parent_span_id.is_empty() && call.parent_span_id != call.span_id {
            let parent = call_key(&call.trace_id, &call.parent_span_id);
            if has_tokens {
                parents_of_tokens.insert(parent.clone());
            }
            if has_cost {
                parents_of_cost.insert(parent);
            }
        }
        if call.kind != LlmCallKind::Agent {
            if has_tokens {
                token_starts
                    .entry(&call.trace_id)
                    .or_default()
                    .push(call.start_ms);
            }
            if has_cost {
                cost_starts
                    .entry(&call.trace_id)
                    .or_default()
                    .push(call.start_ms);
            }
        }
    }

    let starts_within = |starts: Option<&Vec<i64>>, call: &LlmConversationCall| -> bool {
        starts.is_some_and(|list| list.iter().any(|&s| s >= call.start_ms && s <= call.end_ms))
    };

    let mut out = HashMap::with_capacity(calls.len());
    for call in calls {
        let key = call_key(&call.trace_id, &call.span_id);
        let is_agent = call.kind == LlmCallKind::Agent;
        let tokens = !(parents_of_tokens.contains(&key)
            || (is_agent && starts_within(token_starts.get(call.trace_id.as_str()), call)));
        let cost = !(parents_of_cost.contains(&key)
            || (is_agent && starts_within(cost_starts.get(call.trace_id.as_str()), call)));
        out.insert(key, CountedFigures { tokens, cost });
    }
    out
}

// ============================================================================
// Transcript Builder (Common/Utils/Telemetry/LlmConversationTranscript.ts)
// ============================================================================

pub(super) fn normalize_for_fingerprint(text: &str) -> String {
    let mut normalized = String::new();
    let mut norm_chars = 0usize;
    let mut total_len = 0usize;
    let mut last_space = true;
    let mut pending_space = false;

    for ch in text.chars() {
        let is_space = matches!(ch, ' ' | '\n' | '\t' | '\r');
        if is_space {
            if !last_space {
                pending_space = true;
            }
            last_space = true;
            continue;
        }
        if pending_space {
            total_len += 1;
            if norm_chars < FINGERPRINT_TEXT_LENGTH {
                normalized.push(' ');
                norm_chars += 1;
            }
            pending_space = false;
        }
        total_len += 1;
        if norm_chars < FINGERPRINT_TEXT_LENGTH {
            normalized.push(ch);
            norm_chars += 1;
        }
        last_space = false;
    }

    format!("{normalized}#{total_len}")
}

pub(super) fn fingerprint_message(msg: &LlmMessage) -> String {
    let mut pieces: Vec<String> = Vec::with_capacity(msg.parts.len());
    for part in &msg.parts {
        match part.part_type {
            LlmMessagePartType::Text | LlmMessagePartType::Refusal => {
                pieces.push(format!("t:{}", normalize_for_fingerprint(&part.text)));
            }
            LlmMessagePartType::ToolCall => {
                pieces.push(format!(
                    "c:{}:{}:{}",
                    part.tool_call_id.as_deref().unwrap_or(""),
                    part.tool_name.as_deref().unwrap_or(""),
                    normalize_for_fingerprint(part.arguments.as_deref().unwrap_or("")),
                ));
            }
            LlmMessagePartType::ToolResult => {
                pieces.push(format!(
                    "r:{}:{}",
                    part.tool_call_id.as_deref().unwrap_or(""),
                    normalize_for_fingerprint(&part.text),
                ));
            }
            LlmMessagePartType::Media => {
                pieces.push(format!(
                    "m:{}:{}",
                    part.modality.as_deref().unwrap_or(""),
                    part.uri.as_deref().unwrap_or(""),
                ));
            }
            LlmMessagePartType::Other => {
                pieces.push(format!("o:{}", normalize_for_fingerprint(&part.text)));
            }
            // The next call can have another date in it: that is no new message.
            LlmMessagePartType::Reasoning | LlmMessagePartType::AppContext => {}
        }
    }
    format!("{}|{}", msg.role, pieces.join("¦"))
}

/// What the fingerprint of a message starts with of which `msg`, whose end was cut off, is the
/// beginning.
fn fingerprint_beginning(msg: &LlmMessage) -> String {
    let mut beginning = msg.clone();
    // The JSON a tool was called with, or returned, is closed where it was cut: its call's id
    // tells which it is.
    if let Some(last) = beginning.parts.last_mut() {
        match last.part_type {
            LlmMessagePartType::ToolCall => last.arguments = None,
            LlmMessagePartType::ToolResult => last.text.clear(),
            _ => {}
        }
    }
    let fingerprint = fingerprint_message(&beginning);
    match fingerprint.rsplit_once('#') {
        Some((without_length, _)) => without_length.to_string(),
        None => fingerprint,
    }
}

pub(super) fn collapse_whitespace(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut last_space = true;
    for ch in text.chars() {
        if count > limit {
            break;
        }
        let is_space = matches!(ch, ' ' | '\n' | '\t' | '\r');
        if is_space {
            if !last_space {
                out.push(' ');
                count += 1;
            }
            last_space = true;
            continue;
        }
        out.push(ch);
        count += 1;
        last_space = false;
    }
    out.trim_end().to_string()
}

/// Formats a one-line title (`LlmConversationTranscriptUtil.getTitle`).
pub fn first_line_title(text: &str, limit: usize) -> String {
    let collapsed = collapse_whitespace(text, limit + 1);
    let char_count = collapsed.chars().count();
    if char_count <= limit {
        return collapsed;
    }
    let truncated: String = collapsed.chars().take(limit.saturating_sub(1)).collect();
    format!("{}…", truncated.trim_end())
}

pub(super) fn is_question(msg: &LlmMessage) -> bool {
    msg.role == "user"
        && msg.parts.iter().any(|p| {
            (p.part_type == LlmMessagePartType::Text && !p.text.trim().is_empty())
                || p.part_type == LlmMessagePartType::Media
        })
}

pub(super) const fn same_moment_rank(ty: LlmTranscriptStepType) -> u8 {
    match ty {
        LlmTranscriptStepType::Instructions => 0,
        LlmTranscriptStepType::UserMessage => 1,
        _ => 2,
    }
}

pub(super) fn join_part_text(parts: &[LlmMessagePart], ty: LlmMessagePartType) -> String {
    parts
        .iter()
        .filter(|p| p.part_type == ty && !p.text.trim().is_empty())
        .map(|p| p.text.trim())
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(super) fn call_has_content(content: &LlmCallContent) -> bool {
    !content.input.is_empty()
        || !content.output.is_empty()
        || !content.system_instructions.is_empty()
        || content
            .tool
            .as_ref()
            .is_some_and(|t| !t.arguments.is_empty() || !t.result.is_empty())
}

pub(super) fn add_unique(list: &mut Vec<String>, value: &str) {
    let trimmed = value.trim();
    if !trimmed.is_empty() && !list.iter().any(|existing| existing == trimmed) {
        list.push(trimmed.to_string());
    }
}

pub(super) fn make_call_meta(call: &LlmConversationCall) -> LlmTranscriptCallMeta {
    let end_ms = call.end_ms.max(call.start_ms);
    let error_message = if !call.status_message.trim().is_empty() {
        call.status_message.trim().to_string()
    } else {
        call.content.error_type.trim().to_string()
    };
    LlmTranscriptCallMeta {
        span_id: call.span_id.clone(),
        trace_id: call.trace_id.clone(),
        kind: call.kind,
        name: call.name.clone(),
        model: call.model.clone(),
        provider: call.provider.clone(),
        agent_name: call.agent_name.clone(),
        start_ms: call.start_ms,
        end_ms,
        duration_ms: (call.end_ms - call.start_ms).max(0),
        input_tokens: call.input_tokens,
        output_tokens: call.output_tokens,
        cost_usd: call.cost_usd,
        finish_reasons: call.content.finish_reasons.clone(),
        issues: call.issues.clone(),
        evaluations: call.content.evaluations.clone(),
        error_message,
    }
}

#[derive(Default)]
pub(super) struct TranscriptBuilder {
    pub(super) steps: Vec<LlmTranscriptStep>,
    pub(super) shown: HashMap<String, usize>,
    pub(super) shown_tool_call_ids: HashSet<String>,
    pub(super) shown_tool_result_ids: HashSet<String>,
    /// The last message of each chat history that was cut off.
    pub(super) cut_off_histories: HashSet<String>,
    /// The id and the time of each logged question of which a call was seen.
    pub(super) logged_questions: HashSet<(String, i64)>,
    pub(super) instructions_seen: HashSet<String>,
    pub(super) instructions: String,
    pub(super) instructions_cut_off: bool,
    /// What an app told the AI before a question of which nothing arrived.
    pub(super) context: String,
    pub(super) step_counter: HashMap<String, usize>,
}

pub(super) struct NewStep {
    pub(super) step_type: LlmTranscriptStepType,
    pub(super) at_ms: i64,
    pub(super) call: LlmTranscriptCallMeta,
    pub(super) text: String,
    pub(super) reasoning: String,
    pub(super) media: Vec<LlmMessagePart>,
    pub(super) tool_call_id: String,
    pub(super) tool_name: String,
    pub(super) tool_arguments: String,
    pub(super) from_history: bool,
}

impl TranscriptBuilder {
    pub(super) fn push_step(&mut self, data: NewStep) {
        let count = {
            let e = self
                .step_counter
                .entry(data.call.span_id.clone())
                .or_insert(0);
            *e += 1;
            *e
        };
        self.steps.push(LlmTranscriptStep {
            id: format!("{}:{count}", data.call.span_id),
            step_type: data.step_type,
            at_ms: data.at_ms,
            call: data.call,
            text: data.text,
            context: String::new(),
            reasoning: data.reasoning,
            media: data.media,
            tool_call_id: data.tool_call_id,
            tool_name: data.tool_name,
            tool_arguments: data.tool_arguments,
            from_history: data.from_history,
            cut_off: false,
        });
    }

    /// Notes that the end is missing of the message whose steps start at `from`.
    fn mark_cut_off(&mut self, from: usize) {
        let steps = self.steps.get_mut(from..).unwrap_or_default();
        if let Some(last) = steps.last_mut() {
            last.cut_off = true;
        }
    }

    /// Says that the rest of a call's chat history is missing, which ends with `last`: once for
    /// each place where it was cut off, and again when the history shows nothing new after an
    /// answer, as what was said to the AI since then is missing with it.
    pub(super) fn note_cut_off_history(
        &mut self,
        last: &LlmMessage,
        shown_before: usize,
        call: &LlmTranscriptCallMeta,
    ) {
        let is_new = self.cut_off_histories.insert(fingerprint_message(last));
        let is_after_an_answer = self.steps.len() == shown_before
            && self.steps.last().is_some_and(|step| {
                matches!(
                    step.step_type,
                    LlmTranscriptStepType::AssistantMessage
                        | LlmTranscriptStepType::SilentAnswer
                        | LlmTranscriptStepType::ToolCall
                )
            });
        if !is_new && !is_after_an_answer {
            return;
        }
        self.push_step(NewStep {
            step_type: LlmTranscriptStepType::HistoryCutOff,
            at_ms: call.start_ms,
            call: call.clone(),
            text: String::new(),
            reasoning: String::new(),
            media: Vec::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
            tool_arguments: String::new(),
            from_history: false,
        });
    }

    /// What the AI was told in `text`, of which `cut_off` says whether the end is missing.
    pub(super) fn note_instructions(
        &mut self,
        text: &str,
        cut_off: bool,
        call: &LlmTranscriptCallMeta,
    ) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = normalize_for_fingerprint(trimmed);
        if !self.instructions_seen.insert(key) {
            return;
        }
        if self.instructions.is_empty() {
            self.instructions = trimmed.to_string();
            self.instructions_cut_off = cut_off;
            return;
        }
        let from = self.steps.len();
        self.push_step(NewStep {
            step_type: LlmTranscriptStepType::Instructions,
            at_ms: call.start_ms,
            call: call.clone(),
            text: trimmed.to_string(),
            reasoning: String::new(),
            media: Vec::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
            tool_arguments: String::new(),
            from_history: false,
        });
        if cut_off {
            self.mark_cut_off(from);
        }
    }

    pub(super) fn take_if_new(
        &mut self,
        msg: &LlmMessage,
        occurrences: &mut HashMap<String, usize>,
    ) -> bool {
        let key = fingerprint_message(msg);
        *occurrences.entry(key.clone()).or_insert(0) += 1;
        let times_in = |messages: &HashMap<String, usize>| -> usize {
            if !msg.cut_off {
                return messages.get(&key).copied().unwrap_or(0);
            }
            // Each message that begins as this one does can be the whole of it.
            let beginning = fingerprint_beginning(msg);
            messages
                .iter()
                .filter(|(key, _)| key.starts_with(&beginning))
                .map(|(_, times)| times)
                .sum()
        };
        if times_in(occurrences) <= times_in(&self.shown) {
            return false;
        }
        *self.shown.entry(key).or_insert(0) += 1;
        true
    }

    pub(super) fn mark_shown(&mut self, msg: &LlmMessage) {
        let key = fingerprint_message(msg);
        *self.shown.entry(key).or_insert(0) += 1;
    }

    pub(super) fn has_shown_tool_call(&self, id: Option<&str>) -> bool {
        id.filter(|s| !s.is_empty())
            .is_some_and(|s| self.shown_tool_call_ids.contains(s))
    }

    pub(super) fn has_shown_tool_result(&self, id: Option<&str>) -> bool {
        id.filter(|s| !s.is_empty())
            .is_some_and(|s| self.shown_tool_result_ids.contains(s))
    }

    /// Whether the run `id` of a tool is what a call that is shown and has no id asked for. The
    /// call has the run's id from then on.
    fn is_run_of_shown_call(&mut self, id: &str, name: &str, arguments: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        let asked = self.steps.iter_mut().find(|step| {
            step.step_type == LlmTranscriptStepType::ToolCall
                && step.tool_call_id.is_empty()
                && step.tool_name == name
                && (step.tool_arguments == arguments || step.cut_off)
        });
        if let Some(asked) = asked {
            asked.tool_call_id = id.to_string();
            return self.shown_tool_call_ids.insert(id.to_string());
        }
        false
    }

    pub(super) fn tool_name_for(&self, id: Option<&str>) -> String {
        let Some(id) = id.filter(|s| !s.is_empty()) else {
            return String::new();
        };
        self.steps
            .iter()
            .find(|s| s.step_type == LlmTranscriptStepType::ToolCall && s.tool_call_id == id)
            .map(|s| s.tool_name.clone())
            .unwrap_or_default()
    }

    pub(super) fn emit_message(
        &mut self,
        msg: &LlmMessage,
        at_ms: i64,
        call: &LlmTranscriptCallMeta,
        is_answer: bool,
    ) {
        let parts: Vec<LlmMessagePart> = msg
            .parts
            .iter()
            .filter(|p| match p.part_type {
                LlmMessagePartType::ToolCall => {
                    !self.has_shown_tool_call(p.tool_call_id.as_deref())
                }
                LlmMessagePartType::ToolResult => {
                    !self.has_shown_tool_result(p.tool_call_id.as_deref())
                }
                _ => true,
            })
            .cloned()
            .collect();

        let text = [
            join_part_text(&parts, LlmMessagePartType::Text),
            join_part_text(&parts, LlmMessagePartType::Refusal),
            join_part_text(&parts, LlmMessagePartType::Other),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
        let reasoning = join_part_text(&parts, LlmMessagePartType::Reasoning);
        let media: Vec<LlmMessagePart> = parts
            .iter()
            .filter(|p| p.part_type == LlmMessagePartType::Media)
            .cloned()
            .collect();

        match msg.role.as_str() {
            "system" => {
                self.note_instructions(&text, msg.cut_off, call);
                return;
            }
            "user" => {
                let context = join_part_text(&parts, LlmMessagePartType::AppContext);
                if !text.is_empty() || !media.is_empty() {
                    self.push_step(NewStep {
                        step_type: LlmTranscriptStepType::UserMessage,
                        at_ms,
                        call: call.clone(),
                        text,
                        reasoning: String::new(),
                        media,
                        tool_call_id: String::new(),
                        tool_name: String::new(),
                        tool_arguments: String::new(),
                        from_history: false,
                    });
                    if let Some(step) = self.steps.last_mut() {
                        step.context = context;
                    }
                } else if self.context.is_empty() {
                    self.context = context;
                }
            }
            "tool" => {
                if !text.is_empty()
                    && !parts
                        .iter()
                        .any(|p| p.part_type == LlmMessagePartType::ToolResult)
                {
                    self.push_step(NewStep {
                        step_type: LlmTranscriptStepType::ToolResult,
                        at_ms,
                        call: call.clone(),
                        text,
                        reasoning: String::new(),
                        media: Vec::new(),
                        tool_call_id: String::new(),
                        tool_name: String::new(),
                        tool_arguments: String::new(),
                        from_history: false,
                    });
                }
            }
            _ => {
                if !text.is_empty() || !reasoning.is_empty() || !media.is_empty() || is_answer {
                    let has_tool_call = parts
                        .iter()
                        .any(|p| p.part_type == LlmMessagePartType::ToolCall);
                    if !text.is_empty()
                        || !reasoning.is_empty()
                        || !media.is_empty()
                        || !has_tool_call
                    {
                        self.push_step(NewStep {
                            step_type: LlmTranscriptStepType::AssistantMessage,
                            at_ms,
                            call: call.clone(),
                            text,
                            reasoning,
                            media,
                            tool_call_id: String::new(),
                            tool_name: String::new(),
                            tool_arguments: String::new(),
                            from_history: !is_answer,
                        });
                    }
                }
            }
        }

        for part in parts {
            match part.part_type {
                LlmMessagePartType::ToolCall => {
                    if let Some(ref id) = part.tool_call_id {
                        if !id.is_empty() {
                            self.shown_tool_call_ids.insert(id.clone());
                        }
                    }
                    self.push_step(NewStep {
                        step_type: LlmTranscriptStepType::ToolCall,
                        at_ms,
                        call: call.clone(),
                        text: String::new(),
                        reasoning: String::new(),
                        media: Vec::new(),
                        tool_call_id: part.tool_call_id.unwrap_or_default(),
                        tool_name: part.tool_name.unwrap_or_default(),
                        tool_arguments: part.arguments.unwrap_or_default(),
                        from_history: !is_answer,
                    });
                }
                LlmMessagePartType::ToolResult => {
                    if let Some(ref id) = part.tool_call_id {
                        if !id.is_empty() {
                            self.shown_tool_result_ids.insert(id.clone());
                        }
                    }
                    let tool_name = part
                        .tool_name
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| self.tool_name_for(part.tool_call_id.as_deref()));
                    self.push_step(NewStep {
                        step_type: LlmTranscriptStepType::ToolResult,
                        at_ms,
                        call: call.clone(),
                        text: part.text,
                        reasoning: String::new(),
                        media: Vec::new(),
                        tool_call_id: part.tool_call_id.unwrap_or_default(),
                        tool_name,
                        tool_arguments: String::new(),
                        from_history: false,
                    });
                }
                _ => {}
            }
        }
    }

    pub(super) fn emit_tool_run(
        &mut self,
        call: &LlmTranscriptCallMeta,
        content: &LlmCallContent,
        fallback_name: &str,
    ) {
        let id = content
            .tool
            .as_ref()
            .map(|t| t.id.clone())
            .unwrap_or_default();
        let name = content
            .tool
            .as_ref()
            .map(|t| t.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| fallback_name.to_string());
        let args = content
            .tool
            .as_ref()
            .map(|t| t.arguments.clone())
            .unwrap_or_default();
        let result_text = content
            .tool
            .as_ref()
            .map(|t| t.result.clone())
            .unwrap_or_default();

        if !self.has_shown_tool_call(Some(&id)) && !self.is_run_of_shown_call(&id, &name, &args) {
            if !id.is_empty() {
                self.shown_tool_call_ids.insert(id.clone());
            }
            self.push_step(NewStep {
                step_type: LlmTranscriptStepType::ToolCall,
                at_ms: call.start_ms,
                call: call.clone(),
                text: String::new(),
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: id.clone(),
                tool_name: name.clone(),
                tool_arguments: args,
                from_history: false,
            });
        }

        if call.issues.contains(&LlmAnswerIssue::Failed) {
            self.push_step(NewStep {
                step_type: LlmTranscriptStepType::Failure,
                at_ms: call.end_ms,
                call: call.clone(),
                text: call.error_message.clone(),
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: id.clone(),
                tool_name: name,
                tool_arguments: String::new(),
                from_history: false,
            });
            if !id.is_empty() {
                self.shown_tool_result_ids.insert(id);
            }
            return;
        }

        if !id.is_empty() && self.has_shown_tool_result(Some(&id)) {
            return;
        }
        if !id.is_empty() {
            self.shown_tool_result_ids.insert(id.clone());
        }
        let from = self.steps.len();
        self.push_step(NewStep {
            step_type: LlmTranscriptStepType::ToolResult,
            at_ms: call.end_ms,
            call: call.clone(),
            text: result_text,
            reasoning: String::new(),
            media: Vec::new(),
            tool_call_id: id,
            tool_name: name,
            tool_arguments: String::new(),
            from_history: false,
        });
        if content.tool.as_ref().is_some_and(|tool| tool.cut_off) {
            self.mark_cut_off(from);
        }
    }
}

/// Takes the rest of an answer that was cut off from the next call of the model: its chat history
/// goes on with that answer, when it reaches so far.
fn complete_answers(calls: &mut [LlmConversationCall]) {
    for next in 1..calls.len() {
        let (before, after) = calls.split_at_mut(next);
        let Some(LlmCallContent { input, output, .. }) =
            before.last_mut().map(|call| &mut call.content)
        else {
            continue;
        };
        let Some(answer) = output.first_mut().filter(|answer| answer.cut_off) else {
            continue;
        };
        let history = after
            .iter()
            .filter(|call| call.kind == LlmCallKind::Answer)
            .map(|call| &call.content.input)
            .find(|history| !history.is_empty());
        let beginning = fingerprint_beginning(answer);
        let whole = history
            .into_iter()
            .flat_map(|history| history.iter().skip(input.len()))
            .find(|message| message.role == answer.role)
            .filter(|message| fingerprint_message(message).starts_with(&beginning));
        if let Some(whole) = whole {
            let is_thought =
                |part: &LlmMessagePart| part.part_type == LlmMessagePartType::Reasoning;
            answer.parts.retain(is_thought);
            let said = whole.parts.iter().filter(|part| !is_thought(part));
            answer.parts.extend(said.cloned());
            answer.cut_off = whole.cut_off;
        }
    }
}

/// What the AI was told as one text: its instructions, and what its app told it beside them.
fn joined_instructions(mut instructions: String, cut_off: bool, context: &str) -> String {
    if context.is_empty() {
        return instructions;
    }
    if cut_off {
        // The text goes on with something else here.
        instructions.push('…');
    }
    if !instructions.is_empty() {
        instructions.push_str("\n\n");
    }
    instructions.push_str(context);
    instructions
}

/// Builds a deduplicated, chronologically ordered transcript from one conversation's
/// calls (`LlmConversationTranscriptUtil.build`) and the questions their client logged.
pub fn build_transcript(
    calls_input: &[LlmConversationCall],
    questions: &[LoggedQuestion],
) -> LlmTranscript {
    let mut calls: Vec<LlmConversationCall> = calls_input.to_vec();
    calls.sort_by(|a, b| {
        a.start_ms
            .cmp(&b.start_ms)
            .then_with(|| b.end_ms.cmp(&a.end_ms))
            .then_with(|| a.span_id.cmp(&b.span_id))
    });
    complete_answers(&mut calls);

    let mut request_start_ms: HashMap<String, i64> = HashMap::new();
    for call in &calls {
        request_start_ms
            .entry(call.trace_id.clone())
            .and_modify(|s| *s = (*s).min(call.start_ms))
            .or_insert(call.start_ms);
    }

    let mut requests_with_question: HashSet<String> = HashSet::new();
    let mut children_of: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, call) in calls.iter().enumerate() {
        if !call.parent_span_id.is_empty() {
            children_of
                .entry(call.parent_span_id.clone())
                .or_default()
                .push(idx);
        }
    }

    let counted = compute_counted_figures(&calls);
    let mut builder = TranscriptBuilder::default();
    let mut issue_totals: HashMap<LlmAnswerIssue, i64> = HashMap::new();
    let mut models = Vec::new();
    let mut users = Vec::new();
    let mut service_ids = Vec::new();
    let mut cost_usd = 0.0f64;
    let mut input_tokens = 0i64;
    let mut output_tokens = 0i64;
    let mut answer_count = 0usize;
    let mut content_recorded = false;

    for call in &calls {
        let meta = make_call_meta(call);
        let child_indices = children_of.get(&call.span_id);
        let is_wrapper = child_indices.is_some_and(|v| !v.is_empty());
        let children_have_content =
            child_indices.is_some_and(|v| v.iter().any(|&ci| call_has_content(&calls[ci].content)));
        let figures = counted
            .get(&call_key(&call.trace_id, &call.span_id))
            .copied()
            .unwrap_or(CountedFigures {
                tokens: true,
                cost: true,
            });

        for &issue in &call.issues {
            *issue_totals.entry(issue).or_insert(0) += 1;
        }
        add_unique(&mut models, &call.model);
        add_unique(&mut users, &call.user_label);
        add_unique(&mut service_ids, &call.service_id);

        if figures.cost {
            cost_usd += call.cost_usd;
        }
        if figures.tokens {
            input_tokens += call.input_tokens;
            output_tokens += call.output_tokens;
        }
        if call.kind == LlmCallKind::Answer {
            answer_count += 1;
        }

        let recorded = call_has_content(&call.content);
        content_recorded = content_recorded || recorded;

        if is_wrapper && (children_have_content || !recorded) {
            let child_failed = child_indices.is_some_and(|v| {
                v.iter()
                    .any(|&ci| calls[ci].issues.contains(&LlmAnswerIssue::Failed))
            });
            if call.issues.contains(&LlmAnswerIssue::Failed) && !child_failed {
                builder.push_step(NewStep {
                    step_type: LlmTranscriptStepType::Failure,
                    at_ms: meta.end_ms,
                    call: meta,
                    text: call.status_message.trim().to_string(),
                    reasoning: String::new(),
                    media: Vec::new(),
                    tool_call_id: String::new(),
                    tool_name: String::new(),
                    tool_arguments: String::new(),
                    from_history: false,
                });
            }
            continue;
        }

        if call.kind == LlmCallKind::Tool {
            builder.emit_tool_run(&meta, &call.content, &call.tool_name);
            continue;
        }

        if matches!(call.kind, LlmCallKind::Embedding | LlmCallKind::Retrieval) {
            let is_failed = call.issues.contains(&LlmAnswerIssue::Failed);
            let err_msg = if is_failed {
                meta.error_message.clone()
            } else {
                String::new()
            };
            builder.push_step(NewStep {
                step_type: if is_failed {
                    LlmTranscriptStepType::Failure
                } else {
                    LlmTranscriptStepType::Activity
                },
                at_ms: meta.start_ms,
                call: meta,
                text: err_msg,
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: String::new(),
                tool_name: String::new(),
                tool_arguments: String::new(),
                from_history: false,
            });
            continue;
        }

        if !call.content.system_instructions.is_empty() {
            builder.note_instructions(
                &call.content.system_instructions,
                call.content.instructions_cut_off,
                &meta,
            );
        }

        let mut occurrences: HashMap<String, usize> = HashMap::new();
        let mut new_messages: Vec<&LlmMessage> = Vec::new();
        let shown_before = builder.steps.len();
        for msg in &call.content.input {
            if builder.take_if_new(msg, &mut occurrences) {
                new_messages.push(msg);
                let mut at_ms = meta.start_ms;
                if !call.trace_id.is_empty()
                    && is_question(msg)
                    && !requests_with_question.contains(&call.trace_id)
                {
                    requests_with_question.insert(call.trace_id.clone());
                    let req_start = request_start_ms
                        .get(&call.trace_id)
                        .copied()
                        .unwrap_or(meta.start_ms);
                    at_ms = at_ms.min(req_start);
                }
                builder.emit_message(msg, at_ms, &meta, false);
            }
        }

        builder.complete_history(call, &new_messages, questions, shown_before, &meta);

        let answer = call.content.output.first();
        let answer_from = builder.steps.len();
        if let Some(ans) = answer.filter(|a| !a.parts.is_empty()) {
            builder.mark_shown(ans);
            let mut normalized_ans = ans.clone();
            if normalized_ans.role.is_empty() {
                normalized_ans.role = "assistant".to_string();
            }
            builder.emit_message(&normalized_ans, meta.end_ms, &meta, true);
            if ans.cut_off {
                builder.mark_cut_off(answer_from);
            }
        } else if call.issues.contains(&LlmAnswerIssue::Failed) {
            builder.push_step(NewStep {
                step_type: LlmTranscriptStepType::Failure,
                at_ms: meta.end_ms,
                call: meta.clone(),
                text: meta.error_message.clone(),
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: String::new(),
                tool_name: String::new(),
                tool_arguments: String::new(),
                from_history: false,
            });
        } else if let Some(ans) = answer {
            builder.push_step(NewStep {
                step_type: LlmTranscriptStepType::AssistantMessage,
                at_ms: meta.end_ms,
                call: meta.clone(),
                text: String::new(),
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: String::new(),
                tool_name: String::new(),
                tool_arguments: String::new(),
                from_history: false,
            });
            if ans.cut_off {
                builder.mark_cut_off(answer_from);
            }
        } else if is_model_call(call) {
            builder.push_step(NewStep {
                step_type: LlmTranscriptStepType::SilentAnswer,
                at_ms: meta.end_ms,
                call: meta.clone(),
                text: String::new(),
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: String::new(),
                tool_name: String::new(),
                tool_arguments: String::new(),
                from_history: false,
            });
        }

        if let Some(ans) = answer.filter(|a| !a.parts.is_empty()) {
            if call.issues.contains(&LlmAnswerIssue::Failed) && message_text(ans).is_empty() {
                builder.push_step(NewStep {
                    step_type: LlmTranscriptStepType::Failure,
                    at_ms: meta.end_ms,
                    call: meta.clone(),
                    text: meta.error_message.clone(),
                    reasoning: String::new(),
                    media: Vec::new(),
                    tool_call_id: String::new(),
                    tool_name: String::new(),
                    tool_arguments: String::new(),
                    from_history: false,
                });
            }
        }
    }

    let mut indexed_steps: Vec<(usize, LlmTranscriptStep)> =
        builder.steps.into_iter().enumerate().collect();
    indexed_steps.sort_by(|(li, ls), (ri, rs)| {
        ls.at_ms
            .cmp(&rs.at_ms)
            .then_with(|| same_moment_rank(ls.step_type).cmp(&same_moment_rank(rs.step_type)))
            .then_with(|| li.cmp(ri))
    });
    let steps: Vec<LlmTranscriptStep> = indexed_steps.into_iter().map(|(_, s)| s).collect();

    let title = steps
        .iter()
        .find(|s| s.step_type == LlmTranscriptStepType::UserMessage && !s.text.trim().is_empty())
        .map(|s| first_line_title(&s.text, LLM_TRANSCRIPT_TITLE_LENGTH))
        .unwrap_or_default();

    let start_ms = calls.iter().map(|c| c.start_ms).min().unwrap_or(0);
    let end_ms = calls
        .iter()
        .map(|c| c.end_ms.max(c.start_ms))
        .max()
        .unwrap_or(0);
    let user_message_count = steps
        .iter()
        .filter(|s| s.step_type == LlmTranscriptStepType::UserMessage)
        .count();

    let mut issue_counts = Map::new();
    for issue in ALL_ISSUES {
        let count = issue_totals.get(&issue).copied().unwrap_or(0);
        issue_counts.insert(issue.as_str().to_string(), json!(count));
    }

    let instructions = joined_instructions(
        builder.instructions,
        builder.instructions_cut_off,
        &builder.context,
    );

    LlmTranscript {
        steps,
        instructions,
        instructions_cut_off: builder.instructions_cut_off,
        title,
        start_ms,
        end_ms,
        call_count: calls.len(),
        answer_count,
        user_message_count,
        cost_usd,
        input_tokens,
        output_tokens,
        issue_counts,
        models,
        users,
        service_ids,
        content_recorded: content_recorded || !builder.logged_questions.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log_rec(
        trace_id: &str,
        span_id: &str,
        time_ns: &str,
        obs_ns: &str,
        attrs: Value,
        body: &str,
    ) -> LlmLogEventRecord {
        LlmLogEventRecord {
            trace_id: trace_id.to_string(),
            span_id: span_id.to_string(),
            time_unix_nano: time_ns.to_string(),
            observed_time_unix_nano: obs_ns.to_string(),
            row_offset: "0".to_string(),
            attributes: attrs.as_object().cloned().unwrap_or_default(),
            body: body.to_string(),
        }
    }

    #[test]
    fn log_event_helpers_otlp_any_value_and_windows_cover_all_branches() {
        // is_empty_log_value, to_nano_digits, compare_nano_digits, log_event_time_ms
        assert!(is_empty_log_value(&Value::Null));
        assert!(is_empty_log_value(&json!(" [] ")));
        assert!(is_empty_log_value(&json!("null")));
        assert!(is_empty_log_value(&json!([])));
        assert!(!is_empty_log_value(&json!("hello")));
        assert!(!is_empty_log_value(&json!(5)));

        assert_eq!(to_nano_digits("000"), "");
        assert_eq!(to_nano_digits("abc"), "");
        assert_eq!(to_nano_digits("0017000000000000000"), "17000000000000000");
        assert_eq!(compare_nano_digits("", ""), std::cmp::Ordering::Equal);
        assert_eq!(compare_nano_digits("", "1"), std::cmp::Ordering::Greater);
        assert_eq!(compare_nano_digits("1", ""), std::cmp::Ordering::Less);
        assert_eq!(compare_nano_digits("9", "10"), std::cmp::Ordering::Less);

        let r_obs = log_rec("t1", "s1", "", "1700000000000000000", json!({}), "");
        assert_eq!(log_event_time_ms(&r_obs), Some(1_700_000_000_000));
        let r_small = log_rec("t1", "s1", "500", "900", json!({}), "");
        assert_eq!(log_event_time_ms(&r_small), Some(0));
        let r_none = log_rec("t1", "s1", "", "", json!({}), "");
        assert_eq!(log_event_time_ms(&r_none), None);

        // read_otlp_any_value across every OTLP AnyValue variant + depth limit
        assert!(read_otlp_any_value(&json!({}), 33).is_none());
        assert_eq!(read_otlp_any_value(&json!("raw"), 0), Some(json!("raw")));
        assert_eq!(
            read_otlp_any_value(&json!({ "stringValue": "hi" }), 0),
            Some(json!("hi"))
        );
        assert_eq!(
            read_otlp_any_value(&json!({ "boolValue": "true" }), 0),
            Some(json!(true))
        );
        assert_eq!(
            read_otlp_any_value(&json!({ "intValue": 7 }), 0),
            Some(json!(7))
        );
        assert_eq!(
            read_otlp_any_value(&json!({ "intValue": "42" }), 0),
            Some(json!(42))
        );
        assert_eq!(
            read_otlp_any_value(&json!({ "intValue": "not-int" }), 0),
            Some(json!("not-int"))
        );
        assert_eq!(
            read_otlp_any_value(&json!({ "doubleValue": "1.5" }), 0),
            Some(json!(1.5))
        );
        assert_eq!(
            read_otlp_any_value(&json!({ "doubleValue": "nan" }), 0),
            None
        );
        assert_eq!(
            read_otlp_any_value(
                &json!({
                    "kvlistValue": {
                        "values": [
                            "skip",
                            { "key": "", "value": { "stringValue": "skip" } },
                            {
                                "key": "items",
                                "value": {
                                    "arrayValue": {
                                        "values": [{ "bytesValue": "QUJD" }]
                                    }
                                }
                            }
                        ]
                    }
                }),
                0
            ),
            Some(json!({ "items": ["QUJD"] }))
        );
        assert!(read_log_body("").is_none());
        assert_eq!(read_log_body("plain text"), Some(json!("plain text")));
        assert_eq!(read_log_body("{bad json"), Some(json!("{bad json")));
        assert_eq!(read_log_body(r#""quoted""#), Some(json!("quoted")));
        assert_eq!(
            read_log_body(r#"{"stringValue":"from-otlp"}"#),
            Some(json!("from-otlp"))
        );
        assert!(is_otlp_any_value(&json!({ "value": 1 })));

        // log_records_to_events + read_log_events_content + title_from_log_records + merge_call_content
        let records = vec![
            log_rec(
                "t1",
                "s1",
                "1700000001000000000",
                "1700000001000000000",
                json!({ "event.name": "gen_ai.user.message" }),
                r#"{"content":"   Hello   from   logs!   "}"#,
            ),
            log_rec(
                "t1",
                "s1",
                "1700000002000000000",
                "1700000002000000000",
                json!({ "event.name": "gen_ai.choice", "index": "1" }),
                r#"{"message":{"role":"assistant","content":"Choice 1"}}"#,
            ),
            log_rec(
                "t1",
                "s1",
                "1700000003000000000",
                "1700000003000000000",
                json!({ "gen_ai.input.messages": [{ "role": "user", "content": "Det Q" }] }),
                r#"{"gen_ai.system_instructions":"Det sys"}"#,
            ),
            log_rec(
                "t1",
                "s1",
                "1700000004000000000",
                "1700000004000000000",
                json!({ "event.name": "gen_ai.user.message" }),
                "plain scalar body",
            ),
        ];
        let content = read_log_events_content(&records);
        assert!(!content.input.is_empty());
        assert!(!content.output.is_empty());
        assert_eq!(title_from_log_records(&records), "Det Q");
        assert!(call_lacks_content(&LlmCallContent::default()));
        let merged = merge_call_content(LlmCallContent::default(), content.clone());
        assert_eq!(merged.system_instructions, "Det sys");

        assert!(part_says_something(&LlmMessagePart {
            part_type: LlmMessagePartType::ToolCall,
            arguments: Some("{\"k\":1}".to_string()),
            ..LlmMessagePart::text("")
        }));
        assert!(part_says_something(&LlmMessagePart {
            part_type: LlmMessagePartType::Media,
            mime_type: Some("image/png".to_string()),
            ..LlmMessagePart::text("")
        }));

        // assign_log_records_to_calls (by span_id, single model call in trace, multiple calls by timestamp) + get_log_event_windows compaction
        let calls = vec![
            LlmLogEventCall {
                span_id: "s1".to_string(),
                trace_id: "t1".to_string(),
                start_ms: 1_700_000_000_000,
                end_ms: 1_700_000_005_000,
                is_model_call: true,
            },
            LlmLogEventCall {
                span_id: "s2".to_string(),
                trace_id: "t1".to_string(),
                start_ms: 1_700_000_010_000,
                end_ms: 1_700_000_015_000,
                is_model_call: true,
            },
            LlmLogEventCall {
                span_id: "s3".to_string(),
                trace_id: "t2".to_string(),
                start_ms: 1_700_001_000_000,
                end_ms: 1_700_001_005_000,
                is_model_call: true,
            },
            LlmLogEventCall {
                span_id: "s4".to_string(),
                trace_id: "t3".to_string(),
                start_ms: 1_700_002_000_000,
                end_ms: 1_700_002_005_000,
                is_model_call: true,
            },
        ];
        let loose_recs = vec![
            log_rec(
                "t1",
                "",
                "1700000002000000000",
                "",
                json!({ "event.name": "gen_ai.user.message" }),
                "during s1",
            ),
            log_rec(
                "t2",
                "",
                "1700001001000000000",
                "",
                json!({ "event.name": "gen_ai.user.message" }),
                "sole call in t2",
            ),
            log_rec(
                "",
                "",
                "",
                "",
                json!({ "event.name": "gen_ai.user.message" }),
                "unmatched",
            ),
        ];
        let assigned = assign_log_records_to_calls(&calls, &loose_recs);
        assert_eq!(assigned.get("s1").map(Vec::len), Some(1));
        assert_eq!(assigned.get("s3").map(Vec::len), Some(1));

        let windows = get_log_event_windows(&calls, 2);
        assert_eq!(windows.len(), 2);
        assert_eq!(first_line_title("  short  title  ", 30), "short title");
        assert!(first_line_title("a very long conversation title indeed", 12).ends_with('…'));
    }

    #[test]
    fn build_transcript_covers_instructions_tool_runs_failures_and_dedup() {
        let agent_call = LlmConversationCall {
            trace_id: "tr1".to_string(),
            span_id: "sp-agent".to_string(),
            parent_span_id: String::new(),
            kind: LlmCallKind::Agent,
            name: "agent".to_string(),
            model: "gpt-4o".to_string(),
            provider: "openai".to_string(),
            agent_name: "helper".to_string(),
            service_id: "svc-1".to_string(),
            status_is_error: false,
            tool_name: String::new(),
            user_label: "user-1".to_string(),
            start_ms: 1000,
            end_ms: 5000,
            input_tokens: 100,
            output_tokens: 50,
            cost_usd: 0.02,
            status_message: String::new(),
            issues: Vec::new(),
            content: LlmCallContent {
                system_instructions: "Initial system prompt".to_string(),
                ..LlmCallContent::default()
            },
        };
        let model_call_1 = LlmConversationCall {
            trace_id: "tr1".to_string(),
            span_id: "sp-m1".to_string(),
            parent_span_id: "sp-agent".to_string(),
            kind: LlmCallKind::Answer,
            name: "chat 1".to_string(),
            model: "gpt-4o".to_string(),
            provider: "openai".to_string(),
            agent_name: String::new(),
            service_id: "svc-1".to_string(),
            status_is_error: false,
            tool_name: String::new(),
            user_label: "user-1".to_string(),
            start_ms: 1100,
            end_ms: 2000,
            input_tokens: 40,
            output_tokens: 20,
            cost_usd: 0.01,
            status_message: String::new(),
            issues: Vec::new(),
            content: LlmCallContent {
                system_instructions: "Updated system prompt".to_string(),
                input: vec![
                    LlmMessage {
                        role: "system".to_string(),
                        name: String::new(),
                        parts: vec![LlmMessagePart::text("Another system msg")],
                        finish_reason: String::new(),
                        cut_off: false,
                    },
                    LlmMessage {
                        role: "user".to_string(),
                        name: String::new(),
                        parts: vec![
                            LlmMessagePart::text("Check weather"),
                            LlmMessagePart {
                                part_type: LlmMessagePartType::Media,
                                modality: Some("image".to_string()),
                                uri: Some("https://img/1.png".to_string()),
                                ..LlmMessagePart::text("")
                            },
                        ],
                        finish_reason: String::new(),
                        cut_off: false,
                    },
                ],
                output: vec![LlmMessage {
                    role: "assistant".to_string(),
                    name: String::new(),
                    parts: vec![
                        LlmMessagePart::reasoning("need tool"),
                        LlmMessagePart {
                            part_type: LlmMessagePartType::ToolCall,
                            tool_call_id: Some("call-1".to_string()),
                            tool_name: Some("weather".to_string()),
                            arguments: Some("{\"city\":\"NYC\"}".to_string()),
                            ..LlmMessagePart::text("")
                        },
                    ],
                    finish_reason: "tool_calls".to_string(),
                    cut_off: false,
                }],
                finish_reasons: vec!["tool_calls".to_string()],
                ..LlmCallContent::default()
            },
        };
        let tool_call_ok = LlmConversationCall {
            trace_id: "tr1".to_string(),
            span_id: "sp-tool-ok".to_string(),
            parent_span_id: "sp-agent".to_string(),
            kind: LlmCallKind::Tool,
            name: "weather".to_string(),
            model: String::new(),
            provider: String::new(),
            agent_name: String::new(),
            service_id: "svc-1".to_string(),
            status_is_error: false,
            tool_name: "weather".to_string(),
            user_label: String::new(),
            start_ms: 2100,
            end_ms: 2500,
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
            status_message: String::new(),
            issues: Vec::new(),
            content: LlmCallContent {
                tool: Some(LlmToolRun {
                    id: "call-1".to_string(),
                    name: "weather".to_string(),
                    arguments: "{\"city\":\"NYC\"}".to_string(),
                    result: "Sunny 22C".to_string(),
                    cut_off: false,
                }),
                ..LlmCallContent::default()
            },
        };
        let tool_call_fail = LlmConversationCall {
            trace_id: "tr1".to_string(),
            span_id: "sp-tool-fail".to_string(),
            parent_span_id: "sp-agent".to_string(),
            kind: LlmCallKind::Tool,
            name: "backup".to_string(),
            model: String::new(),
            provider: String::new(),
            agent_name: String::new(),
            service_id: "svc-1".to_string(),
            status_is_error: false,
            tool_name: "weather".to_string(),
            user_label: String::new(),
            start_ms: 2600,
            end_ms: 2900,
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
            status_message: "tool timeout".to_string(),
            issues: vec![LlmAnswerIssue::Failed],
            content: LlmCallContent {
                tool: Some(LlmToolRun {
                    id: "call-2".to_string(),
                    name: String::new(),
                    arguments: "{}".to_string(),
                    result: String::new(),
                    cut_off: false,
                }),
                ..LlmCallContent::default()
            },
        };
        let model_call_2 = LlmConversationCall {
            trace_id: "tr1".to_string(),
            span_id: "sp-m2".to_string(),
            parent_span_id: "sp-agent".to_string(),
            kind: LlmCallKind::Answer,
            name: "chat 2".to_string(),
            model: "gpt-4o".to_string(),
            provider: "openai".to_string(),
            agent_name: String::new(),
            service_id: "svc-1".to_string(),
            status_is_error: false,
            tool_name: String::new(),
            user_label: "user-1".to_string(),
            start_ms: 3000,
            end_ms: 4000,
            input_tokens: 60,
            output_tokens: 30,
            cost_usd: 0.01,
            status_message: String::new(),
            issues: Vec::new(),
            content: LlmCallContent {
                input: vec![
                    LlmMessage {
                        role: "tool".to_string(),
                        name: String::new(),
                        parts: vec![LlmMessagePart::text("plain tool output")],
                        finish_reason: String::new(),
                        cut_off: false,
                    },
                    LlmMessage {
                        role: "tool".to_string(),
                        name: String::new(),
                        parts: vec![LlmMessagePart {
                            part_type: LlmMessagePartType::ToolResult,
                            text: "resolved result".to_string(),
                            tool_call_id: Some("call-3".to_string()),
                            tool_name: None,
                            ..LlmMessagePart::text("")
                        }],
                        finish_reason: String::new(),
                        cut_off: false,
                    },
                ],
                output: vec![LlmMessage {
                    role: "assistant".to_string(),
                    name: String::new(),
                    parts: vec![
                        LlmMessagePart::text("It is sunny 22C in NYC."),
                        LlmMessagePart {
                            part_type: LlmMessagePartType::Other,
                            ..LlmMessagePart::text("meta")
                        },
                    ],
                    finish_reason: "stop".to_string(),
                    cut_off: false,
                }],
                finish_reasons: vec!["stop".to_string()],
                ..LlmCallContent::default()
            },
        };

        let transcript = build_transcript(
            &[
                agent_call,
                model_call_1,
                tool_call_ok,
                tool_call_fail,
                model_call_2,
            ],
            &[],
        );
        assert_eq!(transcript.instructions, "Updated system prompt");
        assert!(transcript
            .steps
            .iter()
            .any(|s| s.step_type == LlmTranscriptStepType::Instructions));
        assert!(transcript
            .steps
            .iter()
            .any(|s| s.step_type == LlmTranscriptStepType::ToolCall));
        assert!(transcript
            .steps
            .iter()
            .any(|s| s.step_type == LlmTranscriptStepType::ToolResult));
        assert!(transcript
            .steps
            .iter()
            .any(|s| s.step_type == LlmTranscriptStepType::Failure));
        assert!(transcript
            .steps
            .iter()
            .any(|s| s.step_type == LlmTranscriptStepType::AssistantMessage));
        assert_eq!(transcript.input_tokens, 100);
        assert_eq!(transcript.output_tokens, 50);

        // Edge call kinds & failure/empty/silent branches in build_transcript
        let failed_wrapper = LlmConversationCall {
            span_id: "wrap-fail".into(),
            trace_id: "trace-edge".into(),
            parent_span_id: String::new(),
            name: "agent".into(),
            start_ms: 100,
            end_ms: 500,
            status_is_error: true,
            status_message: "agent crashed".into(),
            kind: LlmCallKind::Agent,
            model: "gpt-4o".into(),
            provider: "openai".into(),
            agent_name: "agent".into(),
            tool_name: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
            issues: vec![LlmAnswerIssue::Failed],
            user_label: String::new(),
            service_id: "svc-1".into(),
            content: LlmCallContent::default(),
        };
        let ok_child_embed = LlmConversationCall {
            span_id: "emb-1".into(),
            trace_id: "trace-edge".into(),
            parent_span_id: "wrap-fail".into(),
            name: "embed".into(),
            start_ms: 120,
            end_ms: 150,
            status_is_error: false,
            status_message: String::new(),
            kind: LlmCallKind::Embedding,
            model: "text-embedding-3".into(),
            provider: "openai".into(),
            agent_name: String::new(),
            tool_name: String::new(),
            input_tokens: 5,
            output_tokens: 0,
            cost_usd: 0.0,
            issues: Vec::new(),
            user_label: String::new(),
            service_id: "svc-1".into(),
            content: LlmCallContent::default(),
        };
        let failed_retrieval = LlmConversationCall {
            span_id: "ret-1".into(),
            trace_id: "trace-edge".into(),
            parent_span_id: String::new(),
            name: "retrieve".into(),
            start_ms: 160,
            end_ms: 190,
            status_is_error: true,
            status_message: "vector db down".into(),
            kind: LlmCallKind::Retrieval,
            model: String::new(),
            provider: String::new(),
            agent_name: String::new(),
            tool_name: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
            issues: vec![LlmAnswerIssue::Failed],
            user_label: String::new(),
            service_id: "svc-1".into(),
            content: LlmCallContent::default(),
        };
        let empty_parts_answer = LlmConversationCall {
            span_id: "ans-empty".into(),
            trace_id: "trace-edge".into(),
            parent_span_id: String::new(),
            name: "chat".into(),
            start_ms: 200,
            end_ms: 250,
            status_is_error: false,
            status_message: String::new(),
            kind: LlmCallKind::Answer,
            model: "gpt-4o".into(),
            provider: "openai".into(),
            agent_name: String::new(),
            tool_name: String::new(),
            input_tokens: 10,
            output_tokens: 0,
            cost_usd: 0.0,
            issues: Vec::new(),
            user_label: String::new(),
            service_id: "svc-1".into(),
            content: LlmCallContent {
                output: vec![LlmMessage {
                    role: "assistant".into(),
                    name: String::new(),
                    parts: Vec::new(),
                    finish_reason: String::new(),
                    cut_off: false,
                }],
                ..LlmCallContent::default()
            },
        };
        let silent_answer = LlmConversationCall {
            span_id: "ans-silent".into(),
            trace_id: "trace-edge".into(),
            parent_span_id: String::new(),
            name: "chat".into(),
            start_ms: 260,
            end_ms: 300,
            status_is_error: false,
            status_message: String::new(),
            kind: LlmCallKind::Answer,
            model: "gpt-4o".into(),
            provider: "openai".into(),
            agent_name: String::new(),
            tool_name: String::new(),
            input_tokens: 10,
            output_tokens: 0,
            cost_usd: 0.0,
            issues: Vec::new(),
            user_label: String::new(),
            service_id: "svc-1".into(),
            content: LlmCallContent::default(),
        };
        let failed_non_text_answer = LlmConversationCall {
            span_id: "ans-fail-tool".into(),
            trace_id: "trace-edge".into(),
            parent_span_id: String::new(),
            name: "chat".into(),
            start_ms: 310,
            end_ms: 360,
            status_is_error: true,
            status_message: "tool error".into(),
            kind: LlmCallKind::Answer,
            model: "gpt-4o".into(),
            provider: "openai".into(),
            agent_name: String::new(),
            tool_name: String::new(),
            input_tokens: 10,
            output_tokens: 0,
            cost_usd: 0.0,
            issues: vec![LlmAnswerIssue::Failed],
            user_label: String::new(),
            service_id: "svc-1".into(),
            content: LlmCallContent {
                output: vec![LlmMessage {
                    role: String::new(),
                    name: String::new(),
                    parts: vec![LlmMessagePart {
                        part_type: LlmMessagePartType::ToolCall,
                        tool_call_id: Some("tc-9".into()),
                        tool_name: Some("search".into()),
                        arguments: Some("{}".into()),
                        ..LlmMessagePart::text("")
                    }],
                    finish_reason: String::new(),
                    cut_off: false,
                }],
                ..LlmCallContent::default()
            },
        };
        let edge_tx = build_transcript(
            &[
                failed_wrapper,
                ok_child_embed,
                failed_retrieval,
                empty_parts_answer,
                silent_answer,
                failed_non_text_answer,
            ],
            &[],
        );
        assert!(edge_tx
            .steps
            .iter()
            .any(|s| s.step_type == LlmTranscriptStepType::Activity));
        assert!(edge_tx
            .steps
            .iter()
            .any(|s| s.step_type == LlmTranscriptStepType::SilentAnswer));
        assert!(
            edge_tx
                .steps
                .iter()
                .filter(|s| s.step_type == LlmTranscriptStepType::Failure)
                .count()
                >= 3
        );
    }

    #[test]
    fn instructions_include_app_context_and_cutoff_marker() {
        assert_eq!(
            joined_instructions("Base rules".into(), false, ""),
            "Base rules"
        );
        assert_eq!(
            joined_instructions("Base rules".into(), false, "App context"),
            "Base rules\n\nApp context"
        );
        assert_eq!(
            joined_instructions("Base rules".into(), true, "App context"),
            "Base rules…\n\nApp context"
        );
        assert_eq!(
            joined_instructions(String::new(), false, "Only context"),
            "Only context"
        );

        let call = LlmConversationCall {
            trace_id: "t-ctx".into(),
            span_id: "s-ctx".into(),
            parent_span_id: String::new(),
            name: "chat".into(),
            start_ms: 100,
            end_ms: 200,
            status_is_error: false,
            status_message: String::new(),
            kind: LlmCallKind::Answer,
            model: "gpt-4o".into(),
            provider: "openai".into(),
            agent_name: String::new(),
            tool_name: String::new(),
            input_tokens: 10,
            output_tokens: 5,
            cost_usd: 0.0,
            issues: Vec::new(),
            user_label: String::new(),
            service_id: "svc-1".into(),
            content: LlmCallContent {
                system_instructions: "Follow policy".into(),
                instructions_cut_off: true,
                input: vec![LlmMessage {
                    role: "user".into(),
                    name: String::new(),
                    parts: vec![LlmMessagePart {
                        part_type: LlmMessagePartType::AppContext,
                        text: "Tenant: acme".into(),
                        ..LlmMessagePart::text("")
                    }],
                    finish_reason: String::new(),
                    cut_off: false,
                }],
                output: vec![LlmMessage {
                    role: "assistant".into(),
                    name: String::new(),
                    parts: vec![LlmMessagePart::text("Ready")],
                    finish_reason: "stop".into(),
                    cut_off: false,
                }],
                ..LlmCallContent::default()
            },
        };
        let tx = build_transcript(&[call], &[]);
        assert_eq!(tx.instructions, "Follow policy…\n\nTenant: acme");
        assert!(tx.instructions_cut_off);
    }
}

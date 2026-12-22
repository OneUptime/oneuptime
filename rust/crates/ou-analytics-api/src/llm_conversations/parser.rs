//! Identity, scrub placeholders, reasoning extraction, and GenAI message parsing.

use super::*;

// ============================================================================
// Identity & Scrub Placeholder Helpers (LlmCallIdentity.ts + ScrubPlaceholderSql.ts)
// ============================================================================

/// Returns `true` when `value` carries a Redact placeholder, Mask stars, or Hash token.
pub fn is_scrub_placeholder(value: &str) -> bool {
    value.contains(SCRUB_REDACTED_PLACEHOLDER)
        || value.contains(SCRUB_MASK_MARK)
        || holds_scrub_hash_token(value)
}

/// Reads an AI call's person label identically to `LlmCallIdentity.readLlmCallPerson`:
/// email (when un-scrubbed), else id (when un-scrubbed), else `[REDACTED]` when either
/// held a scrub placeholder, else `""`.
pub fn read_llm_call_person(email: Option<&str>, id: Option<&str>) -> String {
    let email = email.map(str::trim).unwrap_or("");
    let id = id.map(str::trim).unwrap_or("");
    if !email.is_empty() && !is_scrub_placeholder(email) {
        return email.to_string();
    }
    if !id.is_empty() && !is_scrub_placeholder(id) {
        return id.to_string();
    }
    if !email.is_empty() || !id.is_empty() {
        return LLM_USAGE_HIDDEN_GROUP_KEY.to_string();
    }
    String::new()
}

pub(super) fn append_holds_scrub_placeholder_sql(stmt: &mut Statement, expr: &str) {
    stmt.push_sql("((position(");
    stmt.push_sql(expr);
    stmt.push_sql(", ");
    stmt.push_text_param(SCRUB_REDACTED_PLACEHOLDER, ParamOptions::plain());
    stmt.push_sql(") > 0 OR position(");
    stmt.push_sql(expr);
    stmt.push_sql(", ");
    stmt.push_text_param(SCRUB_MASK_MARK, ParamOptions::plain());
    stmt.push_sql(") > 0) OR match(");
    stmt.push_sql(expr);
    stmt.push_sql(", ");
    stmt.push_text_param(SCRUB_HASH_TOKEN_SQL_PATTERN, ParamOptions::plain());
    stmt.push_sql("))");
}

pub(super) fn append_llm_person_sql(stmt: &mut Statement) {
    const EMAIL_SQL: &str = "ifNull(llmUserEmail, '')";
    const ID_SQL: &str = "ifNull(llmUserId, '')";
    stmt.push_sql("multiIf(");
    stmt.push_sql(EMAIL_SQL);
    stmt.push_sql(" != '' AND NOT ");
    append_holds_scrub_placeholder_sql(stmt, EMAIL_SQL);
    stmt.push_sql(", ");
    stmt.push_sql(EMAIL_SQL);
    stmt.push_sql(", ");
    stmt.push_sql(ID_SQL);
    stmt.push_sql(" != '' AND NOT ");
    append_holds_scrub_placeholder_sql(stmt, ID_SQL);
    stmt.push_sql(", ");
    stmt.push_sql(ID_SQL);
    stmt.push_sql(", ");
    append_holds_scrub_placeholder_sql(stmt, EMAIL_SQL);
    stmt.push_sql(" OR ");
    append_holds_scrub_placeholder_sql(stmt, ID_SQL);
    stmt.push_sql(", ");
    stmt.push_text_param(LLM_USAGE_HIDDEN_GROUP_KEY, ParamOptions::plain());
    stmt.push_sql(", '')");
}

// ============================================================================
// ModelReasoning (Common/Utils/LLM/ModelReasoning.ts)
// ============================================================================

pub(super) struct ReasoningTagSpec {
    pub(super) open: &'static str,
    pub(super) close: &'static str,
    pub(super) case_sensitive: bool,
    pub(super) closes_template_block: bool,
}

pub(super) const REASONING_TAGS: &[ReasoningTagSpec] = &[
    ReasoningTagSpec {
        open: "<think>",
        close: "</think>",
        case_sensitive: false,
        closes_template_block: true,
    },
    ReasoningTagSpec {
        open: "<thinking>",
        close: "</thinking>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "<thought>",
        close: "</thought>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "<reasoning>",
        close: "</reasoning>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "<reason>",
        close: "</reason>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "<seed:think>",
        close: "</seed:think>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "<|begin_of_thought|>",
        close: "<|end_of_thought|>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "◁think▷",
        close: "◁/think▷",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "[THINK]",
        close: "[/THINK]",
        case_sensitive: true,
        closes_template_block: false,
    },
];

pub(super) struct ReasoningReading {
    pub(super) answer: String,
    pub(super) reasoning: String,
    pub(super) had_reasoning: bool,
}

pub(super) fn split_model_reasoning(text: &str) -> ReasoningReading {
    let lower = text.to_ascii_lowercase();
    let trimmed_start_idx = text.len() - text.trim_start().len();

    // 1. Opening tag at the start of the answer (possibly consecutive blocks).
    let mut cursor = trimmed_start_idx;
    let mut reasoning_blocks: Vec<String> = Vec::new();
    loop {
        let mut matched = false;
        let rem = &text[cursor..];
        let rem_lower = &lower[cursor..];
        for spec in REASONING_TAGS {
            let haystack = if spec.case_sensitive { rem } else { rem_lower };
            if haystack.starts_with(spec.open) {
                let inner_start = cursor + spec.open.len();
                let search_hay = if spec.case_sensitive {
                    &text[inner_start..]
                } else {
                    &lower[inner_start..]
                };
                if let Some(rel_close) = search_hay.find(spec.close) {
                    let block = text[inner_start..inner_start + rel_close].trim();
                    if !block.is_empty() {
                        reasoning_blocks.push(block.to_string());
                    }
                    let after_close = inner_start + rel_close + spec.close.len();
                    let ws_len = text[after_close..].len() - text[after_close..].trim_start().len();
                    cursor = after_close + ws_len;
                    matched = true;
                    break;
                } else {
                    // Unclosed opening block: whole remainder is reasoning.
                    let block = text[inner_start..].trim();
                    if !block.is_empty() {
                        reasoning_blocks.push(block.to_string());
                    }
                    return ReasoningReading {
                        answer: String::new(),
                        reasoning: reasoning_blocks.join("\n\n"),
                        had_reasoning: true,
                    };
                }
            }
        }
        if !matched {
            break;
        }
    }

    if !reasoning_blocks.is_empty() {
        return ReasoningReading {
            answer: text[cursor..].to_string(),
            reasoning: reasoning_blocks.join("\n\n"),
            had_reasoning: true,
        };
    }

    // 2. Closing `</think>` whose opening tag was injected by the chat template.
    for spec in REASONING_TAGS.iter().filter(|s| s.closes_template_block) {
        let hay = if spec.case_sensitive { text } else { &lower };
        if let Some(pos) = hay.find(spec.close) {
            // Skip if escaped by backslash or wrapped in inline backticks.
            let prev_byte = pos.checked_sub(1).and_then(|i| text.as_bytes().get(i));
            if matches!(prev_byte, Some(b'\\') | Some(b'`')) {
                continue;
            }
            let before = text[..pos].trim();
            let after = text[pos + spec.close.len()..].trim_start();
            return ReasoningReading {
                answer: after.to_string(),
                reasoning: before.to_string(),
                had_reasoning: true,
            };
        }
    }

    ReasoningReading {
        answer: text.to_string(),
        reasoning: String::new(),
        had_reasoning: false,
    }
}

// ============================================================================
// Message Parser (Common/Utils/Telemetry/LlmMessageParser.ts)
// ============================================================================

pub(super) struct AttributeReader {
    pub(super) flat: BTreeMap<String, Value>,
}

impl AttributeReader {
    pub(super) fn from_value(value: Option<&Value>) -> Self {
        let mut flat = BTreeMap::new();
        if let Some(Value::Object(map)) = value {
            flatten_map(map, "", &mut flat);
        }
        Self { flat }
    }

    pub(super) fn get(&self, key: &str) -> Option<&Value> {
        self.flat.get(key)
    }

    pub(super) fn first<'a>(&'a self, keys: &[&'a str]) -> Option<(&'a str, &'a Value)> {
        for &key in keys {
            if let Some(val) = self.flat.get(key) {
                if !is_blank_value(val) {
                    return Some((key, val));
                }
            }
        }
        None
    }

    pub(super) fn first_structured(&self, keys: &[&str]) -> Option<Value> {
        for &key in keys {
            if let Some(val) = self.flat.get(key) {
                if !is_blank_value(val) {
                    return Some(val.clone());
                }
            }
            let prefix = format!("{key}.");
            let mut rebuilt = Map::new();
            let mut found = false;
            for (k, v) in &self.flat {
                if let Some(rest) = k.strip_prefix(&prefix) {
                    found = true;
                    let segments: Vec<&str> = rest.split('.').collect();
                    insert_nested_path(&mut rebuilt, &segments, v.clone());
                }
            }
            if found {
                return Some(Value::Object(rebuilt));
            }
        }
        None
    }

    pub(super) fn first_string(&self, keys: &[&str]) -> String {
        self.first(keys)
            .map(|(_, v)| scalar_to_string(v).trim().to_string())
            .unwrap_or_default()
    }

    pub(super) fn keys_with_prefix(&self, prefix: &str) -> Vec<&str> {
        self.flat
            .keys()
            .filter(|k| k.starts_with(prefix))
            .map(String::as_str)
            .collect()
    }
}

pub(super) fn flatten_map(
    map: &Map<String, Value>,
    prefix: &str,
    out: &mut BTreeMap<String, Value>,
) {
    for (k, v) in map {
        let full_key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        if let Value::Object(nested) = v {
            if prefix.len() < 512 {
                flatten_map(nested, &full_key, out);
                continue;
            }
        }
        out.insert(full_key, v.clone());
    }
}

pub(super) fn insert_nested_path(root: &mut Map<String, Value>, path: &[&str], value: Value) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    if rest.is_empty() {
        root.insert((*first).to_string(), value);
        return;
    }
    let entry = root
        .entry((*first).to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    if let Value::Object(child) = entry {
        insert_nested_path(child, rest, value);
    }
}

pub(super) fn is_blank_value(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

pub(super) fn scalar_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

pub(super) fn value_to_text(v: Option<&Value>) -> String {
    let Some(v) = v else {
        return String::new();
    };
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => serde_json::to_string_pretty(v).unwrap_or_default(),
    }
}

pub(super) fn read_str_fields(obj: &Map<String, Value>, fields: &[&str]) -> String {
    for &field in fields {
        if let Some(v) = obj.get(field) {
            let s = scalar_to_string(v);
            if !s.is_empty() {
                return s;
            }
        }
    }
    String::new()
}

pub(super) fn unprefix_value(value: Value, prefix: &str, depth: usize) -> Value {
    if depth > 32 {
        return value;
    }
    match value {
        Value::Array(arr) => Value::Array(
            arr.into_iter()
                .map(|el| unprefix_value(el, prefix, depth + 1))
                .collect(),
        ),
        Value::Object(obj) => {
            let dotted = format!("{prefix}.");
            let mut rebuilt = Map::new();
            for (k, v) in obj {
                let (was_prefixed, field) = match k.strip_prefix(&dotted) {
                    Some(stripped) => (true, stripped),
                    None => (false, k.as_str()),
                };
                if field.is_empty() {
                    continue;
                }
                let child_prefix = format!("{prefix}.{field}");
                let child = unprefix_value(v, &child_prefix, depth + 1);
                if was_prefixed {
                    let segments: Vec<&str> = field.split('.').collect();
                    insert_nested_path(&mut rebuilt, &segments, child);
                } else {
                    rebuilt.insert(field.to_string(), child);
                }
            }
            Value::Object(rebuilt)
        }
        other => other,
    }
}

pub(super) fn to_structured(value: &Value, attr_key: &str, max_json_len: usize) -> Value {
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.len() <= max_json_len
                && (trimmed.starts_with('[') || trimmed.starts_with('{'))
            {
                if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                    return unprefix_value(parsed, attr_key, 0);
                }
            }
            value.clone()
        }
        Value::Array(_) | Value::Object(_) => unprefix_value(value.clone(), attr_key, 0),
        _ => value.clone(),
    }
}

pub(super) fn normalize_role(role: &str) -> String {
    match role.trim().to_ascii_lowercase().as_str() {
        "model" | "ai" | "bot" | "chatbot" | "assistant" => "assistant".to_string(),
        "human" | "user" => "user".to_string(),
        "developer" | "system" => "system".to_string(),
        "function" | "tool" | "ipython" => "tool".to_string(),
        other => other.to_string(),
    }
}

pub(super) fn is_media_part_type(ty: &str) -> bool {
    matches!(
        ty,
        "blob"
            | "file"
            | "uri"
            | "image"
            | "image_url"
            | "input_image"
            | "output_image"
            | "audio"
            | "input_audio"
            | "output_audio"
            | "video"
            | "document"
            | "input_file"
    )
}

pub(super) fn media_part(
    ty: &str,
    obj: &Map<String, Value>,
    modality_hint: &str,
) -> LlmMessagePart {
    let raw_uri = {
        let direct = read_str_fields(obj, &["uri", "url", "file_id", "fileUri", "file_uri"]);
        if !direct.is_empty() {
            direct
        } else if let Some(Value::Object(img)) = obj.get("image_url") {
            read_str_fields(img, &["url"])
        } else if let Some(Value::String(s)) = obj.get("image_url") {
            s.clone()
        } else {
            String::new()
        }
    };
    let uri = if raw_uri.starts_with("data:") || raw_uri.is_empty() {
        None
    } else {
        Some(raw_uri)
    };
    let mime_type = read_str_fields(obj, &["mime_type", "mimeType", "media_type"]);
    let mut modality = read_str_fields(obj, &["modality"]);
    if modality.is_empty() {
        modality = modality_hint.to_string();
    }
    if modality.is_empty() {
        modality = if mime_type.starts_with("image/") || ty.contains("image") {
            "image".to_string()
        } else if mime_type.starts_with("audio/") || ty.contains("audio") {
            "audio".to_string()
        } else if mime_type.starts_with("video/") {
            "video".to_string()
        } else {
            "file".to_string()
        };
    }
    LlmMessagePart {
        part_type: LlmMessagePartType::Media,
        text: String::new(),
        tool_call_id: None,
        tool_name: None,
        arguments: None,
        modality: Some(modality),
        mime_type: (!mime_type.is_empty()).then_some(mime_type),
        uri,
    }
}

pub(super) fn parts_from_element(element: &Value) -> Vec<LlmMessagePart> {
    if let Value::String(s) = element {
        return if s.is_empty() {
            Vec::new()
        } else {
            vec![LlmMessagePart::text(s.clone())]
        };
    }
    let Some(obj) = element.as_object() else {
        return Vec::new();
    };
    let ty = read_str_fields(obj, &["type"]).to_ascii_lowercase();

    if ty.is_empty() {
        if let Some(Value::String(text)) = obj.get("text") {
            let is_thought = obj.get("thought").and_then(Value::as_bool) == Some(true);
            return vec![if is_thought {
                LlmMessagePart::reasoning(text.clone())
            } else {
                LlmMessagePart::text(text.clone())
            }];
        }
        if let Some(Value::Object(fc)) =
            obj.get("functionCall").or_else(|| obj.get("function_call"))
        {
            let id = read_str_fields(fc, &["id"]);
            let name = read_str_fields(fc, &["name"]);
            let args = value_to_text(fc.get("args").or_else(|| fc.get("arguments")));
            return vec![LlmMessagePart {
                part_type: LlmMessagePartType::ToolCall,
                text: String::new(),
                tool_call_id: (!id.is_empty()).then_some(id),
                tool_name: Some(name),
                arguments: Some(args),
                modality: None,
                mime_type: None,
                uri: None,
            }];
        }
        if let Some(Value::Object(fr)) = obj
            .get("functionResponse")
            .or_else(|| obj.get("function_response"))
        {
            let id = read_str_fields(fr, &["id"]);
            let name = read_str_fields(fr, &["name"]);
            return vec![LlmMessagePart {
                part_type: LlmMessagePartType::ToolResult,
                text: value_to_text(fr.get("response")),
                tool_call_id: (!id.is_empty()).then_some(id),
                tool_name: (!name.is_empty()).then_some(name),
                arguments: None,
                modality: None,
                mime_type: None,
                uri: None,
            }];
        }
        if let Some(data) = obj
            .get("inlineData")
            .or_else(|| obj.get("inline_data"))
            .or_else(|| obj.get("fileData"))
        {
            let empty = Map::new();
            let d = data.as_object().unwrap_or(&empty);
            return vec![media_part("blob", d, "")];
        }
        if let Some(Value::String(content)) = obj.get("content") {
            return vec![LlmMessagePart::text(content.clone())];
        }
        return Vec::new();
    }

    match ty.as_str() {
        "text" | "input_text" | "output_text" => {
            vec![LlmMessagePart::text(read_str_fields(
                obj,
                &["content", "text"],
            ))]
        }
        "reasoning" | "thinking" => vec![LlmMessagePart::reasoning(read_str_fields(
            obj,
            &["content", "thinking", "text"],
        ))],
        "redacted_thinking" => vec![LlmMessagePart::reasoning("")],
        "refusal" => vec![LlmMessagePart::refusal(read_str_fields(
            obj,
            &["refusal", "content", "text"],
        ))],
        "tool_call" | "tool_use" | "function_call" | "server_tool_call" | "tool-call" => {
            let fn_obj = obj.get("function").and_then(Value::as_object);
            let args_val = obj
                .get("arguments")
                .or_else(|| obj.get("input"))
                .or_else(|| obj.get("args"))
                .or_else(|| obj.get("server_tool_call"))
                .or_else(|| fn_obj.and_then(|f| f.get("arguments")));
            let id = read_str_fields(obj, &["id", "call_id", "toolCallId"]);
            let mut name = read_str_fields(obj, &["name", "toolName"]);
            if name.is_empty() {
                if let Some(f) = fn_obj {
                    name = read_str_fields(f, &["name"]);
                }
            }
            vec![LlmMessagePart {
                part_type: LlmMessagePartType::ToolCall,
                text: String::new(),
                tool_call_id: (!id.is_empty()).then_some(id),
                tool_name: Some(name),
                arguments: Some(value_to_text(args_val)),
                modality: None,
                mime_type: None,
                uri: None,
            }]
        }
        "tool_call_response"
        | "tool_result"
        | "function_call_output"
        | "server_tool_call_response"
        | "tool-result" => {
            let resp = obj
                .get("response")
                .or_else(|| obj.get("content"))
                .or_else(|| obj.get("output"))
                .or_else(|| obj.get("result"))
                .or_else(|| obj.get("server_tool_call_response"));
            let text = match resp {
                Some(Value::Array(arr)) => content_to_text(arr),
                other => value_to_text(other),
            };
            let id = read_str_fields(obj, &["id", "tool_use_id", "call_id", "toolCallId"]);
            let name = read_str_fields(obj, &["name", "toolName"]);
            vec![LlmMessagePart {
                part_type: LlmMessagePartType::ToolResult,
                text,
                tool_call_id: (!id.is_empty()).then_some(id),
                tool_name: (!name.is_empty()).then_some(name),
                arguments: None,
                modality: None,
                mime_type: None,
                uri: None,
            }]
        }
        "compaction" => vec![LlmMessagePart::other(read_str_fields(obj, &["content"]))],
        other => {
            if is_media_part_type(other) {
                vec![media_part(other, obj, "")]
            } else {
                vec![LlmMessagePart::other(value_to_text(Some(element)))]
            }
        }
    }
}

pub(super) fn content_to_text(elements: &[Value]) -> String {
    elements
        .iter()
        .flat_map(parts_from_element)
        .filter(|p| p.part_type == LlmMessagePartType::Text)
        .map(|p| p.text)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn parts_from_content(content: &Value, max_json_len: usize) -> Vec<LlmMessagePart> {
    match content {
        Value::Null => Vec::new(),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('[') && trimmed.len() <= max_json_len {
                if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
                    if !arr.is_empty()
                        && arr.iter().all(|el| {
                            el.as_object()
                                .and_then(|o| o.get("type"))
                                .and_then(Value::as_str)
                                .is_some()
                        })
                    {
                        return arr.iter().flat_map(parts_from_element).collect();
                    }
                }
            }
            if s.is_empty() {
                Vec::new()
            } else {
                vec![LlmMessagePart::text(s.clone())]
            }
        }
        Value::Array(arr) => arr.iter().flat_map(parts_from_element).collect(),
        Value::Object(_) => {
            let parts = parts_from_element(content);
            if !parts.is_empty() {
                parts
            } else {
                vec![LlmMessagePart::text(value_to_text(Some(content)))]
            }
        }
        other => {
            let s = scalar_to_string(other);
            if s.is_empty() {
                Vec::new()
            } else {
                vec![LlmMessagePart::text(s)]
            }
        }
    }
}

pub(super) fn tool_calls_from_list(list: Option<&Value>) -> Vec<LlmMessagePart> {
    let Some(Value::Array(arr)) = list else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    for el in arr {
        let Some(obj) = el.as_object() else {
            continue;
        };
        let fn_obj = obj.get("function").and_then(Value::as_object);
        let id = read_str_fields(obj, &["id", "toolCallId", "tool_call_id"]);
        let mut name = fn_obj
            .map(|f| read_str_fields(f, &["name"]))
            .unwrap_or_default();
        if name.is_empty() {
            name = read_str_fields(obj, &["name", "toolName"]);
        }
        let args_val = fn_obj
            .and_then(|f| f.get("arguments"))
            .or_else(|| obj.get("arguments"))
            .or_else(|| obj.get("args"))
            .or_else(|| obj.get("input"));
        parts.push(LlmMessagePart {
            part_type: LlmMessagePartType::ToolCall,
            text: String::new(),
            tool_call_id: (!id.is_empty()).then_some(id),
            tool_name: Some(name),
            arguments: Some(value_to_text(args_val)),
            modality: None,
            mime_type: None,
            uri: None,
        });
    }
    parts
}

pub(super) fn normalize_message(raw: &Value, max_json_len: usize) -> Option<LlmMessage> {
    if let Value::String(s) = raw {
        return (!s.is_empty()).then(|| LlmMessage {
            role: String::new(),
            name: String::new(),
            parts: vec![LlmMessagePart::text(s.clone())],
            finish_reason: String::new(),
        });
    }
    let obj = raw.as_object()?;
    let role = normalize_role(&read_str_fields(obj, &["role", "author", "speaker"]));
    let mut parts: Vec<LlmMessagePart> = Vec::new();

    if let Some(Value::Array(raw_parts)) = obj.get("parts") {
        parts.extend(raw_parts.iter().flat_map(parts_from_element));
    }
    if let Some(content) = obj.get("content").filter(|v| !v.is_null()) {
        parts.extend(parts_from_content(content, max_json_len));
    } else if parts.is_empty() {
        if let Some(Value::String(text)) = obj.get("text") {
            parts.push(LlmMessagePart::text(text.clone()));
        }
    }

    parts.extend(tool_calls_from_list(obj.get("tool_calls")));
    parts.extend(tool_calls_from_list(obj.get("toolCalls")));

    if let Some(fc) = obj.get("function_call").filter(|v| v.is_object()) {
        let wrapped = Value::Array(vec![json!({ "function": fc })]);
        parts.extend(tool_calls_from_list(Some(&wrapped)));
    }
    if let Some(Value::String(refusal)) = obj.get("refusal") {
        if !refusal.is_empty() {
            parts.push(LlmMessagePart::refusal(refusal.clone()));
        }
    }

    let tool_call_id = read_str_fields(obj, &["tool_call_id", "toolCallId", "id"]);
    if role == "tool" {
        let tool_name = read_str_fields(obj, &["name"]);
        parts = parts
            .into_iter()
            .map(|p| {
                if p.part_type != LlmMessagePartType::Text {
                    p
                } else {
                    LlmMessagePart {
                        part_type: LlmMessagePartType::ToolResult,
                        text: p.text,
                        tool_call_id: (!tool_call_id.is_empty()).then(|| tool_call_id.clone()),
                        tool_name: (!tool_name.is_empty()).then(|| tool_name.clone()),
                        arguments: None,
                        modality: None,
                        mime_type: None,
                        uri: None,
                    }
                }
            })
            .collect();
    }

    parts.retain(|p| p.part_type != LlmMessagePartType::Text || !p.text.trim().is_empty());

    let finish_reason = read_str_fields(obj, &["finish_reason", "finishReason", "stop_reason"])
        .to_ascii_lowercase();

    if parts.is_empty() && role.is_empty() && finish_reason.is_empty() {
        return None;
    }

    Some(LlmMessage {
        name: if role == "tool" {
            String::new()
        } else {
            read_str_fields(obj, &["name"])
        },
        role,
        parts,
        finish_reason,
    })
}

pub(super) fn normalize_messages(
    raw: &Value,
    default_role: &str,
    max_json_len: usize,
) -> Vec<LlmMessage> {
    match raw {
        Value::Null => Vec::new(),
        Value::String(s) => {
            if s.trim().is_empty() {
                Vec::new()
            } else {
                vec![LlmMessage {
                    role: default_role.to_string(),
                    name: String::new(),
                    parts: vec![LlmMessagePart::text(s.clone())],
                    finish_reason: String::new(),
                }]
            }
        }
        Value::Array(arr) => {
            let mut out = Vec::new();
            for el in arr {
                if let Some(mut msg) = normalize_message(el, max_json_len) {
                    if msg.role.is_empty() {
                        msg.role = default_role.to_string();
                    }
                    out.push(msg);
                }
            }
            out
        }
        Value::Object(obj) => {
            if let Some(msgs) = obj.get("messages").filter(|v| v.is_array()) {
                return normalize_messages(msgs, default_role, max_json_len);
            }
            if let Some(Value::Array(choices)) = obj.get("choices") {
                let mut out = Vec::new();
                for choice in choices {
                    let Some(co) = choice.as_object() else {
                        continue;
                    };
                    let candidate = co
                        .get("message")
                        .or_else(|| co.get("delta"))
                        .cloned()
                        .or_else(|| {
                            co.get("text")
                                .and_then(Value::as_str)
                                .map(|t| json!({ "role": "assistant", "content": t }))
                        });
                    if let Some(cand) = candidate {
                        if let Some(mut msg) = normalize_message(&cand, max_json_len) {
                            if msg.role.is_empty() {
                                msg.role = default_role.to_string();
                            }
                            if msg.finish_reason.is_empty() {
                                msg.finish_reason =
                                    read_str_fields(co, &["finish_reason"]).to_ascii_lowercase();
                            }
                            out.push(msg);
                        }
                    }
                }
                return out;
            }
            if let Some(Value::Array(candidates)) = obj.get("candidates") {
                let mut out = Vec::new();
                for cand in candidates {
                    let Some(co) = cand.as_object() else {
                        continue;
                    };
                    if let Some(content) = co.get("content") {
                        if let Some(mut msg) = normalize_message(content, max_json_len) {
                            if msg.role.is_empty() {
                                msg.role = default_role.to_string();
                            }
                            if msg.finish_reason.is_empty() {
                                msg.finish_reason =
                                    read_str_fields(co, &["finishReason"]).to_ascii_lowercase();
                            }
                            out.push(msg);
                        }
                    }
                }
                return out;
            }
            if let Some(Value::Array(output)) = obj.get("output") {
                let mut parts = Vec::new();
                for item in output {
                    if let Some(io) = item.as_object() {
                        if io.get("role").and_then(Value::as_str).is_some() {
                            if let Some(msg) = normalize_message(item, max_json_len) {
                                parts.extend(msg.parts);
                            }
                            continue;
                        }
                        if read_str_fields(io, &["type"]) == "reasoning" {
                            let summary_text = match io.get("summary") {
                                Some(Value::Array(arr)) => content_to_text(arr),
                                other => value_to_text(other),
                            };
                            parts.push(LlmMessagePart::reasoning(summary_text));
                            continue;
                        }
                    }
                    parts.extend(parts_from_element(item));
                }
                return if parts.is_empty() {
                    Vec::new()
                } else {
                    vec![LlmMessage {
                        role: default_role.to_string(),
                        name: String::new(),
                        parts,
                        finish_reason: String::new(),
                    }]
                };
            }
            if obj.contains_key("role")
                || obj.contains_key("content")
                || obj.contains_key("parts")
                || obj.contains_key("tool_calls")
            {
                return normalize_message(raw, max_json_len)
                    .map(|mut msg| {
                        if msg.role.is_empty() {
                            msg.role = default_role.to_string();
                        }
                        vec![msg]
                    })
                    .unwrap_or_default();
            }
            for &field in &[
                "output", "answer", "response", "result", "text", "input", "question", "query",
                "prompt",
            ] {
                if let Some(Value::String(s)) = obj.get(field) {
                    if !s.trim().is_empty() {
                        return vec![LlmMessage {
                            role: default_role.to_string(),
                            name: String::new(),
                            parts: vec![LlmMessagePart::text(s.clone())],
                            finish_reason: String::new(),
                        }];
                    }
                }
            }
            let text = value_to_text(Some(raw));
            if !text.is_empty() && text != "{}" {
                vec![LlmMessage {
                    role: default_role.to_string(),
                    name: String::new(),
                    parts: vec![LlmMessagePart::text(text)],
                    finish_reason: String::new(),
                }]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy)]
pub(super) enum IndexedStyle {
    OpenLlmetry,
    OpenInference,
}

pub(super) struct IndexedConvention {
    pub(super) prefix: &'static str,
    pub(super) content_suffix: &'static str,
    pub(super) role_suffix: &'static str,
    pub(super) style: IndexedStyle,
}

pub(super) const PROMPT_INDEXED_CONVENTIONS: &[IndexedConvention] = &[
    IndexedConvention {
        prefix: "gen_ai.prompt",
        content_suffix: "content",
        role_suffix: "role",
        style: IndexedStyle::OpenLlmetry,
    },
    IndexedConvention {
        prefix: "llm.input_messages",
        content_suffix: "message.content",
        role_suffix: "message.role",
        style: IndexedStyle::OpenInference,
    },
];

pub(super) const COMPLETION_INDEXED_CONVENTIONS: &[IndexedConvention] = &[
    IndexedConvention {
        prefix: "gen_ai.completion",
        content_suffix: "content",
        role_suffix: "role",
        style: IndexedStyle::OpenLlmetry,
    },
    IndexedConvention {
        prefix: "llm.output_messages",
        content_suffix: "message.content",
        role_suffix: "message.role",
        style: IndexedStyle::OpenInference,
    },
];

pub(super) fn sub_indexed<'a>(
    bag: &'a BTreeMap<String, Value>,
    prefix: &str,
) -> BTreeMap<usize, BTreeMap<String, &'a Value>> {
    let mut result: BTreeMap<usize, BTreeMap<String, &'a Value>> = BTreeMap::new();
    for (k, v) in bag {
        let Some(rest) = k.strip_prefix(prefix) else {
            continue;
        };
        let Some((idx_str, tail)) = rest.split_once('.') else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            continue;
        };
        if idx_str != idx.to_string() {
            continue;
        }
        result.entry(idx).or_default().insert(tail.to_string(), v);
    }
    result
}

pub(super) fn read_indexed_messages(
    reader: &AttributeReader,
    conv: &IndexedConvention,
    max_json_len: usize,
) -> Option<Vec<LlmMessage>> {
    let prefix = format!("{}.", conv.prefix);
    let mut bags: BTreeMap<usize, BTreeMap<String, Value>> = BTreeMap::new();
    for key in reader.keys_with_prefix(&prefix) {
        let Some(rest) = key.strip_prefix(&prefix) else {
            continue;
        };
        let Some((idx_str, tail)) = rest.split_once('.') else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            continue;
        };
        if idx_str != idx.to_string() {
            continue;
        }
        if let Some(val) = reader.get(key) {
            bags.entry(idx)
                .or_default()
                .insert(tail.to_string(), val.clone());
        }
    }
    if bags.is_empty() {
        return None;
    }
    let mut messages = Vec::new();
    for bag in bags.values() {
        let msg = match conv.style {
            IndexedStyle::OpenLlmetry => {
                let mut tool_calls = Vec::new();
                for call_bag in sub_indexed(bag, "tool_calls.").values() {
                    let mut m = Map::new();
                    m.insert(
                        "id".into(),
                        Value::String(
                            call_bag
                                .get("id")
                                .map(|v| scalar_to_string(v))
                                .unwrap_or_default(),
                        ),
                    );
                    m.insert(
                        "name".into(),
                        Value::String(
                            call_bag
                                .get("name")
                                .map(|v| scalar_to_string(v))
                                .unwrap_or_default(),
                        ),
                    );
                    if let Some(a) = call_bag.get("arguments") {
                        m.insert("arguments".into(), (*a).clone());
                    }
                    tool_calls.push(Value::Object(m));
                }
                let mut obj = Map::new();
                obj.insert(
                    "role".into(),
                    Value::String(
                        bag.get(conv.role_suffix)
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                if let Some(c) = bag.get(conv.content_suffix) {
                    obj.insert("content".into(), c.clone());
                }
                obj.insert("tool_calls".into(), Value::Array(tool_calls));
                obj.insert(
                    "tool_call_id".into(),
                    Value::String(
                        bag.get("tool_call_id")
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                if let Some(r) = bag.get("refusal") {
                    obj.insert("refusal".into(), r.clone());
                }
                obj.insert(
                    "finish_reason".into(),
                    Value::String(
                        bag.get("finish_reason")
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                normalize_message(&Value::Object(obj), max_json_len)
            }
            IndexedStyle::OpenInference => {
                let mut content_arr: Vec<Value> = Vec::new();
                if let Some(t) = bag.get(conv.content_suffix) {
                    content_arr.push(t.clone());
                }
                for part_bag in sub_indexed(bag, "message.contents.").values() {
                    let part_type = part_bag
                        .get("message_content.type")
                        .map(|v| scalar_to_string(v).to_ascii_lowercase())
                        .unwrap_or_default();
                    if part_type == "image" {
                        let url = part_bag
                            .get("message_content.image.image.url")
                            .map(|v| scalar_to_string(v))
                            .unwrap_or_default();
                        content_arr.push(json!({ "type": "image", "url": url }));
                    } else {
                        let txt = part_bag
                            .get("message_content.text")
                            .map(|v| scalar_to_string(v))
                            .unwrap_or_default();
                        content_arr.push(json!({ "type": "text", "text": txt }));
                    }
                }
                let mut tool_calls = Vec::new();
                for call_bag in sub_indexed(bag, "message.tool_calls.").values() {
                    let mut m = Map::new();
                    m.insert(
                        "id".into(),
                        Value::String(
                            call_bag
                                .get("tool_call.id")
                                .map(|v| scalar_to_string(v))
                                .unwrap_or_default(),
                        ),
                    );
                    m.insert(
                        "name".into(),
                        Value::String(
                            call_bag
                                .get("tool_call.function.name")
                                .map(|v| scalar_to_string(v))
                                .unwrap_or_default(),
                        ),
                    );
                    if let Some(a) = call_bag.get("tool_call.function.arguments") {
                        m.insert("arguments".into(), (*a).clone());
                    }
                    tool_calls.push(Value::Object(m));
                }
                let mut obj = Map::new();
                obj.insert(
                    "role".into(),
                    Value::String(
                        bag.get(conv.role_suffix)
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                obj.insert(
                    "name".into(),
                    Value::String(
                        bag.get("message.name")
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                if content_arr.len() == 1 && content_arr[0].is_string() {
                    obj.insert("content".into(), content_arr.remove(0));
                } else if !content_arr.is_empty() {
                    obj.insert("content".into(), Value::Array(content_arr));
                }
                obj.insert("tool_calls".into(), Value::Array(tool_calls));
                obj.insert(
                    "tool_call_id".into(),
                    Value::String(
                        bag.get("message.tool_call_id")
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                normalize_message(&Value::Object(obj), max_json_len)
            }
        };
        if let Some(m) = msg {
            messages.push(m);
        }
    }
    Some(messages)
}

pub(super) fn message_from_event(
    attrs: &AttributeReader,
    default_role: &str,
    max_json_len: usize,
) -> Option<LlmMessage> {
    let mut nested = Map::new();
    for key in attrs.keys_with_prefix("message.") {
        if let (Some(rest), Some(v)) = (key.strip_prefix("message."), attrs.get(key)) {
            nested.insert(rest.to_string(), v.clone());
        }
    }
    let mut source = if !nested.is_empty() {
        match unprefix_value(Value::Object(nested), "message", 0) {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    } else {
        Map::new()
    };

    for &field in &[
        "content",
        "role",
        "tool_calls",
        "id",
        "tool_call_id",
        "name",
        "refusal",
    ] {
        if !source.contains_key(field) {
            if let Some(v) = attrs.get(field) {
                source.insert(field.to_string(), to_structured(v, field, max_json_len));
            }
        }
    }

    if let Some(ec_raw) = attrs.get(LLM_EVENT_CONTENT_ATTR) {
        if let Value::Object(ec) = to_structured(ec_raw, LLM_EVENT_CONTENT_ATTR, max_json_len) {
            let mut base = match ec.get("message").and_then(Value::as_object) {
                Some(inner) => {
                    let mut b = inner.clone();
                    if !b.contains_key("finish_reason") {
                        if let Some(fr) = ec.get("finish_reason") {
                            b.insert("finish_reason".into(), fr.clone());
                        }
                    }
                    b
                }
                None => ec,
            };
            for (k, v) in base.iter_mut() {
                if !source.contains_key(k) {
                    source.insert(k.clone(), v.clone());
                }
            }
        }
    }

    if let Some(content_val) = source.get("content").filter(|v| v.is_string()).cloned() {
        source.insert(
            "content".into(),
            to_structured(&content_val, "content", max_json_len),
        );
    }

    if read_str_fields(&source, &["role"]).is_empty() {
        source.insert("role".into(), Value::String(default_role.to_string()));
    }

    let mut msg = normalize_message(&Value::Object(source), max_json_len)?;
    if msg.finish_reason.is_empty() {
        if let Some(fr) = attrs.get("finish_reason") {
            msg.finish_reason = scalar_to_string(fr).to_ascii_lowercase();
        }
    }
    Some(msg)
}

pub(super) fn with_reasoning_apart(mut message: LlmMessage) -> LlmMessage {
    let mut changed = false;
    let mut parts = Vec::with_capacity(message.parts.len());
    for part in message.parts {
        if part.part_type == LlmMessagePartType::Text {
            let reading = split_model_reasoning(&part.text);
            if reading.had_reasoning {
                changed = true;
                parts.push(LlmMessagePart::reasoning(reading.reasoning));
                if !reading.answer.trim().is_empty() {
                    parts.push(LlmMessagePart {
                        text: reading.answer,
                        ..part
                    });
                }
                continue;
            }
        }
        parts.push(part);
    }
    message.parts = parts;
    let _ = changed;
    message
}

pub(super) fn strip_quotes(raw: &str) -> &str {
    raw.trim_matches('"')
}

pub(super) fn push_finish_reasons(val: Option<&Value>, out: &mut Vec<String>) {
    let Some(v) = val else {
        return;
    };
    if let Value::Array(arr) = v {
        for el in arr {
            push_finish_reasons(Some(el), out);
        }
        return;
    }
    let text = scalar_to_string(v);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if trimmed.starts_with('[') {
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
            for el in &arr {
                push_finish_reasons(Some(el), out);
            }
            return;
        }
    }
    for piece in trimmed.split(',') {
        let reason = strip_quotes(piece.trim()).to_ascii_lowercase();
        if !reason.is_empty() && !out.iter().any(|r| r == &reason) {
            out.push(reason);
        }
    }
}

pub(super) fn read_evaluations(events: &[&Map<String, Value>]) -> Vec<LlmEvaluationResult> {
    let mut out = Vec::new();
    for event in events {
        if read_str_fields(event, &["name"]) != LLM_EVALUATION_RESULT_EVENT_NAME {
            continue;
        }
        let attrs = AttributeReader::from_value(event.get("attributes"));
        let score_text = attrs
            .get("gen_ai.evaluation.score.value")
            .map(scalar_to_string)
            .unwrap_or_default();
        let score = score_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite());
        out.push(LlmEvaluationResult {
            name: attrs
                .get("gen_ai.evaluation.name")
                .map(|v| scalar_to_string(v).trim().to_string())
                .unwrap_or_default(),
            label: attrs
                .get("gen_ai.evaluation.score.label")
                .map(|v| scalar_to_string(v).trim().to_string())
                .unwrap_or_default(),
            score,
            explanation: attrs
                .get("gen_ai.evaluation.explanation")
                .map(|v| scalar_to_string(v).trim().to_string())
                .unwrap_or_default(),
        });
    }
    out
}

/// Parses all prompt, answer, system instruction, tool, and evaluation content
/// from a span's attributes and events (`LlmMessageParser.readCallContent`).
pub fn read_call_content(attributes: Option<&Value>, events: &[Value]) -> LlmCallContent {
    let max_json_len = LLM_MESSAGE_MAX_JSON_LENGTH;
    let reader = AttributeReader::from_value(attributes);
    let event_maps: Vec<&Map<String, Value>> = events.iter().filter_map(Value::as_object).collect();
    let details_event: Option<AttributeReader> = event_maps
        .iter()
        .find(|e| read_str_fields(e, &["name"]) == LLM_INFERENCE_DETAILS_EVENT_NAME)
        .map(|e| AttributeReader::from_value(e.get("attributes")));

    // 1. System instructions
    let system_instructions = {
        let found = reader.first(LLM_SYSTEM_INSTRUCTIONS_KEYS).or_else(|| {
            details_event
                .as_ref()
                .and_then(|d| d.first(LLM_SYSTEM_INSTRUCTIONS_KEYS))
        });
        match found {
            Some((key, val)) => {
                let structured = to_structured(val, key, max_json_len);
                match structured {
                    Value::String(s) => s.trim().to_string(),
                    other => parts_from_content(&other, max_json_len)
                        .into_iter()
                        .filter(|p| p.part_type == LlmMessagePartType::Text)
                        .map(|p| p.text)
                        .collect::<Vec<_>>()
                        .join("\n\n")
                        .trim()
                        .to_string(),
                }
            }
            None => String::new(),
        }
    };

    // 2. Input messages
    let input = read_input_messages(&reader, details_event.as_ref(), &event_maps, max_json_len);

    // 3. Output messages
    let mut output: Vec<LlmMessage> = Vec::new();
    let mut recorded = false;
    if let Some((key, val)) = reader.first(LLM_COMPLETION_JSON_KEYS) {
        recorded = true;
        let oversized = val.as_str().is_some_and(|s| s.len() > max_json_len);
        if !oversized {
            output = normalize_messages(
                &to_structured(val, key, max_json_len),
                "assistant",
                max_json_len,
            );
        }
    }
    if !recorded {
        if let Some(ref d) = details_event {
            if let Some(val) = d
                .get("gen_ai.output.messages")
                .filter(|v| !is_blank_value(v))
            {
                recorded = true;
                output = normalize_messages(
                    &to_structured(val, "gen_ai.output.messages", max_json_len),
                    "assistant",
                    max_json_len,
                );
            }
        }
    }
    if !recorded {
        for conv in COMPLETION_INDEXED_CONVENTIONS {
            if let Some(msgs) = read_indexed_messages(&reader, conv, max_json_len) {
                recorded = true;
                output = msgs
                    .into_iter()
                    .map(|mut m| {
                        if m.role.is_empty() {
                            m.role = "assistant".to_string();
                        }
                        m
                    })
                    .collect();
                break;
            }
        }
    }
    if !recorded {
        for event in &event_maps {
            let name = read_str_fields(event, &["name"]);
            if !LLM_COMPLETION_EVENT_NAMES.contains(&name.as_str()) {
                continue;
            }
            let er = AttributeReader::from_value(event.get("attributes"));
            if let Some(msg) = message_from_event(&er, "assistant", max_json_len) {
                output.push(msg);
            }
        }
    }

    // Vercel AI SDK separate tool calls
    if let Some((key, val)) = reader.first(LLM_RESPONSE_TOOL_CALLS_KEYS) {
        let tc_parts = tool_calls_from_list(Some(&to_structured(val, key, max_json_len)));
        if !tc_parts.is_empty() {
            if output.is_empty() {
                output.push(LlmMessage {
                    role: "assistant".to_string(),
                    name: String::new(),
                    parts: Vec::new(),
                    finish_reason: String::new(),
                });
            }
            if let Some(first) = output.first_mut() {
                first.parts.extend(tc_parts);
            }
        }
    }

    output = output.into_iter().map(with_reasoning_apart).collect();

    // 4. Finish reasons
    let mut finish_reasons = Vec::new();
    for &key in LLM_FINISH_REASON_KEYS {
        push_finish_reasons(reader.get(key), &mut finish_reasons);
    }
    if let Some(ref d) = details_event {
        push_finish_reasons(d.get("gen_ai.response.finish_reasons"), &mut finish_reasons);
    }
    for msg in &output {
        if !msg.finish_reason.is_empty() && !finish_reasons.iter().any(|r| r == &msg.finish_reason)
        {
            finish_reasons.push(msg.finish_reason.clone());
        }
    }

    // 5. Tool run
    let tool = {
        let name = reader.first_string(LLM_TOOL_NAME_KEYS);
        let id = reader.first_string(LLM_TOOL_CALL_ID_KEYS);
        if name.is_empty() && id.is_empty() {
            None
        } else {
            let args = value_to_text(reader.first_structured(LLM_TOOL_CALL_ARGS_KEYS).as_ref());
            let result = value_to_text(reader.first_structured(LLM_TOOL_CALL_RESULT_KEYS).as_ref());
            Some(LlmToolRun {
                id,
                name,
                arguments: args,
                result,
            })
        }
    };

    // 6. Error type & evaluations
    let mut error_type = reader.first_string(LLM_ERROR_TYPE_KEYS);
    if error_type.is_empty() {
        if let Some(ref d) = details_event {
            error_type = d.first_string(LLM_ERROR_TYPE_KEYS);
        }
    }
    let evaluations = read_evaluations(&event_maps);

    LlmCallContent {
        system_instructions,
        input,
        output,
        finish_reasons,
        tool,
        evaluations,
        error_type,
    }
}

pub(super) fn read_input_messages(
    reader: &AttributeReader,
    details_event: Option<&AttributeReader>,
    event_maps: &[&Map<String, Value>],
    max_json_len: usize,
) -> Vec<LlmMessage> {
    if let Some((key, val)) = reader.first(LLM_PROMPT_JSON_KEYS) {
        if val.as_str().is_some_and(|s| s.len() > max_json_len) {
            return Vec::new();
        }
        return normalize_messages(&to_structured(val, key, max_json_len), "user", max_json_len);
    }
    if let Some(d) = details_event {
        if let Some(val) = d
            .get("gen_ai.input.messages")
            .filter(|v| !is_blank_value(v))
        {
            return normalize_messages(
                &to_structured(val, "gen_ai.input.messages", max_json_len),
                "user",
                max_json_len,
            );
        }
    }
    for conv in PROMPT_INDEXED_CONVENTIONS {
        if let Some(msgs) = read_indexed_messages(reader, conv, max_json_len) {
            return msgs
                .into_iter()
                .map(|mut m| {
                    if m.role.is_empty() {
                        m.role = "user".to_string();
                    }
                    m
                })
                .collect();
        }
    }
    let mut out = Vec::new();
    for event in event_maps {
        let name = read_str_fields(event, &["name"]);
        if !LLM_PROMPT_EVENT_NAMES.contains(&name.as_str()) {
            continue;
        }
        let role_from_name = normalize_role(
            name.trim_start_matches("gen_ai.")
                .trim_end_matches(".message"),
        );
        let er = AttributeReader::from_value(event.get("attributes"));
        if let Some(msg) = message_from_event(&er, &role_from_name, max_json_len) {
            out.push(msg);
        }
    }
    out
}

pub(super) fn message_text(msg: &LlmMessage) -> String {
    msg.parts
        .iter()
        .filter(|p| {
            matches!(
                p.part_type,
                LlmMessagePartType::Text | LlmMessagePartType::Refusal
            )
        })
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_splitter_and_attribute_reader_cover_edge_cases() {
        // Consecutive reasoning blocks, unclosed block, template-closed block, escaped & backticked
        let r1 =
            split_model_reasoning("<think>step 1</think>\n<thought>step 2</thought>\nFinal answer");
        assert!(r1.had_reasoning);
        assert_eq!(r1.reasoning, "step 1\n\nstep 2");
        assert_eq!(r1.answer, "Final answer");

        let r_unclosed = split_model_reasoning("<think>still thinking");
        assert!(r_unclosed.had_reasoning);
        assert_eq!(r_unclosed.reasoning, "still thinking");
        assert!(r_unclosed.answer.is_empty());

        let r_tpl = split_model_reasoning("template reasoning</think> Answer here");
        assert!(r_tpl.had_reasoning);
        assert_eq!(r_tpl.reasoning, "template reasoning");
        assert_eq!(r_tpl.answer, "Answer here");

        let r_esc = split_model_reasoning(r"not reasoning \</think> `</think>` plain");
        assert!(!r_esc.had_reasoning);

        // AttributeReader nested flattening, first_structured rebuild, unprefix_value, to_structured
        let attrs = json!({
            "gen_ai": {
                "tool": {
                    "call": {
                        "arguments": {
                            "city": "Paris",
                            "units": "metric"
                        }
                    }
                }
            },
            "empty_str": "   ",
            "empty_arr": [],
            "flag": true,
            "num": 42
        });
        let reader = AttributeReader::from_value(Some(&attrs));
        assert!(reader.first(&["empty_str", "empty_arr", "flag"]).is_some());
        assert_eq!(reader.first_string(&["num"]), "42");
        assert_eq!(reader.first_string(&["flag"]), "true");
        let rebuilt = reader.first_structured(&["gen_ai.tool.call.arguments"]);
        assert_eq!(rebuilt, Some(json!({ "city": "Paris", "units": "metric" })));

        // insert_nested_path overwriting scalar with nested map + empty path
        let mut root = Map::new();
        root.insert("a".into(), json!("scalar"));
        insert_nested_path(&mut root, &[], json!(1));
        insert_nested_path(&mut root, &["a", "b", "c"], json!(9));
        assert_eq!(root["a"]["b"]["c"], json!(9));

        // unprefix_value with depth limit, dotted prefixes, arrays
        let prefixed = json!([{
            "gen_ai.prompt.content.text": "hi",
            "gen_ai.prompt.": "ignored-empty",
            "plain": 1
        }]);
        let unprefixed = unprefix_value(prefixed, "gen_ai.prompt", 0);
        assert_eq!(unprefixed[0]["content"]["text"], json!("hi"));
        assert_eq!(
            unprefix_value(json!({"k": "v"}), "p", 33),
            json!({"k": "v"})
        );

        assert_eq!(
            to_structured(&json!(r#"{"k":"v"}"#), "attr", 1024),
            json!({"k": "v"})
        );
        assert_eq!(to_structured(&json!(42), "attr", 1024), json!(42));
        assert_eq!(value_to_text(None), "");
        assert_eq!(value_to_text(Some(&Value::Null)), "");
        assert_eq!(value_to_text(Some(&json!(true))), "true");
        assert_eq!(value_to_text(Some(&json!(7))), "7");
        assert!(value_to_text(Some(&json!({"a": 1}))).contains("\"a\""));
    }

    #[test]
    fn parts_and_messages_normalization_cover_all_provider_formats() {
        assert_eq!(normalize_role("MODEL"), "assistant");
        assert_eq!(normalize_role("human"), "user");
        assert_eq!(normalize_role("developer"), "system");
        assert_eq!(normalize_role("ipython"), "tool");
        assert_eq!(normalize_role("custom"), "custom");

        // Untyped Gemini / Vertex parts: text, thought, functionCall, functionResponse, inlineData, content, empty
        assert!(parts_from_element(&json!("")).is_empty());
        assert!(parts_from_element(&json!(123)).is_empty());
        assert!(parts_from_element(&json!({})).is_empty());
        let p_thought = parts_from_element(&json!({ "text": "hmm", "thought": true }));
        assert_eq!(p_thought[0].part_type, LlmMessagePartType::Reasoning);
        let p_text = parts_from_element(&json!({ "text": "hello" }));
        assert_eq!(p_text[0].part_type, LlmMessagePartType::Text);
        let p_fc = parts_from_element(&json!({
            "functionCall": { "id": "fc1", "name": "weather", "args": { "city": "NYC" } }
        }));
        assert_eq!(p_fc[0].part_type, LlmMessagePartType::ToolCall);
        assert_eq!(p_fc[0].tool_name.as_deref(), Some("weather"));
        let p_fr = parts_from_element(&json!({
            "functionResponse": { "id": "fc1", "name": "weather", "response": { "temp": 20 } }
        }));
        assert_eq!(p_fr[0].part_type, LlmMessagePartType::ToolResult);
        let p_inline = parts_from_element(&json!({
            "inlineData": { "mimeType": "audio/wav", "uri": "https://cdn.example/a.wav" }
        }));
        assert_eq!(p_inline[0].part_type, LlmMessagePartType::Media);
        assert_eq!(p_inline[0].modality.as_deref(), Some("audio"));
        let p_content = parts_from_element(&json!({ "content": "plain" }));
        assert_eq!(p_content[0].text, "plain");

        // Typed parts: text, reasoning, redacted_thinking, refusal, tool_use, tool_result (array + scalar), compaction, media variants, unknown
        assert_eq!(
            parts_from_element(&json!({ "type": "output_text", "text": "hi" }))[0].text,
            "hi"
        );
        assert_eq!(
            parts_from_element(&json!({ "type": "thinking", "thinking": "plan" }))[0].part_type,
            LlmMessagePartType::Reasoning
        );
        assert_eq!(
            parts_from_element(&json!({ "type": "redacted_thinking" }))[0].part_type,
            LlmMessagePartType::Reasoning
        );
        assert_eq!(
            parts_from_element(&json!({ "type": "refusal", "refusal": "cannot comply" }))[0]
                .part_type,
            LlmMessagePartType::Refusal
        );
        let tc = parts_from_element(&json!({
            "type": "tool_call",
            "call_id": "c1",
            "function": { "name": "search", "arguments": "{\"q\":\"rust\"}" }
        }));
        assert_eq!(tc[0].tool_name.as_deref(), Some("search"));
        let tr = parts_from_element(&json!({
            "type": "tool_result",
            "tool_use_id": "c1",
            "content": [{ "type": "text", "text": "line1" }, { "type": "text", "text": "line2" }]
        }));
        assert_eq!(tr[0].text, "line1\nline2");
        let comp = parts_from_element(&json!({ "type": "compaction", "content": "summary" }));
        assert_eq!(comp[0].part_type, LlmMessagePartType::Other);
        let img_obj = parts_from_element(&json!({
            "type": "image_url",
            "image_url": { "url": "https://img.example/1.png" }
        }));
        assert_eq!(img_obj[0].modality.as_deref(), Some("image"));
        assert_eq!(img_obj[0].uri.as_deref(), Some("https://img.example/1.png"));
        let img_data = parts_from_element(&json!({
            "type": "image",
            "image_url": "data:image/png;base64,AAA"
        }));
        assert_eq!(img_data[0].uri, None);
        let vid = parts_from_element(&json!({
            "type": "video",
            "mime_type": "video/mp4",
            "uri": "https://cdn/v.mp4"
        }));
        assert_eq!(vid[0].modality.as_deref(), Some("video"));
        let doc = parts_from_element(&json!({ "type": "document", "file_id": "f1" }));
        assert_eq!(doc[0].modality.as_deref(), Some("file"));
        let unk = parts_from_element(&json!({ "type": "mystery_block", "x": 1 }));
        assert_eq!(unk[0].part_type, LlmMessagePartType::Other);

        // parts_from_content: JSON string array of typed parts, empty, object fallback, scalar
        let from_json_str = parts_from_content(
            &json!(r#"[{"type":"text","text":"a"},{"type":"refusal","refusal":"no"}]"#),
            4096,
        );
        assert_eq!(from_json_str.len(), 2);
        assert!(parts_from_content(&Value::Null, 4096).is_empty());
        assert!(parts_from_content(&json!(""), 4096).is_empty());
        assert_eq!(parts_from_content(&json!({"foo": "bar"}), 4096).len(), 1);
        assert_eq!(parts_from_content(&json!(123), 4096)[0].text, "123");

        // tool_calls_from_list + normalize_message (string, tool role, legacy function_call, refusal, empty)
        let tcs = tool_calls_from_list(Some(&json!([
            "skip",
            { "id": "t1", "toolName": "calc", "args": { "x": 1 } }
        ])));
        assert_eq!(tcs.len(), 1);
        assert!(normalize_message(&json!("hello"), 4096).is_some());
        assert!(normalize_message(&json!(""), 4096).is_none());
        assert!(normalize_message(&json!({}), 4096).is_none());
        let tool_msg = normalize_message(
            &json!({
                "role": "tool",
                "name": "calc",
                "tool_call_id": "t1",
                "content": "42",
                "function_call": { "name": "f", "arguments": "{}" },
                "refusal": "nope"
            }),
            4096,
        );
        assert!(tool_msg.is_some());
        if let Some(m) = tool_msg {
            assert_eq!(m.role, "tool");
            assert!(m
                .parts
                .iter()
                .any(|p| p.part_type == LlmMessagePartType::ToolResult));
            assert!(m
                .parts
                .iter()
                .any(|p| p.part_type == LlmMessagePartType::ToolCall));
            assert!(m
                .parts
                .iter()
                .any(|p| p.part_type == LlmMessagePartType::Refusal));
        }

        // normalize_messages across all wrapper shapes: messages, choices (message/delta/text), candidates, output (role + reasoning + element), single obj, named string fields, arbitrary JSON fallback
        assert!(normalize_messages(&Value::Null, "user", 4096).is_empty());
        assert!(normalize_messages(&json!("   "), "user", 4096).is_empty());
        assert_eq!(normalize_messages(&json!("hi"), "user", 4096).len(), 1);
        assert_eq!(
            normalize_messages(&json!({ "messages": [{ "content": "q" }] }), "user", 4096).len(),
            1
        );
        let choices = normalize_messages(
            &json!({
                "choices": [
                    "skip",
                    { "message": { "content": "a1" }, "finish_reason": "STOP" },
                    { "delta": { "content": "a2" } },
                    { "text": "a3", "finish_reason": "length" }
                ]
            }),
            "assistant",
            4096,
        );
        assert_eq!(choices.len(), 3);
        let cands = normalize_messages(
            &json!({
                "candidates": [
                    "skip",
                    { "content": { "parts": [{ "text": "gemini" }] }, "finishReason": "STOP" }
                ]
            }),
            "assistant",
            4096,
        );
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].finish_reason, "stop");
        let resp_api = normalize_messages(
            &json!({
                "output": [
                    { "type": "reasoning", "summary": [{ "type": "text", "text": "thought" }] },
                    { "role": "assistant", "content": "done" },
                    { "type": "text", "text": "extra" }
                ]
            }),
            "assistant",
            4096,
        );
        assert_eq!(resp_api.len(), 1);
        assert_eq!(resp_api[0].parts.len(), 3);
        assert_eq!(
            normalize_messages(
                &json!({ "role": "user", "content": "single" }),
                "user",
                4096
            )
            .len(),
            1
        );
        assert_eq!(
            normalize_messages(&json!({ "answer": "direct" }), "assistant", 4096)[0].parts[0].text,
            "direct"
        );
        assert_eq!(
            normalize_messages(&json!({ "custom_k": 99 }), "assistant", 4096).len(),
            1
        );
        assert!(normalize_messages(&json!({}), "assistant", 4096).is_empty());
    }

    #[test]
    fn indexed_conventions_events_evaluations_and_read_call_content_cover_all_branches() {
        // OpenLLMetry indexed prompts + completions with tool_calls & refusal
        let oll_attrs = json!({
            "gen_ai.system_instructions": [{ "type": "text", "text": "Be concise." }],
            "gen_ai.prompt.0.role": "user",
            "gen_ai.prompt.0.content": "What is 2+2?",
            "gen_ai.prompt.bad.content": "ignored",
            "gen_ai.prompt.01.content": "leading-zero-ignored",
            "gen_ai.completion.0.role": "assistant",
            "gen_ai.completion.0.content": "<think>add</think> 4",
            "gen_ai.completion.0.tool_calls.0.id": "tc-1",
            "gen_ai.completion.0.tool_calls.0.name": "add",
            "gen_ai.completion.0.tool_calls.0.arguments": "{\"a\":2,\"b\":2}",
            "gen_ai.completion.0.refusal": "none",
            "gen_ai.completion.0.finish_reason": "tool_calls",
            "ai.response.toolCalls": r#"[{"id":"tc-2","name":"verify","args":{"x":4}}]"#,
            "gen_ai.response.finish_reasons": r#"["stop","tool_calls"]"#,
            "gen_ai.tool.name": "add",
            "gen_ai.tool.call.id": "tc-1",
            "gen_ai.tool.call.arguments": "{\"a\":2,\"b\":2}",
            "gen_ai.tool.call.result": "4"
        });
        let eval_event = json!({
            "name": LLM_EVALUATION_RESULT_EVENT_NAME,
            "attributes": {
                "gen_ai.evaluation.name": "accuracy",
                "gen_ai.evaluation.score.value": "0.95",
                "gen_ai.evaluation.score.label": "pass",
                "gen_ai.evaluation.explanation": "correct"
            }
        });
        let parsed = read_call_content(Some(&oll_attrs), &[eval_event]);
        assert_eq!(parsed.system_instructions, "Be concise.");
        assert_eq!(parsed.input.len(), 1);
        assert_eq!(parsed.output.len(), 1);
        assert!(parsed.output[0]
            .parts
            .iter()
            .any(|p| p.part_type == LlmMessagePartType::Reasoning));
        assert!(parsed.output[0]
            .parts
            .iter()
            .any(|p| p.tool_call_id.as_deref() == Some("tc-2")));
        assert_eq!(parsed.finish_reasons, vec!["stop", "tool_calls"]);
        assert!(parsed.tool.is_some());
        assert_eq!(parsed.evaluations.len(), 1);
        assert_eq!(parsed.evaluations[0].score, Some(0.95));
        assert!(!message_text(&parsed.output[0]).is_empty());

        // OpenInference indexed prompts/completions with multimodal contents + tool calls
        let oi_attrs = json!({
            "llm.input_messages.0.message.role": "user",
            "llm.input_messages.0.message.name": "alice",
            "llm.input_messages.0.message.content": "Look at this",
            "llm.input_messages.0.message.contents.0.message_content.type": "image",
            "llm.input_messages.0.message.contents.0.message_content.image.image.url": "https://img/a.png",
            "llm.input_messages.0.message.contents.1.message_content.type": "text",
            "llm.input_messages.0.message.contents.1.message_content.text": "caption",
            "llm.output_messages.0.message.role": "assistant",
            "llm.output_messages.0.message.tool_calls.0.tool_call.id": "oi-1",
            "llm.output_messages.0.message.tool_calls.0.tool_call.function.name": "describe",
            "llm.output_messages.0.message.tool_calls.0.tool_call.function.arguments": "{}"
        });
        let oi = read_call_content(Some(&oi_attrs), &[]);
        assert_eq!(oi.input.len(), 1);
        assert_eq!(oi.output.len(), 1);

        // Fallback to inference details event + prompt/completion events + message_from_event nested & gen_ai.event.content
        let details_ev = json!({
            "name": LLM_INFERENCE_DETAILS_EVENT_NAME,
            "attributes": {
                "gen_ai.system_instructions": "System from details",
                "gen_ai.input.messages": [{ "role": "user", "content": "Details Q" }],
                "gen_ai.output.messages": [{ "role": "assistant", "content": "Details A" }],
                "gen_ai.response.finish_reasons": ["stop"],
                "error.type": "RateLimitError"
            }
        });
        let from_details = read_call_content(None, &[details_ev]);
        assert_eq!(from_details.system_instructions, "System from details");
        assert_eq!(from_details.error_type, "RateLimitError");
        assert_eq!(from_details.input.len(), 1);
        assert_eq!(from_details.output.len(), 1);

        let prompt_ev = json!({
            "name": "gen_ai.user.message",
            "attributes": {
                "message.content": "Event user Q"
            }
        });
        let choice_ev = json!({
            "name": "gen_ai.choice",
            "attributes": {
                "gen_ai.event.content": r#"{"message":{"role":"assistant","content":"Event A"},"finish_reason":"stop"}"#
            }
        });
        let from_evs = read_call_content(None, &[prompt_ev, choice_ev]);
        assert_eq!(from_evs.input.len(), 1);
        assert_eq!(from_evs.output.len(), 1);
        assert_eq!(from_evs.finish_reasons, vec!["stop"]);
    }
}

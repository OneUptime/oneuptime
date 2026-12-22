use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{highlight_row_of_json, opt_uuid_str, parse_llm_type, parse_lookup_uuid};
use crate::LlmType;

#[test]
fn mapping_helpers_cover_llm_types_uuids_and_highlight_row_json(
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(parse_llm_type("OpenAI"), LlmType::OpenAI);
    assert_eq!(parse_llm_type("AzureOpenAI"), LlmType::AzureOpenAI);
    assert_eq!(parse_llm_type("Anthropic"), LlmType::Anthropic);
    assert_eq!(parse_llm_type("Groq"), LlmType::Groq);
    assert_eq!(parse_llm_type("Mistral"), LlmType::Mistral);
    assert_eq!(parse_llm_type("Ollama"), LlmType::Ollama);
    assert_eq!(parse_llm_type("CustomProxy"), LlmType::OpenAICompatible);

    let uid = Uuid::new_v4();
    assert_eq!(parse_lookup_uuid(&format!("  {uid}  ")), Some(uid));
    assert_eq!(parse_lookup_uuid("not-a-uuid"), None);
    assert_eq!(opt_uuid_str(Some(uid)), Some(uid.to_string()));
    assert_eq!(opt_uuid_str(None), None);

    // Full highlight_row_of_json
    let mut row = Map::new();
    row.insert("_id".to_string(), json!(uid.to_string()));
    row.insert("title".to_string(), json!("Spike in 500s"));
    row.insert("insightType".to_string(), json!("ErrorSpike"));
    row.insert("severity".to_string(), json!("High"));
    row.insert("serviceName".to_string(), json!("checkout"));
    row.insert("telemetryServiceId".to_string(), json!("svc-1"));
    row.insert("occurrenceCount".to_string(), json!(42));
    row.insert("firstSeenAt".to_string(), json!("2026-01-01T00:00:00Z"));
    row.insert("lastSeenAt".to_string(), json!("2026-01-01T01:00:00Z"));
    row.insert("triageSummaryMarkdown".to_string(), json!("Triage summary"));

    let mapped = highlight_row_of_json(&row).ok_or("expected mapped highlight row")?;
    assert_eq!(mapped.id, uid.to_string());
    assert_eq!(mapped.title, "Spike in 500s");
    assert_eq!(mapped.occurrence_count, Some(42));
    assert!(mapped.first_seen_at.is_some());
    assert!(mapped.last_seen_at.is_some());

    // Missing or empty title returns None
    row.insert("title".to_string(), Value::String(String::new()));
    assert!(highlight_row_of_json(&row).is_none());
    Ok(())
}

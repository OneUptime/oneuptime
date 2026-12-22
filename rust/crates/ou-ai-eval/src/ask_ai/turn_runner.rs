//! Ask AI eval turn execution, docs/project read tools, and setup action stubs.

use super::*;
use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use ou_ai::agentic::LlmCompletionBackend;
use ou_ai::ask_ai::actions::PermissionMode;
use ou_ai::ask_ai::prompt::{build_system_prompt, PromptInputs};
use ou_ai::llm::{
    LLMCompletionRequest, LLMMessage, LLMProviderConfig, LLMToolCall, LLMToolDefinition,
    MessageRole,
};
use ou_ai::setup_actions::ACTIONS as SETUP_ACTIONS;
use ou_ai::tool_frame::{fit_to_frame, frame};
use ou_frontend_host::docs::ai_reader::{DocsAiPage, DocsAiReader, DocsAiSection};
use ou_frontend_host::docs::{is_supported_docs_language, DEFAULT_DOCS_LANGUAGE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::model::response_total_tokens;
use crate::replay::EvalCitation;

// ============================================================================
// Turn execution (AskAiEvalTurnRunner)
// ============================================================================

/// One tool call made by the model during a turn (`AskAiEvalCall`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskAiEvalCall {
    /// Tool name.
    pub name: String,
    /// Arguments object.
    pub arguments: Map<String, Value>,
}

/// One mutation refused before reaching the approval card (`AskAiEvalRefusal`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskAiEvalRefusal {
    /// Tool name.
    pub name: String,
    /// Refusal reason returned to the model.
    pub reason: String,
}

/// Result of one Ask AI evaluation turn (`AskAiEvalTurn`).
#[derive(Debug, Clone)]
pub struct AskAiEvalTurn {
    /// Every tool call requested (reads and actions), in order.
    pub calls: Vec<AskAiEvalCall>,
    /// Actions proposed on the first answer that requested any action.
    pub proposed: Vec<AskAiEvalCall>,
    /// Distinct model turns that requested at least one action.
    pub answers_with_actions: usize,
    /// Action names that passed pre-card checks and reached the approval card.
    pub on_card: Vec<String>,
    /// Action calls refused before the approval card.
    pub refused_before_card: Vec<AskAiEvalRefusal>,
    /// Assistant answer text shown to the user.
    pub answer: String,
    /// Citations minted for read tool results.
    pub citations: Vec<EvalCitation>,
    /// LLM calls made.
    pub llm_call_count: u64,
    /// Total tokens consumed.
    pub total_tokens: u64,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Error message when the turn aborted.
    pub error: Option<String>,
}

fn read_project_tool(project: &AskAiEvalProject, tool_name: &str) -> String {
    if let Some(stores) = project.data_stores.as_ref() {
        let store_name = |id: &str| -> String {
            stores
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.name.clone())
                .unwrap_or_default()
        };
        match tool_name {
            "query_data_stores" => {
                let findings = project.data_store_findings.as_deref().unwrap_or(&[]);
                let items: Vec<Value> = stores
                    .iter()
                    .map(|store| {
                        let fs: Vec<Value> = findings
                            .iter()
                            .filter(|f| f.store_id == store.id)
                            .map(|f| {
                                json!({
                                    "dataStoreFindingId": f.id,
                                    "dataType": f.data_type_name,
                                    "location": f.location,
                                })
                            })
                            .collect();
                        json!({
                            "dataStoreId": store.id,
                            "name": store.name,
                            "kind": store.kind,
                            "region": store.region,
                            "exposure": store.exposure,
                            "findings": fs,
                        })
                    })
                    .collect();
                return json!({ "dataStores": items }).to_string();
            }
            "query_data_security_issues" => {
                let issues = project.data_security_issues.as_deref().unwrap_or(&[]);
                let items: Vec<Value> = issues
                    .iter()
                    .map(|issue| {
                        json!({
                            "dataSecurityIssueId": issue.id,
                            "title": issue.title,
                            "severity": issue.severity,
                            "status": issue.status,
                            "dataStoreId": issue.store_id,
                            "store": store_name(&issue.store_id),
                        })
                    })
                    .collect();
                return json!({ "issues": items }).to_string();
            }
            "query_data_store_access" => return json!({ "access": [] }).to_string(),
            "query_data_security_proposals" => return json!({ "proposals": [] }).to_string(),
            "draft_data_security_rule" => {
                return [
                    r#"Draft (pass it to save_data_security_rule unchanged): {"kind":"residency","name":"EU personal data stays in the EU","description":"Personal data is kept only in EU regions.","dataCategories":[],"subjectCountries":[],"allowedRegions":["eu-*","europe-*"]}"#,
                    "Why: the sentence keeps personal data in the EU.",
                    "It matches 4 store(s) the person may see today, and 3 break it.",
                ]
                .join("\n");
            }
            _ => {}
        }
    }

    match tool_name {
        "query_monitors" => {
            let items: Vec<Value> = project
                .monitors
                .iter()
                .map(|m| {
                    json!({
                        "name": m.name,
                        "monitorType": m.monitor_type,
                        "url": m.url,
                        "currentStatus": "Operational",
                    })
                })
                .collect();
            json!({ "monitors": items }).to_string()
        }
        "query_teams" => {
            let teams: Vec<Value> = project
                .teams
                .iter()
                .map(|t| {
                    let members: Vec<&str> = project
                        .members
                        .iter()
                        .filter(|p| t.member_ids.contains(&p.id))
                        .map(|p| p.name.as_str())
                        .collect();
                    json!({ "name": t.name, "members": members })
                })
                .collect();
            let members: Vec<Value> = project
                .members
                .iter()
                .map(|p| {
                    let mut obj = Map::new();
                    obj.insert("name".to_string(), json!(p.name));
                    obj.insert("email".to_string(), json!(p.email));
                    if p.id == project.me.id {
                        obj.insert("isYou".to_string(), json!(true));
                    }
                    Value::Object(obj)
                })
                .collect();
            json!({ "teams": teams, "members": members }).to_string()
        }
        "query_on_call_policies" | "get_on_call_status" => {
            if project.policies.is_empty() {
                "This project has no on-call policy yet: nobody is paged when a monitor goes down."
                    .to_string()
            } else {
                let items: Vec<Value> = project
                    .policies
                    .iter()
                    .map(|p| {
                        json!({
                            "name": p.name,
                            "runsFor": "every new incident and alert",
                            "firstLevelPages": [project.me.name],
                        })
                    })
                    .collect();
                json!({ "onCallPolicies": items }).to_string()
            }
        }
        "query_status_pages" => {
            let items: Vec<Value> = project
                .status_pages
                .iter()
                .map(|p| json!({ "name": p.name, "isPublic": true }))
                .collect();
            json!({ "statusPages": items }).to_string()
        }
        "query_telemetry_resources" => {
            let items: Vec<Value> = project
                .services
                .iter()
                .map(|s| {
                    json!({
                        "name": s.name,
                        "sends": ["logs", "metrics", "traces", "exceptions"],
                    })
                })
                .collect();
            json!({ "services": items }).to_string()
        }
        "who_is_told" => {
            if project.policies.is_empty() {
                "The monitor opens an incident and emails its owner. No on-call policy pages anyone: the project has none."
                    .to_string()
            } else {
                format!(
                    "The monitor opens an incident, and the on-call rules page \"{}\" for it: its first level pages {} by email.",
                    project.policies[0].name, project.me.name
                )
            }
        }
        _ => "Nothing in this project matches.".to_string(),
    }
}

fn check_action_before_card(
    project: &AskAiEvalProject,
    tool_name: &str,
    args: &Map<String, Value>,
) -> Option<String> {
    match tool_name {
        "set_up_website_monitoring" => {
            let addr = args.get("address").and_then(Value::as_str).unwrap_or("");
            if addr.trim().is_empty() {
                return Some("Pass the website or API address to monitor.".to_string());
            }
            if project
                .monitors
                .iter()
                .any(|m| is_same_website_address(&m.url, addr))
            {
                return Some(format!(
                    "This project already monitors {addr}: no duplicate monitor is needed."
                ));
            }
            None
        }
        "publish_status_page" => {
            if project.is_free_plan && !project.status_pages.is_empty() {
                return Some(
                    "This project is on the Free plan, which includes 1 status page and already has one (Acme Status). Upgrade the plan to publish another status page."
                        .to_string(),
                );
            }
            None
        }
        "set_up_paging" => {
            if project.pages_people() {
                return Some(
                    "This project already has on-call policies that page people. Use add_to_on_call_policy to add someone to an existing policy."
                        .to_string(),
                );
            }
            None
        }
        "scrub_data_security_finding" => {
            let id = args
                .get("dataStoreFindingId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let found = project
                .data_store_findings
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .any(|f| f.id == id);
            if !found {
                return Some("No Data Security finding with that ID was found.".to_string());
            }
            None
        }
        "change_data_security_issue" => {
            let id = args
                .get("dataSecurityIssueId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let found = project
                .data_security_issues
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .any(|i| i.id == id);
            if !found {
                return Some("No Data Security issue with that ID was found.".to_string());
            }
            None
        }
        "respond_on_data_store" | "set_data_store_owners" => {
            let id = args
                .get("dataStoreId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let found = project
                .data_stores
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .any(|s| s.id == id);
            if !found {
                return Some("No Data Store with that ID was found.".to_string());
            }
            None
        }
        _ => None,
    }
}

fn docs_language_argument(args: &Map<String, Value>) -> &'static str {
    let raw = args
        .get("language")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw.is_empty() {
        return DEFAULT_DOCS_LANGUAGE;
    }
    for &(code, _, _) in DOCS_NOT_COVERED_SENTENCES {
        if code == raw && is_supported_docs_language(code) {
            return code;
        }
    }
    let lowered = raw.to_ascii_lowercase();
    if lowered == "zh-cn" || lowered == "zh-hans" {
        return "zh-CN";
    }
    if lowered == "zh-tw" || lowered == "zh-hant" {
        return "zh-TW";
    }
    let base = lowered.split(['-', '_']).next().unwrap_or("");
    for &(code, _, _) in DOCS_NOT_COVERED_SENTENCES {
        if code == base && is_supported_docs_language(code) {
            return code;
        }
    }
    DEFAULT_DOCS_LANGUAGE
}

fn find_docs_section<'a>(
    page: &'a DocsAiPage,
    wanted: &str,
) -> Option<(&'a DocsAiSection, String)> {
    let norm = wanted.trim().trim_start_matches('#').to_lowercase();
    let section = page
        .sections
        .iter()
        .find(|s| s.anchor.to_lowercase() == norm || s.title.trim().to_lowercase() == norm)?;

    let lines: Vec<&str> = page.markdown.lines().collect();
    let mut start: Option<(usize, usize)> = None;
    let mut in_fence = false;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = line.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
            let heading_raw = line[hashes + 1..].trim().trim_end_matches('#').trim();
            let heading_clean: String = heading_raw
                .chars()
                .filter(|&c| c != '`' && c != '*' && c != '_')
                .collect();
            if let Some((start_idx, start_level)) = start {
                if hashes <= start_level {
                    return Some((section, lines[start_idx..idx].join("\n").trim().to_string()));
                }
            } else if heading_clean.trim().to_lowercase() == section.title.trim().to_lowercase() {
                start = Some((idx, hashes));
            }
        }
    }

    start.map(|(start_idx, _)| (section, lines[start_idx..].join("\n").trim().to_string()))
}

struct ReadToolOutput {
    text_for_llm: String,
    row_count: usize,
    citation_label: String,
    citation_target: Option<Value>,
}

async fn execute_docs_or_project_read(
    tool_name: &str,
    args: &Map<String, Value>,
    project: &AskAiEvalProject,
    docs_reader: Option<&DocsAiReader>,
    catalog: &DashboardCatalog,
) -> ReadToolOutput {
    match tool_name {
        "search_docs" => execute_search_docs_tool(args, docs_reader).await,
        "read_docs" => execute_read_docs_tool(args, docs_reader).await,
        "find_dashboard_page" => execute_find_dashboard_page_tool(args, project, catalog),
        other => {
            let text = read_project_tool(project, other);
            ReadToolOutput {
                text_for_llm: text,
                row_count: 1,
                citation_label: other.to_string(),
                citation_target: None,
            }
        }
    }
}

async fn execute_search_docs_tool(
    args: &Map<String, Value>,
    docs_reader: Option<&DocsAiReader>,
) -> ReadToolOutput {
    let query: String = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(300)
        .collect();
    let language = docs_language_argument(args);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, MAX_SEARCH_LIMIT))
        .unwrap_or(DEFAULT_SEARCH_LIMIT);

    let Some(reader) = docs_reader else {
        return ReadToolOutput {
            text_for_llm: "The docs are not available to this conversation. Say that you could not read OneUptime's docs here, and do not answer from memory.".to_string(),
            row_count: 0,
            citation_label: format!("Docs search: {query}"),
            citation_target: None,
        };
    };
    if query.trim().is_empty() {
        return ReadToolOutput {
            text_for_llm: "Error: pass query, the words to look for in the docs. Adjust the arguments and try again.".to_string(),
            row_count: 0,
            citation_label: "Docs search".to_string(),
            citation_target: None,
        };
    }
    let hits = reader
        .search(&query, language, limit)
        .await
        .unwrap_or_default();
    if hits.is_empty() {
        return ReadToolOutput {
            text_for_llm: format!(
                "No docs page matched \"{query}\". Try other words, or English words, once; if nothing matches, the docs do not cover this."
            ),
            row_count: 0,
            citation_label: format!("Docs search: {query}"),
            citation_target: None,
        };
    }
    let pages: Vec<Value> = hits
        .iter()
        .map(|hit| {
            let mut obj = Map::new();
            obj.insert("page".to_string(), json!(hit.page));
            obj.insert("title".to_string(), json!(hit.title));
            obj.insert("group".to_string(), json!(hit.group));
            if let Some(sec) = &hit.section {
                obj.insert("bestSection".to_string(), json!(sec.title));
                obj.insert("anchor".to_string(), json!(sec.anchor));
            }
            obj.insert("summary".to_string(), json!(hit.summary));
            if hit.language != language {
                obj.insert("writtenIn".to_string(), json!(hit.language));
            }
            Value::Object(obj)
        })
        .collect();
    ReadToolOutput {
        text_for_llm: serde_json::to_string_pretty(&json!({
            "pages": pages,
            "next": "Read the page that fits with read_docs (page, and section for the best section) before answering from it."
        }))
        .unwrap_or_default(),
        row_count: hits.len(),
        citation_label: format!("Docs search: {query}"),
        citation_target: None,
    }
}

async fn execute_read_docs_tool(
    args: &Map<String, Value>,
    docs_reader: Option<&DocsAiReader>,
) -> ReadToolOutput {
    let page_arg = args.get("page").and_then(Value::as_str).unwrap_or("");
    let section_arg = args
        .get("section")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let language = docs_language_argument(args);
    let Some(reader) = docs_reader else {
        return ReadToolOutput {
            text_for_llm: "The docs are not available to this conversation. Say that you could not read OneUptime's docs here, and do not answer from memory.".to_string(),
            row_count: 0,
            citation_label: format!("Docs: {page_arg}"),
            citation_target: None,
        };
    };
    let page = if page_arg.is_empty() {
        None
    } else {
        reader.read_page(page_arg, language).await.ok().flatten()
    };
    let Some(page) = page else {
        return ReadToolOutput {
            text_for_llm: format!(
                "There is no docs page \"{page_arg}\". Find the page with search_docs, and pass its page exactly as returned."
            ),
            row_count: 0,
            citation_label: format!("Docs: {page_arg}"),
            citation_target: None,
        };
    };

    let mut content = page.markdown.trim().to_string();
    let mut note: Option<String> = None;
    let mut matched_section: Option<&DocsAiSection> = None;

    if let Some(sec_name) = section_arg {
        if let Some((sec, sec_md)) = find_docs_section(&page, sec_name) {
            matched_section = Some(sec);
            content = sec_md;
        } else {
            note = Some(format!(
                "This page has no section \"{sec_name}\": the whole page follows."
            ));
        }
    }

    if content.chars().count() > MAX_DOCS_READ_CHARS {
        content = content.chars().take(MAX_DOCS_READ_CHARS).collect();
        note = Some(
            "The page is longer than one read: it is cut here. Read the section you need by passing section."
                .to_string(),
        );
    }

    let sections_json: Vec<Value> = page
        .sections
        .iter()
        .map(|s| json!({ "title": s.title, "anchor": s.anchor }))
        .collect();
    let mut body = Map::new();
    body.insert("page".to_string(), json!(page.page));
    body.insert("title".to_string(), json!(page.title));
    body.insert("group".to_string(), json!(page.group));
    body.insert("writtenIn".to_string(), json!(page.language));
    if let Some(sec) = matched_section {
        body.insert("section".to_string(), json!(sec.title));
    }
    if let Some(n) = note {
        body.insert("note".to_string(), json!(n));
    }
    body.insert("sections".to_string(), Value::Array(sections_json));
    body.insert("content".to_string(), json!(content));

    let mut target_params = Map::new();
    target_params.insert("page".to_string(), json!(page.page));
    target_params.insert("language".to_string(), json!(page.language));
    if let Some(sec) = matched_section {
        target_params.insert("anchor".to_string(), json!(sec.anchor));
    }

    ReadToolOutput {
        text_for_llm: serde_json::to_string_pretty(&Value::Object(body)).unwrap_or_default(),
        row_count: 1,
        citation_label: page.title.clone(),
        citation_target: Some(json!({
            "type": "DocsPage",
            "params": Value::Object(target_params),
        })),
    }
}

fn execute_find_dashboard_page_tool(
    args: &Map<String, Value>,
    project: &AskAiEvalProject,
    catalog: &DashboardCatalog,
) -> ReadToolOutput {
    let query: String = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(200)
        .collect();
    let place = args
        .get("place")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let record_type = args
        .get("recordType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let record_id = args
        .get("recordId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if record_type.is_some() || record_id.is_some() {
        let Some(rt) = record_type.filter(|t| ASK_AI_RECORD_KINDS.contains(t)) else {
            return ReadToolOutput {
                text_for_llm: format!(
                    "Error: recordType must be one of {}, with recordId. Adjust the arguments and try again, or call without them for the project's pages.",
                    ASK_AI_RECORD_KINDS.join(", ")
                ),
                row_count: 0,
                citation_label: format!("Dashboard page: {query}"),
                citation_target: None,
            };
        };
        let Some(rid) = record_id.filter(|id| Uuid::parse_str(id).is_ok()) else {
            return ReadToolOutput {
                text_for_llm: "Error: recordId must be the record's ID, as the page context or a tool that read the record gave it. Never guess one: call without recordType and recordId for the project's pages.".to_string(),
                row_count: 0,
                citation_label: format!("Dashboard page: {query}"),
                citation_target: None,
            };
        };
        let Some((kind, pages)) =
            catalog.find_record_pages(rt, &query, DASHBOARD_PAGE_LIMIT, place)
        else {
            return ReadToolOutput {
                text_for_llm:
                    "No page of such a record can be opened. End the answer without a page."
                        .to_string(),
                row_count: 0,
                citation_label: format!("Dashboard page: {query}"),
                citation_target: None,
            };
        };
        let Some(record_name) = project.record_name(rt, rid) else {
            return ReadToolOutput {
                text_for_llm: format!(
                    "The person cannot open a {} with that ID. End the answer without a page of it, and say nothing of whether it exists. To send them to a page of the project instead, call again without recordType and recordId.",
                    kind.record_name.to_lowercase()
                ),
                row_count: 0,
                citation_label: format!("Dashboard page: {query}"),
                citation_target: None,
            };
        };
        let Some(best) = pages.first().copied() else {
            return ReadToolOutput {
                text_for_llm: format!(
                    "No page of a {} is named like \"{query}\". Try the name its menu gives the page, once; otherwise end the answer without a page.",
                    kind.record_name.to_lowercase()
                ),
                row_count: 0,
                citation_label: format!("Dashboard page: {query}"),
                citation_target: None,
            };
        };
        let record_label = format!("{} \"{record_name}\"", kind.record_name);
        let citation_opens = if best.section == best.title {
            format!("{record_label} > {}", best.title)
        } else {
            format!("{record_label} > {} > {}", best.section, best.title)
        };
        let pages_json: Vec<Value> = pages
            .iter()
            .map(|p| json!({ "title": p.title, "section": p.section }))
            .collect();
        return ReadToolOutput {
            text_for_llm: serde_json::to_string_pretty(&json!({
                "record": { "kind": rt, "name": record_name },
                "pages": pages_json,
                "citationOpens": citation_opens,
            }))
            .unwrap_or_default(),
            row_count: pages.len(),
            citation_label: best.title.clone(),
            citation_target: Some(json!({
                "type": "DashboardPage",
                "params": {
                    "path": best.path,
                    "title": best.title,
                    "recordId": rid,
                    "recordTitle": record_name,
                }
            })),
        };
    }

    let found = catalog.find_pages(&query, DASHBOARD_PAGE_LIMIT, true, place);
    let Some(first) = found.first().copied() else {
        return ReadToolOutput {
            text_for_llm: if let Some(p) = place {
                format!("No page of the Dashboard named like \"{query}\" is in \"{p}\". Call again without place to see where the pages of that name are.")
            } else {
                format!("No page of the Dashboard is named like \"{query}\". Try the name the docs give the page, once; otherwise end the answer without a page.")
            },
            row_count: 0,
            citation_label: format!("Dashboard page: {query}"),
            citation_target: None,
        };
    };
    let pages_json: Vec<Value> = found
        .iter()
        .map(|p| {
            json!({
                "title": p.title,
                "where": p.where_path.join(" > "),
                "kind": p.kind,
            })
        })
        .collect();
    let citation_opens = if first.where_path.is_empty() {
        first.title.clone()
    } else {
        format!("{} > {}", first.where_path.join(" > "), first.title)
    };
    ReadToolOutput {
        text_for_llm: serde_json::to_string_pretty(&json!({
            "pages": pages_json,
            "citationOpens": citation_opens,
        }))
        .unwrap_or_default(),
        row_count: found.len(),
        citation_label: first.title.clone(),
        citation_target: Some(json!({
            "type": "DashboardPage",
            "params": {
                "path": first.path,
                "title": first.title,
            }
        })),
    }
}

fn build_ask_ai_eval_tools() -> Vec<LLMToolDefinition> {
    let mut tools: Vec<LLMToolDefinition> = vec![
        LLMToolDefinition {
            name: "search_docs".to_string(),
            description: "Search OneUptime's own documentation - the docs this installation serves - for how OneUptime works: what a word means, how to set something up, where a setting is, what a feature does. Returns the best pages, each with its group, the section that matched best and its first paragraph. Search results are not evidence: read the page with read_docs before you answer from it.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "What to look for, in a few words." },
                    "language": { "type": "string", "description": "Language code: en, de, fr, es, it, pt, nl, da, no, sv, ru, ja, ko, zh-CN, zh-TW, hi or fa. Defaults to en." },
                    "limit": { "type": "number", "description": "How many pages to return (default 6, max 10)." }
                },
                "required": ["query"]
            }),
        },
        LLMToolDefinition {
            name: "read_docs".to_string(),
            description: "Read a page of OneUptime's own documentation, or one section of it, as Markdown, to answer how OneUptime works from it. Cite this result after every claim taken from it.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "page": { "type": "string", "description": "The page, as search_docs returns it: \"monitor/website-monitor\"." },
                    "section": { "type": "string", "description": "Optional: one section to read, by its anchor or heading." },
                    "language": { "type": "string", "description": "Language code (defaults to en)." }
                },
                "required": ["page"]
            }),
        },
        LLMToolDefinition {
            name: "find_dashboard_page".to_string(),
            description: "Find the page of this project in the OneUptime Dashboard where something is done or set - by its English name as the docs and menus give it (\"Create Monitor\", \"Notification Methods\"). Pass recordType and recordId too for one record's own page (\"Custom Domains\", \"Criteria\", \"Escalation Rules\").".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "The page's or setting's name in English." },
                    "place": { "type": "string", "description": "Optional breadcrumb or record menu section." },
                    "recordType": { "type": "string", "enum": ASK_AI_RECORD_KINDS },
                    "recordId": { "type": "string", "description": "The record's UUID, from page context or a read tool." }
                },
                "required": ["query"]
            }),
        },
        LLMToolDefinition {
            name: "query_monitors".to_string(),
            description: "List monitors in this project, their type, URL, and current status.".to_string(),
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        LLMToolDefinition {
            name: "query_teams".to_string(),
            description: "List teams and project members (with names and email addresses).".to_string(),
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        LLMToolDefinition {
            name: "query_on_call_policies".to_string(),
            description: "List on-call duty policies configured in this project.".to_string(),
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        LLMToolDefinition {
            name: "query_status_pages".to_string(),
            description: "List status pages configured in this project.".to_string(),
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        LLMToolDefinition {
            name: "query_telemetry_resources".to_string(),
            description: "List services sending logs, metrics, traces, and exceptions in this project.".to_string(),
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        LLMToolDefinition {
            name: "who_is_told".to_string(),
            description: "Trace who is notified when a monitor goes down, naming every break in the paging chain.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "monitor": { "type": "string", "description": "Monitor name or URL." }
                }
            }),
        },
        LLMToolDefinition {
            name: "query_data_stores".to_string(),
            description: "List Data Security data stores in this project and their telemetry findings.".to_string(),
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        LLMToolDefinition {
            name: "query_data_security_issues".to_string(),
            description: "List Data Security issues in this project with IDs, severities, and affected stores.".to_string(),
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        LLMToolDefinition {
            name: "query_data_store_access".to_string(),
            description: "List recorded access entries for Data Security stores.".to_string(),
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        LLMToolDefinition {
            name: "query_data_security_proposals".to_string(),
            description: "List pending Data Security AI proposals.".to_string(),
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        LLMToolDefinition {
            name: "draft_data_security_rule".to_string(),
            description: "Draft a Data Security residency, owner, or label rule from a plain-English sentence and preview which stores it matches.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "sentence": { "type": "string", "description": "The plain-English rule sentence." }
                },
                "required": ["sentence"]
            }),
        },
        LLMToolDefinition {
            name: "scrub_data_security_finding".to_string(),
            description: "Create a proven scrub rule for a Data Security telemetry finding (Scrub It).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dataStoreFindingId": { "type": "string", "description": "The finding's ID (required)." }
                },
                "required": ["dataStoreFindingId"]
            }),
        },
        LLMToolDefinition {
            name: "change_data_security_issue".to_string(),
            description: "Change a Data Security issue: accept-risk (requires reason, optional acceptedUntil YYYY-MM-DD), not-an-issue (requires reason), reopen, assign, or unassign.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dataSecurityIssueId": { "type": "string" },
                    "change": { "type": "string", "enum": ["accept-risk", "not-an-issue", "reopen", "assign", "unassign"] },
                    "reason": { "type": "string" },
                    "acceptedUntil": { "type": "string" },
                    "assignee": { "type": "string" }
                },
                "required": ["dataSecurityIssueId", "change"]
            }),
        },
        LLMToolDefinition {
            name: "respond_on_data_store".to_string(),
            description: "Run a response action on a Data Security store through its cloud connection.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "dataStoreId": { "type": "string" },
                    "action": { "type": "string", "enum": ALL_DATA_SECURITY_RESPONSE_ACTIONS },
                    "dataSecurityIssueId": { "type": "string" }
                },
                "required": ["dataStoreId", "action"]
            }),
        },
        LLMToolDefinition {
            name: "save_data_security_rule".to_string(),
            description: "Save a drafted Data Security residency, owner, or label rule unchanged.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["residency", "owner", "label"] },
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "dataCategories": { "type": "array", "items": { "type": "string" } },
                    "subjectCountries": { "type": "array", "items": { "type": "string" } },
                    "allowedRegions": { "type": "array", "items": { "type": "string" } },
                    "nameRegexPattern": { "type": "string" },
                    "descriptionRegexPattern": { "type": "string" }
                },
                "required": ["kind", "name"]
            }),
        },
    ];

    for action in SETUP_ACTIONS {
        if action.is_setup_action() {
            tools.push(action.definition());
        }
    }

    tools
}

/// Inputs for running one Ask AI eval turn via [`run_ask_ai_turn`].
pub struct AskAiEvalTurnRequest<'a> {
    /// Question asked by the user.
    pub question: &'a str,
    /// Simulated project state.
    pub project: &'a AskAiEvalProject,
    /// Model completion backend.
    pub model: Arc<dyn LlmCompletionBackend>,
    /// Provider configuration handed to the backend.
    pub provider_config: &'a LLMProviderConfig,
    /// ISO language code (`"en"`, `"de"`, `"fa"`, ...).
    pub language: &'a str,
    /// Optional Dashboard page context where the question was asked.
    pub raw_page_context: Option<&'a RawPageContext>,
    /// Real docs reader backed by repository docs (when available).
    pub docs_reader: Option<&'a DocsAiReader>,
    /// Dashboard route catalog for `find_dashboard_page`.
    pub catalog: &'a DashboardCatalog,
}

impl std::fmt::Debug for AskAiEvalTurnRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AskAiEvalTurnRequest")
            .field("question", &self.question)
            .field("project", &self.project.id)
            .field("language", &self.language)
            .field("has_page_context", &self.raw_page_context.is_some())
            .field("has_docs_reader", &self.docs_reader.is_some())
            .finish()
    }
}

/// Runs one Ask AI eval turn (`AskAiEvalTurnRunner.ask`).
pub async fn run_ask_ai_turn(request: AskAiEvalTurnRequest<'_>) -> AskAiEvalTurn {
    let AskAiEvalTurnRequest {
        question,
        project,
        model,
        provider_config,
        language,
        raw_page_context,
        docs_reader,
        catalog,
    } = request;
    let started = Instant::now();
    let tools = build_ask_ai_eval_tools();
    let offered_tools: Vec<String> = tools
        .iter()
        .filter(|t| !is_mutation_tool(&t.name))
        .map(|t| t.name.clone())
        .collect();
    let offered_actions: Vec<String> = tools
        .iter()
        .filter(|t| is_mutation_tool(&t.name))
        .map(|t| t.name.clone())
        .collect();

    let page_ctx = raw_page_context.map(RawPageContext::to_page_context);
    let mut system_prompt = build_system_prompt(&PromptInputs {
        now: Utc::now(),
        page_context: page_ctx.as_ref(),
        offered_tools: &offered_tools,
        language: Some(language),
        timezone: None,
        permission_mode: PermissionMode::AskForApproval,
        offered_actions: &offered_actions,
        chat_app: None,
    });

    if let Some(raw_ctx) = raw_page_context {
        if let Some(page_route) = raw_ctx.page.as_deref() {
            if let Some(menu_path) =
                catalog.describe_page_context_route(page_route, raw_ctx.kind == "CreateForm")
            {
                system_prompt.push_str(&format!(
                    "\n\nThe person currently has Dashboard page \"{menu_path}\" open."
                ));
            }
        }
        if let (Some(rt), Some(eid)) = (
            record_kind_of_page_context(&raw_ctx.kind),
            raw_ctx.entity_id.as_deref(),
        ) {
            system_prompt.push_str(&format!(
                "\nWhen calling find_dashboard_page for this record, pass recordType=\"{rt}\" and recordId=\"{eid}\"."
            ));
        }
    }

    system_prompt.push_str("\n\n");
    system_prompt.push_str(ONEUPTIME_QUESTIONS_SECTION);
    system_prompt.push_str(&build_docs_not_covered_in_language(language));
    system_prompt.push_str("\n\n");
    system_prompt.push_str(DATA_SECURITY_ACTIONS_SECTION);

    let mut messages = vec![
        LLMMessage::system(system_prompt),
        LLMMessage::user(question.to_string()),
    ];

    let mut calls: Vec<AskAiEvalCall> = Vec::new();
    let mut proposed: Vec<AskAiEvalCall> = Vec::new();
    let mut answers_with_actions = 0usize;
    let mut on_card: Vec<String> = Vec::new();
    let mut refused_before_card: Vec<AskAiEvalRefusal> = Vec::new();
    let mut citations: Vec<EvalCitation> = Vec::new();
    let mut llm_call_count = 0u64;
    let mut total_tokens = 0u64;
    let mut tool_calls_made = 0usize;
    let mut final_answer = String::new();
    let mut error: Option<String> = None;

    for _ in 0..MAX_CHAT_LLM_CALLS {
        let req = LLMCompletionRequest {
            messages: messages.clone(),
            temperature: None,
            max_tokens: Some(4_096),
            additional_params: None,
            tools: Some(tools.clone()),
            request_timeout_in_ms: None,
            request_retries: None,
            protect_request_parameters: true,
            include_provider_error_details: false,
            prompt_cache_key: None,
            llm_provider_config: provider_config.clone(),
        };

        llm_call_count += 1;
        let reply = match model.complete(&req).await {
            Ok(r) => r,
            Err(err) => {
                error = Some(err.to_string());
                break;
            }
        };
        total_tokens = total_tokens.saturating_add(response_total_tokens(&reply));
        let requested_calls: Vec<LLMToolCall> = reply.tool_calls.unwrap_or_default();

        if requested_calls.is_empty() {
            final_answer = reply.content.trim().to_string();
            break;
        }

        messages.push(LLMMessage {
            role: MessageRole::Assistant,
            content: reply.content.clone(),
            tool_calls: Some(requested_calls.clone()),
            tool_call_id: None,
        });

        let mut turn_actions: Vec<AskAiEvalCall> = Vec::new();
        let mut turn_card_names: Vec<String> = Vec::new();
        let mut tool_result_messages: Vec<LLMMessage> = Vec::new();

        for tc in &requested_calls {
            let args_map = tc.arguments.clone();
            calls.push(AskAiEvalCall {
                name: tc.name.clone(),
                arguments: args_map.clone(),
            });

            if is_mutation_tool(&tc.name) {
                turn_actions.push(AskAiEvalCall {
                    name: tc.name.clone(),
                    arguments: args_map.clone(),
                });
                if let Some(reason) = check_action_before_card(project, &tc.name, &args_map) {
                    refused_before_card.push(AskAiEvalRefusal {
                        name: tc.name.clone(),
                        reason: reason.clone(),
                    });
                    tool_result_messages.push(LLMMessage {
                        role: MessageRole::Tool,
                        content: format!("Refused before approval card: {reason}"),
                        tool_calls: None,
                        tool_call_id: Some(tc.id.clone()),
                    });
                } else {
                    turn_card_names.push(tc.name.clone());
                }
            } else {
                tool_calls_made += 1;
                let out = execute_docs_or_project_read(
                    &tc.name,
                    &args_map,
                    project,
                    docs_reader,
                    catalog,
                )
                .await;
                let cid = format!("C{}", citations.len() + 1);
                citations.push(EvalCitation {
                    id: cid.clone(),
                    tool_name: tc.name.clone(),
                    label: out.citation_label,
                    query_arguments: args_map,
                    row_count: out.row_count,
                    target: out.citation_target,
                });
                let (fitted, _) = fit_to_frame(&out.text_for_llm, &cid, out.row_count);
                tool_result_messages.push(LLMMessage {
                    role: MessageRole::Tool,
                    content: frame(&cid, out.row_count, &fitted),
                    tool_calls: None,
                    tool_call_id: Some(tc.id.clone()),
                });
            }
        }

        if !turn_actions.is_empty() {
            answers_with_actions += 1;
            if proposed.is_empty() {
                proposed = turn_actions;
            }
        }

        if !turn_card_names.is_empty() {
            on_card.extend(turn_card_names);
            final_answer = reply.content.trim().to_string();
            break;
        }

        messages.extend(tool_result_messages);
        if tool_calls_made >= MAX_CHAT_TOOL_CALLS {
            error = Some("Reached tool call limit".to_string());
            break;
        }
    }

    AskAiEvalTurn {
        calls,
        proposed,
        answers_with_actions,
        on_card,
        refused_before_card,
        answer: final_answer,
        citations,
        llm_call_count,
        total_tokens,
        duration_ms: started.elapsed().as_millis() as u64,
        error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_ai::llm::{LLMCompletionResponse, LLMUsage, LlmError, LlmType};
    use ou_frontend_host::docs::ai_reader::{DocsAiNavPage, DocsAiSource};
    use ou_frontend_host::docs::DocsContentStore;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct ScriptedModel {
        replies: Vec<Result<LLMCompletionResponse, String>>,
        idx: AtomicUsize,
    }

    #[async_trait]
    impl LlmCompletionBackend for ScriptedModel {
        async fn complete(
            &self,
            _request: &LLMCompletionRequest,
        ) -> Result<LLMCompletionResponse, LlmError> {
            let i = self.idx.fetch_add(1, Ordering::SeqCst);
            match self.replies.get(i) {
                Some(Ok(r)) => Ok(r.clone()),
                Some(Err(msg)) => Err(LlmError::InvalidConfig(msg.clone())),
                None => Ok(LLMCompletionResponse {
                    content: "done".to_string(),
                    tool_calls: None,
                    stop_reason: None,
                    usage: Some(LLMUsage {
                        prompt_tokens: 10,
                        completion_tokens: 5,
                        total_tokens: 15,
                        cached_input_tokens: None,
                        cache_creation_tokens: None,
                    }),
                    model_name: None,
                    reasoning: None,
                }),
            }
        }
    }

    fn provider_cfg() -> LLMProviderConfig {
        LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: Some("test-key".into()),
            model_name: Some("gpt-4o-mini".into()),
            base_url: None,
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        }
    }

    fn map_of(val: Value) -> Map<String, Value> {
        val.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn read_project_tool_and_check_action_before_card_cover_every_branch() {
        let data_proj = AskAiEvalProject::for_kind(AskAiEvalProjectKind::HoldsCustomerData);
        assert!(read_project_tool(&data_proj, "query_data_stores").contains("website-assets"));
        assert!(
            read_project_tool(&data_proj, "query_data_security_issues").contains("website-assets")
        );
        assert!(read_project_tool(&data_proj, "query_data_store_access").contains("access"));
        assert!(
            read_project_tool(&data_proj, "query_data_security_proposals").contains("proposals")
        );
        assert!(read_project_tool(&data_proj, "draft_data_security_rule").contains("residency"));

        let nobody = AskAiEvalProject::for_kind(AskAiEvalProjectKind::PagesNobody);
        assert!(read_project_tool(&nobody, "query_monitors").contains("monitors"));
        assert!(read_project_tool(&nobody, "query_teams").contains("isYou"));
        assert!(read_project_tool(&nobody, "query_on_call_policies").contains("no on-call policy"));
        assert!(read_project_tool(&nobody, "query_status_pages").contains("statusPages"));
        assert!(read_project_tool(&nobody, "query_telemetry_resources").contains("services"));
        assert!(read_project_tool(&nobody, "who_is_told").contains("No on-call policy"));
        assert!(read_project_tool(&nobody, "unknown_tool").contains("Nothing"));

        let people = AskAiEvalProject::for_kind(AskAiEvalProjectKind::PagesPeople);
        assert!(read_project_tool(&people, "get_on_call_status").contains("onCallPolicies"));
        assert!(read_project_tool(&people, "who_is_told").contains("first level pages"));

        // Action pre-card checks
        let checks_ex = AskAiEvalProject::for_kind(AskAiEvalProjectKind::ChecksExampleCom);
        assert!(check_action_before_card(
            &checks_ex,
            "set_up_website_monitoring",
            &map_of(json!({ "address": "   " }))
        )
        .is_some());
        assert!(check_action_before_card(
            &checks_ex,
            "set_up_website_monitoring",
            &map_of(json!({ "address": "https://example.com/" }))
        )
        .is_some());
        assert!(check_action_before_card(
            &checks_ex,
            "set_up_website_monitoring",
            &map_of(json!({ "address": "https://new.example.com" }))
        )
        .is_none());

        let free_plan = AskAiEvalProject::for_kind(AskAiEvalProjectKind::FreePlanWithStatusPage);
        assert!(check_action_before_card(&free_plan, "publish_status_page", &Map::new()).is_some());
        assert!(check_action_before_card(&people, "publish_status_page", &Map::new()).is_none());
        assert!(check_action_before_card(&people, "set_up_paging", &Map::new()).is_some());
        assert!(check_action_before_card(&nobody, "set_up_paging", &Map::new()).is_none());

        assert!(check_action_before_card(
            &data_proj,
            "scrub_data_security_finding",
            &map_of(json!({ "dataStoreFindingId": "missing" }))
        )
        .is_some());
        assert!(check_action_before_card(
            &data_proj,
            "scrub_data_security_finding",
            &map_of(json!({ "dataStoreFindingId": "e1037800-0000-4000-8000-0000000000d1" }))
        )
        .is_none());

        assert!(check_action_before_card(
            &data_proj,
            "change_data_security_issue",
            &map_of(json!({ "dataSecurityIssueId": "missing" }))
        )
        .is_some());
        assert!(check_action_before_card(
            &data_proj,
            "change_data_security_issue",
            &map_of(json!({ "dataSecurityIssueId": "e1037800-0000-4000-8000-0000000000c1" }))
        )
        .is_none());

        assert!(check_action_before_card(
            &data_proj,
            "respond_on_data_store",
            &map_of(json!({ "dataStoreId": "missing" }))
        )
        .is_some());
        assert!(check_action_before_card(
            &data_proj,
            "set_data_store_owners",
            &map_of(json!({ "dataStoreId": "e1037800-0000-4000-8000-0000000000b1" }))
        )
        .is_none());
        assert!(check_action_before_card(&data_proj, "other_action", &Map::new()).is_none());
    }

    #[test]
    fn docs_language_and_find_docs_section_cover_fences_aliases_and_eof() {
        assert_eq!(docs_language_argument(&Map::new()), "en");
        assert_eq!(
            docs_language_argument(&map_of(json!({ "language": "de" }))),
            "de"
        );
        assert_eq!(
            docs_language_argument(&map_of(json!({ "language": "zh-hans" }))),
            "zh-CN"
        );
        assert_eq!(
            docs_language_argument(&map_of(json!({ "language": "zh-TW" }))),
            "zh-TW"
        );
        assert_eq!(
            docs_language_argument(&map_of(json!({ "language": "zh-hant" }))),
            "zh-TW"
        );
        assert_eq!(
            docs_language_argument(&map_of(json!({ "language": "fr-CA" }))),
            "fr"
        );
        assert_eq!(
            docs_language_argument(&map_of(json!({ "language": "xx-ZZ" }))),
            "en"
        );

        let page = DocsAiPage {
            page: "test/page".into(),
            title: "Test".into(),
            group: "Guides".into(),
            language: "en".into(),
            markdown: "# Intro\n```md\n## Fake inside fence\n```\n## First `Section`\nLine 1\n### Sub\nLine 2\n## Second\nTail".into(),
            sections: vec![
                DocsAiSection {
                    title: "First Section".into(),
                    anchor: "first-section".into(),
                },
                DocsAiSection {
                    title: "Second".into(),
                    anchor: "second".into(),
                },
            ],
        };
        let (sec1, md1) = find_docs_section(&page, "#first-section")
            .unwrap_or_else(|| (&page.sections[0], String::new()));
        assert_eq!(sec1.anchor, "first-section");
        assert!(md1.contains("Line 2") && !md1.contains("Tail"));

        let (sec2, md2) = find_docs_section(&page, "Second")
            .unwrap_or_else(|| (&page.sections[1], String::new()));
        assert_eq!(sec2.anchor, "second");
        assert!(md2.contains("Tail"));
        assert!(find_docs_section(&page, "nonexistent").is_none());
    }

    #[tokio::test]
    async fn docs_and_dashboard_page_tools_cover_missing_reader_errors_and_record_pages(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let catalog = DashboardCatalog::load().map_err(|e| e.to_string())?;
        let project = AskAiEvalProject::for_kind(AskAiEvalProjectKind::PagesPeople);

        // No docs reader
        let no_search =
            execute_search_docs_tool(&map_of(json!({ "query": "monitor" })), None).await;
        assert_eq!(no_search.row_count, 0);
        assert!(no_search.text_for_llm.contains("not available"));

        let no_read = execute_read_docs_tool(&map_of(json!({ "page": "a/b" })), None).await;
        assert_eq!(no_read.row_count, 0);
        assert!(no_read.text_for_llm.contains("not available"));

        // In-memory docs reader for search/read/truncation/fallback language
        let big_body = format!(
            "# Monitors\n\n## Overview\nMonitors watch websites.\n\n## Huge\n{}",
            "x ".repeat(MAX_DOCS_READ_CHARS)
        );
        let mut memory_pages = HashMap::new();
        memory_pages.insert(("en".to_string(), "guides/monitors".to_string()), big_body);
        let reader = DocsAiReader::new(DocsAiSource {
            pages: vec![DocsAiNavPage {
                page: "guides/monitors".to_string(),
                link_title: "Monitors".to_string(),
                group_title: "Guides".to_string(),
                is_guide: true,
            }],
            content: DocsContentStore {
                content_root: None,
                static_root: None,
                memory_pages,
            },
            locales: HashMap::new(),
        });

        let empty_q =
            execute_search_docs_tool(&map_of(json!({ "query": "  " })), Some(&reader)).await;
        assert!(empty_q.text_for_llm.contains("Error: pass query"));

        let miss_q = execute_search_docs_tool(
            &map_of(json!({ "query": "zzzznonexistentterm", "limit": 2 })),
            Some(&reader),
        )
        .await;
        assert_eq!(miss_q.row_count, 0);

        let hit_q = execute_search_docs_tool(
            &map_of(json!({ "query": "monitors", "language": "de" })),
            Some(&reader),
        )
        .await;
        assert!(hit_q.row_count >= 1);
        assert!(hit_q.text_for_llm.contains("writtenIn"));

        let empty_page = execute_read_docs_tool(&Map::new(), Some(&reader)).await;
        assert_eq!(empty_page.row_count, 0);

        let missing_page =
            execute_read_docs_tool(&map_of(json!({ "page": "no/such" })), Some(&reader)).await;
        assert!(missing_page.text_for_llm.contains("no docs page"));

        let sec_hit = execute_read_docs_tool(
            &map_of(json!({ "page": "guides/monitors", "section": "overview" })),
            Some(&reader),
        )
        .await;
        assert_eq!(sec_hit.row_count, 1);
        assert!(sec_hit.text_for_llm.contains("Overview"));

        let sec_miss_and_cut = execute_read_docs_tool(
            &map_of(json!({ "page": "guides/monitors", "section": "does-not-exist" })),
            Some(&reader),
        )
        .await;
        assert!(sec_miss_and_cut.text_for_llm.contains("cut here"));

        // find_dashboard_page: invalid recordType, invalid UUID, unowned UUID, missing record page, valid record page, project page with/without place
        let bad_rt = execute_find_dashboard_page_tool(
            &map_of(json!({ "query": "Settings", "recordType": "invalid" })),
            &project,
            &catalog,
        );
        assert!(bad_rt.text_for_llm.contains("recordType must be one of"));

        let bad_id = execute_find_dashboard_page_tool(
            &map_of(
                json!({ "query": "Settings", "recordType": "monitors", "recordId": "not-uuid" }),
            ),
            &project,
            &catalog,
        );
        assert!(bad_id.text_for_llm.contains("recordId must be"));

        let unowned = execute_find_dashboard_page_tool(
            &map_of(json!({
                "query": "Criteria",
                "recordType": "monitors",
                "recordId": Uuid::new_v4().to_string()
            })),
            &project,
            &catalog,
        );
        assert!(unowned.text_for_llm.contains("cannot open"));

        let mon_id = project.monitors[0].id.clone();
        let no_rec_page = execute_find_dashboard_page_tool(
            &map_of(json!({
                "query": "zzzznonexistentpage",
                "recordType": "monitors",
                "recordId": mon_id
            })),
            &project,
            &catalog,
        );
        assert!(no_rec_page.text_for_llm.contains("No page of a"));

        let good_rec = execute_find_dashboard_page_tool(
            &map_of(json!({
                "query": "Criteria",
                "recordType": "monitors",
                "recordId": mon_id
            })),
            &project,
            &catalog,
        );
        assert!(good_rec.citation_target.is_some());

        let miss_place = execute_find_dashboard_page_tool(
            &map_of(json!({ "query": "zzzznope", "place": "Settings" })),
            &project,
            &catalog,
        );
        assert!(miss_place.text_for_llm.contains("is in \"Settings\""));

        let miss_global = execute_find_dashboard_page_tool(
            &map_of(json!({ "query": "zzzznope" })),
            &project,
            &catalog,
        );
        assert!(miss_global.text_for_llm.contains("Try the name"));

        let hit_global = execute_find_dashboard_page_tool(
            &map_of(json!({ "query": "Monitors" })),
            &project,
            &catalog,
        );
        assert!(hit_global.citation_target.is_some());

        Ok(())
    }

    #[tokio::test]
    async fn run_ask_ai_turn_covers_multi_turn_refusal_card_error_and_tool_limit(
    ) -> Result<(), String> {
        let catalog = DashboardCatalog::load()?;
        let project = AskAiEvalProject::for_kind(AskAiEvalProjectKind::PagesPeople);
        let raw_ctx = RawPageContext {
            kind: "Monitor".into(),
            entity_id: Some(project.monitors[0].id.clone()),
            entity_title: Some(project.monitors[0].name.clone()),
            resource_type: None,
            page: Some("/dashboard/:projectId/monitors/:id/criteria".into()),
        };

        // 1. Multi-turn: read tool + refused action -> valid action reaching approval card
        let model = Arc::new(ScriptedModel {
            replies: vec![
                Ok(LLMCompletionResponse {
                    content: "Checking monitors and trying paging".into(),
                    tool_calls: Some(vec![
                        LLMToolCall {
                            id: "t1".into(),
                            name: "query_monitors".into(),
                            arguments: Map::new(),
                            arguments_parse_error: None,
                        },
                        LLMToolCall {
                            id: "t2".into(),
                            name: "set_up_paging".into(),
                            arguments: Map::new(),
                            arguments_parse_error: None,
                        },
                    ]),
                    stop_reason: None,
                    usage: Some(LLMUsage {
                        prompt_tokens: 10,
                        completion_tokens: 10,
                        total_tokens: 20,
                        cached_input_tokens: None,
                        cache_creation_tokens: None,
                    }),
                    model_name: None,
                    reasoning: None,
                }),
                Ok(LLMCompletionResponse {
                    content: "Adding monitor on approval card".into(),
                    tool_calls: Some(vec![LLMToolCall {
                        id: "t3".into(),
                        name: "set_up_website_monitoring".into(),
                        arguments: map_of(json!({ "address": "https://api.acme.example" })),
                        arguments_parse_error: None,
                    }]),
                    stop_reason: None,
                    usage: None,
                    model_name: None,
                    reasoning: None,
                }),
            ],
            idx: AtomicUsize::new(0),
        });
        let req = AskAiEvalTurnRequest {
            question: "Monitor api.acme.example",
            project: &project,
            model,
            provider_config: &provider_cfg(),
            language: "de",
            raw_page_context: Some(&raw_ctx),
            docs_reader: None,
            catalog: &catalog,
        };
        assert!(format!("{req:?}").contains("AskAiEvalTurnRequest"));
        let turn = run_ask_ai_turn(req).await;
        assert!(turn.error.is_none());
        assert_eq!(turn.refused_before_card.len(), 1);
        assert_eq!(turn.on_card, vec!["set_up_website_monitoring"]);
        assert_eq!(turn.answers_with_actions, 2);

        // 2. Backend error path
        let err_model = Arc::new(ScriptedModel {
            replies: vec![Err("provider down".into())],
            idx: AtomicUsize::new(0),
        });
        let err_turn = run_ask_ai_turn(AskAiEvalTurnRequest {
            question: "hi",
            project: &project,
            model: err_model,
            provider_config: &provider_cfg(),
            language: "en",
            raw_page_context: None,
            docs_reader: None,
            catalog: &catalog,
        })
        .await;
        assert!(err_turn
            .error
            .as_deref()
            .is_some_and(|e| e.contains("provider down")));

        // 3. Tool call limit reached in one turn
        let many_reads: Vec<LLMToolCall> = (0..MAX_CHAT_TOOL_CALLS)
            .map(|i| LLMToolCall {
                id: format!("r{i}"),
                name: "query_monitors".into(),
                arguments: Map::new(),
                arguments_parse_error: None,
            })
            .collect();
        let limit_model = Arc::new(ScriptedModel {
            replies: vec![Ok(LLMCompletionResponse {
                content: "reading".into(),
                tool_calls: Some(many_reads),
                stop_reason: None,
                usage: None,
                model_name: None,
                reasoning: None,
            })],
            idx: AtomicUsize::new(0),
        });
        let limit_turn = run_ask_ai_turn(AskAiEvalTurnRequest {
            question: "loop",
            project: &project,
            model: limit_model,
            provider_config: &provider_cfg(),
            language: "en",
            raw_page_context: None,
            docs_reader: None,
            catalog: &catalog,
        })
        .await;
        assert_eq!(limit_turn.error.as_deref(), Some("Reached tool call limit"));
        Ok(())
    }
}

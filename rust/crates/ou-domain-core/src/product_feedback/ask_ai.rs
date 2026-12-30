//! How Ask AI's answers were rated, without anyone's words (Node's
//! `Types/AI/AskAiRatings.ts`, `Server/Utils/AI/Toolbox/ToolProducts.ts` and
//! `ProductFeedbackService.getAskAiRatings`, #6828, #7365), for the Admin
//! Dashboard's Feedback page.
//!
//! Ask AI keeps a thumb on each answer (`AIConversationMessage.userFeedback`).
//! What anyone else reads of the answers rated down is what they drew on -
//! the products whose data an answer read, by the tools it ran (its
//! citations' tool names), the docs, other OneUptime data, or nothing -
//! never what was asked or answered. Only on a self-hosted server, whose
//! master admins already hold that data, are the questions behind the latest
//! answers rated down listed too; on OneUptime Cloud they are customers'
//! questions about their own projects, and the team sees the counts only.

use crate::product_feedback::rules::to_iso;
use chrono::{DateTime, Utc};
use ou_config::js;
use ou_db_pg::server_products::ProductKey;
use serde_json::{json, Value};
use sqlx::{PgPool, Row as _};

/// The most answers rated down read to say what they drew on
/// (`ASK_AI_RATED_DOWN_SCAN_LIMIT`).
pub const ASK_AI_RATED_DOWN_SCAN_LIMIT: i64 = 1000;
/// The most answers rated down listed with their question
/// (`ASK_AI_RATED_DOWN_LIST_SIZE`).
pub const ASK_AI_RATED_DOWN_LIST_SIZE: i64 = 25;
/// How much of a question is shown (`ASK_AI_QUESTION_PREVIEW_LENGTH`).
pub const ASK_AI_QUESTION_PREVIEW_LENGTH: usize = 300;

/// The tools whose answers drew on the docs (`ASK_AI_DOCS_TOOL_NAMES`).
pub const ASK_AI_DOCS_TOOLS: [&str; 3] = ["search_docs", "read_docs", "find_dashboard_page"];

/// The product each Ask AI tool belongs to (`TOOL_PRODUCTS`): a tool not
/// listed is of no one product (`TOOLS_OF_NO_PRODUCT`).
const TOOL_PRODUCTS: &[(&str, &[ProductKey])] = &[
    ("query_monitors", &[ProductKey::Monitors]),
    ("who_is_told", &[ProductKey::Monitors]),
    ("set_up_website_monitoring", &[ProductKey::Monitors]),
    ("set_up_monitor", &[ProductKey::Monitors]),
    (
        "set_up_service_monitor",
        &[ProductKey::Monitors, ProductKey::Services],
    ),
    ("query_incidents", &[ProductKey::Incidents]),
    ("search_incidents", &[ProductKey::Incidents]),
    ("get_incident_timeline", &[ProductKey::Incidents]),
    ("create_incident", &[ProductKey::Incidents]),
    ("acknowledge_incident", &[ProductKey::Incidents]),
    ("resolve_incident", &[ProductKey::Incidents]),
    ("add_incident_affected_resources", &[ProductKey::Incidents]),
    ("post_incident_status_update", &[ProductKey::Incidents]),
    ("change_incident_severity", &[ProductKey::Incidents]),
    ("create_incident_note", &[ProductKey::Incidents]),
    ("query_alerts", &[ProductKey::Alerts]),
    ("search_alerts", &[ProductKey::Alerts]),
    ("get_alert_timeline", &[ProductKey::Alerts]),
    ("create_alert", &[ProductKey::Alerts]),
    ("acknowledge_alert", &[ProductKey::Alerts]),
    ("resolve_alert", &[ProductKey::Alerts]),
    ("add_alert_affected_resources", &[ProductKey::Alerts]),
    ("create_alert_note", &[ProductKey::Alerts]),
    ("query_on_call_policies", &[ProductKey::OnCall]),
    ("get_on_call_status", &[ProductKey::OnCall]),
    ("query_on_call_pages", &[ProductKey::OnCall]),
    ("page_on_call_policy", &[ProductKey::OnCall]),
    ("set_up_paging", &[ProductKey::OnCall]),
    ("add_to_on_call_policy", &[ProductKey::OnCall]),
    ("query_status_pages", &[ProductKey::StatusPages]),
    (
        "query_status_page_announcements",
        &[ProductKey::StatusPages],
    ),
    ("publish_status_page", &[ProductKey::StatusPages]),
    ("add_monitors_to_status_page", &[ProductKey::StatusPages]),
    (
        "query_scheduled_maintenance",
        &[ProductKey::ScheduledMaintenance],
    ),
    ("query_slos", &[ProductKey::Slos]),
    ("set_up_slo", &[ProductKey::Slos]),
    ("search_logs", &[ProductKey::Logs]),
    ("log_histogram", &[ProductKey::Logs]),
    ("query_metrics", &[ProductKey::Metrics]),
    ("baseline_anomaly", &[ProductKey::Metrics]),
    ("query_traces", &[ProductKey::Traces]),
    ("get_trace", &[ProductKey::Traces]),
    ("query_feature_flag_impact", &[ProductKey::Traces]),
    ("get_profile_hotspots", &[ProductKey::Profiles]),
    ("compare_profiles", &[ProductKey::Profiles]),
    ("get_profile_function", &[ProductKey::Profiles]),
    ("top_exceptions", &[ProductKey::Exceptions]),
    ("get_data_table_freshness", &[ProductKey::DataObservability]),
    ("get_data_table_lineage", &[ProductKey::DataObservability]),
    ("search_security_events", &[ProductKey::SecurityEvents]),
    ("security_event_summary", &[ProductKey::SecurityEvents]),
    ("query_security_cases", &[ProductKey::SecurityEvents]),
    ("lookup_threat_intel", &[ProductKey::SecurityEvents]),
    ("security_entity_activity", &[ProductKey::SecurityEvents]),
    ("query_security_playbooks", &[ProductKey::SecurityEvents]),
    ("add_security_case_note", &[ProductKey::SecurityEvents]),
    ("run_security_playbook", &[ProductKey::SecurityEvents]),
    ("query_data_stores", &[ProductKey::DataSecurity]),
    ("query_data_security_issues", &[ProductKey::DataSecurity]),
    ("query_data_store_access", &[ProductKey::DataSecurity]),
    ("scrub_data_security_finding", &[ProductKey::DataSecurity]),
    ("judge_data_security_finding", &[ProductKey::DataSecurity]),
    ("change_data_security_issue", &[ProductKey::DataSecurity]),
    ("set_data_store_owners", &[ProductKey::DataSecurity]),
    ("draft_data_security_rule", &[ProductKey::DataSecurity]),
    ("save_data_security_rule", &[ProductKey::DataSecurity]),
    ("respond_on_data_store", &[ProductKey::DataSecurity]),
    ("query_data_security_proposals", &[ProductKey::DataSecurity]),
    ("decide_data_security_proposal", &[ProductKey::DataSecurity]),
    (
        "fix_data_security_issue_with_ai",
        &[ProductKey::DataSecurity, ProductKey::Code],
    ),
    ("query_ai_insights", &[ProductKey::AIInsights]),
    ("list_code_repositories", &[ProductKey::Code]),
    ("find_code_for_exception", &[ProductKey::Code]),
    ("search_code", &[ProductKey::Code]),
    ("read_code_file", &[ProductKey::Code]),
    ("open_code_pull_request", &[ProductKey::Code]),
    ("commit_code_to_branch", &[ProductKey::Code]),
    ("query_rum_applications", &[ProductKey::Rum]),
    ("query_rum_web_vitals", &[ProductKey::Rum]),
    ("query_network_transceivers", &[ProductKey::Network]),
    ("query_cloud_resource", &[ProductKey::Cloud]),
    ("query_cloud_accounts", &[ProductKey::Cloud]),
    ("query_workflows", &[ProductKey::Workflows]),
    ("find_workflow_components", &[ProductKey::Workflows]),
    ("check_workflow_draft", &[ProductKey::Workflows]),
    ("create_workflow", &[ProductKey::Workflows]),
    ("update_workflow", &[ProductKey::Workflows]),
    ("query_runbooks", &[ProductKey::Runbooks]),
    ("run_runbook", &[ProductKey::Runbooks]),
];

/// The products a tool reads, by its name (`getToolProducts`): none for a tool
/// of no product, or one this map does not know.
pub fn tool_products(tool_name: &str) -> &'static [ProductKey] {
    TOOL_PRODUCTS
        .iter()
        .find(|(name, _)| *name == tool_name)
        .map_or(&[], |(_, products)| products)
}

/// What an answer drew on (`AskAiSource`): a product, or one of three that are no product.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AskAiSource {
    /// A product's data.
    Product(ProductKey),
    /// The OneUptime docs.
    Docs,
    /// A tool of no one product: the project's probes, teams, setup health.
    OtherData,
    /// No tool ran: the answer read nothing.
    Nothing,
}

impl AskAiSource {
    /// The source as the summary names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Product(product) => product.as_str(),
            Self::Docs => "docs",
            Self::OtherData => "other_data",
            Self::Nothing => "nothing",
        }
    }

    /// Where it sorts among sources with as many answers: the products in the
    /// products menu's order, then the docs, other data and nothing.
    fn place(self) -> usize {
        let products = ProductKey::ALL.len();
        match self {
            Self::Product(product) => ProductKey::ALL
                .iter()
                .position(|known| *known == product)
                .unwrap_or(products),
            Self::Docs => products,
            Self::OtherData => products + 1,
            Self::Nothing => products + 2,
        }
    }
}

/// What one answer drew on, from the names of the tools it ran
/// (`getAskAiAnswerSources`): each product once, the docs once, other data
/// once - or nothing.
pub fn answer_sources(tool_names: &[String]) -> Vec<AskAiSource> {
    let mut sources: Vec<AskAiSource> = Vec::new();
    let mut add = |source: AskAiSource| {
        if !sources.contains(&source) {
            sources.push(source);
        }
    };
    for tool_name in tool_names.iter().filter(|name| !name.is_empty()) {
        if ASK_AI_DOCS_TOOLS.contains(&tool_name.as_str()) {
            add(AskAiSource::Docs);
            continue;
        }
        let products = tool_products(tool_name);
        if products.is_empty() {
            add(AskAiSource::OtherData);
            continue;
        }
        for product in products {
            add(AskAiSource::Product(*product));
        }
    }
    if sources.is_empty() {
        return vec![AskAiSource::Nothing];
    }
    sources
}

/// The answers rated down, by what they drew on (`countAskAiSources`): most
/// first, then in the products menu's order, the docs, other data and nothing
/// last.
pub fn count_sources(answers: &[Vec<AskAiSource>]) -> Vec<(AskAiSource, i64)> {
    let mut counts: Vec<(AskAiSource, i64)> = Vec::new();
    for sources in answers {
        let mut seen: Vec<AskAiSource> = Vec::new();
        for source in sources {
            if seen.contains(source) {
                continue;
            }
            seen.push(*source);
            match counts.iter_mut().find(|(counted, _)| counted == source) {
                Some((_, count)) => *count += 1,
                None => counts.push((*source, 1)),
            }
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.place().cmp(&b.0.place())));
    counts
}

/// The counts as the summary answers them (`AskAiSourceCount`).
fn counts_json(counts: &[(AskAiSource, i64)]) -> Value {
    Value::Array(
        counts
            .iter()
            .map(|(source, answers)| json!({ "source": source.as_str(), "answers": answers }))
            .collect(),
    )
}

/// The tool names an answer's citations name (`citations[].toolName`).
fn cited_tool_names(citations: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(citations)) = citations else {
        return Vec::new();
    };
    citations
        .iter()
        .map(|citation| {
            citation
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

/// Ask AI's thumbs since `since`, as the Admin Dashboard's summary answers
/// them (`AskAiRatingsSummary`): the helpful and not helpful counts of every
/// project, what the latest answers rated down drew on, and - on a
/// self-hosted server only (`ratedDown` is null with billing on) - the
/// questions behind the latest answers rated down.
pub async fn ask_ai_ratings(
    pool: &PgPool,
    since: DateTime<Utc>,
    is_billing_enabled: bool,
) -> Result<Value, sqlx::Error> {
    let counts = sqlx::query(
        r#"SELECT COUNT(*) FILTER (WHERE "userFeedback" = 'Up') AS "helpful",
                  COUNT(*) FILTER (WHERE "userFeedback" = 'Down') AS "notHelpful"
           FROM "AIConversationMessage"
           WHERE "userFeedback" IN ('Up', 'Down') AND "updatedAt" >= $1 AND "deletedAt" IS NULL"#,
    )
    .bind(since)
    .fetch_one(pool)
    .await?;
    let helpful: i64 = counts.try_get("helpful")?;
    let not_helpful: i64 = counts.try_get("notHelpful")?;

    // What the latest answers rated down drew on: their citations' tool names alone.
    let rated_down = sqlx::query(
        r#"SELECT "citations" FROM "AIConversationMessage"
           WHERE "userFeedback" = 'Down' AND "updatedAt" >= $1 AND "deletedAt" IS NULL
           ORDER BY "updatedAt" DESC
           LIMIT $2"#,
    )
    .bind(since)
    .bind(ASK_AI_RATED_DOWN_SCAN_LIMIT)
    .fetch_all(pool)
    .await?;
    let mut answers: Vec<Vec<AskAiSource>> = Vec::with_capacity(rated_down.len());
    for row in &rated_down {
        let citations: Option<Value> = row.try_get("citations")?;
        answers.push(answer_sources(&cited_tool_names(citations.as_ref())));
    }

    let questions = if is_billing_enabled {
        Value::Null
    } else {
        rated_down_questions(pool, since).await?
    };
    Ok(json!({
        "helpful": helpful,
        "notHelpful": not_helpful,
        "ratedDown": questions,
        "ratedDownDrewOn": counts_json(&count_sources(&answers)),
    }))
}

/// The latest answers rated down, each with the question asked just before
/// it in its conversation (`getAskAiRatedDownQuestions`): an answer whose
/// question holds nothing is left out.
async fn rated_down_questions(pool: &PgPool, since: DateTime<Utc>) -> Result<Value, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT answer."createdAt", answer."updatedAt", question."contentInMarkdown"
           FROM (
               SELECT "_id", "conversationId", "createdAt", "updatedAt"
               FROM "AIConversationMessage"
               WHERE "userFeedback" = 'Down' AND "updatedAt" >= $1 AND "deletedAt" IS NULL
               ORDER BY "updatedAt" DESC
               LIMIT $2
           ) answer
           LEFT JOIN LATERAL (
               SELECT "contentInMarkdown" FROM "AIConversationMessage" asked
               WHERE asked."conversationId" = answer."conversationId"
                 AND asked."role" = 'User'
                 AND asked."createdAt" <= answer."createdAt"
                 AND asked."deletedAt" IS NULL
               ORDER BY asked."createdAt" DESC
               LIMIT 1
           ) question ON answer."createdAt" IS NOT NULL
           ORDER BY answer."updatedAt" DESC"#,
    )
    .bind(since)
    .bind(ASK_AI_RATED_DOWN_LIST_SIZE)
    .fetch_all(pool)
    .await?;
    let mut questions = Vec::new();
    for row in rows {
        let created_at: Option<DateTime<Utc>> = row.try_get("createdAt")?;
        let updated_at: Option<DateTime<Utc>> = row.try_get("updatedAt")?;
        let content: Option<String> = row.try_get("contentInMarkdown")?;
        let Some(created_at) = created_at else {
            continue;
        };
        let text = js::trim(content.as_deref().unwrap_or_default());
        if text.is_empty() {
            continue;
        }
        questions.push(json!({
            "question": js::substring(text, ASK_AI_QUESTION_PREVIEW_LENGTH),
            "ratedAt": to_iso(updated_at.unwrap_or(created_at).timestamp_millis()),
        }));
    }
    Ok(Value::Array(questions))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tools of no one product: they read across products, or OneUptime
    /// itself (`TOOLS_OF_NO_PRODUCT`).
    const TOOLS_OF_NO_PRODUCT: [&str; 17] = [
        "lookup_context",
        "query_telemetry_resources",
        "query_resource_telemetry",
        "query_containers",
        "query_probes",
        "query_teams",
        "get_setup_health",
        "search_docs",
        "read_docs",
        "find_dashboard_page",
        "get_ai_investigation",
        "start_investigation",
        "recent_changes",
        "get_change_details",
        "invite_people",
        "set_how_to_reach_me",
        "apply_setup_health_fix",
    ];

    fn names(tools: &[&str]) -> Vec<String> {
        tools.iter().map(|tool| (*tool).to_string()).collect()
    }

    #[test]
    fn an_answer_drew_on_each_product_once_the_docs_other_data_or_nothing() {
        assert_eq!(
            answer_sources(&names(&["search_logs", "log_histogram", "query_incidents"])),
            vec![
                AskAiSource::Product(ProductKey::Logs),
                AskAiSource::Product(ProductKey::Incidents),
            ]
        );
        assert_eq!(
            answer_sources(&names(&["set_up_service_monitor"])),
            vec![
                AskAiSource::Product(ProductKey::Monitors),
                AskAiSource::Product(ProductKey::Services),
            ]
        );
        assert_eq!(
            answer_sources(&names(&[
                "read_docs",
                "search_docs",
                "query_teams",
                "a_new_tool"
            ])),
            vec![AskAiSource::Docs, AskAiSource::OtherData]
        );
        assert_eq!(
            answer_sources(&names(&["", ""])),
            vec![AskAiSource::Nothing]
        );
        assert_eq!(answer_sources(&[]), vec![AskAiSource::Nothing]);
        for tool in TOOLS_OF_NO_PRODUCT {
            assert!(tool_products(tool).is_empty(), "{tool}");
        }
        assert_eq!(TOOL_PRODUCTS.len(), 89);
    }

    #[test]
    fn the_answers_rated_down_are_counted_by_what_they_drew_on_most_first() {
        let counted = count_sources(&[
            vec![AskAiSource::Nothing],
            vec![AskAiSource::Docs, AskAiSource::Product(ProductKey::Logs)],
            vec![
                AskAiSource::Product(ProductKey::Logs),
                AskAiSource::Product(ProductKey::Logs),
            ],
            vec![AskAiSource::Product(ProductKey::Monitors)],
            vec![AskAiSource::Nothing],
        ]);
        assert_eq!(
            counts_json(&counted),
            json!([
                { "source": "logs", "answers": 2 },
                { "source": "nothing", "answers": 2 },
                { "source": "monitors", "answers": 1 },
                { "source": "docs", "answers": 1 },
            ])
        );
    }

    #[test]
    fn a_citation_names_its_tool_or_nothing() {
        assert_eq!(
            cited_tool_names(Some(&json!([
                { "toolName": "search_logs", "arguments": { "query": "secret" } },
                { "toolName": 7 },
                "not a citation",
            ]))),
            names(&["search_logs", "", ""])
        );
        assert!(cited_tool_names(Some(&json!({ "toolName": "x" }))).is_empty());
        assert!(cited_tool_names(None).is_empty());
    }
}

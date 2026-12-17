//! What reaches a case's people through OneUptime's own incidents and on-call: an incident declared
//! from a case (`SecurityPlaybookActions.declareIncidentForCase`), and an on-call policy run about
//! it (`OnCallPageService.page`) - about the case's incident where it has one, else about an
//! alert made for the page.

use crate::playbook::actions::CaseRow;
use crate::playbook::lines;
use ou_db_pg::{InteractionProps, PgRow};
use ou_domain_platform::security_data_hooks::common::{id_of, object, table, truthy_text_of};
use ou_domain_platform::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::incident_feed::{
    create_incident_feed_item, IncidentFeedEventType, IncidentFeedItem,
};
use ou_model_hooks::DashboardUrl;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// `SecurityCaseFeedEventType.IncidentDeclared`.
const EVENT_INCIDENT_DECLARED: &str = "IncidentDeclared";

async fn create(
    deps: &ExecutorDeps,
    name: &str,
    record: Map<String, Value>,
) -> Result<PgRow, String> {
    let table = table(name).map_err(|error| error.to_string())?;
    deps.service
        .create(table, record, &InteractionProps::root(), Vec::new())
        .await
        .map(|created| created.record)
        .map_err(|error| error.to_string())
}

/// A record's number as people say it: with its prefix, or after a `#`.
fn number_of(record: &PgRow, prefixed: &str, plain: &str) -> Option<String> {
    truthy_text_of(record, prefixed).map(str::to_string).or_else(|| {
        let number = record.get(plain).and_then(Value::as_i64)?;
        Some(format!("#{number}"))
    })
}

/// Declares an incident of the severity `severity_id` from `case`, says so on both, and answers
/// its number.
///
/// # Errors
///
/// When the incident cannot be made, in its own words.
pub async fn declare_for_case(
    deps: &ExecutorDeps,
    case: &CaseRow,
    severity_id: Uuid,
    case_url: &str,
    playbook: Option<&str>,
    ai_name: Option<&str>,
) -> Result<String, String> {
    let or = |text: &str, otherwise: &str| {
        if text.is_empty() { otherwise } else { text }.to_string()
    };
    let case_number = or(&case.number, "Security case");
    let of_case = if case.description.is_empty() {
        MarkdownText::default()
    } else {
        let description = FeedMarkdown::as_markdown(&case.description);
        FeedMarkdown::template(&["\n\n", ""], &[MarkdownArg::Markdown(&description)])
    };
    let description = FeedMarkdown::template(
        &["Declared from security case [", "](", ").", ""],
        &[
            MarkdownArg::Text(&case_number),
            MarkdownArg::Text(case_url),
            MarkdownArg::Markdown(&of_case),
        ],
    );
    let incident = create(
        deps,
        "Incident",
        object([
            ("projectId", json!(case.project_id)),
            (
                "title",
                json!(format!("{case_number}: {}", or(&case.title, "Security case"))),
            ),
            ("incidentSeverityId", json!(severity_id)),
            ("description", json!(description.as_str())),
            ("isCreatedAutomatically", json!(true)),
        ]),
    )
    .await?;
    let incident_id = id_of(&incident, "_id").ok_or("The incident was made with no id.")?;
    let number = number_of(&incident, "incidentNumberWithPrefix", "incidentNumber")
        .unwrap_or_else(|| "the incident".to_string());
    sqlx::query(r#"UPDATE "SecurityCase" SET "incidentId" = $2::uuid, "updatedAt" = NOW() WHERE "_id" = $1"#)
        .bind(case.id)
        .bind(&incident_id)
        .execute(&deps.pool)
        .await
        .map_err(|error| format!("Incident {number} was declared, and could not be linked to the case: {error}"))?;
    let incident_url = DashboardUrl::from_env(&deps.env)
        .add_route(&format!("/{}/incidents/{incident_id}", case.project_id));
    let line = lines::incident_declared(&number, &incident_url, playbook, ai_name);
    create_security_case_feed_item(
        &deps.service,
        &SecurityCaseFeedItem {
            project_id: &case.project_id.to_string(),
            security_case_id: &case.id.to_string(),
            feed_info_in_markdown: line.as_str(),
            event_type: EVENT_INCIDENT_DECLARED,
            more_information_in_markdown: None,
            display_color: None,
            user_id: None,
            posted_at: None,
        },
    )
    .await;
    let from_case = lines::incident_declared_from_case(&case_number, case_url);
    let item = IncidentFeedItem::new(
        &incident_id,
        &case.project_id.to_string(),
        IncidentFeedEventType::INCIDENT_UPDATED,
        from_case.as_str(),
    );
    // Never failing: the incident stands whether or not its timeline could be written.
    if let Err(error) = create_incident_feed_item(&deps.service, item).await {
        tracing::error!(%error, "Security playbook: incident {number}'s timeline does not say it was declared from case {case_number}:");
    }
    Ok(number)
}

/// Runs the on-call policy `policy_id` about `case`, and answers what it pages about, as
/// "Incident INC-7" or "Alert ALERT-3".
///
/// # Errors
///
/// When nobody is paged, saying why.
pub async fn page_policy(
    deps: &ExecutorDeps,
    case: &CaseRow,
    policy_id: Uuid,
    title: &str,
    description: &str,
) -> Result<String, String> {
    if let Some(incident_id) = case.incident_id {
        let row: Option<(Option<String>, Option<i64>)> = sqlx::query_as(
            r#"SELECT "incidentNumberWithPrefix", "incidentNumber"::bigint FROM "Incident"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .bind(case.project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(|error| format!("Nobody was paged. The case's incident could not be read: {error}"))?;
        let (prefixed, number) =
            row.ok_or_else(|| format!("Nobody was paged. No incident has the ID {incident_id}."))?;
        create(
            deps,
            "OnCallDutyPolicyExecutionLog",
            object([
                ("projectId", json!(case.project_id)),
                ("onCallDutyPolicyId", json!(policy_id)),
                ("triggeredByIncidentId", json!(incident_id)),
                ("userNotificationEventType", json!("Incident Created")),
            ]),
        )
        .await
        .map_err(|error| format!("Nobody was paged. The on-call policy could not be started: {error}"))?;
        let number = prefixed
            .filter(|number| !number.is_empty())
            .unwrap_or_else(|| format!("#{}", number.unwrap_or(0)));
        return Ok(format!("Incident {number}"));
    }
    let severity: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", false) = false
           ORDER BY "order" ASC LIMIT 1"#,
    )
    .bind(case.project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| format!("Nobody was paged. The alert severities could not be read: {error}"))?;
    let severity = severity.ok_or("Nobody was paged. This project has no alert severities, and a page about something new is an alert. Add one in Project Settings.")?;
    // The alert's own creation starts the policy it is made with.
    let alert = create(
        deps,
        "Alert",
        object([
            ("projectId", json!(case.project_id)),
            ("title", json!(title.trim())),
            ("description", json!(description.trim())),
            ("alertSeverityId", json!(severity)),
            ("onCallDutyPolicies", json!([{ "_id": policy_id }])),
        ]),
    )
    .await
    .map_err(|error| format!("Nobody was paged. The alert could not be made: {error}"))?;
    let number = number_of(&alert, "alertNumberWithPrefix", "alertNumber")
        .unwrap_or_else(|| "for this case".to_string());
    Ok(format!("Alert {number}"))
}

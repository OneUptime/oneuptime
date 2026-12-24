//! The pull request that a fix of Data Security issues opened, said on the timeline of each issue
//! it is for (Node's `DataSecurityIssueGroupFix.onPullRequestOpened` and
//! `TelemetryLeakFix.onPullRequestOpened`): the open issues of the group whose cause it fixes, or
//! the issues of the service or application that it stops writing sensitive data.
//!
//! Told once a run's pull request is recorded for the first time. Never fails: what goes wrong is
//! logged.

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::auto_remediation::pull_request_notes::PullRequestOpened;
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use super::ai::analysis::PURPLE_500;
use super::feed::{write_issue_line, IssueLine};
use super::group_fix::note_on_group_issues;
use super::issue_groups::telemetry_leak_fix_issue_ids;
use super::telemetry::leak_types::TelemetryLeakFixOwnerKind;

/// Says a fix's pull request on the timelines of its Data Security issues.
#[derive(Debug, Clone)]
pub struct IssuePullRequestNotes {
    pool: PgPool,
    service: Arc<PgService>,
}

impl IssuePullRequestNotes {
    pub fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        Self { pool, service }
    }

    async fn say(
        &self,
        project_id: Uuid,
        run_id: Uuid,
        url: &str,
        title: &str,
    ) -> Result<(), sqlx::Error> {
        // A reply's pull request is its task's, whose first turn holds what it fixes.
        let context = sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT task."taskContext" FROM "AIRun" run
                 JOIN "AIRun" task ON task."_id" = COALESCE(run."codeTaskId", run."_id")
                WHERE run."_id" = $1 AND run."projectId" = $2 AND run."deletedAt" IS NULL
                  AND task."projectId" = $2 AND task."deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        let Some(context) = context else {
            return Ok(());
        };
        if let Some(group) = context["infrastructureFix"]["groupId"].as_str() {
            note_on_group_issues(&self.service, &self.pool, project_id, group, url).await;
        }
        let fix = &context["telemetryLeakFix"];
        let markdown = leaks_note(fix, url, title);
        let line = IssueLine {
            event_type: "AiFixRequested",
            color: PURPLE_500,
            markdown: &markdown,
        };
        for issue_id in leak_issues(fix) {
            write_issue_line(&self.service, project_id, issue_id, line, None).await;
        }
        Ok(())
    }
}

#[async_trait]
impl PullRequestOpened for IssuePullRequestNotes {
    async fn opened(&self, project_id: &str, run_id: &str, pull_request_url: &str, title: &str) {
        let (Ok(project_id), Ok(run_id)) = (Uuid::parse_str(project_id), Uuid::parse_str(run_id))
        else {
            return;
        };
        if let Err(error) = self.say(project_id, run_id, pull_request_url, title).await {
            tracing::error!(%run_id, %error, "could not say on Data Security issues that a run opened a pull request");
        }
    }
}

/// The issues that `fix`, a task's `telemetryLeakFix`, fixes: those its leaks name, or those a
/// task that a tool of OneUptime AI asked for lists (`issueIds`).
fn leak_issues(fix: &Value) -> BTreeSet<Uuid> {
    let named = telemetry_leak_fix_issue_ids(Some(fix));
    let listed = fix["issueIds"].as_array().into_iter().flatten();
    let listed = listed.filter_map(Value::as_str);
    named
        .iter()
        .map(String::as_str)
        .chain(listed)
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect()
}

/// What an issue says of the pull request `title` that stops a service, or an application in the
/// browser, writing the sensitive data of `fix`. A secret that was written has to be changed all
/// the same.
fn leaks_note(fix: &Value, url: &str, title: &str) -> String {
    let is_application =
        fix["ownerKind"].as_str() == Some(TelemetryLeakFixOwnerKind::RumApplication.as_str());
    let (nameless, stops) = if is_application {
        (
            "the application",
            " sending sensitive data from the browser, for this issue and the application's others: ",
        )
    } else {
        (
            "the service",
            " writing sensitive data to its telemetry, for this issue and the service's others: ",
        )
    };
    let name = fix["serviceName"].as_str().filter(|name| !name.is_empty());
    let name = MarkdownArg::Text(name.unwrap_or(nameless));
    let title = MarkdownArg::Text(title);
    let literals = [
        "OneUptime AI opened one pull request that stops ",
        stops,
        ".",
    ];
    let opened = if url.starts_with("https://") || url.starts_with("http://") {
        let link = FeedMarkdown::link(title, url);
        FeedMarkdown::template(&literals, &[name, MarkdownArg::Markdown(&link)])
    } else {
        FeedMarkdown::template(&literals, &[name, title])
    };
    let mut leaks = fix["leaks"].as_array().into_iter().flatten();
    if fix["hasSecrets"] == true || leaks.any(|leak| leak["isSecret"] == true) {
        return format!(
            "{} **Rotate the secret too:** the code fix stops new copies only.",
            opened.as_str()
        );
    }
    opened.as_str().to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_leaks_pull_request_says_what_it_stops_and_what_is_left_to_do() {
        let said = |fix: Value, url: &str| leaks_note(&fix, url, "Stop logging cards");
        let address = "https://github.com/acme/shop/pull/41";
        let link = format!("[Stop logging cards]({address})");
        let rotate = " **Rotate the secret too:** the code fix stops new copies only.";
        let of_service = |name: &str, link: &str| {
            format!("OneUptime AI opened one pull request that stops {name} writing sensitive data to its telemetry, for this issue and the service's others: {link}.")
        };
        let of_application = |name: &str| {
            format!("OneUptime AI opened one pull request that stops {name} sending sensitive data from the browser, for this issue and the application's others: {link}.")
        };

        let service = json!({ "serviceName": "checkout", "leaks": [{ "isSecret": false }] });
        assert_eq!(said(service, address), of_service("checkout", &link));
        // Without an address on the web, the title stands alone.
        assert_eq!(
            said(json!({}), "acme/shop#41"),
            of_service("the service", "Stop logging cards")
        );
        let application = json!({ "ownerKind": "RumApplication", "serviceName": "Storefront" });
        assert_eq!(said(application, address), of_application("Storefront"));
        let application = json!({ "ownerKind": "RumApplication", "hasSecrets": true });
        assert_eq!(
            said(application, address),
            of_application("the application") + rotate
        );
        let leaks = json!([{ "isSecret": false }, { "isSecret": true }]);
        let secret = json!({ "serviceName": "checkout", "leaks": leaks });
        assert_eq!(
            said(secret, address),
            of_service("checkout", &link) + rotate
        );
    }
}

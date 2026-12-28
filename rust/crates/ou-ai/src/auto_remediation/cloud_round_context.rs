//! What a round on a cloud account is told its incident or alert is about (Node's
//! `CloudRoundContext`): the Cloud resources of that account it is linked to, with the id a
//! change names each by and the code that declares it, and the App Platforms environments, with
//! the kind of service to look for there, since an environment is no one resource.
//!
//! Names, types and tags were written in the customer's cloud. They reach the model as data, on
//! one line each, in a frame they cannot close.

use ou_code_host::declared_code::managed_as_code;
use ou_model_hooks::discovered_names::cloud_platform_label;
use ou_telemetry::discovery::cloud_monitored::cloud_resource_type_label;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use super::plan_runner::framed_line;
use super::suggestion::Subject;

/// The most rows a round is told of.
const MAX_LISTED: i64 = 10;
const MAX_NAME_CHARS: usize = 160;
const MAX_ID_CHARS: usize = 600;
const MAX_REGION_CHARS: usize = 64;
const MAX_PLATFORM_CHARS: usize = 64;
const MAX_TYPE_CHARS: usize = 120;
const MAX_CODE_CHARS: usize = 200;

/// The kind of a row of Cloud's; every other row is an environment of App Platforms.
const KIND_RESOURCE: &str = "resource";

/// A row of the account's inventory that an incident or alert is linked to.
#[derive(Debug, Clone, Default)]
struct LinkedRow {
    name: String,
    provider: String,
    kind: Option<String>,
    resource_type: String,
    platform: String,
    region: String,
    provider_resource_id: String,
    /// Which code declares it, as its tags say, if any does.
    declared_by: Option<String>,
}

/// What a change names in an environment of `platform`: the one resource that runs there. Every
/// such kind for a platform that is not known (`getEnvironmentChangeTarget`).
fn environment_change_target(platform: &str) -> &'static str {
    match platform {
        "aws_ecs" => "its ECS service",
        "aws_elastic_beanstalk" => "its Elastic Beanstalk environment",
        "aws_app_runner" => "its App Runner service",
        "gcp_cloud_run" => "its Cloud Run service",
        "gcp_app_engine" => "its App Engine service",
        "azure_container_apps" => "its Container App",
        "azure_container_instances" => "its container group",
        "azure_app_service" => "its App Service",
        _ => "its ECS service, App Runner service, Elastic Beanstalk environment, Cloud Run service, App Engine service, Container App, container group or App Service",
    }
}

/// What a round on the cloud account `account`, for `subject`, is told that is linked to there:
/// a section of its brief, empty when nothing is.
pub(super) async fn describe_linked_cloud_resources(
    pool: &PgPool,
    project_id: Uuid,
    subject: Subject,
    account: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    let (join_table, subject_column, subject_id) = match subject {
        Subject::Incident(id) => ("IncidentCloudResource", "incidentId", id),
        Subject::Alert(id) => ("AlertCloudResource", "alertId", id),
    };
    let query = format!(
        r#"SELECT linked."name", linked."cloudProvider", linked."cloudResourceKind",
                  linked."cloudResourceType", linked."cloudPlatform", linked."cloudRegion",
                  linked."providerResourceId", linked."cloudTags"
             FROM "{join_table}" link
             JOIN "CloudResource" linked
               ON linked."_id" = link."cloudResourceId"
              AND linked."projectId" = $1
              AND linked."deletedAt" IS NULL
             JOIN "CloudAccount" account
               ON account."_id" = $2
              AND account."projectId" = $1
              AND account."deletedAt" IS NULL
              AND lower(btrim(linked."cloudProvider")) = lower(btrim(account."provider"))
              AND lower(btrim(linked."cloudAccountId")) = lower(btrim(account."accountId"))
            WHERE link."{subject_column}" = $3
            ORDER BY linked."name", linked."_id"
            LIMIT $4"#
    );
    let rows = sqlx::query(AssertSqlSafe(query))
        .bind(project_id)
        .bind(account)
        .bind(subject_id)
        .bind(MAX_LISTED)
        .fetch_all(pool)
        .await?;
    let rows: Result<Vec<LinkedRow>, sqlx::Error> = rows.iter().map(LinkedRow::of_row).collect();
    Ok(describe(&rows?))
}

fn describe(rows: &[LinkedRow]) -> Vec<String> {
    if rows.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        String::new(),
        "# What this signal is linked to in this account".to_string(),
        "Start from these: they are what the incident or alert is about. Change something else in the account only when the evidence points there, and say why.".to_string(),
        r#"<untrusted_context source="linked_cloud_resources">"#.to_string(),
    ];
    lines.extend(rows.iter().map(LinkedRow::describe));
    lines.push("</untrusted_context>".to_string());
    lines
}

impl LinkedRow {
    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        let text = |column: &str| -> Result<String, sqlx::Error> {
            Ok(row
                .try_get::<Option<String>, _>(column)?
                .unwrap_or_default())
        };
        let tags: Option<Value> = row.try_get("cloudTags")?;
        Ok(Self {
            name: text("name")?,
            provider: text("cloudProvider")?,
            kind: row.try_get("cloudResourceKind")?,
            resource_type: text("cloudResourceType")?,
            platform: text("cloudPlatform")?,
            region: text("cloudRegion")?,
            provider_resource_id: text("providerResourceId")?,
            declared_by: tags.as_ref().and_then(Value::as_object).and_then(|tags| {
                let tags = tags.iter();
                managed_as_code(tags.map(|(key, tag)| (key, tag.as_str().unwrap_or_default())))
            }),
        })
    }

    fn describe(&self) -> String {
        let name = Value::String(framed_line(&self.name, MAX_NAME_CHARS));
        let region = framed_line(&self.region, MAX_REGION_CHARS);
        if self.kind.as_deref() != Some(KIND_RESOURCE) {
            let platform = framed_line(cloud_platform_label(&self.platform), MAX_PLATFORM_CHARS);
            let platform = if platform.is_empty() {
                "an app platform"
            } else {
                platform.as_str()
            };
            let region = if region.is_empty() {
                region
            } else {
                format!(" in {region}")
            };
            let target = environment_change_target(&self.platform);
            return format!("- Cloud environment {name} (App Platforms: {platform}{region}): where the signal's services run. It is not one resource, so a change never names it: find the service running there - {target} - with query_cloud_resource or query_telemetry_resources, and change that service by its id.");
        }
        let label = cloud_resource_type_label(self.provider.trim(), &self.resource_type);
        let label = framed_line(&label, MAX_TYPE_CHARS);
        let label = if label.is_empty() {
            "resource"
        } else {
            label.as_str()
        };
        let region = if region.is_empty() {
            region
        } else {
            format!(", {region}")
        };
        let id = framed_line(&self.provider_resource_id, MAX_ID_CHARS);
        let id = if id.is_empty() { id } else { format!(": {id}") };
        let code = self.declared_by.as_deref().map(|code| {
            let code = framed_line(code, MAX_CODE_CHARS);
            format!(" - declared as code by {code}, so a change to it is only proposed, never made on its own, and the next apply may put it back")
        });
        let code = code.unwrap_or_default();
        format!("- Cloud resource {name} ({label}{region}){id}{code}")
    }
}

#[cfg(test)]
#[path = "cloud_round_context_tests.rs"]
mod tests;

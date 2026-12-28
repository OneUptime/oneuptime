//! What an incident form names, and what the incident template it uses names in its place
//! (#18214).

use crate::common::{router, TestResult};
use crate::form_ways_in::{FormProject, Target, WayIn};
use axum::http::StatusCode;
use axum::Router;
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use std::sync::Arc;
use uuid::Uuid;

/// What a form and its template can both name: the setting of the form, the table, and the column
/// for it in the lists of a template and of an incident.
const LISTS: [(&str, &str, &str); 3] = [
    ("monitorIds", "Monitor", "monitorId"),
    ("labelIds", "Label", "labelId"),
    (
        "onCallDutyPolicyIds",
        "OnCallDutyPolicy",
        "onCallDutyPolicyId",
    ),
];

/// A project with records to name, and one incident template.
struct Desk {
    project: FormProject,
    status: Uuid,
    template: Uuid,
}

impl Desk {
    async fn open() -> TestResult<Option<Self>> {
        let Some(project) = FormProject::start().await? else {
            return Ok(None);
        };
        let status = json!({ "name": "Up", "color": "#22c55e", "priority": 1 });
        let status = project.add("MonitorStatus", status).await?;
        let template =
            json!({ "templateName": "Outage", "templateDescription": "", "title": "Outage" });
        let template = project.add("IncidentTemplate", template).await?;
        Ok(Some(Self {
            project,
            status,
            template,
        }))
    }

    /// A record of `table`, which was deleted since when it `is_gone`.
    async fn add(&self, table: &str, is_gone: bool) -> TestResult<Uuid> {
        let mut row = json!({ "name": format!("A {table}") });
        match table {
            "Monitor" => {
                row["monitorType"] = json!("Website");
                row["currentMonitorStatusId"] = json!(self.status);
            }
            "Label" => row["color"] = json!("#2563eb"),
            _ => {}
        }
        if is_gone {
            row["deletedAt"] = json!("2026-03-01T00:00:00Z");
        }
        self.project.add(table, row).await
    }

    /// What the incident of a submission to a form with these `settings` holds, list by list.
    async fn declare(&self, router: &Router, mut settings: Value) -> TestResult<Vec<Vec<Uuid>>> {
        settings["incidentTemplateId"] = json!(self.template);
        let target = Target::Incident;
        let form = self
            .project
            .add_form("Report an outage", target, &[], settings)
            .await?;
        let answers = json!({ "title": "The shop is down", "email": "ann@example.com" });
        let submitted = form.submit(router, WayIn::Link, &answers).await?;
        assert_eq!(submitted.status, StatusCode::OK, "{}", submitted.text()?);
        let (incident, _) = self.project.record_of(&form, target).await?;
        let mut lists = Vec::new();
        for (_, table, column) in LISTS {
            let named: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
                r#"SELECT "{column}" FROM "Incident{table}" WHERE "incidentId" = $1"#
            )))
            .bind(incident)
            .fetch_all(&self.project.pool)
            .await?;
            lists.push(named);
        }
        Ok(lists)
    }
}

/// A form keeps naming a monitor, a label or an on-call policy that was deleted. When nothing else
/// is left in that list, its submissions take what the incident template names, so that somebody
/// is paged.
#[tokio::test]
async fn a_form_whose_records_were_deleted_uses_those_of_its_template() -> TestResult {
    let Some(desk) = Desk::open().await? else {
        return Ok(());
    };
    let mut of_template = Vec::new();
    for (_, table, column) in LISTS {
        let id = desk.add(table, false).await?;
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "IncidentTemplate{table}" ("incidentTemplateId", "{column}")
               VALUES ($1, $2)"#
        )))
        .bind(desk.template)
        .bind(id)
        .execute(&desk.project.pool)
        .await?;
        of_template.push(vec![id]);
    }

    // As a server runs, and without the database service that a server has.
    let with_service = desk.project.platform()?;
    let mut without_service = desk.project.platform()?;
    without_service.hooked_service = None;
    for platform in [with_service, without_service] {
        let router = router(Arc::new(platform));
        assert_eq!(desk.declare(&router, json!({})).await?, of_template);

        let (mut deleted, mut one_left, mut left) = (json!({}), json!({}), Vec::new());
        for (setting, table, _) in LISTS {
            let gone = desk.add(table, true).await?;
            let kept = desk.add(table, false).await?;
            deleted[setting] = json!([gone]);
            one_left[setting] = json!([gone, kept]);
            left.push(vec![kept]);
        }
        assert_eq!(desk.declare(&router, deleted).await?, of_template);
        assert_eq!(desk.declare(&router, one_left).await?, left);
    }
    Ok(())
}

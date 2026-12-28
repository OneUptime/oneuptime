//! Entries put on a list of an incident, an alert or an approval step, and taken off it
//! (`addToList`, `removeFromList`), do what sending the whole list does (#17647): a label is in
//! the record's feed, a monitor makes the incident's owner rules run again, and a step keeps its
//! last approver.

use crate::grouping_rule_episodes_pg::{create, on_a_deep_stack, seed, service};
use crate::rule_patterns_pg::{a_project, row};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, ListChange, ListChanges, PgService};
use ou_domain_incidents::hooks::APPROVAL_STEP_NEEDS_APPROVER_MESSAGE;
use serde_json::{json, Map};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Puts `add` on the list `list` of the record `id` and takes `remove` off it, and nothing else.
async fn change(
    service: &PgService,
    (table, id, list): (&str, Uuid, &str),
    add: &[Uuid],
    remove: &[Uuid],
) -> Result<u64, DbError> {
    let table = find_table(table).ok_or_else(|| DbError::Database(format!("no {table}")))?;
    let change = ListChange {
        add: add.to_vec(),
        remove: remove.to_vec(),
    };
    let changes = ListChanges::from([(list.to_string(), change)]);
    let root = InteractionProps::root();
    service
        .update_one_by_id(table, id, Map::new(), Some(changes), &root)
        .await
}

/// What the feed of the record `id` says of `section` after each edit, oldest first.
async fn told(pool: &PgPool, kind: &str, id: Uuid, section: &str) -> TestResult<Vec<String>> {
    let record = kind.to_lowercase();
    let entries: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "feedInfoInMarkdown" FROM "{kind}Feed" WHERE "{record}Id" = $1
           AND "{record}FeedEventType" = '{kind}Updated' ORDER BY "createdAt""#
    )))
    .bind(id)
    .fetch_all(pool)
    .await?;
    let heading = format!("{section}**:\n\n");
    let said = entries
        .iter()
        .filter_map(|entry| entry.split_once(heading.as_str()));
    Ok(said.map(|(_, said)| said.to_string()).collect())
}

#[test]
fn a_label_or_a_monitor_put_on_a_record_by_its_entry_does_what_the_whole_list_does_pg() -> TestResult
{
    on_a_deep_stack(labels_and_monitors_by_entry)
}

async fn labels_and_monitors_by_entry() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    let project = a_project(&pool).await?;
    let of_project = project.get("Project");
    let label = |name: &str| json!({ "name": name, "color": "#000000" });
    let eu = row(&pool, "Label", of_project, label("eu")).await?;
    let us = row(&pool, "Label", of_project, label("us")).await?;
    let mut records = Vec::new();
    for (kind, severity) in [("Incident", "IncidentSeverity"), ("Alert", "AlertSeverity")] {
        let column = format!(
            "{}Id",
            severity.replacen(&kind[..1], &kind[..1].to_lowercase(), 1)
        );
        let data = json!({ "projectId": project["Project"], "title": "Checkout is down",
            column: project[severity] });
        let id = Uuid::parse_str(&create(&service, kind, data).await?)?;
        let labels = (kind, id, "labels");
        assert_eq!(change(&service, labels, &[eu], &[]).await?, 1);
        assert_eq!(change(&service, labels, &[us], &[eu]).await?, 1);
        assert_eq!(change(&service, labels, &[], &[us]).await?, 1);
        let said = told(&pool, kind, id, "Labels").await?;
        assert_eq!(said, ["- eu", "- us", "- All labels removed."], "{kind}");
        records.push(id);
    }

    // The rules of an incident run again when its labels change, and not when a monitor is put on
    // it.
    let columns =
        json!({ "monitorType": "Website", "currentMonitorStatusId": project["MonitorStatus"] });
    let monitor = row(&pool, "Monitor", of_project, columns).await?;
    let rule = json!({ "projectId": project["Project"], "name": "Checkout", "isEnabled": true,
        "monitors": [monitor], "ownerTeams": [project["Team"]] });
    create(&service, "IncidentOwnerRule", rule).await?;
    let owners = || {
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "teamId" FROM "IncidentOwnerTeam" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(records[0])
        .fetch_all(&pool)
    };
    assert!(owners().await?.is_empty());
    let monitors = ("Incident", records[0], "monitors");
    assert_eq!(change(&service, monitors, &[monitor], &[]).await?, 1);
    assert_eq!(
        told(&pool, "Incident", records[0], "Monitors Added")
            .await?
            .len(),
        1
    );
    assert!(owners().await?.is_empty());
    let labels = ("Incident", records[0], "labels");
    assert_eq!(change(&service, labels, &[eu], &[]).await?, 1);
    assert_eq!(owners().await?, [project["Team"]]);
    Ok(())
}

#[test]
fn an_approval_step_keeps_its_last_approver_pg() -> TestResult {
    on_a_deep_stack(the_last_approver)
}

async fn the_last_approver() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = service(&pool, &Arc::default(), &Arc::default())?;
    let project = a_project(&pool).await?;
    let mut people = Vec::new();
    for email in ["ana@example.com", "bo@example.com"] {
        let user = row(&pool, "User", None, json!({ "email": email })).await?;
        let member =
            json!({ "teamId": project["Team"], "userId": user, "hasAcceptedInvitation": true });
        row(&pool, "TeamMember", project.get("Project"), member).await?;
        people.push(user);
    }
    let step = json!({ "projectId": project["Project"], "eventType": "Incident", "name": "Legal",
        "approverUsers": [{ "_id": people[0] }], "approverTeams": [{ "_id": project["Team"] }] });
    let step = Uuid::parse_str(&create(&service, "PublicNoteApprovalStep", step).await?)?;
    let table = "PublicNoteApprovalStep";
    let (users, teams) = (
        (table, step, "approverUsers"),
        (table, step, "approverTeams"),
    );

    // Somebody approves as long as one is left.
    assert_eq!(change(&service, teams, &[], &[project["Team"]]).await?, 1);
    let nobody = Err(DbError::BadData(
        APPROVAL_STEP_NEEDS_APPROVER_MESSAGE.to_string(),
    ));
    assert_eq!(change(&service, users, &[], &[people[0]]).await, nobody);
    assert_eq!(
        change(&service, users, &[people[1]], &[people[0]]).await,
        Ok(1)
    );
    let left: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "PublicNoteApprovalStepUser" WHERE "publicNoteApprovalStepId" = $1"#,
    )
    .bind(step)
    .fetch_all(&pool)
    .await?;
    assert_eq!(left, [people[1]]);
    Ok(())
}

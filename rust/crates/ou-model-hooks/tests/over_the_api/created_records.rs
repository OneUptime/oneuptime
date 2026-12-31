//! What a create answers holds the record as the database keeps it, with what the request did not
//! name, and the hooks that run after it see the same (#17290).

use crate::server::{allow, Server, TestResult};
use http::{Method, StatusCode};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};

/// Every column of `table`, to read what of them the caller may read.
fn every_column(table: &str) -> TestResult<Value> {
    let columns = find_pg_table(table).ok_or("no such table")?.columns();
    let select: Map<String, Value> = columns
        .iter()
        .map(|column| (column.name.to_string(), json!(true)))
        .collect();
    Ok(json!({ "select": select, "readableColumnsOnly": true }))
}

#[tokio::test]
async fn a_status_page_made_by_its_name_is_answered_as_it_is_read() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let members = server.team(&[allow("ProjectMember", &[])]).await?;
    let member = server.member_of(&members).await?;
    let named = json!({ "data": { "name": "Acme" } });
    let (status, created) = server
        .ask(&member, Method::POST, "/status-page", named)
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["_id"].as_str().ok_or("no id")?;
    let (status, read) = server
        .ask(
            &member,
            Method::POST,
            &format!("/status-page/{id}/get-item"),
            every_column("StatusPage")?,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    let read = read.as_object().ok_or("no record")?;
    assert!(read.len() > 80, "{} fields", read.len());
    for (column, value) in read {
        assert_eq!(created.get(column), Some(value), "{column}");
    }
    assert_eq!(created["isPublicStatusPage"], json!(true));
    assert_eq!(created["pageTitle"], Value::Null);
    assert_eq!(created.get("masterPasswordSalt"), None);

    // Who may make one and not read it is told its ID, and nothing that they may not read.
    let makers = server
        .team(&[allow("CreateProjectStatusPage", &[])])
        .await?;
    let maker = server.member_of(&makers).await?;
    let another = json!({ "data": { "name": "Acme Europe" } });
    let (status, created) = server
        .ask(&maker, Method::POST, "/status-page", another)
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert!(created["_id"].is_string(), "{created}");
    assert_eq!(created.get("showIncidentsOnStatusPage"), None, "{created}");
    Ok(())
}

/// The database says yes for a request that does not say whether the subscribers are told.
#[tokio::test]
async fn a_maintenance_event_made_without_the_switch_says_its_subscribers_were_told() -> TestResult
{
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let members = server.team(&[allow("ProjectMember", &[])]).await?;
    let member = server.member_of(&members).await?;
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let scheduled = json!({
        "name": "Scheduled", "color": "#000000", "order": 1, "isScheduledState": true,
    });
    server
        .create(&owner, "/scheduled-maintenance-state", scheduled)
        .await?;
    let switch = "shouldStatusPageSubscribersBeNotifiedOnEventCreated";
    let already_sent = "Notification already sent when the scheduled maintenance was created. So, maintenance event state change notification is skipped.";
    let disabled = "Notifications skipped as subscribers are not to be notified for this scheduled maintenance state change.";
    for (sent, told, line, message) in [
        (None, true, "Skipped", already_sent),
        (Some(true), true, "Skipped", already_sent),
        (Some(false), false, "Skipped", disabled),
    ] {
        let mut event = json!({
            "title": "Planned upgrade",
            "startsAt": "2027-01-20T00:00:00Z",
            "endsAt": "2027-01-20T01:00:00Z",
        });
        if let Some(sent) = sent {
            event[switch] = json!(sent);
        }
        let id = server
            .create(&member, "/scheduled-maintenance", event)
            .await?;
        let timeline: (bool, String, Option<String>) = sqlx::query_as(
            r#"SELECT "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus",
                      "subscriberNotificationStatusMessage"
               FROM "ScheduledMaintenanceStateTimeline"
               WHERE "scheduledMaintenanceId" = $1::uuid"#,
        )
        .bind(&id)
        .fetch_one(&server.pool)
        .await?;
        assert_eq!(
            timeline,
            (told, line.to_string(), Some(message.to_string())),
            "{sent:?}"
        );
    }
    Ok(())
}

//! `acknowledge`, `resolve`, `start`, `end` and `add-note` (#14472, finding 1): each asks the
//! state table only for the flags it has, moves the record by a row of its state timeline, and
//! leaves a record that is there already, or past it, as it is.

use crate::support::*;
use ou_cli::CliExitCode;
use serde_json::{json, Value};

const TIMELINE_STATES: &str = r#"SELECT "incidentStateId"::text FROM "IncidentStateTimeline" WHERE "incidentId" = $1::uuid ORDER BY "createdAt""#;

#[tokio::test(flavor = "multi_thread")]
async fn acknowledge_moves_the_incident_by_a_timeline_row() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let out = server.cli(&["incident", "acknowledge", "INC-1"]).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        "Incident INC-1 acknowledged: it is in Acknowledged now."
    );
    assert_eq!(out.stderr, "");
    assert_eq!(
        server.texts(TIMELINE_STATES, INCIDENT_1).await?,
        vec![INCIDENT_ACKNOWLEDGED.to_string()]
    );

    let resolved = server
        .cli(&["incident", "resolve", INCIDENT_1, "-o", "json"])
        .await;
    assert_eq!(resolved.exit_code, CliExitCode::Success, "{resolved:?}");
    // `StateChangeResult`, its keys in the order Node's CLI wrote them.
    assert_eq!(
        resolved.stdout,
        format!(
            "{{\n  \"_id\": \"{INCIDENT_1}\",\n  \"action\": \"resolve\",\n  \"changed\": true,\n  \"state\": {{\n    \"_id\": \"{INCIDENT_RESOLVED}\",\n    \"name\": \"Resolved\"\n  }}\n}}"
        )
    );
    assert_eq!(
        server.texts(TIMELINE_STATES, INCIDENT_1).await?,
        vec![
            INCIDENT_ACKNOWLEDGED.to_string(),
            INCIDENT_RESOLVED.to_string()
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_incident_past_acknowledged_is_left_as_it_is() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    // Mitigated is placed after Acknowledged: it counts as acknowledged, flag or not.
    let out = server.cli(&["incident", "acknowledge", "INC-2"]).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        "Incident INC-2 is acknowledged already: it is in Mitigated. Nothing changed."
    );
    // A resolved incident is acknowledged too, and resolved already.
    let out = server
        .cli(&["incident", "acknowledge", "#3", "--json"])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        format!(
            "{{\n  \"_id\": \"{INCIDENT_3}\",\n  \"action\": \"acknowledge\",\n  \"changed\": false,\n  \"state\": {{\n    \"_id\": \"{INCIDENT_RESOLVED}\",\n    \"name\": \"Resolved\"\n  }}\n}}"
        )
    );
    let out = server.cli(&["incident", "resolve", "INC-3"]).await;
    assert_eq!(
        out.stdout,
        "Incident INC-3 is resolved already: it is in Resolved. Nothing changed."
    );
    for incident in [INCIDENT_2, INCIDENT_3] {
        assert!(server.texts(TIMELINE_STATES, incident).await?.is_empty());
    }
    Ok(())
}

/// REGRESSION (#18747): the other actions asked the server for a move back, which it refuses.
#[tokio::test(flavor = "multi_thread")]
async fn a_record_past_a_state_is_left_as_it_is_by_every_action() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    // A state of the project's own after Resolved, and an event that ran to its last state.
    let closed = "a1000000-0000-4000-8000-000000000005";
    let is_in = |state: &str| {
        format!(
            r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" = '{state}' WHERE "_id" = '{MAINTENANCE_5}';"#
        )
    };
    server
        .run_sql(&format!(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES
  ('{closed}', 1, '{PROJECT_ID}', 'Closed', 'closed', '#808080', 5, false, false, false);
UPDATE "Incident" SET "currentIncidentStateId" = '{closed}' WHERE "_id" = '{INCIDENT_3}';
{}"#,
            is_in(MAINTENANCE_COMPLETED)
        ))
        .await?;

    let out = server.cli(&["incident", "resolve", "INC-3"]).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        "Incident INC-3 is resolved already: it is in Closed. Nothing changed."
    );
    let event = "scheduled-maintenance-event";
    let out = server.cli(&[event, "end", "SM-5", "-o", "json"]).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        serde_json::from_str::<Value>(&out.stdout)?,
        json!({
            "_id": MAINTENANCE_5, "action": "end", "changed": false,
            "state": { "_id": MAINTENANCE_COMPLETED, "name": "Completed" },
        })
    );
    server.run_sql(&is_in(MAINTENANCE_ENDED)).await?;
    let out = server.cli(&[event, "start", "SM-5"]).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        "Maintenance Event SM-5 is started already: it is in Ended. Nothing changed."
    );

    assert!(server.texts(TIMELINE_STATES, INCIDENT_3).await?.is_empty());
    let moves = r#"SELECT "_id"::text FROM "ScheduledMaintenanceStateTimeline" WHERE "scheduledMaintenanceId" = $1::uuid"#;
    assert!(server.texts(moves, MAINTENANCE_5).await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn quiet_prints_the_record_id() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let out = server.cli(&["alert", "acknowledge", "ALT-7", "-q"]).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(out.stdout, ALERT_7);
    let rows = server
        .texts(
            r#"SELECT "alertStateId"::text FROM "AlertStateTimeline" WHERE "alertId" = $1::uuid"#,
            ALERT_7,
        )
        .await?;
    assert_eq!(rows, vec![ALERT_ACKNOWLEDGED.to_string()]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn scheduled_maintenance_starts_and_ends() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    const ROWS: &str = r#"SELECT "scheduledMaintenanceStateId"::text FROM "ScheduledMaintenanceStateTimeline" WHERE "scheduledMaintenanceId" = $1::uuid ORDER BY "createdAt""#;
    let out = server
        .cli(&["scheduled-maintenance-event", "start", "SM-5"])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        "Maintenance Event SM-5 started: it is in Ongoing now."
    );
    let out = server
        .cli(&["scheduled-maintenance-event", "end", "SM-5"])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        "Maintenance Event SM-5 ended: it is in Ended now."
    );
    assert_eq!(
        server.texts(ROWS, MAINTENANCE_5).await?,
        vec![
            MAINTENANCE_ONGOING.to_string(),
            MAINTENANCE_ENDED.to_string()
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_without_the_state_is_told_so() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "AlertState" SET "isAcknowledgedState" = false"#)
        .execute(&server.pool)
        .await?;
    let out = server.cli(&["alert", "acknowledge", "ALT-7"]).await;
    assert_eq!(out.exit_code, CliExitCode::GeneralError, "{out:?}");
    assert!(
        out.stderr.contains("This project has no state for \"acknowledge\" that this key may read. Give the key a permission that reads Alert States."),
        "{out:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn add_note_writes_the_note_where_it_is_read() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let out = server
        .cli(&[
            "incident",
            "add-note",
            "INC-1",
            "--note",
            "Rolled back the 14:05 deploy.",
        ])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        "Added the note to Incident INC-1. Only the people who can see the Incident can read it."
    );
    let internal = server
        .texts(
            r#"SELECT note FROM "IncidentInternalNote" WHERE "incidentId" = $1::uuid"#,
            INCIDENT_1,
        )
        .await?;
    assert_eq!(internal, vec!["Rolled back the 14:05 deploy.".to_string()]);

    let out = server
        .cli(&[
            "incident",
            "add-note",
            "INC-1",
            "--note",
            "We are back.",
            "--public",
            "-q",
        ])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    let public = server
        .texts(
            r#"SELECT "_id"::text FROM "IncidentPublicNote" WHERE "incidentId" = $1::uuid"#,
            INCIDENT_1,
        )
        .await?;
    assert_eq!(public, vec![out.stdout.clone()]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn episodes_move_by_their_own_timelines() -> TestResult {
    let Some(server) = RealServer::start().await? else {
        return Ok(());
    };
    let out = server
        .cli(&["incident-episode", "acknowledge", "IE-4"])
        .await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        "Incident Episode IE-4 acknowledged: it is in Acknowledged now."
    );
    let rows = server
        .texts(
            r#"SELECT "incidentStateId"::text FROM "IncidentEpisodeStateTimeline" WHERE "incidentEpisodeId" = $1::uuid"#,
            INCIDENT_EPISODE_4,
        )
        .await?;
    assert_eq!(rows, vec![INCIDENT_ACKNOWLEDGED.to_string()]);

    let out = server.cli(&["alert-episode", "acknowledge", "AE-7"]).await;
    assert_eq!(
        out.stdout,
        "Alert Episode AE-7 is acknowledged already: it is in Acknowledged. Nothing changed."
    );
    let out = server.cli(&["alert-episode", "resolve", "AE-7"]).await;
    assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
    assert_eq!(
        out.stdout,
        "Alert Episode AE-7 resolved: it is in Resolved now."
    );
    let rows = server
        .texts(
            r#"SELECT "alertStateId"::text FROM "AlertEpisodeStateTimeline" WHERE "alertEpisodeId" = $1::uuid"#,
            ALERT_EPISODE_7,
        )
        .await?;
    assert_eq!(rows, vec![ALERT_RESOLVED.to_string()]);
    Ok(())
}

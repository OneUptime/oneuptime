//! A maintenance event, the first event of a template and an announcement end after they start.
//! The Dashboard's forms say so themselves; here it is an API client, Terraform or a workflow
//! that is told.

use crate::server::{allow, Server, TestResult};
use http::{Method, StatusCode};
use serde_json::{json, Value};

/// A record with a start and an end.
struct Period {
    path: &'static str,
    /// What it needs beside its dates.
    record: Value,
    start: &'static str,
    end: &'static str,
    refusal: &'static str,
    /// Moves the end of a stored one to nine o'clock, before its start.
    end_at_nine: &'static str,
}

fn periods() -> [Period; 3] {
    [
        Period {
            path: "/scheduled-maintenance",
            record: json!({ "title": "Database upgrade" }),
            start: "startsAt",
            end: "endsAt",
            refusal: "Ends At must be after Starts At.",
            end_at_nine: r#"UPDATE "ScheduledMaintenance" SET "endsAt" = '2026-12-24T09:00:00Z' WHERE "_id" = $1::uuid"#,
        },
        Period {
            path: "/scheduled-maintenance-template",
            record: json!({ "title": "Database upgrade", "templateName": "Upgrade" }),
            start: "firstEventStartsAt",
            end: "firstEventEndsAt",
            refusal: "First Event Ends At must be after First Event Starts At.",
            end_at_nine: r#"UPDATE "ScheduledMaintenanceTemplate" SET "firstEventEndsAt" = '2026-12-24T09:00:00Z' WHERE "_id" = $1::uuid"#,
        },
        Period {
            path: "/status-page-announcement",
            record: json!({ "title": "Office move", "description": "We move" }),
            start: "showAnnouncementAt",
            end: "endAnnouncementAt",
            refusal: "End Showing Announcement At must be after Start Showing Announcement At.",
            end_at_nine: r#"UPDATE "StatusPageAnnouncement" SET "endAnnouncementAt" = '2026-12-24T09:00:00Z' WHERE "_id" = $1::uuid"#,
        },
    ]
}

/// `hour` o'clock of one day, as the Dashboard sends a date.
fn at(hour: u32) -> Value {
    json!({ "_type": "DateTime", "value": format!("2026-12-24T{hour:02}:00:00.000Z") })
}

#[tokio::test]
async fn nothing_is_saved_that_ends_before_it_starts() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let owners = server.team(&[allow("ProjectOwner", &[])]).await?;
    let owner = server.member_of(&owners).await?;
    let scheduled =
        json!({ "name": "Scheduled", "color": "#000000", "order": 1, "isScheduledState": true });
    server
        .create(&owner, "/scheduled-maintenance-state", scheduled)
        .await?;

    for period in periods() {
        let Period {
            path, start, end, ..
        } = period;
        let refused = (StatusCode::BAD_REQUEST, json!({ "error": period.refusal }));
        let lasting = |from: Value, until: Value| {
            let mut record = period.record.clone();
            record[start] = from;
            record[end] = until;
            record
        };
        let backwards = json!({ "data": lasting(at(10), at(9)) });
        let answer = server.ask(&owner, Method::POST, path, backwards).await?;
        assert_eq!(answer, refused, "{path}");

        // One of the two dates alone is held against the other as it is stored.
        let id = server.create(&owner, path, lasting(at(10), at(12))).await?;
        let record = format!("{path}/{id}");
        let change =
            |data: Value| server.ask(&owner, Method::PUT, &record, json!({ "data": data }));
        assert_eq!(change(json!({ end: at(9) })).await?, refused, "{path}");
        assert_eq!(change(json!({ start: at(13) })).await?, refused, "{path}");
        for good in [
            json!({ start: at(11) }),
            json!({ start: at(13), end: at(14) }),
            json!({ start: at(10), end: at(10) }),
        ] {
            let (status, answer) = change(good.clone()).await?;
            assert_eq!(status, StatusCode::OK, "{path} {good}: {answer}");
        }

        // One that was saved so before keeps its dates, in whatever form they are sent back,
        // while something else of it is changed, and can be put right.
        server.run(period.end_at_nine, &[&id]).await?;
        let as_before = json!({
            "title": "Another title",
            start: "2026-12-24T10:00:00Z",
            end: "2026-12-24T10:00:00+01:00",
        });
        let (status, answer) = change(as_before).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        assert_eq!(change(json!({ end: at(8) })).await?, refused, "{path}");
        let (status, answer) = change(json!({ end: at(11) })).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    }
    Ok(())
}

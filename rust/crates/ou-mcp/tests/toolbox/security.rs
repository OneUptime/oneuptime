//! The tools that read security events: for whoever may read them, with the addresses and the
//! people a question about them is of - and without the secrets.

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::harness::{
    ch_time, insert, lines, mcp, seed, TestResult, BILLING, CHECKOUT, DASHBOARD, PROJECT_A,
    PROJECT_B,
};

/// A security event of `project`, recorded `at`.
pub(crate) fn event(project: &str, at: DateTime<Utc>, more: Value) -> Value {
    let mut row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project,
        "primaryEntityId": if project == PROJECT_A { CHECKOUT } else { BILLING },
        "time": ch_time(at),
        "className": "Authentication",
        "severityName": "High",
        "attributes": {},
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": ch_time(at),
    });
    if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
        row.extend(more.clone());
    }
    row
}

#[tokio::test]
async fn security_events_name_who_did_what_for_whoever_may_read_them() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let ago = |minutes: i64| Utc::now() - Duration::minutes(minutes);
    insert(
        &client,
        "SecurityEventItemV1",
        &[
            event(
                PROJECT_A,
                ago(5),
                json!({
                    "message": "Sign-in failed", "statusName": "Failure",
                    "principalUser": "ana@example.com", "principalIp": "203.0.113.7",
                    "observables": ["ana@example.com", "203.0.113.7"],
                }),
            ),
            event(
                PROJECT_A,
                ago(10),
                json!({
                    "className": "Process Activity", "severityName": "Critical",
                    "message": "Process started", "principalHost": "till-1",
                    "processName": "PowerShell.exe", "processCommandLine": "powershell -enc AAAA",
                    "mitreTechniques": ["T1059"], "observables": ["till-1"],
                }),
            ),
            event(PROJECT_A, ago(20), json!({ "message": "Signed in" })),
            event(
                PROJECT_A,
                ago(3 * 24 * 60),
                json!({ "message": "Long ago" }),
            ),
            event(PROJECT_B, ago(5), json!({ "message": "Theirs" })),
        ],
    )
    .await?;
    let mcp = mcp(&pool, client, "")?;
    let owner = &mcp.keys.owner_a;

    let found = mcp.read(owner, "search_security_events", json!({})).await?;
    let rows = lines(&found);
    assert_eq!(rows.len(), 3, "{found}");
    assert!(
        rows[0].contains("severity=High | class=Authentication | status=Failure | message=Sign-in failed | principalUser=ana@example.com | principalIp=203.0.113.7"),
        "{found}"
    );
    assert!(
        rows[1].ends_with("principalHost=till-1 | process=PowerShell.exe | commandLine=powershell -enc AAAA | techniques=T1059"),
        "{found}"
    );
    assert_eq!(
        found["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/security-events"))
    );
    for (arguments, wanted) in [
        (json!({ "severityNames": ["Critical"] }), 1),
        (json!({ "classNames": ["Authentication"] }), 2),
        (json!({ "messageSearchText": "SIGN" }), 2),
        (json!({ "principalUser": "ana@example.com" }), 1),
        (json!({ "observable": "till-1" }), 1),
        (json!({ "processName": "powershell" }), 1),
        (json!({ "commandLineSearchText": "-enc" }), 1),
        (json!({ "principalHost": "till-2" }), 0),
        (json!({ "limit": 1 }), 1),
    ] {
        let found = mcp
            .read(owner, "search_security_events", arguments.clone())
            .await?;
        assert_eq!(found["rowCount"], json!(wanted), "{arguments}: {found}");
    }

    let summary = mcp.read(owner, "security_event_summary", json!({})).await?;
    assert_eq!(
        lines(&summary),
        [
            "(3 events)",
            "class=Authentication | severity=High | count=2",
            "class=Process Activity | severity=Critical | count=1",
        ],
        "{summary}"
    );

    // A member of the project does not read its security events.
    for tool in ["search_security_events", "security_event_summary"] {
        assert_eq!(
            mcp.refusal(&mcp.keys.member_a, tool, json!({})).await?,
            (403, format!("Permission denied for tool: {tool}"))
        );
    }
    Ok(())
}

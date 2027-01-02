//! An Incoming Email monitor may be given an address of its own in place of the one OneUptime made
//! for it. A mail server has to take the address, and it is one monitor's in the whole
//! installation.

use crate::server::{allow, Server, TestResult};
use http::{Method, StatusCode};
use ou_db_pg::presented_keys::key_hash;
use ou_db_pg::{find_table, InteractionProps, UpdateBy};
use serde_json::{json, Value};
use uuid::Uuid;

const DOMAIN: &str = "in.example.com";

/// Names that a monitor is not given, and what whoever sends one is told.
const REFUSED: [(&str, &str); 14] = [
    (" ", "Please enter a name"),
    ("@in.example.com", "Please enter a name"),
    ("ab", "at least 3 characters"),
    ("disk full", "can only contain lowercase letters"),
    ("ürgent", "can only contain lowercase letters"),
    ("backups.", "must start and end with a letter or number"),
    ("-backups", "must start and end with a letter or number"),
    ("backups..eu", "two dots in a row"),
    ("Postmaster", "\"postmaster\" is reserved"),
    (
        "monitor-0b7a5c1e-6d0f-4b0a-9a51-0f6f2f1f7a11",
        "reserved for generated addresses",
    ),
    (
        "workflow-0b7a5c1e-6d0f-4b0a-9a51-0f6f2f1f7a11",
        "reserved for workflow email addresses",
    ),
    (
        "backups@example.com",
        "must use the inbound email domain @in.example.com",
    ),
    (
        "Taken",
        "The email address taken@in.example.com is already used",
    ),
    (
        "taken@in.example.com",
        "The email address taken@in.example.com is already used",
    ),
];

#[tokio::test]
async fn a_monitor_is_given_an_address_that_mail_reaches_and_no_other_monitor_has() -> TestResult {
    let domain = Some(DOMAIN.to_string());
    let Some(server) = Server::start_with(|deps| deps.with_inbound_email_domain(domain)).await?
    else {
        return Ok(());
    };
    let members = server.team(&[allow("ProjectMember", &[])]).await?;
    let member = server.member_of(&members).await?;
    let status = json!({
        "name": "Operational", "slug": "operational", "color": "#2ab57d", "priority": 1,
        "isOperationalState": true,
    });
    server.row("MonitorStatus", status).await?;
    let mut monitors = Vec::new();
    for kind in ["Incoming Email", "Incoming Email", "Manual"] {
        let monitor = json!({ "name": Uuid::new_v4().to_string(), "monitorType": kind });
        monitors.push(server.create(&member, "/monitor", monitor).await?);
    }
    let [backups, other, manual] = monitors.as_slice() else {
        return Err("a monitor is missing".into());
    };
    let give = async |monitor: &str, address: Value| {
        let data = json!({ "data": { "incomingEmailCustomLocalPart": address } });
        let path = format!("/monitor/{monitor}");
        let (status, answer) = server.ask(&member, Method::PUT, &path, data).await?;
        let refused = (status != StatusCode::OK).then(|| answer.to_string());
        let kept: Option<String> = sqlx::query_scalar(
            r#"SELECT "incomingEmailCustomLocalPart" FROM "Monitor" WHERE "_id" = $1::uuid"#,
        )
        .bind(monitor)
        .fetch_one(&server.pool)
        .await?;
        TestResult::Ok((refused, kept))
    };

    assert_eq!(
        give(other, json!("taken")).await?,
        (None, Some("taken".to_string()))
    );
    let longest = "b".repeat(64);
    for (given, kept) in [
        ("Backups", "backups"),
        ("backups", "backups"),
        (" nightly_dump.eu-1 ", "nightly_dump.eu-1"),
        ("abc", "abc"),
        (longest.as_str(), longest.as_str()),
        ("restores@IN.example.com", "restores"),
    ] {
        let expected = (None, Some(kept.to_string()));
        assert_eq!(give(backups, json!(given)).await?, expected, "{given}");
    }
    let too_long = "b".repeat(65);
    let too_long = (too_long.as_str(), "cannot be longer than 64 characters");
    for (given, told) in REFUSED.into_iter().chain([too_long]) {
        let (refused, kept) = give(backups, json!(given)).await?;
        let refused = refused.unwrap_or_default();
        assert!(
            refused.contains(&told.replace('"', "\\\"")),
            "{given}: {refused}"
        );
        assert_eq!(kept.as_deref(), Some("restores"), "{given}");
    }
    let (refused, kept) = give(manual, json!("shop")).await?;
    let refused = refused.unwrap_or_default();
    assert!(
        refused.contains("only be set on Incoming Email monitors"),
        "{refused}"
    );
    assert_eq!(kept, None);

    // One address for two monitors.
    let both = json!({ "_id": { "_type": "Includes", "value": [backups, other] } });
    let shared = json!({ "incomingEmailCustomLocalPart": "shared" });
    let (Value::Object(both), Value::Object(shared)) = (both, shared) else {
        return Err("no objects".into());
    };
    let update = UpdateBy::new(both, shared, InteractionProps::root());
    let monitor = find_table("Monitor").ok_or("no Monitor table")?;
    let refused = server.service().update_by(monitor, update).await;
    let refused = refused.err().ok_or("two monitors have one address")?;
    assert!(
        refused.to_string().contains("one monitor at a time"),
        "{refused}"
    );

    // One that another project gave up is still written down as its, as people go on writing to it.
    let given_up = key_hash("Monitor", "incomingEmailCustomLocalPart", "night-shift");
    sqlx::query(r#"INSERT INTO "ou_presented_keys" ("key_hash", "project_id") VALUES ($1, $2)"#)
        .bind(given_up)
        .bind(Uuid::new_v4())
        .execute(&server.pool)
        .await?;
    let (refused, kept) = give(backups, json!("Night-Shift")).await?;
    let refused = refused.unwrap_or_default();
    assert!(
        refused.contains("another project had it before. Choose another name, then try again."),
        "{refused}"
    );
    assert_eq!(kept.as_deref(), Some("restores"));

    // An address that is taken away is its project's.
    for nothing in [json!(""), Value::Null] {
        assert_eq!(give(other, nothing).await?, (None, None));
        assert_eq!(
            give(backups, json!("taken")).await?,
            (None, Some("taken".to_string()))
        );
        assert_eq!(give(backups, json!("backups")).await?.0, None);
        assert_eq!(give(other, json!("taken")).await?.0, None);
    }
    Ok(())
}

/// Where the server takes no emails, there is no domain to write after the name.
#[tokio::test]
async fn a_server_without_a_domain_for_emails_asks_for_the_name_alone() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let members = server.team(&[allow("ProjectMember", &[])]).await?;
    let member = server.member_of(&members).await?;
    let monitor = json!({
        "name": "Backups", "slug": "backups", "monitorType": "Incoming Email",
        "currentMonitorStatusId": server.row("MonitorStatus", json!({
            "name": "Operational", "slug": "operational", "color": "#2ab57d", "priority": 1,
        })).await?,
    });
    let path = format!("/monitor/{}", server.row("Monitor", monitor).await?);
    for (address, expected) in [
        ("backups@in.example.com", StatusCode::BAD_REQUEST),
        ("backups", StatusCode::OK),
    ] {
        let data = json!({ "data": { "incomingEmailCustomLocalPart": address } });
        let (status, answer) = server.ask(&member, Method::PUT, &path, data).await?;
        assert_eq!(status, expected, "{answer}");
        let is_told = answer
            .to_string()
            .contains("only the part of the email address before the @");
        assert_eq!(is_told, expected == StatusCode::BAD_REQUEST, "{answer}");
    }
    Ok(())
}

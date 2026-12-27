//! `DataBiConnection`: a BI tool is refused, in Node's words, unless OneUptime reads it, with
//! an address for a tool read at one and credentials that are a JSON object; its address is
//! kept as the connectors call it, and deleting it deletes the monitor on its failed refreshes.

use crate::support::{admin, new_id, refusal, text, Harness, TestResult, PROJECT};
use serde_json::json;

const TABLE: &str = "DataBiConnection";

#[tokio::test]
async fn a_tool_is_checked_and_its_address_tidied_as_it_is_saved() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    for (data, expected) in [
        (
            json!({"name": "Grafana", "tool": "Grafana", "baseUrl": "https://grafana.acme.com"}),
            "Pick the BI tool: Metabase, Superset, Tableau, Looker, Power BI, Hightouch or Census."
                .to_string(),
        ),
        (
            json!({"name": "Metabase", "tool": "Metabase"}),
            "Metabase needs its address, such as https://bi.acme.com.".to_string(),
        ),
        (
            json!({"name": "Superset", "tool": "Superset", "baseUrl": "ftp://bi.acme.com"}),
            "Superset needs its address, such as https://bi.acme.com.".to_string(),
        ),
        (
            json!({"name": "Metabase", "tool": "Metabase", "baseUrl": "https://bi.acme.com", "credentials": "[\"mb_1\"]"}),
            "The credentials must be a JSON object, such as { \"apiKey\": \"...\" }.".to_string(),
        ),
    ] {
        assert_eq!(refusal(h.create(TABLE, data, &admin()).await), expected);
    }
    assert_eq!(h.count(TABLE).await?, 0);
    let id = h
        .create(
            TABLE,
            json!({
                "name": "Metabase",
                "tool": "Metabase",
                "baseUrl": " https://BI.Acme.com:443/metabase/?tab=1 ",
                "credentials": "{ \"apiKey\": \"mb_1\" }",
            }),
            &admin(),
        )
        .await?;
    assert_eq!(
        text(&h.row(TABLE, &id).await?, "baseUrl"),
        Some("https://bi.acme.com/metabase")
    );
    // Power BI is read from Microsoft's API: no address to give.
    h.create(
        TABLE,
        json!({"name": "Power BI", "tool": "Power BI"}),
        &admin(),
    )
    .await?;
    assert_eq!(
        refusal(
            h.update(TABLE, &id, json!({"baseUrl": "bi.acme.com"}), &admin())
                .await
        ),
        "The address must be an https:// or http:// URL."
    );
    assert_eq!(
        refusal(
            h.update(TABLE, &id, json!({"credentials": "apiKey=mb_2"}), &admin())
                .await
        ),
        "The credentials must be a JSON object, such as { \"apiKey\": \"...\" }."
    );
    assert_eq!(
        text(&h.row(TABLE, &id).await?, "baseUrl"),
        Some("https://bi.acme.com/metabase")
    );
    h.update(
        TABLE,
        &id,
        json!({"baseUrl": "http://metabase.internal:3000//"}),
        &admin(),
    )
    .await?;
    assert_eq!(
        text(&h.row(TABLE, &id).await?, "baseUrl"),
        Some("http://metabase.internal:3000")
    );
    Ok(())
}

#[tokio::test]
async fn an_address_is_not_taken_away_from_a_tool_read_at_it() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let address = Some("https://bi.acme.com");
    let tool = |name: &str| json!({ "name": name, "tool": name, "baseUrl": address });
    let metabase = h.create(TABLE, tool("Metabase"), &admin()).await?;
    let power_bi = h.create(TABLE, tool("Power BI"), &admin()).await?;
    for none in [json!(null), json!(""), json!("  ")] {
        let update = json!({ "name": "Finance", "baseUrl": none });
        assert_eq!(
            refusal(h.update(TABLE, &metabase, update.clone(), &admin()).await),
            "Metabase needs its address, such as https://bi.acme.com."
        );
        let kept = h.row(TABLE, &metabase).await?;
        assert_eq!(text(&kept, "baseUrl"), address);
        assert_eq!(text(&kept, "name"), Some("Metabase"));
        // Power BI is read from Microsoft's API: it goes on without one.
        h.update(TABLE, &power_bi, update, &admin()).await?;
        assert_eq!(text(&h.row(TABLE, &power_bi).await?, "baseUrl"), None);
    }
    // One that lost its address before can be saved again.
    h.exec(
        r#"UPDATE "DataBiConnection" SET "baseUrl" = NULL WHERE "_id" = $1::uuid"#,
        &[&metabase],
    )
    .await?;
    let again = json!({ "name": "Sales", "baseUrl": null });
    h.update(TABLE, &metabase, again, &admin()).await?;
    assert_eq!(text(&h.row(TABLE, &metabase).await?, "name"), Some("Sales"));
    Ok(())
}

#[tokio::test]
async fn deleting_a_tool_deletes_the_monitor_on_its_failed_refreshes() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let (status, monitor, bystander) = (new_id(), new_id(), new_id());
    h.exec(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority") VALUES ($1::uuid, 1, $2::uuid, 'Operational', 'operational', '#00ff00', 1)"#,
        &[&status, PROJECT],
    )
    .await?;
    for id in [&monitor, &bystander] {
        h.exec(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId") VALUES ($1::uuid, 1, $2::uuid, $1, $1, 'Manual', $3::uuid)"#,
            &[id, PROJECT, &status],
        )
        .await?;
    }
    let id = h
        .create(
            TABLE,
            json!({"name": "Power BI", "tool": "Power BI"}),
            &admin(),
        )
        .await?;
    h.exec(
        r#"UPDATE "DataBiConnection" SET "refreshMonitorId" = $2::uuid WHERE "_id" = $1::uuid"#,
        &[&id, &monitor],
    )
    .await?;
    assert_eq!(h.delete(TABLE, &id, &admin()).await?, 1);
    assert!(!h.exists(TABLE, &id).await?);
    assert!(!h.exists("Monitor", &monitor).await?);
    assert!(h.exists("Monitor", &bystander).await?);
    Ok(())
}

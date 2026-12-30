//! `DataSource`: a source is refused, in Node's words, unless it is of a type OneUptime
//! connects to, with what that type is reached by - on create, and on an update that touches
//! its type, URL or host, against the stored row.

use crate::support::{admin, refusal, text, Harness, TestResult};
use serde_json::json;

const TABLE: &str = "DataSource";

#[tokio::test]
async fn a_source_of_an_unknown_type_or_without_its_address_is_refused_and_not_saved() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    for (data, expected) in [
        (
            json!({"name": "Graphite", "dataSourceType": "Graphite", "url": "https://graphite.acme.com"}),
            "Unknown data source type: Graphite",
        ),
        (
            json!({"name": "Metrics", "dataSourceType": "Prometheus"}),
            "Prometheus data sources require a URL.",
        ),
        (
            json!({"name": "Stats", "dataSourceType": "REST API", "url": ""}),
            "REST API data sources require a URL.",
        ),
        (
            json!({"name": "Orders", "dataSourceType": "PostgreSQL", "url": "https://db.acme.com"}),
            "PostgreSQL data sources require a database host.",
        ),
    ] {
        assert_eq!(refusal(h.create(TABLE, data, &admin()).await), expected);
    }
    assert_eq!(h.count(TABLE).await?, 0);
    Ok(())
}

#[tokio::test]
async fn an_update_is_checked_against_the_stored_source() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let id = h
        .create(
            TABLE,
            json!({"name": "Orders", "dataSourceType": "PostgreSQL", "databaseHost": "db.acme.com"}),
            &admin(),
        )
        .await?;
    assert_eq!(
        text(&h.row(TABLE, &id).await?, "databaseHost"),
        Some("db.acme.com")
    );
    // A host cleared, or a type changed without the URL it now needs, is refused.
    assert_eq!(
        refusal(
            h.update(TABLE, &id, json!({"databaseHost": null}), &admin())
                .await
        ),
        "PostgreSQL data sources require a database host."
    );
    assert_eq!(
        refusal(
            h.update(TABLE, &id, json!({"dataSourceType": "Loki"}), &admin())
                .await
        ),
        "Loki data sources require a URL."
    );
    assert_eq!(
        refusal(
            h.update(TABLE, &id, json!({"dataSourceType": "Cassandra"}), &admin())
                .await
        ),
        "Unknown data source type: Cassandra"
    );
    let row = h.row(TABLE, &id).await?;
    assert_eq!(text(&row, "dataSourceType"), Some("PostgreSQL"));
    assert_eq!(text(&row, "databaseHost"), Some("db.acme.com"));
    // With what the new type is reached by, it is saved; an update that touches none of the
    // three is not checked.
    h.update(
        TABLE,
        &id,
        json!({"dataSourceType": "Loki", "url": "https://loki.acme.com"}),
        &admin(),
    )
    .await?;
    h.update(TABLE, &id, json!({"description": "Logs"}), &admin())
        .await?;
    let row = h.row(TABLE, &id).await?;
    assert_eq!(text(&row, "dataSourceType"), Some("Loki"));
    assert_eq!(text(&row, "url"), Some("https://loki.acme.com"));
    assert_eq!(text(&row, "description"), Some("Logs"));
    Ok(())
}

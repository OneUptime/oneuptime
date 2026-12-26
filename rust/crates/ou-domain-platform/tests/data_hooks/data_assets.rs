//! `DataAsset`: a table's freshness column must be one of its columns, and a table OneUptime
//! finds takes its labels and owners from the project's rules - the labels and owners it has
//! not, the project's own, with a feed item naming the rules - as Node's engines give them.

use crate::support::{admin, new_id, oneuptime, refusal, Harness, TestResult, PROJECT};
use ou_db_pg::AuditUpdate;
use serde_json::json;
use uuid::Uuid;

/// A store of the project; its id.
async fn store(h: &Harness) -> TestResult<String> {
    let id = new_id();
    h.exec(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind") VALUES ($1::uuid, 1, $2::uuid, 'Warehouse', $1, 'PostgreSQL')"#,
        &[&id, PROJECT],
    )
    .await?;
    Ok(id)
}

/// A label of `project`; its id.
async fn label(h: &Harness, project: &str, name: &str) -> TestResult<String> {
    let id = new_id();
    h.exec(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1::uuid, 1, $2::uuid, $3, $1, '#000000')"#,
        &[&id, project, name],
    )
    .await?;
    Ok(id)
}

/// A table the collection finds in the store `store` named `store_name`, as OneUptime creates
/// it.
async fn found_table(
    h: &Harness,
    (store, store_name): (&str, &str),
    schema: &str,
    name: &str,
) -> TestResult<String> {
    Ok(h
        .create(
            "DataAsset",
            json!({
                "projectId": PROJECT,
                "dataStoreId": store,
                "assetKey": format!("{schema}.{name}"),
                "assetKind": "Table",
                "schemaName": schema,
                "name": name,
                "dataStoreName": store_name,
                "isDropped": false,
                "columns": [{"name": "id", "dataType": "uuid"}, {"name": "updated_at", "dataType": "timestamptz"}],
            }),
            &oneuptime(),
        )
        .await?)
}

/// What the audit log says was changed in the table.
fn updates_audited(h: &Harness, table: &str) -> Vec<AuditUpdate> {
    let mut updates = h.audit.updates();
    updates.retain(|told| told.event.table_name == "DataAsset" && told.event.record_id == table);
    updates
}

/// The labels the table has.
async fn labels_of(h: &Harness, table: &str) -> TestResult<Vec<String>> {
    let labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "labelId" FROM "DataAssetLabel" WHERE "dataAssetId" = $1::uuid ORDER BY "labelId""#,
    )
    .bind(table)
    .fetch_all(&h.pool)
    .await?;
    Ok(labels.iter().map(Uuid::to_string).collect())
}

/// The table's feed: each item's event type and what it says.
async fn feed_of(h: &Harness, table: &str) -> TestResult<Vec<(String, String, Option<String>)>> {
    Ok(sqlx::query_as(
        r#"SELECT "dataAssetFeedEventType", "feedInfoInMarkdown", "moreInformationInMarkdown" FROM "DataAssetFeed" WHERE "dataAssetId" = $1::uuid ORDER BY "createdAt""#,
    )
    .bind(table)
    .fetch_all(&h.pool)
    .await?)
}

#[tokio::test]
async fn a_tables_freshness_column_is_one_of_its_columns() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store = store(&h).await?;
    let table = found_table(&h, (&store, "Warehouse"), "billing", "orders").await?;
    assert_eq!(
        refusal(
            h.update(
                "DataAsset",
                &table,
                json!({"freshnessColumn": "created_at"}),
                &admin()
            )
            .await
        ),
        "orders has no column \"created_at\"."
    );
    h.update(
        "DataAsset",
        &table,
        json!({"freshnessColumn": "updated_at"}),
        &admin(),
    )
    .await?;
    assert_eq!(
        h.row("DataAsset", &table).await?["freshnessColumn"],
        json!("updated_at")
    );
    Ok(())
}

#[tokio::test]
async fn a_table_found_takes_its_labels_and_owners_from_the_projects_rules() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store = store(&h).await?;
    let finance = label(&h, PROJECT, "Finance").await?;
    let pii = label(&h, PROJECT, "PII").await?;
    let foreign = label(&h, crate::support::OTHER_PROJECT, "Theirs").await?;
    // A label rule for the billing schema, naming a label of another project too; one for
    // tables whose name has "orders", by criteria; and one that never matches - read newest
    // first, as Node reads them.
    let billing_rule = new_id();
    h.exec(
        r#"INSERT INTO "DataAssetLabelRule" ("_id", "version", "projectId", "name", "isEnabled", "schemaRegexPattern", "createdAt") VALUES ($1::uuid, 1, $2::uuid, 'Billing', TRUE, '^billing$', '2026-01-03T00:00:00Z')"#,
        &[&billing_rule, PROJECT],
    )
    .await?;
    let orders_rule = new_id();
    h.exec(
        r#"INSERT INTO "DataAssetLabelRule" ("_id", "version", "projectId", "name", "isEnabled", "createdAt", "criteria") VALUES ($1::uuid, 1, $2::uuid, 'Orders', TRUE, '2026-01-02T00:00:00Z', '{"schemaVersion": 1, "filterCondition": "All", "filters": [{"field": "nameRegexPattern", "operator": "Contains", "value": "ORDERS"}]}'::jsonb)"#,
        &[&orders_rule, PROJECT],
    )
    .await?;
    let never_rule = new_id();
    h.exec(
        r#"INSERT INTO "DataAssetLabelRule" ("_id", "version", "projectId", "name", "isEnabled", "nameRegexPattern", "createdAt") VALUES ($1::uuid, 1, $2::uuid, 'Never', TRUE, '^nothing$', '2026-01-01T00:00:00Z')"#,
        &[&never_rule, PROJECT],
    )
    .await?;
    for (rule, label) in [
        (&billing_rule, &finance),
        (&billing_rule, &foreign),
        (&orders_rule, &pii),
        (&never_rule, &foreign),
    ] {
        h.exec(
            r#"INSERT INTO "DataAssetLabelRuleAddLabel" ("dataAssetLabelRuleId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
            &[rule, label],
        )
        .await?;
    }
    // An owner rule naming a member, someone who is not one, and a team; telling nobody.
    let (member, stranger, team) = (new_id(), new_id(), new_id());
    for (user, email) in [
        (&member, "member@example.com"),
        (&stranger, "stranger@example.com"),
    ] {
        h.exec(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1::uuid, 1, $2, $1)"#,
            &[user, email],
        )
        .await?;
    }
    h.exec(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Data', 'data')"#,
        &[&team, PROJECT],
    )
    .await?;
    h.exec(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3::uuid, TRUE)"#,
        &[PROJECT, &team, &member],
    )
    .await?;
    let owner_rule = new_id();
    h.exec(
        r#"INSERT INTO "DataAssetOwnerRule" ("_id", "version", "projectId", "name", "isEnabled", "notifyOwners", "databaseRegexPattern") VALUES ($1::uuid, 1, $2::uuid, 'Warehouse owners', TRUE, FALSE, 'ware')"#,
        &[&owner_rule, PROJECT],
    )
    .await?;
    for (column, join, id) in [
        ("userId", "DataAssetOwnerRuleUser", &member),
        ("userId", "DataAssetOwnerRuleUser", &stranger),
        ("teamId", "DataAssetOwnerRuleTeam", &team),
    ] {
        let sql = format!(
            r#"INSERT INTO "{join}" ("dataAssetOwnerRuleId", "{column}") VALUES ($1::uuid, $2::uuid)"#
        );
        h.exec(&sql, &[&owner_rule, id]).await?;
    }
    let table = found_table(&h, (&store, "Warehouse"), "billing", "orders").await?;
    let mut expected = vec![finance.clone(), pii.clone()];
    expected.sort();
    assert_eq!(labels_of(&h, &table).await?, expected);
    // The labels the rules attached are in the audit log, as OneUptime's own change of the table.
    let audited = updates_audited(&h, &table);
    let [told] = audited.as_slice() else {
        return Err(format!("not one entry: {audited:?}").into());
    };
    assert_eq!(told.event.actor_type, "System");
    assert_eq!(told.event.tenant_id.as_deref(), Some(PROJECT));
    assert_eq!(json!(told.before), json!({ "labels": [] }));
    let mut attached = vec![
        json!({ "_id": finance, "name": "Finance" }),
        json!({ "_id": pii, "name": "PII" }),
    ];
    attached.sort_by_key(|label| label["_id"].to_string());
    assert_eq!(json!(told.after), json!({ "labels": attached }));
    let owners: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "userId", "isOwnerNotified" FROM "DataAssetOwnerUser" WHERE "dataAssetId" = $1::uuid"#,
    )
    .bind(&table)
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(owners, vec![(Uuid::parse_str(&member)?, true)]);
    let teams: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "teamId" FROM "DataAssetOwnerTeam" WHERE "dataAssetId" = $1::uuid"#,
    )
    .bind(&table)
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(teams, vec![Uuid::parse_str(&team)?]);
    let feed = feed_of(&h, &table).await?;
    assert_eq!(feed.len(), 2, "{feed:?}");
    let link = format!(
        "[Table billing.orders](http://localhost/dashboard/{PROJECT}/data-observability/tables/{table})"
    );
    assert_eq!(feed[0].0, "LabelRuleExecuted");
    assert_eq!(
        feed[0].1,
        format!("🏷️ 2 label(s) were attached to {link} by label rules.")
    );
    assert_eq!(
        feed[0].2.as_deref(),
        Some("**Label rules that matched**: `Billing`, `Orders`")
    );
    assert_eq!(feed[1].0, "OwnerRuleExecuted");
    assert_eq!(
        feed[1].1,
        format!("👥 Owners were added to {link} by 1 owner rule.")
    );
    assert_eq!(
        feed[1].2.as_deref(),
        Some("**Owner rules that matched**: `Warehouse owners`")
    );
    // A table no rule matches takes nothing, and says nothing.
    let other = found_table(&h, (&store, "Lake"), "hr", "staff").await?;
    assert!(labels_of(&h, &other).await?.is_empty());
    assert!(feed_of(&h, &other).await?.is_empty());
    assert!(updates_audited(&h, &other).is_empty());
    Ok(())
}

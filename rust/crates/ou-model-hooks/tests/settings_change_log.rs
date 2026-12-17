//! What a master admin changes in the server settings, written to OneUptime
//! Health's change log by the `GlobalConfig` hooks run by `PgService` over a
//! real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`), as Node's
//! `InstanceChangeRecorder` wrote it: the names of the settings a save
//! changed and who saved them, never their values; nothing for a save that
//! changed nothing, or one the server made itself.

use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn table() -> Result<&'static PgTableDescriptor, String> {
    find_pg_table("GlobalConfig").ok_or_else(|| "no table GlobalConfig".to_string())
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn title_of(name: &str) -> Result<&'static str, String> {
    let column = table()?
        .find_column(name)
        .ok_or_else(|| format!("GlobalConfig has no column {name}"))?;
    Ok(column.title.unwrap_or(column.name))
}

/// A change log entry as read: its sentence, release, who, and metadata.
type ChangeRow = (String, Option<String>, Option<Uuid>, Option<Value>);

/// The change log's settings entries, oldest first.
async fn settings_changes(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    let rows: Vec<ChangeRow> = sqlx::query_as(
        r#"SELECT "summary", "appVersion", "actorUserId", "metadata" FROM "InstanceChangeEvent"
           WHERE "kind" = 'settings-changed' AND "deletedAt" IS NULL
           ORDER BY "occurredAt" ASC, "_id" ASC"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(summary, app_version, actor, metadata)| {
            json!({
                "summary": summary,
                "appVersion": app_version,
                "actorUserId": actor.map(|id| id.to_string()),
                "metadata": metadata,
            })
        })
        .collect())
}

#[tokio::test]
async fn a_master_admins_save_names_the_settings_it_changed_and_who_saved_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let admin_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO \"User\" (_id, version, name, email, slug, \"isMasterAdmin\") VALUES ($1, 1, 'Ada', $2, $3, true)",
    )
    .bind(admin_id)
    .bind(format!("ada-{}@example.com", admin_id.simple()))
    .bind(format!("ada-{}", admin_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query("DELETE FROM \"GlobalConfig\"")
        .execute(&pool)
        .await?;

    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_app_version("18.8.0-settings");
    register_model_hooks(&mut hooks, &deps)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let tbl = table()?;
    let root = InteractionProps::root();
    let admin = InteractionProps::master_admin(Some(admin_id.to_string()));

    let created = service
        .create(
            tbl,
            row(json!({ "disableSignup": false, "metaWhatsAppBusinessAccountId": "Old name" })),
            &root,
            vec![],
        )
        .await?;
    let id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("no _id")?,
    )?;

    // A form sends every field it shows: only the one whose value changed is named.
    service
        .update_by(
            tbl,
            UpdateBy::by_id(
                id,
                row(json!({ "disableSignup": true, "metaWhatsAppBusinessAccountId": "Old name" })),
                admin.clone(),
            ),
        )
        .await?;
    let logged = settings_changes(&pool).await?;
    assert_eq!(
        logged,
        vec![json!({
            "summary": "Server settings saved: disableSignup.",
            "appVersion": "18.8.0-settings",
            "actorUserId": admin_id.to_string(),
            "metadata": { "fields": [{ "name": "disableSignup", "title": title_of("disableSignup")? }] },
        })]
    );

    // The same save again changed nothing, and the server's own save has no person.
    service
        .update_by(
            tbl,
            UpdateBy::by_id(
                id,
                row(json!({ "disableSignup": true, "metaWhatsAppBusinessAccountId": "Old name" })),
                admin.clone(),
            ),
        )
        .await?;
    service
        .update_by(
            tbl,
            UpdateBy::by_id(
                id,
                row(json!({ "metaWhatsAppBusinessAccountId": "Set by the server" })),
                root,
            ),
        )
        .await?;
    assert_eq!(settings_changes(&pool).await?.len(), 1);

    // The master API key acting as a master admin is named as the credential.
    let mut by_key = admin.clone();
    by_key.api_key_name = Some("Terraform".to_string());
    service
        .update_by(
            tbl,
            UpdateBy::by_id(
                id,
                row(json!({ "metaWhatsAppBusinessAccountId": "Acme Alerts", "disableSignup": false })),
                by_key,
            ),
        )
        .await?;
    let logged = settings_changes(&pool).await?;
    assert_eq!(logged.len(), 2, "{logged:?}");
    assert_eq!(
        logged[1]["summary"],
        "Server settings saved: disableSignup, metaWhatsAppBusinessAccountId."
    );
    assert_eq!(logged[1]["metadata"]["credential"], "Terraform");
    assert_eq!(
        logged[1]["metadata"]["fields"],
        json!([
            { "name": "disableSignup", "title": title_of("disableSignup")? },
            { "name": "metaWhatsAppBusinessAccountId", "title": title_of("metaWhatsAppBusinessAccountId")? },
        ])
    );
    // Never a value.
    assert!(!logged[1].to_string().contains("Acme Alerts"));
    Ok(())
}

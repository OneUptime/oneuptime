//! Connections to AI services on PostgreSQL (#17531): what is kept of one is what its form sent
//! last, and nothing its reads found of another account.

use ou_ai::store::memory::InMemoryProject;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::common::{Stores, TestResult, OTHER_PROJECT, OTHER_USER, PROJECT, USER};
use crate::hooks::{member, object, registry, service, table};

const TABLE: &str = "LlmObservabilityConnection";
const GROUP: &str = "99999999-2222-4333-8444-555555555555";
const ANOTHER_KEY: &str = "sk-admin-abcdefghij0123456789";
const READ_AT: &str = "2026-12-01T10:00:00.000Z";

/// The service with a project in it, and somebody who may connect its AI services.
async fn started() -> Result<Option<(Stores, InteractionProps)>, Box<dyn std::error::Error>> {
    let Some(stores) = Stores::postgres_with(registry()?).await? else {
        return Ok(None);
    };
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    Ok(Some((stores, member(USER, &["ProjectAdmin"]))))
}

/// A form's settings, and its credentials as it sends them: text.
fn form(config: &Value, secrets: &Value) -> Value {
    json!({ "config": config, "secrets": secrets.to_string() })
}

async fn connect(
    service: &PgService,
    admin: &InteractionProps,
    data: Value,
) -> Result<PgRow, DbError> {
    let mut row = object(data);
    row.insert("projectId".to_string(), json!(PROJECT));
    let table = table(TABLE).map_err(DbError::Database)?;
    let created = service.create(table, row, admin, Vec::new()).await?;
    Ok(created.record)
}

async fn save(
    service: &PgService,
    admin: &InteractionProps,
    id: Uuid,
    data: Value,
) -> Result<(), DbError> {
    let table = table(TABLE).map_err(DbError::Database)?;
    service
        .update_one_by_id(table, id, object(data), None, admin)
        .await?;
    Ok(())
}

/// The connection as OneUptime reads it, its credentials decrypted.
async fn kept(service: &PgService, id: Uuid) -> Result<Value, Box<dyn std::error::Error>> {
    let row = service
        .find_one_by_id(table(TABLE)?, id, None, &InteractionProps::root())
        .await?;
    let mut row = Value::Object(row.ok_or("no connection")?);
    let secrets = row["secrets"].as_str().unwrap_or_default();
    row["secrets"] = serde_json::from_str(secrets)?;
    Ok(row)
}

fn id_of(row: &PgRow) -> Result<Uuid, DbError> {
    ou_db_pg::extract_uuid(row.get("_id").unwrap_or(&Value::Null))
}

#[tokio::test]
async fn what_is_emptied_in_the_form_of_an_ai_connection_is_gone() -> TestResult {
    let (stores, admin) = ou_testkit::or_skip!(started().await?);
    let service = service(&stores)?;
    let app = json!({
        "tenantId": "contoso.onmicrosoft.com",
        "clientId": "11111111-2222-4333-8444-555555555555",
    });
    let mut one_group = app.clone();
    one_group["groupId"] = json!(GROUP);
    one_group["cloud"] = json!("public");
    let secrets = json!({ "clientSecret": "a made-up secret" });
    let mut data = form(&one_group, &secrets);
    data["provider"] = json!("microsoft-365-copilot");
    let made = connect(service, &admin, data).await?;
    let id = id_of(&made)?;
    let saved = kept(service, id).await?;
    assert_eq!(saved["name"], "Microsoft 365 Copilot");
    assert_eq!(saved["config"], one_group);
    assert_eq!(saved["secrets"], secrets);

    // Everybody's again, and a credential its form cannot show is kept.
    save(
        service,
        &admin,
        id,
        form(&app, &json!({ "clientSecret": "" })),
    )
    .await?;
    let saved = kept(service, id).await?;
    let mut everybody = app;
    everybody["cloud"] = json!("public");
    assert_eq!(saved["config"], everybody);
    assert_eq!(saved["secrets"], secrets);
    Ok(())
}

/// Nobody typed the name, so it is numbered where it is taken, and not refused.
#[tokio::test]
async fn an_ai_connection_without_a_name_is_called_after_its_service() -> TestResult {
    let (stores, admin) = ou_testkit::or_skip!(started().await?);
    sqlx::query(r#"UPDATE "Project" SET "requireUniqueNames" = true"#)
        .execute(stores.pool().ok_or("no pool")?)
        .await?;
    let secrets = json!({ "adminKey": "sk-admin-0123456789abcdefghij" });
    let mut data = form(&json!({}), &secrets);
    data["provider"] = json!("openai");
    for name in ["OpenAI", "OpenAI 2"] {
        let made = connect(service(&stores)?, &admin, data.clone()).await?;
        assert_eq!(made.get("name"), Some(&json!(name)));
    }
    Ok(())
}

/// The next read of another account starts over; a new name alone starts nothing over.
#[tokio::test]
async fn another_account_keeps_nothing_the_reads_found_of_the_last() -> TestResult {
    let (stores, admin) = ou_testkit::or_skip!(started().await?);
    let service = service(&stores)?;
    let secrets = json!({ "adminKey": "sk-admin-0123456789abcdefghij" });
    let mut data = form(&json!({}), &secrets);
    data["provider"] = json!("openai");
    let id = id_of(&connect(service, &admin, data).await?)?;
    let found = json!({
        "pullState": { "readTo": "2026-12-01" },
        "lastPullResult": { "days": 7 },
        "lastPulledAt": READ_AT,
        "lastSuccessfulPullAt": READ_AT,
        "nextPullAt": READ_AT,
        "lastError": "The key was refused.",
    });
    save(service, &InteractionProps::root(), id, found.clone()).await?;

    let mut renamed = form(&json!({}), &json!({ "adminKey": "" }));
    renamed["name"] = json!("Research");
    save(service, &admin, id, renamed).await?;
    let saved = kept(service, id).await?;
    assert_eq!(saved["name"], "Research");
    assert_eq!(saved["pullState"], found["pullState"]);
    assert_eq!(saved["lastPullResult"], found["lastPullResult"]);
    assert!(saved["lastPulledAt"].is_string(), "{saved}");
    assert!(saved["lastSuccessfulPullAt"].is_string(), "{saved}");
    // It is read again at once all the same.
    assert_eq!(saved["nextPullAt"], Value::Null);
    assert_eq!(saved["lastError"], Value::Null);

    let another = form(&json!({}), &json!({ "adminKey": ANOTHER_KEY }));
    save(service, &admin, id, another).await?;
    let saved = kept(service, id).await?;
    assert_eq!(saved["secrets"], json!({ "adminKey": ANOTHER_KEY }));
    for column in [
        "pullState",
        "lastPullResult",
        "lastPulledAt",
        "lastSuccessfulPullAt",
    ] {
        assert_eq!(saved[column], Value::Null, "{column}");
    }
    Ok(())
}

#[tokio::test]
async fn an_ai_connection_that_cannot_work_is_refused() -> TestResult {
    let (stores, admin) = ou_testkit::or_skip!(started().await?);
    let service = service(&stores)?;
    let secrets = json!({ "adminKey": "sk-admin-0123456789abcdefghij" });
    let new = |provider: &str, config: Value, secrets: &Value| {
        let mut data = form(&config, secrets);
        data["provider"] = json!(provider);
        data
    };
    for (data, refusal) in [
        (
            new("mistral", json!({}), &secrets),
            "Provider must be one of the AI providers and AI tools OneUptime can connect to.",
        ),
        (
            new("openai", json!({}), &json!({})),
            "Admin key is required for OpenAI.",
        ),
        (
            new(
                "openai",
                json!({ "baseUrl": "https://api.example.com" }),
                &secrets,
            ),
            "Settings contains an unknown setting \"baseUrl\" for OpenAI.",
        ),
    ] {
        let refused = connect(service, &admin, data).await;
        assert_eq!(refused.err(), Some(DbError::BadData(refusal.to_string())));
    }

    let made = connect(service, &admin, new("openai", json!({}), &secrets)).await?;
    let id = id_of(&made)?;
    let before = kept(service, id).await?;
    for (data, refusal) in [
        (
            json!({ "provider": "anthropic" }),
            "The provider of a connection cannot be changed. Create a new connection instead.",
        ),
        (
            json!({ "secrets": r#"{"adminKey":null}"# }),
            "Admin key is required for OpenAI.",
        ),
        (
            json!({ "conversationReaders": "nobody" }),
            "Who can read conversations must be 'admins' or 'everyone'.",
        ),
    ] {
        let refused = save(service, &InteractionProps::root(), id, data).await;
        assert_eq!(refused.err(), Some(DbError::BadData(refusal.to_string())));
    }
    // Whom it is not shown to is not told what is wrong either.
    let mut stranger = member(OTHER_USER, &["ProjectAdmin"]);
    let access = stranger
        .user_tenant_access_permission
        .remove(&PROJECT.to_string())
        .ok_or("no access")?;
    let elsewhere = OTHER_PROJECT.to_string();
    stranger
        .user_tenant_access_permission
        .insert(elsewhere.clone(), access);
    stranger.tenant_id = Some(elsewhere);
    let wrong = json!({ "config": { "baseUrl": "https://api.example.com" } });
    save(service, &stranger, id, wrong).await?;
    let after = kept(service, id).await?;
    for column in ["config", "secrets", "conversationReaders", "provider"] {
        assert_eq!(after[column], before[column], "{column}");
    }
    Ok(())
}

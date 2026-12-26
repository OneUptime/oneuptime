//! Which account a project's texts and calls go out through: one of its own, with any provider,
//! or else the server's. What sends asks the same function as the pages that say so.

use ou_notifications::project_telephony::own_telephony;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::router_support::BoxError;

const SECRET: &str = concat!("project-", "telephony-pg-secret");
const PREVIOUS: &str = concat!("project-", "telephony-pg-secret-before");

fn encrypted(secret: &str) -> String {
    ou_crypto::encrypt(secret, SECRET)
}

/// Saves an account of the project with these columns.
async fn save(pool: &PgPool, project: Uuid, columns: &Value) -> Result<(), BoxError> {
    let slug = Uuid::new_v4();
    let mut row = json!({ "version": 1, "projectId": project, "name": slug, "slug": slug });
    for (column, value) in columns.as_object().ok_or("the columns")? {
        row[column] = value.clone();
    }
    let names: Vec<String> = row
        .as_object()
        .ok_or("the row")?
        .keys()
        .map(|column| format!(r#""{column}""#))
        .collect();
    let names = names.join(", ");
    let insert = format!(
        r#"INSERT INTO "ProjectCallSMSConfig" ({names})
           SELECT {names} FROM jsonb_populate_record(NULL::"ProjectCallSMSConfig", $1)"#
    );
    sqlx::query(AssertSqlSafe(insert))
        .bind(row)
        .execute(pool)
        .await?;
    Ok(())
}

async fn project(pool: &PgPool) -> Result<Uuid, BoxError> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project)
    .bind(project.to_string())
    .execute(pool)
    .await?;
    Ok(project)
}

/// Whether the project's texts, and its calls, go out through an account of its own.
async fn sends(pool: &PgPool, project: Uuid) -> Result<[bool; 2], sqlx::Error> {
    let own = |is_call| own_telephony(pool, project, is_call, SECRET, Some(PREVIOUS));
    Ok([own(false).await?.is_some(), own(true).await?.is_some()])
}

#[tokio::test]
async fn a_project_sends_through_an_account_of_its_own_with_any_provider() -> Result<(), BoxError> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    assert_eq!(sends(&pool, project(&pool).await?).await?, [false, false]);

    let telnyx_key = encrypted(&json!({ "apiKey": "a-key" }).to_string());
    let telnyx = |settings: Value| {
        json!({
            "providerType": "Telnyx", "providerConfig": settings, "providerSecrets": telnyx_key,
            "isProjectDefault": true,
        })
    };
    let twilio = |used_for: &str, token: &str| {
        json!({
            "providerType": "Twilio", "usedFor": used_for, "isProjectDefault": true,
            "twilioAccountSID": "AC1", "twilioAuthToken": token,
            "twilioPrimaryPhoneNumber": "+14155550100", "twilioSmsPhoneNumbers": "+14155550101",
        })
    };
    let token = encrypted("a-token");
    let from_and_application =
        json!({ "fromNumber": "+14155550100", "texmlApplicationId": "app-1" });
    let used_as = |mut account: Value, uses: &str, default: &str| {
        account["usedFor"] = json!(uses);
        account["isProjectDefault"] = json!(false);
        account[default] = json!(true);
        account
    };
    let cases = [
        ("Twilio", twilio("Calls and SMS", &token), [true, true]),
        ("SMS alone", twilio("SMS only", &token), [true, false]),
        ("calls alone", twilio("Calls only", &token), [false, true]),
        (
            "read with the secret before",
            twilio("Calls and SMS", &ou_crypto::encrypt("a-token", PREVIOUS)),
            [true, true],
        ),
        (
            "read with neither secret",
            twilio("Calls and SMS", &ou_crypto::encrypt("a-token", "another")),
            [false, false],
        ),
        ("Telnyx", telnyx(from_and_application.clone()), [true, true]),
        (
            "without what calls need",
            telnyx(json!({ "fromNumber": "+14155550100" })),
            [true, false],
        ),
        (
            "the default for calls alone",
            used_as(
                telnyx(from_and_application.clone()),
                "Calls and SMS",
                "isProjectDefaultForCalls",
            ),
            [false, true],
        ),
        (
            "the default for texts, used for calls",
            used_as(
                telnyx(from_and_application.clone()),
                "Calls only",
                "isProjectDefaultForSms",
            ),
            [false, false],
        ),
        (
            "a provider that makes no calls",
            json!({
                "providerType": "Amazon SNS", "isProjectDefault": true,
                "providerConfig": { "region": "us-east-1", "accessKeyId": "AKIA1" },
                "providerSecrets": encrypted(&json!({ "secretAccessKey": "a-key" }).to_string()),
            }),
            [true, false],
        ),
        (
            "a gateway of its own",
            json!({
                "providerType": "Gateway", "isProjectDefault": true,
                "providerConfig": { "url": "https://sms.example.com/send" },
            }),
            [true, true],
        ),
        (
            "a gateway without an address",
            json!({ "providerType": "Gateway", "isProjectDefault": true, "providerConfig": {} }),
            [false, false],
        ),
        (
            "no default",
            json!({
                "providerType": "Gateway",
                "providerConfig": { "url": "https://sms.example.com/send" },
            }),
            [false, false],
        ),
    ];
    for (case, columns, goes_out) in cases {
        let project = project(&pool).await?;
        save(&pool, project, &columns).await?;
        assert_eq!(sends(&pool, project).await?, goes_out, "{case}");
    }
    Ok(())
}

#[tokio::test]
async fn the_default_of_a_channel_comes_before_the_one_of_both() -> Result<(), BoxError> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = project(&pool).await?;
    let failing = json!({ "failingSince": "2026-12-20T09:00:00.000Z" });
    let gateway = |of_channel: &str, health: Value| {
        json!({
            "providerType": "Gateway", of_channel: true, "sendingHealth": health,
            "providerConfig": { "url": "https://sms.example.com/send" },
        })
    };
    save(&pool, project, &gateway("isProjectDefault", json!({}))).await?;
    let of_sms = gateway("isProjectDefaultForSms", json!({ "sms": failing }));
    save(&pool, project, &of_sms).await?;

    let own = |is_call| own_telephony(&pool, project, is_call, SECRET, None);
    let texts = own(false).await?.ok_or("the account for texts")?;
    let calls = own(true).await?.ok_or("the account for calls")?;
    assert_ne!(texts.config.id, calls.config.id);
    assert!(texts.is_failing(false));
    assert!(!calls.is_failing(true));

    // Nobody is told that there is none while that cannot be read.
    pool.close().await;
    assert!(own_telephony(&pool, project, true, SECRET, None)
        .await
        .is_err());
    Ok(())
}

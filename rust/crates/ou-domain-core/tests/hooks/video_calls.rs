//! A project's video call connections (#17037), as the Dashboard, the API and Terraform save them:
//! one that saves is one a call can be started with. `ou-notifications` compares its checks with
//! Node's for many more settings.

use crate::api::{id_of, ok, Api, Res};
use ou_domain_core::cloud_connections::register_connection_and_credential_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult = Res<()>;

const PATH: &str = "video-call-connection";
const TABLE: &str = "VideoCallConnection";

async fn started() -> Res<Option<Api>> {
    Api::start(register_connection_and_credential_hooks).await
}

fn zoom() -> Value {
    json!({
        "name": "Zoom",
        "provider": "Zoom",
        "config": { "accountId": "acct", "clientId": "client", "hostEmail": "incidents@example.com" },
        "secrets": r#"{"clientSecret":"secret"}"#,
    })
}

fn changed(mut settings: Value, change: impl FnOnce(&mut Value)) -> Value {
    change(&mut settings);
    settings
}

#[tokio::test]
async fn settings_no_call_can_be_started_with_are_refused_with_what_is_wrong() -> TestResult {
    let api = or_skip!(started().await?);
    let guid = Uuid::new_v4();
    let teams = json!({
        "name": "Teams",
        "provider": "MicrosoftTeams",
        "config": { "tenantId": "not a tenant", "clientId": guid, "organizerUserId": guid },
        "secrets": r#"{"clientSecret":"secret"}"#,
    });
    let meet = json!({
        "name": "Meet",
        "provider": "GoogleMeet",
        "config": { "impersonatedUserEmail": "incidents@example.com" },
        "secrets": r#"{"serviceAccountJson":"{}"}"#,
    });
    let link = json!({
        "name": "Bridge",
        "provider": "CustomLink",
        "config": { "joinUrl": "http://meet.example.com/x" },
    });
    let provider = "Provider must be one of Zoom, Google Meet, Microsoft Teams or Meeting link.";
    api.refuses_creates(PATH, &[
        (
            changed(zoom(), |zoom| zoom["secrets"] = json!("{}")),
            "Client secret is required for Zoom.",
        ),
        (
            changed(zoom(), |zoom| zoom["config"]["hostEmail"] = json!("ops")),
            "Meeting host must be the email address of a Zoom user, such as incidents@example.com.",
        ),
        (
            changed(zoom(), |zoom| zoom["config"]["color"] = json!("red")),
            "Configuration contains an unknown setting \"color\" for Zoom.",
        ),
        (
            teams,
            "Directory (tenant) ID must be a GUID, such as 00000000-0000-0000-0000-000000000000.",
        ),
        (
            meet,
            "Service account JSON key must contain client_email and private_key. Paste the whole key file you downloaded from Google Cloud.",
        ),
        (link, "Meeting link must be an https link."),
        (changed(zoom(), |zoom| zoom["provider"] = json!("Webex")), provider),
        (changed(zoom(), |zoom| zoom["provider"] = json!("SlackHuddle")), provider),
    ])
    .await?;
    let saved: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "VideoCallConnection""#)
        .fetch_one(&api.pool)
        .await?;
    assert_eq!(saved, 0);
    Ok(())
}

#[tokio::test]
async fn a_change_is_held_to_the_same_checks() -> TestResult {
    let api = or_skip!(started().await?);
    let id = id_of(&ok(api.create(PATH, zoom()).await?));
    let before = api.saved(TABLE, &id).await?;
    let whole = zoom()["config"].clone();
    api.refuses_updates(PATH, &id, &[
        (
            json!({ "config": changed(whole.clone(), |config| config["hostEmail"] = json!("ops")) }),
            "Meeting host must be the email address of a Zoom user, such as incidents@example.com.",
        ),
        (
            json!({ "config": { "hostEmail": "calls@example.com" } }),
            "Account ID is required for Zoom.",
        ),
        (
            json!({ "secrets": r#"{"clientSecret":null}"# }),
            "Client secret is required for Zoom.",
        ),
        (
            json!({ "secrets": r#"{"token":"t"}"# }),
            "Credentials contains an unknown setting \"token\" for Zoom.",
        ),
        (
            json!({ "config": whole, "secrets": "secret" }),
            "Credentials must be a JSON object.",
        ),
    ])
    .await?;
    assert_eq!(api.saved(TABLE, &id).await?, before);

    // A password field nobody touched keeps the stored secret, a new one leaves the settings.
    let host =
        json!({ "accountId": "acct", "clientId": "client", "hostEmail": "calls@example.com" });
    for (change, config, secrets) in [
        (json!({ "config": host }), &host, "secret"),
        (
            json!({ "secrets": r#"{"clientSecret":""}"# }),
            &host,
            "secret",
        ),
        (
            json!({ "secrets": r#"{"clientSecret":"new"}"# }),
            &host,
            "new",
        ),
    ] {
        ok(api.update(PATH, &id, change.clone()).await?);
        let saved = api.saved(TABLE, &id).await?;
        assert_eq!(&saved["config"], config, "{change}");
        assert_eq!(
            saved["secrets"],
            json!({ "clientSecret": secrets }).to_string(),
            "{change}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_connection_says_how_it_signs_in() -> TestResult {
    let api = or_skip!(started().await?);
    let keys = id_of(&ok(api.create(PATH, zoom()).await?));
    let link = json!({
        "name": "Bridge",
        "provider": "CustomLink",
        "config": { "joinUrl": "https://meet.example.com/war-room" },
    });
    let link = id_of(&ok(api.create(PATH, link).await?));
    api.refuses_creates(PATH, &[
        (
            changed(zoom(), |zoom| {
                zoom["name"] = json!("Another");
                zoom["authMethod"] = json!("OAuth");
            }),
            "A connection made by signing in is created by signing in: use Connect on Zoom in Project Settings > Workspace > Video Calls.",
        ),
        (
            changed(zoom(), |zoom| {
                zoom["name"] = json!("Another");
                zoom["authMethod"] = json!("Password");
            }),
            "Auth method must be AppCredentials. A connection made by signing in is created by signing in.",
        ),
    ])
    .await?;

    // What a sign-in left: its credentials are the server's, who joins without asking is not.
    let signed_in = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection" ("_id", "version", "projectId", "name", "provider", "authMethod", "config")
           VALUES ($1::uuid, 1, $2, 'Meet', 'GoogleMeet', 'OAuth', '{}')"#,
    )
    .bind(&signed_in)
    .bind(api.project)
    .execute(&api.pool)
    .await?;
    api.refuses_updates(PATH, &signed_in, &[
        (
            json!({ "secrets": r#"{"refreshToken":"mine"}"# }),
            "The credentials of a connection made by signing in are kept by OneUptime. To sign in again, reconnect Google Meet in Project Settings > Workspace > Video Calls.",
        ),
        (
            json!({ "config": { "impersonatedUserEmail": "incidents@example.com" } }),
            "Configuration contains an unknown setting \"impersonatedUserEmail\" for Google Meet.",
        ),
    ])
    .await?;
    let change = json!({ "config": { "accessType": "OPEN" } });
    ok(api.update(PATH, &signed_in, change).await?);

    let said = || async {
        let mut said = Vec::new();
        for id in [&keys, &link, &signed_in] {
            said.push(api.saved(TABLE, id).await?["authMethod"].clone());
        }
        Res::Ok(json!(said))
    };
    let expected = json!(["AppCredentials", null, "OAuth"]);
    assert_eq!(said().await?, expected);

    // Connections of before say it too, once the database is migrated.
    sqlx::query(
        r#"UPDATE "VideoCallConnection" SET "authMethod" = NULL WHERE "authMethod" <> 'OAuth'"#,
    )
    .execute(&api.pool)
    .await?;
    let migration = include_str!(
        "../../../ou-db-pg/migrations/1809357500000-VideoCallConnectionsSayHowTheySignIn.sql"
    );
    for _ in 0..2 {
        sqlx::raw_sql(migration).execute(&api.pool).await?;
        assert_eq!(said().await?, expected);
    }
    Ok(())
}

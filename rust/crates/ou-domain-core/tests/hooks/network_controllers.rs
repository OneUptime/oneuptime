//! What is saved of a connection to Cisco Meraki (#17518): an organization once in a project, and
//! only settings and a key that can work.

use crate::api::{id_of, ok, Api, Res};
use ou_domain_core::cloud_connections::register_connection_and_credential_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult = Res<()>;

const PATH: &str = "network-controller-connection";
const TABLE: &str = "NetworkControllerConnection";

async fn started() -> Res<Option<Api>> {
    Api::start(register_connection_and_credential_hooks).await
}

fn connection(name: &str, organization: Value) -> Value {
    json!({
        "name": name,
        "provider": "meraki",
        "config": { "organizationId": organization, "organizationName": "Acme" },
        "secrets": r#"{"apiKey":"a-meraki-dashboard-api-key"}"#,
    })
}

#[tokio::test]
async fn an_organization_that_is_connected_is_refused() -> TestResult {
    let api = or_skip!(started().await?);
    // Another project has the organization: that is no business of this one.
    let elsewhere = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Other', 'other')"#,
    )
    .bind(elsewhere)
    .execute(&api.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkControllerConnection" ("version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled")
           VALUES (1, $1, 'Theirs', 'meraki', '{"organizationId":"549236"}', '{}', true)"#,
    )
    .bind(elsewhere)
    .execute(&api.pool)
    .await?;

    let first = ok(api
        .create(PATH, connection("Head office", json!("549236")))
        .await?);
    let sentence =
        "This Meraki organization is connected already, as \"Head office\". Edit that connection instead.";
    let again = [json!("549236"), json!(" 549236 "), json!(549_236)]
        .map(|organization| (connection("Again", organization), sentence));
    api.refuses_creates(PATH, &again).await?;
    ok(api
        .create(PATH, connection("Warehouse", json!("549237")))
        .await?);

    ok(api.delete(PATH, &id_of(&first)).await?);
    ok(api
        .create(PATH, connection("Connected again", json!("549236")))
        .await?);
    Ok(())
}

/// Every connection of `RustNetworkControllerSettingsGuard` in `packages/Common`, sent as an API
/// client sends it: what the Dashboard's own code says of it.
#[tokio::test]
async fn a_meraki_connection_is_saved_with_what_can_work_or_refused_with_what_to_enter(
) -> TestResult {
    let api = or_skip!(started().await?);
    let recorded = include_str!("../fixtures/network_controller_settings.json");
    let connections: Vec<Value> = serde_json::from_str(recorded)?;
    assert!(connections.len() > 25, "{} connections", connections.len());
    for connection in &connections {
        let sent = json!({
            "config": connection["config"],
            "secrets": connection["secrets"].to_string(),
        });
        if let Some(refusal) = connection["refusal"].as_str() {
            api.refuses_creates(PATH, &[(sent, refusal)]).await?;
            continue;
        }
        let id = id_of(&ok(api.create(PATH, sent).await?));
        let row = api.saved(TABLE, &id).await?;
        let secrets: Value = serde_json::from_str(row["secrets"].as_str().unwrap_or(""))?;
        assert_eq!(
            json!({ "name": row["name"], "config": row["config"], "secrets": secrets }),
            connection["saved"],
            "{connection}"
        );
        // A project connects an organization once.
        ok(api.delete(PATH, &id).await?);
    }
    Ok(())
}

#[tokio::test]
async fn a_saved_connection_keeps_its_organization_and_its_region() -> TestResult {
    let api = or_skip!(started().await?);
    let mut canada = connection("Head office", json!("549236"));
    canada["config"]["region"] = json!("canada");
    let id = id_of(&ok(api.create(PATH, canada).await?));
    let change =
        json!({ "config": { "readIntervalInMinutes": "60", "organizationName": "Acme North" } });
    ok(api.update(PATH, &id, change).await?);
    let saved = json!({
        "region": "canada",
        "organizationId": "549236",
        "organizationName": "Acme North",
        "readIntervalInMinutes": 60,
    });
    assert_eq!(api.saved(TABLE, &id).await?["config"], saved);

    let settings = |config: Value| json!({ "config": config });
    api.refuses_updates(
        PATH,
        &id,
        &[
            (
                settings(json!({ "organizationId": "549237" })),
                "A connection reads one Meraki organization. To read another one, connect it as well.",
            ),
            (
                settings(json!({ "region": "global" })),
                "A connection's dashboard region cannot be changed. Connect the organization again from its own region.",
            ),
            (
                settings(json!({ "readIntervalInMinutes": 7 })),
                "Read every must be one of 5, 10, 15, 30, 60 minutes.",
            ),
            (
                settings(json!({ "readInterval": 5 })),
                "Settings has no \"readInterval\": a Meraki connection takes region, organizationId, organizationName and readIntervalInMinutes.",
            ),
            (
                json!({ "secrets": r#"{"apikey":"another-meraki-api-key"}"# }),
                "Credentials has no \"apikey\": a Meraki connection takes apiKey.",
            ),
            (
                json!({ "secrets": r#"{"apiKey":"too-short"}"# }),
                "This is not a Meraki dashboard API key: a key is 40 letters and digits, with no spaces. Copy it again from the Meraki dashboard.",
            ),
        ],
    )
    .await?;
    let row = api.saved(TABLE, &id).await?;
    assert_eq!(row["config"], saved);

    // An empty key keeps the one there is.
    for (sent, kept) in [
        (r#"{"apiKey":""}"#, "a-meraki-dashboard-api-key"),
        (
            r#"{"apiKey":" another-meraki-api-key "}"#,
            "another-meraki-api-key",
        ),
    ] {
        ok(api.update(PATH, &id, json!({ "secrets": sent })).await?);
        let row = api.saved(TABLE, &id).await?;
        let secrets: Value = serde_json::from_str(row["secrets"].as_str().unwrap_or(""))?;
        assert_eq!(secrets, json!({ "apiKey": kept }), "{sent}");
    }
    Ok(())
}

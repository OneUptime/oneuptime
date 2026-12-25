//! What is saved of a connection to a device management service: a tenant once in a project
//! (#17191), and only settings and credentials that can work, as the service writes them
//! (#17489). And what a connection of any kind is called that nobody gave a name.

use crate::api::{id_of, message_of, ok, Api, Res};
use ou_domain_core::cloud_parity::register_connection_and_credential_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult = Res<()>;

const PATH: &str = "device-management-connection";
const TABLE: &str = "DeviceManagementConnection";
const GUID: &str = "0192f1a0-0000-7000-8000-0000000000c1";

async fn started() -> Res<Option<Api>> {
    Api::start(register_connection_and_credential_hooks).await
}

/// A connection of `provider`'s tenant at `tenant`, with all else its service takes.
fn connection(provider: &str, name: &str, tenant: &str) -> Value {
    let (config, secrets) = match provider {
        "esper" => (json!({}), json!({ "apiKey": "an-esper-api-key" })),
        "intune" => (
            json!({ "clientId": GUID }),
            json!({ "clientSecret": "an-intune-client-secret" }),
        ),
        "workspaceone" => (
            json!({ "clientId": "a-client-id" }),
            json!({ "clientSecret": "a-client-secret" }),
        ),
        _ => (
            json!({ "clientId": "a-client-id", "username": "reader" }),
            json!({ "clientSecret": "a-client-secret", "password": "a-password" }),
        ),
    };
    let mut config = config;
    config["tenant"] = json!(tenant);
    json!({
        "name": name,
        "provider": provider,
        "config": config,
        "secrets": secrets.to_string(),
    })
}

/// The same tenant of each service in other spellings, one that is another, and what a second
/// connection is told.
const TENANTS: [(&str, &str, &[&str], &str, &str); 4] = [
    (
        "esper",
        "acme",
        &[
            "ACME",
            "acme.esper.cloud",
            "https://Acme.esper.cloud/devices",
        ],
        "acme-labs",
        "This Esper tenant",
    ),
    (
        "intune",
        "contoso.onmicrosoft.com",
        &["Contoso.OnMicrosoft.com", " contoso.onmicrosoft.com. "],
        "fabrikam.onmicrosoft.com",
        "This Intune tenant",
    ),
    (
        "workspaceone",
        "https://as1234.awmdm.com",
        &[
            "AS1234.awmdm.com",
            "https://cn1234.awmdm.com/AirWatch",
            "as1234.awmdm.com:443",
        ],
        "as5678.awmdm.com",
        "This Workspace ONE server",
    ),
    (
        "soti",
        "acme.mobicontrolcloud.com",
        &[
            "https://ACME.mobicontrolcloud.com/MobiControl",
            "acme.mobicontrolcloud.com/",
        ],
        "acme.mobicontrolcloud.com:8443",
        "This MobiControl server",
    ),
];

#[tokio::test]
async fn a_tenant_that_is_connected_is_refused_however_it_is_written() -> TestResult {
    let api = or_skip!(started().await?);
    for (provider, tenant, spellings, another, what) in TENANTS {
        let first = format!("Head office ({provider})");
        ok(api
            .create(PATH, connection(provider, &first, tenant))
            .await?);
        let sentence =
            format!("{what} is connected already, as \"{first}\". Edit that connection instead.");
        let again: Vec<(Value, &str)> = [tenant]
            .iter()
            .chain(spellings)
            .map(|written| {
                let name = format!("Again, as {written}");
                (connection(provider, &name, written), sentence.as_str())
            })
            .collect();
        api.refuses_creates(PATH, &again).await?;
        let other = format!("Another tenant of {provider}");
        ok(api
            .create(PATH, connection(provider, &other, another))
            .await?);
    }
    Ok(())
}

/// A tenant's name says which it is only within its cloud.
#[tokio::test]
async fn a_tenant_of_the_same_name_in_another_cloud_is_another_tenant() -> TestResult {
    let api = or_skip!(started().await?);
    let in_cloud = |name: &str, cloud: &str| {
        let mut connection = connection("intune", name, "contoso.onmicrosoft.com");
        connection["config"]["cloud"] = json!(cloud);
        connection
    };
    let worldwide = connection("intune", "Worldwide", "contoso.onmicrosoft.com");
    ok(api.create(PATH, worldwide).await?);
    ok(api.create(PATH, in_cloud("GCC High", "usgov")).await?);
    let refusal = |name: &str| {
        format!(
            "This Intune tenant is connected already, as \"{name}\". Edit that connection instead."
        )
    };
    let (worldwide, gcc_high) = (refusal("Worldwide"), refusal("GCC High"));
    api.refuses_creates(
        PATH,
        &[
            (in_cloud("Worldwide again", "public"), &worldwide),
            (in_cloud("GCC High again", "usgov"), &gcc_high),
        ],
    )
    .await
}

#[tokio::test]
async fn another_project_and_a_project_that_deleted_its_connection_may_connect_the_tenant(
) -> TestResult {
    let api = or_skip!(started().await?);
    // Another project has the tenant: that is no business of this one.
    let elsewhere = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Other', 'other')"#,
    )
    .bind(elsewhere)
    .execute(&api.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DeviceManagementConnection" ("version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled")
           VALUES (1, $1, 'Theirs', 'soti', '{"tenant":"acme.mobicontrolcloud.com"}', '{}', true)"#,
    )
    .bind(elsewhere)
    .execute(&api.pool)
    .await?;

    let ours = || connection("soti", "Ours", "acme.mobicontrolcloud.com");
    let first = ok(api.create(PATH, ours()).await?);
    let sentence =
        "This MobiControl server is connected already, as \"Ours\". Edit that connection instead.";
    api.refuses_creates(PATH, &[(ours(), sentence)]).await?;
    ok(api.delete(PATH, &id_of(&first)).await?);
    ok(api.create(PATH, ours()).await?);
    Ok(())
}

/// Every connection of `RustDeviceManagementSettingsGuard` in `packages/Common`, sent as an API
/// client sends it: what the Dashboard's own code says of it.
#[tokio::test]
async fn a_connection_is_saved_as_its_service_writes_it_or_refused_with_what_to_enter() -> TestResult
{
    let api = or_skip!(started().await?);
    let recorded = include_str!("../fixtures/device_management_settings.json");
    let connections: Vec<Value> = serde_json::from_str(recorded)?;
    assert!(connections.len() > 70, "{} connections", connections.len());
    for connection in &connections {
        let sent = json!({
            "provider": connection["provider"],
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
        // A project connects a tenant once.
        ok(api.delete(PATH, &id).await?);
    }
    Ok(())
}

#[tokio::test]
async fn a_saved_connection_keeps_its_tenant_and_takes_only_what_can_work() -> TestResult {
    let api = or_skip!(started().await?);
    for (provider, tenant, spellings, another, what) in TENANTS {
        let id = id_of(&ok(api
            .create(PATH, connection(provider, provider, tenant))
            .await?));
        let made = api.saved(TABLE, &id).await?;
        let mut hourly = made["config"].clone();
        hourly["readIntervalInMinutes"] = json!(60);
        // A Terraform file goes on naming the tenant as it was typed there.
        for written in [tenant].iter().chain(spellings) {
            let again = json!({ "tenant": written, "readIntervalInMinutes": "60" });
            ok(api.update(PATH, &id, json!({ "config": again })).await?);
            let row = api.saved(TABLE, &id).await?;
            assert_eq!(row["config"], hourly, "{provider}: {written}");
            assert_eq!(row["secrets"], made["secrets"], "{provider}: {written}");
        }

        let what = what.trim_start_matches("This ");
        let in_one_cloud = if provider == "intune" {
            ", in one cloud"
        } else {
            ""
        };
        let one_tenant = format!(
            "A connection reads one {what}{in_one_cloud}. To read another one, connect it as well."
        );
        let other_service = if provider == "esper" { "soti" } else { "esper" };
        let wrong = json!({ "apikey": "0123456789ab" });
        let (status, refused) = api
            .update(PATH, &id, json!({ "secrets": wrong.to_string() }))
            .await?;
        assert_eq!(status, 400, "{refused}");
        let unknown = "Credentials has no \"apikey\": ";
        assert!(message_of(&refused).starts_with(unknown), "{refused}");
        api.refuses_updates(
            PATH,
            &id,
            &[
                (json!({ "config": { "tenant": another } }), &one_tenant),
                (
                    json!({ "config": { "readIntervalInMinutes": 7 } }),
                    "Read every takes a number of minutes: one of 5, 10, 15, 30, 60.",
                ),
                (
                    json!({ "provider": other_service }),
                    "The service of a connection cannot be changed. Connect it anew instead.",
                ),
            ],
        )
        .await?;
        let row = api.saved(TABLE, &id).await?;
        assert_eq!(
            (&row["config"], &row["secrets"]),
            (&hourly, &made["secrets"])
        );
    }
    Ok(())
}

/// The credentials of the old way are not the new way's to keep.
#[tokio::test]
async fn a_connection_that_signs_in_another_way_asks_for_the_new_credentials() -> TestResult {
    let api = or_skip!(started().await?);
    let oauth = connection("workspaceone", "Workspace ONE", "uem.example.com");
    let id = id_of(&ok(api.create(PATH, oauth).await?));
    let account = json!({ "authMethod": "basic", "username": "reader" });
    let without = json!({ "config": account });
    let of_the_old_way = json!({
        "config": account,
        "secrets": json!({ "clientSecret": "another-secret" }).to_string(),
    });
    api.refuses_updates(
        PATH,
        &id,
        &[
            (without, "Enter the password of the administrator OneUptime signs in as."),
            (
                of_the_old_way,
                "Credentials has no \"clientSecret\": a Workspace ONE connection that signs in with an administrator's account takes password and apiKey.",
            ),
        ],
    )
    .await?;
    let secrets = json!({ "password": "a-password", "apiKey": "a-rest-api-key" });
    let change = json!({ "config": account, "secrets": secrets.to_string() });
    ok(api.update(PATH, &id, change).await?);
    let row = api.saved(TABLE, &id).await?;
    assert_eq!(
        row["config"],
        json!({
            "tenant": "uem.example.com",
            "readIntervalInMinutes": 15,
            "authMethod": "basic",
            "username": "reader",
        })
    );
    let kept: Value = serde_json::from_str(row["secrets"].as_str().unwrap_or(""))?;
    assert_eq!(kept, secrets);

    // One of its credentials alone.
    let key =
        json!({ "secrets": json!({ "password": "", "apiKey": "another-api-key" }).to_string() });
    ok(api.update(PATH, &id, key).await?);
    let row = api.saved(TABLE, &id).await?;
    let kept: Value = serde_json::from_str(row["secrets"].as_str().unwrap_or(""))?;
    assert_eq!(
        kept,
        json!({ "password": "a-password", "apiKey": "another-api-key" })
    );
    Ok(())
}

/// A connection that was saved with a tenant that cannot be one has read nothing: it takes the
/// right one.
#[tokio::test]
async fn a_tenant_that_could_never_be_read_is_corrected() -> TestResult {
    let api = or_skip!(started().await?);
    let id = id_of(&ok(api
        .create(PATH, connection("esper", "Esper", "acme"))
        .await?));
    sqlx::query(
        r#"UPDATE "DeviceManagementConnection" SET "config" = '{"tenant":"acme.example.com"}'"#,
    )
    .execute(&api.pool)
    .await?;
    let wrong = "Enter your Esper tenant: the name before .esper.cloud in your Esper console's address, like acme for acme.esper.cloud.";
    let hourly = json!({ "config": { "readIntervalInMinutes": 60 } });
    api.refuses_updates(PATH, &id, &[(hourly, wrong)]).await?;
    ok(api
        .update(PATH, &id, json!({ "config": { "tenant": "acme" } }))
        .await?);
    let row = api.saved(TABLE, &id).await?;
    assert_eq!(row["config"]["tenant"], "acme");
    Ok(())
}

/// Nobody typed the name, so it is numbered where it is taken, and not refused.
#[tokio::test]
async fn a_connection_without_a_name_is_called_after_its_service() -> TestResult {
    let api = or_skip!(started().await?);
    sqlx::query(r#"UPDATE "Project" SET "requireUniqueNames" = true"#)
        .execute(&api.pool)
        .await?;
    let role = json!({
        "provider": "aws",
        "config": { "roleArn": "arn:aws:iam::123456789012:role/OneUptime" },
        "secrets": "{}",
    });
    let access_key = json!({
        "provider": "aws",
        "config": {},
        "secrets": r#"{"accessKeyId":"AKIAIOSFODNN7EXAMPLE","secretAccessKey":"a-secret"}"#,
    });
    let organization = |id: &str| {
        json!({
            "provider": "meraki",
            "config": { "organizationId": id, "organizationName": "Acme" },
            "secrets": r#"{"apiKey":"a-meraki-dashboard-api-key"}"#,
        })
    };
    let tenant = |cloud: &str| {
        let mut connection = connection("intune", "", "contoso.onmicrosoft.com");
        connection["config"]["cloud"] = json!(cloud);
        connection
    };
    let openai = json!({
        "provider": "openai",
        "secrets": r#"{"apiKey":"an-openai-admin-key"}"#,
    });
    for (path, sent, name) in [
        ("cloud-connection", role.clone(), "AWS 123456789012"),
        ("cloud-connection", role, "AWS 123456789012 2"),
        ("cloud-connection", access_key, "Amazon Web Services"),
        ("network-controller-connection", organization("1"), "Acme"),
        ("network-controller-connection", organization("2"), "Acme 2"),
        (PATH, tenant("public"), "Intune contoso.onmicrosoft.com"),
        (PATH, tenant("gcc"), "Intune contoso.onmicrosoft.com 2"),
        ("llm-observability-connection", openai.clone(), "OpenAI"),
        ("llm-observability-connection", openai, "OpenAI 2"),
    ] {
        let made = ok(api.create(path, sent).await?);
        assert_eq!(made["name"], name, "{path}");
    }
    let no_service = json!({ "provider": "a-service-of-its-own", "secrets": "{}" });
    let sentence =
        "Provider must be one of the AI providers and AI tools OneUptime can connect to.";
    api.refuses_creates("llm-observability-connection", &[(no_service, sentence)])
        .await
}

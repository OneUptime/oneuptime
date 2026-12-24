//! A project connects a device management tenant once (#17191): a second connection would import
//! every device again. It is refused however the tenant's address is written, and names the
//! connection that is there.

use crate::api::{id_of, ok, Api, Res};
use ou_domain_core::cloud_parity::register_connection_and_credential_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult = Res<()>;

const PATH: &str = "device-management-connection";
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

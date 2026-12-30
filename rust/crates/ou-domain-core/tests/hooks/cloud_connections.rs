//! What is saved of a connection to a cloud (#17531): all that its form sends and nothing else, for
//! the way it signs in. Which settings can work, `cloud_settings`' own tests ask against Node's
//! answers.

use crate::api::{id_of, ok, Api, Res};
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ou_domain_core::cloud_connections::register_connection_and_credential_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};

type TestResult = Res<()>;

const PATH: &str = "cloud-connection";
const TABLE: &str = "CloudConnection";
const ROLE: &str = "arn:aws:iam::123456789012:role/OneUptimeReadOnly";
const KEY_ID: &str = "AKIAEXAMPLE123456789";

async fn started() -> Res<Option<Api>> {
    Api::start(register_connection_and_credential_hooks).await
}

/// A connection's credentials as a form sends them: text.
fn sent(config: &Value, secrets: &Value) -> Value {
    json!({ "config": config, "secrets": secrets.to_string() })
}

async fn connect(api: &Api, provider: &str, config: &Value, secrets: &Value) -> Res<String> {
    let mut connection = sent(config, secrets);
    connection["provider"] = json!(provider);
    connection["name"] = json!(format!("Production on {provider}"));
    Ok(id_of(&ok(api.create(PATH, connection).await?)))
}

/// The settings and the credentials a connection is kept with.
async fn kept(api: &Api, id: &str) -> Res<(Value, Value)> {
    let row = api.saved(TABLE, id).await?;
    let secrets = serde_json::from_str(row["secrets"].as_str().unwrap_or_default())?;
    Ok((row["config"].clone(), secrets))
}

/// A service account's key, made up for this test.
pub fn google_key() -> Res<Value> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'static> = key.as_der()?;
    let key = STANDARD.encode(der.as_ref());
    let key = json!({
        "client_email": "reader@acme-shop-123.iam.gserviceaccount.com",
        "private_key": format!("-----BEGIN PRIVATE KEY-----\n{key}\n-----END PRIVATE KEY-----"),
        "project_id": "acme-shop-123",
    });
    Ok(json!({ "serviceAccountJson": key.to_string() }))
}

/// A form leaves out what is empty.
#[tokio::test]
async fn what_is_emptied_in_the_form_of_a_cloud_is_gone() -> TestResult {
    let api = or_skip!(started().await?);
    let app = json!({
        "tenantId": "contoso.onmicrosoft.com",
        "clientId": "11111111-2222-4333-8444-555555555555",
    });
    let clouds = [
        (
            "aws",
            json!({ "roleArn": ROLE }),
            json!({}),
            json!({ "regions": "us-east-1", "resourceCosts": "on" }),
        ),
        (
            "azure",
            app,
            json!({ "clientSecret": "a made-up secret" }),
            json!({ "subscriptionIds": "11111111-2222-4333-8444-000000000001" }),
        ),
        (
            "gcp",
            json!({}),
            google_key()?,
            json!({
                "projectIds": "acme-data-456",
                "billingExportTable": "acme-shop-123.billing.gcp_billing_export_v1",
            }),
        ),
    ];
    for (provider, plain, secrets, filled) in clouds {
        let id = connect(&api, provider, &plain, &secrets).await?;
        let (before, _) = kept(&api, &id).await?;
        let mut all = plain.clone();
        for (setting, value) in filled.as_object().ok_or("no settings")? {
            all[setting] = value.clone();
        }
        // What stays empty is a credential that is kept: a form cannot show it.
        ok(api.update(PATH, &id, sent(&all, &json!({}))).await?);
        let (config, kept_secrets) = kept(&api, &id).await?;
        for (setting, value) in filled.as_object().ok_or("no settings")? {
            assert_eq!(config[setting], *value, "{provider}: {setting}");
        }
        assert_eq!(kept_secrets, secrets, "{provider}");

        ok(api.update(PATH, &id, sent(&plain, &json!({}))).await?);
        let (config, kept_secrets) = kept(&api, &id).await?;
        assert_eq!(config, before, "{provider}");
        assert_eq!(kept_secrets, secrets, "{provider}");
    }
    Ok(())
}

/// The secret of an app is sent to its tenant's sign-in, which each cloud has its own of.
#[tokio::test]
async fn a_clouds_credential_goes_only_to_the_sign_in_it_was_entered_for() -> TestResult {
    let api = or_skip!(started().await?);
    let in_cloud = |cloud: Option<&str>, tenant: &str| {
        let mut config = json!({
            "tenantId": tenant,
            "clientId": "11111111-2222-4333-8444-555555555555",
        });
        if let Some(cloud) = cloud {
            config["cloud"] = json!(cloud);
        }
        config
    };
    let secret = json!({ "clientSecret": "a made-up secret" });
    let first = in_cloud(None, "contoso.onmicrosoft.com");
    let id = connect(&api, "azure", &first, &secret).await?;
    let public = in_cloud(Some("public"), "Contoso.onmicrosoft.com");
    ok(api.update(PATH, &id, sent(&public, &json!({}))).await?);
    assert_eq!(kept(&api, &id).await?.1, secret);

    let again = "Enter the client secret again: a saved client secret is only sent to the address it was entered for.";
    let moves = [
        in_cloud(Some("usgov"), "contoso.onmicrosoft.com"),
        in_cloud(None, "fabrikam.onmicrosoft.com"),
    ];
    for elsewhere in moves {
        let alone = sent(&elsewhere, &json!({}));
        api.refuses_updates(PATH, &id, &[(alone, again)]).await?;
        let another = json!({ "clientSecret": "another made-up secret" });
        ok(api.update(PATH, &id, sent(&elsewhere, &another)).await?);
        let (config, secrets) = kept(&api, &id).await?;
        assert_eq!(config["tenantId"], elsewhere["tenantId"]);
        let usual = json!("public");
        assert_eq!(&config["cloud"], elsewhere.get("cloud").unwrap_or(&usual));
        assert_eq!(secrets, another);
    }
    Ok(())
}

#[tokio::test]
async fn an_aws_connection_changes_between_its_role_and_an_access_key() -> TestResult {
    let api = or_skip!(started().await?);
    let role = json!({ "authMethod": "aws-role", "roleArn": ROLE, "readScope": "organization" });
    let key = json!({ "authMethod": "aws-access-key", "accessKeyId": KEY_ID });
    let secret = json!({ "secretAccessKey": "a made-up secret" });
    let id = connect(&api, "aws", &role, &json!({})).await?;
    let (of_role, none) = kept(&api, &id).await?;
    assert_eq!(none, json!({}));

    // The form of the other way still holds what the first one had.
    let mut both = role.clone();
    both["authMethod"] = key["authMethod"].clone();
    both["accessKeyId"] = key["accessKeyId"].clone();
    ok(api.update(PATH, &id, sent(&both, &secret)).await?);
    let (config, secrets) = kept(&api, &id).await?;
    assert_eq!(config["authMethod"], "aws-access-key");
    assert_eq!(config["accessKeyId"], KEY_ID);
    assert_eq!(config.get("roleArn"), None);
    assert_eq!(config.get("readScope"), None);
    assert_eq!(secrets, secret);

    ok(api.update(PATH, &id, sent(&role, &json!({}))).await?);
    assert_eq!(kept(&api, &id).await?, (of_role, json!({})));
    // The secret went with the way it was for: to sign in with the key again, it is asked for.
    let refusal = "Secret access key is required for Amazon Web Services.";
    api.refuses_updates(PATH, &id, &[(sent(&key, &json!({})), refusal)])
        .await
}

/// What was found with the old settings is found again; where its metrics were read up to stays,
/// or each would be written twice.
#[tokio::test]
async fn other_settings_are_read_again_at_once() -> TestResult {
    let api = or_skip!(started().await?);
    let id = connect(&api, "aws", &json!({ "roleArn": ROLE }), &json!({})).await?;
    sqlx::query(
        r#"UPDATE "CloudConnection" SET "pullState" = $1, "lastError" = 'Access was denied.',
               "nextPullAt" = now() + interval '1 day'"#,
    )
    .bind(json!({ "inventoryAt": 1, "accounts": [], "metricsReadUpTo": 2 }))
    .execute(&api.pool)
    .await?;
    let one_region = json!({ "roleArn": ROLE, "regions": "eu-central-1" });
    ok(api.update(PATH, &id, sent(&one_region, &json!({}))).await?);
    let row = api.saved(TABLE, &id).await?;
    assert_eq!(row["pullState"], json!({ "metricsReadUpTo": 2 }));
    assert_eq!(row["lastError"], Value::Null);
    assert_eq!(row["nextPullAt"], Value::Null);
    Ok(())
}

/// Which accounts an organization has is asked again once the connection may read another one.
#[tokio::test]
async fn the_accounts_found_in_an_organization_are_not_those_of_another() -> TestResult {
    let api = or_skip!(started().await?);
    let listed = json!({
        "organizationAccounts": [{ "id": "123456789012" }],
        "organizationListedAt": "2026-12-18T10:00:00.000Z",
        "organizationAccountCount": 1,
    });
    let reads = |account: &str, regions: &str| {
        let role = format!("arn:aws:iam::{account}:role/OneUptimeReadOnly");
        json!({ "roleArn": role, "readScope": "organization", "regions": regions })
    };
    let before = reads("123456789012", "us-east-1");
    let aws = connect(&api, "aws", &before, &json!({})).await?;
    let projects = |ids: &str| json!({ "readScope": "organization", "projectIds": ids });
    let gcp = connect(&api, "gcp", &projects("acme-data-456"), &google_key()?).await?;
    let changes = [
        (&aws, reads("123456789012", "eu-central-1"), listed.clone()),
        (&aws, reads("210987654321", "eu-central-1"), json!({})),
        (&gcp, projects("acme-data-789"), json!({})),
    ];
    for (id, settings, stays) in changes {
        sqlx::query(r#"UPDATE "CloudConnection" SET "pullState" = $1"#)
            .bind(&listed)
            .execute(&api.pool)
            .await?;
        ok(api.update(PATH, id, sent(&settings, &json!({}))).await?);
        let row = api.saved(TABLE, id).await?;
        assert_eq!(row["pullState"], stays, "{settings}");
    }
    Ok(())
}

#[tokio::test]
async fn a_cloud_connection_that_cannot_work_is_refused() -> TestResult {
    let api = or_skip!(started().await?);
    let new = |provider: &str, config: Value, secrets: Value| {
        let mut connection = sent(&config, &secrets);
        connection["provider"] = json!(provider);
        connection
    };
    api.refuses_creates(
        PATH,
        &[
            (
                new("alibaba", json!({}), json!({})),
                "Cloud must be 'aws', 'azure' or 'gcp': the clouds OneUptime can connect to.",
            ),
            (
                new(
                    "aws",
                    json!({ "roleArn": ROLE, "region": "us-east-1" }),
                    json!({}),
                ),
                "Settings contains an unknown setting \"region\" for Amazon Web Services.",
            ),
            (
                new("azure", json!({}), json!({})),
                "Directory (tenant) ID is required for Microsoft Azure.",
            ),
            (
                new("gcp", json!({}), json!({})),
                "Service account key (JSON) is required for Google Cloud.",
            ),
        ],
    )
    .await?;

    let role = json!({ "roleArn": ROLE });
    let id = connect(&api, "aws", &role, &json!({})).await?;
    let before = kept(&api, &id).await?;
    let settings = |config: Value| json!({ "config": config });
    api.refuses_updates(
        PATH,
        &id,
        &[
            (
                json!({ "provider": "azure" }),
                "The cloud of a connection cannot be changed. Create a new connection instead.",
            ),
            (
                settings(json!({ "regions": "us-east-1" })),
                "Access key ID is required for Amazon Web Services.",
            ),
            (
                settings(json!({ "roleArn": ROLE, "savingsActions": "everything" })),
                "Savings actions must be one of: off, clean-up, resize.",
            ),
            (
                settings(json!({ "roleArn": ROLE, "regions": "us-east-1, nowhere" })),
                "\"nowhere\" is not an AWS Region. Use codes such as us-east-1 or eu-central-1.",
            ),
            (
                json!({ "secrets": r#"{"sessionToken":"a made-up token"}"# }),
                "Credentials contains an unknown setting \"sessionToken\" for Amazon Web Services.",
            ),
        ],
    )
    .await?;
    assert_eq!(kept(&api, &id).await?, before);
    Ok(())
}

/// A server that AWS does not know cannot sign in to anybody's role.
#[tokio::test]
async fn a_role_is_refused_where_the_server_has_no_identity_of_its_own() -> TestResult {
    std::env::set_var("AWS_EC2_METADATA_DISABLED", "true");
    let api = or_skip!(started().await?);
    let mut connection = sent(&json!({ "roleArn": ROLE }), &json!({}));
    connection["provider"] = json!("aws");
    let refusal = "This OneUptime has no AWS identity to sign in to a role with. Connect with an access key instead.";
    api.refuses_creates(PATH, &[(connection, refusal)]).await
}

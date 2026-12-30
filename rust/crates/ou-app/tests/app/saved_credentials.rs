//! A saved credential is sent only to the address it was entered for: whoever changes the address
//! of a setting, a person or an API key, enters its credential again (#18850).

use axum::http::{Method, StatusCode};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::project_mail_server::{api_key, ask};
use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, signed_in_owner, Services, TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("saved-credentials-", "encryption-0123456789");
const GUID: &str = "11111111-2222-4333-8444-555555555555";

/// A setting that keeps credentials beside the address they are sent to.
struct Setting {
    path: &'static str,
    table: &'static str,
    /// As it is made, without its credentials.
    made: Value,
    /// Its credentials, by column.
    credentials: Value,
    /// The same address in another spelling.
    respelled: Value,
    elsewhere: Value,
    /// What another address is refused with until the credentials are entered again.
    asked: &'static str,
    /// Whether it may be reached without credentials.
    is_open: bool,
}

const PASSWORD: &str =
    "Enter the password again: a saved password is only sent to the address it was entered for.";
const API_KEY: &str =
    "Enter the API key again: a saved API key is only sent to the address it was entered for.";
const CLIENT_SECRET: &str = "Enter the client secret again: a saved client secret is only sent to the address it was entered for.";

/// Every setting that keeps credentials beside an address, but an audit log export: that one is
/// the Enterprise Edition's, and held to the same by `ou-domain-core`'s tests.
fn settings() -> Vec<Setting> {
    let mut settings = in_columns();
    settings.extend(in_documents());
    settings
}

fn in_columns() -> Vec<Setting> {
    vec![
        Setting {
            path: "/api/data-source",
            table: "DataSource",
            made: json!({
                "dataSourceType": "PostgreSQL",
                "databaseHost": "db.example.com",
                "databasePort": 5432,
            }),
            credentials: json!({ "password": "first" }),
            respelled: json!({ "databaseHost": "DB.example.com", "databasePort": 5432 }),
            elsewhere: json!({ "databaseHost": "db-2.example.com" }),
            asked: PASSWORD,
            is_open: true,
        },
        Setting {
            path: "/api/data-source",
            table: "DataSource",
            made: json!({ "dataSourceType": "Prometheus", "url": "https://metrics.example.com" }),
            credentials: json!({ "apiToken": "first", "customHeaders": { "X-Scope": "first" } }),
            respelled: json!({ "url": "https://METRICS.example.com:443/" }),
            elsewhere: json!({ "url": "https://metrics-2.example.com" }),
            asked: "Enter the API token and the custom headers again: saved credentials are only sent to the address they were entered for.",
            is_open: true,
        },
        Setting {
            path: "/api/data-bi-connection",
            table: "DataBiConnection",
            made: json!({ "tool": "Metabase", "baseUrl": "https://bi.example.com" }),
            credentials: json!({ "credentials": json!({ "apiKey": "first" }).to_string() }),
            respelled: json!({ "baseUrl": "https://BI.example.com/" }),
            elsewhere: json!({ "baseUrl": "https://bi-2.example.com" }),
            asked: "Enter the credentials again: saved credentials are only sent to the address they were entered for.",
            is_open: true,
        },
        Setting {
            path: "/api/threat-intel-feed",
            table: "ThreatIntelFeed",
            made: json!({
                "feedType": "taxii",
                "apiRootUrl": "https://taxii.example.com/api1/",
                "collectionId": "indicators-1",
            }),
            credentials: json!({ "apiToken": "first" }),
            respelled: json!({ "apiRootUrl": "https://TAXII.example.com/api1" }),
            elsewhere: json!({ "apiRootUrl": "https://taxii.example.com/api2/" }),
            asked: "Enter the API token again: a saved API token is only sent to the address it was entered for.",
            is_open: true,
        },
        Setting {
            path: "/api/smtp-config",
            table: "ProjectSMTPConfig",
            made: json!({
                "hostname": "mail.example.com", "port": 587, "secure": true, "username": "ops",
                "fromEmail": "ops@example.com", "fromName": "Ops",
            }),
            credentials: json!({ "password": "first" }),
            respelled: json!({ "hostname": "MAIL.example.com", "port": 587 }),
            elsewhere: json!({ "hostname": "mail.example.com", "port": 2525 }),
            asked: PASSWORD,
            is_open: true,
        },
        Setting {
            path: "/api/external-mcp-server",
            table: "ExternalMcpServer",
            made: json!({ "authType": "BearerToken", "url": "https://mcp.example.com/mcp" }),
            credentials: json!({ "bearerToken": "first" }),
            respelled: json!({ "authType": "BearerToken", "url": "https://MCP.example.com/mcp/" }),
            elsewhere: json!({ "authType": "BearerToken", "url": "https://mcp-2.example.com/mcp" }),
            asked: "Enter the bearer token again: a saved bearer token is only sent to the address it was entered for.",
            is_open: false,
        },
        Setting {
            path: "/api/external-mcp-server",
            table: "ExternalMcpServer",
            made: json!({ "authType": "Headers", "url": "https://mcp.example.com/mcp" }),
            credentials: json!({ "headers": { "X-Api-Key": "first" } }),
            respelled: json!({ "url": "https://mcp.example.com:443/mcp" }),
            elsewhere: json!({ "url": "https://mcp.example.com/another" }),
            asked: "Enter the headers again: saved headers are only sent to the address they were entered for.",
            is_open: false,
        },
        Setting {
            path: "/api/workflow-variable",
            table: "WorkflowVariable",
            made: json!({
                "variableType": "OAuth 2.0",
                "oauthGrantType": "Client Credentials",
                "oauthTokenUrl": "https://sign-in.example.com/token",
                "oauthClientId": "app",
            }),
            credentials: json!({ "oauthClientSecret": "first" }),
            respelled: json!({ "oauthTokenUrl": "https://SIGN-IN.example.com/token/" }),
            elsewhere: json!({ "oauthTokenUrl": "https://sign-in-2.example.com/token" }),
            asked: CLIENT_SECRET,
            is_open: false,
        },
    ]
}

fn in_documents() -> Vec<Setting> {
    let azure = |tenant: &str| json!({ "config": { "tenantId": tenant, "clientId": GUID } });
    let azure_openai = |tenant: &str| json!({ "config": { "tenantId": tenant, "clientId": GUID, "subscriptionId": GUID } });
    let zoom = |account: &str| {
        json!({
            "config": {
                "accountId": account,
                "clientId": "client",
                "hostEmail": "incidents@example.com",
            },
        })
    };
    let carrier = |host: &str| json!({ "providerConfig": { "host": host, "systemId": "ops" } });
    let of = |provider: &str, mut settings: Value| {
        settings["provider"] = json!(provider);
        settings
    };
    let secrets = |key: &str| json!({ "secrets": json!({ key: "first-secret" }).to_string() });
    // By its address: a name would be looked up.
    let mut sms = carrier("2606:2800:220:1:248:1893:25c8:1946");
    sms["providerType"] = json!("SMPP");
    let another = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    vec![
        Setting {
            path: "/api/security-event-connection",
            table: "SecurityEventConnection",
            made: json!({
                "provider": "elastic-security",
                // By its address: a name would be looked up.
                "config": { "kibanaUrl": "https://10.0.0.5" },
            }),
            credentials: secrets("apiKey"),
            respelled: json!({ "config": { "kibanaUrl": "https://10.0.0.5:443/" } }),
            elsewhere: json!({ "config": { "kibanaUrl": "https://10.0.0.6" } }),
            asked: API_KEY,
            is_open: false,
        },
        Setting {
            path: "/api/security-event-destination",
            table: "SecurityEventDestination",
            made: json!({
                "provider": "splunk",
                "config": { "hecUrl": "https://10.0.0.7:8088" },
            }),
            credentials: secrets("hecToken"),
            respelled: json!({ "config": { "hecUrl": "https://10.0.0.7:8088/" } }),
            elsewhere: json!({ "config": { "hecUrl": "https://10.0.0.7:8089" } }),
            asked: "Enter the HEC token again: a saved HEC token is only sent to the address it was entered for.",
            is_open: false,
        },
        Setting {
            path: "/api/cloud-connection",
            table: "CloudConnection",
            made: of("azure", azure("contoso.onmicrosoft.com")),
            credentials: secrets("clientSecret"),
            respelled: azure("CONTOSO.onmicrosoft.com"),
            elsewhere: azure("fabrikam.onmicrosoft.com"),
            asked: CLIENT_SECRET,
            is_open: false,
        },
        Setting {
            path: "/api/llm-observability-connection",
            table: "LlmObservabilityConnection",
            made: of("azure-openai", azure_openai(another)),
            credentials: secrets("clientSecret"),
            respelled: azure_openai(&another.to_uppercase()),
            elsewhere: azure_openai(GUID),
            asked: CLIENT_SECRET,
            is_open: false,
        },
        Setting {
            path: "/api/device-management-connection",
            table: "DeviceManagementConnection",
            made: json!({
                "provider": "workspaceone",
                "config": { "tenant": "uem.example.com", "clientId": "oauth-app" },
            }),
            credentials: secrets("clientSecret"),
            respelled: json!({ "config": { "region": "na" } }),
            elsewhere: json!({ "config": { "region": "emea" } }),
            asked: CLIENT_SECRET,
            is_open: false,
        },
        Setting {
            path: "/api/video-call-connection",
            table: "VideoCallConnection",
            made: of("Zoom", zoom("acct")),
            credentials: secrets("clientSecret"),
            respelled: zoom(" acct "),
            elsewhere: zoom("another"),
            asked: CLIENT_SECRET,
            is_open: false,
        },
        Setting {
            path: "/api/call-sms-config",
            table: "ProjectCallSMSConfig",
            made: sms,
            credentials: json!({ "providerSecrets": json!({ "password": "first" }).to_string() }),
            respelled: carrier("[2606:2800:220:1:248:1893:25C8:1946]"),
            elsewhere: carrier("2606:2800:220:1:248:1893:25c8:1947"),
            asked: PASSWORD,
            is_open: false,
        },
    ]
}

/// `change` with `more` written over it.
fn with(mut change: Value, more: &Value) -> Value {
    for (column, value) in more.as_object().into_iter().flatten() {
        change[column] = value.clone();
    }
    change
}

/// A stored credential as it was typed in.
fn typed_in(stored: &Value) -> TestResult<Value> {
    Ok(match stored {
        Value::String(text) => json!(ou_crypto::decrypt_strict(text, ENCRYPTION_SECRET)
            .ok_or("not encrypted with this secret")?),
        Value::Object(entries) => {
            let mut typed = Map::new();
            for (name, value) in entries {
                typed.insert(name.clone(), typed_in(value)?);
            }
            Value::Object(typed)
        }
        other => other.clone(),
    })
}

/// The credentials the setting `id` is kept with.
async fn kept(pool: &PgPool, setting: &Setting, id: &str) -> TestResult<Value> {
    let row: Value = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT to_jsonb(saved) FROM "{}" saved WHERE "_id" = $1::uuid"#,
        setting.table
    )))
    .bind(id)
    .fetch_one(pool)
    .await?;
    let mut kept = json!({});
    for column in setting
        .credentials
        .as_object()
        .into_iter()
        .flat_map(Map::keys)
    {
        kept[column] = typed_in(&row[column])?;
    }
    Ok(kept)
}

#[test]
fn a_saved_credential_goes_only_to_the_address_it_was_entered_for() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[("ENCRYPTION_SECRET", ENCRYPTION_SECRET)]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let server = &server.router;
        let project = Uuid::new_v4();
        let owner = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let project = project.to_string();
        let tenant = ("tenantid", project.as_str());
        let key = api_key(server, [("cookie", &owner), tenant]).await?;

        for caller in [("cookie", owner.as_str()), ("apikey", key.as_str())] {
            for setting in settings() {
                let about = format!("{} by {}", setting.table, caller.0);
                let caller = [caller, tenant];
                let made = with(setting.made.clone(), &setting.credentials);
                let made = with(made, &json!({ "projectId": project, "name": about }));
                let made = ask(server, caller, Method::POST, setting.path, made).await?;
                assert_eq!(made.status, StatusCode::OK, "{about}: {}", made.body);
                let made = made.json()?;
                let id = made["_id"].as_str().ok_or("the setting has no id")?;
                let path = format!("{}/{id}", setting.path);
                let change = |data: Value| ask(server, caller, Method::PUT, &path, data);

                let saved = change(setting.respelled.clone()).await?;
                assert_eq!(saved.status, StatusCode::OK, "{about}: {}", saved.body);
                assert_eq!(
                    kept(&pool, &setting, id).await?,
                    setting.credentials,
                    "{about}"
                );

                let refused = change(setting.elsewhere.clone()).await?;
                assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{about}");
                assert!(
                    refused.body.contains(setting.asked),
                    "{about}: {}",
                    refused.body
                );
                assert_eq!(
                    kept(&pool, &setting, id).await?,
                    setting.credentials,
                    "{about}"
                );

                let entered = setting.credentials.to_string().replace("first", "second");
                let entered: Value = serde_json::from_str(&entered)?;
                let saved = change(with(setting.elsewhere.clone(), &entered)).await?;
                assert_eq!(saved.status, StatusCode::OK, "{about}: {}", saved.body);
                assert_eq!(kept(&pool, &setting, id).await?, entered, "{about}");

                if setting.is_open {
                    // Taken away with the change, and nothing to ask for from then on.
                    let mut none = setting.credentials.clone();
                    for credential in none.as_object_mut().into_iter().flat_map(Map::values_mut) {
                        *credential = Value::Null;
                    }
                    let saved = change(with(setting.respelled.clone(), &none)).await?;
                    assert_eq!(saved.status, StatusCode::OK, "{about}: {}", saved.body);
                    assert_eq!(kept(&pool, &setting, id).await?, none, "{about}");
                    let saved = change(setting.elsewhere.clone()).await?;
                    assert_eq!(saved.status, StatusCode::OK, "{about}: {}", saved.body);
                }
                let gone = ask(server, caller, Method::DELETE, &path, json!({})).await?;
                assert_eq!(gone.status, StatusCode::OK, "{about}: {}", gone.body);
            }
        }
        Ok(())
    })
}

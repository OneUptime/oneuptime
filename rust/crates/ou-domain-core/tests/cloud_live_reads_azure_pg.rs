//! Live PostgreSQL tests of a live read of an Azure subscription (Node's `CloudLiveRead` and
//! `AzureLiveRead`), against a fake Azure - Microsoft Entra ID's token endpoint, Resource
//! Manager, Resource Graph and Log Analytics - that records every call: what each read asks of
//! Azure, what it answers the model with, and what it refuses before Azure is asked anything.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::cloud_live_reads::{
    run, LiveReadDeps, LiveReadOutcome, LiveReadRequest, CLOUD_LIVE_READ_MAX_DURATION,
    CLOUD_LIVE_READ_MAX_REQUESTS,
};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_resource_policy::types::AiResourceType;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-live-reads-azure-test-secret";
const SUBSCRIPTION: &str = "0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e";
const TENANT: &str = "11111111-2222-4333-8444-555555555555";
const CLIENT_SECRET: &str = "s3cr3t-client-value-0123";
const SITE: &str = "/subscriptions/0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e/resourceGroups/shop/providers/Microsoft.Web/sites/shop-api";
const VM: &str = "/subscriptions/0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e/resourceGroups/shop/providers/Microsoft.Compute/virtualMachines/vm-1";
const IP: &str = "/subscriptions/0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e/resourceGroups/shop/providers/Microsoft.Network/publicIPAddresses/ip-1";
// How the answer names each resource. The generic base64 rule an agent's output goes through
// reads the subscription's last group, the resource group and the provider namespace
// ("9f0a1b2c3d4e/resourceGroups/shop/providers/Microsoft") as one long base64 run and masks it, as
// Node's live reads did: the model asked with the full id, so it still knows which resource.
const SITE_SAID: &str =
    "/subscriptions/0b1c2d3e-4f5a-4b6c-8d7e-[redacted-base64].Web/sites/shop-api";
const VM_SAID: &str =
    "/subscriptions/0b1c2d3e-4f5a-4b6c-8d7e-[redacted-base64].Compute/virtualMachines/vm-1";
const IP_SAID: &str =
    "/subscriptions/0b1c2d3e-4f5a-4b6c-8d7e-[redacted-base64].Network/publicIPAddresses/ip-1";

/// One call Azure was asked.
#[derive(Debug, Clone)]
struct Asked {
    method: String,
    path: String,
    query: String,
    body: String,
    authorization: String,
}

#[derive(Default)]
struct FakeAzure {
    asked: Mutex<Vec<Asked>>,
    /// The token endpoint says the client secret has expired.
    expired_secret: Mutex<bool>,
    /// The VM's instance view is refused.
    refuse_instance_view: Mutex<bool>,
    /// Resource Graph lists the public IP.
    graph_lists_ip: Mutex<bool>,
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn query_value(query: &str, key: &str) -> String {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.to_string())
        .unwrap_or_default()
}

async fn handle(
    State(fake): State<Arc<FakeAzure>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let query = uri.query().unwrap_or_default().to_string();
    let body = String::from_utf8_lossy(&body).to_string();
    if path == format!("/azure-login/{TENANT}/oauth2/v2.0/token") {
        if *fake.expired_secret.lock() {
            return reply(
                StatusCode::UNAUTHORIZED,
                json!({"error": "invalid_client", "error_description": "AADSTS7000222: The provided client secret keys for app 'x' are expired."}),
            );
        }
        let scope = query_value(&body, "scope");
        let token = if scope.contains("loganalytics") {
            "logs-token-0123456789"
        } else {
            "arm-token-0123456789"
        };
        return reply(
            StatusCode::OK,
            json!({"access_token": token, "token_type": "Bearer", "expires_in": 3599}),
        );
    }
    fake.asked.lock().push(Asked {
        method: method.to_string(),
        path: path.clone(),
        query: query.clone(),
        body: body.clone(),
        authorization: headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string(),
    });
    if path == format!("/azure{SITE}") {
        return reply(
            StatusCode::OK,
            json!({
                "id": SITE,
                "name": "shop-api",
                "type": "Microsoft.Web/sites",
                "location": "East US",
                "kind": "app,linux",
                "tags": {"team": "shop", "env": "prod"},
                "properties": {
                    "state": "Running",
                    "enabled": true,
                    "availabilityState": "Normal",
                    "defaultHostName": "shop-api.azurewebsites.net",
                    "httpsOnly": false,
                    "hostNames": ["shop-api.azurewebsites.net", "shop.example.com"],
                    "slotSwapStatus": {"sourceSlotName": "staging", "destinationSlotName": "production", "timestampUtc": "2026-12-18T09:00:00.500Z"},
                    "siteConfig": {"appSettings": [{"name": "DB_PASSWORD", "value": "hunter2-db"}]},
                    "lastModifiedTimeUtc": "2026-12-18T09:00:01Z"
                }
            }),
        );
    }
    if path == format!("/azure{VM}") {
        return reply(
            StatusCode::OK,
            json!({
                "id": VM,
                "name": "vm-1",
                "location": "East US",
                "zones": ["1"],
                "properties": {
                    "hardwareProfile": {"vmSize": "Standard_D2s_v5"},
                    "provisioningState": "Succeeded",
                    "storageProfile": {"osDisk": {"osType": "Linux"}, "imageReference": {"publisher": "Canonical", "offer": "ubuntu-24_04-lts", "sku": "server", "version": "latest"}},
                    "osProfile": {"customData": "c2VjcmV0LWJvb3Qtc2NyaXB0"}
                }
            }),
        );
    }
    if path == format!("/azure{VM}/instanceView") {
        if *fake.refuse_instance_view.lock() {
            return reply(
                StatusCode::FORBIDDEN,
                json!({"error": {"code": "AuthorizationFailed", "message": "The client does not have authorization to perform action 'Microsoft.Compute/virtualMachines/instanceView/read'."}}),
            );
        }
        return reply(
            StatusCode::OK,
            json!({
                "osName": "ubuntu",
                "osVersion": "24.04",
                "vmAgent": {"vmAgentVersion": "2.11.1", "statuses": [{"displayStatus": "Ready"}]},
                "vmHealth": {"status": {"displayStatus": "Healthy"}},
                "statuses": [
                    {"code": "ProvisioningState/succeeded", "displayStatus": "Provisioning succeeded", "level": "Info", "time": "2026-12-18T08:00:00Z"},
                    {"code": "PowerState/running", "displayStatus": "VM running", "level": "Info"}
                ]
            }),
        );
    }
    if path == "/azure/providers/Microsoft.ResourceGraph/resources" {
        let rows = if *fake.graph_lists_ip.lock() {
            json!([{"id": IP.to_lowercase(), "name": "ip-1", "type": "microsoft.network/publicipaddresses", "location": "eastus", "sku": {"name": "Standard", "tier": "Regional"}, "tags": {}, "provisioningState": "Succeeded"}])
        } else {
            json!([])
        };
        return reply(StatusCode::OK, json!({"data": rows}));
    }
    if path.ends_with("/providers/Microsoft.ResourceHealth/availabilityStatuses/current") {
        return reply(
            StatusCode::OK,
            json!({"properties": {
                "availabilityState": "Degraded",
                "summary": "We're sorry, your app is restarting",
                "reasonType": "Unplanned",
                "occuredTime": "2026-12-18T09:40:00Z",
                "detailedStatus": "The host is being updated",
                "recommendedActions": [{"action": "Wait"}, {"action": "Check the logs"}]
            }}),
        );
    }
    if path
        == format!(
            "/azure/subscriptions/{SUBSCRIPTION}/providers/Microsoft.Insights/eventtypes/management/values"
        )
    {
        return reply(
            StatusCode::OK,
            json!({
                "value": [
                    {"eventTimestamp": "2026-12-18T09:00:00Z", "operationName": {"value": "Microsoft.Web/sites/restart/action", "localizedValue": "Restart Web App"}, "status": {"value": "Succeeded", "localizedValue": "Succeeded"}, "caller": "ops@shop.example.com", "level": "Informational", "category": {"value": "Administrative"}, "claims": {"secret": "never-read"}},
                    {"eventTimestamp": "2026-12-18T09:30:00Z", "operationName": {"value": "Microsoft.Web/sites/write"}, "status": {"value": "Failed"}, "subStatus": {"localizedValue": "Conflict"}, "level": "Error", "category": {"value": "Administrative"}},
                    {"eventTimestamp": "not a time", "operationName": {"value": "skipped"}}
                ],
                "nextLink": "https://elsewhere.example.com/next?token=x"
            }),
        );
    }
    if path
        == format!(
        "/azure/subscriptions/{SUBSCRIPTION}/providers/Microsoft.Compute/locations/eastus/usages"
    ) {
        return reply(
            StatusCode::OK,
            json!({"value": [
                {"name": {"value": "cores", "localizedValue": "Total Regional vCPUs"}, "currentValue": 8, "limit": 10, "unit": "Count"},
                {"name": {"value": "standardDSv5Family", "localizedValue": "Standard DSv5 Family vCPUs"}, "currentValue": 4, "limit": 20, "unit": "Count"},
                {"name": {"value": "availabilitySets"}, "currentValue": "1", "limit": "0", "unit": "Count"}
            ]}),
        );
    }
    if path == format!("/azure-logs/v1{SITE}/query") {
        return reply(
            StatusCode::OK,
            json!({"tables": [{
                "name": "PrimaryResult",
                "columns": [{"name": "TimeGenerated"}, {"name": "$table"}, {"name": "ResultDescription"}, {"name": "Level"}, {"name": "_ResourceId"}],
                "rows": [
                    ["2026-12-18T09:59:58.001Z", "AppServiceConsoleLogs", "panic: pool exhausted\nat main.go:42", "Error", "/subscriptions/x"],
                    ["2026-12-18T09:59:59.250Z", "AppServiceHTTPLogs", "GET /checkout 503", "Warning", "/subscriptions/x"]
                ]
            }]}),
        );
    }
    reply(
        StatusCode::NOT_FOUND,
        json!({"error": {"code": "ResourceNotFound", "message": "not found"}}),
    )
}

struct World {
    fake: Arc<FakeAzure>,
    deps: LiveReadDeps,
    pool: PgPool,
    project_id: Uuid,
    account_id: Uuid,
    connection_id: Uuid,
}

async fn world(pool: PgPool, subscription_ids: &str) -> Result<World, AnyError> {
    let fake = Arc::new(FakeAzure::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Live', $2)"#,
    )
    .bind(project_id)
    .bind(format!("live-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let connection_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Shop on Azure', 'azure', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({"tenantId": TENANT, "clientId": "22222222-3333-4444-8555-666666666666", "subscriptionIds": subscription_ids}))
    .bind(ou_crypto::encrypt(
        &json!({"clientSecret": CLIENT_SECRET}).to_string(),
        SECRET,
    ))
    .bind(json!({}))
    .execute(&pool)
    .await?;
    let account_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId",
               "cloudConnectionId", "isAiLogReadEnabled")
           VALUES ($1, 1, $2, 'Shop', 'azure', $3, $4, FALSE)"#,
    )
    .bind(account_id)
    .bind(project_id)
    .bind(SUBSCRIPTION)
    .bind(connection_id)
    .execute(&pool)
    .await?;
    let deps = LiveReadDeps {
        pool: pool.clone(),
        clouds: Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "unused".to_string(),
                secret_access_key: "unused".to_string(),
                session_token: None,
            },
        )?,
        cache: None,
        encryption_secret: SECRET.to_string(),
        previous_encryption_secret: None,
        redact_generic: Arc::new(|text: &str| (text.to_string(), 0)),
        max_requests: CLOUD_LIVE_READ_MAX_REQUESTS,
        max_duration: CLOUD_LIVE_READ_MAX_DURATION,
    };
    Ok(World {
        fake,
        deps,
        pool,
        project_id,
        account_id,
        connection_id,
    })
}

impl World {
    async fn read(&self, command: &str) -> LiveReadOutcome {
        run(
            &self.deps,
            &LiveReadRequest {
                project_id: self.project_id,
                resource_type: AiResourceType::AzureSubscription,
                cloud_account_id: self.account_id,
                command: command.to_string(),
            },
        )
        .await
    }

    fn asked(&self) -> Vec<Asked> {
        self.fake.asked.lock().clone()
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

#[tokio::test]
async fn a_describe_reads_the_resource_at_its_api_version_and_never_its_settings() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, "").await?;
    let outcome = world.read(&format!("cloud describe {SITE}")).await;
    assert!(outcome.ok, "{outcome:?}");
    let text = &outcome.output;
    assert!(text.starts_with("Live from Azure at "), "{text}");
    assert!(
        first_line(text).ends_with(&format!(
            "(Azure Resource Manager GET (api-version 2023-12-01)): App Service or Function App {SITE_SAID}"
        )),
        "{text}"
    );
    for expected in [
        "name: shop-api",
        "type: Microsoft.Web/sites",
        "location: East US",
        "kind: app,linux",
        "resource group: shop",
        "state: Running",
        "enabled: yes",
        "availability: Normal",
        "default host name: shop-api.azurewebsites.net",
        "HTTPS only: no",
        "last modified: 2026-12-18T09:00:01Z",
        "last slot swap: staging to production at 2026-12-18T09:00:00Z",
        "host names (2):\n- shop-api.azurewebsites.net\n- shop.example.com",
        "tags (2):\n- env: prod\n- team: shop",
    ] {
        assert!(text.contains(expected), "no {expected:?} in:\n{text}");
    }
    // An app's settings never reach the answer.
    assert!(
        !text.contains("hunter2-db") && !text.contains("DB_PASSWORD"),
        "{text}"
    );
    let asked = world.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].method, "GET");
    assert_eq!(asked[0].query, "api-version=2023-12-01");
    assert_eq!(asked[0].authorization, "Bearer arm-token-0123456789");

    // A VM with its instance view; its custom data never read into the answer.
    let outcome = world.read(&format!("cloud describe {VM}")).await;
    assert!(outcome.ok, "{outcome:?}");
    let text = &outcome.output;
    assert!(first_line(text).contains(
        "(Azure Resource Manager GET (api-version 2024-07-01), instanceView): virtual machine"
    ));
    for expected in [
        "zones: 1",
        "size: Standard_D2s_v5",
        "OS: Linux",
        "image: Canonical ubuntu-24_04-lts server latest",
        "statuses (2):\n- Provisioning succeeded at 2026-12-18T08:00:00Z\n- VM running",
        "VM agent: 2.11.1, Ready",
        "health: Healthy",
        "OS: ubuntu 24.04",
    ] {
        assert!(text.contains(expected), "no {expected:?} in:\n{text}");
    }
    assert!(!text.contains("c2VjcmV0"), "{text}");
    // An instance view the connection may not read: the rest still answers, with a note.
    *world.fake.refuse_instance_view.lock() = true;
    let outcome = world.read(&format!("cloud describe {VM}")).await;
    assert!(outcome.ok, "{outcome:?}");
    assert!(outcome.output.contains("note: The VM's instance view not read: the connection may not call Microsoft.Compute/virtualMachines/instanceView/read. Run the Azure connection's setup command again: it gives its app the Monitoring Reader role, which allows every read OneUptime AI's live reads make."), "{}", outcome.output);
    assert!(outcome.output.contains("size: Standard_D2s_v5"));
    Ok(())
}

#[tokio::test]
async fn any_other_resource_is_read_from_resource_graph_by_its_id_as_a_literal() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, "").await?;
    let outcome = world.read(&format!("cloud describe {IP}")).await;
    assert!(!outcome.ok);
    assert_eq!(
        outcome.error_message.as_deref(),
        Some(format!("Azure Resource Graph has no resource {IP_SAID} in subscription {SUBSCRIPTION}: it may have been deleted or moved since OneUptime listed it.").as_str())
    );
    let asked = world.asked();
    let body: Value = serde_json::from_str(&asked[0].body)?;
    assert_eq!(asked[0].method, "POST");
    assert_eq!(body["subscriptions"], json!([SUBSCRIPTION]));
    assert_eq!(
        body["query"],
        json!(format!("Resources | where id =~ '{IP}' | project id, name, type, location, kind, sku, tags, provisioningState=properties.provisioningState"))
    );
    assert_eq!(
        body["options"],
        json!({"$top": 1000, "resultFormat": "objectArray"})
    );
    *world.fake.graph_lists_ip.lock() = true;
    let outcome = world.read(&format!("cloud describe {IP}")).await;
    assert!(outcome.ok, "{outcome:?}");
    for expected in [
        "(Azure Resource Graph): resource",
        "name: ip-1",
        "location: eastus",
        "SKU: Standard (Regional)",
        "provisioning: Succeeded",
        "tags: none",
    ] {
        assert!(
            outcome.output.contains(expected),
            "no {expected:?} in:\n{}",
            outcome.output
        );
    }
    Ok(())
}

#[tokio::test]
async fn recent_events_read_resource_health_and_the_activity_log_of_the_resource_alone(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, "").await?;
    let outcome = world
        .read(&format!("cloud recent-events {SITE} --hours 1"))
        .await;
    assert!(outcome.ok, "{outcome:?}");
    let text = &outcome.output;
    assert!(first_line(text).contains(&format!(
        "(Resource Health availabilityStatuses/current, Activity Log): what happened to App Service or Function App {SITE_SAID} in the last 1 hour, newest first"
    )), "{text}");
    for expected in [
        "resource health: Degraded - We're sorry, your app is restarting (Unplanned), since 2026-12-18T09:40:00Z",
        "health detail: The host is being updated",
        "recommended actions (2):\n- Wait\n- Check the logs",
        "activity log (2):\n- 2026-12-18T09:30:00Z Microsoft.Web/sites/write: Failed (Conflict) [Error]\n- 2026-12-18T09:00:00Z Restart Web App (Microsoft.Web/sites/restart/action): Succeeded by ops@shop.example.com",
    ] {
        assert!(text.contains(expected), "no {expected:?} in:\n{text}");
    }
    assert!(!text.contains("never-read"));
    // The Activity Log is asked for the resource's own entries, by an OData filter; a next page
    // on another host is never followed with the token.
    let asked = world.asked();
    let log = asked
        .iter()
        .find(|asked| asked.path.ends_with("/eventtypes/management/values"))
        .ok_or("no Activity Log request")?;
    let filter = query_value(&log.query, "$filter");
    assert!(filter.starts_with("eventTimestamp ge '"), "{filter}");
    assert!(
        filter.ends_with(&format!(" and resourceUri eq '{SITE}'")),
        "{filter}"
    );
    assert_eq!(
        query_value(&log.query, "$select"),
        "eventTimestamp,operationName,status,subStatus,caller,level,category,eventDataId,resourceId"
    );
    assert_eq!(query_value(&log.query, "api-version"), "2015-04-01");
    assert_eq!(asked.len(), 2);
    Ok(())
}

#[tokio::test]
async fn quota_usage_reads_the_compute_usages_of_the_resources_location() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, "").await?;
    let outcome = world.read(&format!("cloud quota-usage {VM}")).await;
    assert!(outcome.ok, "{outcome:?}");
    let text = &outcome.output;
    assert!(first_line(text).ends_with(&format!(
        "(Compute usages): the Compute usages of eastus in subscription {SUBSCRIPTION}, for virtual machine {VM_SAID}, highest usage first"
    )), "{text}");
    assert!(text.contains("usages (3):\n- Total Regional vCPUs (cores): 8 of 10 (80%)\n- Standard DSv5 Family vCPUs (standardDSv5Family): 4 of 20 (20%)\n- availabilitySets: 1 of 0"), "{text}");
    // The location came from the resource itself: no inventory row names it.
    let paths: Vec<String> = world.asked().into_iter().map(|asked| asked.path).collect();
    assert_eq!(
        paths,
        vec![
            format!("/azure{VM}"),
            format!("/azure/subscriptions/{SUBSCRIPTION}/providers/Microsoft.Compute/locations/eastus/usages")
        ]
    );
    Ok(())
}

#[tokio::test]
async fn read_logs_query_log_analytics_once_ai_may_read_the_accounts_logs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, "").await?;
    let command = format!("cloud read-logs {SITE} --minutes 15 --filter pool");
    let refused = world.read(&command).await;
    assert!(!refused.ok);
    assert!(world.asked().is_empty());
    sqlx::query(r#"UPDATE "CloudAccount" SET "isAiLogReadEnabled" = TRUE WHERE "_id" = $1"#)
        .bind(world.account_id)
        .execute(&world.pool)
        .await?;
    let outcome = world.read(&command).await;
    assert!(outcome.ok, "{outcome:?}");
    let text = &outcome.output;
    assert!(first_line(text).ends_with(&format!(
        "(Log Analytics query): log lines of App Service or Function App {SITE_SAID}, the last 15 minutes, containing \"pool\", newest first"
    )), "{text}");
    assert!(text.contains("lines (2):\n- 2026-12-18T09:59:59.250Z [AppServiceHTTPLogs] GET /checkout 503 | Level=Warning\n- 2026-12-18T09:59:58.001Z [AppServiceConsoleLogs] panic: pool exhausted"), "{text}");
    assert!(
        text.contains(
            "query: search 'pool' | where TimeGenerated > ago(15m) | top 50 by TimeGenerated desc"
        ),
        "{text}"
    );
    let asked = world.asked();
    let query = asked.last().ok_or("no log query")?;
    assert_eq!(query.method, "POST");
    assert_eq!(query.authorization, "Bearer logs-token-0123456789");
    let body: Value = serde_json::from_str(&query.body)?;
    assert_eq!(body["timespan"], json!("PT15M"));
    Ok(())
}

#[tokio::test]
async fn a_subscription_the_connection_does_not_read_or_an_expired_secret_is_said_as_such(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let other = world(pool.clone(), "99999999-2222-4333-8444-555555555555").await?;
    let outcome = other.read(&format!("cloud describe {SITE}")).await;
    assert!(!outcome.ok);
    assert!(
        outcome
            .error_message
            .as_deref()
            .is_some_and(|said| said.contains(SUBSCRIPTION) && said.contains("subscription")),
        "{outcome:?}"
    );
    assert!(other.asked().is_empty());
    let _ = other.connection_id;
    let world = world(pool, &format!("{} other", SUBSCRIPTION.to_uppercase())).await?;
    *world.fake.expired_secret.lock() = true;
    let outcome = world.read(&format!("cloud describe {SITE}")).await;
    assert!(!outcome.ok);
    let said = outcome.error_message.unwrap_or_default();
    assert!(said.contains("The app's client secret has expired. Run the setup command again and paste what it prints."), "{said}");
    assert!(!said.contains(CLIENT_SECRET));
    Ok(())
}

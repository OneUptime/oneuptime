//! "Test connection" of each cloud, from what the clouds answer: how many resources of which
//! types in which Regions it counts, what it says of an account with none, and what of a sign-in
//! that may read nothing.

use super::cloud::test_cloud_connection;
use super::*;
use crate::cloud_connections::cloud_settings::tests::fresh_private_key;
use crate::cloud_savings::aws::{external_id_for_project, AwsKeys};
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::Router;
use parking_lot::Mutex;
use std::collections::HashMap;
use tokio::net::TcpListener;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ROLE: &str = "arn:aws:iam::123456789012:role/OneUptimeReadOnly";
const TENANT: &str = "11111111-2222-3333-4444-555555555555";
const VM_CPU: &str = "compute.googleapis.com/instance/cpu/utilization";
const SQL_CPU: &str = "cloudsql.googleapis.com/database/cpu/utilization";

/// The three clouds at one local address: what each answers, and what it was asked.
#[derive(Default)]
struct FakeClouds {
    external_id: String,
    answers: Mutex<HashMap<String, (StatusCode, String)>>,
    asked: Mutex<Vec<String>>,
}

/// A field of a form or of a query.
fn field(of: &str, name: &str) -> String {
    url::form_urlencoded::parse(of.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default()
}

/// What a request asks, in words: `AssumeRole`, `ListMetrics eu-west-1 AWS/EC2`,
/// `timeSeries shop-prod compute.googleapis.com/instance/cpu/utilization`, or its path.
fn words_of(uri: &Uri, body: &str) -> String {
    let path = uri.path();
    if path.starts_with("/aws/sts/") {
        return field(body, "Action");
    }
    if let Some(region) = path.strip_prefix("/aws/monitoring/") {
        let request: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let namespace = request["Namespace"].as_str().unwrap_or_default();
        return format!("ListMetrics {} {namespace}", region.trim_end_matches('/'));
    }
    let project = path.strip_prefix("/gcp-monitoring/projects/");
    if let Some(project) = project.and_then(|rest| rest.strip_suffix("/timeSeries")) {
        let filter = field(uri.query().unwrap_or_default(), "filter");
        let metric = filter.split('"').nth(1).unwrap_or_default();
        return format!("timeSeries {project} {metric}");
    }
    path.to_string()
}

impl FakeClouds {
    /// What was said for this request, or for all that begin with the same words.
    fn said_of(&self, asked: &str) -> Option<(StatusCode, String)> {
        let answers = self.answers.lock();
        let mut words = asked;
        loop {
            if let Some(answer) = answers.get(words) {
                return Some(answer.clone());
            }
            (words, _) = words.rsplit_once(' ')?;
        }
    }

    fn answer(&self, uri: &Uri, body: &str) -> (StatusCode, String) {
        let asked = words_of(uri, body);
        self.asked.lock().push(asked.clone());
        // The role lets in the project alone, by its external id.
        let is_strangers = asked == "AssumeRole" && field(body, "ExternalId") != self.external_id;
        if let Some(answer) = self.said_of(&asked).filter(|_| !is_strangers) {
            return answer;
        }
        let answer = match asked.as_str() {
            "AssumeRole" if is_strangers => {
                let denied = "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Not authorized to perform sts:AssumeRole</Message></Error></ErrorResponse>";
                return (StatusCode::FORBIDDEN, denied.to_string());
            }
            "AssumeRole" => "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIAEXAMPLE</AccessKeyId><SecretAccessKey>a made-up secret</SecretAccessKey><SessionToken>a made-up token</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>".to_string(),
            "GetCallerIdentity" => "<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:sts::123456789012:assumed-role/OneUptimeReadOnly/OneUptime</Arn><Account>123456789012</Account></GetCallerIdentityResult></GetCallerIdentityResponse>".to_string(),
            "/gcp-token" => json!({ "access_token": "a made-up token", "expires_in": 3600 }).to_string(),
            path if path.starts_with("/azure-login/") => {
                json!({ "access_token": "a made-up token", "expires_in": 3600 }).to_string()
            }
            // No metric, no series, no subscription, no resource.
            _ => "{}".to_string(),
        };
        (StatusCode::OK, answer)
    }
}

/// A project, and the clouds that its connections are to.
struct World {
    fake: Arc<FakeClouds>,
    clouds: Clouds,
    project_id: Uuid,
}

impl World {
    async fn new() -> TestResult<Self> {
        let project_id = Uuid::new_v4();
        let fake = Arc::new(FakeClouds {
            external_id: external_id_for_project(&project_id.to_string()),
            ..FakeClouds::default()
        });
        let app = Router::new()
            .fallback(
                |State(fake): State<Arc<FakeClouds>>, uri: Uri, body: String| async move {
                    fake.answer(&uri, &body)
                },
            )
            .with_state(Arc::clone(&fake));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            fake,
            clouds: clouds_at(&base)?,
            project_id,
        })
    }

    /// What the clouds answer from now on to a request, or to every one that begins with these
    /// words.
    fn answers(&self, asked: &str, body: impl std::fmt::Display) {
        self.refuses(asked, StatusCode::OK, body);
    }

    fn refuses(&self, asked: &str, status: StatusCode, body: impl std::fmt::Display) {
        let answer = (status, body.to_string());
        self.fake.answers.lock().insert(asked.to_string(), answer);
    }

    async fn test(&self, provider: &str, config: Value, secrets: Value) -> Value {
        test_at(&self.clouds, self.project_id, provider, config, secrets).await
    }

    async fn test_role(&self, more: Value) -> Value {
        let mut config = json!({ "authMethod": "aws-role", "roleArn": ROLE });
        merge(&mut config, more);
        self.test("aws", config, json!({})).await
    }

    async fn test_app(&self) -> Value {
        let config = json!({ "tenantId": TENANT, "clientId": TENANT });
        let secrets = json!({ "clientSecret": "a made-up secret" });
        self.test("azure", config, secrets).await
    }

    async fn test_service_account(&self, config: Value, key: &str) -> Value {
        let secrets = json!({ "serviceAccountJson": key });
        self.test("gcp", config, secrets).await
    }
}

fn clouds_at(base: &str) -> Result<Clouds, String> {
    let keys = AwsKeys {
        access_key_id: "AKIAEXAMPLE".to_string(),
        secret_access_key: "a made-up secret".to_string(),
        session_token: None,
    };
    Clouds::local(base, keys)
}

fn merge(config: &mut Value, more: Value) {
    if let (Some(config), Value::Object(more)) = (config.as_object_mut(), more) {
        config.extend(more);
    }
}

async fn test_at(
    clouds: &Clouds,
    project_id: Uuid,
    provider: &str,
    config: Value,
    secrets: Value,
) -> Value {
    let object = |value: Value| value.as_object().cloned().unwrap_or_default();
    let settings = ConnectionSettings {
        project_id,
        connection_id: Uuid::nil(),
        provider: provider.to_string(),
        config: object(config),
        secrets: object(secrets),
    };
    test_cloud_connection(clouds, &settings, false, Instant::now()).await
}

fn message_of(answer: &Value) -> &str {
    answer["message"].as_str().unwrap_or_default()
}

/// That a test failed, for this reason and with these words among its own.
fn assert_failed(answer: &Value, kind: &str, words: &str) {
    assert_eq!(answer["status"], "fail", "{answer}");
    assert_eq!(answer["failureKind"], kind, "{answer}");
    assert!(message_of(answer).contains(words), "{answer}");
    assert_eq!(answer["resourceCount"], 0, "{answer}");
}

/// CloudWatch's list of a metric: a series of each of these resources.
fn metrics(namespace: &str, dimension: &str, resources: &[&str]) -> Value {
    let series: Vec<Value> = resources
        .iter()
        .map(|resource| {
            json!({
                "Namespace": namespace,
                "MetricName": "CPUUtilization",
                "Dimensions": [{ "Name": dimension, "Value": resource }],
            })
        })
        .collect();
    json!({ "Metrics": series })
}

/// How AWS answers a Region that the account has not enabled.
fn not_enabled() -> Value {
    json!({
        "__type": "com.amazon.coral.service#UnrecognizedClientException",
        "message": "The security token included in the request is invalid.",
    })
}

#[tokio::test]
async fn a_test_counts_what_reports_to_cloudwatch() -> TestResult {
    let world = World::new().await?;
    let instances = metrics("AWS/EC2", "InstanceId", &["i-0a1", "i-0b2"]);
    world.answers("ListMetrics us-east-1 AWS/EC2", instances);
    // Not one of the services it asks for in every Region: counted where those have resources.
    let queues = metrics("AWS/SQS", "QueueName", &["orders"]);
    world.answers("ListMetrics us-east-1 AWS/SQS", queues);
    let databases = metrics("AWS/RDS", "DBInstanceIdentifier", &["shop"]);
    world.answers("ListMetrics eu-west-1 AWS/RDS", databases);
    let refusal = not_enabled();
    world.refuses("ListMetrics me-south-1", StatusCode::FORBIDDEN, refusal);

    let answer = world.test_role(json!({})).await;
    assert_eq!(answer["status"], "pass", "{answer}");
    assert_eq!(answer["accounts"], json!(["123456789012"]));
    assert_eq!(answer["resourceCount"], 4, "{answer}");
    assert_eq!(
        answer["resourceTypes"],
        json!([
            { "type": "AWS::EC2::Instance", "count": 2 },
            { "type": "AWS::RDS::DBInstance", "count": 1 },
            { "type": "AWS::SQS::Queue", "count": 1 },
        ])
    );
    assert_eq!(
        answer["regions"],
        json!([{ "region": "us-east-1", "count": 3 }, { "region": "eu-west-1", "count": 1 }])
    );
    assert_eq!(answer["isSample"], true);
    let words =
        "Signed in to AWS account 123456789012 and found 4 resources reporting to CloudWatch.";
    assert_eq!(message_of(&answer), words);
    Ok(())
}

#[tokio::test]
async fn an_account_without_the_common_services_is_counted_as_well() -> TestResult {
    let world = World::new().await?;
    let tables = metrics("AWS/DynamoDB", "TableName", &["carts"]);
    world.answers("ListMetrics ap-southeast-2 AWS/DynamoDB", tables);
    let answer = world.test_role(json!({})).await;
    assert_eq!(answer["status"], "pass", "{answer}");
    let types = json!([{ "type": "AWS::DynamoDB::Table", "count": 1 }]);
    assert_eq!(answer["resourceTypes"], types, "{answer}");
    let regions = json!([{ "region": "ap-southeast-2", "count": 1 }]);
    assert_eq!(answer["regions"], regions, "{answer}");
    Ok(())
}

#[tokio::test]
async fn an_account_with_nothing_in_it_has_no_resources_yet() -> TestResult {
    let world = World::new().await?;
    let answer = world.test_role(json!({ "regions": "us-east-1" })).await;
    assert_eq!(answer["status"], "warn", "{answer}");
    assert!(answer.get("failureKind").is_none(), "{answer}");
    assert_eq!(answer["resourceCount"], 0, "{answer}");
    assert_eq!(answer["resourceTypes"], json!([]), "{answer}");
    assert_eq!(answer["regions"], json!([]), "{answer}");
    let words = "Signed in to AWS account 123456789012, but found no resources reporting to CloudWatch in the last three hours.";
    assert_eq!(message_of(&answer), words);
    Ok(())
}

#[tokio::test]
async fn a_role_or_key_that_may_read_nothing_fails() -> TestResult {
    let world = World::new().await?;
    let denied = json!({
        "__type": "AccessDenied",
        "message": "User: arn:aws:sts::123456789012:assumed-role/OneUptimeReadOnly/OneUptime is not authorized to perform: cloudwatch:ListMetrics",
    });
    world.refuses("ListMetrics", StatusCode::FORBIDDEN, denied);
    let answer = world.test_role(json!({})).await;
    assert_failed(&answer, "permission", "cloudwatch:ListMetrics");

    let config = json!({ "authMethod": "aws-access-key", "accessKeyId": "AKIAEXAMPLE" });
    let secrets = json!({ "secretAccessKey": "a made-up secret" });
    let answer = world.test("aws", config, secrets).await;
    assert_failed(&answer, "permission", "cloudwatch:ListMetrics");
    Ok(())
}

#[tokio::test]
async fn a_region_that_cannot_be_read_is_named() -> TestResult {
    let world = World::new().await?;
    let instances = metrics("AWS/EC2", "InstanceId", &["i-0a1"]);
    world.answers("ListMetrics us-east-1 AWS/EC2", instances);
    let refusal = not_enabled();
    world.refuses("ListMetrics me-south-1", StatusCode::FORBIDDEN, refusal);
    let regions = json!({ "regions": "us-east-1, me-south-1" });
    let answer = world.test_role(regions).await;
    assert_eq!(answer["status"], "pass", "{answer}");
    let words = "Signed in to AWS account 123456789012 and found 1 resource reporting to CloudWatch. Could not read me-south-1: the Region is not enabled for the account, or could not be reached.";
    assert_eq!(message_of(&answer), words);

    // The connection names no other Region.
    let answer = world.test_role(json!({ "regions": "me-south-1" })).await;
    assert_failed(&answer, "authentication", "security token");
    Ok(())
}

#[tokio::test]
async fn a_test_of_an_aws_organization_says_how_many_accounts_it_has() -> TestResult {
    let world = World::new().await?;
    let accounts = "/aws/organizations/us-east-1/";
    let account = |id: &str| json!({ "Id": id, "Name": "Shop", "Status": "ACTIVE" });
    let listed = json!({ "Accounts": [account("123456789012"), account("210987654321")] });
    world.answers(accounts, listed);
    let instances = metrics("AWS/EC2", "InstanceId", &["i-0a1"]);
    world.answers("ListMetrics us-east-1 AWS/EC2", instances);
    let organization = json!({ "readScope": "organization", "regions": "us-east-1" });
    let answer = world.test_role(organization.clone()).await;
    assert_eq!(answer["status"], "pass", "{answer}");
    let words =
        "The organization has 2 accounts; each is read through the role the StackSet puts in it.";
    assert!(message_of(&answer).ends_with(words), "{answer}");

    let denied = json!({
        "__type": "AccessDeniedException",
        "Message": "You don't have permissions to access this resource.",
    });
    world.refuses(accounts, StatusCode::BAD_REQUEST, denied);
    let answer = world.test_role(organization).await;
    let words = "Signed in to AWS account 123456789012, but the accounts of its organization could not be listed: ";
    assert_failed(&answer, "permission", words);
    Ok(())
}

/// A resource, as Azure lists it.
fn resource(subscription: &str, kind: &str, name: &str, location: &str) -> Value {
    json!({
        "id": format!("/subscriptions/{subscription}/resourceGroups/shop/providers/{kind}/{name}"),
        "name": name,
        "type": kind,
        "location": location,
    })
}

/// Two subscriptions the app may read, and one that is no longer used.
fn subscriptions() -> Value {
    let subscription = |id: &str, name: &str, state: &str| json!({ "subscriptionId": id, "displayName": name, "state": state });
    json!({ "value": [
        subscription("sub-1", "Production", "Enabled"),
        subscription("sub-2", "Data", "Enabled"),
        subscription("sub-3", "Old", "Disabled"),
    ]})
}

/// Azure's answer to an app that may not list a subscription's resources.
fn not_authorized() -> Value {
    json!({ "error": {
        "code": "AuthorizationFailed",
        "message": "The client does not have authorization to perform action 'Microsoft.Resources/subscriptions/resources/read'.",
    }})
}

const OF_SUB_1: &str = "/azure/subscriptions/sub-1/resources";
const OF_SUB_2: &str = "/azure/subscriptions/sub-2/resources";
const VM: &str = "Microsoft.Compute/virtualMachines";
const STORAGE: &str = "Microsoft.Storage/storageAccounts";
/// The inventory lists it; it has no metrics to read.
const SECURITY_GROUP: &str = "Microsoft.Network/networkSecurityGroups";

#[tokio::test]
async fn a_test_counts_the_types_that_oneuptime_reads_of_azure() -> TestResult {
    let world = World::new().await?;
    world.answers("/azure/subscriptions", subscriptions());
    let of_production = json!([
        resource("sub-1", VM, "web-1", "westeurope"),
        resource("sub-1", VM, "web-2", "westeurope"),
        resource("sub-1", SECURITY_GROUP, "web", "westeurope"),
        resource("sub-1", STORAGE, "shopfiles", "northeurope"),
    ]);
    world.answers(OF_SUB_1, json!({ "value": of_production }));
    let of_data = json!([resource("sub-2", VM, "etl", "northeurope")]);
    world.answers(OF_SUB_2, json!({ "value": of_data }));

    let answer = world.test_app().await;
    assert_eq!(answer["status"], "pass", "{answer}");
    assert_eq!(answer["accounts"], json!(["Production", "Data"]));
    assert_eq!(answer["accountIds"], json!(["sub-1", "sub-2"]));
    assert_eq!(answer["resourceCount"], 4, "{answer}");
    let types = json!([{ "type": VM, "count": 3 }, { "type": STORAGE, "count": 1 }]);
    assert_eq!(answer["resourceTypes"], types, "{answer}");
    let regions = json!([
        { "region": "northeurope", "count": 2 },
        { "region": "westeurope", "count": 2 },
    ]);
    assert_eq!(answer["regions"], regions, "{answer}");
    assert_eq!(answer["isSample"], false);
    let words = "Signed in and found 4 resources in 2 subscriptions.";
    assert_eq!(message_of(&answer), words);

    // A list that goes on is looked at as far as its first page.
    let next = world.clouds.endpoints.azure_management(false) + "/subscriptions/sub-2/page-2";
    let page = json!({ "value": of_data, "nextLink": next });
    world.answers(OF_SUB_2, page);
    let answer = world.test_app().await;
    assert_eq!(answer["resourceCount"], 4, "{answer}");
    assert_eq!(answer["isSample"], true, "{answer}");
    Ok(())
}

#[tokio::test]
async fn an_app_that_may_read_no_subscription_fails() -> TestResult {
    let world = World::new().await?;
    let none =
        "The app may read no subscription. Give it the Monitoring Reader role on a subscription.";
    let answer = world.test_app().await;
    assert_failed(&answer, "permission", none);

    // Its lists are refused, and nothing was found.
    world.answers("/azure/subscriptions", subscriptions());
    world.refuses(OF_SUB_1, StatusCode::FORBIDDEN, not_authorized());
    let answer = world.test_app().await;
    let refused = "Microsoft.Resources/subscriptions/resources/read";
    assert_failed(&answer, "permission", refused);

    // One list is refused, and another has something.
    let of_data = json!([resource("sub-2", VM, "etl", "northeurope")]);
    world.answers(OF_SUB_2, json!({ "value": of_data }));
    let answer = world.test_app().await;
    assert_eq!(answer["status"], "pass", "{answer}");
    let words = "Signed in and found 1 resource in 1 subscription. Could not list the resources of subscription sub-1: ";
    assert!(message_of(&answer).starts_with(words), "{answer}");
    assert!(message_of(&answer).contains(refused), "{answer}");
    Ok(())
}

#[tokio::test]
async fn an_azure_subscription_without_types_that_are_read_has_none_yet() -> TestResult {
    let world = World::new().await?;
    world.answers("/azure/subscriptions", subscriptions());
    let of_production = json!([resource("sub-1", SECURITY_GROUP, "web", "westeurope")]);
    world.answers(OF_SUB_1, json!({ "value": of_production }));
    let answer = world.test_app().await;
    assert_eq!(answer["status"], "warn", "{answer}");
    assert!(answer.get("failureKind").is_none(), "{answer}");
    assert_eq!(answer["resourceCount"], 0, "{answer}");
    let words = "Signed in, but found no resources OneUptime reads in 2 subscriptions.";
    assert_eq!(message_of(&answer), words);
    Ok(())
}

/// A service account's key, of the project `shop-prod`.
fn service_account() -> TestResult<String> {
    let key = json!({
        "type": "service_account",
        "project_id": "shop-prod",
        "client_email": "oneuptime@shop-prod.iam.gserviceaccount.com",
        "private_key": fresh_private_key()?,
        "token_uri": "https://oauth2.googleapis.com/token",
    });
    Ok(key.to_string())
}

/// Cloud Monitoring's series of a metric: one of each of these resources.
fn series(metric: &str, resource_type: &str, resources: &[Value]) -> Value {
    let at = "2026-12-01T10:00:00Z";
    let series: Vec<Value> = resources
        .iter()
        .map(|labels| {
            json!({
                "metric": { "type": metric, "labels": {} },
                "resource": { "type": resource_type, "labels": labels },
                "points": [{
                    "interval": { "startTime": at, "endTime": at },
                    "value": { "doubleValue": 0.25 },
                }],
            })
        })
        .collect();
    json!({ "timeSeries": series })
}

fn vm(project: &str, id: &str, zone: &str) -> Value {
    json!({ "project_id": project, "instance_id": id, "zone": zone })
}

/// Google's answer to a service account without a role on the project.
fn permission_denied() -> Value {
    json!({ "error": {
        "code": 403,
        "message": "Permission monitoring.timeSeries.list denied (or the resource may not exist).",
        "status": "PERMISSION_DENIED",
    }})
}

#[tokio::test]
async fn a_test_counts_what_reports_to_cloud_monitoring() -> TestResult {
    let world = World::new().await?;
    let key = service_account()?;
    let vms = [
        vm("shop-prod", "4567", "europe-west1-b"),
        vm("shop-prod", "4568", "us-central1-a"),
    ];
    let vms = series(VM_CPU, "gce_instance", &vms);
    world.answers(&format!("timeSeries shop-prod {VM_CPU}"), vms);
    let database = json!({
        "project_id": "shop-data",
        "database_id": "shop-data:orders",
        "region": "europe-west1",
    });
    let databases = series(SQL_CPU, "cloudsql_database", &[database]);
    world.answers(&format!("timeSeries shop-data {SQL_CPU}"), databases);

    let config = json!({ "projectIds": "shop-prod, shop-data" });
    let answer = world.test_service_account(config.clone(), &key).await;
    assert_eq!(answer["status"], "pass", "{answer}");
    assert_eq!(answer["accounts"], json!(["shop-prod", "shop-data"]));
    assert_eq!(answer["resourceCount"], 3, "{answer}");
    let types = json!([
        { "type": "gce_instance", "count": 2 },
        { "type": "cloudsql_database", "count": 1 },
    ]);
    assert_eq!(answer["resourceTypes"], types, "{answer}");
    let regions = json!([
        { "region": "europe-west1", "count": 2 },
        { "region": "us-central1", "count": 1 },
    ]);
    assert_eq!(answer["regions"], regions, "{answer}");
    let words = "Signed in and found 3 resources reporting to Cloud Monitoring in 2 projects.";
    assert_eq!(message_of(&answer), words);

    // One of the projects may not be read.
    let denied = permission_denied();
    world.refuses("timeSeries shop-prod", StatusCode::FORBIDDEN, &denied);
    world
        .fake
        .answers
        .lock()
        .remove(&format!("timeSeries shop-prod {VM_CPU}"));
    let answer = world.test_service_account(config, &key).await;
    assert_eq!(answer["status"], "pass", "{answer}");
    let words = "Signed in and found 1 resource reporting to Cloud Monitoring in 1 project. Could not read project shop-prod: ";
    assert!(message_of(&answer).starts_with(words), "{answer}");
    let refused = "monitoring.timeSeries.list denied";
    assert!(message_of(&answer).contains(refused), "{answer}");
    Ok(())
}

#[tokio::test]
async fn a_google_cloud_project_with_nothing_in_it_has_no_resources_yet() -> TestResult {
    let world = World::new().await?;
    let key = service_account()?;
    let answer = world.test_service_account(json!({}), &key).await;
    assert_eq!(answer["status"], "warn", "{answer}");
    assert!(answer.get("failureKind").is_none(), "{answer}");
    assert_eq!(answer["resourceCount"], 0, "{answer}");
    assert_eq!(answer["resourceTypes"], json!([]), "{answer}");
    let words = "Signed in to shop-prod, but found no resources reporting to Cloud Monitoring in the last half hour.";
    assert_eq!(message_of(&answer), words);
    Ok(())
}

#[tokio::test]
async fn a_service_account_that_may_read_nothing_fails() -> TestResult {
    let world = World::new().await?;
    let key = service_account()?;
    let denied = permission_denied();
    world.refuses("timeSeries", StatusCode::FORBIDDEN, &denied);
    let answer = world.test_service_account(json!({}), &key).await;
    assert_failed(&answer, "permission", "monitoring.timeSeries.list denied");

    // The project's API is off: what to do about it is said.
    let is_off = json!({ "error": {
        "code": 403,
        "message": "Cloud Monitoring API has not been used in project shop-prod before or it is disabled.",
        "status": "PERMISSION_DENIED",
    }});
    world.refuses("timeSeries", StatusCode::FORBIDDEN, is_off);
    let answer = world.test_service_account(json!({}), &key).await;
    let command = "gcloud services enable monitoring.googleapis.com";
    assert_failed(&answer, "settings", command);
    Ok(())
}

#[tokio::test]
async fn a_test_of_a_google_cloud_organization_says_how_many_projects_it_has() -> TestResult {
    let world = World::new().await?;
    let key = service_account()?;
    let search = "/gcp-resource-manager/projects:search";
    let project = |id: &str| json!({ "projectId": id, "displayName": id, "state": "ACTIVE" });
    let projects = json!({ "projects": [project("shop-prod"), project("shop-data")] });
    world.answers(search, projects);
    let vms = [vm("shop-data", "4567", "europe-west1-b")];
    let vms = series(VM_CPU, "gce_instance", &vms);
    world.answers(&format!("timeSeries shop-data {VM_CPU}"), vms);
    let organization = json!({ "readScope": "organization" });
    let answer = world.test_service_account(organization.clone(), &key).await;
    assert_eq!(answer["status"], "pass", "{answer}");
    let words = "The organization has 2 projects.";
    assert!(message_of(&answer).ends_with(words), "{answer}");

    world.answers(search, json!({}));
    let answer = world.test_service_account(organization.clone(), &key).await;
    assert_eq!(answer["accounts"], json!(["shop-prod"]), "{answer}");
    let words = "so the key's own project is read.";
    assert!(message_of(&answer).ends_with(words), "{answer}");

    let denied = permission_denied();
    world.refuses(search, StatusCode::FORBIDDEN, denied);
    let answer = world.test_service_account(organization, &key).await;
    let words = "Signed in, but the projects of the organization could not be listed: ";
    assert_failed(&answer, "permission", words);
    Ok(())
}

#[tokio::test]
async fn a_test_signs_in_anew_every_time() -> TestResult {
    let world = World::new().await?;
    let key = service_account()?;
    world.answers("/azure/subscriptions", subscriptions());
    for _ in 0..2 {
        let answer = world.test_service_account(json!({}), &key).await;
        assert_eq!(answer["status"], "warn", "{answer}");
        assert_eq!(world.test_app().await["status"], "warn");
    }
    let login = format!("/azure-login/{TENANT}/oauth2/v2.0/token");
    let asked = std::mem::take(&mut *world.fake.asked.lock());
    for sign_in in ["/gcp-token", login.as_str()] {
        assert_eq!(asked.iter().filter(|path| *path == sign_in).count(), 2);
    }

    // The keys that signed in a moment ago were taken back.
    let refusal =
        json!({ "error": "invalid_grant", "error_description": "Invalid JWT Signature." });
    world.refuses("/gcp-token", StatusCode::BAD_REQUEST, refusal);
    let answer = world.test_service_account(json!({}), &key).await;
    assert_failed(&answer, "authentication", "Invalid JWT Signature.");
    let refusal = json!({
        "error": "invalid_client",
        "error_description": "AADSTS7000215: a made-up secret is no client secret of the app.",
    });
    world.refuses(&login, StatusCode::UNAUTHORIZED, refusal);
    let answer = world.test_app().await;
    assert_failed(&answer, "authentication", "AADSTS7000215");
    assert!(
        !message_of(&answer).contains("a made-up secret"),
        "{answer}"
    );
    Ok(())
}

/// The words of a refusal decide the kind of failure, and so what the form says to do.
#[tokio::test]
async fn a_refused_sign_in_is_told_by_its_kind() -> TestResult {
    let world = World::new().await?;
    let xml = |code: &str| {
        format!("<ErrorResponse><Error><Code>{code}</Code><Message>No.</Message></Error></ErrorResponse>")
    };
    let status = StatusCode::from_u16;

    // Who a role or a key is.
    for (code, body, kind) in [
        (403, xml("AccessDenied"), "permission"),
        (401, String::new(), "authentication"),
        (403, String::new(), "permission"),
        (429, xml("ThrottlingException"), "rate-limited"),
        (500, String::new(), "unavailable"),
        (200, "<GetCallerIdentityResponse/>".to_string(), "settings"),
    ] {
        world.refuses("GetCallerIdentity", status(code)?, body);
        let answer = world.test_role(json!({})).await;
        assert_failed(&answer, kind, "");
    }
    // The role itself.
    for (code, body, kind) in [
        (403, xml("AccessDenied"), "permission"),
        (401, xml("InvalidClientTokenId"), "unavailable"),
        (429, xml("Throttling"), "rate-limited"),
        (500, String::new(), "unavailable"),
    ] {
        world.refuses("AssumeRole", status(code)?, body);
        let answer = world.test_role(json!({})).await;
        assert_failed(&answer, kind, "");
    }

    // An app: its sign-in, and the list of its subscriptions.
    let login = format!("/azure-login/{TENANT}/oauth2/v2.0/token");
    for (path, code, body, kind) in [
        ("/azure/subscriptions", 401, "{}", "authentication"),
        ("/azure/subscriptions", 403, "{}", "permission"),
        ("/azure/subscriptions", 429, "{}", "rate-limited"),
        ("/azure/subscriptions", 500, "{}", "unavailable"),
        (login.as_str(), 429, r#"{"error":"rate"}"#, "rate-limited"),
        (login.as_str(), 500, "{}", "unavailable"),
        (login.as_str(), 200, r#"{"access_token":""}"#, "settings"),
    ] {
        world.refuses(path, status(code)?, body);
        assert_failed(&world.test_app().await, kind, "");
    }

    // A service account: its sign-in, its key, and its metrics.
    let key = service_account()?;
    for (asked, code, body, kind) in [
        ("timeSeries", 500, "{}", "unavailable"),
        ("timeSeries", 429, "{}", "rate-limited"),
        ("/gcp-token", 429, r#"{"error":"quota"}"#, "rate-limited"),
        ("/gcp-token", 500, "{}", "unavailable"),
        ("/gcp-token", 200, r#"{"access_token":""}"#, "settings"),
    ] {
        world.refuses(asked, status(code)?, body);
        let answer = world.test_service_account(json!({}), &key).await;
        assert_failed(&answer, kind, "");
    }
    let no_pem =
        r#"{"client_email":"a@example.com","private_key":"no key","project_id":"shop-prod"}"#;
    for key in ["{bad", no_pem] {
        let answer = world.test_service_account(json!({}), key).await;
        assert_failed(&answer, "settings", "");
    }

    // A cloud that is not there.
    let nowhere = clouds_at("http://127.0.0.1:1")?;
    for (provider, config, secrets) in [
        (
            "aws",
            json!({ "authMethod": "aws-access-key", "accessKeyId": "AKIAEXAMPLE" }),
            json!({ "secretAccessKey": "a made-up secret" }),
        ),
        (
            "aws",
            json!({ "authMethod": "aws-role", "roleArn": ROLE }),
            json!({}),
        ),
        (
            "azure",
            json!({ "tenantId": TENANT, "clientId": TENANT }),
            json!({ "clientSecret": "a made-up secret" }),
        ),
        ("gcp", json!({}), json!({ "serviceAccountJson": key })),
    ] {
        let answer = test_at(&nowhere, world.project_id, provider, config, secrets).await;
        assert_failed(&answer, "unavailable", "");
        assert!(!answer.to_string().contains("a made-up secret"), "{answer}");
    }
    Ok(())
}

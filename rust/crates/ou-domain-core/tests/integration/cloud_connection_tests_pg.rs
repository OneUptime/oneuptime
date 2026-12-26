//! "Test connection" of a connection to a cloud (#17531), with a service of the test's own in
//! place of AWS: what is tried is what a save of the form would store, and what a save would
//! refuse is said without asking the cloud.

use super::leaving_a_project_pg::TestResult;
use super::local_service::LocalService;
use axum::http::StatusCode;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::live_clients::LiveCloudConnectionClient;
use ou_domain_core::state::{CloudConnectionClient, ConnectionTestContext};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

const SECRET: &str = "cloud-connection-tests-secret";
const KEY_ID: &str = "AKIAEXAMPLE123456789";
const WHO_AM_I: &str = "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>123456789012</Account><Arn>arn:aws:iam::123456789012:user/oneuptime</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>";

#[tokio::test]
async fn a_saved_connection_is_tested_with_what_its_form_would_store() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let (project, connection) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', 'acme')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets")
           VALUES ($1, 1, $2, 'Production', 'aws', true, $3, $4)"#,
    )
    .bind(connection)
    .bind(project)
    .bind(json!({
        "authMethod": "aws-role",
        "roleArn": "arn:aws:iam::123456789012:role/OneUptimeReadOnly",
        "regions": "us-east-1",
    }))
    .bind(ou_crypto::encrypt("{}", SECRET))
    .execute(&pool)
    .await?;
    let aws = LocalService::start().await?;
    aws.answer("/aws/sts/us-east-1/", StatusCode::OK, json!(WHO_AM_I));
    // Its one VM is in a Region that the saved connection does not read.
    let vm = json!({
        "Namespace": "AWS/EC2",
        "MetricName": "CPUUtilization",
        "Dimensions": [{ "Name": "InstanceId", "Value": "i-0a1b2c3d4e5f60718" }],
    });
    let listed = json!({ "Metrics": [vm] });
    aws.answer("/aws/monitoring/eu-west-1/", StatusCode::OK, listed);
    let of_the_server = AwsKeys {
        access_key_id: "AKIASERVER".to_string(),
        secret_access_key: "a made-up secret of the server".to_string(),
        session_token: None,
    };
    let client = LiveCloudConnectionClient::new(pool.clone())
        .with_clouds(Clouds::local(&aws.url(""), of_the_server)?)
        .with_encryption_secrets(SECRET, None);
    let ctx = ConnectionTestContext {
        project_id: Some(project.to_string()),
        ..ConnectionTestContext::default()
    };

    // The form was switched to an access key, and its Regions were emptied.
    let mut form = json!({
        "connectionId": connection,
        "config": { "authMethod": "aws-access-key", "accessKeyId": KEY_ID },
        "secrets": { "secretAccessKey": "a made-up secret" },
    });
    let answer = client.test_connection(&ctx, &form).await?;
    assert_eq!(answer["status"], "pass", "{answer}");
    let regions = json!([{ "region": "eu-west-1", "count": 1 }]);
    assert_eq!(answer["regions"], regions, "{answer}");
    let asked = aws.take_asked();
    let sign_ins: Vec<_> = asked
        .iter()
        .filter(|request| request.path.starts_with("/aws/sts/"))
        .map(|request| String::from_utf8_lossy(&request.body))
        .collect();
    assert_eq!(sign_ins.len(), 1, "{sign_ins:?}");
    assert!(sign_ins[0].contains("Action=GetCallerIdentity"));
    for request in &asked {
        let signed = request.headers["authorization"].to_str()?;
        assert!(signed.contains(KEY_ID), "{signed}");
    }

    // Without the key's secret there is nothing to try.
    form["secrets"] = Value::Null;
    let answer = client.test_connection(&ctx, &form).await?;
    let refusal = "Secret access key is required for Amazon Web Services.";
    assert_eq!(answer["status"], "fail", "{answer}");
    assert_eq!(answer["failureKind"], "settings", "{answer}");
    assert_eq!(answer["message"], refusal, "{answer}");

    let mistyped = json!({
        "provider": "aws",
        "config": { "accessKeyId": KEY_ID, "region": "us-east-1" },
        "secrets": { "secretAccessKey": "a made-up secret" },
    });
    let answer = client.test_connection(&ctx, &mistyped).await?;
    let refusal = "Settings contains an unknown setting \"region\" for Amazon Web Services.";
    assert_eq!(answer["message"], refusal, "{answer}");
    assert!(aws.take_asked().is_empty());
    Ok(())
}

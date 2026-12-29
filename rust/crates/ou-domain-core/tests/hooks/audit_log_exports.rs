//! What is saved of an audit log export (#17531): all that its form sends and nothing else, for
//! the destination it was made for. Which settings can work, `ou_model_hooks::audit_log_export`'s
//! own tests ask against Node's answers.

use crate::api::{id_of, ok, Api, Res};
use crate::cloud_connections::google_key;
use chrono::{DateTime, Utc};
use ou_domain_core::cloud_connections::register_connection_and_credential_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};

type TestResult = Res<()>;

const PATH: &str = "audit-log-export";
const TABLE: &str = "AuditLogExport";
const SAS_TOKEN: &str = "sv=2022-11-02&sp=cw&sig=abc123%2Fdef%3D";
const CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----\nTUlJQg==\n-----END CERTIFICATE-----";

async fn started() -> Res<Option<Api>> {
    Api::start(register_connection_and_credential_hooks).await
}

/// An export's credentials as its form sends them: text.
fn sent(config: &Value, secrets: &Value) -> Value {
    json!({ "config": config, "secrets": secrets.to_string() })
}

fn new(destination: &str, config: &Value, secrets: &Value) -> Value {
    let mut export = sent(config, secrets);
    export["destinationType"] = json!(destination);
    export["name"] = json!(format!("Archive on {destination}"));
    export
}

/// The settings and the credentials an export is kept with.
async fn kept(api: &Api, id: &str) -> Res<(Value, Value)> {
    let row = api.saved(TABLE, id).await?;
    let secrets = match row["secrets"].as_str() {
        Some(secrets) => serde_json::from_str(secrets)?,
        None => json!({}),
    };
    Ok((row["config"].clone(), secrets))
}

/// A form leaves out what is empty.
#[tokio::test]
async fn what_is_emptied_in_the_form_of_an_export_is_gone() -> TestResult {
    let api = or_skip!(started().await?);
    let secret_key = json!({ "secretAccessKey": "a made-up secret" });
    let exports = [
        (
            "s3",
            json!({ "bucket": "acme-audit-logs", "accessKeyId": "AKIAEXAMPLE123456789" }),
            json!({ "region": "eu-west-1", "folder": "oneuptime/logs" }),
            secret_key.clone(),
        ),
        (
            "s3-compatible",
            json!({
                "endpoint": "https://minio.example.com:9000",
                "bucket": "audit_logs",
                "accessKeyId": "minio-admin",
            }),
            json!({ "region": "eu-west-1", "folder": "oneuptime/logs" }),
            secret_key,
        ),
        (
            "google-cloud-storage",
            json!({ "bucket": "acme-audit-logs" }),
            json!({ "folder": "oneuptime/logs" }),
            google_key()?,
        ),
        (
            "azure-blob-storage",
            json!({ "accountName": "acmeaudit", "container": "audit-logs" }),
            json!({ "cloud": "usgov", "folder": "oneuptime/logs" }),
            json!({ "sasToken": SAS_TOKEN }),
        ),
        (
            "webhook",
            json!({ "url": "https://siem.example.com/audit" }),
            json!({ "bodyFormat": "ndjson", "headerName": "X-Api-Key" }),
            json!({ "headerValue": "a made-up value", "signingSecret": "a made-up secret" }),
        ),
        (
            "syslog",
            json!({ "host": "syslog.example.com" }),
            json!({ "port": 6515, "framing": "newline", "caCertificate": CERTIFICATE }),
            json!({}),
        ),
    ];
    for (destination, plain, filled, secrets) in exports {
        let mut all = plain.clone();
        for (setting, value) in filled.as_object().ok_or("no settings")? {
            all[setting] = value.clone();
        }
        let id = id_of(&ok(api
            .create(PATH, new(destination, &all, &secrets))
            .await?));
        assert_eq!(
            kept(&api, &id).await?,
            (all, secrets.clone()),
            "{destination}"
        );
        // What stays empty is a credential that is kept: a form cannot show it.
        let mut emptied = plain.clone();
        if let Some(cloud) = filled.get("cloud") {
            emptied["cloud"] = cloud.clone();
        }
        ok(api.update(PATH, &id, sent(&emptied, &json!({}))).await?);
        assert_eq!(
            kept(&api, &id).await?,
            (emptied, secrets.clone()),
            "{destination}"
        );
        // Another cloud is another address, which a credential is entered for again.
        ok(api.update(PATH, &id, sent(&plain, &secrets)).await?);
        assert_eq!(kept(&api, &id).await?, (plain, secrets), "{destination}");
    }
    Ok(())
}

/// Another address asks for the credential, another spelling of the same one does not.
#[tokio::test]
async fn an_exports_credential_goes_only_to_the_address_it_was_entered_for() -> TestResult {
    let api = or_skip!(started().await?);
    let at = |url: &str| json!({ "url": url, "headerName": "X-Api-Key" });
    let header = json!({ "headerValue": "a made-up value" });
    let export = new("webhook", &at("https://siem.example.com/audit"), &header);
    let id = id_of(&ok(api.create(PATH, export).await?));
    let another_spelling = at("https://SIEM.example.com:443/audit/");
    ok(api
        .update(PATH, &id, sent(&another_spelling, &json!({})))
        .await?);
    assert_eq!(kept(&api, &id).await?.1, header);
    let elsewhere = at("https://siem-2.example.com/audit");
    let refusal = "Enter the credential again: a saved credential is only sent to the address it was entered for.";
    api.refuses_updates(PATH, &id, &[(sent(&elsewhere, &json!({})), refusal)])
        .await?;
    let another = json!({ "headerValue": "another made-up value" });
    ok(api.update(PATH, &id, sent(&elsewhere, &another)).await?);
    assert_eq!(kept(&api, &id).await?, (elsewhere, another));
    Ok(())
}

/// A form whose choice was switched may still hold what the first one had.
#[tokio::test]
async fn an_export_keeps_nothing_of_a_choice_it_no_longer_makes() -> TestResult {
    let api = or_skip!(started().await?);
    let by = |authentication: &str| {
        json!({
            "accountName": "acmeaudit",
            "container": "audit-logs",
            "authentication": authentication,
        })
    };
    let (token, key) = (
        json!({ "sasToken": SAS_TOKEN }),
        json!({ "accountKey": "MDEyMzQ1Njc4OWFiY2RlZg==" }),
    );
    let export = new("azure-blob-storage", &by("sas"), &token);
    let id = id_of(&ok(api.create(PATH, export).await?));
    let refusal = "Access key is required for Azure Blob Storage.";
    let without_key = sent(&by("access-key"), &json!({}));
    api.refuses_updates(PATH, &id, &[(without_key, refusal)])
        .await?;
    ok(api.update(PATH, &id, sent(&by("access-key"), &key)).await?);
    assert_eq!(kept(&api, &id).await?, (by("access-key"), key));

    let over_tls = json!({
        "host": "syslog.example.com",
        "protocol": "tls",
        "framing": "newline",
        "caCertificate": CERTIFICATE,
    });
    let id = id_of(&ok(api
        .create(PATH, new("syslog", &over_tls, &json!({})))
        .await?));
    let mut over_udp = over_tls;
    over_udp["protocol"] = json!("udp");
    over_udp["maxMessageSize"] = json!(1400);
    ok(api.update(PATH, &id, sent(&over_udp, &json!({}))).await?);
    let left = json!({ "host": "syslog.example.com", "protocol": "udp", "maxMessageSize": 1400 });
    assert_eq!(kept(&api, &id).await?, (left, json!({})));
    Ok(())
}

#[tokio::test]
async fn an_export_that_cannot_work_is_refused() -> TestResult {
    let api = or_skip!(started().await?);
    let secret = json!({ "secretAccessKey": "a made-up secret" });
    let s3 = json!({ "bucket": "acme-audit-logs", "accessKeyId": "AKIAEXAMPLE123456789" });
    let siem = json!({ "url": "https://siem.example.com/audit" });
    let in_an_hour = Utc::now() + chrono::Duration::hours(1);
    let but = |column: &str, value: Value| {
        let mut export = new("webhook", &siem, &json!({}));
        export[column] = value;
        export
    };
    api.refuses_creates(
        PATH,
        &[
            (
                new("ftp", &json!({}), &json!({})),
                "Destination must be one of: Amazon S3, S3-compatible storage, Google Cloud Storage, Azure Blob Storage, Webhook or Syslog.",
            ),
            (
                new("s3", &json!({ "bucket": "Acme Logs", "accessKeyId": "AKIA" }), &secret),
                "Bucket must be an S3 bucket name: 3 to 63 lowercase letters, digits, dots and hyphens, starting and ending with a letter or digit.",
            ),
            (
                new("s3-compatible", &s3, &secret),
                "Endpoint is required for S3-compatible storage.",
            ),
            (
                new("google-cloud-storage", &json!({ "bucket": "acme" }), &json!({})),
                "Service account key is required for Google Cloud Storage.",
            ),
            (
                new("azure-blob-storage", &json!({ "container": "logs" }), &json!({})),
                "Storage account is required for Azure Blob Storage.",
            ),
            (
                new("webhook", &siem, &json!({ "signingSecret": "short" })),
                "Signing secret must be at least 8 characters long.",
            ),
            (
                new("syslog", &json!({ "host": "syslog.example.com", "port": 0 }), &json!({})),
                "Port must be a whole number from 1 to 65535.",
            ),
            (but("schemaVersion", json!(4)), "Record Version must be 1, 2 or 3."),
            (
                but("startsAt", json!(in_an_hour)),
                "Export From cannot be in the future. Leave it empty to export from now on.",
            ),
        ],
    )
    .await?;

    let id = id_of(&ok(api.create(PATH, new("s3", &s3, &secret)).await?));
    let before = kept(&api, &id).await?;
    let with = |setting: &str, value: &str| {
        let mut config = s3.clone();
        config[setting] = json!(value);
        json!({ "config": config })
    };
    api.refuses_updates(
        PATH,
        &id,
        &[
            (
                json!({ "destinationType": "webhook" }),
                "The destination of an export cannot be changed. Create a new export instead.",
            ),
            (
                json!({ "config": { "accessKeyId": "AKIAEXAMPLE123456789" } }),
                "Bucket is required for Amazon S3.",
            ),
            (
                with("folder", "logs/../.."),
                "Folder cannot hold a \".\" or \"..\" part.",
            ),
            (
                with("endpoint", "https://minio.example.com"),
                "Configuration contains an unknown setting \"endpoint\" for Amazon S3.",
            ),
            (
                json!({ "secrets": r#"{"token":"a made-up token"}"# }),
                "Credentials contains an unknown setting \"token\" for Amazon S3.",
            ),
            (
                json!({ "secrets": r#"{"secretAccessKey":null}"# }),
                "Secret access key is required for Amazon S3.",
            ),
            (
                json!({ "startsAt": null }),
                "Export From needs a date. To export from now on, set it to now.",
            ),
        ],
    )
    .await?;
    assert_eq!(kept(&api, &id).await?, before);
    Ok(())
}

#[tokio::test]
async fn an_export_starts_now_and_in_the_newest_version_unless_somebody_picked_another(
) -> TestResult {
    let api = or_skip!(started().await?);
    let siem = json!({ "url": "https://siem.example.com/audit" });
    let before = Utc::now() - chrono::Duration::seconds(1);
    let id = id_of(&ok(api
        .create(PATH, new("webhook", &siem, &json!({})))
        .await?));
    let row = api.saved(TABLE, &id).await?;
    let starts_at = row["startsAt"].as_str().ok_or("no Export From")?;
    let starts_at = DateTime::parse_from_rfc3339(starts_at)?;
    assert!(starts_at >= before && starts_at <= Utc::now());
    assert_eq!(row["schemaVersion"], 3);

    let mut export = new("webhook", &siem, &json!({}));
    export["name"] = json!("Since January");
    export["startsAt"] = json!("2026-01-31T00:00:00.000Z");
    // As the form's list of versions has it.
    export["schemaVersion"] = json!("2");
    let id = id_of(&ok(api.create(PATH, export).await?));
    let row = api.saved(TABLE, &id).await?;
    let starts_at = row["startsAt"].as_str().ok_or("no Export From")?;
    assert_eq!(
        DateTime::parse_from_rfc3339(starts_at)?,
        DateTime::parse_from_rfc3339("2026-01-31T00:00:00Z")?
    );
    assert_eq!(row["schemaVersion"], 2);
    Ok(())
}

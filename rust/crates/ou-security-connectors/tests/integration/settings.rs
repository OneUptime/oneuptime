//! What a connection's settings are refused for, and how credentials sent by a form are laid over
//! the stored ones (`SecurityEventConnectionService.test.ts`).

use ou_security_connectors::settings::{
    definition_of, merge_secrets, parse_json_object, validate_credentials, validate_poll_interval,
    validate_settings,
};
use ou_security_connectors::testing::{timed_out, FakeApi};
use ou_security_connectors::transport::{ConnectorTransport, GuardedTransport};
use ou_security_connectors::{connector, ConnectorSettings, Provider};
use serde_json::{json, Map, Value};
use std::sync::Arc;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn settings(provider: Provider, config: Value, secrets: Value) -> ConnectorSettings {
    ConnectorSettings {
        provider,
        config: object(config),
        secrets: object(secrets),
        alerting_only: true,
        blocking: None,
    }
}

fn nobody() -> Arc<dyn ConnectorTransport> {
    FakeApi::new(|_, _| Err(timed_out()))
}

#[tokio::test]
async fn settings_are_held_to_the_catalog_and_the_products_own_rules() {
    let falcon =
        |config: Value, secrets: Value| settings(Provider::CrowdStrikeFalcon, config, secrets);
    let secret = json!({ "clientSecret": "s3cret-value" });
    let id = "5c3a1f6e8b7d4c2a";
    for (given, refusal) in [
        (falcon(json!({ "clientId": id, "cloud": "us-1" }), secret.clone()), None),
        (falcon(json!({ "clientId": id, "cloud": "us-1", "blockIndicators": true }), secret.clone()), None),
        (falcon(json!({ "clientId": id }), secret.clone()), Some("Falcon cloud is required for CrowdStrike Falcon.")),
        (falcon(json!({ "clientId": id, "cloud": "mars" }), secret.clone()), Some("Falcon cloud must be one of: us-1, us-2, eu-1, us-gov-1.")),
        (falcon(json!({ "clientID": id, "cloud": "us-1" }), secret.clone()), Some("Configuration contains an unknown setting \"clientID\" for CrowdStrike Falcon.")),
        (falcon(json!({ "clientId": [id], "cloud": "us-1" }), secret.clone()), Some("Configuration setting \"clientId\" must be a string, number or boolean.")),
        (falcon(json!({ "clientId": id, "cloud": "us-1", "blockIndicators": "yes" }), secret.clone()), Some("Block files with CrowdStrike must be true or false.")),
        (falcon(json!({ "clientId": id, "cloud": "us-1" }), json!({ "clientSecret": "  " })), Some("Client secret is required for CrowdStrike Falcon.")),
        (falcon(json!({ "clientId": id, "cloud": "us-1" }), json!({ "clientSecret": "x", "token": "y" })), Some("Credentials contains an unknown setting \"token\" for CrowdStrike Falcon.")),
        // The product's own rules, past the catalog's.
        (falcon(json!({ "clientId": "no good", "cloud": "us-1" }), secret), Some("Client ID must be the Falcon API client ID shown under API clients and keys in the Falcon console.")),
        (settings(Provider::OktaSystemLog, json!({ "orgUrl": "https://user:pass@acme.okta.com" }), json!({ "apiToken": "x" })), Some("Okta organization URL must not embed credentials in the URL.")),
        (settings(Provider::OktaSystemLog, json!({ "orgUrl": "acme" }), json!({ "apiToken": "x" })), Some("Okta organization URL must be an absolute https URL.")),
        (settings(Provider::OktaSystemLog, json!({ "orgUrl": "ftp://acme.okta.com" }), json!({ "apiToken": "x" })), Some("Okta organization URL must be an http or https URL.")),
        // A JSON credential is the text that was pasted, and must be whole.
        (settings(Provider::GoogleWorkspace, json!({ "adminEmail": "admin@example.com" }), json!({ "serviceAccountJson": "{\"client_email\":" })), Some("Service account JSON must be a JSON object.")),
        (settings(Provider::GoogleWorkspace, json!({ "adminEmail": "admin@example.com" }), json!({ "serviceAccountJson": { "client_email": "x" } })), Some("Service account JSON must be sent as JSON text (a string), not as a parsed object.")),
    ] {
        let checked = validate_settings(given, &nobody()).await;
        assert_eq!(checked.err().as_deref(), refusal);
    }
}

#[tokio::test]
async fn an_address_the_server_may_not_call_is_refused_on_the_form() {
    let private: Arc<dyn ConnectorTransport> = Arc::new(GuardedTransport::new(true, "OneUptime"));
    let splunk = |url: &str| {
        settings(
            Provider::SplunkEnterpriseSecurity,
            json!({ "url": url }),
            json!({ "apiToken": "x" }),
        )
    };
    for (url, refusal) in [
        ("https://127.0.0.1:8089", "Data source host 127.0.0.1 is not allowed: loopback address."),
        ("https://10.1.2.3:8089", "Data source host 10.1.2.3 is not allowed: private network address."),
        ("https://[::1]:8089", "Data source host ::1 is not allowed: loopback address."),
        ("https://169.254.169.254", "Data source host 169.254.169.254 is not allowed: link-local address (cloud metadata range)."),
    ] {
        assert_eq!(validate_settings(splunk(url), &private).await.err().as_deref(), Some(refusal));
    }
    // A server that reaches private networks is allowed there, and still not on itself.
    let open: Arc<dyn ConnectorTransport> = Arc::new(GuardedTransport::new(false, "OneUptime"));
    assert!(validate_settings(splunk("https://10.1.2.3:8089"), &open)
        .await
        .is_ok());
    assert!(validate_settings(splunk("https://127.0.0.1:8089"), &open)
        .await
        .is_err());
}

#[test]
fn a_form_still_being_filled_in_needs_its_credentials_alone() {
    let cloudflare = |secrets| settings(Provider::Cloudflare, json!({}), secrets);
    assert!(validate_credentials(cloudflare(json!({ "apiToken": "x" }))).is_ok());
    assert_eq!(
        validate_credentials(cloudflare(json!({}))).err().as_deref(),
        Some("API token is required for Cloudflare.")
    );
}

#[test]
fn credentials_a_form_sends_are_laid_over_the_stored_ones() {
    let aws = Provider::AwsSecurityHub.definition();
    let stored = object(json!({ "secretAccessKey": "old", "sessionToken": "stale" }));
    let config = object(json!({ "region": "us-east-1", "accessKeyId": "ASIAIOSFODNN7EXAMPLE" }));
    for (provided, merged) in [
        (
            json!({}),
            json!({ "secretAccessKey": "old", "sessionToken": "stale" }),
        ),
        (
            json!({ "secretAccessKey": "new", "sessionToken": "" }),
            json!({ "secretAccessKey": "new", "sessionToken": "stale" }),
        ),
        // Without null, a stale session token would go on being sent with a new key.
        (
            json!({ "sessionToken": null }),
            json!({ "secretAccessKey": "old" }),
        ),
    ] {
        assert_eq!(
            merge_secrets(aws, &config, &stored, &object(provided)),
            Ok(object(merged))
        );
    }
    assert_eq!(
        merge_secrets(
            aws,
            &config,
            &stored,
            &object(json!({ "sesionToken": null }))
        ),
        Err(
            "Credentials contains an unknown setting \"sesionToken\" for AWS Security Hub."
                .to_owned()
        )
    );
}

#[test]
fn a_requests_objects_provider_and_interval_are_read_as_a_save_reads_them() {
    assert_eq!(parse_json_object(None, "Configuration"), Ok(Map::new()));
    assert_eq!(
        parse_json_object(Some(&json!("")), "Configuration"),
        Ok(Map::new())
    );
    assert_eq!(
        parse_json_object(Some(&json!("{\"a\":1}")), "Configuration"),
        Ok(object(json!({ "a": 1 })))
    );
    for wrong in [json!("[1]"), json!([1]), json!(7), json!("nope")] {
        assert_eq!(
            parse_json_object(Some(&wrong), "Credentials"),
            Err("Credentials must be a JSON object.".to_owned())
        );
    }
    assert_eq!(
        definition_of(Some(&json!("okta"))).map(|d| d.title),
        Ok("Okta System Log")
    );
    for wrong in [None, Some(json!("Okta")), Some(json!(7))] {
        assert_eq!(
            definition_of(wrong.as_ref()).err().as_deref(),
            Some("Provider must be one of the supported security event connectors.")
        );
    }
    for (interval, is_allowed) in [
        (None, true),
        (Some(json!(1)), true),
        (Some(json!(1440)), true),
        (Some(json!(0)), false),
        (Some(json!(2.5)), false),
        (Some(json!("5")), false),
        (Some(Value::Null), false),
    ] {
        assert_eq!(
            validate_poll_interval(interval.as_ref()).is_ok(),
            is_allowed,
            "{interval:?}"
        );
    }
}

#[test]
fn every_product_of_the_catalog_is_read_by_its_own_connector() {
    // Google SecOps was the last whose connections were refused for their product.
    for (provider, name) in [
        (Provider::MicrosoftSentinel, "MicrosoftSentinelConnector"),
        (
            Provider::MicrosoftDefenderXdr,
            "MicrosoftDefenderXdrConnector",
        ),
        (Provider::CrowdStrikeFalcon, "CrowdStrikeFalconConnector"),
        (Provider::SplunkEnterpriseSecurity, "SplunkConnector"),
        (Provider::ElasticSecurity, "ElasticSecurityConnector"),
        (Provider::AwsSecurityHub, "AwsSecurityHubConnector"),
        (Provider::OktaSystemLog, "OktaConnector"),
        (Provider::MicrosoftEntraId, "MicrosoftEntraIdConnector"),
        (Provider::GoogleWorkspace, "GoogleWorkspaceConnector"),
        (Provider::Cloudflare, "CloudflareConnector"),
        // A product that sends its alerts is only tested.
        (Provider::CrowdSec, "CrowdSecConnector"),
        (Provider::NeuVector, "NeuVectorConnector"),
        (Provider::GoogleSecOps, "GoogleSecOpsConnector"),
    ] {
        let read = format!("{:?}", connector(provider, nobody()));
        assert!(read.starts_with(name), "{provider:?}: {read}");
    }
    assert_eq!(Provider::ALL.len(), 13);
}

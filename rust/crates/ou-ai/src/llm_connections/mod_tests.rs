use std::collections::BTreeMap;

use async_trait::async_trait;
use chrono::Utc;
use ou_security_connectors::catalog::{ConnectorField, FieldKind};
use ou_security_connectors::{ConnectorTransport, HttpRequest, HttpResponse, TransportError};
use serde_json::{json, Map, Value};

use super::test_results::TestStatus;
use super::{
    guarded_transport, merge_secrets, read_setting, test_connection, validate_settings,
    with_defaults, ConnectionKind, Settings, TestedProvider,
};

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[derive(Debug)]
struct StubTransport {
    body: String,
    status: u16,
}

#[async_trait]
impl ConnectorTransport for StubTransport {
    async fn send(&self, _req: HttpRequest) -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse::new(
            self.status,
            self.body.clone(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn llm_connections_mod_helpers_validation_merge_and_test_dispatch() {
    let _transport = guarded_transport(true, "1.0.0");

    // TestedProvider metadata for every variant
    for raw in [
        "openai",
        "anthropic",
        "azure-openai",
        "google-vertex-ai",
        "aws-bedrock",
        "cursor",
        "claude-enterprise",
        "microsoft-365-copilot",
    ] {
        let p = TestedProvider::of(raw);
        assert!(p.is_some());
        if let Some(p) = p {
            assert_eq!(p.as_str(), raw);
            assert!(!p.title().is_empty());
            let _ = p.kind();
            let _ = p.config_fields();
            let _ = p.secret_fields();
            let _ = p.cost_is_estimated();
        }
    }
    assert_eq!(TestedProvider::of("unknown"), None);
    assert_eq!(
        TestedProvider::ClaudeEnterprise.kind(),
        ConnectionKind::CompanyTool
    );
    assert_eq!(
        TestedProvider::OpenAi.kind(),
        ConnectionKind::ProviderAccount
    );

    // Settings Debug redaction + secret_values + read_setting (number, bool, string, null)
    let settings = Settings {
        provider: TestedProvider::OpenAi,
        config: obj(json!({ "n": 42, "b": true, "s": "  hi ", "arr": [] })),
        secrets: obj(json!({ "adminKey": "sk-admin-secret-123", "empty": "" })),
    };
    let dbg = format!("{settings:?}");
    assert!(dbg.contains("OpenAi"));
    assert!(!dbg.contains("sk-admin-secret-123"));
    assert_eq!(settings.secret_values(), vec!["sk-admin-secret-123"]);
    assert_eq!(settings.config_text("n"), "42");
    assert_eq!(settings.config_text("b"), "true");
    assert_eq!(settings.config_text("s"), "hi");
    assert_eq!(settings.config_text("arr"), "");
    assert_eq!(read_setting(&settings.config, "missing"), "");

    // validate_settings error + success
    assert!(validate_settings(
        TestedProvider::OpenAi,
        Map::new(),
        obj(json!({ "adminKey": "bad-key" })),
        true
    )
    .is_err());
    assert!(validate_settings(
        TestedProvider::OpenAi,
        Map::new(),
        obj(json!({ "adminKey": "sk-admin-valid-key-123456" })),
        true
    )
    .is_ok());

    // merge_secrets: replace, keep on empty string, remove known on null, remove stored on null, reject unknown null
    let stored = obj(json!({ "adminKey": "old", "legacy": "x" }));
    let merged = merge_secrets(
        TestedProvider::OpenAi,
        &stored,
        &obj(json!({ "adminKey": "", "legacy": null })),
    );
    assert!(merged.is_ok());
    if let Ok(m) = merged {
        assert_eq!(m.get("adminKey"), Some(&json!("old")));
        assert!(!m.contains_key("legacy"));
    }
    let unknown_null = merge_secrets(
        TestedProvider::OpenAi,
        &Map::new(),
        &obj(json!({ "bogus": null })),
    );
    assert!(unknown_null.is_err());

    // test_connection: invalid settings -> fail without network; provider dispatch errors
    let transport = StubTransport {
        status: 401,
        body: r#"{"error":"unauthorized"}"#.to_string(),
    };
    let now = Utc::now();

    let invalid = Settings {
        provider: TestedProvider::OpenAi,
        config: Map::new(),
        secrets: obj(json!({ "adminKey": "not-admin" })),
    };
    let res = test_connection(&invalid, &transport, now, None).await;
    assert_eq!(res.status, TestStatus::Fail);

    // Azure, Vertex, Bedrock, OpenAI, Anthropic, Cursor, ClaudeEnterprise, Copilot test_connection
    let azure = Settings {
        provider: TestedProvider::AzureOpenAi,
        config: obj(json!({
            "tenantId": "11111111-1111-1111-1111-111111111111",
            "clientId": "22222222-2222-2222-2222-222222222222",
            "subscriptionId": "33333333-3333-3333-3333-333333333333",
            "cloud": "public"
        })),
        secrets: obj(json!({ "clientSecret": "secret-val" })),
    };
    assert_eq!(
        test_connection(&azure, &transport, now, None).await.status,
        TestStatus::Fail
    );

    let bedrock = Settings {
        provider: TestedProvider::AwsBedrock,
        config: obj(json!({ "accessKeyId": "AKIAIOSFODNN7EXAMPLE", "regions": "us-east-1" })),
        secrets: obj(json!({ "secretAccessKey": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY" })),
    };
    assert_eq!(
        test_connection(&bedrock, &transport, now, None)
            .await
            .status,
        TestStatus::Fail
    );

    let openai = Settings {
        provider: TestedProvider::OpenAi,
        config: Map::new(),
        secrets: obj(json!({ "adminKey": "sk-admin-valid-key-123456" })),
    };
    assert_eq!(
        test_connection(&openai, &transport, now, None).await.status,
        TestStatus::Fail
    );

    let anthropic = Settings {
        provider: TestedProvider::Anthropic,
        config: Map::new(),
        secrets: obj(json!({ "adminKey": "sk-ant-admin-valid-key-123456" })),
    };
    assert_eq!(
        test_connection(&anthropic, &transport, now, None)
            .await
            .status,
        TestStatus::Fail
    );

    let cursor = Settings {
        provider: TestedProvider::Cursor,
        config: Map::new(),
        secrets: obj(json!({ "apiKey": "key_1234567890" })),
    };
    assert_eq!(
        test_connection(&cursor, &transport, now, None).await.status,
        TestStatus::Fail
    );

    let claude_ent = Settings {
        provider: TestedProvider::ClaudeEnterprise,
        config: Map::new(),
        secrets: obj(json!({ "complianceAccessKey": "sk-ant-api01-valid-key" })),
    };
    assert_eq!(
        test_connection(&claude_ent, &transport, now, None)
            .await
            .status,
        TestStatus::Fail
    );

    let copilot = Settings {
        provider: TestedProvider::Microsoft365Copilot,
        config: obj(json!({
            "tenantId": "11111111-1111-1111-1111-111111111111",
            "clientId": "22222222-2222-2222-2222-222222222222",
            "cloud": "public"
        })),
        secrets: obj(json!({ "clientSecret": "secret-val" })),
    };
    assert_eq!(
        test_connection(&copilot, &transport, now, None)
            .await
            .status,
        TestStatus::Fail
    );
}

/// The services and the fields of the Dashboard's forms, written by
/// `RustConnectionFieldsGuard.test.ts`.
const FORMS: &str = include_str!("../../tests/fixtures/llm_connection_fields.json");

#[test]
fn a_connection_has_the_settings_of_its_form() -> Result<(), Box<dyn std::error::Error>> {
    let forms: Vec<Value> = serde_json::from_str(FORMS)?;
    assert_eq!(forms.len(), 8);
    for form in &forms {
        let service = form["of"].as_str().and_then(TestedProvider::of);
        let service = service.ok_or(format!("{} is not known", form["of"]))?;
        let defaults = with_defaults(service, Map::new());
        let fields = |fields: &[ConnectorField]| -> Vec<Value> {
            fields
                .iter()
                .map(|field| {
                    let default = defaults.get(field.key);
                    json!({
                        "key": field.key,
                        "title": field.title,
                        "kind": match field.kind {
                            FieldKind::Dropdown(options) => json!(options),
                            kind => json!(format!("{kind:?}").to_lowercase()),
                        },
                        "isNeeded": field.required && default.is_none(),
                        "default": default,
                        "signsInWith": [],
                    })
                })
                .collect()
        };
        let here = json!({
            "of": service.as_str(),
            "title": service.title(),
            "signsInWith": [],
            "settings": fields(service.config_fields()),
            "credentials": fields(service.secret_fields()),
        });
        assert_eq!(here, *form);
    }
    Ok(())
}

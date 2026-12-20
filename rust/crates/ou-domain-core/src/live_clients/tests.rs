use super::*;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::KeySize;

#[test]
fn secret_scrubbing_redacts_api_keys() {
    let scrubbed = scrub_secrets(
        "request failed with key super-secret-key-1234",
        &["super-secret-key-1234"],
    );
    assert!(!scrubbed.contains("super-secret-key-1234"));
    assert!(scrubbed.contains("[REDACTED]"));
}

#[test]
fn cloud_settings_validation_accepts_dashboard_fields_and_rejects_malformed() {
    assert!(validate_cloud_test_settings("aws", &json!({ "roleArn": "bad" }), &json!({})).is_err());
    assert!(validate_cloud_test_settings(
        "aws",
        &json!({ "roleArn": "arn:aws:iam::123456789012:role/OneUptime" }),
        &json!({})
    )
    .is_ok());
    // Dashboard sends accessKeyId in config, secretAccessKey in secrets!
    assert!(validate_cloud_test_settings(
        "aws",
        &json!({ "accessKeyId": "AKIA1234567890123456" }),
        &json!({ "secretAccessKey": "super-secret" })
    )
    .is_ok());
    assert!(validate_cloud_test_settings(
        "azure",
        &json!({ "tenantId": "bad", "clientId": "11111111-1111-4111-8111-111111111111" }),
        &json!({ "clientSecret": "sec" })
    )
    .is_err());
    assert!(validate_cloud_test_settings(
        "azure",
        &json!({ "tenantId": "contoso.onmicrosoft.com", "clientId": "11111111-1111-4111-8111-111111111111" }),
        &json!({ "clientSecret": "sec" })
    )
    .is_ok());
    // Dashboard sends serviceAccountJson in secrets!
    assert!(validate_cloud_test_settings(
        "gcp",
        &json!({}),
        &json!({ "serviceAccountJson": "{}" })
    )
    .is_err());
    assert!(validate_cloud_test_settings(
        "gcp",
        &json!({}),
        &json!({ "serviceAccountJson": r#"{"client_email":"sa@p.iam.gserviceaccount.com","private_key":"-----BEGIN PRIVATE KEY-----\nabc"}"# })
    )
    .is_ok());
    // Reject non-Google token_uri (SSRF guard)
    assert!(validate_cloud_test_settings(
        "gcp",
        &json!({}),
        &json!({ "serviceAccountJson": r#"{"client_email":"sa@p.iam.gserviceaccount.com","private_key":"k","token_uri":"https://evil.example/token"}"# })
    )
    .is_err());
}

#[test]
fn decrypt_secrets_text_handles_encrypted_and_plaintext_json() -> Result<(), DomainError> {
    let encrypted = ou_crypto::encrypt(r#"{"apiKey":"meraki-secret-123"}"#, "test-enc-key");
    let decrypted = decrypt_secrets_text(&encrypted, Some("test-enc-key"), None)?;
    assert_eq!(
        decrypted.get("apiKey").and_then(Value::as_str),
        Some("meraki-secret-123")
    );

    let plain = decrypt_secrets_text(r#"{"apiKey":"plain-key"}"#, Some("test-enc-key"), None)?;
    assert_eq!(
        plain.get("apiKey").and_then(Value::as_str),
        Some("plain-key")
    );
    Ok(())
}

#[test]
fn gcp_rsa_jwt_signing_works_with_generated_pkcs8_pem() -> Result<(), Box<dyn std::error::Error>> {
    let kp = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa keygen failed")?;
    let der = kp.as_der().map_err(|_| "der export failed")?;
    let pem = format!(
        "-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----",
        BASE64_STD.encode(der.as_ref())
    );
    let jwt = sign_gcp_service_account_jwt(
        "sa@demo.iam.gserviceaccount.com",
        &pem,
        "https://oauth2.googleapis.com/token",
        "https://www.googleapis.com/auth/monitoring.read",
        1_700_000_000,
    )?;
    assert_eq!(jwt.split('.').count(), 3);
    Ok(())
}

#[test]
fn meraki_regions_map_all_five_partitions() {
    assert_eq!(
        meraki_region_spec("global").map(|r| r.api_base_url),
        Some("https://api.meraki.com/api/v1")
    );
    assert_eq!(
        meraki_region_spec("canada").map(|r| r.api_base_url),
        Some("https://api.meraki.ca/api/v1")
    );
    assert_eq!(
        meraki_region_spec("china").map(|r| r.api_base_url),
        Some("https://api.meraki.cn/api/v1")
    );
    assert_eq!(
        meraki_region_spec("india").map(|r| r.api_base_url),
        Some("https://api.meraki.in/api/v1")
    );
    assert_eq!(
        meraki_region_spec("us-fedramp").map(|r| r.api_base_url),
        Some("https://api.gov-meraki.com/api/v1")
    );
    assert!(meraki_region_spec("mars").is_none());
}

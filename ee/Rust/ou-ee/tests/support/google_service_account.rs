//! A Google service account's JSON key, as Google Cloud gives it for download,
//! holding a key the test made.

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::signature::RsaKeyPair;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use serde_json::json;

/// The key file of `client_email`, holding `key` in PKCS#8.
pub fn service_account_key(
    key: &RsaKeyPair,
    client_email: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let der = key.as_der().map_err(|_| "pkcs8")?;
    let body = BASE64_STD.encode(der.as_ref());
    let lines: Vec<String> = body
        .as_bytes()
        .chunks(64)
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect();
    let pem = format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n"),
        label = "PRIVATE KEY"
    );
    Ok(json!({
        "type": "service_account",
        "client_email": client_email,
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

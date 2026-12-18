//! AWS Signature Version 4, as Node signs a request (`AwsSecurityHubClient.signRequest`):
//! what Amazon SES, AWS STS and AWS Security Hub are asked with
//! (<https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html>).

use aws_lc_rs::hmac as lc_hmac;
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

/// One request to sign with AWS Signature Version 4.
#[derive(Debug, Clone, Copy)]
pub struct AwsSignInput<'a> {
    /// `POST`, `GET`...
    pub method: &'a str,
    /// The host the request is for.
    pub host: &'a str,
    /// Its path.
    pub path: &'a str,
    /// Its query parameters.
    pub query: &'a [(&'a str, &'a str)],
    /// The headers it carries besides those the signature adds, all signed.
    pub headers: &'a [(&'a str, &'a str)],
    /// Its body.
    pub body: &'a [u8],
    /// The access key's id.
    pub access_key_id: &'a str,
    /// The access key's secret.
    pub secret_access_key: &'a str,
    /// A session's token, for temporary credentials.
    pub session_token: Option<&'a str>,
    /// The Region.
    pub region: &'a str,
    /// The service, such as `ses`.
    pub service: &'a str,
    /// When it is signed.
    pub now: DateTime<Utc>,
}

/// AWS's `UriEncode`: every byte but the unreserved `A-Z a-z 0-9 - _ . ~` as `%XX`, which is
/// JavaScript's `encodeURIComponent` with `!'()*` encoded too.
fn aws_uri_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> lc_hmac::Tag {
    lc_hmac::sign(&lc_hmac::Key::new(lc_hmac::HMAC_SHA256, key), data)
}

/// The request's headers with its signature, in the order Node writes them: those
/// given, `X-Amz-Date`, `X-Amz-Security-Token` for a session, `Authorization`.
pub fn sign_aws_request(input: &AwsSignInput<'_>) -> Vec<(String, String)> {
    let amz_date = input.now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = amz_date.get(..8).unwrap_or_default();
    let region = input.region.trim().to_lowercase();
    let service = input.service.trim().to_lowercase();

    let mut signed: Vec<(String, String)> = Vec::new();
    let mut set = |name: String, value: String| match signed.iter_mut().find(|(n, _)| *n == name) {
        Some(entry) => entry.1 = value,
        None => signed.push((name, value)),
    };
    for (name, value) in input.headers {
        set(name.to_lowercase(), (*value).to_owned());
    }
    set("host".to_owned(), input.host.to_owned());
    set("x-amz-date".to_owned(), amz_date.clone());
    if let Some(token) = input.session_token.filter(|t| !t.is_empty()) {
        set("x-amz-security-token".to_owned(), token.to_owned());
    }
    signed.sort_by(|a, b| a.0.cmp(&b.0));
    let canonical_headers: String = signed
        .iter()
        .map(|(name, value)| {
            let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
            format!("{name}:{value}\n")
        })
        .collect();
    let signed_headers = signed
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(";");

    let mut query: Vec<(String, String)> = input
        .query
        .iter()
        .map(|(k, v)| (aws_uri_encode(k), aws_uri_encode(v)))
        .collect();
    query.sort();
    let canonical_query = query
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let canonical_uri = if input.path.is_empty() || input.path == "/" {
        "/".to_owned()
    } else {
        input
            .path
            .split('/')
            .map(aws_uri_encode)
            .collect::<Vec<_>>()
            .join("/")
    };
    let payload_hash = hex::encode(Sha256::digest(input.body));
    let canonical_request = [
        input.method,
        &canonical_uri,
        &canonical_query,
        &canonical_headers,
        &signed_headers,
        &payload_hash,
    ]
    .join("\n");
    let scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let string_to_sign = [
        "AWS4-HMAC-SHA256",
        &amz_date,
        &scope,
        &hex::encode(Sha256::digest(canonical_request.as_bytes())),
    ]
    .join("\n");
    let k_date = hmac_sha256(
        format!("AWS4{}", input.secret_access_key).as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(k_date.as_ref(), region.as_bytes());
    let k_service = hmac_sha256(k_region.as_ref(), service.as_bytes());
    let k_signing = hmac_sha256(k_service.as_ref(), b"aws4_request");
    let signature = hex::encode(hmac_sha256(k_signing.as_ref(), string_to_sign.as_bytes()));

    // The headers given, then the signature's: one given under the same name is
    // replaced where it stands, as a JavaScript object's key is.
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut put = |name: &str, value: String| match headers.iter_mut().find(|(n, _)| n == name) {
        Some(entry) => entry.1 = value,
        None => headers.push((name.to_owned(), value)),
    };
    for (name, value) in input.headers {
        put(name, (*value).to_owned());
    }
    put("X-Amz-Date", amz_date);
    if let Some(token) = input.session_token.filter(|t| !t.is_empty()) {
        put("X-Amz-Security-Token", token.to_owned());
    }
    put(
        "Authorization",
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            input.access_key_id
        ),
    );
    headers
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    #[test]
    fn a_value_is_encoded_as_aws_encodes_one() {
        assert_eq!(aws_uri_encode("AZaz09-_.~"), "AZaz09-_.~");
        assert_eq!(aws_uri_encode("a b/c!'()*"), "a%20b%2Fc%21%27%28%29%2A");
        assert_eq!(aws_uri_encode("é="), "%C3%A9%3D");
    }

    /// AWS's own example of a signed request (IAM's `ListUsers`, in the guide above).
    #[test]
    fn aws_s_example_request_is_signed_as_aws_signs_it() -> Result<(), &'static str> {
        let now = Utc
            .with_ymd_and_hms(2015, 8, 30, 12, 36, 0)
            .single()
            .ok_or("time")?;
        let headers = sign_aws_request(&AwsSignInput {
            method: "GET",
            host: "iam.amazonaws.com",
            path: "/",
            query: &[("Action", "ListUsers"), ("Version", "2010-05-08")],
            headers: &[(
                "Content-Type",
                "application/x-www-form-urlencoded; charset=utf-8",
            )],
            body: b"",
            access_key_id: "AKIDEXAMPLE",
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            session_token: None,
            region: "us-east-1",
            service: "iam",
            now,
        });
        let names: Vec<&str> = headers.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["Content-Type", "X-Amz-Date", "Authorization"]);
        assert_eq!(headers[1].1, "20150830T123600Z");
        assert_eq!(
            headers[2].1,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, SignedHeaders=content-type;host;x-amz-date, Signature=5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7"
        );
        Ok(())
    }
}

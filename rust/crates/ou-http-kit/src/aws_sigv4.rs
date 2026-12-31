//! AWS Signature Version 4, as Node signs a request (`AwsSecurityHubClient.signRequest`):
//! what Amazon SES, AWS STS and AWS Security Hub are asked with
//! (<https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html>).

use aws_lc_rs::hmac as lc_hmac;
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

/// One request to sign with AWS Signature Version 4.
#[derive(Clone, Copy)]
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

impl std::fmt::Debug for AwsSignInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsSignInput")
            .field("method", &self.method)
            .field("host", &self.host)
            .field("path", &self.path)
            .field("query_len", &self.query.len())
            .field("headers_len", &self.headers.len())
            .field("body_len", &self.body.len())
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &"[REDACTED]")
            .field("session_token", &self.session_token.map(|_| "[REDACTED]"))
            .field("region", &self.region)
            .field("service", &self.service)
            .field("now", &self.now)
            .finish()
    }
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

/// Lower-case hex SHA-256 digest of `data`, as AWS SigV4 uses for
/// `x-amz-content-sha256` and canonical-request hashing.
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> lc_hmac::Tag {
    lc_hmac::sign(&lc_hmac::Key::new(lc_hmac::HMAC_SHA256, key), data)
}

/// One pre-canonicalized request to sign with AWS Signature Version 4.
///
/// Use this when the caller already has a URI-encoded canonical path, canonical
/// query string, and pre-hashed SHA-256 payload digest (for example S3 uploads
/// with `x-amz-content-sha256` or `UNSIGNED-PAYLOAD`).
#[derive(Clone, Copy)]
pub struct AwsCanonicalSignInput<'a> {
    /// `POST`, `PUT`, `GET`...
    pub method: &'a str,
    /// The `Host` header value.
    pub host: &'a str,
    /// The canonical URI path (already URI-encoded).
    pub canonical_uri: &'a str,
    /// The canonical query string (already URI-encoded and sorted).
    pub canonical_query: &'a str,
    /// Additional headers to include in the signature besides `host`,
    /// `x-amz-date`, and `x-amz-security-token`.
    pub headers: &'a [(&'a str, &'a str)],
    /// The lower-case hex SHA-256 of the payload (or `UNSIGNED-PAYLOAD`).
    pub payload_sha256: &'a str,
    /// The access key's id.
    pub access_key_id: &'a str,
    /// The access key's secret.
    pub secret_access_key: &'a str,
    /// A session's token, for temporary credentials.
    pub session_token: Option<&'a str>,
    /// The Region.
    pub region: &'a str,
    /// The service, such as `s3` or `ses`.
    pub service: &'a str,
    /// When it is signed.
    pub now: DateTime<Utc>,
}

impl std::fmt::Debug for AwsCanonicalSignInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsCanonicalSignInput")
            .field("method", &self.method)
            .field("host", &self.host)
            .field("canonical_uri", &self.canonical_uri)
            .field("canonical_query_len", &self.canonical_query.len())
            .field("headers_len", &self.headers.len())
            .field("payload_sha256", &self.payload_sha256)
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &"[REDACTED]")
            .field("session_token", &self.session_token.map(|_| "[REDACTED]"))
            .field("region", &self.region)
            .field("service", &self.service)
            .field("now", &self.now)
            .finish()
    }
}

/// The SigV4 timestamp (`x-amz-date`) and `Authorization` header value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsSigV4Signature {
    /// Formatted `YYYYMMDDTHHMMSSZ` timestamp.
    pub amz_date: String,
    /// `AWS4-HMAC-SHA256 Credential=..., SignedHeaders=..., Signature=...` header value.
    pub authorization: String,
}

/// Computes an AWS Signature Version 4 `Authorization` header and `amz_date`
/// for a request whose URI, query string, and payload SHA-256 are already canonical.
pub fn compute_aws_sigv4(input: &AwsCanonicalSignInput<'_>) -> AwsSigV4Signature {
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

    let canonical_request = [
        input.method,
        input.canonical_uri,
        input.canonical_query,
        &canonical_headers,
        &signed_headers,
        input.payload_sha256,
    ]
    .join("\n");
    let scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let string_to_sign = [
        "AWS4-HMAC-SHA256",
        &amz_date,
        &scope,
        &sha256_hex(canonical_request.as_bytes()),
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

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        input.access_key_id
    );
    AwsSigV4Signature {
        amz_date,
        authorization,
    }
}

/// The request's headers with its signature, in the order Node writes them: those
/// given, `X-Amz-Date`, `X-Amz-Security-Token` for a session, `Authorization`.
pub fn sign_aws_request(input: &AwsSignInput<'_>) -> Vec<(String, String)> {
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
    let payload_hash = sha256_hex(input.body);
    let sig = compute_aws_sigv4(&AwsCanonicalSignInput {
        method: input.method,
        host: input.host,
        canonical_uri: &canonical_uri,
        canonical_query: &canonical_query,
        headers: input.headers,
        payload_sha256: &payload_hash,
        access_key_id: input.access_key_id,
        secret_access_key: input.secret_access_key,
        session_token: input.session_token,
        region: input.region,
        service: input.service,
        now: input.now,
    });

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
    put("X-Amz-Date", sig.amz_date);
    if let Some(token) = input.session_token.filter(|t| !t.is_empty()) {
        put("X-Amz-Security-Token", token.to_owned());
    }
    put("Authorization", sig.authorization);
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

    fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Reference values from botocore's `SigV4Auth`: POST with unsorted query parameters
    /// (unreserved `- _ . ~` kept as-is, space encoded as `%20`) and `x-amz-content-sha256`.
    #[test]
    fn a_query_request_is_signed_as_the_aws_sdk_signs_it() -> Result<(), &'static str> {
        let now = Utc
            .with_ymd_and_hms(2015, 8, 30, 12, 36, 0)
            .single()
            .ok_or("time")?;
        let payload_hash = sha256_hex(b"");
        let headers = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: "sns.us-east-1.amazonaws.com",
            path: "/",
            query: &[
                ("Version", "2010-03-31"),
                ("Filter", "a_b.c~d-e"),
                ("Action", "ListTopics"),
                ("Message", "hello world"),
            ],
            headers: &[("x-amz-content-sha256", payload_hash.as_str())],
            body: b"",
            access_key_id: "AKIDEXAMPLE",
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            session_token: None,
            region: "us-east-1",
            service: "sns",
            now,
        });
        assert_eq!(
            header_value(&headers, "x-amz-date"),
            Some("20150830T123600Z")
        );
        assert_eq!(header_value(&headers, "x-amz-security-token"), None);
        assert_eq!(
            header_value(&headers, "authorization"),
            Some("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/sns/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=6983c8658f0f6195dbff66e80d7ae3fd2c8c3184637b4a6f344f7cfd0eb55f4a")
        );
        Ok(())
    }

    /// Reference values from botocore's `SigV4Auth`: JSON body, path segments,
    /// `x-amz-content-sha256`, and temporary session token.
    #[test]
    fn a_json_body_and_session_token_are_signed_as_the_aws_sdk_signs_it() -> Result<(), &'static str>
    {
        let now = Utc
            .with_ymd_and_hms(2015, 8, 30, 12, 36, 0)
            .single()
            .ok_or("time")?;
        let body = br#"{"a":1}"#;
        let payload_hash = sha256_hex(body);
        assert_eq!(
            payload_hash,
            "015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862"
        );
        let headers = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: "email.eu-west-1.amazonaws.com",
            path: "/v2/email/outbound-emails",
            query: &[],
            headers: &[("x-amz-content-sha256", payload_hash.as_str())],
            body,
            access_key_id: "AKIDEXAMPLE",
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            session_token: Some("session-token-1"),
            region: "eu-west-1",
            service: "ses",
            now,
        });
        assert_eq!(
            header_value(&headers, "x-amz-security-token"),
            Some("session-token-1")
        );
        assert_eq!(
            header_value(&headers, "authorization"),
            Some("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/eu-west-1/ses/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date;x-amz-security-token, Signature=d5ff49691271077004564968ac1d7c7028cb5755b1d5643195c93d9a27fd1973")
        );
        Ok(())
    }

    /// JSON-RPC target header, empty path defaulting to `/`, and collapsing whitespace
    /// in header values match AWS SigV4 canonicalization.
    #[test]
    fn json_rpc_target_headers_and_path_segments_are_canonicalized() -> Result<(), &'static str> {
        let now = Utc
            .with_ymd_and_hms(2015, 8, 30, 12, 36, 0)
            .single()
            .ok_or("time")?;
        let base = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: "metering.marketplace.us-east-1.amazonaws.com",
            path: "",
            query: &[],
            headers: &[
                ("content-type", "application/x-amz-json-1.1"),
                ("x-amz-target", "AWSMPMeteringService.ResolveCustomer"),
            ],
            body: br#"{"RegistrationToken":"tok"}"#,
            access_key_id: "AKIDEXAMPLE",
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            session_token: Some(""),
            region: "US-EAST-1",
            service: "aws-marketplace",
            now,
        });
        let spaced = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: "metering.marketplace.us-east-1.amazonaws.com",
            path: "/",
            query: &[],
            headers: &[
                ("Content-Type", "  application/x-amz-json-1.1  "),
                ("X-Amz-Target", "AWSMPMeteringService.ResolveCustomer"),
            ],
            body: br#"{"RegistrationToken":"tok"}"#,
            access_key_id: "AKIDEXAMPLE",
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            session_token: None,
            region: "us-east-1",
            service: "aws-marketplace",
            now,
        });
        assert_eq!(
            header_value(&base, "authorization"),
            header_value(&spaced, "authorization")
        );
        assert!(header_value(&base, "authorization")
            .unwrap_or_default()
            .contains("SignedHeaders=content-type;host;x-amz-date;x-amz-target,"));
        assert_eq!(header_value(&base, "x-amz-security-token"), None);
        Ok(())
    }

    #[test]
    fn compute_aws_sigv4_matches_s3_pre_encoded_put_object() -> Result<(), &'static str> {
        let now = Utc
            .with_ymd_and_hms(2026, 4, 15, 10, 20, 30)
            .single()
            .ok_or("time")?;
        let payload = b"{\"hello\":\"s3\"}\n";
        let payload_sha256 = sha256_hex(payload);
        let canonical_sig = compute_aws_sigv4(&AwsCanonicalSignInput {
            method: "PUT",
            host: "my-bucket.s3.us-east-1.amazonaws.com",
            canonical_uri: "/audit/2026/04/15/file%20name.ndjson",
            canonical_query: "",
            headers: &[("x-amz-content-sha256", payload_sha256.as_str())],
            payload_sha256: &payload_sha256,
            access_key_id: "AKIDEXAMPLE",
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            session_token: None,
            region: "us-east-1",
            service: "s3",
            now,
        });
        let raw_headers = sign_aws_request(&AwsSignInput {
            method: "PUT",
            host: "my-bucket.s3.us-east-1.amazonaws.com",
            path: "/audit/2026/04/15/file name.ndjson",
            query: &[],
            headers: &[("x-amz-content-sha256", payload_sha256.as_str())],
            body: payload,
            access_key_id: "AKIDEXAMPLE",
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            session_token: None,
            region: "us-east-1",
            service: "s3",
            now,
        });
        assert_eq!(canonical_sig.amz_date, "20260415T102030Z");
        assert_eq!(
            Some(canonical_sig.authorization.as_str()),
            header_value(&raw_headers, "authorization")
        );
        Ok(())
    }

    #[test]
    fn debug_formatting_redacts_secret_access_key_and_session_token() -> Result<(), &'static str> {
        let now = Utc
            .with_ymd_and_hms(2026, 4, 15, 10, 20, 30)
            .single()
            .ok_or("time")?;
        let raw_input = AwsSignInput {
            method: "GET",
            host: "iam.amazonaws.com",
            path: "/",
            query: &[],
            headers: &[],
            body: b"",
            access_key_id: "AKIDEXAMPLE",
            secret_access_key: "SUPER_SECRET_AWS_KEY_999",
            session_token: Some("SUPER_SECRET_SESSION_TOKEN_999"),
            region: "us-east-1",
            service: "iam",
            now,
        };
        let canonical_input = AwsCanonicalSignInput {
            method: "GET",
            host: "iam.amazonaws.com",
            canonical_uri: "/",
            canonical_query: "",
            headers: &[],
            payload_sha256: "e3b0c44298fc1c149afbf4c8996fb924",
            access_key_id: "AKIDEXAMPLE",
            secret_access_key: "SUPER_SECRET_AWS_KEY_999",
            session_token: Some("SUPER_SECRET_SESSION_TOKEN_999"),
            region: "us-east-1",
            service: "iam",
            now,
        };
        for formatted in [format!("{raw_input:?}"), format!("{canonical_input:?}")] {
            assert!(
                !formatted.contains("SUPER_SECRET_AWS_KEY_999"),
                "{formatted}"
            );
            assert!(
                !formatted.contains("SUPER_SECRET_SESSION_TOKEN_999"),
                "{formatted}"
            );
            assert!(formatted.contains("[REDACTED]"), "{formatted}");
        }
        Ok(())
    }
}

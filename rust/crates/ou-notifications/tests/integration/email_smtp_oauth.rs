//! OAuth 2.0 access tokens for SMTP `AUTH XOAUTH2` (Node's `SMTPOAuthService.ts`):
//! the token requests, the RS256 JWT assertion, and the token cache, whose keys
//! must keep one tenant's credentials from fetching another tenant's token.
use crate::email_support::{closed_port, der_tlv, pem, serve, TestResult};
use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{KeyPair, RsaKeyPair, UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
use axum::routing::post;
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use http::StatusCode;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email::{EmailError, SmtpOAuthConfig, SmtpOAuthGrant, SmtpOAuthService};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;

/// A cache that remembers every value it was given and how long to keep it.
#[derive(Default)]
struct RecordingCache {
    inner: Mutex<Vec<(String, String, Duration)>>,
}

#[async_trait]
impl CacheBackend for RecordingCache {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let inner = self.inner.lock();
        Ok(inner
            .iter()
            .find(|(k, _, _)| k == key)
            .map(|(_, v, _)| v.clone()))
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.inner.lock().push((key.to_owned(), value, ttl));
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.inner.lock().retain(|(k, _, _)| k != key);
        Ok(())
    }
}

/// Request bodies a token endpoint received.
type Requests = Arc<Mutex<Vec<String>>>;

/// A token endpoint answering `status` and `answer(request_body)`.
async fn token_endpoint(
    status: u16,
    answer: fn(&str) -> String,
) -> Result<(String, Requests), Box<dyn std::error::Error>> {
    let requests: Requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    let app = Router::new().route(
        "/token",
        post(move |body: String| {
            let seen = Arc::clone(&seen);
            async move {
                let reply = answer(&body);
                seen.lock().push(body);
                (
                    StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
                    reply,
                )
            }
        }),
    );
    Ok((format!("{}/token", serve(app).await?), requests))
}

/// A token of its own for every distinct request, valid for an hour.
fn token_per_request(body: &str) -> String {
    let id = hex::encode(&Sha256::digest(body.as_bytes())[..8]);
    format!(r#"{{"access_token":"tok-{id}","token_type":"Bearer","expires_in":3600}}"#)
}

fn client_credentials(token_url: &str, client_secret: &str) -> SmtpOAuthConfig {
    SmtpOAuthConfig {
        token_url: token_url.to_owned(),
        client_id: "client-1".to_owned(),
        scope: "https://outlook.office365.com/.default".to_owned(),
        grant: SmtpOAuthGrant::ClientCredentials {
            client_secret: client_secret.to_owned(),
        },
    }
}

fn jwt_bearer(token_url: &str, private_key_pem: &str, subject: Option<&str>) -> SmtpOAuthConfig {
    SmtpOAuthConfig {
        token_url: token_url.to_owned(),
        client_id: "svc@project.iam.gserviceaccount.com".to_owned(),
        scope: "https://mail.google.com/".to_owned(),
        grant: SmtpOAuthGrant::JwtBearer {
            private_key_pem: private_key_pem.to_owned(),
            subject: subject.map(str::to_owned),
        },
    }
}

/// A new RSA key as PKCS#8 DER.
fn rsa_pkcs8() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    Ok(key.as_der()?.as_ref().to_vec())
}

/// The value of a DER TLV and what follows it.
fn der_take(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let len_byte = *input.get(1)?;
    let (len, start) = if len_byte < 0x80 {
        (usize::from(len_byte), 2)
    } else {
        let count = usize::from(len_byte & 0x7f);
        let len = input
            .get(2..2 + count)?
            .iter()
            .fold(0usize, |l, b| (l << 8) | usize::from(*b));
        (len, 2 + count)
    };
    Some((input.get(start..start + len)?, input.get(start + len..)?))
}

/// The PKCS#1 `RSAPrivateKey` inside a PKCS#8 `PrivateKeyInfo`.
fn pkcs1_of(pkcs8: &[u8]) -> Option<Vec<u8>> {
    let (info, _) = der_take(pkcs8)?;
    let (_, after_version) = der_take(info)?;
    let (_, after_algorithm) = der_take(after_version)?;
    let (pkcs1, _) = der_take(after_algorithm)?;
    Some(pkcs1.to_vec())
}

fn loopback_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

fn local_oauth_service(cache: Arc<dyn CacheBackend>) -> SmtpOAuthService {
    SmtpOAuthService::new(cache).with_ssrf_policy(loopback_ssrf_policy())
}

#[tokio::test]
async fn a_token_is_requested_with_nodes_form_and_cached_under_a_secret_free_key() -> TestResult {
    let (url, requests) = token_endpoint(200, token_per_request).await?;
    let cache = Arc::new(RecordingCache::default());
    let service = local_oauth_service(cache.clone());
    let config = client_credentials(&url, "cc-secret-value");

    let first = service.get_access_token(&config).await?;
    let second = service.get_access_token(&config).await?;
    assert_eq!(first, second);
    assert_eq!(
        *requests.lock(),
        ["client_id=client-1&client_secret=cc-secret-value&scope=https%3A%2F%2Foutlook.office365.com%2F.default&grant_type=client_credentials"]
    );

    let entries = cache.inner.lock();
    assert_eq!(entries.len(), 1);
    let (key, value, ttl) = &entries[0];
    let mac = key
        .strip_prefix("smtp-oauth:")
        .ok_or("the key names what it caches")?;
    assert_eq!(mac.len(), 64);
    assert!(mac.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(*value, first);
    // Dropped five minutes before the token expires, as Node caches it.
    assert_eq!(*ttl, Duration::from_secs(3_300));
    Ok(())
}

#[tokio::test]
async fn another_client_secret_gets_a_token_of_its_own() -> TestResult {
    // Another tenant can enter the same token URL, client ID and scope; without
    // the secret in the cache key it was handed the first tenant's token.
    let (url, requests) = token_endpoint(200, token_per_request).await?;
    let service = local_oauth_service(Arc::new(LocalCacheBackend::new(100)));
    let owner = service
        .get_access_token(&client_credentials(&url, "owner-secret"))
        .await?;
    let other = service
        .get_access_token(&client_credentials(&url, "guessed-secret"))
        .await?;
    assert_ne!(owner, other);
    assert_eq!(requests.lock().len(), 2);
    Ok(())
}

#[tokio::test]
async fn another_subject_gets_a_token_of_its_own() -> TestResult {
    let (url, requests) = token_endpoint(200, token_per_request).await?;
    let key = pem("PRIVATE KEY", &rsa_pkcs8()?);
    let service = local_oauth_service(Arc::new(LocalCacheBackend::new(100)));
    let ops = service
        .get_access_token(&jwt_bearer(&url, &key, Some("ops@example.com")))
        .await?;
    let ceo = service
        .get_access_token(&jwt_bearer(&url, &key, Some("ceo@example.com")))
        .await?;
    assert_ne!(ops, ceo);
    assert_eq!(requests.lock().len(), 2);
    Ok(())
}

#[tokio::test]
async fn services_sharing_a_cache_key_secret_share_their_tokens() -> TestResult {
    let (url, requests) = token_endpoint(200, token_per_request).await?;
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(100));
    let config = client_credentials(&url, "shared-secret");
    let first = SmtpOAuthService::with_cache_key_secret(Arc::clone(&cache), b"instance secret")
        .with_ssrf_policy(loopback_ssrf_policy());
    let second = SmtpOAuthService::with_cache_key_secret(Arc::clone(&cache), b"instance secret")
        .with_ssrf_policy(loopback_ssrf_policy());
    assert_eq!(
        first.get_access_token(&config).await?,
        second.get_access_token(&config).await?
    );
    assert_eq!(requests.lock().len(), 1);
    // Services keyed by secrets of their own do not read each other's tokens.
    let third = local_oauth_service(Arc::clone(&cache));
    third.get_access_token(&config).await?;
    assert_eq!(requests.lock().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_token_is_cached_at_least_a_minute_and_an_hour_by_default() -> TestResult {
    fn short_lived(_: &str) -> String {
        r#"{"access_token":"short","expires_in":200}"#.to_owned()
    }
    fn no_expiry(_: &str) -> String {
        r#"{"access_token":"plain"}"#.to_owned()
    }
    let cache = Arc::new(RecordingCache::default());
    let service = local_oauth_service(cache.clone());
    let (short_url, _) = token_endpoint(200, short_lived).await?;
    let (plain_url, _) = token_endpoint(200, no_expiry).await?;
    service
        .get_access_token(&client_credentials(&short_url, "s1"))
        .await?;
    service
        .get_access_token(&client_credentials(&plain_url, "s1"))
        .await?;
    let ttls: Vec<Duration> = cache.inner.lock().iter().map(|(_, _, ttl)| *ttl).collect();
    assert_eq!(ttls, [Duration::from_secs(60), Duration::from_secs(3_300)]);
    Ok(())
}

async fn token_error(
    status: u16,
    answer: fn(&str) -> String,
) -> Result<String, Box<dyn std::error::Error>> {
    let (url, _) = token_endpoint(status, answer).await?;
    let service = local_oauth_service(Arc::new(LocalCacheBackend::new(10)));
    match service
        .get_access_token(&client_credentials(&url, "secret"))
        .await
    {
        Err(EmailError::OAuth(message)) => Ok(message),
        // Said of what may be answered another time.
        Err(EmailError::SignInNotAnswered(message)) => Ok(format!("for now: {message}")),
        other => Err(format!("expected an OAuth error, got {other:?}").into()),
    }
}

#[tokio::test]
async fn a_refused_token_request_reports_the_endpoints_words() -> TestResult {
    fn described(_: &str) -> String {
        r#"{"error":"invalid_client","error_description":"AADSTS7000215: Invalid client secret."}"#
            .to_owned()
    }
    fn coded(_: &str) -> String {
        r#"{"error":"invalid_grant"}"#.to_owned()
    }
    fn text(_: &str) -> String {
        "Service Unavailable".to_owned()
    }
    assert_eq!(
        token_error(401, described).await?,
        "token endpoint returned HTTP 401: AADSTS7000215: Invalid client secret."
    );
    assert_eq!(
        token_error(400, coded).await?,
        "token endpoint returned HTTP 400: invalid_grant"
    );
    assert_eq!(
        token_error(503, text).await?,
        "for now: token endpoint returned HTTP 503: Service Unavailable"
    );
    Ok(())
}

#[tokio::test]
async fn a_token_answer_without_a_token_is_an_error() -> TestResult {
    fn not_json(_: &str) -> String {
        "<html>login</html>".to_owned()
    }
    fn empty_token(_: &str) -> String {
        r#"{"access_token":""}"#.to_owned()
    }
    assert!(token_error(200, not_json)
        .await?
        .starts_with("for now: invalid token JSON:"));
    assert_eq!(
        token_error(200, empty_token).await?,
        "for now: token response missing access_token"
    );
    Ok(())
}

#[tokio::test]
async fn an_unreachable_token_endpoint_is_an_error() -> TestResult {
    let url = format!("http://127.0.0.1:{}/token", closed_port().await?);
    let service = local_oauth_service(Arc::new(LocalCacheBackend::new(10)));
    let result = service
        .get_access_token(&client_credentials(&url, "secret"))
        .await;
    assert!(
        matches!(result, Err(EmailError::SignInNotAnswered(_))),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test]
async fn jwt_bearer_without_a_subject_is_refused_before_any_request() -> TestResult {
    let (url, requests) = token_endpoint(200, token_per_request).await?;
    let key = pem("PRIVATE KEY", &rsa_pkcs8()?);
    let service = local_oauth_service(Arc::new(LocalCacheBackend::new(10)));
    for subject in [None, Some("   ")] {
        let result = service
            .get_access_token(&jwt_bearer(&url, &key, subject))
            .await;
        assert!(
            matches!(&result, Err(EmailError::OAuth(m)) if m == "Username (subject) is required for JWT Bearer OAuth. This is typically the email address or user identifier to impersonate."),
            "{result:?}"
        );
    }
    assert!(requests.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn jwt_bearer_posts_a_signed_assertion() -> TestResult {
    let (url, requests) = token_endpoint(200, token_per_request).await?;
    let key = pem("PRIVATE KEY", &rsa_pkcs8()?);
    let service = local_oauth_service(Arc::new(LocalCacheBackend::new(10)));
    service
        .get_access_token(&jwt_bearer(&url, &key, Some("ops@example.com")))
        .await?;
    let body = requests.lock().first().cloned().ok_or("a token request")?;
    let assertion = body
        .strip_prefix("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=")
        .ok_or("the grant type comes first")?;
    assert_eq!(assertion.split('.').count(), 3);
    Ok(())
}

#[test]
fn the_jwt_assertion_carries_nodes_claims_and_verifies() -> TestResult {
    let pkcs8 = rsa_pkcs8()?;
    let jwt = SmtpOAuthService::sign_rs256_jwt_assertion(
        &pem("PRIVATE KEY", &pkcs8),
        "svc@project.iam.gserviceaccount.com",
        "https://oauth2.googleapis.com/token",
        "https://mail.google.com/",
        Some("ops@example.com"),
        1_700_000_000,
    )?;
    let parts: Vec<&str> = jwt.split('.').collect();
    let [header, claims, signature] = parts.as_slice() else {
        return Err("a JWT has three parts".into());
    };
    assert_eq!(
        URL_SAFE_NO_PAD.decode(header)?,
        br#"{"alg":"RS256","typ":"JWT"}"#
    );
    assert_eq!(
        String::from_utf8(URL_SAFE_NO_PAD.decode(claims)?)?,
        r#"{"iss":"svc@project.iam.gserviceaccount.com","sub":"ops@example.com","scope":"https://mail.google.com/","aud":"https://oauth2.googleapis.com/token","iat":1700000000,"exp":1700003600}"#
    );
    let key_pair = RsaKeyPair::from_pkcs8(&pkcs8)?;
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key_pair.public_key().as_ref()).verify(
        format!("{header}.{claims}").as_bytes(),
        &URL_SAFE_NO_PAD.decode(signature)?,
    )?;
    Ok(())
}

#[test]
fn the_jwt_subject_defaults_to_the_client_id() -> TestResult {
    let jwt = SmtpOAuthService::sign_rs256_jwt_assertion(
        &pem("PRIVATE KEY", &rsa_pkcs8()?),
        "client \"one\"",
        "https://login.example.com/token",
        "mail",
        None,
        10,
    )?;
    let claims = jwt.split('.').nth(1).ok_or("claims")?;
    assert_eq!(
        String::from_utf8(URL_SAFE_NO_PAD.decode(claims)?)?,
        r#"{"iss":"client \"one\"","sub":"client \"one\"","scope":"mail","aud":"https://login.example.com/token","iat":10,"exp":3610}"#
    );
    Ok(())
}

#[test]
fn a_pkcs1_key_signs_as_its_pkcs8_form_does() -> TestResult {
    // Google and Azure hand out PKCS#8 keys, OpenSSL's older tools PKCS#1
    // ("BEGIN RSA PRIVATE KEY"); Node's jsonwebtoken takes both.
    let pkcs8 = rsa_pkcs8()?;
    let pkcs1 = pkcs1_of(&pkcs8).ok_or("PKCS#8 wraps a PKCS#1 key")?;
    let sign = |pem_text: String| {
        SmtpOAuthService::sign_rs256_jwt_assertion(
            &pem_text,
            "c",
            "https://t.example/token",
            "s",
            Some("u"),
            1,
        )
    };
    assert_eq!(
        sign(pem("RSA PRIVATE KEY", &pkcs1))?,
        sign(pem("PRIVATE KEY", &pkcs8))?
    );
    Ok(())
}

#[test]
fn a_private_key_that_is_not_one_is_refused() {
    let sign = |pem_text: &str| {
        SmtpOAuthService::sign_rs256_jwt_assertion(
            pem_text,
            "c",
            "https://t.example/token",
            "s",
            Some("u"),
            1,
        )
    };
    let not_a_key = pem("PRIVATE KEY", &der_tlv(0x30, &[0x02, 0x01, 0x00]));
    assert!(
        matches!(sign(&not_a_key), Err(EmailError::OAuth(m)) if m.starts_with("invalid RSA private key:"))
    );
    let not_pkcs1 = pem("RSA PRIVATE KEY", &der_tlv(0x30, &[0x02, 0x01, 0x00]));
    assert!(
        matches!(sign(&not_pkcs1), Err(EmailError::OAuth(m)) if m.starts_with("invalid RSA private key:"))
    );
    assert!(
        matches!(sign("no pem here"), Err(EmailError::Validation(m)) if m == "PEM missing PRIVATE KEY block")
    );
}

#[test]
fn the_service_shows_no_credentials_when_printed() {
    let service = SmtpOAuthService::new(Arc::new(LocalCacheBackend::new(1)));
    assert_eq!(format!("{service:?}"), "SmtpOAuthService { .. }");
}

/// Regression test for CRITICAL #6B: default `SmtpOAuthService` MUST block
/// loopback, RFC 1918 private, and cloud metadata token URLs before any network
/// connection is attempted.
#[tokio::test]
async fn default_oauth_service_blocks_ssrf_token_urls() -> TestResult {
    let (local_url, requests) = token_endpoint(200, token_per_request).await?;
    let service = SmtpOAuthService::new(Arc::new(LocalCacheBackend::new(10)));

    for blocked_url in [
        local_url.as_str(),
        "http://localhost:8080/token",
        "http://127.0.0.1:9999/token",
        "http://[::1]:8080/token",
        "http://10.0.0.5/token",
        "http://172.16.0.1/token",
        "http://192.168.1.10/token",
        "http://169.254.169.254/latest/meta-data/",
        "http://metadata.google.internal/computeMetadata/v1/",
        "file:///etc/passwd",
    ] {
        let res = service
            .get_access_token(&client_credentials(blocked_url, "secret"))
            .await;
        // Refused in the words of Node's guard, or not found where the name means nothing.
        let is_refusal = |words: &str| {
            words.starts_with("OAuth token URL ")
                || words.starts_with("Could not resolve oauth token url host ")
        };
        assert!(
            matches!(&res, Err(EmailError::OAuth(words) | EmailError::SignInNotAnswered(words)) if is_refusal(words)),
            "expected a refusal of {blocked_url}, got {res:?}"
        );
    }
    assert!(
        requests.lock().is_empty(),
        "local token server must never receive a request when SSRF-blocked"
    );
    Ok(())
}

/// Regression test for CRITICAL #6B: external HTML error bodies and oversized
/// error strings must be sanitized/truncated rather than reflected verbatim.
#[tokio::test]
async fn oauth_error_details_are_sanitized_and_truncated() -> TestResult {
    fn html_error(_: &str) -> String {
        "<html><body><h1>Internal Admin Panel</h1><p>SECRET_INTERNAL_TOKEN=xyz987</p></body></html>"
            .to_owned()
    }
    fn huge_error(_: &str) -> String {
        format!(r#"{{"error_description":"{}"}}"#, "A".repeat(500))
    }

    let html_msg = token_error(500, html_error).await?;
    assert!(
        !html_msg.contains("SECRET_INTERNAL_TOKEN"),
        "HTML error body leaked verbatim: {html_msg}"
    );
    assert!(
        html_msg.contains("unexpected non-JSON error response"),
        "unexpected message: {html_msg}"
    );

    let huge_msg = token_error(400, huge_error).await?;
    assert!(
        huge_msg.ends_with("...") && huge_msg.len() < 260,
        "oversized error description was not truncated: len={} msg={huge_msg}",
        huge_msg.len()
    );
    Ok(())
}

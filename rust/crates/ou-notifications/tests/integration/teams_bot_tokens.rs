//! `BotFrameworkTokenVerifier`: inbound Microsoft Teams requests signed with
//! real RSA-2048 RS256 JWTs, against a local OpenID metadata + JWKS fake that
//! counts every fetch (cache, rotation cooldown and single-flight refresh).

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{KeyPair as _, RsaKeyPair, RSA_PKCS1_SHA256};
use axum::extract::{Request, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_notifications::teams::{
    BotFrameworkTokenVerifier, MicrosoftTeamsCloud, TeamsError, VerifiedBotClaims, JWKS_CACHE_TTL,
    JWKS_UNKNOWN_KID_REFRESH_COOLDOWN,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Verified = Result<VerifiedBotClaims, TeamsError>;

const NOW: i64 = 1_700_000_000;
const APP_ID: &str = "app-1";
const SERVICE_URL: &str = "https://smba.trafficmanager.net/teams/";

/// The identity endpoints a verifier reads: `/openid` (metadata naming the
/// JWKS) and `/jwks`, each answering its scripted status and body.
#[derive(Clone)]
struct FakeIdentity {
    openid: Arc<Mutex<(StatusCode, String)>>,
    jwks: Arc<Mutex<(StatusCode, String)>>,
    openid_fetches: Arc<AtomicUsize>,
    jwks_fetches: Arc<AtomicUsize>,
    base: String,
}

impl FakeIdentity {
    /// Metadata naming this fake's `/jwks`, which publishes `keys`.
    async fn start(keys: Vec<Value>) -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let fake = Self {
            openid: Arc::new(Mutex::new((
                StatusCode::OK,
                json!({ "jwks_uri": format!("{base}/jwks") }).to_string(),
            ))),
            jwks: Arc::new(Mutex::new((StatusCode::OK, String::new()))),
            openid_fetches: Arc::new(AtomicUsize::new(0)),
            jwks_fetches: Arc::new(AtomicUsize::new(0)),
            base,
        };
        fake.publish(keys);
        let app = Router::new().fallback(answer).with_state(fake.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(fake)
    }

    fn publish(&self, keys: Vec<Value>) {
        *self.jwks.lock() = (StatusCode::OK, json!({ "keys": keys }).to_string());
    }

    fn verifier(&self) -> BotFrameworkTokenVerifier {
        BotFrameworkTokenVerifier::new(
            MicrosoftTeamsCloud::Commercial,
            APP_ID,
            Some(format!("{}/openid", self.base)),
        )
    }

    fn fetches(&self) -> (usize, usize) {
        (
            self.openid_fetches.load(Ordering::SeqCst),
            self.jwks_fetches.load(Ordering::SeqCst),
        )
    }
}

async fn answer(State(fake): State<FakeIdentity>, request: Request) -> Response {
    let (counter, reply) = if request.uri().path() == "/openid" {
        (&fake.openid_fetches, fake.openid.lock().clone())
    } else {
        (&fake.jwks_fetches, fake.jwks.lock().clone())
    };
    counter.fetch_add(1, Ordering::SeqCst);
    (reply.0, [(CONTENT_TYPE, "application/json")], reply.1).into_response()
}

/// A base URL nothing listens on.
async fn closed_base() -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    drop(listener);
    Ok(format!("http://{addr}"))
}

/// An RSA-2048 signing key published under `kid`.
struct Signer {
    key: RsaKeyPair,
    kid: String,
}

impl Signer {
    fn new(kid: &str) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            key: RsaKeyPair::generate(KeySize::Rsa2048)?,
            kid: kid.to_owned(),
        })
    }

    /// This key as a JWKS entry.
    fn jwk(&self, endorsements: &[&str]) -> Value {
        let public = self.key.public_key();
        json!({
            "kty": "RSA",
            "use": "sig",
            "kid": self.kid,
            "n": URL_SAFE_NO_PAD.encode(public.modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(public.exponent().big_endian_without_leading_zero()),
            "endorsements": endorsements,
        })
    }

    fn header(&self) -> Value {
        json!({ "alg": "RS256", "typ": "JWT", "kid": self.kid })
    }

    /// `header.payload` (both already encoded) with this key's RS256 signature.
    fn sign(
        &self,
        header_b64: &str,
        payload_b64: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let signing_input = format!("{header_b64}.{payload_b64}");
        let mut signature = vec![0u8; self.key.public_modulus_len()];
        self.key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut signature,
        )?;
        Ok(format!(
            "{signing_input}.{}",
            URL_SAFE_NO_PAD.encode(signature)
        ))
    }

    /// `Bearer <jwt>` for `header` and `claims`, signed with this key.
    fn bearer_with(
        &self,
        header: &Value,
        claims: &Value,
    ) -> Result<String, Box<dyn std::error::Error>> {
        Ok(format!(
            "Bearer {}",
            self.sign(&encode_json(header), &encode_json(claims))?
        ))
    }

    fn bearer(&self, claims: &Value) -> Result<String, Box<dyn std::error::Error>> {
        self.bearer_with(&self.header(), claims)
    }
}

fn encode_json(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(value.to_string())
}

/// Claims of a valid Teams request to `APP_ID` at `NOW`.
fn claims() -> Value {
    json!({
        "iss": "https://api.botframework.com",
        "aud": APP_ID,
        "exp": NOW + 3_600,
        "nbf": NOW - 60,
        "serviceurl": SERVICE_URL,
    })
}

fn claims_with(field: &str, value: Value) -> Value {
    let mut claims = claims();
    claims[field] = value;
    claims
}

fn claims_without(field: &str) -> Value {
    let mut claims = claims();
    if let Some(object) = claims.as_object_mut() {
        object.remove(field);
    }
    claims
}

/// The reason a verification was refused as an invalid bot token.
fn refusal(verified: Verified) -> Result<String, Box<dyn std::error::Error>> {
    match verified {
        Err(TeamsError::InvalidBotToken(reason)) => Ok(reason),
        other => Err(format!("expected an invalid bot token, got {other:?}").into()),
    }
}

/// A verifier, its fake, and a signer whose key the fake publishes endorsed for Teams.
async fn published() -> Result<(FakeIdentity, Signer), Box<dyn std::error::Error>> {
    let signer = Signer::new("kid-1")?;
    let fake = FakeIdentity::start(vec![signer.jwk(&["msteams"])]).await?;
    Ok((fake, signer))
}

#[test]
fn verifier_reads_its_clouds_openid_metadata_by_default() {
    let verifier = BotFrameworkTokenVerifier::new(MicrosoftTeamsCloud::GccHigh, "app", None);
    assert_eq!(
        verifier.openid_metadata_url,
        "https://login.botframework.azure.us/v1/.well-known/openidconfiguration"
    );
    assert_eq!(verifier.expected_app_id, "app");
    assert!(verifier.enforce_trusted_service_url);
    assert_eq!(verifier.jwks_cache_ttl, JWKS_CACHE_TTL);
    assert_eq!(
        verifier.unknown_kid_refresh_cooldown,
        JWKS_UNKNOWN_KID_REFRESH_COOLDOWN
    );
}

#[tokio::test]
async fn token_signed_with_a_published_key_is_accepted() -> TestResult {
    let (fake, signer) = published().await?;
    let claims = fake
        .verifier()
        .verify_request(&signer.bearer(&claims())?, "msteams", NOW)
        .await?;
    assert_eq!(
        claims,
        VerifiedBotClaims {
            audience: APP_ID.to_owned(),
            issuer: "https://api.botframework.com".to_owned(),
            service_url: Some(SERVICE_URL.to_owned()),
        }
    );
    Ok(())
}

#[tokio::test]
async fn key_published_without_endorsements_is_accepted() -> TestResult {
    let signer = Signer::new("kid-plain")?;
    let fake = FakeIdentity::start(vec![signer.jwk(&[])]).await?;
    let verified = fake
        .verifier()
        .verify_request(&signer.bearer(&claims())?, "msteams", NOW)
        .await?;
    assert_eq!(verified.audience, APP_ID);
    Ok(())
}

#[tokio::test]
async fn activity_from_another_channel_is_refused_before_any_fetch() -> TestResult {
    let (fake, signer) = published().await?;
    let reason = refusal(
        fake.verifier()
            .verify_request(&signer.bearer(&claims())?, "skype", NOW)
            .await,
    )?;
    assert!(reason.contains("unsupported channelId 'skype'"), "{reason}");
    assert_eq!(fake.fetches(), (0, 0));
    Ok(())
}

#[tokio::test]
async fn request_without_a_bearer_token_is_refused() -> TestResult {
    let (fake, _) = published().await?;
    let verifier = fake.verifier();
    for header in ["", "Basic dXNlcjpwYXNz", "Bearer    "] {
        let reason = refusal(verifier.verify_request(header, "msteams", NOW).await)?;
        assert_eq!(reason, "missing Bearer token");
    }
    Ok(())
}

#[tokio::test]
async fn token_without_exactly_three_parts_is_refused() -> TestResult {
    let (fake, _) = published().await?;
    let verifier = fake.verifier();
    for header in ["Bearer a.b", "Bearer a.b.c.d"] {
        let reason = refusal(verifier.verify_request(header, "msteams", NOW).await)?;
        assert_eq!(reason, "malformed JWT structure");
    }
    Ok(())
}

#[tokio::test]
async fn header_that_is_not_base64_json_is_refused() -> TestResult {
    let (fake, _) = published().await?;
    let verifier = fake.verifier();
    let reason = refusal(
        verifier
            .verify_request("Bearer @@.e30.c2ln", "msteams", NOW)
            .await,
    )?;
    assert_eq!(reason, "invalid JWT header base64");

    let not_json = URL_SAFE_NO_PAD.encode("alg=RS256");
    let reason = refusal(
        verifier
            .verify_request(&format!("Bearer {not_json}.e30.c2ln"), "msteams", NOW)
            .await,
    )?;
    assert_eq!(reason, "invalid JWT header JSON");
    assert_eq!(fake.fetches(), (0, 0));
    Ok(())
}

#[tokio::test]
async fn token_not_signed_with_rs256_is_refused() -> TestResult {
    // Algorithm substitution: an HS256 token "signed" with the public key, or none.
    let (fake, signer) = published().await?;
    let verifier = fake.verifier();
    for alg in ["HS256", "none"] {
        let header = json!({ "alg": alg, "kid": signer.kid });
        let reason = refusal(
            verifier
                .verify_request(&signer.bearer_with(&header, &claims())?, "msteams", NOW)
                .await,
        )?;
        assert_eq!(reason, "JWT alg must be RS256");
    }
    Ok(())
}

#[tokio::test]
async fn header_without_kid_is_refused() -> TestResult {
    let (fake, signer) = published().await?;
    let reason = refusal(
        fake.verifier()
            .verify_request(
                &signer.bearer_with(&json!({ "alg": "RS256" }), &claims())?,
                "msteams",
                NOW,
            )
            .await,
    )?;
    assert_eq!(reason, "JWT header missing kid");
    Ok(())
}

#[tokio::test]
async fn key_not_endorsed_for_teams_is_refused() -> TestResult {
    let signer = Signer::new("kid-skype")?;
    let fake = FakeIdentity::start(vec![signer.jwk(&["skype", "webchat"])]).await?;
    let reason = refusal(
        fake.verifier()
            .verify_request(&signer.bearer(&claims())?, "msteams", NOW)
            .await,
    )?;
    assert_eq!(reason, "signing key is not endorsed for msteams");
    Ok(())
}

#[tokio::test]
async fn signature_that_is_not_base64_is_refused() -> TestResult {
    let (fake, signer) = published().await?;
    let token = format!(
        "Bearer {}.{}.@@",
        encode_json(&signer.header()),
        encode_json(&claims())
    );
    let reason = refusal(fake.verifier().verify_request(&token, "msteams", NOW).await)?;
    assert_eq!(reason, "invalid JWT signature base64");
    Ok(())
}

#[tokio::test]
async fn token_signed_with_another_key_is_refused() -> TestResult {
    let (fake, signer) = published().await?;
    // Same kid, another private key.
    let forger = Signer::new(&signer.kid)?;
    let reason = refusal(
        fake.verifier()
            .verify_request(&forger.bearer(&claims())?, "msteams", NOW)
            .await,
    )?;
    assert_eq!(reason, "JWT RS256 signature invalid");
    Ok(())
}

#[tokio::test]
async fn signed_payload_that_is_not_base64_json_is_refused() -> TestResult {
    let (fake, signer) = published().await?;
    let verifier = fake.verifier();
    let header = encode_json(&signer.header());

    let token = signer.sign(&header, "@@")?;
    let reason = refusal(
        verifier
            .verify_request(&format!("Bearer {token}"), "msteams", NOW)
            .await,
    )?;
    assert_eq!(reason, "invalid JWT payload base64");

    let token = signer.sign(&header, &URL_SAFE_NO_PAD.encode("aud=app-1"))?;
    let reason = refusal(
        verifier
            .verify_request(&format!("Bearer {token}"), "msteams", NOW)
            .await,
    )?;
    assert_eq!(reason, "invalid JWT payload JSON");
    Ok(())
}

#[tokio::test]
async fn token_issued_for_another_cloud_is_refused() -> TestResult {
    let (fake, signer) = published().await?;
    let gov = claims_with("iss", json!("https://api.botframework.us"));
    let reason = refusal(
        fake.verifier()
            .verify_request(&signer.bearer(&gov)?, "msteams", NOW)
            .await,
    )?;
    assert!(reason.starts_with("BotCloudMismatch"), "{reason}");
    Ok(())
}

#[tokio::test]
async fn token_for_another_app_is_refused() -> TestResult {
    let (fake, signer) = published().await?;
    let reason = refusal(
        fake.verifier()
            .verify_request(&signer.bearer(&claims_without("aud"))?, "msteams", NOW)
            .await,
    )?;
    assert!(reason.starts_with("BotAppIdMismatch"), "{reason}");
    Ok(())
}

#[tokio::test]
async fn token_without_exp_is_refused() -> TestResult {
    let (fake, signer) = published().await?;
    let reason = refusal(
        fake.verifier()
            .verify_request(&signer.bearer(&claims_without("exp"))?, "msteams", NOW)
            .await,
    )?;
    assert_eq!(reason, "JWT missing exp");
    Ok(())
}

#[tokio::test]
async fn token_expires_five_minutes_after_exp() -> TestResult {
    // `jsonwebtoken` (the Bot Framework SDK's check) refuses from
    // `now >= exp + clockTolerance` on: at exactly exp + 300s it is expired.
    let (fake, signer) = published().await?;
    let verifier = fake.verifier();
    let bearer = signer.bearer(&claims_with("exp", json!(NOW)))?;

    let still_valid = verifier
        .verify_request(&bearer, "msteams", NOW + 299)
        .await?;
    assert_eq!(still_valid.audience, APP_ID);
    let reason = refusal(verifier.verify_request(&bearer, "msteams", NOW + 300).await)?;
    assert_eq!(reason, "JWT has expired");
    Ok(())
}

#[tokio::test]
async fn token_is_valid_from_five_minutes_before_nbf() -> TestResult {
    let (fake, signer) = published().await?;
    let verifier = fake.verifier();
    let bearer = signer.bearer(&claims_with("nbf", json!(NOW + 300)))?;

    let valid = verifier.verify_request(&bearer, "msteams", NOW).await?;
    assert_eq!(valid.audience, APP_ID);
    let reason = refusal(verifier.verify_request(&bearer, "msteams", NOW - 1).await)?;
    assert_eq!(reason, "JWT is not yet valid (nbf)");
    Ok(())
}

#[tokio::test]
async fn token_without_nbf_or_service_url_is_accepted() -> TestResult {
    let (fake, signer) = published().await?;
    let mut bare = claims_without("nbf");
    if let Some(object) = bare.as_object_mut() {
        object.remove("serviceurl");
    }
    let verified = fake
        .verifier()
        .verify_request(&signer.bearer(&bare)?, "msteams", NOW)
        .await?;
    assert_eq!(verified.service_url, None);
    Ok(())
}

#[tokio::test]
async fn service_url_claim_off_the_teams_hosts_is_refused_unless_not_enforced() -> TestResult {
    let (fake, signer) = published().await?;
    let bearer = signer.bearer(&claims_with("serviceurl", json!("https://evil.example/")))?;

    let mut verifier = fake.verifier();
    let refused = verifier.verify_request(&bearer, "msteams", NOW).await;
    assert!(
        matches!(refused, Err(TeamsError::UntrustedServiceUrl(ref url)) if url == "https://evil.example/"),
        "{refused:?}"
    );

    verifier.enforce_trusted_service_url = false;
    let accepted = verifier.verify_request(&bearer, "msteams", NOW).await?;
    assert_eq!(
        accepted.service_url.as_deref(),
        Some("https://evil.example/")
    );
    Ok(())
}

#[tokio::test]
async fn signing_keys_are_fetched_once_and_reused() -> TestResult {
    let (fake, signer) = published().await?;
    let verifier = fake.verifier();
    let bearer = signer.bearer(&claims())?;

    verifier.verify_request(&bearer, "msteams", NOW).await?;
    verifier.verify_request(&bearer, "msteams", NOW).await?;
    assert_eq!(fake.fetches(), (1, 1));
    Ok(())
}

#[tokio::test]
async fn signing_keys_past_their_ttl_are_fetched_again() -> TestResult {
    let (fake, signer) = published().await?;
    let mut verifier = fake.verifier();
    verifier.jwks_cache_ttl = Duration::ZERO;
    let bearer = signer.bearer(&claims())?;

    verifier.verify_request(&bearer, "msteams", NOW).await?;
    verifier.verify_request(&bearer, "msteams", NOW).await?;
    assert_eq!(fake.fetches(), (2, 2));
    Ok(())
}

#[tokio::test]
async fn unknown_kid_fetches_the_keys_again_once_per_cooldown() -> TestResult {
    let (fake, signer) = published().await?;
    let verifier = fake.verifier();
    verifier
        .verify_request(&signer.bearer(&claims())?, "msteams", NOW)
        .await?;

    // Microsoft rotates its keys: a token signed with the new key fetches them again.
    let rotated = Signer::new("kid-2")?;
    fake.publish(vec![signer.jwk(&["msteams"]), rotated.jwk(&["msteams"])]);
    verifier
        .verify_request(&rotated.bearer(&claims())?, "msteams", NOW)
        .await?;
    assert_eq!(fake.fetches(), (2, 2));

    // Another unknown kid within the hour is refused without a fetch.
    let stranger = Signer::new("kid-3")?;
    let reason = refusal(
        verifier
            .verify_request(&stranger.bearer(&claims())?, "msteams", NOW)
            .await,
    )?;
    assert_eq!(
        reason,
        "unknown signing kid 'kid-3' (refresh cooldown active)"
    );
    assert_eq!(fake.fetches(), (2, 2));
    Ok(())
}

#[tokio::test]
async fn without_cooldown_each_unknown_kid_fetches_the_keys_again() -> TestResult {
    let (fake, signer) = published().await?;
    let mut verifier = fake.verifier();
    verifier.unknown_kid_refresh_cooldown = Duration::ZERO;
    verifier
        .verify_request(&signer.bearer(&claims())?, "msteams", NOW)
        .await?;

    let stranger = Signer::new("kid-unknown")?;
    let bearer = stranger.bearer(&claims())?;
    for _ in 0..2 {
        let reason = refusal(verifier.verify_request(&bearer, "msteams", NOW).await)?;
        assert_eq!(reason, "signing kid 'kid-unknown' not found in JWKS");
    }
    assert_eq!(fake.fetches(), (3, 3));
    Ok(())
}

#[tokio::test]
async fn concurrent_first_verifications_fetch_the_keys_once() -> TestResult {
    let (fake, signer) = published().await?;
    let verifier = fake.verifier();
    let bearer = signer.bearer(&claims())?;

    let (first, second) = tokio::join!(
        verifier.verify_request(&bearer, "msteams", NOW),
        verifier.verify_request(&bearer, "msteams", NOW)
    );
    assert_eq!(first?.audience, APP_ID);
    assert_eq!(second?.audience, APP_ID);
    assert_eq!(fake.fetches(), (1, 1));
    Ok(())
}

#[tokio::test]
async fn unreachable_openid_metadata_is_a_transport_error() -> TestResult {
    let signer = Signer::new("kid-1")?;
    let verifier = BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        APP_ID,
        Some(format!("{}/openid", closed_base().await?)),
    );
    let verified = verifier
        .verify_request(&signer.bearer(&claims())?, "msteams", NOW)
        .await;
    assert!(
        matches!(verified, Err(TeamsError::Transport(ref reason)) if reason.starts_with("OpenID metadata fetch failed")),
        "{verified:?}"
    );
    Ok(())
}

#[tokio::test]
async fn openid_metadata_that_is_not_json_is_refused() -> TestResult {
    let (fake, signer) = published().await?;
    *fake.openid.lock() = (StatusCode::OK, "<html>maintenance</html>".to_owned());
    let reason = refusal(
        fake.verifier()
            .verify_request(&signer.bearer(&claims())?, "msteams", NOW)
            .await,
    )?;
    assert!(reason.starts_with("invalid OpenID metadata"), "{reason}");
    Ok(())
}

#[tokio::test]
async fn openid_metadata_without_jwks_uri_is_refused() -> TestResult {
    let (fake, signer) = published().await?;
    let verifier = fake.verifier();
    let bearer = signer.bearer(&claims())?;
    for metadata in [
        json!({ "issuer": "https://api.botframework.com" }),
        json!({ "jwks_uri": "" }),
    ] {
        *fake.openid.lock() = (StatusCode::OK, metadata.to_string());
        let reason = refusal(verifier.verify_request(&bearer, "msteams", NOW).await)?;
        assert_eq!(reason, "OpenID metadata missing jwks_uri");
    }
    assert_eq!(fake.fetches(), (2, 0));
    Ok(())
}

#[tokio::test]
async fn unreachable_jwks_is_a_transport_error() -> TestResult {
    let (fake, signer) = published().await?;
    *fake.openid.lock() = (
        StatusCode::OK,
        json!({ "jwks_uri": format!("{}/jwks", closed_base().await?) }).to_string(),
    );
    let verified = fake
        .verifier()
        .verify_request(&signer.bearer(&claims())?, "msteams", NOW)
        .await;
    assert!(
        matches!(verified, Err(TeamsError::Transport(ref reason)) if reason.starts_with("JWKS fetch failed")),
        "{verified:?}"
    );
    Ok(())
}

#[tokio::test]
async fn jwks_that_is_not_json_is_refused() -> TestResult {
    let (fake, signer) = published().await?;
    *fake.jwks.lock() = (StatusCode::OK, "keys".to_owned());
    let reason = refusal(
        fake.verifier()
            .verify_request(&signer.bearer(&claims())?, "msteams", NOW)
            .await,
    )?;
    assert!(reason.starts_with("invalid JWKS JSON"), "{reason}");
    Ok(())
}

#[tokio::test]
async fn jwks_without_a_keys_list_has_no_key() -> TestResult {
    let (fake, signer) = published().await?;
    *fake.jwks.lock() = (StatusCode::OK, json!({ "keys": "none" }).to_string());
    let reason = refusal(
        fake.verifier()
            .verify_request(&signer.bearer(&claims())?, "msteams", NOW)
            .await,
    )?;
    assert_eq!(reason, "signing kid 'kid-1' not found in JWKS");
    Ok(())
}

#[tokio::test]
async fn unusable_jwks_entries_are_skipped() -> TestResult {
    let signer = Signer::new("kid-good")?;
    let mut padded = signer.jwk(&["msteams"]);
    // Padding some publishers leave on base64url values is accepted.
    padded["e"] = json!(format!("{}=", padded["e"].as_str().ok_or("e")?));
    let fake = FakeIdentity::start(vec![
        json!({ "kid": "kid-no-modulus", "kty": "RSA", "e": "AQAB" }),
        json!({ "kid": "kid-bad-modulus", "kty": "RSA", "n": "@@", "e": "AQAB" }),
        padded,
    ])
    .await?;
    let mut verifier = fake.verifier();
    verifier.unknown_kid_refresh_cooldown = Duration::ZERO;

    let verified = verifier
        .verify_request(&signer.bearer(&claims())?, "msteams", NOW)
        .await?;
    assert_eq!(verified.audience, APP_ID);
    for kid in ["kid-no-modulus", "kid-bad-modulus"] {
        let reason = refusal(
            verifier
                .verify_request(&Signer::new(kid)?.bearer(&claims())?, "msteams", NOW)
                .await,
        )?;
        assert_eq!(reason, format!("signing kid '{kid}' not found in JWKS"));
    }
    Ok(())
}

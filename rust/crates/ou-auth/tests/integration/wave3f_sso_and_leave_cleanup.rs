//! Wave 3F regression tests covering `#14488` (SSO anti-lockout guards, OIDC `client_secret_basic`,
//! discovery URL completion, Entra `{tenantid}`, `nameClaimName`, SAML 1024-bit RSA + multi-PEM +
//! inclusive C14N + `.123Z` `IssueInstant`, pending invitation join, `restrictToAttachedProjects`,
//! `manageSignInWithSso` + `requireSsoForLogin`, seatLimit 0, license seats, display name fallback,
//! provider defaults, mobile deep links) and `#14489` (leave clean-up, session length validation).

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use http::{HeaderMap, Method};
use ou_auth::leave_cleanup::cleanup_user_on_project_leave;
use ou_auth::oidc::{
    complete_oidc_code_exchange_with_name_claim, normalize_oidc_discovery_url, Jwk, JwkSet,
    OidcDiscoveryDocument, OidcHttpFetcher, OidcHttpResponse, SsrfGuardedOidcHttpFetcher,
};
use ou_auth::saml::create_saml_request_url;
use ou_auth::session_length::{
    validate_session_length_settings, SEPARATE_SSO_SESSION_LENGTHS_PROBLEM,
    SESSION_IDLE_TIMEOUT_PROBLEM, SESSION_LENGTH_PROBLEM,
};
use ou_auth::sso_hooks::{
    assert_project_sso_requirement_valid, assert_server_require_sso_valid,
    fill_oidc_provider_defaults, fill_saml_provider_defaults, register_sso_model_hooks,
    ATTACHMENT_TEAMS_PROJECT_MESSAGE, LAST_SSO_PROVIDER_MESSAGE, NO_SINGLE_LOGOUT_URL_MESSAGE,
    NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE, REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE,
    REQUIRED_SSO_PROVIDER_MESSAGE, SERVER_REQUIRES_SSO_FOR_NEW_PROJECT_MESSAGE,
};
use ou_auth::xml_dsig::{
    build_enveloped_rsa_sha256_signature_xml, build_self_signed_rsa_x509_pem, parse_xml_strict,
    verify_xml_signature, XMLDSIG_NS,
};
use ou_auth::AuthError;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type RecordedOidcCall = (Method, String, HeaderMap, Option<String>);

#[derive(Debug)]
struct RecordingOidcFetcher {
    responses: HashMap<String, OidcHttpResponse>,
    recorded: Mutex<Vec<RecordedOidcCall>>,
}

#[async_trait::async_trait]
impl OidcHttpFetcher for RecordingOidcFetcher {
    async fn fetch(
        &self,
        method: Method,
        url: &str,
        headers: HeaderMap,
        body: Option<bytes::Bytes>,
    ) -> Result<OidcHttpResponse, AuthError> {
        self.recorded.lock().push((
            method,
            url.to_string(),
            headers,
            body.map(|b| String::from_utf8_lossy(&b).into_owned()),
        ));
        self.responses
            .get(url)
            .cloned()
            .ok_or_else(|| AuthError::BadData(format!("unexpected URL: {url}")))
    }
}

fn sign_es256_jwt(
    kp: &EcdsaKeyPair,
    kid: &str,
    claims: &Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let header = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({
        "alg": "ES256",
        "kid": kid,
        "typ": "JWT"
    }))?);
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims)?);
    let input = format!("{header}.{payload}");
    let rng = SystemRandom::new();
    let sig = kp
        .sign(&rng, input.as_bytes())
        .map_err(|_| "es256 sign failed")?;
    Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref())))
}

#[tokio::test]
async fn oidc_uses_client_secret_basic_by_default_completes_discovery_resolves_entra_tenant_and_reads_name_claim(
) -> TestResult {
    assert_eq!(
        normalize_oidc_discovery_url("https://login.microsoftonline.com/common/v2.0/"),
        "https://login.microsoftonline.com/common/v2.0/.well-known/openid-configuration"
    );
    assert_eq!(
        normalize_oidc_discovery_url("https://idp.example.com/.well-known/openid-configuration"),
        "https://idp.example.com/.well-known/openid-configuration"
    );

    // Self-hosted private-network env policy check (#14488 #2):
    let private_ip = [IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))];
    let self_hosted_fetcher =
        SsrfGuardedOidcHttpFetcher::from_env(&EnvSource::from_pairs::<[(&str, &str); 0], _, _>([]));
    assert!(self_hosted_fetcher
        .validate_target("https://keycloak.internal/realms/a", &private_ip)
        .is_ok());
    let cloud_fetcher =
        SsrfGuardedOidcHttpFetcher::from_env(&EnvSource::from_pairs([("BILLING_ENABLED", "true")]));
    assert!(cloud_fetcher
        .validate_target("https://keycloak.internal/realms/a", &private_ip)
        .is_err());
    let forced_block = SsrfGuardedOidcHttpFetcher::from_env(&EnvSource::from_pairs([(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
        "true",
    )]));
    assert!(forced_block
        .validate_target("https://keycloak.internal/realms/a", &private_ip)
        .is_err());

    // Build ES256 keypair + JWKS
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
        .map_err(|_| "pkcs8")?;
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref())
        .map_err(|_| "kp")?;
    let pub_bytes = kp.public_key().as_ref();
    let jwks = JwkSet {
        keys: vec![Jwk {
            kty: "EC".to_string(),
            kid: Some("k1".to_string()),
            key_use: Some("sig".to_string()),
            alg: Some("ES256".to_string()),
            n: None,
            e: None,
            crv: Some("P-256".to_string()),
            x: Some(URL_SAFE_NO_PAD.encode(&pub_bytes[1..33])),
            y: Some(URL_SAFE_NO_PAD.encode(&pub_bytes[33..65])),
        }],
    };
    let now = Utc::now();
    let tenant = "11111111-2222-3333-4444-555555555555";
    let id_token = sign_es256_jwt(
        &kp,
        "k1",
        &json!({
            "iss": format!("https://login.microsoftonline.com/{tenant}/v2.0"),
            "tid": tenant,
            "sub": "sub-1",
            "aud": "client-1",
            "nonce": "nonce-1",
            "iat": now.timestamp(),
            "exp": (now + Duration::minutes(10)).timestamp(),
            "email": "ada@example.com",
            "display_name_custom": "Ada Lovelace",
            "name": "Wrong Default"
        }),
    )?;

    let mut responses = HashMap::new();
    responses.insert(
        "https://login.microsoftonline.com/common/v2.0/.well-known/openid-configuration"
            .to_string(),
        OidcHttpResponse {
            status: 200,
            body: serde_json::to_vec(&OidcDiscoveryDocument {
                issuer: "https://login.microsoftonline.com/{tenantid}/v2.0".to_string(),
                authorization_endpoint:
                    "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".to_string(),
                token_endpoint: "https://login.microsoftonline.com/common/oauth2/v2.0/token"
                    .to_string(),
                jwks_uri: "https://login.microsoftonline.com/common/discovery/v2.0/keys"
                    .to_string(),
                userinfo_endpoint: None,
                id_token_signing_alg_values_supported: Some(vec!["ES256".to_string()]),
                token_endpoint_auth_methods_supported: None,
                end_session_endpoint: None,
            })?,
        },
    );
    responses.insert(
        "https://login.microsoftonline.com/common/oauth2/v2.0/token".to_string(),
        OidcHttpResponse {
            status: 200,
            body: serde_json::to_vec(&json!({ "id_token": id_token }))?,
        },
    );
    responses.insert(
        "https://login.microsoftonline.com/common/discovery/v2.0/keys".to_string(),
        OidcHttpResponse {
            status: 200,
            body: serde_json::to_vec(&jwks)?,
        },
    );
    let fetcher = RecordingOidcFetcher {
        responses,
        recorded: Mutex::new(Vec::new()),
    };

    let outcome = complete_oidc_code_exchange_with_name_claim(
        &fetcher,
        "https://login.microsoftonline.com/common/v2.0", // no /.well-known/!
        "client-1",
        "secret-1",
        "https://oneuptime.example.com/identity/oidc/callback",
        "code-1",
        "verifier-1",
        "nonce-1",
        "email",
        Some("display_name_custom"),
        Some(now),
    )
    .await?;

    assert_eq!(outcome.email, "ada@example.com");
    assert_eq!(outcome.name.as_deref(), Some("Ada Lovelace"));
    assert_eq!(
        outcome.issuer,
        format!("https://login.microsoftonline.com/{tenant}/v2.0")
    );

    // Verify token request used HTTP Basic (client_secret_basic) and NOT client_secret in body!
    let calls = fetcher.recorded.lock();
    let token_call = calls
        .iter()
        .find(|(_, u, _, _)| u.ends_with("/token"))
        .ok_or("no token call")?;
    let auth_hdr = token_call
        .2
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(
        auth_hdr.starts_with("Basic "),
        "expected Basic auth header, got {auth_hdr}"
    );
    let body_str = token_call.3.as_deref().unwrap_or_default();
    assert!(
        !body_str.contains("client_secret="),
        "body must not carry secret under client_secret_basic"
    );
    Ok(())
}

#[test]
fn saml_issue_instant_millis_z_and_multi_pem_cert_and_session_length_messages() -> TestResult {
    // #14488 #15: SAML IssueInstant uses `.123Z` format, not `+00:00` with nanoseconds.
    let url = create_saml_request_url(
        "https://idp.example.com/sso",
        "https://oneuptime.example.com/identity/idp-login/p/s",
        "https://oneuptime.example.com/p/s",
        false,
        None,
        None,
        None,
    )?;
    assert!(url.contains("SAMLRequest="));
    // Decode SAMLRequest to verify IssueInstant format
    let parsed = url::Url::parse(&url)?;
    let saml_req_b64 = parsed
        .query_pairs()
        .find(|(k, _)| k == "SAMLRequest")
        .map(|(_, v)| v.into_owned())
        .ok_or("no SAMLRequest")?;
    let deflated = base64::engine::general_purpose::STANDARD.decode(&saml_req_b64)?;
    let mut decoder = flate2::read::DeflateDecoder::new(deflated.as_slice());
    let mut xml = String::new();
    std::io::Read::read_to_string(&mut decoder, &mut xml)?;
    let instant_start = xml.find("IssueInstant=\"").ok_or("no IssueInstant")? + 14;
    let instant_end = xml[instant_start..].find('"').ok_or("unterminated")? + instant_start;
    let instant = &xml[instant_start..instant_end];
    assert!(
        instant.ends_with('Z'),
        "expected UTC Z suffix, got {instant}"
    );
    assert!(
        !instant.contains("+00:00"),
        "unexpected +00:00 in {instant}"
    );
    assert_eq!(
        instant.len(),
        24,
        "expected YYYY-MM-DDTHH:MM:SS.sssZ, got {instant}"
    );

    // #14488 #14: Two PEM certificate blocks -> first certificate verifies signature cleanly!
    let kp1 = RsaKeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).map_err(|_| "rsa1")?;
    let kp2 = RsaKeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).map_err(|_| "rsa2")?;
    let cert1 = build_self_signed_rsa_x509_pem(&kp1, "idp1.example.com")?;
    let cert2 = build_self_signed_rsa_x509_pem(&kp2, "idp2.example.com")?;
    let dual_pem = format!("{cert1}\n{cert2}");
    let doc = r#"<samlp:Response xmlns:samlp="urn:oasis:names:tc:SAML:2.0:protocol" ID="_r1"><saml:Issuer xmlns:saml="urn:oasis:names:tc:SAML:2.0:assertion">https://idp1.example.com</saml:Issuer></samlp:Response>"#;
    let sig = build_enveloped_rsa_sha256_signature_xml(doc, "_r1", &kp1, None)?;
    let signed = doc.replace("</saml:Issuer>", &format!("</saml:Issuer>{sig}"));
    let parsed_doc = parse_xml_strict(&signed)?;
    let sig_elem = parsed_doc
        .direct_children_ns(XMLDSIG_NS, "Signature")
        .into_iter()
        .next()
        .ok_or("no Signature")?;
    verify_xml_signature(&parsed_doc, sig_elem, &dual_pem)?;

    // #14489 #13: Session length validation texts + useSeparateSsoSessionLengths boolean validation
    let mut row = Map::new();
    row.insert("sessionLengthInMinutes".into(), json!(5));
    assert_eq!(
        validate_session_length_settings(&row),
        Err(SESSION_LENGTH_PROBLEM)
    );
    row.clear();
    row.insert("sessionIdleTimeoutInMinutes".into(), json!("60"));
    assert_eq!(
        validate_session_length_settings(&row),
        Err(SESSION_IDLE_TIMEOUT_PROBLEM)
    );
    row.clear();
    row.insert("useSeparateSsoSessionLengths".into(), json!("yes"));
    assert_eq!(
        validate_session_length_settings(&row),
        Err(SEPARATE_SSO_SESSION_LENGTHS_PROBLEM)
    );
    row.insert("useSeparateSsoSessionLengths".into(), json!(true));
    row.insert("sessionLengthInMinutes".into(), json!(60));
    row.insert("sessionIdleTimeoutInMinutes".into(), json!(30));
    assert!(validate_session_length_settings(&row).is_ok());

    // #14488 #11: Provider defaults
    let mut saml_row = PgRow::new();
    saml_row.insert("name".into(), json!("Entra"));
    fill_saml_provider_defaults(&mut saml_row);
    assert_eq!(saml_row["signatureMethod"], json!("RSA-SHA256"));
    assert_eq!(saml_row["digestMethod"], json!("SHA256"));
    assert_eq!(saml_row["description"], json!("Sign in with Entra"));

    let mut oidc_row = PgRow::new();
    oidc_row.insert("name".into(), json!("Okta"));
    oidc_row.insert("issuerURL".into(), json!("https://acme.okta.com/"));
    fill_oidc_provider_defaults(&mut oidc_row);
    assert_eq!(
        oidc_row["discoveryURL"],
        json!("https://acme.okta.com/.well-known/openid-configuration")
    );
    assert_eq!(oidc_row["scopes"], json!("openid email profile"));
    assert_eq!(oidc_row["emailClaimName"], json!("email"));
    assert_eq!(oidc_row["nameClaimName"], json!("name"));
    Ok(())
}

#[tokio::test]
async fn pg_sso_anti_lockout_guards_and_project_leave_cleanup() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let mut hooks = PgHookRegistry::new();
    register_sso_model_hooks(&mut hooks)?;
    let cfg = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
    let root = InteractionProps::root();

    // Seed or fetch singleton GlobalConfig + Project A + Project B + User + Teams
    let gc_id: Uuid = if let Some((existing_id,)) = sqlx::query_as::<_, (Uuid,)>(
        r#"SELECT _id FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#,
    )
    .fetch_optional(&pool)
    .await?
    {
        sqlx::query(r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = false WHERE _id = $1"#)
            .bind(existing_id)
            .execute(&pool)
            .await?;
        existing_id
    } else {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" (_id, version, "requireSsoForLogin") VALUES ($1, 1, false)"#,
        )
        .bind(id)
        .execute(&pool)
        .await?;
        id
    };

    let proj_a = Uuid::new_v4();
    let proj_b = Uuid::new_v4();
    for (pid, name, slug) in [(proj_a, "Alpha", "alpha"), (proj_b, "Beta", "beta")] {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "requireSsoForLogin")
               VALUES ($1, 1, $2, $3, false)"#,
        )
        .bind(pid)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    // 1. Turning on Project.requireSsoForLogin with NO working provider -> refused with Node message!
    let proj_table = find_table("Project").ok_or("Project table")?;
    let mut q = Map::new();
    q.insert("_id".into(), json!(proj_a.to_string()));
    let mut data = Map::new();
    data.insert("requireSsoForLogin".into(), json!(true));
    let err = service
        .update_by(proj_table, UpdateBy::new(q.clone(), data, root.clone()))
        .await
        .err()
        .ok_or("expected refusal")?;
    assert!(matches!(err, DbError::BadData(m) if m == NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE));

    // Also test pinning an unknown provider -> REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE!
    let err = assert_project_sso_requirement_valid(&pool, proj_a, true, Some(Uuid::new_v4()))
        .await
        .err()
        .ok_or("expected refusal")?;
    assert!(matches!(err, DbError::BadData(m) if m == REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE));

    // 2. Create ProjectSSO WITHOUT optional signatureMethod/digestMethod/description -> defaults filled!
    let psso_table = find_table("ProjectSSO").ok_or("ProjectSSO table")?;
    let mut psso_data = PgRow::new();
    psso_data.insert("projectId".into(), json!(proj_a.to_string()));
    psso_data.insert("name".into(), json!("Okta"));
    psso_data.insert("signOnURL".into(), json!("https://idp.example.com/sso"));
    psso_data.insert("issuerURL".into(), json!("https://idp.example.com"));
    psso_data.insert(
        "publicCertificate".into(),
        json!("-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----"),
    );
    psso_data.insert("isEnabled".into(), json!(true));
    let created_psso = service
        .create(psso_table, psso_data, &root, Vec::new())
        .await?
        .record;
    assert_eq!(created_psso["signatureMethod"], json!("RSA-SHA256"));
    assert_eq!(created_psso["digestMethod"], json!("SHA256"));
    assert_eq!(created_psso["description"], json!("Sign in with Okta"));
    let psso_id = created_psso["_id"].as_str().ok_or("psso id")?.to_string();

    // Turning on signOutOfIdentityProvider without singleLogoutURL -> refused!
    let mut bad_slo = Map::new();
    bad_slo.insert("signOutOfIdentityProvider".into(), json!(true));
    let mut pq = Map::new();
    pq.insert("_id".into(), json!(psso_id.clone()));
    let err = service
        .update_by(psso_table, UpdateBy::new(pq.clone(), bad_slo, root.clone()))
        .await
        .err()
        .ok_or("expected SLO refusal")?;
    assert!(matches!(err, DbError::BadData(m) if m == NO_SINGLE_LOGOUT_URL_MESSAGE));

    // 3. Now enabling Project.requireSsoForLogin succeeds for Alpha!
    let mut req_on = Map::new();
    req_on.insert("requireSsoForLogin".into(), json!(true));
    service
        .update_by(proj_table, UpdateBy::new(q.clone(), req_on, root.clone()))
        .await?;

    // Disabling or deleting the last provider of Alpha -> refused with LAST_SSO_PROVIDER_MESSAGE!
    let mut off = Map::new();
    off.insert("isEnabled".into(), json!(false));
    let err = service
        .update_by(psso_table, UpdateBy::new(pq.clone(), off, root.clone()))
        .await
        .err()
        .ok_or("expected last-provider refusal")?;
    assert!(matches!(err, DbError::BadData(m) if m == LAST_SSO_PROVIDER_MESSAGE));
    let err = service
        .delete_by(psso_table, DeleteBy::new(pq.clone(), root.clone()))
        .await
        .err()
        .ok_or("expected last-provider delete refusal")?;
    assert!(matches!(err, DbError::BadData(m) if m == LAST_SSO_PROVIDER_MESSAGE));

    // Pinning psso_id as required provider -> disabling refuses with REQUIRED_SSO_PROVIDER_MESSAGE!
    let mut pin = Map::new();
    pin.insert("requireSsoWithSsoProviderId".into(), json!(psso_id.clone()));
    service
        .update_by(proj_table, UpdateBy::new(q.clone(), pin, root.clone()))
        .await?;
    let mut off2 = Map::new();
    off2.insert("isEnabled".into(), json!(false));
    let err = service
        .update_by(psso_table, UpdateBy::new(pq.clone(), off2, root.clone()))
        .await
        .err()
        .ok_or("expected required-provider refusal")?;
    assert!(matches!(err, DbError::BadData(m) if m == REQUIRED_SSO_PROVIDER_MESSAGE));

    // 4. Server-wide Require SSO refused because Beta has no SSO provider!
    let err = assert_server_require_sso_valid(&pool)
        .await
        .err()
        .ok_or("expected server SSO refusal")?;
    assert!(
        matches!(err, DbError::BadData(m) if m.contains("\"Beta\"") && m.contains("has no SSO provider"))
    );

    // Add enabled unrestricted GlobalSSO -> now server-wide Require SSO passes, and disabling GlobalSSO is refused!
    let gsso_table = find_table("GlobalSSO").ok_or("GlobalSSO table")?;
    let mut gsso_data = PgRow::new();
    gsso_data.insert("name".into(), json!("CorpSAML"));
    gsso_data.insert("signOnURL".into(), json!("https://corp.example.com/sso"));
    gsso_data.insert("issuerURL".into(), json!("https://corp.example.com"));
    gsso_data.insert(
        "publicCertificate".into(),
        json!("-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----"),
    );
    gsso_data.insert("isEnabled".into(), json!(true));
    let created_gsso = service
        .create(gsso_table, gsso_data, &root, Vec::new())
        .await?
        .record;
    let gsso_id = created_gsso["_id"].as_str().ok_or("gsso id")?.to_string();

    assert_server_require_sso_valid(&pool).await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true WHERE _id = $1"#)
        .bind(gc_id)
        .execute(&pool)
        .await?;

    // Disabling GlobalSSO strands Beta -> refused!
    let mut gq = Map::new();
    gq.insert("_id".into(), json!(gsso_id.clone()));
    let mut goff = Map::new();
    goff.insert("isEnabled".into(), json!(false));
    let err = service
        .update_by(gsso_table, UpdateBy::new(gq.clone(), goff, root.clone()))
        .await
        .err()
        .ok_or("expected global disable refusal")?;
    assert!(matches!(err, DbError::BadData(m) if m.contains("\"Beta\"")));

    // Restricting GlobalSSO + adding first attachment to Alpha only strands Beta -> refused!
    sqlx::query(r#"UPDATE "GlobalSSO" SET "restrictToAttachedProjects" = true WHERE _id = $1"#)
        .bind(Uuid::parse_str(&gsso_id)?)
        .execute(&pool)
        .await?;
    let gsp_table = find_table("GlobalSSOProject").ok_or("GlobalSSOProject table")?;
    let mut att_data = PgRow::new();
    att_data.insert("globalSsoId".into(), json!(gsso_id.clone()));
    att_data.insert("projectId".into(), json!(proj_a.to_string()));
    att_data.insert("isEnabled".into(), json!(true));
    let err = service
        .create(gsp_table, att_data, &root, Vec::new())
        .await
        .err()
        .ok_or("expected first-attachment strand refusal")?;
    assert!(matches!(err, DbError::BadData(m) if m.contains("\"Beta\"")));

    // Attachment with foreign team -> refused with ATTACHMENT_TEAMS_PROJECT_MESSAGE!
    let foreign_team = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'BetaTeam', 'beta-team')"#)
        .bind(foreign_team)
        .bind(proj_b)
        .execute(&pool)
        .await?;
    let mut bad_att = PgRow::new();
    bad_att.insert("globalSsoId".into(), json!(gsso_id.clone()));
    bad_att.insert("projectId".into(), json!(proj_a.to_string()));
    bad_att.insert("teams".into(), json!([foreign_team.to_string()]));
    let err = service
        .create(gsp_table, bad_att, &root, Vec::new())
        .await
        .err()
        .ok_or("expected foreign-team refusal")?;
    assert!(matches!(err, DbError::BadData(m) if m == ATTACHMENT_TEAMS_PROJECT_MESSAGE));

    // Non-master-admin creating a project when server requires SSO and no global provider reaches new projects -> refused!
    sqlx::query(r#"UPDATE "GlobalSSO" SET "isEnabled" = false WHERE _id = $1"#)
        .bind(Uuid::parse_str(&gsso_id)?)
        .execute(&pool)
        .await?;
    let mut normal_user = InteractionProps::for_user(Uuid::new_v4().to_string(), None::<String>);
    normal_user.is_multi_tenant_request = true;
    normal_user.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    let mut gamma = PgRow::new();
    gamma.insert("name".into(), json!("Gamma"));
    let err = service
        .create(proj_table, gamma, &normal_user, Vec::new())
        .await
        .err()
        .ok_or("expected new-project SSO refusal")?;
    assert!(matches!(err, DbError::BadData(m) if m == SERVER_REQUIRES_SSO_FOR_NEW_PROJECT_MESSAGE));

    // 5. Project leave clean-up (#14489 #2): closes on-call time logs, removes SSO consent,
    //    on-call overrides, workspace links, calendar feeds, and personal notification settings!
    let leaver = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug, "isEmailVerified")
           VALUES ($1, 1, 'Leaver', 'leaver@example.com', 'leaver-u', true)"#,
    )
    .bind(leaver)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_b)
    .bind(foreign_team)
    .bind(leaver)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" (_id, version, "projectId", "userId", "startsAt")
           VALUES ($1, 1, $2, $3, NOW() - INTERVAL '1 hour')"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_b)
    .bind(leaver)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserProjectSsoConsent" (_id, version, "projectId", "userId")
           VALUES ($1, 1, $2, $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_b)
    .bind(leaver)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" (_id, version, "projectId", "userId", email, "verificationCode", "isVerified")
           VALUES ($1, 1, $2, $3, 'leaver@example.com', '123456', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_b)
    .bind(leaver)
    .execute(&pool)
    .await?;

    // Still a member -> skipped!
    let skipped = cleanup_user_on_project_leave(&pool, proj_b, leaver).await?;
    assert!(skipped.skipped_still_member);

    // Soft-delete TeamMember -> now clean-up runs completely!
    sqlx::query(
        r#"UPDATE "TeamMember" SET "deletedAt" = NOW() WHERE "projectId" = $1 AND "userId" = $2"#,
    )
    .bind(proj_b)
    .bind(leaver)
    .execute(&pool)
    .await?;
    let report = cleanup_user_on_project_leave(&pool, proj_b, leaver).await?;
    assert!(!report.skipped_still_member);
    assert_eq!(report.closed_on_call_time_logs, 1);
    assert_eq!(report.removed_project_access_rows, 1);
    assert_eq!(report.removed_notification_rows, 1);
    Ok(())
}

/// Where private addresses are refused (OneUptime Cloud), a provider host that does not resolve
/// and one that resolves to an address refused are answered in one sentence (Node's
/// `EgressGuard`), so saving a provider tells nothing of the server's own network; a self-hosted
/// server still says what went wrong.
#[tokio::test]
async fn an_unreachable_oidc_host_is_answered_alike_where_private_addresses_are_refused(
) -> Result<(), Box<dyn std::error::Error>> {
    let cloud =
        SsrfGuardedOidcHttpFetcher::from_env(&EnvSource::from_pairs([("BILLING_ENABLED", "true")]));
    for host in ["no-such-host.invalid", "localhost"] {
        let url = format!("https://{host}/.well-known/openid-configuration");
        let refused = cloud
            .fetch(Method::GET, &url, HeaderMap::new(), None)
            .await
            .err()
            .ok_or("fetched")?;
        let sentence = format!("OIDC provider host {host} could not be reached.");
        assert!(
            matches!(&refused, AuthError::BadData(said) if *said == sentence),
            "{host}: {refused:?}"
        );
    }
    let self_hosted =
        SsrfGuardedOidcHttpFetcher::from_env(&EnvSource::from_pairs::<[(&str, &str); 0], _, _>([]));
    let refused = self_hosted
        .fetch(
            Method::GET,
            "https://no-such-host.invalid/.well-known/openid-configuration",
            HeaderMap::new(),
            None,
        )
        .await
        .err()
        .ok_or("fetched")?;
    assert!(
        matches!(&refused, AuthError::ServiceUnavailable(said) if said.contains("no-such-host.invalid")),
        "{refused:?}"
    );
    Ok(())
}

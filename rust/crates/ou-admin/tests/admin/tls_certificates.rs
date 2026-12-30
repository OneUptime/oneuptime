//! OneUptime Health's TLS certificate check (`tls-certificates`, #14399):
//! what the certificate people get at HOST means, read from certificates
//! made as the test runs (the ingress's temporary one, one for another name,
//! an untrusted one, an expired one, one not valid yet, one expiring soon and
//! a fine one) and from servers the test starts, as the Node release's
//! `ServedCertificate.test.ts` holds them; the findings the Admin Dashboard
//! reads of it and of HOST's certificate OneUptime orders
//! (`ServedCertificateFindings.test.ts`, `TlsCertificateFindings.test.ts`);
//! and the check as OneUptime Health makes it, on a database.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Duration, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::health_catalogue::{catalogue, HealthFinding, PluralCount};
use ou_admin::health_findings::PgInstallationHealthFindings;
use ou_admin::network_check::{
    check_host, NetworkCheckOptions, NetworkCheckOutcome, NetworkCheckService, NetworkCheckTarget,
};
use ou_admin::network_page::{
    read_custom_domain_certificate_counts, NetworkPageCustomDomainCertificates,
    NetworkPageFailureReason,
};
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::support_bundle_probes::tls_certificates_summary;
use ou_admin::tls_certificates::{
    check_served_certificate, classify, read_primary_host_tls_certificate_issues,
    read_served_certificate, served_certificate_findings, target_of, tls_certificate_findings,
    PeerCertificate, ServedCertificateFact, ServedCertificateState, ServedCertificateTarget,
    TlsCertificateIssue, TlsCertificateSettings, TlsCertificateStatus, ORDER_FAILURE_KEY_PREFIX,
    TLS_CERTIFICATES_CHECK,
};
use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState, HealthSettings};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::setup::InstallKind;
use ou_http_kit::{ProxyConfig, TrustRoots};
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use rcgen::{
    date_time_ymd, BasicConstraints, CertificateParams, CertifiedIssuer, DistinguishedName, DnType,
    IsCa, KeyPair,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt;
use uuid::Uuid;

use crate::audit_coverage::state_with_pg;
use crate::support::TestResult;

const HOST: &str = "oneuptime.example.com";

/// Now, as the Node suite has it: 2026-12-04T10:00:00Z.
fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 4, 10, 0, 0)
        .single()
        .unwrap_or_default()
}

/// `params`, valid from `from` hours after `base` to `to` hours after it.
fn valid_around(
    base: DateTime<Utc>,
    mut params: CertificateParams,
    from: i64,
    to: i64,
) -> CertificateParams {
    let epoch = date_time_ymd(1970, 1, 1);
    let at = |hours: i64| {
        let seconds = base.timestamp() + hours * 3600;
        epoch + StdDuration::from_secs(u64::try_from(seconds).unwrap_or_default())
    };
    params.not_before = at(from);
    params.not_after = at(to);
    params
}

/// `params`, valid from `from` hours after [`now`] to `to` hours after it.
fn valid(params: CertificateParams, from: i64, to: i64) -> CertificateParams {
    valid_around(now(), params, from, to)
}

/// `params`, valid from `from` hours from the real now to `to` hours from
/// it: what a server this test starts presents, as a client checks it now.
fn live(params: CertificateParams, from: i64, to: i64) -> CertificateParams {
    valid_around(Utc::now(), params, from, to)
}

const DAY: i64 = 24;

/// A certificate authority named `organization` and `common_name`.
fn authority(
    organization: &str,
    common_name: &str,
) -> Result<CertifiedIssuer<'static, KeyPair>, Box<dyn std::error::Error + Send + Sync>> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(DnType::CountryName, "US");
    params
        .distinguished_name
        .push(DnType::OrganizationName, organization);
    params
        .distinguished_name
        .push(DnType::CommonName, common_name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    Ok(CertifiedIssuer::self_signed(params, KeyPair::generate()?)?)
}

/// A certificate and its key.
struct Made {
    der: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

/// A certificate for `names`, valid as `params` says, that `issuer` signed.
fn signed(
    params: CertificateParams,
    issuer: &CertifiedIssuer<'static, KeyPair>,
) -> Result<Made, Box<dyn std::error::Error + Send + Sync>> {
    let key = KeyPair::generate()?;
    let certificate = params.signed_by(&key, issuer)?;
    Ok(Made {
        der: certificate.der().clone(),
        key: PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
    })
}

/// The ingress's temporary certificate for `name`: it signs itself, as
/// O=OneUptime, OU=Ingress.
fn ingress_placeholder(
    name: &str,
    base: DateTime<Utc>,
    to_hours: i64,
) -> Result<Made, Box<dyn std::error::Error + Send + Sync>> {
    let mut params = valid_around(
        base,
        CertificateParams::new(vec![name.to_string()])?,
        -DAY,
        to_hours,
    );
    for (kind, value) in [
        (DnType::CountryName, "US"),
        (DnType::StateOrProvinceName, "CA"),
        (DnType::LocalityName, "San Francisco"),
        (DnType::OrganizationName, "OneUptime"),
        (DnType::OrganizationalUnitName, "Ingress"),
        (DnType::CommonName, name),
    ] {
        params.distinguished_name.push(kind, value);
    }
    let key = KeyPair::generate()?;
    let certificate = params.self_signed(&key)?;
    Ok(Made {
        der: certificate.der().clone(),
        key: PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
    })
}

fn names(names: &[&str]) -> Result<CertificateParams, rcgen::Error> {
    CertificateParams::new(
        names
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>(),
    )
}

fn peer(made: &Made) -> Result<PeerCertificate, String> {
    PeerCertificate::from_der(&made.der).ok_or_else(|| "the certificate reads".to_string())
}

fn classified(
    made: &Made,
    authorization_error: Option<&str>,
) -> Result<ServedCertificateFact, String> {
    Ok(classify(
        HOST,
        HOST,
        &peer(made)?,
        authorization_error,
        now(),
    ))
}

// ============================================================================
// What the certificate people get means (`ServedCertificate.classify`)
// ============================================================================

#[test]
fn each_certificate_people_may_get_is_said_as_what_it_is() -> TestResult {
    let lets_encrypt = authority("Let's Encrypt", "R11")?;
    let state = |made: &Made, error: Option<&str>| -> Result<ServedCertificateState, String> {
        Ok(classified(made, error)?.state)
    };

    // The ingress's temporary certificate: Let's Encrypt has not issued HOST's yet.
    let placeholder = classified(
        &ingress_placeholder(HOST, now(), 3 * DAY)?,
        Some("DEPTH_ZERO_SELF_SIGNED_CERT"),
    )?;
    assert_eq!(placeholder.state, ServedCertificateState::Placeholder);
    assert_eq!(placeholder.issuer.as_deref(), Some("OneUptime"));

    // One for another name; a wildcard that covers HOST is its name.
    let other = signed(
        valid(
            names(&["status.example.com", "www.example.com"])?,
            -60 * DAY,
            30 * DAY,
        ),
        &lets_encrypt,
    )?;
    let wrong = classified(&other, Some("ERR_TLS_CERT_ALTNAME_INVALID"))?;
    assert_eq!(wrong.state, ServedCertificateState::WrongName);
    assert_eq!(wrong.issuer.as_deref(), Some("Let's Encrypt"));
    let wildcard = signed(
        valid(names(&["*.example.com"])?, -60 * DAY, 30 * DAY),
        &lets_encrypt,
    )?;
    assert_eq!(state(&wildcard, None)?, ServedCertificateState::Ok);

    // One browsers do not trust, with Node's reason, said whole.
    let internal = authority("Acme Internal CA", "Acme Root")?;
    let untrusted = signed(valid(names(&[HOST])?, -60 * DAY, 30 * DAY), &internal)?;
    assert_eq!(
        classified(&untrusted, Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE"))?,
        ServedCertificateFact {
            state: ServedCertificateState::Untrusted,
            address: HOST.to_string(),
            issuer: Some("Acme Internal CA".to_string()),
            expires_at: Some(now() + Duration::days(30)),
            days_until_expiry: Some(30),
            reason: Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE".to_string()),
            checked_at: now(),
            is_own_certificate: None,
        }
    );

    // Expired, days left below zero; not valid yet, which is not trusted.
    let expired = classified(
        &signed(valid(names(&[HOST])?, -90 * DAY, -2 * DAY), &lets_encrypt)?,
        Some("CERT_HAS_EXPIRED"),
    )?;
    assert_eq!(expired.state, ServedCertificateState::Expired);
    assert_eq!(expired.days_until_expiry, Some(-2));
    let early = classified(
        &signed(valid(names(&[HOST])?, DAY, 90 * DAY), &lets_encrypt)?,
        None,
    )?;
    assert_eq!(early.state, ServedCertificateState::Untrusted);
    assert_eq!(early.reason.as_deref(), Some("CERT_NOT_YET_VALID"));

    // Expiring within two weeks, with its issuer and date; weeks to go is fine.
    let soon = classified(
        &signed(valid(names(&[HOST])?, -80 * DAY, 10 * DAY), &lets_encrypt)?,
        None,
    )?;
    assert_eq!(soon.state, ServedCertificateState::ExpiringSoon);
    assert_eq!(soon.issuer.as_deref(), Some("Let's Encrypt"));
    assert_eq!(soon.expires_at, Some(now() + Duration::days(10)));
    assert_eq!(soon.days_until_expiry, Some(10));
    let fine = signed(valid(names(&[HOST])?, -60 * DAY, 30 * DAY), &lets_encrypt)?;
    assert_eq!(state(&fine, None)?, ServedCertificateState::Ok);

    // A certificate that lives a day (step-ca's, #12984) expires soon only
    // in the last share of its life, as a 90-day one does in two weeks.
    let a_day = |from: i64, to: i64| signed(valid(names(&[HOST])?, from, to), &lets_encrypt);
    assert_eq!(state(&a_day(-12, 12)?, None)?, ServedCertificateState::Ok);
    assert_eq!(
        state(&a_day(-21, 3)?, None)?,
        ServedCertificateState::ExpiringSoon
    );

    // A certificate that names HOST in its common name alone is for HOST.
    let mut common = valid(names(&[])?, -60 * DAY, 30 * DAY);
    common.distinguished_name.push(DnType::CommonName, HOST);
    assert_eq!(
        state(&signed(common, &lets_encrypt)?, None)?,
        ServedCertificateState::Ok
    );

    // A server people open at its address: a certificate names that as an address.
    let address = signed(
        valid(names(&["203.0.113.7", "2001:db8::7"])?, -60 * DAY, 30 * DAY),
        &lets_encrypt,
    )?;
    for (host, expected) in [
        ("203.0.113.7", ServedCertificateState::Ok),
        ("2001:db8::7", ServedCertificateState::Ok),
        ("203.0.113.8", ServedCertificateState::WrongName),
        (HOST, ServedCertificateState::WrongName),
    ] {
        let fact = classify(host, host, &peer(&address)?, None, now());
        assert_eq!(fact.state, expected, "{host}");
    }

    // An issuer that names no organization is named by its common name.
    let unnamed = authority("", "Bare Root")?;
    let bare = classified(
        &signed(valid(names(&[HOST])?, -60 * DAY, 30 * DAY), &unnamed)?,
        None,
    )?;
    assert_eq!(bare.issuer.as_deref(), Some("Bare Root"));
    Ok(())
}

// ============================================================================
// What is opened, and what a server it opens serves
// ============================================================================

/// A server on 127.0.0.1 presenting `made` (with `chain` after it); its port.
async fn serve(
    made: Made,
    chain: &[CertificateDer<'static>],
) -> Result<u16, Box<dyn std::error::Error + Send + Sync>> {
    let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
    let mut certificates = vec![made.der];
    certificates.extend(chain.iter().cloned());
    let config = tokio_rustls::rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certificates, made.key)?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    drop(tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            drop(tokio::spawn(async move {
                let _ = acceptor.accept(socket).await;
            }));
        }
    }));
    Ok(port)
}

/// A port nothing listens on.
async fn closed_port() -> Result<u16, std::io::Error> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

/// A file holding `pem`, gone when the test drops it.
struct PemFile(std::path::PathBuf);

impl PemFile {
    fn new(pem: &str) -> Result<Self, std::io::Error> {
        let path = std::env::temp_dir().join(format!("ou-admin-tls-{}.pem", Uuid::new_v4()));
        std::fs::write(&path, pem)?;
        Ok(Self(path))
    }

    fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for PemFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn https_at(port: u16, trusted: Option<&PemFile>) -> TlsCertificateSettings {
    TlsCertificateSettings {
        host: format!("localhost:{port}"),
        is_https: true,
        trusted_ca_file: trusted.map(PemFile::path),
        ..TlsCertificateSettings::default()
    }
}

#[test]
fn https_host_is_opened_on_its_port_and_plain_http_is_not() {
    assert_eq!(
        target_of(&format!("{HOST}:8443"), true),
        Some(ServedCertificateTarget {
            hostname: HOST.to_string(),
            port: 8443
        })
    );
    assert_eq!(target_of(HOST, false), None);
}

#[tokio::test]
async fn a_server_is_read_as_a_browser_reads_it() -> TestResult {
    let now = Utc::now();
    let root = authority("Test Root", "Test Root")?;
    let trusted = PemFile::new(&root.pem())?;

    // The ingress's temporary certificate.
    let placeholder = serve(ingress_placeholder("localhost", Utc::now(), 3 * DAY)?, &[]).await?;
    let fact = check_served_certificate(&https_at(placeholder, None), now, true)
        .await
        .ok_or("https is checked")?;
    assert_eq!(fact.state, ServedCertificateState::Placeholder);
    assert_eq!(fact.address, format!("localhost:{placeholder}"));

    // A self-signed certificate is not trusted, with OpenSSL's reason.
    let own_key = KeyPair::generate()?;
    let self_signed = live(names(&["localhost"])?, -DAY, 90 * DAY).self_signed(&own_key)?;
    let untrusted = serve(
        Made {
            der: self_signed.der().clone(),
            key: PrivateKeyDer::from(PrivatePkcs8KeyDer::from(own_key.serialize_der())),
        },
        &[],
    )
    .await?;
    let fact = check_served_certificate(&https_at(untrusted, Some(&trusted)), now, true)
        .await
        .ok_or("https is checked")?;
    assert_eq!(fact.state, ServedCertificateState::Untrusted);
    assert_eq!(fact.reason.as_deref(), Some("DEPTH_ZERO_SELF_SIGNED_CERT"));

    // One a trusted authority signed, for another name.
    let other = serve(
        signed(live(names(&["other.test"])?, -DAY, 90 * DAY), &root)?,
        &[],
    )
    .await?;
    let fact = check_served_certificate(&https_at(other, Some(&trusted)), now, true)
        .await
        .ok_or("https is checked")?;
    assert_eq!(fact.state, ServedCertificateState::WrongName);
    assert_eq!(fact.issuer.as_deref(), Some("Test Root"));

    // The same authority's certificate for the name: untrusted until the
    // authority is one of your own (NODE_EXTRA_CA_CERTS), then fine.
    let valid_port = serve(
        signed(live(names(&["localhost"])?, -DAY, 90 * DAY), &root)?,
        &[],
    )
    .await?;
    let fact = check_served_certificate(&https_at(valid_port, None), now, true)
        .await
        .ok_or("https is checked")?;
    assert_eq!(fact.state, ServedCertificateState::Untrusted);
    assert_eq!(
        fact.reason.as_deref(),
        Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE")
    );
    let fine = check_served_certificate(&https_at(valid_port, Some(&trusted)), now, true)
        .await
        .ok_or("https is checked")?;
    assert_eq!(fine.state, ServedCertificateState::Ok);
    assert_eq!(fine.is_own_certificate, None);

    // Kept ten minutes: a check within them answers what was read, one after reads again.
    let kept = check_served_certificate(
        &https_at(valid_port, None),
        now + Duration::minutes(9),
        false,
    )
    .await
    .ok_or("https is checked")?;
    assert_eq!(kept, fine);
    let read_again = check_served_certificate(
        &https_at(valid_port, None),
        now + Duration::minutes(10),
        false,
    )
    .await
    .ok_or("https is checked")?;
    assert_eq!(read_again.state, ServedCertificateState::Untrusted);
    assert_eq!(read_again.checked_at, now + Duration::minutes(10));

    // Your own certificate for HOST (SSL_CERTIFICATE_FILE).
    let own = TlsCertificateSettings {
        serves_own_host_certificate: true,
        ..https_at(valid_port, Some(&trusted))
    };
    let fact = check_served_certificate(&own, now, true)
        .await
        .ok_or("https is checked")?;
    assert_eq!(fact.is_own_certificate, Some(true));

    // Plain HTTP, or no HOST: nothing to check.
    let plain = TlsCertificateSettings {
        is_https: false,
        ..https_at(valid_port, None)
    };
    assert_eq!(check_served_certificate(&plain, now, true).await, None);
    Ok(())
}

#[tokio::test]
async fn a_server_that_cannot_be_opened_could_not_be_checked_which_is_no_failure() -> TestResult {
    let now = Utc::now();
    let port = closed_port().await?;
    let target = ServedCertificateTarget {
        hostname: "127.0.0.1".to_string(),
        port,
    };
    let fact = read_served_certificate(
        &target,
        now,
        StdDuration::from_secs(5),
        &TrustRoots::web_pki(),
    )
    .await;
    assert_eq!(fact.state, ServedCertificateState::Unreachable);
    assert_eq!(fact.reason.as_deref(), Some("ECONNREFUSED"));
    assert_eq!(fact.address, format!("127.0.0.1:{port}"));

    // A name that does not exist. A machine without a name server gets no answer about it.
    let nowhere = ServedCertificateTarget {
        hostname: "nowhere.invalid".to_string(),
        port: 443,
    };
    let fact = read_served_certificate(
        &nowhere,
        now,
        StdDuration::from_secs(5),
        &TrustRoots::web_pki(),
    )
    .await;
    assert_eq!(fact.state, ServedCertificateState::Unreachable);
    let reason = fact.reason.as_deref();
    assert!(
        matches!(reason, Some("ENOTFOUND" | "EAI_AGAIN")),
        "{reason:?}"
    );

    // A server that takes the connection and never answers is given up on.
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let silent_port = silent.local_addr()?.port();
    let held = tokio::spawn(async move {
        let mut sockets = Vec::new();
        while let Ok((socket, _)) = silent.accept().await {
            sockets.push(socket);
        }
    });
    let target = ServedCertificateTarget {
        hostname: "127.0.0.1".to_string(),
        port: silent_port,
    };
    let fact = read_served_certificate(
        &target,
        now,
        StdDuration::from_millis(300),
        &TrustRoots::web_pki(),
    )
    .await;
    held.abort();
    assert_eq!(fact.state, ServedCertificateState::Unreachable);
    assert_eq!(fact.reason.as_deref(), Some("the connection timed out"));
    Ok(())
}

/// A proxy that opens one tunnel, to `port` of this machine whatever is asked of it: its own port,
/// and what it was asked.
async fn tunnel_to(
    port: u16,
) -> Result<(u16, JoinHandle<Result<String, std::io::Error>>), std::io::Error> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let proxy = listener.local_addr()?.port();
    let serving = tokio::spawn(async move {
        let (mut client, _) = listener.accept().await?;
        let mut asked = vec![0_u8; 1024];
        let read = client.read(&mut asked).await?;
        client
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await?;
        let mut server = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
        Ok(String::from_utf8_lossy(&asked[..read]).into_owned())
    });
    Ok((proxy, serving))
}

/// Behind a proxy that reads what goes to Twilio, the certificate is the company's:
/// `TWILIO_CA_BUNDLE` makes Twilio's client trust it, and so the network check of Twilio's host.
#[tokio::test]
async fn twilios_host_is_trusted_by_the_bundle_twilios_client_reads() -> TestResult {
    let root = authority("Acme Internal CA", "Acme Root")?;
    let bundle = PemFile::new(&root.pem())?;
    let missing = "/nonexistent/ca.pem".to_string();
    for (service, twilio_ca_bundle, is_trusted) in [
        (NetworkCheckService::SmsAndCalls, Some(bundle.path()), true),
        (NetworkCheckService::SmsAndCalls, Some(missing), false),
        (NetworkCheckService::SmsAndCalls, None, false),
        (NetworkCheckService::Updates, Some(bundle.path()), false),
    ] {
        let made = signed(live(names(&["api.twilio.com"])?, -DAY, 90 * DAY), &root)?;
        let (proxy, asked) = tunnel_to(serve(made, &[]).await?).await?;
        let proxies = [(
            "HTTPS_PROXY".to_string(),
            format!("http://127.0.0.1:{proxy}"),
        )];
        let options = NetworkCheckOptions {
            proxies: ProxyConfig::from_map(&proxies.into()),
            twilio_ca_bundle,
            ..NetworkCheckOptions::default()
        };
        let target = NetworkCheckTarget {
            service,
            host: "api.twilio.com".to_string(),
            port: 443,
            is_tls: true,
            uses_proxy: true,
        };
        let result = check_host(&target, &options).await;
        let expected = if is_trusted {
            (NetworkCheckOutcome::Reachable, None)
        } else {
            let reason = Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE");
            (NetworkCheckOutcome::TlsFailed, reason)
        };
        assert_eq!((result.outcome, result.error.as_deref()), expected);
        assert_eq!(result.latency_ms.is_some(), is_trusted);
        assert_eq!(
            result.issuer.as_deref(),
            Some("Acme Root (Acme Internal CA)")
        );
        assert_eq!(result.via, Some(format!("127.0.0.1:{proxy}")));
        let asked = asked.await??;
        assert!(asked.starts_with("CONNECT api.twilio.com:443 "), "{asked}");
    }
    Ok(())
}

/// A name is looked up first: what it is found at is said, and a name that is not found too.
#[tokio::test]
async fn a_host_is_checked_at_the_addresses_of_its_name() -> TestResult {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let mut target = NetworkCheckTarget {
        service: NetworkCheckService::Email,
        host: "localhost".to_string(),
        port: listener.local_addr()?.port(),
        is_tls: false,
        uses_proxy: false,
    };
    let options = NetworkCheckOptions::default();
    let found = check_host(&target, &options).await;
    assert_eq!(found.outcome, NetworkCheckOutcome::Reachable, "{found:?}");
    assert!(found.addresses.contains(&"127.0.0.1".to_string()));

    target.host = "nowhere.invalid".to_string();
    let unknown = check_host(&target, &options).await;
    assert_eq!(unknown.outcome, NetworkCheckOutcome::DnsFailed);
    assert_eq!(unknown.addresses, Vec::<String>::new());
    assert!(unknown.error.is_some());
    Ok(())
}

// ============================================================================
// The findings the Admin Dashboard reads
// ============================================================================

const CAA_REASON: &str = "Let's Encrypt refused the certificate for oneuptime.example.com: CAA record for example.com prevents issuance. Add letsencrypt.org to that CAA record, or remove the record.";

fn host_issue(status: TlsCertificateStatus) -> TlsCertificateIssue {
    TlsCertificateIssue {
        domain: HOST.to_string(),
        status,
        days_until_expiry: 0,
        recent_order_failures: 1.0,
        last_order_error: Some(CAA_REASON.to_string()),
        is_primary_host: Some(true),
        last_order_cause: Some("caa".to_string()),
    }
}

fn served(state: ServedCertificateState) -> ServedCertificateFact {
    ServedCertificateFact {
        state,
        address: HOST.to_string(),
        issuer: Some("Acme CA".to_string()),
        expires_at: Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).single(),
        days_until_expiry: Some(10),
        reason: None,
        checked_at: now(),
        is_own_certificate: None,
    }
}

fn found(
    issues: &[TlsCertificateIssue],
    fact: Option<&ServedCertificateFact>,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let mut findings = tls_certificate_findings(issues, install_kind);
    findings.extend(served_certificate_findings(fact, issues, install_kind));
    findings
}

fn ids(findings: &[HealthFinding]) -> Vec<&str> {
    findings.iter().map(|finding| finding.id.as_str()).collect()
}

#[test]
fn hosts_first_certificate_never_issued_is_told_once_with_the_orders_reason_and_its_fix(
) -> TestResult {
    let placeholder = ServedCertificateFact {
        issuer: Some("OneUptime".to_string()),
        days_until_expiry: Some(2),
        ..served(ServedCertificateState::Placeholder)
    };
    let findings = found(
        &[host_issue(TlsCertificateStatus::NotIssued)],
        Some(&placeholder),
        InstallKind::Unknown,
    );
    // The ingress's temporary certificate says the same: told once.
    assert_eq!(
        ids(&findings),
        vec![format!("tls-certificate-expiry-{HOST}")]
    );
    let finding = findings.first().ok_or("a finding")?;
    assert_eq!(finding.level, InstallationHealthLevel::Fix);
    assert_eq!(finding.title, "TLS certificate");
    assert_eq!(finding.words, catalogue().sentence("tlsNotIssuedReason"));
    assert_eq!(
        finding.sentence,
        format!("People who open https://{HOST} get a temporary certificate: Let's Encrypt has not issued one yet: {CAA_REASON}")
    );
    let fix = finding.fix_sentence.as_deref().unwrap_or_default();
    assert!(
        fix.contains(&format!("Add letsencrypt.org to the CAA record of {HOST}")),
        "{fix}"
    );
    assert!(fix.contains("CoreSSL"), "{fix}");
    assert_eq!(finding.admin_path, None);
    assert_eq!(
        finding.guide_path.as_deref(),
        Some("/docs/self-hosted/oneuptime-health#tls-certificate")
    );
    Ok(())
}

#[test]
fn hosts_certificate_failing_renewal_expired_or_expiring_is_told_with_its_reason() -> TestResult {
    let catalogue = catalogue();
    // Failing renewal: to fix, Let's Encrypt's reason, and the fix by its cause.
    let failing = TlsCertificateIssue {
        status: TlsCertificateStatus::Healthy,
        days_until_expiry: 25,
        recent_order_failures: 3.0,
        ..host_issue(TlsCertificateStatus::Healthy)
    };
    let findings = tls_certificate_findings(&[failing], InstallKind::Unknown);
    let finding = findings.first().ok_or("a finding")?;
    assert_eq!(finding.level, InstallationHealthLevel::Fix);
    assert_eq!(finding.words, catalogue.sentence("tlsRenewalFailingReason"));
    assert!(finding.sentence.contains("CAA record for example.com"));
    assert_eq!(
        finding.fix.as_deref(),
        catalogue.tls_fix_by_cause.get("caa").map(String::as_str)
    );
    assert!(!finding
        .fix_sentence
        .clone()
        .unwrap_or_default()
        .contains("Nginx"));

    // A cause OneUptime did not read keeps the finding's own fix, which names CoreSSL.
    let unknown = TlsCertificateIssue {
        last_order_cause: None,
        last_order_error: None,
        ..host_issue(TlsCertificateStatus::Expired)
    };
    let findings = tls_certificate_findings(&[unknown], InstallKind::Unknown);
    let finding = findings.first().ok_or("a finding")?;
    let entry = catalogue
        .finding("tls-certificate-expiry")
        .ok_or("the catalogue's entry")?;
    assert_eq!(finding.words, entry.words);
    assert_eq!(finding.fix.as_deref(), Some(entry.fix.as_str()));
    assert!(entry.fix.contains("CoreSSL"));
    assert_eq!(
        finding.sentence,
        format!("The TLS certificate for {HOST} has expired, so browsers will reject HTTPS connections.")
    );

    // Expiring in 9 days, worth a look, with the day count the page words.
    let expiring = TlsCertificateIssue {
        days_until_expiry: 9,
        last_order_error: None,
        last_order_cause: None,
        recent_order_failures: 0.0,
        ..host_issue(TlsCertificateStatus::ExpiringSoon)
    };
    let findings = tls_certificate_findings(&[expiring], InstallKind::Unknown);
    let finding = findings.first().ok_or("a finding")?;
    assert_eq!(finding.level, InstallationHealthLevel::Warn);
    assert_eq!(
        finding.sentence,
        format!("The TLS certificate for {HOST} expires in 9 days.")
    );
    assert_eq!(
        finding
            .plurals
            .as_ref()
            .and_then(|plurals| plurals.get("expiresIn"))
            .map(|plural| plural.count),
        Some(PluralCount::whole(9))
    );

    // A reason longer than the finding shows is cut.
    let long = TlsCertificateIssue {
        last_order_error: Some(format!("{} tail", "x".repeat(500))),
        ..host_issue(TlsCertificateStatus::Expired)
    };
    let findings = tls_certificate_findings(&[long], InstallKind::Unknown);
    let reason = findings
        .first()
        .and_then(|finding| finding.values.get("reason"))
        .ok_or("a reason")?;
    assert_eq!(reason.chars().count(), 400);
    assert!(reason.ends_with("xxx..."));
    Ok(())
}

#[test]
fn a_projects_custom_domain_is_never_a_finding_and_hosts_is_one_without_saying_whose() -> TestResult
{
    let custom = |index: u32, cause: &str| TlsCertificateIssue {
        domain: format!("status{index}.acme.com"),
        status: TlsCertificateStatus::ExpiringSoon,
        days_until_expiry: 10,
        recent_order_failures: 3.0,
        last_order_error: Some("CAA record for acme.com prevents issuance".to_string()),
        is_primary_host: Some(false),
        last_order_cause: Some(cause.to_string()),
    };
    assert!(tls_certificate_findings(
        &[
            custom(1, "cname-removed"),
            custom(2, "caa"),
            custom(3, "connection")
        ],
        InstallKind::Unknown
    )
    .is_empty());
    // As a reader from before #12969 sends it: HOST's.
    let unsaid = TlsCertificateIssue {
        recent_order_failures: 0.0,
        last_order_error: None,
        is_primary_host: None,
        last_order_cause: None,
        ..host_issue(TlsCertificateStatus::Expired)
    };
    let findings = tls_certificate_findings(std::slice::from_ref(&unsaid), InstallKind::Unknown);
    assert_eq!(
        ids(&findings),
        vec![format!("tls-certificate-expiry-{HOST}")]
    );
    // ... whose fix is never one by cause: it does not say it is HOST's.
    let with_cause = TlsCertificateIssue {
        last_order_cause: Some("caa".to_string()),
        ..unsaid
    };
    let findings = tls_certificate_findings(&[with_cause], InstallKind::Unknown);
    assert_eq!(
        findings.first().and_then(|finding| finding.fix.clone()),
        catalogue()
            .finding("tls-certificate-expiry")
            .map(|entry| entry.fix.clone())
    );
    Ok(())
}

#[test]
fn the_certificate_people_get_is_said_by_what_it_is() -> TestResult {
    // At the operator's proxy, expiring in 10 days: worth a look, its issuer and date.
    let findings = found(
        &[],
        Some(&served(ServedCertificateState::ExpiringSoon)),
        InstallKind::Unknown,
    );
    let finding = findings.first().ok_or("a finding")?;
    assert_eq!(finding.id, "tls-served-certificate");
    assert_eq!(finding.level, InstallationHealthLevel::Warn);
    assert_eq!(
        finding.sentence,
        format!("The certificate people get at {HOST}, issued by Acme CA, expires in 10 days, on 2026-12-14 10:00 UTC.")
    );
    assert_eq!(
        finding.fix_sentence.as_deref(),
        Some("Renew it where it is issued: your proxy, load balancer or cert-manager. OneUptime renews the certificates it orders by itself, and its CoreSSL log lines say why a renewal failed.")
    );
    // As the Admin Dashboard reads it: its words, the time and the count to word.
    let answer = serde_json::to_value(finding)?;
    assert_eq!(answer["title"], "TLS certificate");
    assert_eq!(
        answer["times"],
        json!({ "expiresAt": "2026-12-14T10:00:00.000Z" })
    );
    assert_eq!(answer["plurals"]["expiresIn"]["count"], 10);
    assert_eq!(answer["values"]["address"], HOST);
    // As its email's row keeps what that said.
    assert_eq!(answer["values"]["state"], "expiring-soon");
    assert_eq!(
        answer["guidePath"],
        "/docs/installation/self-hosting-guide#turn-on-https"
    );
    assert_eq!(answer["adminPath"], Value::Null);

    // Could not be opened from inside the network: said, never to fix.
    let unreachable = ServedCertificateFact {
        issuer: None,
        expires_at: None,
        days_until_expiry: None,
        reason: Some("ETIMEDOUT".to_string()),
        ..served(ServedCertificateState::Unreachable)
    };
    let findings = found(&[], Some(&unreachable), InstallKind::Unknown);
    let finding = findings.first().ok_or("a finding")?;
    assert_eq!(finding.level, InstallationHealthLevel::Warn);
    assert_eq!(
        finding.sentence,
        format!("OneUptime could not check the certificate people get at https://{HOST}: this server could not open it (ETIMEDOUT).")
    );
    assert!(finding
        .fix_sentence
        .clone()
        .unwrap_or_default()
        .contains("SSL Certificate monitor"));
    assert_eq!(
        finding.values.get("expiresAt").map(String::as_str),
        Some("")
    );
    assert_eq!(finding.times, None);

    // What browsers refuse is to fix.
    let cases = [
        (
            ServedCertificateFact {
                reason: Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE".to_string()),
                ..served(ServedCertificateState::Untrusted)
            },
            format!("People who open https://{HOST} get a certificate browsers do not trust, issued by Acme CA (UNABLE_TO_VERIFY_LEAF_SIGNATURE)."),
        ),
        (
            served(ServedCertificateState::WrongName),
            format!("People who open https://{HOST} get a certificate for another name, issued by Acme CA, so browsers refuse it."),
        ),
        (
            ServedCertificateFact {
                expires_at: Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).single(),
                days_until_expiry: Some(-3),
                ..served(ServedCertificateState::Expired)
            },
            format!("The certificate people get at {HOST}, issued by Acme CA, expired on 2026-12-01 10:00 UTC, so browsers refuse it."),
        ),
        (
            ServedCertificateFact {
                issuer: Some("OneUptime".to_string()),
                ..served(ServedCertificateState::Placeholder)
            },
            format!("People who open https://{HOST} get a temporary certificate, which browsers refuse: Let's Encrypt has not issued one yet."),
        ),
        (
            ServedCertificateFact {
                issuer: None,
                ..served(ServedCertificateState::WrongName)
            },
            format!("People who open https://{HOST} get a certificate for another name, issued by an unnamed issuer, so browsers refuse it."),
        ),
    ];
    for (fact, sentence) in cases {
        let findings = found(&[], Some(&fact), InstallKind::Unknown);
        assert_eq!(findings.len(), 1, "{:?}", fact.state);
        let finding = findings.first().ok_or("a finding")?;
        assert_eq!(
            finding.level,
            InstallationHealthLevel::Fix,
            "{:?}",
            fact.state
        );
        assert_eq!(finding.sentence, sentence);
    }

    // A valid one, or none read (plain HTTP), says nothing.
    assert!(found(
        &[],
        Some(&served(ServedCertificateState::Ok)),
        InstallKind::Unknown
    )
    .is_empty());
    assert!(found(&[], None, InstallKind::Unknown).is_empty());
    Ok(())
}

#[test]
fn what_hosts_own_finding_speaks_for_is_not_said_twice() {
    let expiring_host = TlsCertificateIssue {
        days_until_expiry: 10,
        ..host_issue(TlsCertificateStatus::ExpiringSoon)
    };
    assert_eq!(
        ids(&found(
            &[expiring_host],
            Some(&served(ServedCertificateState::ExpiringSoon)),
            InstallKind::Unknown
        )),
        vec![format!("tls-certificate-expiry-{HOST}")]
    );
    // A certificate for another name is not the one OneUptime holds: told beside it.
    assert_eq!(
        ids(&found(
            &[host_issue(TlsCertificateStatus::NotIssued)],
            Some(&served(ServedCertificateState::WrongName)),
            InstallKind::Unknown
        )),
        vec![
            format!("tls-certificate-expiry-{HOST}"),
            "tls-served-certificate".to_string()
        ]
    );
}

#[test]
fn your_own_certificate_is_told_where_its_files_or_secret_are() -> TestResult {
    let own = |state| ServedCertificateFact {
        is_own_certificate: Some(true),
        ..served(state)
    };
    let findings = found(
        &[],
        Some(&own(ServedCertificateState::Placeholder)),
        InstallKind::Unknown,
    );
    let finding = findings.first().ok_or("a finding")?;
    assert_eq!(finding.id, "tls-served-certificate");
    assert_eq!(
        finding.sentence,
        format!("People who open https://{HOST} get a temporary certificate, which browsers refuse: the ingress cannot serve your own certificate.")
    );
    assert_eq!(
        finding.fix_sentence.as_deref(),
        Some("The ingress's log says why, as npm run doctor (Docker Compose) and diagnose.sh (Kubernetes) do: a key that is not the certificate's, a certificate that does not cover HOST or has expired, or a file it cannot read. Fix that, and the ingress serves your certificate within a minute or two, with no restart.")
    );
    // The standalone quickstart's own words there (#13059).
    let quickstart = found(
        &[],
        Some(&own(ServedCertificateState::Placeholder)),
        InstallKind::DockerComposeQuickstart,
    );
    assert!(quickstart
        .first()
        .and_then(|finding| finding.fix_sentence.clone())
        .unwrap_or_default()
        .contains("docker compose -f compose.quickstart.yml logs ingress"));

    // Expiring soon: the words of any other, renewed where its files or Secret are.
    let own_expiring = found(
        &[],
        Some(&own(ServedCertificateState::ExpiringSoon)),
        InstallKind::Unknown,
    );
    let at_a_proxy = found(
        &[],
        Some(&served(ServedCertificateState::ExpiringSoon)),
        InstallKind::Unknown,
    );
    let (own_finding, proxy_finding) = (
        own_expiring.first().ok_or("own")?,
        at_a_proxy.first().ok_or("proxy")?,
    );
    assert_eq!(own_finding.sentence, proxy_finding.sentence);
    assert_eq!(own_finding.level, proxy_finding.level);
    assert_eq!(
        own_finding.fix_sentence.as_deref(),
        Some("Put the renewed certificate and its key in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name (Docker Compose), or in the Secret ssl.certificate.existingSecret names (Kubernetes): the ingress serves them within a minute or two, with no restart.")
    );

    // Refused by browsers: its whole chain, and your own authority.
    let untrusted = found(
        &[],
        Some(&ServedCertificateFact {
            reason: Some("UNABLE_TO_GET_ISSUER_CERT_LOCALLY".to_string()),
            ..own(ServedCertificateState::Untrusted)
        }),
        InstallKind::Kubernetes,
    );
    let fix = untrusted
        .first()
        .and_then(|finding| finding.fix_sentence.clone())
        .unwrap_or_default();
    assert!(
        fix.contains("followed by its whole chain, in the file SSL_CERTIFICATE_FILE names"),
        "{fix}"
    );
    assert!(fix.contains("TRUSTED_CA_CERTIFICATES_FILE"), "{fix}");

    // A valid one says nothing, as any valid one.
    assert!(found(
        &[],
        Some(&own(ServedCertificateState::Ok)),
        InstallKind::Unknown
    )
    .is_empty());
    Ok(())
}

// ============================================================================
// The check, as OneUptime Health makes it
// ============================================================================

/// `domain`'s certificate as `AcmeCertificate` keeps it.
pub(crate) async fn acme_certificate(
    pool: &sqlx::PgPool,
    domain: &str,
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "AcmeCertificate"
           ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'certificate', 'key', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(domain)
    .bind(issued_at)
    .bind(expires_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// A failed order of `domain`, as Node's `CertificateOrderFailures.record` keeps it.
async fn failed_order(
    cache: &dyn CacheBackend,
    domain: &str,
    cause: &str,
    failures: u32,
) -> TestResult {
    let record = json!({
        "error": format!("Let's Encrypt refused the certificate for {domain}: CAA record for example.com prevents issuance. password=hunter2"),
        "cause": cause,
        "failedAt": "2026-12-04T09:00:00.000Z",
        "firstFailedAt": "2026-12-03T09:00:00.000Z",
        "failures": failures,
    });
    cache
        .set(
            &format!("{ORDER_FAILURE_KEY_PREFIX}{domain}"),
            record.to_string(),
            StdDuration::from_secs(600),
        )
        .await?;
    Ok(())
}

/// HOST proved with a TXT record fails there for reasons of its own, which the finding gives in
/// the certificate authority's words. What it would tell the admin to do about the cause "dns" is
/// about an address record, which has no part in it.
#[tokio::test]
async fn a_host_proved_in_the_dns_is_not_told_to_correct_its_address() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache = LocalCacheBackend::new(100);
    for (proves_host_over_dns, cause, told) in [
        (false, "dns", Some("dns")),
        (true, "dns", None),
        // Any other cause is the same however the name is proved.
        (false, "caa", Some("caa")),
        (true, "caa", Some("caa")),
        (true, "account-rate-limit", Some("account-rate-limit")),
    ] {
        failed_order(&cache, HOST, cause, 3).await?;
        let settings = TlsCertificateSettings {
            host: HOST.to_string(),
            is_provisioning_ssl: true,
            proves_host_over_dns,
            ..TlsCertificateSettings::default()
        };
        let issues =
            read_primary_host_tls_certificate_issues(&pool, Some(&cache), &settings, now()).await?;
        let issue = issues.first().ok_or("HOST's order failed")?;
        let case = format!("{cause}, over DNS: {proves_host_over_dns}");
        assert_eq!(issue.last_order_cause.as_deref(), told, "{case}");
        let reason = issue.last_order_error.as_deref().unwrap_or_default();
        assert!(reason.contains("prevents issuance"), "{case}: {reason}");
    }
    Ok(())
}

/// Of each name the certificate that expires last counts, with its failed orders: the Network
/// page counts the custom domains' that need a look, and the support bundle lists every one.
#[tokio::test]
async fn the_page_counts_and_the_bundle_lists_the_certificates_oneuptime_ordered() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(100));
    let at = now();
    for (domain, issued, expires) in [
        ("A.Example.com", -100, -10),
        ("a.example.com", -60, 30),
        ("b.example.com", -85, 5),
        ("c.example.com", -92, -2),
        ("d.example.com", -60, 30),
        ("__oneuptime_acme_account_key__", -60, -1),
    ] {
        let (issued, expires) = (Duration::days(issued), Duration::days(expires));
        acme_certificate(&pool, domain, at + issued, at + expires).await?;
    }
    for (domain, cause, failures) in [
        ("a.example.com", "caa", 3),
        ("b.example.com", "caa", 1),
        ("c.example.com", "dns", 4),
        // Fine: two failed orders are no renewal that keeps failing.
        ("d.example.com", "caa", 2),
        (HOST, "caa", 2),
    ] {
        failed_order(cache.as_ref(), domain, cause, failures).await?;
    }
    let settings = TlsCertificateSettings {
        host: HOST.to_string(),
        is_https: true,
        is_provisioning_ssl: true,
        ..TlsCertificateSettings::default()
    };

    let counted =
        read_custom_domain_certificate_counts(&pool, Some(cache.as_ref()), &settings, at).await?;
    let reasons = [("caa", 2), ("dns", 1)].map(|(cause, domains)| NetworkPageFailureReason {
        cause: cause.to_string(),
        domains,
    });
    let expected = NetworkPageCustomDomainCertificates {
        failing: 3,
        expiring: 2,
        uploaded_expiring: 0,
        reasons: reasons.into(),
    };
    assert_eq!(counted, expected);

    let secrets = EncryptionSecrets::new("an encryption secret", None);
    let state = state_with_pg(pool.clone(), secrets).with_cache(cache);
    let summary = async |tls_certificates: TlsCertificateSettings| {
        let settings = HealthSettings {
            tls_certificates,
            ..HealthSettings::default()
        };
        tls_certificates_summary(&state.clone().with_health_settings(settings), at).await
    };
    let listed = summary(settings.clone()).await;
    for (count, expected) in [
        ("totalCertificates", 4),
        ("healthyCount", 2),
        ("expiringSoonCount", 1),
        ("expiredCount", 1),
        ("repeatedFailureCount", 2),
        ("repeatedFailureThreshold", 3),
    ] {
        assert_eq!(listed[count], expected, "{count}: {listed}");
    }
    let expired = &listed["expired"][0];
    assert_eq!(expired["domain"], "c.example.com");
    assert_eq!(expired["daysUntilExpiry"], -2);
    assert_eq!(expired["lastOrderCause"], "dns");
    assert_eq!(expired["isPrimaryHost"], false);
    assert_eq!(listed["repeatedFailures"][1]["domain"], "a.example.com");
    // HOST has no certificate yet: its first order failed.
    assert_eq!(listed["primaryHostDomain"], HOST);
    assert_eq!(listed["primaryHostCertificate"], Value::Null);
    let not_issued = &listed["primaryHostNotIssued"];
    assert_eq!(not_issued["domain"], HOST);
    assert_eq!(not_issued["recentOrderFailures"], 2);
    assert_eq!(not_issued["lastOrderCause"], "caa");
    assert!(!listed.to_string().contains("hunter2"), "{listed}");

    // Where OneUptime orders none for HOST, there is none to miss.
    let elsewhere = TlsCertificateSettings {
        is_provisioning_ssl: false,
        ..settings.clone()
    };
    let listed = summary(elsewhere).await;
    assert_eq!(listed["primaryHostNotIssued"], Value::Null);
    acme_certificate(
        &pool,
        HOST,
        at - Duration::days(80),
        at + Duration::days(10),
    )
    .await?;
    let listed = summary(settings).await;
    assert_eq!(listed["primaryHostNotIssued"], Value::Null);
    assert_eq!(listed["primaryHostCertificate"]["domain"], HOST);
    assert_eq!(listed["primaryHostCertificate"]["status"], "expiring_soon");
    assert_eq!(listed["primaryHostCertificate"]["isPrimaryHost"], true);
    Ok(())
}

#[tokio::test]
async fn hosts_certificate_is_read_from_the_database_and_its_failed_orders() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache = LocalCacheBackend::new(100);
    let settings = |host: &str, provision: bool| TlsCertificateSettings {
        host: host.to_string(),
        is_https: true,
        is_provisioning_ssl: provision,
        ..TlsCertificateSettings::default()
    };
    let at = now();

    // No certificate and no failed order: nothing to say; a failed first
    // order says it was never issued, while OneUptime orders it.
    assert!(read_primary_host_tls_certificate_issues(
        &pool,
        Some(&cache),
        &settings(HOST, true),
        at
    )
    .await?
    .is_empty());
    failed_order(&cache, HOST, "caa", 2).await?;
    let issues = read_primary_host_tls_certificate_issues(
        &pool,
        Some(&cache),
        &settings(&format!(" {HOST}:443 "), true),
        at,
    )
    .await?;
    let issue = issues.first().ok_or("HOST's first order failed")?;
    assert_eq!(issue.status, TlsCertificateStatus::NotIssued);
    assert_eq!(issue.recent_order_failures, 2.0);
    assert_eq!(issue.last_order_cause.as_deref(), Some("caa"));
    // The record's secrets are not shown.
    let error = issue.last_order_error.clone().unwrap_or_default();
    assert!(
        error.contains("CAA record for example.com") && !error.contains("hunter2"),
        "{error}"
    );
    assert!(read_primary_host_tls_certificate_issues(
        &pool,
        Some(&cache),
        &settings(HOST, false),
        at
    )
    .await?
    .is_empty());
    assert!(
        read_primary_host_tls_certificate_issues(&pool, None, &settings(HOST, true), at)
            .await?
            .is_empty()
    );

    // A certificate with weeks to go and fewer failed orders than a failing
    // renewal is fine; expiring within two weeks, it needs a look; failing
    // its orders three times in a row, too.
    acme_certificate(
        &pool,
        HOST,
        at - Duration::days(60),
        at + Duration::days(30),
    )
    .await?;
    assert!(read_primary_host_tls_certificate_issues(
        &pool,
        Some(&cache),
        &settings(HOST, true),
        at
    )
    .await?
    .is_empty());
    failed_order(&cache, HOST, "caa", 3).await?;
    let issues =
        read_primary_host_tls_certificate_issues(&pool, Some(&cache), &settings(HOST, true), at)
            .await?;
    assert_eq!(
        issues
            .first()
            .map(|issue| (issue.status, issue.days_until_expiry)),
        Some((TlsCertificateStatus::Healthy, 30))
    );
    acme_certificate(
        &pool,
        &HOST.to_uppercase(),
        at - Duration::days(80),
        at + Duration::days(10),
    )
    .await?;
    let issues =
        read_primary_host_tls_certificate_issues(&pool, None, &settings(HOST, true), at).await?;
    // The latest certificate speaks: 30 days left, fine.
    assert!(issues.is_empty());
    let issues = read_primary_host_tls_certificate_issues(
        &pool,
        None,
        &settings(HOST, true),
        at + Duration::days(20),
    )
    .await?;
    assert_eq!(
        issues.first().map(|issue| issue.status),
        Some(TlsCertificateStatus::ExpiringSoon)
    );
    let issues = read_primary_host_tls_certificate_issues(
        &pool,
        None,
        &settings(HOST, true),
        at + Duration::days(31),
    )
    .await?;
    assert_eq!(
        issues
            .first()
            .map(|issue| (issue.status, issue.days_until_expiry)),
        Some((TlsCertificateStatus::Expired, -1))
    );
    // Another name's certificate, the ACME account's own record and an empty HOST are not HOST's.
    assert!(read_primary_host_tls_certificate_issues(
        &pool,
        None,
        &settings("other.example.com", true),
        at
    )
    .await?
    .is_empty());
    assert!(read_primary_host_tls_certificate_issues(
        &pool,
        None,
        &settings("__oneuptime_acme_account_key__", true),
        at
    )
    .await?
    .is_empty());
    assert!(
        read_primary_host_tls_certificate_issues(&pool, None, &settings(" ", true), at)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn oneuptime_health_makes_the_check_and_the_admin_dashboard_reads_its_findings() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    // HOST serves a certificate that signs itself, and OneUptime's own for
    // it expires in five days, its last renewal refused by a CAA record.
    let own_key = KeyPair::generate()?;
    // It names no issuer, as a certificate made by hand may not.
    let mut unnamed = live(names(&["localhost"])?, -DAY, 90 * DAY);
    unnamed.distinguished_name = DistinguishedName::new();
    let self_signed = unnamed.self_signed(&own_key)?;
    let port = serve(
        Made {
            der: self_signed.der().clone(),
            key: PrivateKeyDer::from(PrivatePkcs8KeyDer::from(own_key.serialize_der())),
        },
        &[],
    )
    .await?;
    acme_certificate(
        &pool,
        "localhost",
        now - Duration::days(85),
        now + Duration::days(5),
    )
    .await?;
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(100));
    failed_order(cache.as_ref(), "localhost", "caa", 1).await?;
    let settings = TlsCertificateSettings {
        is_provisioning_ssl: true,
        ..https_at(port, None)
    };

    let report = PgInstallationHealthFindings::new(pool.clone())
        .with_cache(Arc::clone(&cache))
        .with_tls_certificates(settings.clone())
        .evaluate_detailed()
        .await;
    assert!(
        report
            .checked
            .iter()
            .any(|check| check == TLS_CERTIFICATES_CHECK),
        "{:?}",
        report.checked
    );
    assert!(!report
        .unchecked
        .iter()
        .any(|unchecked| unchecked.check == TLS_CERTIFICATES_CHECK));
    let expiry = report
        .findings
        .iter()
        .find(|finding| finding.id == "tls-certificate-expiry-localhost")
        .ok_or("HOST's certificate is found")?;
    assert_eq!(expiry.level, InstallationHealthLevel::Warn);
    assert_eq!(expiry.words, catalogue().sentence("tlsExpiringReason"));
    assert!(
        expiry.sentence.starts_with(
            "The TLS certificate for localhost expires in 4 days, and its last renewal failed: "
        ),
        "{}",
        expiry.sentence
    );
    let served = report
        .findings
        .iter()
        .find(|finding| finding.id == "tls-served-certificate")
        .ok_or("the certificate people get is found")?;
    assert_eq!(served.level, InstallationHealthLevel::Fix);
    assert_eq!(
        served.sentence,
        format!("People who open https://localhost:{port} get a certificate browsers do not trust, issued by an unnamed issuer (DEPTH_ZERO_SELF_SIGNED_CERT).")
    );

    // The Admin Dashboard's answer, `GET /api/admin/health`, says the same.
    let master_id = crate::support::seed_master_admin(&pool).await?;
    let auth = Arc::new(InMemoryAuthResolver::new("tls-health-jwt-secret"));
    let jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("tls-session".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;
    let state = AdminState::new(
        pool.clone(),
        AdminSettings {
            host: format!("localhost:{port}"),
            encryption: ou_admin::certificates::EncryptionSecrets::new(
                "an encryption secret",
                None,
            ),
        },
        AdminServices {
            cluster_key: Arc::new(ClusterKeyAuthorization::new(
                Some("tls-cluster-key".to_string()),
                "tls-signing-key",
                Arc::new(WrongClusterKeyLimit::new(Arc::new(
                    InMemoryRateLimitStore::new(),
                ))),
                ClientIpResolver::new(1),
            )),
            rate_limit_store: None,
            client_ip: ClientIpResolver::new(1),
            installation_health: None,
        },
    )
    .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
    .with_cache(Arc::clone(&cache))
    .with_health_settings(HealthSettings {
        tls_certificates: settings,
        ..HealthSettings::default()
    });
    let response = build_admin_router(state)
        .oneshot(
            Request::builder()
                .uri("/api/admin/health")
                .header("authorization", format!("Bearer {jwt}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let answer: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    let findings = answer["findings"].as_array().ok_or("findings")?;
    let served_answer = findings
        .iter()
        .find(|finding| finding["id"] == "tls-served-certificate")
        .ok_or("the certificate people get, answered")?;
    assert_eq!(served_answer["title"], "TLS certificate");
    assert_eq!(served_answer["level"], "fix");
    assert_eq!(
        served_answer["values"]["reason"],
        "DEPTH_ZERO_SELF_SIGNED_CERT"
    );
    assert!(findings
        .iter()
        .any(|finding| finding["id"] == "tls-certificate-expiry-localhost"));
    assert!(answer["checked"]
        .as_array()
        .is_some_and(|checked| checked.contains(&json!("tls-certificates"))));
    Ok(())
}

#[tokio::test]
async fn without_postgresql_hosts_certificate_is_not_read_and_the_served_one_still_is() -> TestResult
{
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(StdDuration::from_secs(2))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/none")?;
    let port = closed_port().await?;
    let report = PgInstallationHealthFindings::new(pool)
        .with_tls_certificates(https_at(port, None))
        .evaluate_detailed()
        .await;
    let unchecked = report
        .unchecked
        .iter()
        .find(|unchecked| unchecked.check == TLS_CERTIFICATES_CHECK)
        .ok_or("the check is said as not made")?;
    assert_eq!(
        unchecked.sentence,
        "Could not be checked, as PostgreSQL does not answer."
    );
    let served = report
        .findings
        .iter()
        .find(|finding| finding.id == "tls-served-certificate")
        .ok_or("the certificate people get is read all the same")?;
    assert_eq!(served.level, InstallationHealthLevel::Warn);
    assert_eq!(
        served.values.get("reason").map(String::as_str),
        Some("ECONNREFUSED")
    );

    // A server that set no TLS settings does not make the check.
    let lazy = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(StdDuration::from_secs(2))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/none")?;
    let report = PgInstallationHealthFindings::new(lazy)
        .evaluate_detailed()
        .await;
    let unmade = report
        .unchecked
        .iter()
        .find(|unchecked| unchecked.check == TLS_CERTIFICATES_CHECK)
        .ok_or("the check is said as not made")?;
    assert_eq!(
        unmade.sentence,
        "Could not be checked: this OneUptime release does not make this check yet"
    );
    Ok(())
}

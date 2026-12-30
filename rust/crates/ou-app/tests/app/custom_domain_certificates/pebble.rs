//! The certificate jobs and a real ACME server (#13263): Pebble, which the makers of Let's Encrypt
//! wrote to test clients with. The stand-in of the other tests is by the same hand as the client,
//! and would share its misreadings of the protocol. Pebble takes no request it should not take,
//! and proves a name as Let's Encrypt does: it fetches the challenge from port 80 of the name's
//! address, or reads its TXT record.
//!
//! All else is this server's own: the jobs, the ACME client as the settings make it, the
//! database, and the route that answers a challenge.
//!
//! `OU_TEST_PEBBLE` names the folder of the two programs of a release
//! (<https://github.com/letsencrypt/pebble/releases>): `pebble`, and `pebble-challtestsrv`, its
//! DNS server. Without it these tests pass and order nothing, whatever `OU_TEST_REQUIRE_SERVICES`
//! says: CI has them for the part of the crates that reads them (`.github/workflows/rust.yml`).

use std::path::{Path as FilePath, PathBuf};

use axum::extract::Request;
use axum::http::Uri;
use axum::response::{IntoResponse, Response};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use ou_frontend_host::acme_testing::account_key_pems;
use ou_frontend_host::testing::lets_encrypt_account_key_setting;
use ou_frontend_host::tls::{
    certificate_covers_host, generate_self_signed_with_window, parse_pem_blocks, parse_x509_der,
    AcmeChallengeStore, AcmeConfig, ParsedX509Info, TlsError,
};
use ou_http_kit::testing::run_again;
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use tower::ServiceExt;

use super::*;
use crate::support::{compose, image, mounted, Services, LIMIT};

/// Where Pebble's programs are.
const PROGRAMS: &str = "OU_TEST_PEBBLE";
/// The folder of Pebble's own certificate, in the process that trusts it.
const CERTIFICATE: &str = "OU_TEST_PEBBLE_CERTIFICATE";
/// The name of that certificate.
const PEBBLE: &str = "localhost";
/// A name Pebble issues no certificate for.
const REFUSED: &str = "refused.acme.test";
/// How long its certificates live, as Let's Encrypt's do.
const LIFETIME: Duration = Duration::days(90);

/// How a test's Pebble behaves: as a server does on a good day, unless set otherwise.
#[derive(Debug, Clone, Copy, Default)]
struct Behaviour {
    /// Of a hundred good nonces, how many it refuses.
    refused_nonces: u8,
    /// Of a hundred names an account has proved before, how many it does not ask about again.
    kept_proofs: u8,
    /// It checks a challenge after a wait of fewer seconds than this.
    checks_within: u8,
    /// The key ID and the key an account has to be bound with.
    binding: Option<(&'static str, &'static [u8])>,
}

/// Runs the test `name` of this file again in a process that trusts Pebble's certificate, for a
/// process reads what to trust as it starts (`NODE_EXTRA_CA_CERTS`). The folder of that
/// certificate when this is that process; none in the first, and none without Pebble.
async fn trusting_pebble(name: &str) -> TestResult<Option<PathBuf>> {
    if std::env::var_os(PROGRAMS).is_none() {
        eprintln!("skipped: {PROGRAMS} is not set, so there is no Pebble to order from");
        return Ok(None);
    }
    if let Some(folder) = std::env::var_os(CERTIFICATE) {
        return Ok(Some(folder.into()));
    }
    let folder = tempfile::tempdir()?;
    let now = Utc::now();
    let pair = generate_self_signed_with_window(
        PEBBLE,
        &[PEBBLE],
        now - Duration::hours(1),
        now + Duration::days(1),
    )?;
    let certificate = folder.path().join("certificate.pem");
    std::fs::write(&certificate, pair.certificate_pem)?;
    std::fs::write(folder.path().join("key.pem"), pair.private_key_pem)?;
    let set = [
        (CERTIFICATE, folder.path().into()),
        ("NODE_EXTRA_CA_CERTS", certificate.into()),
    ];
    let test = format!("custom_domain_certificates::pebble::{name}");
    run_again(&test, &set, &[]).await?;
    Ok(None)
}

/// `pebble-challtestsrv`: every name is this machine's, and its TXT records are the ones set here.
#[derive(Debug, Clone)]
pub(super) struct DnsServer {
    api: String,
}

impl DnsServer {
    /// Serves the TXT record `name` with `value`.
    pub(super) async fn set_txt(&self, name: &str, value: &str) {
        self.ask(
            "set-txt",
            json!({ "host": format!("{name}."), "value": value }),
        )
        .await;
    }

    /// Serves `name` no longer.
    pub(super) async fn clear_txt(&self, name: &str) {
        self.ask("clear-txt", json!({ "host": format!("{name}.") }))
            .await;
    }

    /// A record it does not take is one that Pebble does not find.
    async fn ask(&self, action: &str, record: Value) {
        let request = reqwest::Client::new().post(format!("{}/{action}", self.api));
        let answer = request.json(&record).send().await;
        if let Err(error) = answer.and_then(reqwest::Response::error_for_status) {
            eprintln!("Pebble's DNS server refused {record}: {error}");
        }
    }
}

/// Pebble and its DNS server, until they are dropped.
struct Pebble {
    directory_url: String,
    dns: DnsServer,
    _programs: [Child; 2],
}

impl Pebble {
    /// One with the certificate in `folder`, which finds port 80 of every name at `port_80`.
    async fn start(folder: &FilePath, port_80: u16, behaviour: Behaviour) -> TestResult<Self> {
        let programs = PathBuf::from(std::env::var_os(PROGRAMS).ok_or("no Pebble")?);
        let [directory, dns, dns_api, port_443] = closed_ports()?;
        let local = |port: u16| format!("127.0.0.1:{port}");
        let mut settings = json!({
            "listenAddress": local(directory),
            "certificate": folder.join("certificate.pem"),
            "privateKey": folder.join("key.pem"),
            "httpPort": port_80,
            "tlsPort": port_443,
            "domainBlocklist": [REFUSED],
            "profiles": {
                "default": { "description": "", "validityPeriod": LIFETIME.num_seconds() },
            },
        });
        if let Some((id, key)) = behaviour.binding {
            settings["externalAccountBindingRequired"] = json!(true);
            settings["externalAccountMACKeys"] = json!({ id: URL_SAFE_NO_PAD.encode(key) });
        }
        let config = folder.join("pebble.json");
        std::fs::write(&config, json!({ "pebble": settings }).to_string())?;

        let mut dns_server = Command::new(programs.join("pebble-challtestsrv"));
        dns_server
            .args(["-dnsserver", &local(dns), "-management", &local(dns_api)])
            // It answers no challenge itself, and has no IPv6 address for a name.
            .args(["-http01", "", "-https01", "", "-tlsalpn01", "", "-doh", ""])
            .args(["-defaultIPv4", "127.0.0.1", "-defaultIPv6", ""]);
        let mut server = Command::new(programs.join("pebble"));
        server
            .args(["-dnsserver", &local(dns), "-config"])
            .arg(&config)
            .env(
                "PEBBLE_WFE_NONCEREJECT",
                behaviour.refused_nonces.to_string(),
            )
            .env("PEBBLE_AUTHZREUSE", behaviour.kept_proofs.to_string());
        match behaviour.checks_within {
            0 => server.env("PEBBLE_VA_NOSLEEP", "1"),
            seconds => server.env("PEBBLE_VA_SLEEPTIME", seconds.to_string()),
        };
        let pebble = Self {
            directory_url: format!("https://{PEBBLE}:{directory}/dir"),
            dns: DnsServer {
                api: format!("http://{}", local(dns_api)),
            },
            _programs: [
                dns_server.kill_on_drop(true).spawn()?,
                server.kill_on_drop(true).spawn()?,
            ],
        };
        for port in [directory, dns, dns_api] {
            listening(port).await?;
        }
        Ok(pebble)
    }
}

/// Ports of this machine nothing listens on: bound at once, so each is another, then let go.
fn closed_ports<const COUNT: usize>() -> TestResult<[u16; COUNT]> {
    let mut bound = Vec::new();
    let mut ports = [0; COUNT];
    for port in &mut ports {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        *port = listener.local_addr()?.port();
        bound.push(listener);
    }
    Ok(ports)
}

/// Waits until something listens on `port`.
async fn listening(port: u16) -> TestResult {
    let connected = async {
        while TcpStream::connect(("127.0.0.1", port)).await.is_err() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(LIMIT, connected)
        .await
        .map_err(|_| format!("nothing listens on port {port}"))?;
    Ok(())
}

/// What port 80 answers, as nginx is set up (`packages/Nginx/default.conf.template`): a challenge
/// is the app's to answer, by a route of another name.
async fn answered_on_port_80(app: Router, mut request: Request) -> Response {
    let path = request.uri().path();
    let Some(token) = path.strip_prefix("/.well-known/acme-challenge") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let route = format!("/api/acme-challenge/.well-known{token}");
    let Ok(uri) = route.parse::<Uri>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    *request.uri_mut() = uri;
    app.oneshot(request).await.into_response()
}

/// A whole server on this machine, whose every name leads Pebble to it.
struct Site {
    pool: PgPool,
    pebble: Pebble,
    port_80: JoinHandle<()>,
    _files: TempDir,
    _services: Services,
}

impl Site {
    /// The server of the test `name`; none in the process that only starts the one it runs in,
    /// and none without Pebble or the test datastores.
    async fn start(name: &str, behaviour: Behaviour) -> TestResult<Option<Self>> {
        let Some(certificate) = trusting_pebble(name).await? else {
            return Ok(None);
        };
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let env = services.env(&[("HOST", HOST), ("ENCRYPTION_SECRET", SECRET)]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let app = server.router;
        let port_80 = tokio::spawn(async move {
            let site = Router::new().fallback(move |request| answered_on_port_80(app, request));
            let _ = axum::serve(listener, site).await;
        });
        Ok(Some(Self {
            pool: services.db.connect().await?,
            pebble: Pebble::start(&certificate, port, behaviour).await?,
            port_80,
            _files: files,
            _services: services,
        }))
    }

    /// Its certificate jobs, ordering from Pebble as `ACME_DIRECTORY_URL` and `extra` set it up.
    fn installation(&self, extra: &[(&str, &str)]) -> Installation {
        let mut env = settings();
        env.set("ACME_DIRECTORY_URL", &self.pebble.directory_url);
        for (name, value) in extra {
            env.set(*name, *value);
        }
        let authority = AcmeAuthority::new(env.clone(), self.pool.clone());
        Installation::ordering_from(self.pool.clone(), &env, authority)
    }

    /// The same, its own host proved over DNS through `cloudflare`.
    fn proving_host_with(&self, cloudflare: &FakeCloudflare) -> Installation {
        let config = AcmeConfig {
            directory_url: self.pebble.directory_url.clone(),
            ..AcmeConfig::default()
        };
        let client_of = move |dns| {
            AcmeOrderExecutor::new(config.clone(), AcmeChallengeStore::new(), dns)
                .map_err(|error| error.to_string())
        };
        Installation::with_client(self.pool.clone(), Some(cloudflare), Box::new(client_of))
    }

    /// Closes port 80: nothing listens there.
    async fn close_port_80(&mut self) {
        self.port_80.abort();
        let _ = (&mut self.port_80).await;
    }

    /// Makes every certificate `days` older, and so nearer to its end.
    async fn pass(&self, days: i32) -> TestResult {
        sqlx::query(
            r#"UPDATE "AcmeCertificate"
               SET "issuedAt" = "issuedAt" - make_interval(days => $1),
                   "expiresAt" = "expiresAt" - make_interval(days => $1)"#,
        )
        .bind(days)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// `installation`'s certificate of `domain`, a new one from Pebble: for this name alone, for as
/// long as Pebble issues them, and with the intermediate certificate a browser needs beside it.
async fn new_certificate_of(installation: &Installation, domain: &str) -> TestResult<String> {
    let pem = installation.certificate_of(domain).await?;
    let chain = parse_pem_blocks(&pem)
        .into_iter()
        .map(|(_, der)| parse_x509_der(&der?))
        .collect::<Result<Vec<ParsedX509Info>, TlsError>>()?;
    let [certificate, intermediate] = chain.as_slice() else {
        return Err(format!("{} certificates for {domain}", chain.len()).into());
    };
    assert!(certificate_covers_host(certificate, domain), "{domain}");
    assert_eq!(certificate.covered_names(), [domain]);
    assert_eq!(certificate.issuer_cn, intermediate.subject_cn, "{domain}");
    let kept_until: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "expiresAt" FROM "AcmeCertificate" WHERE "domain" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(domain)
    .fetch_one(&installation.pool)
    .await?;
    assert_eq!(kept_until, certificate.not_after, "{domain}");
    assert!(
        kept_until > Utc::now() + LIFETIME - Duration::hours(1),
        "{domain} until {kept_until}"
    );
    Ok(pem)
}

/// From the first order to the renewal, with all that a server does itself: its own host and a
/// customer's domain are proved on port 80 by the app's route, and when their certificates come
/// to an end each is renewed by its own job, from the same account.
#[tokio::test]
async fn host_and_a_custom_domain_are_ordered_on_port_80_and_renewed() -> TestResult {
    let name = "host_and_a_custom_domain_are_ordered_on_port_80_and_renewed";
    let site = ou_testkit::or_skip!(Site::start(name, Behaviour::default()).await?);
    let installation = site.installation(&[]);
    let shop = "shop.acme.test";
    let id = installation.verified_status_page_domain(shop).await?;

    installation.run(CertificateStep::OrderSsl).await?;
    installation
        .run_job(ENSURE_PRIMARY_HOST_CERTIFICATE)
        .await?;
    assert_eq!(installation.flags(id).await?, (true, true));
    let mut issued = Vec::new();
    for domain in [HOST, shop] {
        issued.push(new_certificate_of(&installation, domain).await?);
    }

    // The day after neither is due, and Pebble is asked for nothing.
    site.pass(1).await?;
    installation.run(CertificateStep::RenewCerts).await?;
    installation
        .run_job(ENSURE_PRIMARY_HOST_CERTIFICATE)
        .await?;
    for (domain, first) in [HOST, shop].iter().zip(&issued) {
        assert_eq!(&installation.certificate_of(domain).await?, first);
    }

    // Twenty days before the end both are.
    site.pass(69).await?;
    installation.run(CertificateStep::RenewCerts).await?;
    installation
        .run_job(ENSURE_PRIMARY_HOST_CERTIFICATE)
        .await?;
    for (domain, first) in [HOST, shop].iter().zip(&issued) {
        assert_ne!(&new_certificate_of(&installation, domain).await?, first);
    }

    // Two certificates and the one account key, no challenge left, and no failure kept.
    let kept: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AcmeCertificate""#)
        .fetch_one(&site.pool)
        .await?;
    assert_eq!(kept, 3);
    assert_eq!(installation.challenges_left().await?, 0);
    let names = [HOST, shop].map(str::to_string);
    let failures = failures_of(installation.cache.as_ref(), &names).await;
    assert!(failures.is_empty(), "{failures:?}");
    Ok(())
}

/// `HOST` is proved with a TXT record that its DNS provider serves, with port 80 closed, and
/// renewed the same way; the record is gone after each order. One that is not served where the
/// certificate authority looks fails the order, which says to look at the zone.
#[tokio::test]
async fn hosts_name_is_proved_in_the_dns_with_port_80_closed() -> TestResult {
    let name = "hosts_name_is_proved_in_the_dns_with_port_80_closed";
    let mut site = ou_testkit::or_skip!(Site::start(name, Behaviour::default()).await?);
    site.close_port_80().await;

    // The zone at Cloudflare is not the one the internet reads.
    let unserved = FakeCloudflare::start().await?;
    let installation = site.proving_host_with(&unserved);
    let refused = installation.run_job(ENSURE_PRIMARY_HOST_CERTIFICATE).await;
    assert!(refused.is_err());
    let kept = read_certificate_order_failure(installation.cache.as_ref(), HOST)
        .await
        .ok_or("the failure was not kept")?;
    assert_eq!(kept.cause.as_deref(), Some("dns"), "{}", kept.error);
    assert!(
        kept.error
            .contains("Check that Cloudflare serves the zone of oneuptime.acme.test"),
        "{}",
        kept.error
    );

    let cloudflare = FakeCloudflare::serving_with(Some(site.pebble.dns.clone())).await?;
    let installation = site.proving_host_with(&cloudflare);
    let mut issued = Vec::new();
    for _ in 0..2 {
        installation
            .run_job(ENSURE_PRIMARY_HOST_CERTIFICATE)
            .await?;
        issued.push(new_certificate_of(&installation, HOST).await?);
        assert!(cloudflare.records.lock().is_empty());
        site.pass(70).await?;
    }
    assert_ne!(issued[0], issued[1]);
    Ok(())
}

/// What a certificate authority may do on a bad day, and on a good one: it refuses good nonces,
/// it takes its time to check a name, and it does not ask again about one proved before. Several
/// orders at once go through all of it, and so do their renewals.
#[tokio::test]
async fn orders_go_through_refused_nonces_slow_checks_and_kept_proofs() -> TestResult {
    let name = "orders_go_through_refused_nonces_slow_checks_and_kept_proofs";
    let behaviour = Behaviour {
        refused_nonces: 10,
        kept_proofs: 100,
        checks_within: 4,
        ..Behaviour::default()
    };
    let site = ou_testkit::or_skip!(Site::start(name, behaviour).await?);
    let installation = site.installation(&[]);
    let domains = ["one.acme.test", "two.acme.test", "three.acme.test"];
    for domain in domains {
        installation.verified_status_page_domain(domain).await?;
    }
    let mut issued = Vec::new();
    for step in [CertificateStep::OrderSsl, CertificateStep::RenewCerts] {
        installation.run(step).await?;
        for domain in domains {
            issued.push(new_certificate_of(&installation, domain).await?);
        }
        site.pass(70).await?;
    }
    let distinct: std::collections::HashSet<&String> = issued.iter().collect();
    assert_eq!(distinct.len(), 6);
    Ok(())
}

/// A server that takes only accounts bound to one of its own takes OneUptime's, with whatever
/// kind of key it signs: the one it makes and keeps, and one set in `LETS_ENCRYPT_ACCOUNT_KEY`,
/// RSA as a Node release made them too. Without the binding it says what is missing.
#[tokio::test]
async fn every_kind_of_account_key_orders_bound_to_an_account_of_the_server() -> TestResult {
    let name = "every_kind_of_account_key_orders_bound_to_an_account_of_the_server";
    // In base64 this has every character in which its two alphabets differ.
    let key = b"\xfb\xff the key of an account at Pebble";
    let behaviour = Behaviour {
        binding: Some(("account-1", key)),
        ..Behaviour::default()
    };
    let site = ou_testkit::or_skip!(Site::start(name, behaviour).await?);

    let unbound = site.installation(&[]);
    let refused = unbound.run_job(ENSURE_PRIMARY_HOST_CERTIFICATE).await;
    let refused = refused.err().ok_or("an order without a binding")?;
    assert!(
        refused.to_string().contains("externalAccountBinding"),
        "{refused}"
    );

    // The key as another CA may give it: in the other alphabet, and with its padding.
    let given = STANDARD.encode(key);
    let mut account_keys = vec![("its own", String::new())];
    for (kind, pem) in account_key_pems().ok_or("no account keys")? {
        account_keys.push((kind, lets_encrypt_account_key_setting(&pem)));
    }
    for (kind, setting) in &account_keys {
        let installation = site.installation(&[
            ("ACME_EAB_KID", "account-1"),
            ("ACME_EAB_HMAC_KEY", &given),
            ("LETS_ENCRYPT_ACCOUNT_KEY", setting),
        ]);
        let ordered = installation.run_job(ENSURE_PRIMARY_HOST_CERTIFICATE).await;
        ordered.map_err(|error| format!("signed with {kind}: {error}"))?;
        new_certificate_of(&installation, HOST).await?;
        site.pass(70).await?;
    }
    Ok(())
}

/// What a real server answers to an order it fails is read as what it is, and the person who can
/// change it is told what to do.
#[tokio::test]
async fn a_real_servers_refusals_are_told_with_their_cause() -> TestResult {
    let name = "a_real_servers_refusals_are_told_with_their_cause";
    let mut site = ou_testkit::or_skip!(Site::start(name, Behaviour::default()).await?);
    site.close_port_80().await;
    let installation = site.installation(&[]);
    let closed = "closed.acme.test";
    for domain in [closed, REFUSED] {
        installation.verified_status_page_domain(domain).await?;
    }
    installation.run(CertificateStep::OrderSsl).await?;
    let names = [closed, REFUSED].map(str::to_string);
    let failures = failures_of(installation.cache.as_ref(), &names).await;
    for (domain, cause, advice) in [
        (
            closed,
            "connection",
            "The ACME server localhost must reach closed.acme.test on port 80",
        ),
        (
            REFUSED,
            "rejected-name",
            "The ACME server localhost does not issue certificates for refused.acme.test",
        ),
    ] {
        let failure = failures.get(domain).ok_or("the failure was not kept")?;
        assert_eq!(failure.cause.as_deref(), Some(cause), "{}", failure.error);
        assert!(failure.error.contains(advice), "{}", failure.error);
        assert!(installation.certificate_of(domain).await.is_err());
    }
    assert_eq!(installation.challenges_left().await?, 0);
    Ok(())
}

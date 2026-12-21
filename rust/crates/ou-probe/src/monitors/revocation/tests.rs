//! The revocation check against OCSP responses and CRLs from a real certificate authority's
//! database (`OcspAndCrl.test.ts`, `CertificateRevocationChecker.test.ts`,
//! `RevokedCertificateMonitors.test.ts`). The rule under test: only an answer the
//! certificate's issuer, or a responder it authorized, signed, about this exact certificate,
//! and current, counts. Everything else is no answer, never "revoked", which would take a
//! healthy monitor down, and never "not revoked" either.

use super::answer::RevocationAnswer;
use super::cache::RevocationCaches;
use super::certificate::{CertificateInfo, Issuer};
use super::crl::VerifiedCrl;
use super::test_pki::{Signer, TestPki};
use super::{crl, der, describe_revocation, ocsp, RevocationCheckOutcome, RevocationEgress};
use crate::monitors::ssl::check_certificate;
use crate::monitors::website_api::{
    execute_http_monitor, ApiRequestBody, HttpMonitorOutcome, HttpMonitorRequestConfig,
};
use crate::outbound_proxy::ProbeProxy;
use crate::proxy_tunnel::tests::{FakeProxy, ProxyAnswer};
use crate::test_support::{loopback_ssrf_policy, BoxError};
use crate::trusted_ca::TrustedCas;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use http::{header, HeaderMap, Method, StatusCode};
use ou_http_kit::SsrfPolicy;
use parking_lot::Mutex;
use rustls::pki_types::CertificateDer;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult<T = ()> = Result<T, BoxError>;

const NOT_SIGNED_BY_ISSUER_OR_RESPONDER: &str =
    "is not signed by the certificate's issuer or by a responder the issuer authorized";

/// How the issuer's OCSP responder answers.
#[derive(Debug, Clone)]
enum OcspService {
    /// From the authority's database, signed by this.
    Signs(Signer),
    /// With this body.
    Sends(Vec<u8>),
    /// With this status, and no body.
    Fails(StatusCode),
}

/// How the issuer's CRL is served: with its `ETag` and `Last-Modified`, or with a status of
/// its own and nothing else.
#[derive(Debug, Clone, Default)]
struct CrlService {
    body: Vec<u8>,
    etag: Option<String>,
    last_modified: Option<String>,
    fails: Option<StatusCode>,
}

impl CrlService {
    fn serving(body: Vec<u8>, etag: &str) -> Self {
        Self {
            body,
            etag: Some(etag.to_string()),
            ..Self::default()
        }
    }

    fn failing(status: StatusCode) -> Self {
        Self {
            fails: Some(status),
            ..Self::default()
        }
    }
}

/// The OCSP responder and the CRL the authority's certificates name, on 127.0.0.1.
struct Services {
    pki: TestPki,
    address: SocketAddr,
    ocsp: Mutex<OcspService>,
    crl: Mutex<CrlService>,
    /// How long each answer takes.
    delay: Mutex<Duration>,
    ocsp_requests: AtomicUsize,
    /// The `If-None-Match` of each CRL request.
    crl_requests: Mutex<Vec<Option<String>>>,
}

impl Services {
    /// Services that answer from the authority's database, as its issuer.
    async fn start() -> TestResult<Arc<Self>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let pki = TestPki::new(&address.to_string())?;
        let services = Arc::new(Self {
            ocsp: Mutex::new(OcspService::Signs(Signer::Issuer)),
            crl: Mutex::new(CrlService::serving(pki.crl()?, "\"crl-1\"")),
            pki,
            address,
            delay: Mutex::new(Duration::ZERO),
            ocsp_requests: AtomicUsize::new(0),
            crl_requests: Mutex::new(Vec::new()),
        });
        let app = Router::new()
            .route("/ocsp", post(Self::answer_ocsp))
            .route("/int.crl", get(Self::answer_crl))
            .route(
                "/moved.crl",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/int.crl")]) }),
            )
            .with_state(Arc::clone(&services));
        tokio::spawn(std::future::IntoFuture::into_future(axum::serve(
            listener, app,
        )));
        Ok(services)
    }

    async fn answer_ocsp(
        State(services): State<Arc<Self>>,
        headers: HeaderMap,
        body: axum::body::Bytes,
    ) -> Response {
        services.ocsp_requests.fetch_add(1, Ordering::SeqCst);
        services.wait().await;
        if headers.get(header::CONTENT_TYPE).map(AsRef::as_ref)
            != Some(b"application/ocsp-request".as_slice())
        {
            return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
        }
        let service = services.ocsp.lock().clone();
        match service {
            OcspService::Signs(signer) => services
                .pki
                .answer(&body, signer)
                .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                .into_response(),
            OcspService::Sends(body) => body.into_response(),
            OcspService::Fails(status) => status.into_response(),
        }
    }

    async fn answer_crl(State(services): State<Arc<Self>>, headers: HeaderMap) -> Response {
        let named = headers
            .get(header::IF_NONE_MATCH)
            .and_then(|value| value.to_str().ok())
            .map(ToString::to_string);
        services.crl_requests.lock().push(named.clone());
        services.wait().await;
        let crl = services.crl.lock().clone();
        if let Some(status) = crl.fails {
            return status.into_response();
        }
        if named.is_some() && named == crl.etag {
            return StatusCode::NOT_MODIFIED.into_response();
        }
        let mut answer = crl.body.into_response();
        for (name, value) in [
            (header::ETAG, crl.etag),
            (header::LAST_MODIFIED, crl.last_modified),
        ] {
            if let Some(value) = value.and_then(|value| value.parse().ok()) {
                answer.headers_mut().insert(name, value);
            }
        }
        answer
    }

    async fn wait(&self) {
        let delay = *self.delay.lock();
        tokio::time::sleep(delay).await;
    }

    fn set_ocsp(&self, service: OcspService) {
        *self.ocsp.lock() = service;
    }

    fn set_crl(&self, service: CrlService) {
        *self.crl.lock() = service;
    }

    /// Neither answers anything but an error.
    fn close(&self) {
        self.set_ocsp(OcspService::Fails(StatusCode::SERVICE_UNAVAILABLE));
        self.set_crl(CrlService::failing(StatusCode::SERVICE_UNAVAILABLE));
    }

    fn ocsp_requests(&self) -> usize {
        self.ocsp_requests.load(Ordering::SeqCst)
    }

    fn crl_requests(&self) -> Vec<Option<String>> {
        self.crl_requests.lock().clone()
    }

    fn ocsp_url(&self) -> String {
        format!("http://{}/ocsp", self.address)
    }

    fn crl_url(&self) -> String {
        format!("http://{}/int.crl", self.address)
    }

    /// Checks the certificate `name`, sent with its issuer's and `stapled`.
    async fn check_stapled(
        &self,
        caches: &Arc<RevocationCaches>,
        name: &str,
        stapled: &[u8],
    ) -> TestResult<RevocationCheckOutcome> {
        Ok(super::check_with(
            caches,
            &self.pki.certificate(name)?,
            &[self.pki.certificate("int")?],
            stapled,
            &egress(),
            Duration::from_secs(10),
        )
        .await)
    }

    /// Checks the certificate `name`, sent with its issuer's.
    async fn check(
        &self,
        caches: &Arc<RevocationCaches>,
        name: &str,
    ) -> TestResult<RevocationCheckOutcome> {
        self.check_stapled(caches, name, &[]).await
    }
}

/// How a probe that may reach this machine's own fakes asks.
fn egress() -> RevocationEgress {
    RevocationEgress {
        ssrf_policy: loopback_ssrf_policy(),
        private_network_hint: String::new(),
        proxy: ProbeProxy::default(),
        trusted_cas: TrustedCas::default(),
    }
}

/// What an outcome says: its status and method, or its status and why it has no answer.
fn says(outcome: &RevocationCheckOutcome) -> (&str, &str) {
    (
        &outcome.status,
        outcome
            .method
            .as_deref()
            .or(outcome.error.as_deref())
            .unwrap_or_default(),
    )
}

fn lookups(cache: &str, result: &str) -> f64 {
    ou_runtime::app_metrics::probe::CERTIFICATE_REVOCATION_CACHE_LOOKUP_COUNT
        .sum_of(&[("cache", cache), ("result", result)])
}

/// An authority for tests that ask no one over the network.
fn offline_pki() -> TestResult<TestPki> {
    TestPki::new("revocation-test.example")
}

/// A certificate, and the issuer it was issued by.
fn read(pki: &TestPki, name: &str) -> TestResult<(CertificateInfo, Issuer)> {
    let der = pki.certificate(name)?;
    let certificate = CertificateInfo::parse(&der)?;
    let issuer =
        Issuer::of(&certificate, &der, &[pki.certificate("int")?], &[], &[]).ok_or("no issuer")?;
    Ok((certificate, issuer))
}

fn problem(answer: &RevocationAnswer) -> &str {
    match answer {
        RevocationAnswer::NoAnswer(problem) => problem,
        _ => "",
    }
}

// -- Certificates ----------------------------------------------------------------------------

#[test]
fn a_certificate_is_read_for_its_serial_names_responder_and_crl() -> TestResult {
    use x509_parser::prelude::{FromDer, X509Certificate};
    let pki = offline_pki()?;
    pki.issue("bare")?;
    pki.issue("responder")?;
    let der = pki.certificate("good")?;
    let good = CertificateInfo::parse(&der)?;

    let (_, parsed) = X509Certificate::from_der(&der)?;
    assert_eq!(
        good.serial_number_hex(),
        hex::encode_upper(parsed.raw_serial())
    );
    assert_eq!(good.ocsp_urls, ["http://revocation-test.example/ocsp"]);
    assert_eq!(good.crl_urls, ["http://revocation-test.example/int.crl"]);
    assert_eq!(good.extended_key_usages, ["1.3.6.1.5.5.7.3.1"]);
    let issuer = CertificateInfo::parse(&pki.certificate("int")?)?;
    assert_eq!(good.issuer_name_der, issuer.subject_name_der);
    assert!(good.is_signed_by(&issuer.public_key));
    // The intermediate did not sign itself: the root did, with RSA.
    assert!(!issuer.is_signed_by(&issuer.public_key));
    let root = CertificateInfo::parse(&pki.certificate("root")?)?;
    assert!(issuer.is_signed_by(&root.public_key));

    let bare = CertificateInfo::parse(&pki.certificate("bare")?)?;
    assert!(bare.ocsp_urls.is_empty() && bare.crl_urls.is_empty());
    let responder = CertificateInfo::parse(&pki.certificate("responder")?)?;
    assert_eq!(responder.extended_key_usages, ["1.3.6.1.5.5.7.3.9"]);

    let refused = CertificateInfo::parse(b"not a certificate").map_err(|error| error.to_string());
    assert_eq!(
        refused,
        Err("DER element runs past the end of what contains it.".to_string())
    );
    Ok(())
}

/// The issuer is found by its name among the certificates sent, whatever their order, then
/// among the probe's own authorities and the public ones.
#[test]
fn the_issuer_is_the_certificate_whose_key_signed_this_one() -> TestResult {
    let pki = offline_pki()?;
    pki.issue("stranger")?;
    let der = pki.certificate("good")?;
    let good = CertificateInfo::parse(&der)?;
    let (int, root, stranger) = (
        pki.certificate("int")?,
        pki.certificate("root")?,
        pki.certificate("stranger")?,
    );
    let key_of = |issuer: Option<Issuer>| issuer.map(|issuer| issuer.key);
    let int_key = CertificateInfo::parse(&int)?.public_key;

    // Sent out of order, or beside another authority of the same name.
    let sent = [root.clone(), stranger.clone(), int.clone()];
    let issuer = Issuer::of(&good, &der, &sent, &[], &[]);
    assert_eq!(key_of(issuer), Some(int_key.clone()));
    // Not sent, but trusted.
    let trusted = [CertificateDer::from(int.clone())];
    let issuer = Issuer::of(&good, &der, &[], &trusted, &[]);
    assert_eq!(key_of(issuer), Some(int_key.clone()));
    // As one of the public authorities, of which only the name and the key are kept.
    let trusted = CertificateDer::from(int.clone());
    let anchor = rustls::RootCertStore::empty();
    let mut anchors = anchor;
    anchors.add(trusted)?;
    let issuer = Issuer::of(&good, &der, &[], &[], &anchors.roots);
    assert_eq!(key_of(issuer), Some(int_key));

    // Only another authority of its name.
    let stranger_key = CertificateInfo::parse(&stranger)?.public_key;
    let issuer = Issuer::of(&good, &der, std::slice::from_ref(&stranger), &[], &[]);
    assert_eq!(key_of(issuer), Some(stranger_key));
    // None, and none but itself.
    assert_eq!(Issuer::of(&good, &der, &[], &[], &[]), None);
    let root_info = CertificateInfo::parse(&root)?;
    let itself = [CertificateDer::from(root.clone())];
    assert_eq!(Issuer::of(&root_info, &root, &[], &itself, &[]), None);
    Ok(())
}

// -- OCSP responses --------------------------------------------------------------------------

#[test]
fn an_ocsp_request_names_one_certificate_and_no_nonce() -> TestResult {
    let pki = offline_pki()?;
    let (good, issuer) = read(&pki, "good")?;
    let request = ocsp::build_request(&good, &issuer);
    let parsed = der::parse(&request)?;
    assert_eq!(parsed.encoded, request);
    // OCSPRequest > TBSRequest has only the request list: no version, no extensions.
    let tbs = parsed.children()?;
    assert_eq!(tbs.len(), 1);
    assert_eq!(tbs.first().ok_or("no TBSRequest")?.children()?.len(), 1);
    Ok(())
}

#[test]
fn an_ocsp_response_is_the_issuers_only_signed_by_it_or_its_responder() -> TestResult {
    let pki = offline_pki()?;
    for name in ["unrecorded", "responder", "impostor", "stranger"] {
        pki.issue(name)?;
    }
    let now = Utc::now();
    let verify = |name: &str, response: &[u8], now: DateTime<Utc>| -> TestResult<_> {
        let (certificate, issuer) = read(&pki, name)?;
        Ok(ocsp::verify_response(response, &certificate, &issuer, now))
    };

    // Signed by the issuer itself (ECDSA), and by a responder it authorized (RSA).
    let good = pki.ocsp_response("good", Signer::Issuer)?;
    let answer = verify("good", &good, now)?;
    assert!(
        matches!(&answer, RevocationAnswer::NotRevoked { next_update: Some(next) } if *next > now),
        "{answer:?}"
    );
    let revoked = pki.ocsp_response("revoked", Signer::Responder)?;
    let answer = verify("revoked", &revoked, now)?;
    assert!(
        matches!(
            &answer,
            RevocationAnswer::Revoked { revoked_at, reason: Some(reason), .. }
                if reason == "Key Compromise"
                    && (now - *revoked_at).abs() < TimeDelta::hours(1)
        ),
        "{answer:?}"
    );

    // Another authority, or a certificate the issuer gave no such right to, even when it says
    // "revoked".
    for signer in [Signer::Stranger, Signer::Impostor] {
        let forged = pki.ocsp_response("revoked", signer)?;
        assert_eq!(
            problem(&verify("revoked", &forged, now)?),
            NOT_SIGNED_BY_ISSUER_OR_RESPONDER,
            "{signer:?}"
        );
    }
    // One altered after it was signed: a byte within the signed data.
    let mut altered = good.clone();
    let within = altered.len() / 3;
    altered[within] ^= 1;
    assert!(!verify("good", &altered, now)?.is_answer());

    // About another certificate, or one the authority does not know.
    assert_eq!(
        problem(&verify("good", &revoked, now)?),
        "does not mention the certificate that was asked about"
    );
    let unrecorded = pki.ocsp_response("unrecorded", Signer::Issuer)?;
    assert_eq!(
        problem(&verify("unrecorded", &unrecorded, now)?),
        "does not know the certificate (status unknown)"
    );

    // Past its next update (kept, or sent again later), or not yet issued.
    let stale = verify("good", &good, now + TimeDelta::days(8))?;
    assert!(
        problem(&stale).starts_with("is out of date (its next update was due 20"),
        "{stale:?}"
    );
    let early = verify("good", &good, now - TimeDelta::days(1))?;
    assert_eq!(problem(&early), "is dated in the future");
    // A clock a few minutes off is no reason to lose it.
    assert!(verify("good", &good, now - TimeDelta::minutes(2))?.is_answer());

    // OCSPResponse { responseStatus tryLater(3) }, and what is no OCSP response.
    for (body, why) in [
        (
            &[0x30, 0x03, 0x0a, 0x01, 0x03][..],
            "answered \"try later\"",
        ),
        (&[0x30, 0x03, 0x0a, 0x01, 0x07], "answered \"status 7\""),
        (
            &[0x30, 0x03, 0x0a, 0x01, 0x00],
            "answered without a response",
        ),
        (
            &[0x30, 0x00],
            "could not be read (OCSP response status is missing.)",
        ),
        (b"", "could not be read (Truncated DER element.)"),
        (
            b"<html>Service Unavailable</html>",
            "could not be read (DER element runs past the end of what contains it.)",
        ),
    ] {
        assert_eq!(problem(&verify("good", body, now)?), why);
    }
    Ok(())
}

// -- CRLs ------------------------------------------------------------------------------------

/// Says what `crl` says of the certificate `name` at `now`, or why it cannot be used.
fn crl_says(
    pki: &TestPki,
    crl: &[u8],
    name: &str,
    now: DateTime<Utc>,
) -> TestResult<Result<RevocationAnswer, String>> {
    let (certificate, issuer) = read(pki, name)?;
    Ok(crl::verify(&crl::to_der(crl), &certificate, &issuer)
        .map(|crl| crl.lookup(&certificate, now)))
}

#[test]
fn a_crl_is_the_issuers_only_published_and_signed_by_it() -> TestResult {
    let pki = offline_pki()?;
    let now = Utc::now();
    let der = pki.crl()?;

    // DER or PEM, it lists the revoked certificate, when it was revoked and why.
    for body in [der.clone(), pki.crl_pem()?.into_bytes()] {
        let listed = crl_says(&pki, &body, "revoked", now)??;
        assert!(
            matches!(
                &listed,
                RevocationAnswer::Revoked { revoked_at, reason: Some(reason), .. }
                    if reason == "Key Compromise"
                        && (now - *revoked_at).abs() < TimeDelta::hours(1)
            ),
            "{listed:?}"
        );
        let unlisted = crl_says(&pki, &body, "good", now)??;
        assert!(
            matches!(
                unlisted,
                RevocationAnswer::NotRevoked {
                    next_update: Some(_)
                }
            ),
            "{unlisted:?}"
        );
    }

    // In the issuer's name, signed by another key.
    let forged = pki.forged_crl()?;
    assert_eq!(
        crl_says(&pki, &forged, "revoked", now)?,
        Err("is not signed by the certificate's issuer".to_string())
    );
    // Altered after it was signed.
    let mut altered = der.clone();
    let within = altered.len() / 2;
    altered[within] ^= 1;
    assert!(crl_says(&pki, &altered, "revoked", now)?.is_err());
    // Another issuer's: the intermediate's own certificate was issued by the root.
    let int = pki.certificate("int")?;
    let certificate = CertificateInfo::parse(&int)?;
    let root =
        Issuer::of(&certificate, &int, &[pki.certificate("root")?], &[], &[]).ok_or("no issuer")?;
    assert_eq!(
        crl::verify(&der, &certificate, &root).map(|_| ()),
        Err("was published by another issuer than the certificate's".to_string())
    );

    // Past its next update, and not yet issued.
    let stale = crl_says(&pki, &der, "revoked", now + TimeDelta::days(8))??;
    assert!(
        problem(&stale).starts_with("is out of date (its next update was due 20"),
        "{stale:?}"
    );
    let early = crl_says(&pki, &der, "good", now - TimeDelta::days(1))??;
    assert_eq!(problem(&early), "is dated in the future");

    for (body, why) in [
        (
            &b"<html>Not Found</html>"[..],
            "could not be read (DER element runs past the end of what contains it.)",
        ),
        (&[0x30, 0x00], "could not be read (TBSCertList is missing.)"),
    ] {
        assert_eq!(crl_says(&pki, body, "good", now)?, Err(why.to_string()));
    }
    Ok(())
}

/// A CRL made by hand, for what `openssl ca -gencrl` does not write. The intermediate signs it.
struct HandMadeCrl {
    /// Its entries, each a revoked certificate's SEQUENCE.
    entries: Vec<Vec<u8>>,
    extensions: Vec<Vec<u8>>,
    signature_algorithm: &'static [u8],
    inner_signature_algorithm: &'static [u8],
}

/// ecdsa-with-SHA256, and RSASSA-PSS, which the probe does not check.
const ECDSA_WITH_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const RSASSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];

impl Default for HandMadeCrl {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            extensions: Vec::new(),
            signature_algorithm: ECDSA_WITH_SHA256,
            inner_signature_algorithm: ECDSA_WITH_SHA256,
        }
    }
}

const OID: u8 = der::tag::OBJECT_IDENTIFIER;

fn time(at: DateTime<Utc>) -> Vec<u8> {
    let text = at.format("%Y%m%d%H%M%SZ").to_string();
    der::encode(der::tag::GENERALIZED_TIME, text.as_bytes())
}

/// An `Extension`.
fn extension(oid: &[u8], is_critical: bool, value: &[u8]) -> Vec<u8> {
    let critical: &[u8] = if is_critical {
        &[0x01, 0x01, 0xff]
    } else {
        &[]
    };
    der::encode_sequence(&[
        &der::encode(OID, oid),
        critical,
        &der::encode(der::tag::OCTET_STRING, value),
    ])
}

/// An entry revoking the certificate of `serial` (an INTEGER, encoded) at `at`.
fn entry(serial: &[u8], at: &[u8], extensions: &[Vec<u8>]) -> Vec<u8> {
    let extensions = if extensions.is_empty() {
        Vec::new()
    } else {
        der::encode(der::tag::SEQUENCE, &extensions.concat())
    };
    der::encode_sequence(&[serial, at, &extensions])
}

const REASON_CODE: &[u8] = &[0x55, 0x1d, 0x15];
const ISSUING_DISTRIBUTION_POINT: &[u8] = &[0x55, 0x1d, 0x1c];
/// id-ce-certificateIssuer, which only an indirect CRL's entries have.
const CERTIFICATE_ISSUER: &[u8] = &[0x55, 0x1d, 0x1d];

impl HandMadeCrl {
    fn signed(&self, pki: &TestPki, now: DateTime<Utc>) -> TestResult<Vec<u8>> {
        let issuer = CertificateInfo::parse(&pki.certificate("int")?)?.subject_name_der;
        let algorithm = |oid: &[u8]| der::encode_sequence(&[&der::encode(OID, oid)]);
        let revoked = if self.entries.is_empty() {
            Vec::new()
        } else {
            der::encode(der::tag::SEQUENCE, &self.entries.concat())
        };
        let extensions = if self.extensions.is_empty() {
            Vec::new()
        } else {
            der::encode(
                0xa0,
                &der::encode(der::tag::SEQUENCE, &self.extensions.concat()),
            )
        };
        let tbs = der::encode_sequence(&[
            &der::encode(der::tag::INTEGER, &[1]),
            &algorithm(self.inner_signature_algorithm),
            &issuer,
            &time(now - TimeDelta::hours(1)),
            &time(now + TimeDelta::days(7)),
            &revoked,
            &extensions,
        ]);
        let signature = [vec![0], pki.sign(&tbs)?].concat();
        Ok(der::encode_sequence(&[
            &tbs,
            &algorithm(self.signature_algorithm),
            &der::encode(der::tag::BIT_STRING, &signature),
        ]))
    }
}

/// RFC 5280: a CRL that does not list every revoked end-entity certificate of its issuer
/// cannot say that one is not revoked.
#[test]
fn a_crl_that_is_not_complete_gives_no_answer() -> TestResult {
    let pki = offline_pki()?;
    let now = Utc::now();
    let (revoked, _) = read(&pki, "revoked")?;
    let at = time(now - TimeDelta::days(2));
    let listed = entry(&revoked.serial_number_der, &at, &[]);
    let distribution_point = |fields: &[u8]| {
        extension(
            ISSUING_DISTRIBUTION_POINT,
            true,
            &der::encode(der::tag::SEQUENCE, fields),
        )
    };
    for (extension, why) in [
        (
            extension(&[0x55, 0x1d, 0x1b], true, &[0x02, 0x01, 0x01]),
            Some("is a delta CRL"),
        ),
        (
            distribution_point(&[0x82, 0x01, 0xff]),
            Some("only lists CA certificates"),
        ),
        (
            distribution_point(&[0x83, 0x02, 0x01, 0x80]),
            Some("only lists some revocation reasons"),
        ),
        (
            distribution_point(&[0x84, 0x01, 0xff]),
            Some("is an indirect CRL"),
        ),
        (
            distribution_point(&[0x85, 0x01, 0xff]),
            Some("only lists attribute certificates"),
        ),
        (
            extension(&[0x55, 0x1d, 0x63], true, &[0x05, 0x00]),
            Some("has a critical extension the probe does not understand (2.5.29.99)"),
        ),
        // Complete: for end-entity certificates, as public authorities' are, or with an
        // extension that may be passed over.
        (distribution_point(&[0x81, 0x01, 0xff]), None),
        (distribution_point(&[0x82, 0x01, 0x00]), None),
        (extension(&[0x55, 0x1d, 0x63], false, &[0x05, 0x00]), None),
        (
            extension(&[0x55, 0x1d, 0x14], true, &[0x02, 0x01, 0x07]),
            None,
        ),
    ] {
        let crl = HandMadeCrl {
            entries: vec![listed.clone()],
            extensions: vec![extension],
            ..HandMadeCrl::default()
        }
        .signed(&pki, now)?;
        for name in ["good", "revoked"] {
            let answer = crl_says(&pki, &crl, name, now)??;
            match why {
                Some(why) => assert_eq!(problem(&answer), why, "{name}"),
                None => assert!(answer.is_answer(), "{name}: {answer:?}"),
            }
        }
    }
    Ok(())
}

/// Each entry answers for its own certificate, and one the probe cannot use for no other.
#[test]
fn a_crls_entries_are_read_one_by_one() -> TestResult {
    let pki = offline_pki()?;
    let now = Utc::now();
    let revoked_at = now - TimeDelta::days(2);
    let at = time(revoked_at);
    let (good, _) = read(&pki, "good")?;
    let (revoked, _) = read(&pki, "revoked")?;
    let reason = |code: u8| extension(REASON_CODE, false, &[0x0a, 0x01, code]);
    let revoked_serial = revoked.serial_number_der.as_slice();
    let revoked_for = |reason: Option<&str>| RevocationAnswer::Revoked {
        revoked_at: DateTime::from_timestamp(revoked_at.timestamp(), 0).unwrap_or_default(),
        reason: reason.map(ToString::to_string),
        next_update: DateTime::from_timestamp((now + TimeDelta::days(7)).timestamp(), 0),
    };
    for (entries, says) in [
        (
            vec![entry(revoked_serial, &at, &[])],
            Ok(revoked_for(None)),
        ),
        (
            vec![entry(revoked_serial, &at, &[reason(7)])],
            Ok(revoked_for(Some("Reason 7"))),
        ),
        // The first entry of a certificate listed twice, among others.
        (
            vec![
                entry(&[0x02, 0x01, 0x7f], &at, &[]),
                entry(revoked_serial, &at, &[reason(4)]),
                entry(&[0x02, 0x03, 0x01, 0x00, 0x01], &at, &[]),
                entry(revoked_serial, &at, &[reason(1)]),
            ],
            Ok(revoked_for(Some("Superseded"))),
        ),
        (
            vec![entry(
                revoked_serial,
                &at,
                &[extension(CERTIFICATE_ISSUER, true, &[0x30, 0x00])],
            )],
            Err(
                "lists the certificate with a critical extension the probe does not understand (2.5.29.29)",
            ),
        ),
        (
            vec![entry(revoked_serial, &[], &[])],
            Err("could not be read (CRL entry revocation date is missing.)"),
        ),
        (
            vec![entry(revoked_serial, &[0x17, 0x01, b'?'], &[])],
            Err("could not be read (Malformed UTCTime \"?\".)"),
        ),
    ] {
        let crl = HandMadeCrl {
            entries,
            ..HandMadeCrl::default()
        }
        .signed(&pki, now)?;
        let answer = crl_says(&pki, &crl, "revoked", now)??;
        match says {
            Ok(says) => assert_eq!(answer, says),
            Err(why) => assert_eq!(problem(&answer), why),
        }
        // Whatever is wrong with that entry, the other certificate is not listed.
        assert!(
            matches!(
                crl_says(&pki, &crl, "good", now)??,
                RevocationAnswer::NotRevoked { .. }
            ),
            "{answer:?}"
        );
    }

    // A serial number that cannot be read fails the whole list: it may be anyone's.
    let unreadable = HandMadeCrl {
        entries: vec![entry(&[0x02, 0x00], &at, &[])],
        ..HandMadeCrl::default()
    }
    .signed(&pki, now)?;
    assert_eq!(
        crl_says(&pki, &unreadable, "good", now)?,
        Err("could not be read (Empty integer.)".to_string())
    );
    // Taken off the list again.
    let removed = HandMadeCrl {
        entries: vec![entry(&good.serial_number_der, &at, &[reason(8)])],
        ..HandMadeCrl::default()
    }
    .signed(&pki, now)?;
    assert!(matches!(
        crl_says(&pki, &removed, "good", now)??,
        RevocationAnswer::NotRevoked { .. }
    ));
    Ok(())
}

#[test]
fn a_crl_is_signed_with_one_algorithm_the_probe_checks() -> TestResult {
    let pki = offline_pki()?;
    let now = Utc::now();
    for (outer, inner, why) in [
        (
            RSASSA_PSS,
            ECDSA_WITH_SHA256,
            "names two different signature algorithms",
        ),
        (
            RSASSA_PSS,
            RSASSA_PSS,
            "is signed with an algorithm the probe does not support (1.2.840.113549.1.1.10)",
        ),
    ] {
        let crl = HandMadeCrl {
            signature_algorithm: outer,
            inner_signature_algorithm: inner,
            ..HandMadeCrl::default()
        }
        .signed(&pki, now)?;
        assert_eq!(crl_says(&pki, &crl, "good", now)?, Err(why.to_string()));
    }
    Ok(())
}

/// A Let's Encrypt-sized list is looked up by every serial it lists, and counted at about 34
/// bytes an entry.
#[test]
fn a_long_list_is_kept_compact_and_finds_every_entry() -> TestResult {
    let pki = offline_pki()?;
    let now = Utc::now();
    let at = time(now - TimeDelta::days(1));
    let (revoked, issuer) = read(&pki, "revoked")?;
    let serial_of = |entry: u32| {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(entry.to_be_bytes());
        let mut serial = vec![5u8];
        serial.extend_from_slice(&digest[..16]);
        serial
    };
    let mut entries: Vec<Vec<u8>> = (0..5_000u32)
        .map(|index| entry(&der::encode(der::tag::INTEGER, &serial_of(index)), &at, &[]))
        .collect();
    entries.insert(2_500, entry(&revoked.serial_number_der, &at, &[]));
    let crl = HandMadeCrl {
        entries,
        ..HandMadeCrl::default()
    }
    .signed(&pki, now)?;
    let read: VerifiedCrl = crl::verify(&crl, &revoked, &issuer)?;
    let mut certificate = revoked.clone();
    let mut is_listed = |serial: Vec<u8>| {
        certificate.serial_number = serial;
        matches!(
            read.lookup(&certificate, now),
            RevocationAnswer::Revoked { .. }
        )
    };
    assert!(is_listed(revoked.serial_number.clone()));
    assert!((0..5_000).all(|index| is_listed(serial_of(index))));
    assert!(!(5_000..5_100).any(|index| is_listed(serial_of(index))));
    assert_eq!(
        read.retained_bytes(),
        1024 + 5_000 * (17 + 16) + revoked.serial_number.len() + 16
    );
    Ok(())
}

// -- The check -------------------------------------------------------------------------------

#[tokio::test]
async fn a_stapled_answer_of_the_issuer_is_used_without_asking_anyone() -> TestResult {
    let services = Services::start().await?;
    services.pki.issue("responder")?;
    let caches = RevocationCaches::new(64);
    let good = services.pki.ocsp_response("good", Signer::Responder)?;
    assert_eq!(
        services.check_stapled(&caches, "good", &good).await?,
        RevocationCheckOutcome {
            status: "Not Revoked".to_string(),
            method: Some("Stapled OCSP".to_string()),
            revoked_at: None,
            reason: None,
            error: None,
        }
    );
    let revoked = services.pki.ocsp_response("revoked", Signer::Issuer)?;
    let outcome = services.check_stapled(&caches, "revoked", &revoked).await?;
    assert_eq!(says(&outcome), ("Revoked", "Stapled OCSP"));
    assert_eq!(outcome.reason.as_deref(), Some("Key Compromise"));
    assert!(outcome.revoked_at.is_some());
    assert_eq!(
        (services.ocsp_requests(), services.crl_requests().len()),
        (0, 0)
    );
    Ok(())
}

/// #14623: a staple, an OCSP response and a CRL signed by another key are no answer. A server
/// cannot vouch for itself, and neither can anyone between the probe and the issuer.
#[tokio::test]
async fn what_the_issuer_did_not_sign_is_no_answer() -> TestResult {
    let services = Services::start().await?;
    let forged_crl = services.pki.forged_crl()?;
    let caches = RevocationCaches::new(64);
    let staple = services.pki.ocsp_response("revoked", Signer::Stranger)?;
    let (ocsp_url, crl_url) = (services.ocsp_url(), services.crl_url());

    // Each in turn is passed over, and the next one asked.
    let asked = services.check_stapled(&caches, "revoked", &staple).await?;
    assert_eq!(says(&asked), ("Revoked", "OCSP"));
    services.set_ocsp(OcspService::Signs(Signer::Stranger));
    let caches = RevocationCaches::new(64);
    let asked = services.check_stapled(&caches, "revoked", &staple).await?;
    assert_eq!(says(&asked), ("Revoked", "CRL"));
    services.set_crl(CrlService::serving(forged_crl, "\"forged\""));
    for name in ["revoked", "good"] {
        let caches = RevocationCaches::new(64);
        let staple = services.pki.ocsp_response(name, Signer::Stranger)?;
        let unanswered = services.check_stapled(&caches, name, &staple).await?;
        assert_eq!(
            says(&unanswered),
            (
                "Unknown",
                format!(
                    "The OCSP response the server sent {NOT_SIGNED_BY_ISSUER_OR_RESPONDER}. \
                     The OCSP responder at {ocsp_url} {NOT_SIGNED_BY_ISSUER_OR_RESPONDER}. \
                     The CRL at {crl_url} is not signed by the certificate's issuer."
                )
                .as_str()
            ),
            "{name}"
        );
    }
    Ok(())
}

/// #14623: an answer past its next update is no answer, however well it is signed.
#[tokio::test]
async fn an_answer_past_its_next_update_is_no_answer() -> TestResult {
    let services = Services::start().await?;
    let staple = services.pki.ocsp_response("revoked", Signer::Issuer)?;
    services.set_ocsp(OcspService::Sends(staple.clone()));
    let caches = RevocationCaches::new(64);
    caches.skip(Duration::from_secs(8 * 24 * 60 * 60));
    let outcome = services.check_stapled(&caches, "revoked", &staple).await?;
    assert_eq!(outcome.status, "Unknown");
    let error = outcome.error.unwrap_or_default();
    let due = "is out of date (its next update was due 20";
    for source in [
        format!("The OCSP response the server sent {due}"),
        format!("The OCSP responder at {} {due}", services.ocsp_url()),
        format!("The CRL at {} {due}", services.crl_url()),
    ] {
        assert!(error.contains(&source), "{error}");
    }
    Ok(())
}

/// #14623: the issuer's CRL of another authority's certificate is no answer.
#[tokio::test]
async fn a_crl_of_another_issuer_is_no_answer() -> TestResult {
    let services = Services::start().await?;
    let other = TestPki::new("other.example")?;
    services.set_ocsp(OcspService::Fails(StatusCode::NOT_FOUND));
    // Another authority of the same name, so it is told by its signature; one of another name
    // is told by that.
    services.set_crl(CrlService::serving(other.crl()?, "\"other\""));
    let caches = RevocationCaches::new(64);
    let outcome = services.check(&caches, "good").await?;
    let sources = |crl_problem: &str| {
        format!(
            "The OCSP responder at {} answered HTTP 404. The CRL at {} {crl_problem}.",
            services.ocsp_url(),
            services.crl_url()
        )
    };
    let unsigned = sources("is not signed by the certificate's issuer");
    assert_eq!(says(&outcome), ("Unknown", unsigned.as_str()));
    Ok(())
}

#[tokio::test]
async fn an_unknown_status_or_an_unreachable_responder_falls_back_to_the_crl() -> TestResult {
    let services = Services::start().await?;
    services.pki.issue("unrecorded")?;
    let caches = RevocationCaches::new(64);
    let good = services.check(&caches, "good").await?;
    assert_eq!(says(&good), ("Not Revoked", "OCSP"));
    assert!(services.crl_requests().is_empty());
    let unknown = services.check(&caches, "unrecorded").await?;
    assert_eq!(says(&unknown), ("Not Revoked", "CRL"));

    services.set_ocsp(OcspService::Fails(StatusCode::SERVICE_UNAVAILABLE));
    let caches = RevocationCaches::new(64);
    let revoked = services.check(&caches, "revoked").await?;
    assert_eq!(says(&revoked), ("Revoked", "CRL"));
    assert_eq!(revoked.reason.as_deref(), Some("Key Compromise"));
    // One download serves every certificate of the issuer.
    let good = services.check(&caches, "good").await?;
    assert_eq!(says(&good), ("Not Revoked", "CRL"));
    assert_eq!(services.crl_requests().len(), 2);
    Ok(())
}

/// No answer is not a revocation, and it says whom the probe asked and why there was none.
#[tokio::test]
async fn without_an_answer_the_check_says_why() -> TestResult {
    let services = Services::start().await?;
    services.pki.issue("bare")?;
    services.pki.issue("stranger")?;
    services.close();
    let caches = RevocationCaches::new(64);
    let failed = services.check(&caches, "revoked").await?;
    let each_source = format!(
        "The OCSP responder at {} answered HTTP 503. The CRL at {} answered HTTP 503.",
        services.ocsp_url(),
        services.crl_url()
    );
    assert_eq!(says(&failed), ("Unknown", each_source.as_str()));
    // A failed lookup is remembered, so the next check does not wait for it again.
    let again = services.check(&caches, "revoked").await?;
    assert_eq!(says(&again), ("Unknown", each_source.as_str()));
    assert_eq!(
        (services.ocsp_requests(), services.crl_requests().len()),
        (1, 1)
    );

    let (leaf, bare) = (
        services.pki.certificate("good")?,
        services.pki.certificate("bare")?,
    );
    let (int, stranger) = (
        services.pki.certificate("int")?,
        services.pki.certificate("stranger")?,
    );
    for (leaf, sent, why) in [
        (
            &bare,
            vec![int.clone()],
            "The certificate names no OCSP responder and no certificate revocation list, so there is nowhere to ask.",
        ),
        (
            &leaf,
            vec![stranger],
            "The certificate the server sent as its issuer did not sign it, so the issuer could not be asked.",
        ),
        (
            &leaf,
            Vec::new(),
            "The certificate that issued this one was not available, so its issuer could not be asked.",
        ),
        (
            &b"garbage".to_vec(),
            vec![int],
            "The certificate could not be read: DER element runs past the end of what contains it.",
        ),
    ] {
        let outcome =
            super::check_with(&caches, leaf, &sent, &[], &egress(), Duration::from_secs(10)).await;
        assert_eq!(says(&outcome), ("Unknown", why));
    }
    assert_eq!(services.ocsp_requests(), 1);
    Ok(())
}

/// The addresses come from the certificate the monitored server sent, so they are held to the
/// probe's address policy like a monitor's own.
#[tokio::test]
async fn an_address_the_probe_may_not_reach_is_not_asked() -> TestResult {
    let services = Services::start().await?;
    let caches = RevocationCaches::new(64);
    let refusing = RevocationEgress {
        ssrf_policy: SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        },
        ..egress()
    };
    let outcome = super::check_with(
        &caches,
        &services.pki.certificate("good")?,
        &[services.pki.certificate("int")?],
        &[],
        &refusing,
        Duration::from_secs(10),
    )
    .await;
    let refused = "could not be reached (Certificate revocation server host 127.0.0.1 is not \
                   allowed: loopback address.)";
    assert_eq!(
        says(&outcome),
        (
            "Unknown",
            format!(
                "The OCSP responder at {} {refused}. The CRL at {} {refused}.",
                services.ocsp_url(),
                services.crl_url()
            )
            .as_str()
        )
    );
    assert_eq!(
        (services.ocsp_requests(), services.crl_requests().len()),
        (0, 0)
    );
    Ok(())
}

/// A CRL's redirects are followed, a few of them; an OCSP responder's are not.
#[tokio::test]
async fn a_crl_that_moved_is_followed() -> TestResult {
    let services = Services::start().await?;
    let egress = egress();
    let moved = format!("http://{}/moved.crl", services.address);
    assert!(matches!(
        egress.download_crl(&moved, None).await,
        Ok(super::http_client::CrlAnswer::Body(..))
    ));
    assert_eq!(services.crl_requests().len(), 1);

    let looping = Router::new().fallback(|| async {
        (
            StatusCode::TEMPORARY_REDIRECT,
            [(header::LOCATION, "/again")],
        )
    });
    let address = crate::test_support::serve(looping).await?;
    let url = format!("http://{address}/");
    let redirected = Err("answered with a redirect (HTTP 307)".to_string());
    assert_eq!(
        egress.download_crl(&url, None).await.map(|_| ()),
        redirected
    );
    assert_eq!(
        egress
            .ask_ocsp_responder(&url, Vec::new())
            .await
            .map(|_| ()),
        redirected
    );
    Ok(())
}

// -- What is kept between checks -------------------------------------------------------------

/// #14534: a CRL is kept until it is due, an hour at most; then it is asked for by what its
/// server named it, downloaded again only if it changed, and kept for another while if it did
/// not. The cache is read as the probe's own metrics.
#[tokio::test]
async fn a_crl_is_kept_until_it_is_due_then_downloaded_again_only_if_it_changed() -> TestResult {
    let services = Services::start().await?;
    services.set_ocsp(OcspService::Fails(StatusCode::SERVICE_UNAVAILABLE));
    let now = Utc::now();
    let empty = HandMadeCrl::default().signed(&services.pki, now)?;
    let listing = services.pki.crl()?;
    services.set_crl(CrlService::serving(empty, "\"v1\""));
    let caches = RevocationCaches::new(64);

    // Downloaded once, then read from the cache.
    for _ in 0..2 {
        let outcome = services.check(&caches, "revoked").await?;
        assert_eq!(says(&outcome), ("Not Revoked", "CRL"));
    }
    assert_eq!(services.crl_requests(), [None]);
    assert_eq!((lookups("crl", "miss"), lookups("crl", "hit")), (1.0, 1.0));

    // The issuer revokes the certificate. The probe goes on with the CRL it keeps until that
    // is due: the issuer's next update is days away, so an hour.
    services.set_crl(CrlService::serving(listing, "\"v2\""));
    caches.skip(Duration::from_secs(59 * 60));
    let outcome = services.check(&caches, "revoked").await?;
    assert_eq!(says(&outcome), ("Not Revoked", "CRL"));
    assert_eq!(services.crl_requests().len(), 1);

    // Past its time, it is asked for by its ETag, and as it changed, downloaded again.
    caches.skip(Duration::from_secs(2 * 60));
    let outcome = services.check(&caches, "revoked").await?;
    assert_eq!(says(&outcome), ("Revoked", "CRL"));
    assert_eq!(outcome.reason.as_deref(), Some("Key Compromise"));
    let v1 = Some("\"v1\"".to_string());
    assert_eq!(services.crl_requests(), [None, v1.clone()]);
    assert_eq!(lookups("crl", "miss"), 2.0);

    // Unchanged, it is kept for another while, and not downloaded again.
    caches.skip(Duration::from_secs(61 * 60));
    for _ in 0..2 {
        let outcome = services.check(&caches, "revoked").await?;
        assert_eq!(says(&outcome), ("Revoked", "CRL"));
    }
    let v2 = Some("\"v2\"".to_string());
    assert_eq!(services.crl_requests(), [None, v1, v2]);
    assert_eq!(lookups("crl", "not_modified"), 1.0);
    assert_eq!(lookups("crl", "hit"), 3.0);

    let (kept, bytes) = caches.crl_cache_use();
    assert_eq!(kept, 1);
    assert_eq!(
        ou_runtime::app_metrics::probe::CERTIFICATE_REVOCATION_CRL_CACHE_SIZE.read_now(),
        [(1.0, Vec::new())]
    );
    assert_eq!(
        ou_runtime::app_metrics::probe::CERTIFICATE_REVOCATION_CRL_CACHE_BYTES.read_now(),
        [(bytes as f64, Vec::new())]
    );
    Ok(())
}

/// #14534: a CRL the check stops waiting for is downloaded all the same, and the next check
/// reads it.
#[tokio::test]
async fn an_answer_the_check_stopped_waiting_for_is_kept_for_the_next_check() -> TestResult {
    let services = Services::start().await?;
    *services.delay.lock() = Duration::from_millis(500);
    let caches = RevocationCaches::new(64);
    let first = super::check_with(
        &caches,
        &services.pki.certificate("revoked")?,
        &[services.pki.certificate("int")?],
        &[],
        &egress(),
        Duration::from_millis(100),
    )
    .await;
    let waited = "did not answer within the 0.1 seconds the check waits";
    assert_eq!(
        says(&first),
        (
            "Unknown",
            format!(
                "The OCSP responder at {} {waited}. The CRL at {} {waited}.",
                services.ocsp_url(),
                services.crl_url()
            )
            .as_str()
        )
    );
    let kept = tokio::time::timeout(Duration::from_secs(10), async {
        while caches.crl_cache_use().0 == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(kept.is_ok(), "the download did not finish");
    let second = services.check(&caches, "revoked").await?;
    assert_eq!(second.status, "Revoked", "{second:?}");
    assert_eq!(
        (services.ocsp_requests(), services.crl_requests().len()),
        (1, 1)
    );
    Ok(())
}

/// #14534: a CRL that could not be used is asked for again after 5 minutes, whole: its name is
/// not one of a copy the probe keeps.
#[tokio::test]
async fn a_crl_that_could_not_be_used_is_asked_for_again_after_five_minutes() -> TestResult {
    let services = Services::start().await?;
    let listing = services.pki.crl()?;
    services.set_ocsp(OcspService::Fails(StatusCode::SERVICE_UNAVAILABLE));
    let caches = RevocationCaches::new(64);
    let forged = services.pki.forged_crl()?;
    for (crl, why) in [
        (
            CrlService::failing(StatusCode::SERVICE_UNAVAILABLE),
            "answered HTTP 503",
        ),
        (
            CrlService::serving(forged, "\"v1\""),
            "is not signed by the certificate's issuer",
        ),
    ] {
        let before = services.crl_requests().len();
        services.set_crl(crl);
        for _ in 0..2 {
            let failed = services.check(&caches, "revoked").await?;
            let error = failed.error.unwrap_or_default();
            assert!(
                error.ends_with(&format!("The CRL at {} {why}.", services.crl_url())),
                "{error}"
            );
            caches.skip(Duration::from_secs(4 * 60));
        }
        assert_eq!(services.crl_requests().len(), before + 1);
    }
    services.set_crl(CrlService::serving(listing, "\"v1\""));
    let outcome = services.check(&caches, "revoked").await?;
    assert_eq!(says(&outcome), ("Revoked", "CRL"));
    assert_eq!(services.crl_requests(), [None, None, None]);
    Ok(())
}

/// #14534: an OCSP answer is kept, an hour at most, and checks that need one at once share a
/// single request to the responder.
#[tokio::test]
async fn an_ocsp_answer_is_kept_and_shared_by_checks_asking_at_once() -> TestResult {
    let services = Services::start().await?;
    *services.delay.lock() = Duration::from_millis(300);
    let caches = RevocationCaches::new(64);
    let (first, second) = tokio::join!(
        services.check(&caches, "revoked"),
        services.check(&caches, "revoked")
    );
    assert_eq!(says(&first?), ("Revoked", "OCSP"));
    assert_eq!(says(&second?), ("Revoked", "OCSP"));
    assert_eq!(services.ocsp_requests(), 1);
    assert_eq!(
        (lookups("ocsp", "miss"), lookups("ocsp", "joined")),
        (1.0, 1.0)
    );
    caches.skip(Duration::from_secs(59 * 60));
    let kept = services.check(&caches, "revoked").await?;
    assert_eq!(says(&kept), ("Revoked", "OCSP"));
    assert_eq!(services.ocsp_requests(), 1);
    assert_eq!(lookups("ocsp", "hit"), 1.0);
    caches.skip(Duration::from_secs(2 * 60));
    let asked = services.check(&caches, "revoked").await?;
    assert_eq!(says(&asked), ("Revoked", "OCSP"));
    assert_eq!(services.ocsp_requests(), 2);
    Ok(())
}

// -- The monitors ----------------------------------------------------------------------------

/// An HTTPS site that serves the certificate `name` with its issuer's, and staples `staple`.
async fn serve_site(pki: &TestPki, name: &str, staple: Vec<u8>) -> TestResult<SocketAddr> {
    let chain = vec![
        CertificateDer::from(pki.certificate(name)?),
        CertificateDer::from(pki.certificate("int")?),
    ];
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert_with_ocsp(chain, pki.key(name)?, staple)?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                // A client that refuses the certificate hangs up here, as expected.
                let Ok(mut tls) = acceptor.accept(stream).await else {
                    return;
                };
                let mut request = [0u8; 4096];
                let _ = tls.read(&mut request).await;
                let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
                let _ = tls.write_all(answer).await;
                let _ = tls.shutdown().await;
            });
        }
    });
    Ok(address)
}

/// A Website check of `site` by a probe that trusts the authority and asks about revocation.
fn website_check(services: &Services, site: SocketAddr) -> TestResult<HttpMonitorRequestConfig> {
    let url = format!("https://127.0.0.1:{}/health", site.port());
    let mut config = HttpMonitorRequestConfig::website(url, false, loopback_ssrf_policy());
    config.trusted_cas = TrustedCas::from_pem(&services.pki.root_pem()?).0;
    config.check_certificate_revocation = true;
    Ok(config)
}

fn error_code(outcome: &HttpMonitorOutcome) -> Option<String> {
    outcome
        .request_failed_details
        .as_ref()
        .and_then(|details| details.error_code.clone())
}

#[tokio::test]
async fn a_website_or_api_check_fails_on_a_revoked_certificate() -> TestResult {
    let services = Services::start().await?;
    let staple = services.pki.ocsp_response("revoked", Signer::Issuer)?;
    let site = serve_site(&services.pki, "revoked", staple).await?;
    let config = website_check(&services, site)?;

    let outcome = execute_http_monitor(&config).await;
    assert!(!outcome.is_online);
    assert_eq!(error_code(&outcome).as_deref(), Some("CERT_REVOKED"));
    let cause = outcome.failure_cause.clone();
    assert!(
        cause.starts_with("certificate has been revoked by its issuer on 20")
            && cause.ends_with(
                " UTC (reason: Key Compromise), according to the OCSP response the server sent. \
                 Browsers refuse a revoked certificate."
            ),
        "{cause}"
    );
    // The staple was enough: nobody else was asked.
    assert_eq!(
        (services.ocsp_requests(), services.crl_requests().len()),
        (0, 0)
    );

    let mut api = HttpMonitorRequestConfig::api(
        config.url.clone(),
        Method::GET,
        BTreeMap::new(),
        ApiRequestBody::None,
        loopback_ssrf_policy(),
    );
    api.trusted_cas = config.trusted_cas.clone();
    api.check_certificate_revocation = true;
    let outcome = execute_http_monitor(&api).await;
    assert_eq!(error_code(&outcome).as_deref(), Some("CERT_REVOKED"));

    // Not for a probe set not to ask, nor for a site whose certificate is not checked.
    let mut not_asking = config.clone();
    not_asking.check_certificate_revocation = false;
    let mut self_signed = config.clone();
    self_signed.allow_self_signed_certificates = true;
    for config in [not_asking, self_signed] {
        let outcome = execute_http_monitor(&config).await;
        assert!(outcome.is_online, "{}", outcome.failure_cause);
    }
    Ok(())
}

#[tokio::test]
async fn a_website_check_asks_the_issuer_after_its_response_time() -> TestResult {
    let services = Services::start().await?;
    let revoked = serve_site(&services.pki, "revoked", Vec::new()).await?;
    let outcome = execute_http_monitor(&website_check(&services, revoked)?).await;
    assert!(!outcome.is_online);
    assert!(
        outcome
            .failure_cause
            .contains("the issuer's OCSP responder"),
        "{}",
        outcome.failure_cause
    );

    // A slow responder's time is not the site's.
    *services.delay.lock() = Duration::from_secs(2);
    let good = serve_site(&services.pki, "good", Vec::new()).await?;
    let started = Instant::now();
    let outcome = execute_http_monitor(&website_check(&services, good)?).await;
    assert!(outcome.is_online, "{}", outcome.failure_cause);
    assert!(started.elapsed() >= Duration::from_secs(2));
    assert!(outcome.response_time_in_ms < 2000.0);
    assert_eq!(services.ocsp_requests(), 2);
    Ok(())
}

/// Issuer services that cannot be reached do not fail the check, as in a browser.
#[tokio::test]
async fn a_website_check_passes_when_the_issuer_does_not_answer() -> TestResult {
    let services = Services::start().await?;
    services.close();
    let site = serve_site(&services.pki, "revoked", Vec::new()).await?;
    let outcome = execute_http_monitor(&website_check(&services, site)?).await;
    assert!(outcome.is_online, "{}", outcome.failure_cause);
    assert_eq!(outcome.response_code, Some(200));
    assert_eq!(
        (services.ocsp_requests(), services.crl_requests().len()),
        (1, 1)
    );
    Ok(())
}

/// Through the probe's proxy, the tunnelled site's certificate is checked, and the issuer is
/// asked through the proxy too, by its address.
#[tokio::test]
async fn a_website_check_through_the_proxy_asks_through_it_too() -> TestResult {
    let services = Services::start().await?;
    let site = serve_site(&services.pki, "revoked", Vec::new()).await?;
    let https = FakeProxy::start(site, ProxyAnswer::Opens, None).await?;
    let asked = Arc::new(Mutex::new(Vec::new()));
    // A forward proxy: it answers each absolute URL itself, as the issuer's services would.
    let forward = {
        let (services, asked) = (Arc::clone(&services), Arc::clone(&asked));
        Router::new().fallback(move |request: axum::extract::Request| {
            let (services, asked) = (Arc::clone(&services), Arc::clone(&asked));
            async move {
                asked.lock().push(request.uri().to_string());
                let body = axum::body::to_bytes(request.into_body(), 4096)
                    .await
                    .unwrap_or_default();
                services
                    .pki
                    .answer(&body, Signer::Issuer)
                    .map_err(|_| StatusCode::BAD_GATEWAY)
            }
        })
    };
    let http = crate::test_support::serve(forward).await?;
    let mut config = website_check(&services, site)?;
    config.proxy = ProbeProxy::from_env(
        &ou_config::EnvSource::from_pairs(vec![
            ("HTTPS_PROXY_URL", https.url.to_string()),
            ("HTTP_PROXY_URL", format!("http://{http}")),
        ]),
        &mut Vec::new(),
    )?;
    let outcome = execute_http_monitor(&config).await;
    assert!(
        outcome
            .failure_cause
            .contains("the issuer's OCSP responder"),
        "{}",
        outcome.failure_cause
    );
    assert_eq!(https.requests().len(), 1);
    assert_eq!(*asked.lock(), [services.ocsp_url()]);
    assert_eq!(services.ocsp_requests(), 0);
    Ok(())
}

#[tokio::test]
async fn an_ssl_check_calls_a_revoked_certificate_not_valid() -> TestResult {
    let services = Services::start().await?;
    let trusted = TrustedCas::from_pem(&services.pki.root_pem()?).0;
    let asks = RevocationEgress {
        trusted_cas: trusted.clone(),
        ..egress()
    };
    let check = |site: SocketAddr, retries: u32, trusted: TrustedCas| {
        let asks = asks.clone();
        async move {
            check_certificate(
                "127.0.0.1",
                site.port(),
                Duration::from_secs(10),
                retries,
                &trusted,
                &ProbeProxy::default(),
                Some(&asks),
            )
            .await
        }
    };

    // Reachable, with a certificate that is not trustworthy; tried again as any other is.
    let staple = services.pki.ocsp_response("revoked", Signer::Issuer)?;
    let revoked = serve_site(&services.pki, "revoked", staple).await?;
    let outcome = check(revoked, 1, trusted.clone()).await;
    let ssl = &outcome.ssl_response;
    assert!(outcome.is_online);
    assert_eq!(ssl.is_valid_certificate, Some(false));
    assert_eq!(ssl.is_self_signed, Some(false));
    assert_eq!(
        ssl.certificate_validation_error_code.as_deref(),
        Some("CERT_REVOKED")
    );
    assert_eq!(
        ssl.certificate_validation_error.as_deref(),
        Some(outcome.failure_cause.as_str())
    );
    assert_eq!(ssl.revocation_status.as_deref(), Some("Revoked"));
    assert_eq!(ssl.revocation_check_method.as_deref(), Some("Stapled OCSP"));
    assert_eq!(ssl.revocation_reason.as_deref(), Some("Key Compromise"));
    assert!(ssl.revoked_at.is_some() && ssl.expires_at.is_some());
    assert_eq!(outcome.probe_attempts.len(), 2);

    let good = serve_site(&services.pki, "good", Vec::new()).await?;
    let outcome = check(good, 0, trusted.clone()).await;
    let ssl = &outcome.ssl_response;
    assert_eq!(ssl.is_valid_certificate, Some(true));
    assert_eq!(ssl.revocation_status.as_deref(), Some("Not Revoked"));
    assert_eq!(ssl.revocation_check_method.as_deref(), Some("OCSP"));
    assert_eq!(ssl.revocation_check_error, None);

    // A certificate that already failed validation is not looked up.
    let asked = services.ocsp_requests();
    let outcome = check(revoked, 0, TrustedCas::default()).await;
    let ssl = &outcome.ssl_response;
    assert_eq!(ssl.is_valid_certificate, Some(false));
    assert_ne!(
        ssl.certificate_validation_error_code.as_deref(),
        Some("CERT_REVOKED")
    );
    assert_eq!(ssl.revocation_status, None);
    assert_eq!(services.ocsp_requests(), asked);
    Ok(())
}

/// Without an answer, the certificate is valid, and the check says why it has none.
#[tokio::test]
async fn an_ssl_check_without_an_answer_says_why() -> TestResult {
    let services = Services::start().await?;
    services.close();
    let site = serve_site(&services.pki, "revoked", Vec::new()).await?;
    let trusted = TrustedCas::from_pem(&services.pki.root_pem()?).0;
    let outcome = check_certificate(
        "127.0.0.1",
        site.port(),
        Duration::from_secs(10),
        0,
        &trusted,
        &ProbeProxy::default(),
        Some(&egress()),
    )
    .await;
    let ssl = &outcome.ssl_response;
    assert_eq!(ssl.is_valid_certificate, Some(true));
    assert_eq!(ssl.revocation_status.as_deref(), Some("Unknown"));
    assert_eq!(ssl.revocation_check_method, None);
    assert_eq!(
        ssl.revocation_check_error,
        Some(format!(
            "The OCSP responder at {} answered HTTP 503. The CRL at {} answered HTTP 503.",
            services.ocsp_url(),
            services.crl_url()
        ))
    );
    Ok(())
}

#[test]
fn a_revocation_is_described_the_way_tls_errors_read() -> TestResult {
    let mut outcome = RevocationCheckOutcome {
        status: "Revoked".to_string(),
        method: Some("Stapled OCSP".to_string()),
        revoked_at: Some("2026-11-03T13:03:13Z".parse()?),
        reason: Some("Superseded".to_string()),
        error: None,
    };
    assert_eq!(
        describe_revocation(&outcome),
        "certificate has been revoked by its issuer on 2026-11-03 13:03:13 UTC (reason: Superseded), according to the OCSP response the server sent. Browsers refuse a revoked certificate."
    );
    outcome.method = Some("OCSP".to_string());
    // Nothing in it makes a check read as a timeout.
    let described = describe_revocation(&outcome).to_lowercase();
    assert!(!described.contains("timeout") && !described.contains("exceeded"));
    outcome.method = Some("CRL".to_string());
    outcome.revoked_at = None;
    outcome.reason = None;
    assert_eq!(
        describe_revocation(&outcome),
        "certificate has been revoked by its issuer, according to the issuer's certificate revocation list. Browsers refuse a revoked certificate."
    );
    Ok(())
}

#[tokio::test]
async fn head_to_get_fallback_clears_stale_hop_certs_before_revocation_check() -> TestResult {
    let services = Services::start().await?;
    // Return 503 on OCSP (uncached) so any duplicate revocation check for the discarded HEAD hop
    // would produce 2 OCSP requests instead of 1.
    services.set_ocsp(OcspService::Fails(StatusCode::SERVICE_UNAVAILABLE));
    services.set_crl(CrlService::failing(StatusCode::SERVICE_UNAVAILABLE));

    let chain = vec![
        CertificateDer::from(services.pki.certificate("good")?),
        CertificateDer::from(services.pki.certificate("int")?),
    ];
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert_with_ocsp(chain, services.pki.key("good")?, Vec::new())?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let site = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(stream).await else {
                    return;
                };
                let mut request = [0u8; 4096];
                let n = tls.read(&mut request).await.unwrap_or(0);
                let head_req = request[..n].starts_with(b"HEAD ");
                let answer: &[u8] = if head_req {
                    b"HTTP/1.1 405 Method Not Allowed\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
                };
                let _ = tls.write_all(answer).await;
                let _ = tls.shutdown().await;
            });
        }
    });

    let url = format!("https://127.0.0.1:{}/health", site.port());
    let mut config = HttpMonitorRequestConfig::website(url, true, loopback_ssrf_policy());
    config.trusted_cas = TrustedCas::from_pem(&services.pki.root_pem()?).0;
    config.check_certificate_revocation = true;
    config.retries = 0;

    let outcome = execute_http_monitor(&config).await;
    assert!(outcome.is_online, "{}", outcome.failure_cause);
    assert_eq!(outcome.response_code, Some(200));
    // Discarded HEAD hop cert must be cleared so OCSP is queried once (for GET), not twice.
    assert_eq!(services.ocsp_requests(), 1);
    Ok(())
}

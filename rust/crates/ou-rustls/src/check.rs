//! The check of a server's certificates: whether they lead to one that is trusted, as OpenSSL
//! had it, and the name by Node's rule.
//!
//! rustls's own check (webpki) says whether those it reads as a server's do. It does not read
//! one that says it is an authority's, as `openssl req -x509` makes it, and none of X.509
//! version 1 (#18645): these are followed here.

use crate::certificate::Certificate;
use crate::error::{ChainProblem, TlsError};
use crate::options::{Check, Options};
use crate::roots::Roots;
use ou_connect::{Host, NameMismatch};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{
    verify_tls12_signature, verify_tls13_signature, verify_tls13_signature_with_raw_key,
    WebPkiSupportedAlgorithms,
};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, SignatureScheme};
use std::cell::Cell;
use webpki::{EndEntityCert, Error as OfWebpki, KeyUsage, VerifiedPath};

/// The check of the certificates a client's servers show. It is what rustls asks
/// ([`ServerCertVerifier`]), and refuses with a [`TlsError`].
#[derive(Debug)]
pub(crate) struct ServerCheck {
    roots: Roots,
    check: Check,
    /// Whom a server's certificate has to name, where that is not the host connected to.
    named: Option<String>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCheck {
    /// The check `options` ask for against `roots`, with the signatures `algorithms` reads.
    pub(crate) fn new(
        roots: &Roots,
        options: &Options,
        algorithms: WebPkiSupportedAlgorithms,
    ) -> Self {
        Self {
            roots: roots.clone(),
            check: options.check,
            named: options.name().map(str::to_string),
            algorithms,
        }
    }

    /// What is wrong at `now` with the certificates a server for `host` showed, `own` its own,
    /// if anything: whether they are trusted first, then the name.
    pub(crate) fn problem(
        &self,
        own: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        host: &str,
        now: UnixTime,
    ) -> Option<TlsError> {
        let Some(certificate) = Certificate::read(own) else {
            let unreadable = "the server's certificate cannot be read";
            return Some(TlsError::Other(unreadable.to_string()));
        };
        let has_limits = match self.trusted(own, &certificate, others, now) {
            Ok(has_limits) => has_limits,
            Err(problem) => return Some(problem),
        };
        if self.check == Check::ChainOnly {
            return None;
        }
        let text = self.named.as_deref().unwrap_or(host);
        let Some(host) = Host::read(text) else {
            return Some(TlsError::NoName(text.to_string()));
        };
        let names = certificate.names();
        if let Some(mismatch) = NameMismatch::between(&host, &names) {
            return Some(TlsError::Name(mismatch));
        }
        // webpki holds the names of `subjectAltName` against those an authority may sign for,
        // and knows no Common Name.
        let is_beyond = has_limits && !names.has_dns && matches!(host, Host::Dns(_));
        is_beyond.then_some(TlsError::Certificate(ChainProblem::NOT_PERMITTED_NAME))
    }

    /// Whether an authority above the server's `certificate`, which is `own`, may sign for some
    /// names alone; or why nothing that is trusted stands for it.
    fn trusted(
        &self,
        own: &CertificateDer<'_>,
        certificate: &Certificate<'_>,
        others: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> Result<bool, TlsError> {
        if self.roots.given().any(|given| given == own) {
            return is_good_itself(certificate, now).map(|()| false);
        }
        // What is wrong with the trusted authority the certificates lead to.
        let of_the_trusted = Cell::new(None);
        let found = EndEntityCert::try_from(own).and_then(|server| {
            let path = server.verify_for_usage(
                self.algorithms.all,
                self.roots.anchors(),
                others,
                now,
                KeyUsage::server_auth(),
                None,
                Some(&|path| match self.problem_of_the_trusted(path, now) {
                    None => Ok(()),
                    problem => {
                        of_the_trusted.set(problem);
                        Err(OfWebpki::UnknownIssuer)
                    }
                }),
            )?;
            Ok(has_limits(&path))
        });
        match (found, of_the_trusted.get()) {
            // webpki does not read `keyUsage`.
            (Ok(_), _) if !certificate.is_a_servers() => {
                Err(TlsError::Certificate(ChainProblem::INVALID_PURPOSE))
            }
            (Ok(has_limits), _) => Ok(has_limits),
            (Err(_), Some(problem)) => Err(TlsError::Certificate(problem)),
            (Err(OfWebpki::UnsupportedCertVersion | OfWebpki::CaUsedAsEndEntity), None) => {
                self.follow(certificate, others, now).map(|()| false)
            }
            (Err(error), None) => Err(told(&error, certificate, others, now)),
        }
    }

    /// What is wrong with the authority `path` ends at. webpki trusts one that was given
    /// whatever its certificate says. OpenSSL read that too: it may have expired, or be nobody's
    /// who may sign.
    fn problem_of_the_trusted(
        &self,
        path: &VerifiedPath<'_>,
        now: UnixTime,
    ) -> Option<ChainProblem> {
        let between = path.intermediate_certificates().count();
        let mut problem = None;
        for given in self.roots.given_as(path.anchor()) {
            problem = Certificate::read(given)?.problem_as_an_authority(between, now);
            if problem.is_none() {
                break;
            }
        }
        problem
    }

    /// Follows `certificate`, which webpki does not read as a server's, up to an authority that
    /// is trusted.
    fn follow(
        &self,
        certificate: &Certificate<'_>,
        others: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> Result<(), TlsError> {
        /// More than stand above any server.
        const MOST: usize = 8;
        is_good_itself(certificate, now)?;
        let trusted = read_all(self.roots.given());
        let shown = read_all(others);
        let mut below = certificate;
        let mut problem = None;
        for between in 0..MOST {
            match self.signer(below, &trusted, between, now) {
                Ok(_) => return Ok(()),
                Err(found) => problem = problem.or(found),
            }
            match self.signer(below, &shown, between, now) {
                Ok(authority) => below = authority,
                Err(found) => {
                    problem = problem.or(found);
                    break;
                }
            }
        }
        let unknown = || untrusted(certificate, others);
        Err(TlsError::Certificate(problem.unwrap_or_else(unknown)))
    }

    /// The one of `authorities` that signed `below` and may, or what is wrong with those that
    /// have its name. There can be several: an authority keeps its name when it is renewed.
    fn signer<'a, 'b>(
        &self,
        below: &Certificate<'_>,
        authorities: &'a [Certificate<'b>],
        between: usize,
        now: UnixTime,
    ) -> Result<&'a Certificate<'b>, Option<ChainProblem>> {
        let mut problem = None;
        let named = |authority: &&Certificate<'_>| below.names_as_issuer(authority);
        for authority in authorities.iter().filter(named) {
            let found = if !below.is_signed_by(authority, self.algorithms.all) {
                Some(ChainProblem::BAD_SIGNATURE)
            } else if authority.limits_names() {
                // Nobody holds the names of `below` against them.
                Some(ChainProblem::NOT_PERMITTED_NAME)
            } else {
                authority.problem_as_an_authority(between, now)
            };
            if found.is_none() {
                return Ok(authority);
            }
            problem = found;
        }
        // One that signs itself has its own name as its issuer's, whoever else has that name.
        Err(problem.filter(|_| !below.names_as_issuer(below)))
    }
}

/// Whether a server's `certificate` says of itself that it is one now.
fn is_good_itself(certificate: &Certificate<'_>, now: UnixTime) -> Result<(), TlsError> {
    let problem = certificate.problem_of_time(now);
    let problem = problem.or_else(|| certificate.problem_as_a_servers());
    problem.map_or(Ok(()), |problem| Err(TlsError::Certificate(problem)))
}

/// Whether an authority on `path` may sign for some names alone.
fn has_limits(path: &VerifiedPath<'_>) -> bool {
    path.anchor().name_constraints.is_some()
        || path.intermediate_certificates().any(|authority| {
            Certificate::read(&authority.der()).is_none_or(|authority| authority.limits_names())
        })
}

/// Those of `certificates` that can be read.
fn read_all<'a, 'b: 'a>(
    certificates: impl IntoIterator<Item = &'a CertificateDer<'b>>,
) -> Vec<Certificate<'a>> {
    let read = certificates.into_iter().map(|der| Certificate::read(der));
    read.flatten().collect()
}

/// What webpki's `error` over the server's `certificate` says, in OpenSSL's words where it has
/// some.
fn told(
    error: &OfWebpki,
    certificate: &Certificate<'_>,
    others: &[CertificateDer<'_>],
    now: UnixTime,
) -> TlsError {
    // webpki does not tell whose dates it means.
    let of_time = |problem: ChainProblem| match certificate.problem_of_time(now) {
        Some(own) => own,
        None => problem.of_ca(),
    };
    TlsError::Certificate(match error {
        OfWebpki::CertExpired { .. } => of_time(ChainProblem::EXPIRED),
        OfWebpki::CertNotValidYet { .. } => of_time(ChainProblem::NOT_YET_VALID),
        OfWebpki::UnknownIssuer => untrusted(certificate, others),
        OfWebpki::InvalidSignatureForPublicKey if certificate.names_as_issuer(certificate) => {
            untrusted(certificate, others)
        }
        OfWebpki::InvalidSignatureForPublicKey => ChainProblem::BAD_SIGNATURE,
        OfWebpki::EndEntityUsedAsCa => ChainProblem::INVALID_PURPOSE.of_ca(),
        OfWebpki::RequiredEkuNotFoundContext(_) => ChainProblem::INVALID_PURPOSE,
        OfWebpki::PathLenConstraintViolated => ChainProblem::PATH_TOO_LONG.of_ca(),
        OfWebpki::NameConstraintViolation => ChainProblem::NOT_PERMITTED_NAME,
        OfWebpki::UnsupportedCriticalExtension => ChainProblem::UNKNOWN_DEMAND,
        OfWebpki::UnsupportedSignatureAlgorithmContext(_)
        | OfWebpki::UnsupportedSignatureAlgorithmForPublicKeyContext(_) => {
            ChainProblem::WEAK_SIGNATURE
        }
        other => return TlsError::Other(format!("the server's certificate: {other}")),
    })
}

/// Why OpenSSL refuses certificates that nothing trusted signed: it follows those shown up from
/// the server's own, each to the one named as its issuer, and words the refusal by where that
/// stops.
fn untrusted(own: &Certificate<'_>, others: &[CertificateDer<'_>]) -> ChainProblem {
    let shown = read_all(others);
    let mut unused: Vec<&Certificate<'_>> = shown.iter().collect();
    let mut top = own;
    let mut length = 1;
    while !top.names_as_issuer(top) {
        let Some(at) = unused.iter().position(|other| top.names_as_issuer(other)) else {
            break;
        };
        top = unused.swap_remove(at);
        length += 1;
    }
    match (length, top.names_as_issuer(top)) {
        (1, true) => ChainProblem::SELF_SIGNED,
        (1, false) => ChainProblem::FIRST_UNVERIFIED,
        (_, true) => ChainProblem::SELF_SIGNED_IN_CHAIN,
        (_, false) => ChainProblem::ISSUER_UNKNOWN,
    }
}

impl ServerCertVerifier for ServerCheck {
    fn verify_server_cert(
        &self,
        own: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        host: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let problem = match self.check {
            Check::Skipped => None,
            Check::Required | Check::ChainOnly => self.problem(own, others, &host.to_str(), now),
        };
        match problem {
            Some(problem) => Err(problem.refusing()),
            None => Ok(ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        own: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        if EndEntityCert::try_from(own).is_ok() {
            return verify_tls12_signature(message, own, signed, &self.algorithms);
        }
        // webpki reads no certificate of version 1, which has a key all the same.
        let certificate = Certificate::read(own).ok_or(CertificateError::BadEncoding)?;
        let of_the_scheme = self.algorithms.mapping.iter();
        let is_signed = of_the_scheme
            .filter(|(scheme, _)| *scheme == signed.scheme)
            .any(|(_, algorithms)| certificate.signs(message, signed.signature(), algorithms));
        match is_signed {
            true => Ok(HandshakeSignatureValid::assertion()),
            false => Err(CertificateError::BadSignature.into()),
        }
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        own: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        if EndEntityCert::try_from(own).is_ok() {
            return verify_tls13_signature(message, own, signed, &self.algorithms);
        }
        let certificate = Certificate::read(own).ok_or(CertificateError::BadEncoding)?;
        verify_tls13_signature_with_raw_key(message, &certificate.key(), signed, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_tls::testing::{Certificate as Made, TestError, Wanted};

    /// The words of a refusal are found by names alone, whatever the signatures are.
    #[test]
    fn certificates_are_followed_by_their_names_as_openssl_follows_them() -> Result<(), TestError> {
        let root = Made::self_signed(Wanted::authority("Root"))?;
        let old_root = Made::self_signed(Wanted {
            version_1: true,
            ..Wanted::authority("Root")
        })?;
        let between = root.sign(Wanted::authority("Between"))?;
        let own = between.sign(Wanted::default())?;
        let itself = Made::self_signed(Wanted::default())?;
        // Two that name each other as issuer: each is followed once.
        let above_the_root = Made::self_signed(Wanted::authority("Between"))?;
        let round = above_the_root.sign(Wanted::authority("Root"))?;
        let garbage = CertificateDer::from(vec![0x30, 0x05, 0x01]);
        // A length no machine word holds.
        let overflowing = CertificateDer::from([vec![0x30, 0x89], vec![0xff; 9]].concat());
        let der = |made: &Made| Ok::<_, TestError>(CertificateDer::from(made.der()?));
        for (own, others, expected) in [
            (&itself, vec![], ChainProblem::SELF_SIGNED),
            (&own, vec![], ChainProblem::FIRST_UNVERIFIED),
            (&own, vec![garbage.clone()], ChainProblem::FIRST_UNVERIFIED),
            (&own, vec![der(&between)?], ChainProblem::ISSUER_UNKNOWN),
            (
                &own,
                vec![garbage, overflowing, der(&old_root)?, der(&between)?],
                ChainProblem::SELF_SIGNED_IN_CHAIN,
            ),
            (
                &own,
                vec![der(&between)?, der(&round)?],
                ChainProblem::ISSUER_UNKNOWN,
            ),
        ] {
            let own = own.der()?;
            let own = Certificate::read(&own).ok_or("it cannot be read")?;
            assert_eq!(untrusted(&own, &others), expected);
        }
        Ok(())
    }
}

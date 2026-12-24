//! What a certificate says: its dates, its names, what it may be used for. webpki reads all of it
//! but the Common Name, and tells nothing of it, nor reads a certificate of X.509 version 1.

use crate::error::ChainProblem;
use ou_connect::{AltName, CertificateNames};
use rustls::pki_types::{SignatureVerificationAlgorithm, SubjectPublicKeyInfoDer, UnixTime};
use x509_parser::asn1_rs::Any;
use x509_parser::extensions::{GeneralName, KeyUsage, ParsedExtension};
use x509_parser::prelude::{FromDer, X509Certificate, X509Version};

/// How signatures are checked, by algorithm.
type Algorithms<'a> = &'a [&'a dyn SignatureVerificationAlgorithm];

#[derive(Debug)]
pub(crate) struct Certificate<'a>(X509Certificate<'a>);

impl<'a> Certificate<'a> {
    /// The certificate `der` holds. `None` where that is none, or more.
    pub(crate) fn read(der: &'a [u8]) -> Option<Self> {
        let (rest, certificate) = X509Certificate::from_der(der).ok()?;
        rest.is_empty().then_some(Self(certificate))
    }

    /// Whether its issuer has the name of `other`.
    pub(crate) fn names_as_issuer(&self, other: &Self) -> bool {
        self.0.issuer().as_raw() == other.0.subject().as_raw()
    }

    /// The names it gives its server.
    pub(crate) fn names(&self) -> CertificateNames {
        /// The tag of a DNS name.
        const DNS_NAME: u32 = 2;
        let common = self.0.subject().iter_common_name();
        let mut names = CertificateNames {
            common: common
                .filter_map(|name| name.as_str().ok().map(str::to_string))
                .collect(),
            ..CertificateNames::default()
        };
        let given = match self.0.subject_alternative_name() {
            Ok(None) => return names,
            Ok(Some(given)) => given.value.general_names.as_slice(),
            // What cannot be read is held to give a name, and not this host's.
            Err(_) => {
                names.has_dns = true;
                return names;
            }
        };
        for name in given {
            names.has_dns |= match name {
                GeneralName::DNSName(_) => true,
                // One that is no text.
                GeneralName::Invalid(tag, _) => tag.0 == DNS_NAME,
                _ => false,
            };
            names.alternative.push(match name {
                GeneralName::DNSName(name) => AltName::Dns((*name).to_string()),
                GeneralName::IPAddress(bytes) => AltName::of_address(bytes),
                GeneralName::URI(uri) => AltName::of_text("URI", uri),
                GeneralName::RFC822Name(address) => AltName::of_text("email", address),
                GeneralName::DirectoryName(name) => AltName::Other(format!("DirName:{name}")),
                _ => AltName::unknown(),
            });
        }
        names
    }

    /// What is wrong with its dates at `now`.
    pub(crate) fn problem_of_time(&self, now: UnixTime) -> Option<ChainProblem> {
        let now = i64::try_from(now.as_secs()).unwrap_or(i64::MAX);
        let validity = self.0.validity();
        if now < validity.not_before.timestamp() {
            return Some(ChainProblem::NOT_YET_VALID);
        }
        (now > validity.not_after.timestamp()).then_some(ChainProblem::EXPIRED)
    }

    /// Whether a server may use it, by what it says it is for.
    pub(crate) fn is_a_servers(&self) -> bool {
        self.is_for_servers()
            && self.may_be_used(|usage| {
                usage.digital_signature() || usage.key_encipherment() || usage.key_agreement()
            })
    }

    /// Why it is no server's certificate, if it says so.
    pub(crate) fn problem_as_a_servers(&self) -> Option<ChainProblem> {
        match self.is_a_servers() {
            true => self.demands_more().then_some(ChainProblem::UNKNOWN_DEMAND),
            false => Some(ChainProblem::INVALID_PURPOSE),
        }
    }

    /// Why nothing it signed is to be trusted at `now`, if so: it is no authority's, or not any
    /// more, or may not have `between` other authorities between it and a server.
    pub(crate) fn problem_as_an_authority(
        &self,
        between: usize,
        now: UnixTime,
    ) -> Option<ChainProblem> {
        let constraints = self.0.basic_constraints();
        let is_authority = match &constraints {
            Ok(Some(constraints)) => constraints.value.ca,
            // OpenSSL takes one of version 1 that signs itself, and one that says it may sign.
            Ok(None) => {
                self.0.version() == X509Version::V1 && self.names_as_issuer(self)
                    || matches!(self.0.key_usage(), Ok(Some(_)))
            }
            Err(_) => false,
        };
        let may_sign = is_authority && self.may_be_used(KeyUsage::key_cert_sign);
        let longest = constraints.ok().flatten();
        let longest = longest.and_then(|constraints| constraints.value.path_len_constraint);
        let is_too_far = longest
            .and_then(|longest| usize::try_from(longest).ok())
            .is_some_and(|longest| between > longest);
        let problem = self.problem_of_time(now).or_else(|| {
            if !may_sign || !self.is_for_servers() {
                Some(ChainProblem::INVALID_PURPOSE)
            } else if is_too_far {
                Some(ChainProblem::PATH_TOO_LONG)
            } else {
                self.demands_more().then_some(ChainProblem::UNKNOWN_DEMAND)
            }
        });
        problem.map(ChainProblem::of_ca)
    }

    /// Whether it names what an authority may sign for (`nameConstraints`).
    pub(crate) fn limits_names(&self) -> bool {
        !matches!(self.0.name_constraints(), Ok(None))
    }

    /// Whether its uses, where it lists them (`extendedKeyUsage`), include a server's.
    fn is_for_servers(&self) -> bool {
        match self.0.extended_key_usage() {
            Ok(usage) => usage.is_none_or(|usage| usage.value.server_auth),
            Err(_) => false,
        }
    }

    /// Whether its key, where it says what for (`keyUsage`), may be used as `so`.
    fn may_be_used(&self, so: impl Fn(&KeyUsage) -> bool) -> bool {
        match self.0.key_usage() {
            Ok(usage) => usage.is_none_or(|usage| so(usage.value)),
            Err(_) => false,
        }
    }

    /// Whether it holds something that has to be understood and is not here.
    fn demands_more(&self) -> bool {
        self.0.extensions().iter().any(|extension| {
            let is_understood = matches!(
                extension.parsed_extension(),
                ParsedExtension::BasicConstraints(_)
                    | ParsedExtension::KeyUsage(_)
                    | ParsedExtension::ExtendedKeyUsage(_)
                    | ParsedExtension::SubjectAlternativeName(_)
                    | ParsedExtension::NameConstraints(_)
                    | ParsedExtension::CertificatePolicies(_)
                    | ParsedExtension::CRLDistributionPoints(_)
            );
            extension.critical && !is_understood
        })
    }

    /// Its key, as TLS gives one that has no certificate (RFC 7250).
    pub(crate) fn key(&self) -> SubjectPublicKeyInfoDer<'a> {
        self.0.tbs_certificate.subject_pki.raw.into()
    }

    /// Whether `signature` is one of `message` with its key by one of `algorithms`.
    pub(crate) fn signs(
        &self,
        message: &[u8],
        signature: &[u8],
        algorithms: Algorithms<'_>,
    ) -> bool {
        let key = self.0.public_key();
        let Some(kind) = first_of(key.raw) else {
            return false;
        };
        algorithms
            .iter()
            .filter(|algorithm| algorithm.public_key_alg_id().as_ref() == kind)
            .any(|algorithm| {
                let key = key.subject_public_key.as_ref();
                (algorithm.verify_signature(key, message, signature)).is_ok()
            })
    }

    /// Whether `other` signed it, with one of `algorithms`.
    pub(crate) fn is_signed_by(&self, other: &Self, algorithms: Algorithms<'_>) -> bool {
        let Some(by) = signature_algorithm(self.0.as_raw()) else {
            return false;
        };
        let by_it: Vec<_> = (algorithms.iter().copied())
            .filter(|algorithm| algorithm.signature_alg_id().as_ref() == by)
            .collect();
        self.0.signature_algorithm == self.0.tbs_certificate.signature
            && other.signs(
                self.0.tbs_certificate.as_ref(),
                self.0.signature_value.as_ref(),
                &by_it,
            )
    }
}

/// What the first element in the list `der` holds.
fn first_of(der: &[u8]) -> Option<&[u8]> {
    let (_, list) = Any::from_der(der).ok()?;
    let (_, first) = Any::from_der(list.data).ok()?;
    Some(first.data)
}

/// What the certificate `der` says of how it is signed: its second element.
fn signature_algorithm(der: &[u8]) -> Option<&[u8]> {
    let (_, certificate) = Any::from_der(der).ok()?;
    let (after, _) = Any::from_der(certificate.data).ok()?;
    let (_, algorithm) = Any::from_der(after).ok()?;
    Some(algorithm.data)
}

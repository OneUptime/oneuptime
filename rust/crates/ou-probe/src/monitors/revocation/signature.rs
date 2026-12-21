//! Checking that an issuer signed what answers for it (`Signature.ts`).

use super::certificate::PublicKey;
use super::der::{self, tag, DerParseError, Element};
use aws_lc_rs::digest;
use aws_lc_rs::signature::{self, UnparsedPublicKey, VerificationAlgorithm};
use thiserror::Error;

/// Object identifiers the revocation check reads (RFC 5280, RFC 6960).
pub(super) mod oid {
    pub(crate) const AUTHORITY_INFO_ACCESS: &str = "1.3.6.1.5.5.7.1.1";
    pub(crate) const ACCESS_METHOD_OCSP: &str = "1.3.6.1.5.5.7.48.1";
    pub(crate) const OCSP_BASIC_RESPONSE: &str = "1.3.6.1.5.5.7.48.1.1";
    pub(crate) const OCSP_SIGNING: &str = "1.3.6.1.5.5.7.3.9";
    pub(crate) const CRL_NUMBER: &str = "2.5.29.20";
    pub(crate) const CRL_REASON: &str = "2.5.29.21";
    pub(crate) const INVALIDITY_DATE: &str = "2.5.29.24";
    pub(crate) const DELTA_CRL_INDICATOR: &str = "2.5.29.27";
    pub(crate) const ISSUING_DISTRIBUTION_POINT: &str = "2.5.29.28";
    pub(crate) const CRL_DISTRIBUTION_POINTS: &str = "2.5.29.31";
    pub(crate) const AUTHORITY_KEY_IDENTIFIER: &str = "2.5.29.35";
    pub(crate) const EXTENDED_KEY_USAGE: &str = "2.5.29.37";
    pub(crate) const FRESHEST_CRL: &str = "2.5.29.46";
    pub(crate) const RSA_ENCRYPTION: &str = "1.2.840.113549.1.1.1";
    pub(crate) const EC_PUBLIC_KEY: &str = "1.2.840.10045.2.1";
    pub(crate) const ED25519: &str = "1.3.101.112";
}

/// A signature by an algorithm that gives no answer rather than a wrong one.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("signed with an algorithm the probe does not support ({0})")]
pub(super) struct UnsupportedSignatureAlgorithm(pub(super) String);

/// The OID of an AlgorithmIdentifier: `SEQUENCE { algorithm, parameters }`.
pub(super) fn algorithm_oid(algorithm: Element<'_>) -> Result<String, DerParseError> {
    algorithm
        .expect(tag::SEQUENCE, "Algorithm identifier")?
        .children()?
        .first()
        .ok_or_else(|| DerParseError::new("Algorithm identifier is empty."))?
        .object_identifier()
}

/// The AlgorithmIdentifier at `index` of a list, as its OID.
pub(super) fn algorithm_oid_at(
    elements: &[Element<'_>],
    index: usize,
) -> Result<String, DerParseError> {
    algorithm_oid(der::at(elements, index, "Algorithm identifier")?)
}

/// The digest an OCSP CertID may be hashed with, by its OID (`DIGEST_BY_HASH_OID`).
pub(super) fn digest_of(hash_oid: &str) -> Option<&'static digest::Algorithm> {
    match hash_oid {
        "1.3.14.3.2.26" => Some(&digest::SHA1_FOR_LEGACY_USE_ONLY),
        "2.16.840.1.101.3.4.2.1" => Some(&digest::SHA256),
        "2.16.840.1.101.3.4.2.2" => Some(&digest::SHA384),
        "2.16.840.1.101.3.4.2.3" => Some(&digest::SHA512),
        _ => None,
    }
}

pub(super) fn hash(algorithm: &'static digest::Algorithm, data: &[u8]) -> digest::Digest {
    digest::digest(algorithm, data)
}

/// What an issuer signs OCSP responses and CRLs with (`DIGEST_BY_SIGNATURE_OID`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    /// RSASSA-PKCS1-v1_5, by the size of its SHA digest.
    Rsa(u16),
    /// ECDSA, by the size of its SHA digest.
    Ecdsa(u16),
    Ed25519,
}

/// The scheme a signature algorithm names. RSASSA-PSS is left out, as it was in Node: its
/// parameters would need parsing, and no public certificate authority signs revocation data
/// with it.
fn scheme_of(signature_algorithm_oid: &str) -> Option<Scheme> {
    Some(match signature_algorithm_oid {
        "1.2.840.113549.1.1.5" => Scheme::Rsa(1),
        "1.2.840.113549.1.1.11" => Scheme::Rsa(256),
        "1.2.840.113549.1.1.12" => Scheme::Rsa(384),
        "1.2.840.113549.1.1.13" => Scheme::Rsa(512),
        "1.2.840.10045.4.1" => Scheme::Ecdsa(1),
        "1.2.840.10045.4.3.1" => Scheme::Ecdsa(224),
        "1.2.840.10045.4.3.2" => Scheme::Ecdsa(256),
        "1.2.840.10045.4.3.3" => Scheme::Ecdsa(384),
        "1.2.840.10045.4.3.4" => Scheme::Ecdsa(512),
        oid::ED25519 => Scheme::Ed25519,
        _ => return None,
    })
}

/// The curves an issuer's key may be on.
const P256: &str = "1.2.840.10045.3.1.7";
const P384: &str = "1.3.132.0.34";
const P521: &str = "1.3.132.0.35";

/// How to check a signature by `scheme` with `key`: `None` when the key is of another kind,
/// and the signature is so not its own.
///
/// The SHA-224 and SHA-1 combinations left out are the ones AWS-LC does not offer. Ed448 and
/// RSA with SHA-224, which Node's OpenSSL checked too, are not offered either: no public
/// certificate authority uses them.
fn verification_of(
    scheme: Scheme,
    key: &PublicKey,
) -> Option<Result<&'static dyn VerificationAlgorithm, ()>> {
    let curve = key.curve.as_deref();
    match (scheme, key.algorithm.as_str()) {
        (Scheme::Rsa(sha), oid::RSA_ENCRYPTION) => Some(match sha {
            1 => Ok(&signature::RSA_PKCS1_1024_8192_SHA1_FOR_LEGACY_USE_ONLY),
            256 => Ok(&signature::RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY),
            384 => Ok(&signature::RSA_PKCS1_2048_8192_SHA384),
            512 => Ok(&signature::RSA_PKCS1_1024_8192_SHA512_FOR_LEGACY_USE_ONLY),
            _ => Err(()),
        }),
        (Scheme::Ecdsa(sha), oid::EC_PUBLIC_KEY) => Some(match (curve, sha) {
            (Some(P256), 1) => Ok(&signature::ECDSA_P256_SHA1_ASN1),
            (Some(P256), 256) => Ok(&signature::ECDSA_P256_SHA256_ASN1),
            (Some(P256), 384) => Ok(&signature::ECDSA_P256_SHA384_ASN1),
            (Some(P256), 512) => Ok(&signature::ECDSA_P256_SHA512_ASN1),
            (Some(P384), 256) => Ok(&signature::ECDSA_P384_SHA256_ASN1),
            (Some(P384), 384) => Ok(&signature::ECDSA_P384_SHA384_ASN1),
            (Some(P384), 512) => Ok(&signature::ECDSA_P384_SHA512_ASN1),
            (Some(P521), 1) => Ok(&signature::ECDSA_P521_SHA1_ASN1),
            (Some(P521), 224) => Ok(&signature::ECDSA_P521_SHA224_ASN1),
            (Some(P521), 256) => Ok(&signature::ECDSA_P521_SHA256_ASN1),
            (Some(P521), 384) => Ok(&signature::ECDSA_P521_SHA384_ASN1),
            (Some(P521), 512) => Ok(&signature::ECDSA_P521_SHA512_ASN1),
            _ => Err(()),
        }),
        (Scheme::Ed25519, oid::ED25519) => Some(Ok(&signature::ED25519)),
        _ => None,
    }
}

/// Whether `signature` is `key`'s over `signed`, by the algorithm `signature_algorithm_oid`
/// names. Fails only for an algorithm that is not supported: a bad signature, or a key of
/// another kind than the algorithm's, is simply not the key's.
pub(super) fn is_signed_by(
    key: &PublicKey,
    signature_algorithm_oid: &str,
    signed: &[u8],
    signature: &[u8],
) -> Result<bool, UnsupportedSignatureAlgorithm> {
    let unsupported = || UnsupportedSignatureAlgorithm(signature_algorithm_oid.to_string());
    let scheme = scheme_of(signature_algorithm_oid).ok_or_else(unsupported)?;
    match verification_of(scheme, key) {
        None => Ok(false),
        Some(Err(())) => Err(unsupported()),
        Some(Ok(algorithm)) => Ok(UnparsedPublicKey::new(algorithm, &key.bits)
            .verify(signed, signature)
            .is_ok()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_and_verification_tables_cover_all_supported_and_unsupported_arms() {
        let oids = [
            "1.2.840.113549.1.1.5",
            "1.2.840.113549.1.1.11",
            "1.2.840.113549.1.1.12",
            "1.2.840.113549.1.1.13",
            "1.2.840.10045.4.1",
            "1.2.840.10045.4.3.1",
            "1.2.840.10045.4.3.2",
            "1.2.840.10045.4.3.3",
            "1.2.840.10045.4.3.4",
            oid::ED25519,
        ];
        let keys = [
            PublicKey::for_test(oid::RSA_ENCRYPTION, None, vec![0u8; 32]),
            PublicKey::for_test(oid::EC_PUBLIC_KEY, Some(P256), vec![0u8; 32]),
            PublicKey::for_test(oid::EC_PUBLIC_KEY, Some(P384), vec![0u8; 32]),
            PublicKey::for_test(oid::EC_PUBLIC_KEY, Some(P521), vec![0u8; 32]),
            PublicKey::for_test(oid::ED25519, None, vec![0u8; 32]),
        ];

        for key in &keys {
            for sig_oid in oids {
                let _ = is_signed_by(key, sig_oid, b"msg", b"sig");
            }
            assert!(is_signed_by(key, "1.2.3.4.5.999", b"msg", b"sig").is_err());
        }
        let unknown_curve_key =
            PublicKey::for_test(oid::EC_PUBLIC_KEY, Some("1.2.3.4"), vec![0u8; 32]);
        assert!(is_signed_by(&unknown_curve_key, "1.2.840.10045.4.3.2", b"m", b"s").is_err());
    }
}

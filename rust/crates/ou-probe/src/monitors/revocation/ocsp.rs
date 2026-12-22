//! OCSP (RFC 6960, `Ocsp.ts`): asking the issuer whether one certificate is revoked, and
//! checking that the answer really is the issuer's.
//!
//! An OCSP response travels over plain HTTP, or is handed over by the very server whose
//! certificate is in question (stapling), so it is believed only when it is signed by the
//! issuer itself or by a responder certificate the issuer signed for that purpose
//! (id-kp-OCSPSigning), when it names this exact certificate, and when it is current. Anything
//! else is no answer at all, never "revoked".

use super::answer::{reason_name, why_not_current, RevocationAnswer};
use super::certificate::{CertificateInfo, Issuer};
use super::der::{self, tag, DerParseError, Element};
use super::signature::{self, oid, UnsupportedSignatureAlgorithm};
use aws_lc_rs::digest;
use chrono::{DateTime, Utc};

/// The AlgorithmIdentifier of SHA-1, the CertID hash every responder accepts (RFC 5019).
const SHA1_ALGORITHM_IDENTIFIER: [u8; 11] = [
    0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00,
];

/// An `OCSPResponseStatus`, in words.
fn status_name(status: u32) -> String {
    match status {
        1 => "malformed request",
        2 => "internal error",
        3 => "try later",
        5 => "signature required",
        6 => "unauthorized",
        other => return format!("status {other}"),
    }
    .to_string()
}

/// The request that asks an OCSP responder about `certificate`:
///
/// ```text
/// OCSPRequest ::= SEQUENCE { tbsRequest TBSRequest }
/// TBSRequest  ::= SEQUENCE { requestList SEQUENCE OF Request }
/// Request     ::= SEQUENCE { reqCert CertID }
/// CertID      ::= SEQUENCE { hashAlgorithm, issuerNameHash, issuerKeyHash, serialNumber }
/// ```
///
/// No nonce: responders behind a CDN ignore it, and leaving it out lets them answer from
/// cache. Freshness comes from thisUpdate / nextUpdate instead.
pub(super) fn build_request(certificate: &CertificateInfo, issuer: &Issuer) -> Vec<u8> {
    let sha1 = |data: &[u8]| {
        der::encode(
            tag::OCTET_STRING,
            signature::hash(&digest::SHA1_FOR_LEGACY_USE_ONLY, data).as_ref(),
        )
    };
    let cert_id = der::encode_sequence(&[
        &SHA1_ALGORITHM_IDENTIFIER,
        &sha1(&certificate.issuer_name_der),
        &sha1(&issuer.key.bits),
        &certificate.serial_number_der,
    ]);
    let request = der::encode_sequence(&[&cert_id]);
    let request_list = der::encode_sequence(&[&request]);
    let tbs_request = der::encode_sequence(&[&request_list]);
    der::encode_sequence(&[&tbs_request])
}

/// What an OCSP response says about `certificate`, now, if it is its issuer's answer.
pub(super) fn verify_response(
    response: &[u8],
    certificate: &CertificateInfo,
    issuer: &Issuer,
    now: DateTime<Utc>,
) -> RevocationAnswer {
    read_response(response, certificate, issuer, now)
        .unwrap_or_else(|error| RevocationAnswer::none(format!("could not be read ({error})")))
}

fn read_response(
    response: &[u8],
    certificate: &CertificateInfo,
    issuer: &Issuer,
    now: DateTime<Utc>,
) -> Result<RevocationAnswer, DerParseError> {
    // OCSPResponse ::= SEQUENCE {
    //   responseStatus ENUMERATED,
    //   responseBytes [0] EXPLICIT SEQUENCE { responseType OID, response OCTET STRING } OPTIONAL }
    let parts = der::parse(response)?
        .expect(tag::SEQUENCE, "OCSP response")?
        .children()?;
    let status = der::at(&parts, 0, "OCSP response status")?.small_number(tag::ENUMERATED)?;
    if status != 0 {
        return Ok(RevocationAnswer::none(format!(
            "answered \"{}\"",
            status_name(status)
        )));
    }
    let Some(wrapper) = parts.get(1).filter(|part| part.is_context(0)) else {
        return Ok(RevocationAnswer::none("answered without a response"));
    };
    let response_bytes = der::expect_at(
        &wrapper.children()?,
        0,
        tag::SEQUENCE,
        "OCSP response bytes",
    )?
    .children()?;
    if der::at(&response_bytes, 0, "OCSP response type")?.object_identifier()?
        != oid::OCSP_BASIC_RESPONSE
    {
        return Ok(RevocationAnswer::none(
            "answered with a response type the probe does not read",
        ));
    }

    // BasicOCSPResponse ::= SEQUENCE {
    //   tbsResponseData ResponseData,
    //   signatureAlgorithm AlgorithmIdentifier,
    //   signature BIT STRING,
    //   certs [0] EXPLICIT SEQUENCE OF Certificate OPTIONAL }
    let basic = der::expect_at(&response_bytes, 1, tag::OCTET_STRING, "OCSP basic response")?;
    let basic = der::parse(basic.value)?
        .expect(tag::SEQUENCE, "OCSP basic response")?
        .children()?;
    let data = der::expect_at(&basic, 0, tag::SEQUENCE, "OCSP response data")?;
    let signature_algorithm = signature::algorithm_oid_at(&basic, 1)?;
    let signature = der::expect_at(&basic, 2, tag::BIT_STRING, "OCSP signature")?.bit_string()?;
    let included = match basic.get(3).filter(|part| part.is_context(0)) {
        Some(wrapper) => der::expect_at(
            &wrapper.children()?,
            0,
            tag::SEQUENCE,
            "OCSP response certificates",
        )?
        .children()?,
        None => Vec::new(),
    };
    match is_authorized_signature(
        &signature_algorithm,
        data.encoded,
        signature,
        issuer,
        certificate,
        &included,
        now,
    ) {
        Ok(true) => {}
        Ok(false) => {
            return Ok(RevocationAnswer::none(
                "is not signed by the certificate's issuer or by a responder the issuer \
                 authorized",
            ))
        }
        Err(unsupported) => return Ok(RevocationAnswer::none(format!("is {unsupported}"))),
    }

    // ResponseData ::= SEQUENCE {
    //   version [0] EXPLICIT Version DEFAULT v1,
    //   responderID ResponderID,
    //   producedAt GeneralizedTime,
    //   responses SEQUENCE OF SingleResponse,
    //   responseExtensions [1] EXPLICIT Extensions OPTIONAL }
    let data = data.children()?;
    let mut responses_at = 2;
    if let Some(version) = data.first().filter(|first| first.is_context(0)) {
        let version =
            der::at(&version.children()?, 0, "OCSP version")?.small_number(tag::INTEGER)?;
        if version != 0 {
            return Ok(RevocationAnswer::none(format!(
                "answered with OCSP version {}, which the probe does not read",
                u64::from(version) + 1
            )));
        }
        responses_at += 1;
    }
    // The responderID is passed over: the signature says who signed.
    let responses = der::expect_at(&data, responses_at, tag::SEQUENCE, "OCSP responses")?;
    for single in responses.children()? {
        if let Some(answer) = read_single_response(&single, certificate, issuer, now)? {
            return Ok(answer);
        }
    }
    Ok(RevocationAnswer::none(
        "does not mention the certificate that was asked about",
    ))
}

/// ```text
/// SingleResponse ::= SEQUENCE {
///   certID CertID,
///   certStatus CHOICE { good [0] NULL, revoked [1] RevokedInfo, unknown [2] NULL },
///   thisUpdate GeneralizedTime,
///   nextUpdate [0] EXPLICIT GeneralizedTime OPTIONAL,
///   singleExtensions [1] EXPLICIT Extensions OPTIONAL }
/// ```
///
/// `None` when it is about some other certificate.
fn read_single_response(
    single: &Element<'_>,
    certificate: &CertificateInfo,
    issuer: &Issuer,
    now: DateTime<Utc>,
) -> Result<Option<RevocationAnswer>, DerParseError> {
    let parts = single.children()?;
    if !is_same_cert_id(
        &der::expect_at(&parts, 0, tag::SEQUENCE, "OCSP CertID")?,
        certificate,
        issuer,
    )? {
        return Ok(None);
    }
    let status = der::at(&parts, 1, "OCSP certificate status")?;
    let this_update = der::at(&parts, 2, "OCSP this update")?.time()?;
    let next_update = match parts.get(3).filter(|part| part.is_context(0)) {
        Some(wrapper) => Some(der::at(&wrapper.children()?, 0, "OCSP next update")?.time()?),
        None => None,
    };
    if let Some(problem) = why_not_current(this_update, next_update, now) {
        return Ok(Some(RevocationAnswer::NoAnswer(problem)));
    }
    if status.is_context(0) {
        return Ok(Some(RevocationAnswer::NotRevoked { next_update }));
    }
    if status.is_context(1) && status.is_constructed() {
        // RevokedInfo ::= SEQUENCE {
        //   revocationTime GeneralizedTime,
        //   revocationReason [0] EXPLICIT CRLReason OPTIONAL }
        let info = status.children()?;
        let revoked_at = der::at(&info, 0, "OCSP revocation time")?.time()?;
        let reason = match info.get(1).filter(|part| part.is_context(0)) {
            Some(wrapper) => Some(
                der::at(&wrapper.children()?, 0, "OCSP revocation reason")?
                    .small_number(tag::ENUMERATED)?,
            ),
            None => None,
        };
        return Ok(Some(RevocationAnswer::Revoked {
            revoked_at,
            reason: reason.map(reason_name),
            next_update,
        }));
    }
    if status.is_context(2) {
        return Ok(Some(RevocationAnswer::none(
            "does not know the certificate (status unknown)",
        )));
    }
    Err(DerParseError::new("Unrecognised OCSP certificate status."))
}

/// Whether a CertID names this certificate. The responder may hash with another algorithm
/// than the request did, so the hashes are computed again with whatever it used.
fn is_same_cert_id(
    cert_id: &Element<'_>,
    certificate: &CertificateInfo,
    issuer: &Issuer,
) -> Result<bool, DerParseError> {
    let parts = cert_id.children()?;
    let Some(digest) = signature::digest_of(&signature::algorithm_oid_at(&parts, 0)?) else {
        return Ok(false);
    };
    let serial_number =
        der::expect_at(&parts, 3, tag::INTEGER, "OCSP CertID serial number")?.integer()?;
    if serial_number != certificate.serial_number {
        return Ok(false);
    }
    let name_hash = der::expect_at(&parts, 1, tag::OCTET_STRING, "OCSP issuerNameHash")?.value;
    let key_hash = der::expect_at(&parts, 2, tag::OCTET_STRING, "OCSP issuerKeyHash")?.value;
    Ok(
        name_hash == signature::hash(digest, &certificate.issuer_name_der).as_ref()
            && key_hash == signature::hash(digest, &issuer.key.bits).as_ref(),
    )
}

/// RFC 6960 section 4.2.2.2: the response must be signed by the issuer, or by a responder
/// certificate that the issuer signed, that carries id-kp-OCSPSigning, and that is valid now.
fn is_authorized_signature(
    signature_algorithm: &str,
    signed: &[u8],
    signature: &[u8],
    issuer: &Issuer,
    certificate: &CertificateInfo,
    included: &[Element<'_>],
    now: DateTime<Utc>,
) -> Result<bool, UnsupportedSignatureAlgorithm> {
    let by_issuer = signature::is_signed_by(&issuer.key, signature_algorithm, signed, signature);
    if by_issuer == Ok(true) {
        return Ok(true);
    }
    for responder in included {
        // One that cannot be read is passed over.
        let Ok(responder) = CertificateInfo::parse(responder.encoded) else {
            continue;
        };
        let may_answer = responder
            .extended_key_usages
            .iter()
            .any(|usage| usage == oid::OCSP_SIGNING)
            && responder.issuer_name_der == certificate.issuer_name_der
            && responder.not_before <= now
            && responder.not_after >= now
            && responder.is_signed_by(&issuer.key);
        if may_answer
            && signature::is_signed_by(
                &responder.public_key,
                signature_algorithm,
                signed,
                signature,
            )?
        {
            return Ok(true);
        }
    }
    by_issuer
}

//! What a website's certificate is.

use super::*;
use crate::criteria::words::numbers::hundredths;
use crate::criteria::{
    certificate_of, date_at, describe_revocation, invalid_certificate_reason,
    is_revoked_certificate, is_valid_certificate, truthy, NotJudged,
};

pub(super) fn observed(judged: Judged<'_>) -> EvaluationText {
    const HOUR: i64 = 60 * 60 * 1_000;
    let ssl = certificate_of(judged.response);
    let expires_at = ssl.and_then(|ssl| date_at(ssl.get("expiresAt")));
    let left = |unit: i64, name: &str| match expires_at {
        Some(at) => {
            let left = (at - judged.now).num_milliseconds() / unit;
            let at = SentenceValue::time(at).english();
            let left = hundredths(left as f64);
            format!("SSL certificate expires at {at} ({left} {name} remaining).").into()
        }
        None => "SSL certificate expiration time was unavailable.".into(),
    };
    match judged.check_on() {
        check_on::EXPIRES_IN_HOURS => left(HOUR, "hours"),
        check_on::EXPIRES_IN_DAYS => left(24 * HOUR, "days"),
        check_on::IS_EXPIRED_CERTIFICATE => match expires_at {
            Some(at) if at < judged.now => "SSL certificate is expired.",
            Some(_) => "SSL certificate is not expired.",
            None => "SSL certificate expiration time was unavailable.",
        }
        .into(),
        check_on::IS_SELF_SIGNED_CERTIFICATE => match ssl.and_then(|ssl| ssl.get("isSelfSigned")) {
            Some(is_self_signed) if truthy(Some(is_self_signed)) => {
                "SSL certificate is self signed."
            }
            Some(_) => "SSL certificate is not self signed.",
            None => "SSL certificate self-signed status was unavailable.",
        }
        .into(),
        check_on::IS_REVOKED_CERTIFICATE => revocation(ssl),
        check_on::SUPPORTS_POST_QUANTUM_KEY_EXCHANGE => post_quantum(ssl),
        _ => validity(judged),
    }
}

/// Why it is not valid, in the words that a criteria on it gives.
fn validity(judged: Judged<'_>) -> EvaluationText {
    let is_online = truthy(judged.response.get("isOnline"));
    if is_online && certificate_of(judged.response).is_none() {
        return "SSL certificate details were unavailable.".into();
    }
    if is_valid_certificate(judged.response, judged.now) {
        return "SSL certificate is valid.".into();
    }
    match invalid_certificate_reason(judged.response, judged.now) {
        Ok(reason) => reason.into(),
        Err(NotJudged(reason)) => reason.into(),
    }
}

/// Without a status the issuer was not asked: the certificate failed for another reason, or the
/// probe does not ask.
fn revocation(ssl: Option<&Value>) -> EvaluationText {
    let text = |field: &str| ssl.and_then(|ssl| ssl.get(field)?.as_str());
    match (ssl, text("revocationStatus")) {
        (Some(ssl), _) if is_revoked_certificate(ssl) => {
            format!("SSL certificate {}.", describe_revocation(ssl)).into()
        }
        (_, Some("NotRevoked" | "Not Revoked")) => "SSL certificate is not revoked.".into(),
        (_, Some("Unknown")) => match text("revocationCheckError").map(str::trim) {
            Some(problem) if !problem.is_empty() => {
                format!("SSL certificate revocation status could not be checked: {problem}").into()
            }
            _ => "SSL certificate revocation status could not be checked.".into(),
        },
        _ => "SSL certificate revocation status was unavailable.".into(),
    }
}

fn post_quantum(ssl: Option<&Value>) -> EvaluationText {
    let field = |field: &str| ssl.and_then(|ssl| ssl.get(field));
    let group = field("postQuantumKeyExchangeGroup").and_then(Value::as_str);
    match (
        field("supportsPostQuantumKeyExchange").and_then(Value::as_bool),
        group,
    ) {
        (Some(true), Some(group)) if !group.is_empty() => {
            format!("Endpoint supports post-quantum hybrid TLS key exchange ({group}).").into()
        }
        (Some(true), _) => "Endpoint supports post-quantum hybrid TLS key exchange.".into(),
        (Some(false), _) => "Endpoint does not support post-quantum hybrid TLS key exchange \
                             (classical key exchange only)."
            .into(),
        (None, _) => "Post-quantum TLS key exchange support could not be checked.".into(),
    }
}

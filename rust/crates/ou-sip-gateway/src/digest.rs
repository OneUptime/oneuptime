//! RFC 2617 (MD5) and RFC 7616 (SHA-256) Digest authentication of SIP
//! requests (`SipDigestAuth.ts`).

use md5::{Digest as _, Md5};
use rand::RngCore;
use sha2::Sha256;

use ou_config::js::is_whitespace;

use crate::GatewayError;

/// The hash a challenge names: SHA-256 for `SHA-256` or `SHA256` (any case),
/// MD5 for anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigestAlgorithm {
    Md5,
    Sha256,
}

impl DigestAlgorithm {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha256 => "SHA-256",
        }
    }

    fn hash_hex(self, input: &str) -> String {
        match self {
            Self::Md5 => hex::encode(Md5::digest(input.as_bytes())),
            Self::Sha256 => hex::encode(Sha256::digest(input.as_bytes())),
        }
    }
}

/// A `WWW-Authenticate` or `Proxy-Authenticate` Digest challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SipDigestChallenge {
    pub realm: String,
    pub nonce: String,
    pub qop: Option<String>,
    pub opaque: Option<String>,
    pub algorithm: DigestAlgorithm,
}

fn is_param_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'
}

/// The `name=value` pairs of a challenge, as
/// `/([a-zA-Z0-9_-]+)\s*=\s*(?:"([^"]*)"|([^,\s]*))/g` finds them: a quoted
/// value runs to its closing quote; one without a closing quote, or unquoted,
/// runs to the next comma or white space.
fn challenge_params(text: &str) -> Vec<(String, String)> {
    let mut params = Vec::new();
    let mut index = 0;
    while index < text.len() {
        let rest = &text[index..];
        let Some(first) = rest.chars().next() else {
            break;
        };
        if !is_param_name_char(first) {
            index += first.len_utf8();
            continue;
        }
        let name_end = rest
            .find(|ch: char| !is_param_name_char(ch))
            .unwrap_or(rest.len());
        let name = &rest[..name_end];
        let after_name = rest[name_end..].trim_start_matches(is_whitespace);
        let Some(after_equals) = after_name.strip_prefix('=') else {
            // No start inside the name does better: each ends where it ends.
            index += name_end;
            continue;
        };
        let value_text = after_equals.trim_start_matches(is_whitespace);
        let (value, consumed) = match value_text
            .strip_prefix('"')
            .and_then(|quoted| quoted.find('"').map(|end| (quoted, end)))
        {
            Some((quoted, end)) => (quoted[..end].to_string(), end + 2),
            None => {
                let end = value_text
                    .find(|ch: char| ch == ',' || is_whitespace(ch))
                    .unwrap_or(value_text.len());
                (value_text[..end].to_string(), end)
            }
        };
        params.push((name.to_lowercase(), value));
        index = text.len() - value_text.len() + consumed;
    }
    params
}

/// Reads a Digest challenge (`parseSipDigestChallenge`). It must name a
/// realm and a nonce.
pub fn parse_sip_digest_challenge(header_value: &str) -> Result<SipDigestChallenge, GatewayError> {
    let trimmed = ou_config::js::trim(header_value);
    let stripped = if trimmed.to_lowercase().starts_with("digest ") {
        trimmed.get(7..).unwrap_or_default()
    } else {
        trimmed
    };

    let mut realm = String::new();
    let mut nonce = String::new();
    let mut qop = None;
    let mut opaque = None;
    let mut algorithm = None;
    for (name, value) in challenge_params(stripped) {
        match name.as_str() {
            "realm" => realm = value,
            "nonce" => nonce = value,
            "qop" => qop = Some(value),
            "opaque" => opaque = Some(value),
            "algorithm" => algorithm = Some(value),
            _ => {}
        }
    }

    if realm.is_empty() || nonce.is_empty() {
        return Err(GatewayError::Message(
            "SIP Digest challenge missing realm or nonce.".to_string(),
        ));
    }

    let named = algorithm
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "MD5".to_string())
        .to_uppercase();
    let algorithm = if named == "SHA-256" || named == "SHA256" {
        DigestAlgorithm::Sha256
    } else {
        DigestAlgorithm::Md5
    };

    Ok(SipDigestChallenge {
        realm,
        nonce,
        qop,
        opaque,
        algorithm,
    })
}

/// What a Digest answer is made from.
#[derive(Debug, Clone)]
pub struct DigestAnswerInput<'a> {
    pub challenge: &'a SipDigestChallenge,
    pub username: &'a str,
    pub password: &'a str,
    pub method: &'a str,
    pub uri: &'a str,
    /// The nonce count; `00000001` when unset or empty.
    pub nc: Option<&'a str>,
    /// The client nonce; 8 random bytes in hex when unset or empty.
    pub cnonce: Option<&'a str>,
}

/// The `Authorization` / `Proxy-Authorization` value answering a challenge
/// (`buildSipDigestAuthorization`), with `qop=auth` when the challenge offers it.
pub fn build_sip_digest_authorization(input: &DigestAnswerInput<'_>) -> String {
    let challenge = input.challenge;
    let alg = challenge.algorithm;
    let ha1 = alg.hash_hex(&format!(
        "{}:{}:{}",
        input.username, challenge.realm, input.password
    ));
    let ha2 = alg.hash_hex(&format!("{}:{}", input.method.to_uppercase(), input.uri));

    let use_auth_qop = challenge
        .qop
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(|option| ou_config::js::trim(option).to_lowercase())
        .any(|option| option == "auth");

    let nc = input
        .nc
        .filter(|nc| !nc.is_empty())
        .unwrap_or("00000001")
        .to_string();
    let cnonce = match input.cnonce.filter(|cnonce| !cnonce.is_empty()) {
        Some(cnonce) => cnonce.to_string(),
        None => {
            let mut bytes = [0_u8; 8];
            rand::thread_rng().fill_bytes(&mut bytes);
            hex::encode(bytes)
        }
    };

    let response = if use_auth_qop {
        alg.hash_hex(&format!(
            "{ha1}:{}:{nc}:{cnonce}:auth:{ha2}",
            challenge.nonce
        ))
    } else {
        alg.hash_hex(&format!("{ha1}:{}:{ha2}", challenge.nonce))
    };

    let mut fields = vec![
        format!("username=\"{}\"", input.username),
        format!("realm=\"{}\"", challenge.realm),
        format!("nonce=\"{}\"", challenge.nonce),
        format!("uri=\"{}\"", input.uri),
        format!("response=\"{response}\""),
        format!("algorithm={}", alg.as_str()),
    ];
    if use_auth_qop {
        fields.push("qop=auth".to_string());
        fields.push(format!("nc={nc}"));
        fields.push(format!("cnonce=\"{cnonce}\""));
    }
    if let Some(opaque) = challenge.opaque.as_deref().filter(|o| !o.is_empty()) {
        fields.push(format!("opaque=\"{opaque}\""));
    }

    format!("Digest {}", fields.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_params_read_as_the_global_expression_reads_them() {
        assert_eq!(
            challenge_params(r#"realm="a, b", nonce=xyz,qop="auth""#),
            vec![
                ("realm".to_string(), "a, b".to_string()),
                ("nonce".to_string(), "xyz".to_string()),
                ("qop".to_string(), "auth".to_string()),
            ]
        );
        // No closing quote: the value runs to the next comma, quote included.
        assert_eq!(
            challenge_params(r#"nonce="abc, realm = r"#),
            vec![
                ("nonce".to_string(), "\"abc".to_string()),
                ("realm".to_string(), "r".to_string()),
            ]
        );
        // `Digest` and a tab is no name=value; a value may start with `=`.
        assert_eq!(
            challenge_params("Digest\trealm=x, Nonce= =y,opaque=,qop"),
            vec![
                ("realm".to_string(), "x".to_string()),
                ("nonce".to_string(), "=y".to_string()),
                ("opaque".to_string(), String::new()),
            ]
        );
    }

    #[test]
    fn algorithms_and_missing_fields() -> Result<(), GatewayError> {
        let challenge = parse_sip_digest_challenge("Digest realm=r, nonce=n, algorithm=sha256")?;
        assert_eq!(challenge.algorithm, DigestAlgorithm::Sha256);
        let challenge = parse_sip_digest_challenge("realm=r, nonce=n, algorithm=SHA-256-sess")?;
        assert_eq!(challenge.algorithm, DigestAlgorithm::Md5);
        assert!(parse_sip_digest_challenge("Digest realm=r").is_err());
        assert!(parse_sip_digest_challenge("Digest realm=\"\", nonce=n").is_err());
        Ok(())
    }
}

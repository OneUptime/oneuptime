//! Pure-Rust RFC 2986 PKCS#10 DER CSR builder and ACME JWS account keys
//! (RSA RS256, ECDSA P-256 ES256, and ECDSA P-384 ES384).

use crate::tls::{encode_pem, normalize_hostname, parse_pem_blocks, read_der_tlv, TlsError};
use aws_lc_rs::error::Unspecified;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    EcdsaKeyPair, EcdsaSigningAlgorithm, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING,
    ECDSA_P256_SHA256_FIXED_SIGNING, ECDSA_P384_SHA384_FIXED_SIGNING, RSA_PKCS1_SHA256,
};
use base64::alphabet;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

// ============================================================================
// Pure-Rust RFC 2986 PKCS#10 DER CSR
// ============================================================================

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 5);
    out.push(tag);
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push((len & 0xff) as u8);
    } else {
        out.push(0x83);
        out.push((len >> 16) as u8);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
    }
    out.extend_from_slice(content);
    out
}

fn der_sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for p in parts {
        body.extend_from_slice(p);
    }
    der_tlv(0x30, &body)
}

fn der_set(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for p in parts {
        body.extend_from_slice(p);
    }
    der_tlv(0x31, &body)
}

fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len() + 1);
    body.push(0x00);
    body.extend_from_slice(bytes);
    der_tlv(0x03, &body)
}

/// Generates a fresh ECDSA P-256 PKCS#8 key pair and returns `(pkcs8_der, pkcs8_pem)`.
pub fn generate_p256_key_pair_pem() -> Result<(Vec<u8>, String), TlsError> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
        .map_err(|e| TlsError::Acme(format!("ECDSA P-256 key generation failed: {e}")))?;
    let der = pkcs8.as_ref().to_vec();
    let pem = encode_pem("PRIVATE KEY", &der);
    Ok((der, pem))
}

/// Generates a valid RFC 2986 PKCS#10 DER Certificate Signing Request for `domain` (including
/// Subject CN and `subjectAltName` `dNSName` extension), returning `(csr_der, cert_private_key_pem)`.
pub fn build_p256_csr_der(domain: &str) -> Result<(Vec<u8>, String), TlsError> {
    let clean_domain = normalize_hostname(domain);
    if clean_domain.is_empty() {
        return Err(TlsError::Acme(
            "cannot build CSR for empty domain".to_string(),
        ));
    }
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
        .map_err(|e| TlsError::Acme(format!("CSR key generation failed: {e}")))?;
    let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())
        .map_err(|e| TlsError::Acme(format!("CSR key load failed: {e}")))?;

    // Subject: CN = <domain>
    let cn_rdn = der_set(&[der_sequence(&[
        der_tlv(0x06, &[0x55, 0x04, 0x03]),
        der_tlv(0x0c, clean_domain.as_bytes()),
    ])]);
    let subject = der_sequence(&[cn_rdn]);

    // SubjectPublicKeyInfo: id-ecPublicKey (1.2.840.10045.2.1) + prime256v1 (1.2.840.10045.3.1.7)
    let spki_alg = der_sequence(&[
        der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]),
        der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]),
    ]);
    let spki = der_sequence(&[spki_alg, der_bit_string(key_pair.public_key().as_ref())]);

    // Attributes [0]: extensionRequest (1.2.840.113549.1.9.14) -> subjectAltName (2.5.29.17) -> dNSName [2]
    let san_seq = der_sequence(&[der_tlv(0x82, clean_domain.as_bytes())]);
    let san_ext = der_sequence(&[der_tlv(0x06, &[0x55, 0x1d, 0x11]), der_tlv(0x04, &san_seq)]);
    let ext_req_attr = der_sequence(&[
        der_tlv(
            0x06,
            &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x0e],
        ),
        der_set(&[der_sequence(&[san_ext])]),
    ]);
    let attributes = der_tlv(0xa0, &ext_req_attr);

    let cri = der_sequence(&[der_tlv(0x02, &[0x00]), subject, spki, attributes]);

    // ecdsa-with-SHA256: 1.2.840.10045.4.3.2
    let sig_alg = der_sequence(&[der_tlv(
        0x06,
        &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02],
    )]);
    let sig = key_pair
        .sign(&rng, &cri)
        .map_err(|e| TlsError::Acme(format!("CSR signing failed: {e}")))?;

    let csr_der = der_sequence(&[cri, sig_alg, der_bit_string(sig.as_ref())]);
    let key_pem = encode_pem("PRIVATE KEY", pkcs8.as_ref());
    Ok((csr_der, key_pem))
}

// ============================================================================
// ACME Account Key: RSA (RS256), ECDSA P-256 (ES256) or P-384 (ES384)
// ============================================================================

/// `LETS_ENCRYPT_ACCOUNT_KEY` holds no private key the ACME client can sign with.
pub const ACCOUNT_KEY_SETTING_UNREADABLE_MESSAGE: &str = "LETS_ENCRYPT_ACCOUNT_KEY is not an RSA, P-256 or P-384 private key: set it to a private key made with openssl, encoded in base64.";

/// Base64 read as leniently as Node's `Buffer.from(value, "base64")`: with padding or without,
/// and the bits a last character leaves over ignored.
const NODE_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// The PEM of an ACME account key as Node read it from `LETS_ENCRYPT_ACCOUNT_KEY` or from the
/// account key record (`decodeStoredAccountKeyToBase64`, then `orderAndStoreCertificate`): the
/// PEM itself, or the PEM encoded in base64 (`Buffer.from(value, "base64").toString()`), each with
/// the `\n`s written in it made line breaks. `None` when `value` is blank.
pub fn decode_account_key(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let pem = if trimmed.contains("-----BEGIN") {
        trimmed.to_string()
    } else {
        String::from_utf8_lossy(&decode_base64_as_node(trimmed)).into_owned()
    };
    Some(pem.replace("\\n", "\n"))
}

/// The bytes Node's `Buffer.from(value, "base64")` reads from `value`: the characters of either
/// base64 alphabet before the first `=`, anything else (line breaks, spaces) skipped.
fn decode_base64_as_node(value: &str) -> Vec<u8> {
    let mut digits: String = value
        .chars()
        .take_while(|c| *c != '=')
        .filter_map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '+' | '/' => Some(c),
            '-' => Some('+'),
            '_' => Some('/'),
            _ => None,
        })
        .collect();
    // A last character alone holds no whole byte, and Node reads none from it.
    if digits.len() % 4 == 1 {
        digits.pop();
    }
    NODE_BASE64.decode(digits.as_bytes()).unwrap_or_default()
}

/// A curve Let's Encrypt takes an ACME account key on: the key's signing algorithm, the curve's
/// JWK name, the JWS algorithm it signs with, and the length of each coordinate of its points.
#[derive(Clone, Copy)]
struct AccountKeyCurve {
    signing: &'static EcdsaSigningAlgorithm,
    crv: &'static str,
    alg: &'static str,
    coordinate_len: usize,
}

/// Every curve Let's Encrypt takes an account key on, as acme-client signed with each.
const ACCOUNT_KEY_CURVES: [AccountKeyCurve; 2] = [
    AccountKeyCurve {
        signing: &ECDSA_P256_SHA256_FIXED_SIGNING,
        crv: "P-256",
        alg: "ES256",
        coordinate_len: 32,
    },
    AccountKeyCurve {
        signing: &ECDSA_P384_SHA384_FIXED_SIGNING,
        crv: "P-384",
        alg: "ES384",
        coordinate_len: 48,
    },
];

/// The private key an ACME account's requests are signed with.
enum AccountKeySigner {
    /// An elliptic-curve key (`ES256`, `ES384`).
    Ecdsa(EcdsaKeyPair),
    /// An RSA key (`RS256`: RSASSA-PKCS1-v1_5 with SHA-256), as acme-client's
    /// `createPrivateKey` made them for Node.
    Rsa(RsaKeyPair),
}

/// An ACME account key: the key its requests are signed with, the JWS algorithm they are signed
/// with, and its public JWK with that JWK's RFC 7638 thumbprint.
pub(super) struct AcmeAccountKey {
    signer: AccountKeySigner,
    alg: &'static str,
    jwk_value: serde_json::Value,
    canonical_jwk_json: String,
    pub(super) thumbprint: String,
}

impl AcmeAccountKey {
    /// The account key `pem` holds: an RSA key (PKCS#1 `RSA PRIVATE KEY`, or PKCS#8
    /// `PRIVATE KEY`) or an elliptic-curve key on P-256 or P-384 (SEC1 `EC PRIVATE KEY`, or
    /// PKCS#8), as openssl makes them.
    pub(super) fn from_pem(pem: &str) -> Result<Self, TlsError> {
        for (label, der) in parse_pem_blocks(pem) {
            match label.as_str() {
                "PRIVATE KEY" => return Self::from_pkcs8_der(&der?),
                "RSA PRIVATE KEY" => {
                    let key_pair = RsaKeyPair::from_der(&der?).map_err(|e| {
                        TlsError::Acme(format!("invalid RSA ACME account key: {e}"))
                    })?;
                    return Self::from_rsa(key_pair);
                }
                "EC PRIVATE KEY" => return Self::from_ec_der(&der?),
                // Such as the `EC PARAMETERS` `openssl ecparam -genkey` writes before its key.
                _ => {}
            }
        }
        Err(TlsError::Acme(
            "ACME account key PEM holds no PRIVATE KEY, RSA PRIVATE KEY or EC PRIVATE KEY block"
                .to_string(),
        ))
    }

    fn from_pkcs8_der(der: &[u8]) -> Result<Self, TlsError> {
        match RsaKeyPair::from_pkcs8(der) {
            Ok(key_pair) => Self::from_rsa(key_pair),
            Err(_) => Self::from_ec_der(der),
        }
    }

    /// An elliptic-curve key in PKCS#8 or SEC1 DER, on the first curve that takes it.
    fn from_ec_der(der: &[u8]) -> Result<Self, TlsError> {
        let (curve, key_pair) = ACCOUNT_KEY_CURVES
            .into_iter()
            .find_map(|curve| {
                EcdsaKeyPair::from_private_key_der(curve.signing, der)
                    .ok()
                    .map(|key_pair| (curve, key_pair))
            })
            .ok_or_else(|| {
                TlsError::Acme(
                    "ACME account key is neither RSA nor elliptic-curve on P-256 or P-384"
                        .to_string(),
                )
            })?;
        let point = key_pair.public_key().as_ref();
        let len = curve.coordinate_len;
        if point.len() != 1 + 2 * len || point[0] != 0x04 {
            return Err(TlsError::Acme(format!(
                "ACME account public key is not an uncompressed {} point",
                curve.crv
            )));
        }
        let x = BASE64_URL.encode(&point[1..=len]);
        let y = BASE64_URL.encode(&point[1 + len..]);
        // RFC 7638 canonical JWK JSON (exact lexicographical key order, zero whitespace).
        let canonical_jwk_json = format!(
            r#"{{"crv":"{}","kty":"EC","x":"{x}","y":"{y}"}}"#,
            curve.crv
        );
        Self::with_jwk(
            AccountKeySigner::Ecdsa(key_pair),
            curve.alg,
            canonical_jwk_json,
        )
    }

    fn from_rsa(key_pair: RsaKeyPair) -> Result<Self, TlsError> {
        let canonical_jwk_json = rsa_canonical_jwk(key_pair.public_key().as_ref())?;
        Self::with_jwk(AccountKeySigner::Rsa(key_pair), "RS256", canonical_jwk_json)
    }

    fn with_jwk(
        signer: AccountKeySigner,
        alg: &'static str,
        canonical_jwk_json: String,
    ) -> Result<Self, TlsError> {
        let jwk_value = serde_json::from_str(&canonical_jwk_json)
            .map_err(|e| TlsError::Acme(format!("invalid ACME account JWK: {e}")))?;
        let thumbprint = jwk_thumbprint(&canonical_jwk_json);
        Ok(Self {
            signer,
            alg,
            jwk_value,
            canonical_jwk_json,
            thumbprint,
        })
    }

    /// The JWS signature of `signing_input`: `r || s` for an elliptic-curve key, the RSASSA-PKCS1-v1_5
    /// signature for an RSA key (RFC 7518 3.3, 3.4).
    fn sign(&self, signing_input: &[u8]) -> Result<Vec<u8>, TlsError> {
        let rng = SystemRandom::new();
        let failed = |e: Unspecified| TlsError::Acme(format!("ACME JWS signing failed: {e}"));
        match &self.signer {
            AccountKeySigner::Ecdsa(key_pair) => key_pair
                .sign(&rng, signing_input)
                .map(|signature| signature.as_ref().to_vec())
                .map_err(failed),
            AccountKeySigner::Rsa(key_pair) => {
                let mut signature = vec![0u8; key_pair.public_modulus_len()];
                key_pair
                    .sign(&RSA_PKCS1_SHA256, &rng, signing_input, &mut signature)
                    .map_err(failed)?;
                Ok(signature)
            }
        }
    }

    pub(super) fn sign_jws(
        &self,
        url: &str,
        nonce: &str,
        kid: Option<&str>,
        payload: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, TlsError> {
        let protected = match kid {
            Some(kid_url) => serde_json::json!({
                "alg": self.alg,
                "kid": kid_url,
                "nonce": nonce,
                "url": url
            }),
            None => serde_json::json!({
                "alg": self.alg,
                "jwk": self.jwk_value,
                "nonce": nonce,
                "url": url
            }),
        };
        let protected_b64 = BASE64_URL.encode(protected.to_string().as_bytes());
        let payload_b64 = match payload {
            Some(val) => BASE64_URL.encode(val.to_string().as_bytes()),
            None => String::new(), // POST-as-GET (RFC 8555 Section 6.3)
        };
        let signing_input = format!("{protected_b64}.{payload_b64}");
        let signature_b64 = BASE64_URL.encode(self.sign(signing_input.as_bytes())?);
        Ok(serde_json::json!({
            "protected": protected_b64,
            "payload": payload_b64,
            "signature": signature_b64
        }))
    }

    pub(super) fn build_eab_jws_for_url(
        &self,
        new_account_url: &str,
        kid: &str,
        hmac_b64: &str,
    ) -> Result<serde_json::Value, TlsError> {
        let key_bytes = decode_base64_as_node(hmac_b64);
        let protected = serde_json::json!({
            "alg": "HS256",
            "kid": kid,
            "url": new_account_url
        });
        let protected_b64 = BASE64_URL.encode(protected.to_string().as_bytes());
        let payload_b64 = BASE64_URL.encode(self.canonical_jwk_json.as_bytes());
        let signing_input = format!("{protected_b64}.{payload_b64}");
        let mut mac = Hmac::<Sha256>::new_from_slice(&key_bytes)
            .map_err(|e| TlsError::Acme(format!("EAB HMAC error: {e}")))?;
        mac.update(signing_input.as_bytes());
        let signature_b64 = BASE64_URL.encode(mac.finalize().into_bytes());
        Ok(serde_json::json!({
            "protected": protected_b64,
            "payload": payload_b64,
            "signature": signature_b64
        }))
    }
}

/// The RFC 7638 canonical JWK of an RSA public key (`{"e":..,"kty":"RSA","n":..}`, members in
/// that order, no whitespace), from its PKCS#1 DER (`RSAPublicKey ::= SEQUENCE { modulus INTEGER,
/// publicExponent INTEGER }`): each integer base64url-encoded without the leading zero bytes DER
/// writes before a positive integer whose high bit is set (RFC 7518 6.3.1).
fn rsa_canonical_jwk(public_key_der: &[u8]) -> Result<String, TlsError> {
    let not_rsa = || TlsError::Acme("ACME account public key is not a PKCS#1 RSA key".to_string());
    let (0x30, body, _) = read_der_tlv(public_key_der)? else {
        return Err(not_rsa());
    };
    let (0x02, modulus, rest) = read_der_tlv(body)? else {
        return Err(not_rsa());
    };
    let (0x02, exponent, _) = read_der_tlv(rest)? else {
        return Err(not_rsa());
    };
    let unsigned = |integer: &[u8]| {
        let start = integer
            .iter()
            .position(|byte| *byte != 0)
            .unwrap_or(integer.len());
        BASE64_URL.encode(&integer[start..])
    };
    Ok(format!(
        r#"{{"e":"{}","kty":"RSA","n":"{}"}}"#,
        unsigned(exponent),
        unsigned(modulus)
    ))
}

/// A JWK's RFC 7638 thumbprint: the SHA-256 of its canonical JSON, base64url-encoded.
fn jwk_thumbprint(canonical_jwk_json: &str) -> String {
    BASE64_URL.encode(Sha256::digest(canonical_jwk_json.as_bytes()))
}

#[cfg(test)]
mod account_key_tests {
    use super::*;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::{
        EcdsaVerificationAlgorithm, Ed25519KeyPair, UnparsedPublicKey, VerificationAlgorithm,
        ECDSA_P256_SHA256_FIXED, ECDSA_P384_SHA384_FIXED, ECDSA_P521_SHA512_FIXED_SIGNING,
        RSA_PKCS1_2048_8192_SHA256,
    };
    use base64::engine::general_purpose::STANDARD as BASE64_STD;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The RSA key of RFC 7638's example (3.1), and the thumbprint it gives.
    const RFC_7638_N: &str = "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw";
    const RFC_7638_E: &str = "AQAB";
    const RFC_7638_THUMBPRINT: &str = "NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs";

    /// `bytes` as a positive DER INTEGER: a zero byte first when the high bit is set.
    fn der_unsigned(bytes: &[u8]) -> Vec<u8> {
        let mut content = Vec::with_capacity(bytes.len() + 1);
        if bytes.first().is_some_and(|byte| byte & 0x80 != 0) {
            content.push(0);
        }
        content.extend_from_slice(bytes);
        der_tlv(0x02, &content)
    }

    /// The PKCS#1 DER (`RSAPublicKey`) of the RSA public JWK `jwk`.
    fn rsa_public_key_of(jwk: &serde_json::Value) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let n = BASE64_URL.decode(jwk["n"].as_str().ok_or("jwk without n")?)?;
        let e = BASE64_URL.decode(jwk["e"].as_str().ok_or("jwk without e")?)?;
        Ok(der_sequence(&[der_unsigned(&n), der_unsigned(&e)]))
    }

    /// The inner private key of a PKCS#8 `PrivateKeyInfo`: an RSA key's `RSAPrivateKey`
    /// (PKCS#1), an elliptic-curve key's `ECPrivateKey` (SEC1).
    fn inner_key(pkcs8: &[u8]) -> Result<Vec<u8>, TlsError> {
        let (_, info, _) = read_der_tlv(pkcs8)?;
        let (_, _, rest) = read_der_tlv(info)?;
        let (_, _, rest) = read_der_tlv(rest)?;
        let (_, key, _) = read_der_tlv(rest)?;
        Ok(key.to_vec())
    }

    /// `jws` checked as an ACME server checks it: signed over `protected.payload` by
    /// `public_key` with `algorithm`. Its protected header.
    fn verified_header(
        jws: &serde_json::Value,
        algorithm: &'static dyn VerificationAlgorithm,
        public_key: &[u8],
    ) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        let protected = jws["protected"].as_str().ok_or("no protected header")?;
        let payload = jws["payload"].as_str().ok_or("no payload")?;
        let signature = BASE64_URL.decode(jws["signature"].as_str().ok_or("no signature")?)?;
        UnparsedPublicKey::new(algorithm, public_key)
            .verify(format!("{protected}.{payload}").as_bytes(), &signature)
            .map_err(|_| "the JWS signature does not verify")?;
        Ok(serde_json::from_slice(&BASE64_URL.decode(protected)?)?)
    }

    /// Signs a newAccount request and one of the account's own with `key`, and checks both.
    fn signs_requests_with(
        key: &AcmeAccountKey,
        algorithm: &'static dyn VerificationAlgorithm,
        public_key: &[u8],
    ) -> TestResult {
        let payload = serde_json::json!({ "termsOfServiceAgreed": true });
        let jws = key.sign_jws("https://ca.test/new-account", "n-1", None, Some(&payload))?;
        let header = verified_header(&jws, algorithm, public_key)?;
        assert_eq!(header["alg"], key.alg);
        assert_eq!(header["jwk"], key.jwk_value);
        assert_eq!(header["nonce"], "n-1");
        assert_eq!(header["url"], "https://ca.test/new-account");
        assert_eq!(
            BASE64_URL.decode(jws["payload"].as_str().ok_or("no payload")?)?,
            payload.to_string().into_bytes()
        );

        let jws = key.sign_jws(
            "https://ca.test/order/1",
            "n-2",
            Some("https://ca.test/acct/1"),
            None,
        )?;
        let header = verified_header(&jws, algorithm, public_key)?;
        assert_eq!(header["kid"], "https://ca.test/acct/1");
        assert!(header.get("jwk").is_none());
        assert_eq!(jws["payload"], "");

        // A request signed by another key is not this key's.
        let tampered = serde_json::json!({
            "protected": jws["protected"],
            "payload": BASE64_URL.encode(b"{}"),
            "signature": jws["signature"],
        });
        assert!(verified_header(&tampered, algorithm, public_key).is_err());
        assert_eq!(key.thumbprint, jwk_thumbprint(&key.canonical_jwk_json));
        Ok(())
    }

    #[test]
    fn an_rsa_jwk_and_its_thumbprint_are_rfc_7638s() -> TestResult {
        let n = BASE64_URL.decode(RFC_7638_N)?;
        let e = BASE64_URL.decode(RFC_7638_E)?;
        // DER writes the modulus after a zero byte: its high bit is set.
        assert!(n[0] & 0x80 != 0);
        let public_key = der_sequence(&[der_unsigned(&n), der_unsigned(&e)]);
        let jwk = rsa_canonical_jwk(&public_key)?;
        assert_eq!(
            jwk,
            format!(r#"{{"e":"{RFC_7638_E}","kty":"RSA","n":"{RFC_7638_N}"}}"#)
        );
        assert_eq!(jwk_thumbprint(&jwk), RFC_7638_THUMBPRINT);

        for not_rsa in [
            vec![0x02, 0x01, 0x01],
            der_sequence(&[der_unsigned(&e)]),
            Vec::new(),
        ] {
            assert!(rsa_canonical_jwk(&not_rsa).is_err());
        }
        Ok(())
    }

    #[test]
    fn rsa_account_keys_sign_rs256() -> TestResult {
        let generated = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let pkcs8: Pkcs8V1Der<'static> = generated.as_der()?;
        let pkcs8 = pkcs8.as_ref().to_vec();
        let public_key = generated.public_key().as_ref().to_vec();
        // PKCS#1, as acme-client's `createPrivateKey` wrote Node's, and PKCS#8, as openssl 3 does.
        for pem in [
            encode_pem("RSA PRIVATE KEY", &inner_key(&pkcs8)?),
            encode_pem("PRIVATE KEY", &pkcs8),
        ] {
            let key = AcmeAccountKey::from_pem(&pem)?;
            assert_eq!(key.alg, "RS256");
            assert_eq!(key.jwk_value["kty"], "RSA");
            // The JWK is the key's own public key, its modulus without DER's zero byte.
            assert_eq!(rsa_public_key_of(&key.jwk_value)?, public_key);
            let n = BASE64_URL.decode(key.jwk_value["n"].as_str().ok_or("no n")?)?;
            assert_eq!(n.len(), 256);
            assert_ne!(n[0], 0);
            assert_eq!(
                key.canonical_jwk_json,
                format!(
                    r#"{{"e":"{}","kty":"RSA","n":"{}"}}"#,
                    key.jwk_value["e"].as_str().unwrap_or(""),
                    key.jwk_value["n"].as_str().unwrap_or("")
                )
            );
            signs_requests_with(&key, &RSA_PKCS1_2048_8192_SHA256, &public_key)?;
        }
        Ok(())
    }

    #[test]
    fn elliptic_curve_account_keys_sign_es256_and_es384() -> TestResult {
        let rng = SystemRandom::new();
        let curves: [(
            &'static EcdsaSigningAlgorithm,
            &'static EcdsaVerificationAlgorithm,
            &str,
            &str,
            &[u8],
        ); 2] = [
            (
                &ECDSA_P256_SHA256_FIXED_SIGNING,
                &ECDSA_P256_SHA256_FIXED,
                "ES256",
                "P-256",
                &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07],
            ),
            (
                &ECDSA_P384_SHA384_FIXED_SIGNING,
                &ECDSA_P384_SHA384_FIXED,
                "ES384",
                "P-384",
                &[0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x22],
            ),
        ];
        for (signing, verifying, alg, crv, curve_oid) in curves {
            let pkcs8 = EcdsaKeyPair::generate_pkcs8(signing, &rng)?;
            let public_key = EcdsaKeyPair::from_pkcs8(signing, pkcs8.as_ref())?
                .public_key()
                .as_ref()
                .to_vec();
            // PKCS#8, and SEC1 after the `EC PARAMETERS` that `openssl ecparam -genkey` writes.
            let sec1 = format!(
                "{}{}",
                encode_pem("EC PARAMETERS", curve_oid),
                encode_pem("EC PRIVATE KEY", &inner_key(pkcs8.as_ref())?)
            );
            for pem in [encode_pem("PRIVATE KEY", pkcs8.as_ref()), sec1] {
                let key = AcmeAccountKey::from_pem(&pem)?;
                assert_eq!(key.alg, alg);
                assert_eq!(key.jwk_value["kty"], "EC");
                assert_eq!(key.jwk_value["crv"], crv);
                let x = BASE64_URL.decode(key.jwk_value["x"].as_str().ok_or("no x")?)?;
                let y = BASE64_URL.decode(key.jwk_value["y"].as_str().ok_or("no y")?)?;
                assert_eq!([&[0x04][..], &x, &y].concat(), public_key);
                assert_eq!(
                    key.canonical_jwk_json,
                    format!(
                        r#"{{"crv":"{crv}","kty":"EC","x":"{}","y":"{}"}}"#,
                        BASE64_URL.encode(&x),
                        BASE64_URL.encode(&y)
                    )
                );
                signs_requests_with(&key, verifying, &public_key)?;
            }
        }
        Ok(())
    }

    #[test]
    fn keys_let_s_encrypt_refuses_are_refused() -> TestResult {
        let rng = SystemRandom::new();
        let ed25519 = Ed25519KeyPair::generate_pkcs8(&rng)?;
        let p521 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P521_SHA512_FIXED_SIGNING, &rng)?;
        for not_an_account_key in [
            encode_pem("PRIVATE KEY", ed25519.as_ref()),
            encode_pem("PRIVATE KEY", p521.as_ref()),
            encode_pem("RSA PRIVATE KEY", &der_sequence(&[der_unsigned(&[1])])),
            encode_pem("EC PRIVATE KEY", &der_sequence(&[der_unsigned(&[1])])),
            encode_pem("CERTIFICATE", b"no key"),
            "-----BEGIN PRIVATE KEY-----\n!!!!\n-----END PRIVATE KEY-----\n".to_string(),
            "no key".to_string(),
            String::new(),
        ] {
            assert!(AcmeAccountKey::from_pem(&not_an_account_key).is_err());
        }
        Ok(())
    }

    #[test]
    fn account_keys_decode_as_node_decoded_them() {
        let pem = "-----BEGIN PRIVATE KEY-----\nMIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg\n-----END PRIVATE KEY-----\n";
        let documented = BASE64_STD.encode(pem);
        assert!(documented.starts_with("LS0tLS"));
        assert_eq!(decode_account_key(&documented).as_deref(), Some(pem));

        // Lines wrapped as `base64` wraps them, spaces around, the URL-safe alphabet, no padding,
        // and text after the padding: Node's `Buffer.from(value, "base64")` reads them all so.
        let wrapped = documented
            .as_bytes()
            .chunks(76)
            .map(String::from_utf8_lossy)
            .collect::<Vec<_>>()
            .join("\r\n");
        let url_safe = BASE64_URL.encode(pem);
        for value in [
            wrapped,
            format!("  {documented}\n"),
            url_safe.clone(),
            documented.trim_end_matches('=').to_string(),
            format!("{documented}=and after"),
        ] {
            assert_eq!(
                decode_account_key(&value).as_deref(),
                Some(pem),
                "{value:?}"
            );
        }
        assert_eq!(decode_base64_as_node("QUJD"), b"ABC");
        assert_eq!(decode_base64_as_node("QUI"), b"AB");
        assert_eq!(decode_base64_as_node("QUI="), b"AB");
        assert_eq!(decode_base64_as_node(" QU\tJ D\n"), b"ABC");
        assert_eq!(decode_base64_as_node("QUJD=QUJD"), b"ABC");
        assert_eq!(decode_base64_as_node("-_8"), [0xfb, 0xff]);
        // A last character alone holds no byte: Node reads none from it.
        assert_eq!(decode_base64_as_node("QUJDR"), b"ABC");

        // The PEM itself, and the `\n`s written in either made line breaks.
        let escaped = pem.trim_end().replace('\n', "\\n");
        assert_eq!(decode_account_key(pem).as_deref(), Some(pem.trim_end()));
        assert_eq!(
            decode_account_key(&escaped).as_deref(),
            Some(pem.trim_end())
        );
        assert_eq!(
            decode_account_key(&BASE64_STD.encode(&escaped)).as_deref(),
            Some(pem.trim_end())
        );

        for blank in ["", "  ", "\n\t "] {
            assert_eq!(decode_account_key(blank), None);
        }
    }

    #[test]
    fn long_der_and_broken_rsa_public_keys() {
        // 3-byte length encoding (len > 0xffff).
        let big = vec![0u8; 70_000];
        let encoded = der_tlv(0x04, &big);
        assert_eq!(encoded[0], 0x04);
        assert_eq!(encoded[1], 0x83);
        assert_eq!(encoded.len(), 5 + 70_000);

        // rsa_canonical_jwk rejects non-integer modulus or non-integer exponent.
        let bad_mod = der_sequence(&[der_tlv(0x04, &[1, 2]), der_unsigned(&[3])]);
        assert!(rsa_canonical_jwk(&bad_mod).is_err());
        let bad_exp = der_sequence(&[der_unsigned(&[1, 2]), der_tlv(0x04, &[3])]);
        assert!(rsa_canonical_jwk(&bad_exp).is_err());
    }

    /// The key of an external account binding is read as the CA gives it: in either base64
    /// alphabet, with its padding or without, and with the spaces of a copy around it.
    #[test]
    fn a_binding_is_signed_with_its_key_in_any_base64() -> TestResult {
        let (_, pem) = generate_p256_key_pair_pem()?;
        let account = AcmeAccountKey::from_pem(&pem)?;
        let key = b"\xfb\xff the key of an account at a CA";
        let (padded, url_safe) = (BASE64_STD.encode(key), BASE64_URL.encode(key));
        assert!(
            padded.starts_with("+/") && padded.ends_with('='),
            "{padded}"
        );
        assert!(url_safe.starts_with("-_"), "{url_safe}");
        for given in [
            url_safe.clone(),
            format!("{url_safe}="),
            padded.clone(),
            padded.trim_end_matches('=').to_string(),
            format!(" {padded}\n"),
        ] {
            let binding =
                account.build_eab_jws_for_url("https://ca.test/new-account", "kid-1", &given)?;
            let part = |name: &str| binding[name].as_str().unwrap_or_default();
            let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|error| error.to_string())?;
            mac.update(format!("{}.{}", part("protected"), part("payload")).as_bytes());
            assert_eq!(
                part("signature"),
                BASE64_URL.encode(mac.finalize().into_bytes()),
                "{given:?}"
            );
            let header: serde_json::Value =
                serde_json::from_slice(&BASE64_URL.decode(part("protected"))?)?;
            assert_eq!(
                header,
                serde_json::json!({
                    "alg": "HS256",
                    "kid": "kid-1",
                    "url": "https://ca.test/new-account",
                })
            );
            // It binds the account's own key.
            assert_eq!(
                BASE64_URL.decode(part("payload"))?,
                account.canonical_jwk_json.as_bytes()
            );
        }
        Ok(())
    }
}

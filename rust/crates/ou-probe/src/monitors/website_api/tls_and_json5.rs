//! TLS certificate verification, encrypted PEM client identity, and JSON5 body parsing.

use super::*;
use ou_runtime::faults;

#[derive(Debug, Clone)]
pub(super) enum TlsVerifyFailure {
    Expired,
    SelfSigned,
    UnknownAuthority,
    Revoked,
    Handshake(String),
}

#[derive(Debug)]
pub(super) struct ClassifyingTlsVerifier {
    inner: Arc<WebPkiServerVerifier>,
    failure: Arc<Mutex<Option<TlsVerifyFailure>>>,
    allow_self_signed: bool,
    recorded_cert: Option<Arc<Mutex<Option<RecordedHopCert>>>>,
}

impl ServerCertVerifier for ClassifyingTlsVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        if self.allow_self_signed {
            return Ok(ServerCertVerified::assertion());
        }
        match self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Ok(verified) => {
                if let Some(slot) = &self.recorded_cert {
                    *slot.lock() = Some(RecordedHopCert {
                        leaf_der: end_entity.as_ref().to_vec(),
                        intermediates_der: intermediates
                            .iter()
                            .map(|c| c.as_ref().to_vec())
                            .collect(),
                        stapled_ocsp: ocsp_response.to_vec(),
                    });
                }
                Ok(verified)
            }
            Err(err) => {
                let classified = match &err {
                    RustlsError::InvalidCertificate(
                        CertificateError::Expired | CertificateError::ExpiredContext { .. },
                    ) => TlsVerifyFailure::Expired,
                    RustlsError::InvalidCertificate(CertificateError::Revoked) => {
                        TlsVerifyFailure::Revoked
                    }
                    RustlsError::InvalidCertificate(CertificateError::UnknownIssuer) => {
                        let parsed = parse_x509_der(end_entity.as_ref()).ok();
                        let is_self_signed = parsed
                            .as_ref()
                            .is_some_and(|cert| cert.is_self_signed && intermediates.is_empty());
                        if is_self_signed {
                            TlsVerifyFailure::SelfSigned
                        } else {
                            TlsVerifyFailure::UnknownAuthority
                        }
                    }
                    other => TlsVerifyFailure::Handshake(other.to_string()),
                };
                *self.failure.lock() = Some(classified);
                Err(err)
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

pub(super) struct ParsedClientIdentity {
    cert_chain: Vec<CertificateDer<'static>>,
    private_key: PrivateKeyDer<'static>,
}

pub(super) fn build_classifying_tls_config(
    trusted_cas: &TrustedCas,
    failure: Arc<Mutex<Option<TlsVerifyFailure>>>,
    allow_self_signed: bool,
    client_identity: Option<&ParsedClientIdentity>,
    recorded_cert: Option<Arc<Mutex<Option<RecordedHopCert>>>>,
) -> Result<ClientConfig, Box<dyn StdError + Send + Sync>> {
    let mut roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for cert in trusted_cas.certificates() {
        let _ = roots.add(cert.clone());
    }
    let provider = Arc::new(aws_lc_rs::default_provider());
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
        .build()?;
    let verifier = Arc::new(ClassifyingTlsVerifier {
        inner,
        failure,
        allow_self_signed,
        recorded_cert,
    });
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    let mut config = match client_identity {
        Some(identity) => builder.with_client_auth_cert(
            identity.cert_chain.clone(),
            identity.private_key.clone_key(),
        )?,
        None => builder.with_no_client_auth(),
    };
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}

/// Maximum PBKDF2 iterations accepted when decrypting PKCS#8 encrypted mTLS client keys
/// (prevents unbounded CPU exhaustion on shared global probes while covering OWASP/OpenSSL defaults).
pub(super) const MAX_PBKDF2_ITERATIONS: u32 = 1_000_000;

pub(super) async fn load_client_identity_async(
    cert_pem: Option<&str>,
    key_pem: Option<&str>,
    passphrase: Option<&str>,
) -> Result<Option<ParsedClientIdentity>, String> {
    let cert_owned = cert_pem
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let key_owned = key_pem
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let (Some(cert_str), Some(key_str)) = (cert_owned, key_owned) else {
        return Ok(None);
    };
    let pass_owned = passphrase.map(str::to_owned);
    faults::blocking(move || {
        load_client_identity(
            Some(cert_str.as_str()),
            Some(key_str.as_str()),
            pass_owned.as_deref(),
        )
    })
    .await
    .map_err(|err| format!("Failed to parse TLS client identity: {err}"))?
}

pub(super) fn load_client_identity(
    cert_pem: Option<&str>,
    key_pem: Option<&str>,
    passphrase: Option<&str>,
) -> Result<Option<ParsedClientIdentity>, String> {
    let cert_trimmed = cert_pem.map(str::trim).filter(|s| !s.is_empty());
    let key_trimmed = key_pem.map(str::trim).filter(|s| !s.is_empty());
    let (Some(cert_str), Some(key_str)) = (cert_trimmed, key_trimmed) else {
        return Ok(None);
    };
    let mut cert_chain = Vec::new();
    for item in CertificateDer::pem_slice_iter(cert_str.as_bytes()) {
        let cert = item.map_err(|err| format!("Invalid TLS client certificate PEM: {err}"))?;
        cert_chain.push(cert);
    }
    if cert_chain.is_empty() {
        return Err("No valid certificates found in TLS client certificate PEM.".to_string());
    }
    let private_key = parse_client_private_key_pem(key_str, passphrase)?;
    Ok(Some(ParsedClientIdentity {
        cert_chain,
        private_key,
    }))
}

pub(super) fn parse_client_private_key_pem(
    key_pem: &str,
    passphrase: Option<&str>,
) -> Result<PrivateKeyDer<'static>, String> {
    if key_pem.contains("BEGIN ENCRYPTED PRIVATE KEY") {
        let pass = passphrase
            .filter(|p| !p.is_empty())
            .ok_or_else(|| "Encrypted TLS client private key requires a passphrase.".to_string())?;
        return decrypt_pkcs8_encrypted_pem(key_pem, pass);
    }
    if key_pem.contains("Proc-Type:") && key_pem.contains("ENCRYPTED") {
        let pass = passphrase
            .filter(|p| !p.is_empty())
            .ok_or_else(|| "Encrypted TLS client private key requires a passphrase.".to_string())?;
        return decrypt_traditional_encrypted_pem(key_pem, pass);
    }
    PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|err| format!("Invalid TLS client private key PEM: {err}"))
}

pub(super) fn aes_cbc_decrypt(key: &[u8], iv: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    if iv.len() != 16 || ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err("Invalid AES-CBC encrypted private key payload.".to_string());
    }
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = [0u8; 16];
    prev.copy_from_slice(iv);

    let decrypt_block = |cipher_block: &[u8], buf: &mut [u8; 16]| -> Result<(), String> {
        buf.copy_from_slice(cipher_block);
        let blk = aes::Block::from_mut_slice(buf);
        match key.len() {
            16 => {
                let cipher = Aes128::new_from_slice(key)
                    .map_err(|_| "Invalid AES-128 key length.".to_string())?;
                cipher.decrypt_block(blk);
            }
            24 => {
                let cipher = Aes192::new_from_slice(key)
                    .map_err(|_| "Invalid AES-192 key length.".to_string())?;
                cipher.decrypt_block(blk);
            }
            32 => {
                let cipher = Aes256::new_from_slice(key)
                    .map_err(|_| "Invalid AES-256 key length.".to_string())?;
                cipher.decrypt_block(blk);
            }
            _ => return Err("Unsupported AES key size for encrypted TLS key.".to_string()),
        }
        Ok(())
    };

    for chunk in ciphertext.as_chunks::<16>().0 {
        let mut block = [0u8; 16];
        decrypt_block(chunk, &mut block)?;
        for (b, p) in block.iter_mut().zip(prev.iter()) {
            *b ^= *p;
        }
        out.extend_from_slice(&block);
        prev.copy_from_slice(chunk);
    }

    // Validate and remove PKCS#7 padding.
    let pad = *out
        .last()
        .ok_or_else(|| "Decrypted TLS private key is empty.".to_string())? as usize;
    if pad == 0 || pad > 16 || pad > out.len() {
        return Err(
            "Failed to decrypt TLS client private key (bad passphrase or corrupt key).".to_string(),
        );
    }
    if !out[out.len() - pad..]
        .iter()
        .all(|&b| usize::from(b) == pad)
    {
        return Err(
            "Failed to decrypt TLS client private key (bad passphrase or corrupt key).".to_string(),
        );
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

pub(super) fn evp_bytes_to_key_md5(passphrase: &[u8], salt: &[u8], key_len: usize) -> Vec<u8> {
    let mut derived = Vec::with_capacity(key_len + 16);
    let mut prev: Vec<u8> = Vec::new();
    while derived.len() < key_len {
        let mut hasher = Md5::new();
        hasher.update(&prev);
        hasher.update(passphrase);
        hasher.update(salt);
        prev = hasher.finalize().to_vec();
        derived.extend_from_slice(&prev);
    }
    derived.truncate(key_len);
    derived
}

pub(super) fn decrypt_traditional_encrypted_pem(
    pem: &str,
    passphrase: &str,
) -> Result<PrivateKeyDer<'static>, String> {
    let mut dek_info: Option<&str> = None;
    let mut b64 = String::new();
    let mut in_body = false;
    let is_ec = pem.contains("BEGIN EC PRIVATE KEY");

    for raw_line in pem.lines() {
        let line = raw_line.trim();
        if line.starts_with("-----BEGIN ") {
            in_body = true;
            continue;
        }
        if line.starts_with("-----END ") {
            break;
        }
        if !in_body {
            continue;
        }
        if let Some(rest) = line.strip_prefix("DEK-Info:") {
            dek_info = Some(rest.trim());
            continue;
        }
        if line.starts_with("Proc-Type:") || line.is_empty() {
            continue;
        }
        b64.push_str(line);
    }

    let info =
        dek_info.ok_or_else(|| "Encrypted PEM key is missing DEK-Info header.".to_string())?;
    let (cipher_name, iv_hex) = info
        .split_once(',')
        .ok_or_else(|| "Malformed DEK-Info header in encrypted PEM key.".to_string())?;
    let key_len = match cipher_name.trim().to_ascii_uppercase().as_str() {
        "AES-128-CBC" => 16,
        "AES-192-CBC" => 24,
        "AES-256-CBC" => 32,
        other => {
            return Err(format!(
                "Unsupported PEM private key cipher '{other}' (expected AES-128/192/256-CBC)."
            ));
        }
    };
    let iv = hex::decode(iv_hex.trim())
        .map_err(|_| "Invalid hex IV in encrypted PEM key.".to_string())?;
    if iv.len() != 16 {
        return Err("Encrypted PEM key IV must be 16 bytes for AES-CBC.".to_string());
    }
    let ciphertext = base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .map_err(|_| "Invalid base64 payload in encrypted PEM key.".to_string())?;
    let key = evp_bytes_to_key_md5(passphrase.as_bytes(), &iv[..8], key_len);
    let der = aes_cbc_decrypt(&key, &iv, &ciphertext)?;
    if is_ec {
        Ok(PrivateKeyDer::Sec1(PrivateSec1KeyDer::from(der)))
    } else {
        Ok(PrivateKeyDer::Pkcs1(PrivatePkcs1KeyDer::from(der)))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Pbkdf2Prf {
    Sha1,
    Sha256,
    Sha512,
}

pub(super) fn pbkdf2_hmac(
    prf: Pbkdf2Prf,
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    dk_len: usize,
) -> Vec<u8> {
    let hlen = match prf {
        Pbkdf2Prf::Sha1 => 20,
        Pbkdf2Prf::Sha256 => 32,
        Pbkdf2Prf::Sha512 => 64,
    };
    let blocks = dk_len.div_ceil(hlen);
    let mut dk = Vec::with_capacity(blocks * hlen);

    for block_idx in 1..=blocks {
        let mut init = Vec::with_capacity(salt.len() + 4);
        init.extend_from_slice(salt);
        init.extend_from_slice(&(block_idx as u32).to_be_bytes());
        let mut u = hmac_digest(prf, password, &init);
        let mut t = u.clone();
        for _ in 1..iterations {
            u = hmac_digest(prf, password, &u);
            for (tb, ub) in t.iter_mut().zip(u.iter()) {
                *tb ^= *ub;
            }
        }
        dk.extend_from_slice(&t);
    }
    dk.truncate(dk_len);
    dk
}

pub(super) fn hmac_digest(prf: Pbkdf2Prf, key: &[u8], data: &[u8]) -> Vec<u8> {
    match prf {
        Pbkdf2Prf::Sha1 => {
            if let Ok(mut mac) = <Hmac<Sha1> as HmacMac>::new_from_slice(key) {
                mac.update(data);
                mac.finalize().into_bytes().to_vec()
            } else {
                Vec::new()
            }
        }
        Pbkdf2Prf::Sha256 => {
            if let Ok(mut mac) = <Hmac<Sha256> as HmacMac>::new_from_slice(key) {
                mac.update(data);
                mac.finalize().into_bytes().to_vec()
            } else {
                Vec::new()
            }
        }
        Pbkdf2Prf::Sha512 => {
            if let Ok(mut mac) = <Hmac<Sha512> as HmacMac>::new_from_slice(key) {
                mac.update(data);
                mac.finalize().into_bytes().to_vec()
            } else {
                Vec::new()
            }
        }
    }
}

pub(super) fn read_der_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), String> {
    let (&tag, rest) = input
        .split_first()
        .ok_or_else(|| "Unexpected end of DER structure.".to_string())?;
    let (&first_len, rest) = rest
        .split_first()
        .ok_or_else(|| "Unexpected end of DER length.".to_string())?;
    let (len, rest) = if first_len < 0x80 {
        (usize::from(first_len), rest)
    } else {
        let num_bytes = usize::from(first_len & 0x7f);
        if num_bytes == 0 || num_bytes > 4 || rest.len() < num_bytes {
            return Err("Invalid DER length encoding.".to_string());
        }
        let mut len = 0usize;
        for &b in &rest[..num_bytes] {
            len = (len << 8) | usize::from(b);
        }
        (len, &rest[num_bytes..])
    };
    if rest.len() < len {
        return Err("DER value truncated.".to_string());
    }
    Ok((tag, &rest[..len], &rest[len..]))
}

pub(super) fn der_uint(bytes: &[u8]) -> Result<u32, String> {
    let trimmed = if bytes.first() == Some(&0) && bytes.len() > 1 {
        &bytes[1..]
    } else {
        bytes
    };
    if trimmed.is_empty() || trimmed.len() > 4 {
        return Err("DER integer out of u32 range.".to_string());
    }
    let mut val = 0u32;
    for &b in trimmed {
        val = (val << 8) | u32::from(b);
    }
    Ok(val)
}

pub(super) fn decrypt_pkcs8_encrypted_pem(
    pem: &str,
    passphrase: &str,
) -> Result<PrivateKeyDer<'static>, String> {
    let mut b64 = String::new();
    let mut in_body = false;
    for raw_line in pem.lines() {
        let line = raw_line.trim();
        if line == "-----BEGIN ENCRYPTED PRIVATE KEY-----" {
            in_body = true;
            continue;
        }
        if line == "-----END ENCRYPTED PRIVATE KEY-----" {
            break;
        }
        if in_body && !line.is_empty() {
            b64.push_str(line);
        }
    }
    let der = base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .map_err(|_| "Invalid base64 in ENCRYPTED PRIVATE KEY PEM.".to_string())?;

    // EncryptedPrivateKeyInfo ::= SEQUENCE { encryptionAlgorithm AlgorithmIdentifier, encryptedData OCTET STRING }
    let (tag, top_body, _) = read_der_tlv(&der)?;
    if tag != 0x30 {
        return Err("Invalid PKCS#8 EncryptedPrivateKeyInfo structure.".to_string());
    }
    let (alg_tag, alg_body, rest) = read_der_tlv(top_body)?;
    if alg_tag != 0x30 {
        return Err("Invalid PKCS#8 encryptionAlgorithm.".to_string());
    }
    let (data_tag, ciphertext, _) = read_der_tlv(rest)?;
    if data_tag != 0x04 {
        return Err("Invalid PKCS#8 encryptedData.".to_string());
    }

    // PBES2 OID: 1.2.840.113549.1.5.13
    const OID_PBES2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05, 0x0d];
    const OID_PBKDF2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05, 0x0c];
    const OID_HMAC_SHA1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x07];
    const OID_HMAC_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x09];
    const OID_HMAC_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x0b];
    const OID_AES128_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x02];
    const OID_AES192_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x16];
    const OID_AES256_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2a];

    let (oid_tag, alg_oid, pbes2_rest) = read_der_tlv(alg_body)?;
    if oid_tag != 0x06 || alg_oid != OID_PBES2 {
        return Err(
            "Unsupported PKCS#8 encryption algorithm (only PBES2 with PBKDF2 and AES-CBC is supported)."
                .to_string(),
        );
    }
    let (p_tag, pbes2_params, _) = read_der_tlv(pbes2_rest)?;
    if p_tag != 0x30 {
        return Err("Invalid PBES2 parameters.".to_string());
    }
    let (kdf_tag, kdf_body, enc_rest) = read_der_tlv(pbes2_params)?;
    if kdf_tag != 0x30 {
        return Err("Invalid PBES2 keyDerivationFunc.".to_string());
    }
    let (enc_tag, enc_body, _) = read_der_tlv(enc_rest)?;
    if enc_tag != 0x30 {
        return Err("Invalid PBES2 encryptionScheme.".to_string());
    }

    // Parse PBKDF2 params.
    let (kdf_oid_tag, kdf_oid, kdf_params_rest) = read_der_tlv(kdf_body)?;
    if kdf_oid_tag != 0x06 || kdf_oid != OID_PBKDF2 {
        return Err("Unsupported PBES2 KDF (only PBKDF2 is supported).".to_string());
    }
    let (kp_tag, kp_body, _) = read_der_tlv(kdf_params_rest)?;
    if kp_tag != 0x30 {
        return Err("Invalid PBKDF2 parameters.".to_string());
    }
    let (salt_tag, salt, kp_rest) = read_der_tlv(kp_body)?;
    if salt_tag != 0x04 {
        return Err("Unsupported PBKDF2 salt encoding.".to_string());
    }
    let (iter_tag, iter_bytes, mut kp_opt) = read_der_tlv(kp_rest)?;
    if iter_tag != 0x02 {
        return Err("Invalid PBKDF2 iterationCount.".to_string());
    }
    let iterations = der_uint(iter_bytes)?;
    if iterations == 0 || iterations > MAX_PBKDF2_ITERATIONS {
        return Err("PBKDF2 iteration count out of safe bounds.".to_string());
    }

    let mut prf = Pbkdf2Prf::Sha1;
    let mut explicit_key_len: Option<usize> = None;
    while !kp_opt.is_empty() {
        let (opt_tag, opt_val, next) = read_der_tlv(kp_opt)?;
        kp_opt = next;
        if opt_tag == 0x02 {
            explicit_key_len = Some(der_uint(opt_val)? as usize);
        } else if opt_tag == 0x30 {
            let (prf_oid_tag, prf_oid, _) = read_der_tlv(opt_val)?;
            if prf_oid_tag == 0x06 {
                prf = if prf_oid == OID_HMAC_SHA1 {
                    Pbkdf2Prf::Sha1
                } else if prf_oid == OID_HMAC_SHA256 {
                    Pbkdf2Prf::Sha256
                } else if prf_oid == OID_HMAC_SHA512 {
                    Pbkdf2Prf::Sha512
                } else {
                    return Err("Unsupported PBKDF2 PRF algorithm.".to_string());
                };
            }
        }
    }

    // Parse AES-CBC encryptionScheme.
    let (enc_oid_tag, enc_oid, iv_rest) = read_der_tlv(enc_body)?;
    if enc_oid_tag != 0x06 {
        return Err("Invalid PBES2 encryptionScheme OID.".to_string());
    }
    let cipher_key_len = if enc_oid == OID_AES128_CBC {
        16
    } else if enc_oid == OID_AES192_CBC {
        24
    } else if enc_oid == OID_AES256_CBC {
        32
    } else {
        return Err(
            "Unsupported PBES2 cipher (only AES-128/192/256-CBC is supported).".to_string(),
        );
    };
    let key_len = explicit_key_len.unwrap_or(cipher_key_len);
    if key_len != cipher_key_len {
        return Err("PBKDF2 key length does not match cipher key length.".to_string());
    }
    let (iv_tag, iv, _) = read_der_tlv(iv_rest)?;
    if iv_tag != 0x04 || iv.len() != 16 {
        return Err("Invalid AES-CBC IV in PKCS#8 encrypted key.".to_string());
    }

    let key = pbkdf2_hmac(prf, passphrase.as_bytes(), salt, iterations, key_len);
    let pkcs8_der = aes_cbc_decrypt(&key, iv, ciphertext)?;
    Ok(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8_der)))
}

// ---------------------------------------------------------------------------
// JSON5 parser for API monitor JSON bodies (`MonitorRequestBody.read`)
// ---------------------------------------------------------------------------

pub(super) const MAX_JSON5_DEPTH: usize = 128;

pub(super) struct Json5Parser<'a> {
    src: &'a str,
    pos: usize,
    depth: usize,
}

pub(crate) fn parse_json5_to_value(input: &str) -> Result<Value, String> {
    let mut parser = Json5Parser {
        src: input,
        pos: 0,
        depth: 0,
    };
    parser.skip_ws_and_comments()?;
    let val = parser.parse_value()?;
    parser.skip_ws_and_comments()?;
    if parser.pos != parser.src.len() {
        return Err("Unexpected trailing characters in JSON5 input".to_string());
    }
    Ok(val)
}

impl<'a> Json5Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), String> {
        loop {
            while let Some(ch) = self.peek() {
                if ch.is_whitespace() || ch == '\u{FEFF}' || ch == '\u{2028}' || ch == '\u{2029}' {
                    self.bump();
                } else {
                    break;
                }
            }
            if self.rest().starts_with("//") {
                self.pos += 2;
                while let Some(ch) = self.bump() {
                    if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                        break;
                    }
                }
                continue;
            }
            if self.rest().starts_with("/*") {
                self.pos += 2;
                let Some(end_rel) = self.rest().find("*/") else {
                    return Err("Unterminated block comment in JSON5".to_string());
                };
                self.pos += end_rel + 2;
                continue;
            }
            break;
        }
        Ok(())
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.depth += 1;
        if self.depth > MAX_JSON5_DEPTH {
            return Err("JSON5 nesting depth exceeded".to_string());
        }
        let res = match self.peek() {
            Some('{') => self.parse_object(),
            Some('[') => self.parse_array(),
            Some('"' | '\'') => self.parse_string().map(Value::String),
            Some('t') if self.rest().starts_with("true") => {
                self.pos += 4;
                Ok(Value::Bool(true))
            }
            Some('f') if self.rest().starts_with("false") => {
                self.pos += 5;
                Ok(Value::Bool(false))
            }
            Some('n') if self.rest().starts_with("null") => {
                self.pos += 4;
                Ok(Value::Null)
            }
            Some('+' | '-' | '.' | '0'..='9') => self.parse_number(),
            _ => Err("Unexpected token in JSON5".to_string()),
        };
        self.depth -= 1;
        res
    }

    fn parse_object(&mut self) -> Result<Value, String> {
        self.bump(); // '{'
        self.skip_ws_and_comments()?;
        let mut map = Map::new();
        if self.peek() == Some('}') {
            self.bump();
            return Ok(Value::Object(map));
        }
        loop {
            self.skip_ws_and_comments()?;
            if self.peek() == Some('}') {
                self.bump();
                break;
            }
            let key = match self.peek() {
                Some('"' | '\'') => self.parse_string()?,
                _ => self.parse_identifier()?,
            };
            self.skip_ws_and_comments()?;
            if self.bump() != Some(':') {
                return Err("Expected ':' after object key in JSON5".to_string());
            }
            self.skip_ws_and_comments()?;
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(',') => {
                    self.bump();
                    self.skip_ws_and_comments()?;
                    if self.peek() == Some('}') {
                        self.bump();
                        break;
                    }
                }
                Some('}') => {
                    self.bump();
                    break;
                }
                _ => return Err("Expected ',' or '}' in JSON5 object".to_string()),
            }
        }
        Ok(Value::Object(map))
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.bump(); // '['
        self.skip_ws_and_comments()?;
        let mut items = Vec::new();
        if self.peek() == Some(']') {
            self.bump();
            return Ok(Value::Array(items));
        }
        loop {
            self.skip_ws_and_comments()?;
            if self.peek() == Some(']') {
                self.bump();
                break;
            }
            items.push(self.parse_value()?);
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(',') => {
                    self.bump();
                    self.skip_ws_and_comments()?;
                    if self.peek() == Some(']') {
                        self.bump();
                        break;
                    }
                }
                Some(']') => {
                    self.bump();
                    break;
                }
                _ => return Err("Expected ',' or ']' in JSON5 array".to_string()),
            }
        }
        Ok(Value::Array(items))
    }

    fn parse_identifier(&mut self) -> Result<String, String> {
        let mut ident = String::new();
        let Some(first) = self.peek() else {
            return Err("Expected identifier key in JSON5 object".to_string());
        };
        if !(first.is_alphabetic() || first == '_' || first == '$') {
            return Err("Invalid unquoted key in JSON5 object".to_string());
        }
        while let Some(ch) = self.peek() {
            if ch.is_alphanumeric() || ch == '_' || ch == '$' {
                ident.push(ch);
                self.bump();
            } else {
                break;
            }
        }
        Ok(ident)
    }

    fn parse_hex_digits(&mut self, count: usize) -> Result<u32, String> {
        let mut val = 0u32;
        for _ in 0..count {
            let ch = self
                .bump()
                .ok_or_else(|| "Truncated hex escape in JSON5 string".to_string())?;
            let digit = ch
                .to_digit(16)
                .ok_or_else(|| "Invalid hex digit in JSON5 escape".to_string())?;
            val = (val << 4) | digit;
        }
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        let quote = self
            .bump()
            .ok_or_else(|| "Expected string opening quote".to_string())?;
        let mut out = String::new();
        while let Some(ch) = self.bump() {
            if ch == quote {
                return Ok(out);
            }
            if ch == '\\' {
                let esc = self
                    .bump()
                    .ok_or_else(|| "Unterminated escape in JSON5 string".to_string())?;
                match esc {
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    '\'' => out.push('\''),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'v' => out.push('\u{000B}'),
                    '0' => out.push('\0'),
                    '\n' | '\u{2028}' | '\u{2029}' => {
                        // JSON5 line continuation
                    }
                    '\r' => {
                        if self.peek() == Some('\n') {
                            self.bump();
                        }
                    }
                    'x' => {
                        let code = self.parse_hex_digits(2)?;
                        if let Some(c) = char::from_u32(code) {
                            out.push(c);
                        }
                    }
                    'u' => {
                        let code = self.parse_hex_digits(4)?;
                        if (0xD800..=0xDBFF).contains(&code) && self.rest().starts_with("\\u") {
                            self.pos += 2;
                            let low = self.parse_hex_digits(4)?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                let combined = 0x10000 + (((code - 0xD800) << 10) | (low - 0xDC00));
                                let c = char::from_u32(combined)
                                    .ok_or_else(|| "Invalid surrogate pair in JSON5".to_string())?;
                                out.push(c);
                            } else {
                                return Err("Invalid low surrogate in JSON5".to_string());
                            }
                        } else {
                            let c = char::from_u32(code)
                                .ok_or_else(|| "Invalid unicode escape in JSON5".to_string())?;
                            out.push(c);
                        }
                    }
                    other => out.push(other),
                }
            } else if ch == '\n' || ch == '\r' {
                return Err("Unescaped newline in JSON5 string".to_string());
            } else {
                out.push(ch);
            }
        }
        Err("Unterminated string in JSON5".to_string())
    }

    fn parse_number(&mut self) -> Result<Value, String> {
        let sign = match self.peek() {
            Some('+') => {
                self.bump();
                1i8
            }
            Some('-') => {
                self.bump();
                -1i8
            }
            _ => 1i8,
        };
        if self.rest().starts_with("0x") || self.rest().starts_with("0X") {
            self.pos += 2;
            let start = self.pos;
            while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                self.bump();
            }
            if self.pos == start {
                return Err("Invalid hex literal in JSON5".to_string());
            }
            let hex_digits = &self.src[start..self.pos];
            let unsigned = u64::from_str_radix(hex_digits, 16)
                .map_err(|_| "Hex literal overflow in JSON5".to_string())?;
            if sign < 0 {
                let signed = -(unsigned as i128);
                if let Ok(v) = i64::try_from(signed) {
                    return Ok(Value::Number(Number::from(v)));
                }
                let f = signed as f64;
                return Number::from_f64(f)
                    .map(Value::Number)
                    .ok_or_else(|| "Non-finite hex number in JSON5".to_string());
            }
            return Ok(Value::Number(Number::from(unsigned)));
        }

        let start = self.pos;
        let mut saw_digit = false;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            saw_digit = true;
            self.bump();
        }
        let mut is_float = false;
        if self.peek() == Some('.') {
            is_float = true;
            self.bump();
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                saw_digit = true;
                self.bump();
            }
        }
        if !saw_digit {
            return Err("Invalid number in JSON5".to_string());
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            is_float = true;
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            let exp_start = self.pos;
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.bump();
            }
            if self.pos == exp_start {
                return Err("Missing exponent digits in JSON5 number".to_string());
            }
        }
        let raw = &self.src[start..self.pos];
        let mut normalized = String::with_capacity(raw.len() + 3);
        if sign < 0 {
            normalized.push('-');
        }
        if raw.starts_with('.') {
            normalized.push('0');
        }
        normalized.push_str(raw);
        if raw.ends_with('.') {
            normalized.push('0');
        }
        if !is_float {
            if let Ok(i) = normalized.parse::<i64>() {
                return Ok(Value::Number(Number::from(i)));
            }
            if sign > 0 {
                if let Ok(u) = normalized.parse::<u64>() {
                    return Ok(Value::Number(Number::from(u)));
                }
            }
        }
        let f: f64 = normalized
            .parse()
            .map_err(|_| "Invalid float in JSON5".to_string())?;
        Number::from_f64(f)
            .map(Value::Number)
            .ok_or_else(|| "Non-finite number in JSON5".to_string())
    }
}

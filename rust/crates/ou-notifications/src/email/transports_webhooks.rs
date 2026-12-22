use super::*;

// ============================================================================
// 5. AWS SigV4 + Remaining 6 HTTP Email Transports
// ============================================================================

pub(super) fn hmac_sha256(key: &[u8], data: &[u8]) -> lc_hmac::Tag {
    lc_hmac::sign(&lc_hmac::Key::new(lc_hmac::HMAC_SHA256, key), data)
}

/// A request header's value, or a validation error naming why it cannot be one
/// (a line break or another control character in a credential).
pub(super) fn header_value(raw: &str) -> Result<HeaderValue, EmailError> {
    HeaderValue::from_str(raw).map_err(|e| EmailError::Validation(e.to_string()))
}

/// Computes AWS Signature Version 4 headers (`Authorization`, `x-amz-date`,
/// `x-amz-content-sha256`, optional `x-amz-security-token`) for any AWS service.
#[allow(clippy::too_many_arguments)]
pub fn sign_aws_sigv4(
    method: &str,
    url: &str,
    region: &str,
    service: &str,
    access_key_id: &str,
    secret_access_key: &str,
    session_token: Option<&str>,
    body: &[u8],
    now: DateTime<Utc>,
) -> Result<HeaderMap, EmailError> {
    sign_aws_sigv4_with_headers(
        method,
        url,
        region,
        service,
        access_key_id,
        secret_access_key,
        session_token,
        &[],
        body,
        now,
    )
}

/// Computes AWS Signature Version 4 headers while also signing `extra_headers`
/// (such as `x-amz-expected-bucket-owner`, `x-amz-account-id`, `x-amz-target`,
/// or `content-type`) and returning them in the resulting [`HeaderMap`].
#[allow(clippy::too_many_arguments)]
pub fn sign_aws_sigv4_with_headers(
    method: &str,
    url: &str,
    region: &str,
    service: &str,
    access_key_id: &str,
    secret_access_key: &str,
    session_token: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: &[u8],
    now: DateTime<Utc>,
) -> Result<HeaderMap, EmailError> {
    let parsed = Url::parse(url).map_err(|e| EmailError::Validation(e.to_string()))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| EmailError::Validation("AWS URL missing host".to_owned()))?;
    let host_header = match parsed.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_owned(),
    };
    let decoded_path = parsed
        .path()
        .split('/')
        .map(|segment| percent_encoding::percent_decode_str(segment).decode_utf8_lossy())
        .collect::<Vec<_>>()
        .join("/");
    let query_owned: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let query: Vec<(&str, &str)> = query_owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    if let Some(tok) = session_token {
        let _ = header_value(tok)?;
    }

    let payload_hash = sha256_hex(body);
    let mut extra_owned: Vec<(String, String)> = Vec::with_capacity(extra_headers.len() + 1);
    for (name, value) in extra_headers {
        let lower = name.trim().to_ascii_lowercase();
        if lower.is_empty()
            || matches!(
                lower.as_str(),
                "host"
                    | "authorization"
                    | "x-amz-date"
                    | "x-amz-content-sha256"
                    | "x-amz-security-token"
            )
        {
            continue;
        }
        let _ = HeaderName::from_bytes(lower.as_bytes())
            .map_err(|e| EmailError::Validation(e.to_string()))?;
        let trimmed = value.trim();
        let _ = header_value(trimmed)?;
        if let Some(existing) = extra_owned.iter_mut().find(|(n, _)| *n == lower) {
            existing.1 = trimmed.to_owned();
        } else {
            extra_owned.push((lower, trimmed.to_owned()));
        }
    }
    extra_owned.push(("x-amz-content-sha256".to_owned(), payload_hash));
    let sign_headers: Vec<(&str, &str)> = extra_owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    let signed = sign_aws_request(&AwsSignInput {
        method,
        host: &host_header,
        path: &decoded_path,
        query: &query,
        headers: &sign_headers,
        body,
        access_key_id,
        secret_access_key,
        session_token,
        region,
        service,
        now,
    });

    let mut headers = HeaderMap::new();
    for (name, value) in signed {
        let header_name = HeaderName::from_bytes(name.to_ascii_lowercase().as_bytes())
            .map_err(|e| EmailError::Validation(e.to_string()))?;
        headers.insert(header_name, header_value(&value)?);
    }
    Ok(headers)
}

// ============================================================================
// 6. Delivery Event Webhook Verifiers (SendGrid, Mailgun, Postmark, Resend, SES/SNS)
// ============================================================================

/// Outcome of verifying an inbound email provider delivery event webhook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailEventVerification {
    /// Whether the webhook passed cryptographic / auth verification.
    pub verified: bool,
    /// Human-readable refusal reason when `verified == false`.
    pub message: Option<String>,
}

impl EmailEventVerification {
    pub(super) fn ok() -> Self {
        Self {
            verified: true,
            message: None,
        }
    }

    pub(super) fn refused(msg: impl Into<String>) -> Self {
        Self {
            verified: false,
            message: Some(msg.into()),
        }
    }
}

pub(super) fn ct_eq_secret(presented: &str, saved: &str) -> bool {
    ou_crypto::timing_safe_equal(presented, saved)
}

pub(super) fn decode_pem_block(pem: &str, label_substr: &str) -> Result<Vec<u8>, EmailError> {
    let mut in_block = false;
    let mut b64 = String::new();
    for line in pem.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("-----BEGIN ") && trimmed.contains(label_substr) {
            in_block = true;
            continue;
        }
        if trimmed.starts_with("-----END ") && in_block {
            break;
        }
        if in_block {
            b64.push_str(trimmed);
        }
    }
    if b64.is_empty() {
        return Err(EmailError::Validation(format!(
            "PEM missing {label_substr} block"
        )));
    }
    STANDARD
        .decode(&b64)
        .map_err(|e| EmailError::Validation(format!("invalid PEM base64: {e}")))
}

/// Minimal bounds-checked ASN.1 DER TLV parser returning `(tag, content_slice, rest_after_tlv)`.
pub(super) fn der_read_tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *input.first()?;
    let len_byte = *input.get(1)?;
    let (len, header_len) = if len_byte < 0x80 {
        (usize::from(len_byte), 2usize)
    } else {
        let num_bytes = usize::from(len_byte & 0x7f);
        if num_bytes == 0 || num_bytes > 4 || input.len() < 2 + num_bytes {
            return None;
        }
        let mut l = 0usize;
        for &b in &input[2..2 + num_bytes] {
            l = (l << 8) | usize::from(b);
        }
        (l, 2 + num_bytes)
    };
    let end = header_len.checked_add(len)?;
    if end > input.len() {
        return None;
    }
    Some((tag, &input[header_len..end], &input[end..]))
}

/// Extracts the `BIT STRING` public key bytes from a DER-encoded `SubjectPublicKeyInfo`.
pub fn extract_spki_bitstring(spki_der: &[u8]) -> Option<&[u8]> {
    let (seq_tag, seq_body, _) = der_read_tlv(spki_der)?;
    if seq_tag != 0x30 {
        return None;
    }
    let (alg_tag, _, rest) = der_read_tlv(seq_body)?;
    if alg_tag != 0x30 {
        return None;
    }
    let (bit_tag, bit_body, _) = der_read_tlv(rest)?;
    if bit_tag != 0x03 || bit_body.len() < 2 || bit_body[0] != 0 {
        return None;
    }
    Some(&bit_body[1..])
}

/// Extracts the `SubjectPublicKeyInfo` `BIT STRING` bytes from a DER-encoded X.509 Certificate.
pub fn extract_x509_cert_public_key_bitstring(cert_der: &[u8]) -> Option<&[u8]> {
    let (cert_tag, cert_body, _) = der_read_tlv(cert_der)?;
    let (tbs_tag, mut tbs_rest, _) = der_read_tlv(cert_body)?;
    if cert_tag != 0x30 || tbs_tag != 0x30 {
        return None;
    }
    // An optional `[0] EXPLICIT version` (absent in a v1 certificate), then
    // serialNumber, signature, issuer, validity and subject come before the key.
    let skipped = if tbs_rest.first() == Some(&0xA0) {
        6
    } else {
        5
    };
    for _ in 0..skipped {
        tbs_rest = der_read_tlv(tbs_rest)?.2;
    }
    extract_spki_bitstring(tbs_rest)
}

/// Verifies SendGrid Signed Event Webhook (ECDSA P-256 SHA-256 over `timestamp + raw_body`).
pub fn verify_sendgrid_event(
    verification_key: &str,
    signature_b64: Option<&str>,
    timestamp: Option<&str>,
    raw_body: &str,
) -> EmailEventVerification {
    let (Some(sig_raw), Some(ts_raw)) = (signature_b64, timestamp) else {
        return EmailEventVerification::refused("SendGrid signature headers are missing.");
    };
    let key_trimmed = verification_key.trim();
    if key_trimmed.is_empty() || key_trimmed.len() > MAX_SIGNED_TEXT_LENGTH {
        return EmailEventVerification::refused("Invalid SendGrid verification key.");
    }
    let spki_der = if key_trimmed.contains("BEGIN PUBLIC KEY") {
        match decode_pem_block(key_trimmed, "PUBLIC KEY") {
            Ok(d) => d,
            Err(_) => return EmailEventVerification::refused("Invalid SendGrid PEM public key."),
        }
    } else {
        let compact: String = key_trimmed.chars().filter(|c| !c.is_whitespace()).collect();
        match STANDARD.decode(&compact) {
            Ok(d) => d,
            Err(_) => {
                return EmailEventVerification::refused("Invalid SendGrid base64 public key.")
            }
        }
    };
    let Some(ec_point) = extract_spki_bitstring(&spki_der) else {
        return EmailEventVerification::refused("SendGrid verification key is not valid SPKI.");
    };
    let sig_trimmed = sig_raw.trim();
    if sig_trimmed.len() > MAX_SIGNED_TEXT_LENGTH {
        return EmailEventVerification::refused("SendGrid signature header is too long.");
    }
    let Ok(sig_bytes) = STANDARD.decode(sig_trimmed) else {
        return EmailEventVerification::refused("SendGrid signature is not valid base64.");
    };

    let signed_payload = format!("{}{raw_body}", ts_raw.trim());
    let pub_key = UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, ec_point);
    if pub_key
        .verify(signed_payload.as_bytes(), &sig_bytes)
        .is_ok()
    {
        EmailEventVerification::ok()
    } else {
        EmailEventVerification::refused("SendGrid ECDSA signature mismatch.")
    }
}

/// Verifies Mailgun webhook `signature: { timestamp, token, signature }` (HMAC-SHA256 hex).
pub fn verify_mailgun_event(signing_key: &str, body: &Value) -> EmailEventVerification {
    let Some(sig_obj) = body.get("signature").and_then(Value::as_object) else {
        return EmailEventVerification::refused("Mailgun event missing signature object.");
    };
    let (Some(ts), Some(tok), Some(sig_hex)) = (
        sig_obj.get("timestamp").and_then(Value::as_str),
        sig_obj.get("token").and_then(Value::as_str),
        sig_obj.get("signature").and_then(Value::as_str),
    ) else {
        return EmailEventVerification::refused("Mailgun signature fields missing.");
    };
    if ts.len() + tok.len() > MAX_SIGNED_TEXT_LENGTH || sig_hex.len() != 64 {
        return EmailEventVerification::refused("Malformed Mailgun signature.");
    }
    let Ok(presented) = hex::decode(sig_hex) else {
        return EmailEventVerification::refused("Mailgun signature is not valid hex.");
    };
    let expected = hmac_sha256(
        signing_key.trim().as_bytes(),
        format!("{ts}{tok}").as_bytes(),
    );
    if ou_crypto::constant_time_eq_bytes(&presented, expected.as_ref()) {
        EmailEventVerification::ok()
    } else {
        EmailEventVerification::refused("Mailgun signature mismatch.")
    }
}

/// Verifies Postmark HTTP Basic Auth webhook credentials in constant time.
pub fn verify_postmark_event(
    username: &str,
    password: &str,
    authorization_header: Option<&str>,
) -> EmailEventVerification {
    let raw = authorization_header.unwrap_or("").trim();
    if raw.len() > MAX_SIGNED_TEXT_LENGTH {
        return EmailEventVerification::refused("Postmark Authorization header too long.");
    }
    let Some(b64_part) = raw
        .strip_prefix("Basic ")
        .or_else(|| raw.strip_prefix("basic "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return EmailEventVerification::refused("Missing Postmark Basic Authorization header.");
    };
    let Ok(decoded_bytes) = STANDARD.decode(b64_part) else {
        return EmailEventVerification::refused("Invalid Basic Authorization base64.");
    };
    let Ok(decoded) = String::from_utf8(decoded_bytes) else {
        return EmailEventVerification::refused("Invalid Basic Authorization UTF-8.");
    };
    let Some((u, p)) = decoded.split_once(':') else {
        return EmailEventVerification::refused("Basic Authorization missing colon.");
    };
    let u_ok = ct_eq_secret(u, username);
    let p_ok = ct_eq_secret(p, password);
    if u_ok && p_ok {
        EmailEventVerification::ok()
    } else {
        EmailEventVerification::refused("Postmark Basic Authorization mismatch.")
    }
}

/// Verifies Resend / Svix webhook (`whsec_` HMAC-SHA256 ±300s).
pub fn verify_resend_event(
    signing_secret: &str,
    svix_id: &str,
    svix_timestamp: &str,
    svix_signature: &str,
    raw_body: &[u8],
    now_secs: i64,
) -> EmailEventVerification {
    if verify_standard_webhook(
        signing_secret,
        svix_id,
        svix_timestamp,
        svix_signature,
        raw_body,
        now_secs,
        DEFAULT_TIMESTAMP_TOLERANCE_SECS,
    ) {
        EmailEventVerification::ok()
    } else {
        EmailEventVerification::refused("Resend Svix webhook signature verification failed.")
    }
}

pub(super) fn is_amazon_sns_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("sns.") else {
        return false;
    };
    let region = if let Some(r) = rest.strip_suffix(".amazonaws.com") {
        r
    } else if let Some(r) = rest.strip_suffix(".amazonaws.com.cn") {
        r
    } else {
        return false;
    };
    !region.is_empty()
        && region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Validates Amazon SNS `SigningCertURL` against strict host & path rules.
pub fn is_valid_sns_signing_cert_url(raw_url: &str) -> bool {
    if raw_url.len() > 2_048 {
        return false;
    }
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return false;
    }
    if !parsed.host_str().is_some_and(is_amazon_sns_host) {
        return false;
    }
    let path = parsed.path();
    let Some(middle) = path
        .strip_prefix("/SimpleNotificationService-")
        .and_then(|p| p.strip_suffix(".pem"))
    else {
        return false;
    };
    !middle.is_empty() && middle.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Validates Amazon SNS `SubscribeURL` for `SubscriptionConfirmation` host/topic guard.
pub fn is_valid_sns_subscribe_url(raw_url: &str, topic_arn: &str) -> bool {
    if raw_url.len() > 4_096 {
        return false;
    }
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.fragment().is_some()
        || parsed.path() != "/"
    {
        return false;
    }
    if !parsed.host_str().is_some_and(is_amazon_sns_host) {
        return false;
    }
    let mut action_ok = false;
    let mut topic_ok = false;
    let mut token_ok = false;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "Action" => action_ok = v == "ConfirmSubscription",
            "TopicArn" => topic_ok = v == topic_arn,
            "Token" => token_ok = !v.is_empty(),
            _ => {}
        }
    }
    action_ok && topic_ok && token_ok
}

/// Builds the canonical AWS SNS string-to-sign for `Notification` and
/// `SubscriptionConfirmation` / `UnsubscribeConfirmation` messages.
pub fn sns_canonical_string_to_sign(message: &Value) -> Option<String> {
    let msg_type = message.get("Type").and_then(Value::as_str)?;
    let fields: &[&str] = match msg_type {
        "Notification" => &[
            "Message",
            "MessageId",
            "Subject",
            "Timestamp",
            "TopicArn",
            "Type",
        ],
        "SubscriptionConfirmation" | "UnsubscribeConfirmation" => &[
            "Message",
            "MessageId",
            "SubscribeURL",
            "Timestamp",
            "Token",
            "TopicArn",
            "Type",
        ],
        _ => return None,
    };

    let mut out = String::new();
    for &field in fields {
        match message.get(field) {
            None if field == "Subject" => continue,
            Some(Value::String(s)) => {
                out.push_str(field);
                out.push('\n');
                out.push_str(s);
                out.push('\n');
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Verifies an Amazon SES/SNS webhook payload (TopicArn allowlist, strict
/// `SigningCertURL`, RSA-SHA1 / RSA-SHA256 canonical signature, and
/// `SubscriptionConfirmation` host guard).
pub fn verify_amazon_sns_event<F>(
    message: &Value,
    allowed_topic_arns: &[String],
    mut read_certificate_pem: F,
) -> EmailEventVerification
where
    F: FnMut(&str) -> Result<String, String>,
{
    verify_sns_message(message, allowed_topic_arns, &mut read_certificate_pem)
}

/// [`verify_amazon_sns_event`] for any certificate reader, compiled once.
pub(super) fn verify_sns_message(
    message: &Value,
    allowed_topic_arns: &[String],
    read_certificate_pem: &mut dyn FnMut(&str) -> Result<String, String>,
) -> EmailEventVerification {
    let Some(topic_arn) = message.get("TopicArn").and_then(Value::as_str) else {
        return EmailEventVerification::refused("SNS message missing TopicArn.");
    };
    if !allowed_topic_arns.iter().any(|t| t == topic_arn) {
        return EmailEventVerification::refused("SNS TopicArn is not allowlisted.");
    }
    if message.get("Type").and_then(Value::as_str) == Some("SubscriptionConfirmation") {
        let sub_url = message
            .get("SubscribeURL")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !is_valid_sns_subscribe_url(sub_url, topic_arn) {
            return EmailEventVerification::refused(
                "SNS SubscribeURL is not a valid Amazon SNS confirmation URL for this TopicArn.",
            );
        }
    }

    let Some(string_to_sign) = sns_canonical_string_to_sign(message) else {
        return EmailEventVerification::refused("SNS message missing required signed fields.");
    };
    let Some(sig_b64) = message.get("Signature").and_then(Value::as_str) else {
        return EmailEventVerification::refused("SNS message missing Signature.");
    };
    let Some(version) = message.get("SignatureVersion").and_then(Value::as_str) else {
        return EmailEventVerification::refused("SNS message missing SignatureVersion.");
    };
    if version != "1" && version != "2" {
        return EmailEventVerification::refused("Unsupported SNS SignatureVersion.");
    }
    let Some(cert_url) = message.get("SigningCertURL").and_then(Value::as_str) else {
        return EmailEventVerification::refused("SNS message missing SigningCertURL.");
    };
    if !is_valid_sns_signing_cert_url(cert_url) {
        return EmailEventVerification::refused("SNS SigningCertURL is not an Amazon SNS host.");
    }

    let pem = match read_certificate_pem(cert_url) {
        Ok(p) => p,
        Err(e) => return EmailEventVerification::refused(format!("Failed reading SNS cert: {e}")),
    };
    let rsa_der = if pem.contains("BEGIN CERTIFICATE") {
        let Ok(cert_der) = decode_pem_block(&pem, "CERTIFICATE") else {
            return EmailEventVerification::refused("Malformed SNS X.509 certificate PEM.");
        };
        match extract_x509_cert_public_key_bitstring(&cert_der) {
            Some(bits) => bits.to_vec(),
            None => {
                return EmailEventVerification::refused(
                    "Could not extract public key from SNS X.509 certificate.",
                )
            }
        }
    } else if pem.contains("BEGIN PUBLIC KEY") {
        let Ok(spki_der) = decode_pem_block(&pem, "PUBLIC KEY") else {
            return EmailEventVerification::refused("Malformed SNS SPKI PEM.");
        };
        match extract_spki_bitstring(&spki_der) {
            Some(bits) => bits.to_vec(),
            None => return EmailEventVerification::refused("Malformed SNS SPKI key."),
        }
    } else {
        return EmailEventVerification::refused("SNS certificate PEM missing header.");
    };

    let Ok(sig_bytes) = STANDARD.decode(sig_b64.trim()) else {
        return EmailEventVerification::refused("Invalid SNS signature base64.");
    };
    let alg = if version == "2" {
        &RSA_PKCS1_2048_8192_SHA256
    } else {
        &RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY
    };
    let verifier = UnparsedPublicKey::new(alg, rsa_der);
    if verifier
        .verify(string_to_sign.as_bytes(), &sig_bytes)
        .is_ok()
    {
        EmailEventVerification::ok()
    } else {
        EmailEventVerification::refused("SNS RSA signature verification failed.")
    }
}

// ============================================================================
// 7. BroadcastEmail (Batches of 100)
// ============================================================================

/// Summary returned by [`send_broadcast_email`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BroadcastEmailSummary {
    /// Total recipient emails processed.
    pub total: usize,
    /// Number of batches of size `<= 100`.
    pub batches: usize,
    /// Successfully sent count.
    pub delivered: usize,
    /// Failed recipient addresses with error reasons.
    pub failures: Vec<(String, String)>,
}

/// Sends a broadcast email to `recipients` in batches of [`BROADCAST_EMAIL_BATCH_SIZE`] (`100`).
pub async fn send_broadcast_email(
    transport: &dyn MailTransport,
    template_message: &EmailMessage,
    recipients: &[String],
    carried_logos: &[EmailOwnImage],
) -> BroadcastEmailSummary {
    let mut delivered = 0usize;
    let mut failures = Vec::new();
    let mut batches = 0usize;

    for chunk in recipients.chunks(BROADCAST_EMAIL_BATCH_SIZE) {
        batches += 1;
        for recipient in chunk {
            let mut msg = template_message.clone();
            msg.to = recipient.clone();
            match send_even_without_images(transport, &msg, carried_logos).await {
                Ok(_) => delivered += 1,
                Err(e) => failures.push((recipient.clone(), e.to_string())),
            }
        }
    }

    BroadcastEmailSummary {
        total: recipients.len(),
        batches,
        delivered,
        failures,
    }
}

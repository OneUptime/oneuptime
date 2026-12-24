use super::*;
use crate::custom_channel::CUSTOM_CHANNEL_USER_AGENT;
use crate::no_answer::WhyNoAnswer;
use ou_runtime::job_places::WaitsOutside;
use rustls::CertificateError as Problem;

// ============================================================================
// 6. UnifiedPush RFC 8291 + RFC 8188 (`aes128gcm`) using `aws-lc-rs`
// ============================================================================

/// Validated UnifiedPush subscription JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedPushSubscription {
    /// Push distributor endpoint URL (`http` or `https`, no credentials).
    pub endpoint: String,
    /// Uncompressed 65-byte P-256 public key (base64url).
    pub p256dh: String,
    /// 16-byte authentication secret (base64url).
    pub auth: String,
    /// Optional distributor name.
    pub distributor: Option<String>,
}

/// Generated UnifiedPush device P-256 ECDH keypair + 16-byte auth secret.
#[derive(Debug)]
pub struct UnifiedPushDeviceKeys {
    /// Private ECDH key held by the user agent.
    pub(super) private_key: PrivateKey,
    /// Uncompressed 65-byte P-256 public key (`0x04 || X || Y`).
    pub public_key: Vec<u8>,
    /// 16-byte random authentication secret.
    pub auth_secret: [u8; AUTH_SECRET_LEN],
    /// Base64url-encoded `p256dh`.
    pub p256dh: String,
    /// Base64url-encoded `auth`.
    pub auth: String,
}

impl UnifiedPushDeviceKeys {
    /// Generates a fresh P-256 ECDH keypair and 16-byte auth secret via `aws-lc-rs`.
    pub fn generate() -> Result<Self, MessagingError> {
        let private_key = PrivateKey::generate(&ECDH_P256).map_err(crypto_error)?;
        let public_key = private_key
            .compute_public_key()
            .map_err(crypto_error)?
            .as_ref()
            .to_vec();
        let mut auth_secret = [0u8; AUTH_SECRET_LEN];
        SystemRandom::new()
            .fill(&mut auth_secret)
            .map_err(crypto_error)?;
        let p256dh = URL_SAFE_NO_PAD.encode(&public_key);
        let auth = URL_SAFE_NO_PAD.encode(auth_secret);
        Ok(Self {
            private_key,
            public_key,
            auth_secret,
            p256dh,
            auth,
        })
    }

    /// Decrypts an RFC 8291 + RFC 8188 `aes128gcm` payload encrypted for this device.
    pub fn decrypt_rfc8291_aes128gcm(&self, ciphertext: &[u8]) -> Result<Vec<u8>, MessagingError> {
        if ciphertext.len() <= AES_128_GCM_HEADER_LEN + 16 {
            return Err(MessagingError::Validation(
                "RFC 8291 ciphertext is truncated".to_owned(),
            ));
        }
        let salt = &ciphertext[..SALT_LEN];
        let id_len = usize::from(ciphertext[SALT_LEN + 4]);
        if id_len != UNCOMPRESSED_P256_PUB_LEN {
            return Err(MessagingError::Validation(
                "RFC 8291 key identifier must be 65-byte uncompressed P-256 key".to_owned(),
            ));
        }
        let as_pub = &ciphertext[SALT_LEN + 5..AES_128_GCM_HEADER_LEN];
        let mut buf = ciphertext[AES_128_GCM_HEADER_LEN..].to_vec();

        let ecdh_secret = agree(
            &self.private_key,
            UnparsedPublicKey::new(&ECDH_P256, as_pub),
            MessagingError::Crypto("ECDH agreement failed".to_owned()),
            |shared| Ok(shared.to_vec()),
        )?;

        let (cek, nonce_bytes) = derive_rfc8291_cek_and_nonce(
            &self.auth_secret,
            &ecdh_secret,
            &self.public_key,
            as_pub,
            salt,
        );

        let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &cek).map_err(crypto_error)?);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let decrypted = key
            .open_in_place(nonce, Aad::empty(), &mut buf)
            .map_err(crypto_error)?;

        // Strip trailing 0x00 padding and verify final 0x02 record delimiter.
        let mut end = decrypted.len();
        while end > 0 && decrypted[end - 1] == 0x00 {
            end -= 1;
        }
        if end == 0 || decrypted[end - 1] != 0x02 {
            return Err(MessagingError::Crypto(
                "RFC 8291 decrypted record missing 0x02 delimiter".to_owned(),
            ));
        }
        Ok(decrypted[..end - 1].to_vec())
    }
}

/// HKDF-SHA256 extract (RFC 5869 §2.2): `HMAC-SHA256(salt, ikm)`.
pub(super) fn hkdf_extract_sha256(salt: &[u8], ikm: &[u8]) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, salt), ikm)
}

/// HKDF-SHA256 expand (RFC 5869 §2.3) to at most one block (`len <= 32`).
pub(super) fn hkdf_expand_sha256(prk: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let mut context = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, prk));
    context.update(info);
    context.update(&[0x01]);
    context.sign().as_ref()[..len].to_vec()
}

pub(super) fn derive_rfc8291_cek_and_nonce(
    auth_secret: &[u8],
    ecdh_secret: &[u8],
    ua_pub: &[u8],
    as_pub: &[u8],
    salt: &[u8],
) -> ([u8; 16], [u8; 12]) {
    let prk_key = hkdf_extract_sha256(auth_secret, ecdh_secret);
    let mut key_info = Vec::with_capacity(WEBPUSH_INFO_PREFIX.len() + ua_pub.len() + as_pub.len());
    key_info.extend_from_slice(WEBPUSH_INFO_PREFIX);
    key_info.extend_from_slice(ua_pub);
    key_info.extend_from_slice(as_pub);
    let ikm = hkdf_expand_sha256(prk_key.as_ref(), &key_info, 32);

    let prk = hkdf_extract_sha256(salt, &ikm);
    let cek_vec = hkdf_expand_sha256(prk.as_ref(), CEK_INFO, 16);
    let nonce_vec = hkdf_expand_sha256(prk.as_ref(), NONCE_INFO, 12);

    let mut cek = [0u8; 16];
    let mut nonce = [0u8; 12];
    cek.copy_from_slice(&cek_vec);
    nonce.copy_from_slice(&nonce_vec);
    (cek, nonce)
}

pub(super) fn decode_base64url(value: &str, label: &str) -> Result<Vec<u8>, MessagingError> {
    let trimmed = value.trim().trim_end_matches('=');
    if trimmed.is_empty() {
        return Err(MessagingError::Validation(format!(
            "UnifiedPush {label} must not be empty"
        )));
    }
    URL_SAFE_NO_PAD
        .decode(trimmed)
        .map_err(|_| MessagingError::Validation(format!("UnifiedPush {label} must be base64url")))
}

/// Strictly parses and validates a UnifiedPush subscription JSON blob (URL,
/// uncompressed 65-byte P-256 point verified on curve, 16-byte auth secret).
pub fn parse_unified_push_subscription(
    raw_json: &str,
) -> Result<UnifiedPushSubscription, MessagingError> {
    let parsed: Value = serde_json::from_str(raw_json).map_err(|_| {
        MessagingError::Validation("UnifiedPush subscription must be valid JSON".to_owned())
    })?;
    let endpoint = parsed
        .get("endpoint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            MessagingError::Validation("UnifiedPush subscription missing endpoint".to_owned())
        })?;
    let url = Url::parse(endpoint).map_err(|_| {
        MessagingError::Validation("UnifiedPush endpoint is not a valid URL".to_owned())
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(MessagingError::Validation(
            "UnifiedPush endpoint must use http or https".to_owned(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(MessagingError::Validation(
            "UnifiedPush endpoint must not include embedded credentials".to_owned(),
        ));
    }

    let p256dh = parsed
        .pointer("/keys/p256dh")
        .and_then(Value::as_str)
        .ok_or_else(|| MessagingError::Validation("UnifiedPush missing keys.p256dh".to_owned()))?;
    let auth = parsed
        .pointer("/keys/auth")
        .and_then(Value::as_str)
        .ok_or_else(|| MessagingError::Validation("UnifiedPush missing keys.auth".to_owned()))?;

    let ua_pub = decode_base64url(p256dh, "p256dh")?;
    if ua_pub.len() != UNCOMPRESSED_P256_PUB_LEN || ua_pub[0] != 0x04 {
        return Err(MessagingError::Validation(
            "UnifiedPush p256dh must be 65-byte uncompressed P-256 key".to_owned(),
        ));
    }
    // Validate point lies on NIST P-256 curve via trial ephemeral ECDH.
    let rng = SystemRandom::new();
    let probe = EphemeralPrivateKey::generate(&ECDH_P256, &rng).map_err(crypto_error)?;
    agree_ephemeral(
        probe,
        UnparsedPublicKey::new(&ECDH_P256, &ua_pub),
        MessagingError::Validation(
            "UnifiedPush p256dh is not a valid P-256 curve point".to_owned(),
        ),
        |_| Ok(()),
    )?;

    let auth_bytes = decode_base64url(auth, "auth")?;
    if auth_bytes.len() != AUTH_SECRET_LEN {
        return Err(MessagingError::Validation(
            "UnifiedPush auth secret must be 16 bytes".to_owned(),
        ));
    }

    let distributor = parsed
        .get("distributor")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Ok(UnifiedPushSubscription {
        endpoint: url.to_string(),
        p256dh: p256dh.trim().to_owned(),
        auth: auth.trim().to_owned(),
        distributor,
    })
}

/// Encrypts `plaintext` using RFC 8291 + RFC 8188 (`aes128gcm`) with P-256 ECDH,
/// HKDF-SHA256, and AES-128-GCM via `aws-lc-rs`.
pub fn encrypt_rfc8291_aes128gcm(
    plaintext: &[u8],
    p256dh_b64url: &str,
    auth_b64url: &str,
    explicit_salt: Option<[u8; SALT_LEN]>,
) -> Result<Vec<u8>, MessagingError> {
    let ua_pub = decode_base64url(p256dh_b64url, "p256dh")?;
    if ua_pub.len() != UNCOMPRESSED_P256_PUB_LEN || ua_pub[0] != 0x04 {
        return Err(MessagingError::Validation(
            "p256dh must be 65-byte uncompressed P-256 key".to_owned(),
        ));
    }
    let auth_secret = decode_base64url(auth_b64url, "auth")?;
    if auth_secret.len() != AUTH_SECRET_LEN {
        return Err(MessagingError::Validation(
            "auth secret must be 16 bytes".to_owned(),
        ));
    }

    let rng = SystemRandom::new();
    let salt = match explicit_salt {
        Some(s) => s,
        None => {
            let mut s = [0u8; SALT_LEN];
            rng.fill(&mut s).map_err(crypto_error)?;
            s
        }
    };

    let as_ephem = EphemeralPrivateKey::generate(&ECDH_P256, &rng).map_err(crypto_error)?;
    let as_pub = as_ephem
        .compute_public_key()
        .map_err(crypto_error)?
        .as_ref()
        .to_vec();
    let ecdh_secret = agree_ephemeral(
        as_ephem,
        UnparsedPublicKey::new(&ECDH_P256, &ua_pub),
        MessagingError::Crypto("ECDH agreement failed".to_owned()),
        |shared| Ok(shared.to_vec()),
    )?;

    let (cek, nonce_bytes) =
        derive_rfc8291_cek_and_nonce(&auth_secret, &ecdh_secret, &ua_pub, &as_pub, &salt);

    let mut in_out = Vec::with_capacity(plaintext.len() + 1 + 16);
    in_out.extend_from_slice(plaintext);
    in_out.push(0x02); // RFC 8188 final record delimiter

    let record_size = AES_128_GCM_RECORD_SIZE.max((in_out.len() + 16) as u32);
    let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &cek).map_err(crypto_error)?);
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    key.seal_in_place_append_tag(nonce, Aad::empty(), &mut in_out)
        .map_err(crypto_error)?;

    let mut wire = Vec::with_capacity(AES_128_GCM_HEADER_LEN + in_out.len());
    wire.extend_from_slice(&salt);
    wire.extend_from_slice(&record_size.to_be_bytes());
    wire.push(as_pub.len() as u8);
    wire.extend_from_slice(&as_pub);
    wire.extend_from_slice(&in_out);
    Ok(wire)
}

/// Sends an RFC 8291 encrypted push payload to a UnifiedPush distributor endpoint,
/// validating the URL and resolved IPs against `policy` and pinning DNS resolution to
/// `resolved_ips` so DNS rebinding cannot bypass SSRF protection.
pub async fn send_unified_push(
    policy: &SsrfPolicy,
    subscription: &UnifiedPushSubscription,
    resolved_ips: Vec<IpAddr>,
    plaintext_payload: &[u8],
    urgency: &str,
) -> Result<PushEndpointOutcome, MessagingError> {
    let validated = policy
        .validate_url_and_ips(&subscription.endpoint, &resolved_ips)
        .map_err(|e| MessagingError::SsrfBlocked(e.to_string()))?;
    if matches!(validated.host(), Some(Host::Domain(_))) && resolved_ips.is_empty() {
        return Err(MessagingError::SsrfBlocked(
            "outbound target blocked by SSRF policy: domain has no resolved IP addresses"
                .to_owned(),
        ));
    }
    let ciphertext = encrypt_rfc8291_aes128gcm(
        plaintext_payload,
        &subscription.p256dh,
        &subscription.auth,
        None,
    )?;
    let builder = trusting_process_roots(Client::builder())
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(15));
    let who = "The UnifiedPush server";
    let client = pinned_client(builder, &validated, resolved_ips)
        .build()
        .map_err(|error| not_answered(who, error))?;
    let request = || {
        client
            .post(validated.clone())
            .header(http::header::CONTENT_ENCODING, "aes128gcm")
            .header(http::header::CONTENT_TYPE, "application/octet-stream")
            .header("ttl", "86400")
            .header("urgency", urgency)
            .body(ciphertext.clone())
    };
    push_to_endpoint("UnifiedPush", who, request).await
}

// ============================================================================
// 7. Outgoing Signed Webhooks (DNS-pinned `ou-http-kit`, 3 attempts `[1s, 2s]`)
// ============================================================================

/// Result of dispatching an outgoing signed webhook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedWebhookDelivery {
    /// True if the target returned 2xx.
    pub delivered: bool,
    /// Last HTTP status code observed, if any.
    pub status_code: Option<u16>,
    /// Total attempts executed (`1..=3`).
    pub attempts: u32,
    /// Last error detail when not delivered.
    pub error: Option<String>,
    /// Last HTTP answer's body, read up to [`WEBHOOK_MAX_RESPONSE_BYTES`] (1 MiB), when the
    /// endpoint answered with HTTP (Node `WebhookService` / `SafeWebhookRequest`).
    #[serde(default)]
    pub response_body: Option<String>,
}

/// User-Agent of the webhooks of persons and projects (Node `WebhookService.ts`).
pub const WEBHOOK_USER_AGENT: &str = "OneUptime-Webhook/1.0";
/// What a message calls the server a webhook goes to.
const WEBHOOK_ENDPOINT: &str = "Webhook endpoint";
/// Longest webhook body sent, in characters (UTF-16 code units, as Node's `.length`).
pub const MAX_WEBHOOK_BODY_LENGTH: usize = 200_000;
/// Most of a webhook answer's body read, in bytes (`WEBHOOK_MAX_RESPONSE_BYTES`, 1 MiB).
pub const WEBHOOK_MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// How long one webhook attempt waits for its answer (`WEBHOOK_REQUEST_TIMEOUT_MS`).
pub(super) const WEBHOOK_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the webhook of a person or a project waits before it is sent a second time, and a
/// third (Node's `WebhookRetryPolicy`): a restart, or a load balancer that has nobody to ask for
/// a moment, is over by then.
pub const WEBHOOK_RETRY_DELAYS: [Duration; 2] = WayOut::Webhook.tries().waits();
/// The same of a service the installation runs itself, a custom channel or its gateway for calls
/// and SMS, which is often how a page reaches a phone at all (`SIGNED_WEBHOOK_RETRY_DELAYS_MS`).
pub const OWN_SERVICE_RETRY_DELAYS: [Duration; 2] = WayOut::OwnService.tries().waits();
/// Longest wait a receiver's `Retry-After` may ask for (`WEBHOOK_MAX_RETRY_AFTER_MS`).
pub(super) const WEBHOOK_MAX_RETRY_AFTER_MS: i64 =
    WayOut::Webhook.tries().longest_wait.as_millis() as i64;

/// Whether an answer is worth sending the webhook again for: `429` or `500..=599`
/// (`isRetryableWebhookStatusCode`).
pub const fn is_retryable_webhook_status(code: u16) -> bool {
    matches!(code, 429 | 500..=599)
}

/// The months of an HTTP date, as it writes them.
pub(super) const HTTP_DATE_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// The day names of an IMF-fixdate and an asctime date.
pub(super) const HTTP_DATE_DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
/// The day names of an RFC 850 date.
pub(super) const HTTP_DATE_LONG_DAY_NAMES: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
/// How far ahead an RFC 850 date's two-digit year may land (RFC 9110 §5.6.7).
pub(super) const TWO_DIGIT_YEAR_LOOKAHEAD_YEARS: i32 = 50;

/// What is left to read of an HTTP date, read from its start exactly as written:
/// case, spaces and all.
pub(super) struct HttpDateReader<'a>(&'a str);

impl HttpDateReader<'_> {
    /// Reads `literal`.
    pub(super) fn literal(&mut self, literal: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(literal)?;
        Some(())
    }

    /// Reads one of `names`: its place among them, from 1.
    pub(super) fn one_of(&mut self, names: &[&str]) -> Option<u32> {
        let (place, rest) = (1..)
            .zip(names)
            .find_map(|(place, name)| Some((place, self.0.strip_prefix(name)?)))?;
        self.0 = rest;
        Some(place)
    }

    /// Reads `count` ASCII digits, at most four, as the number they write.
    pub(super) fn digits(&mut self, count: usize) -> Option<u16> {
        let (digits, rest) = self.0.split_at_checked(count)?;
        let number = digits.bytes().try_fold(0, |number: u16, byte| {
            byte.is_ascii_digit()
                .then(|| number * 10 + u16::from(byte - b'0'))
        })?;
        self.0 = rest;
        Some(number)
    }

    /// Reads a time of day, `08:49:37`.
    pub(super) fn time_of_day(&mut self) -> Option<[u16; 3]> {
        let hour = self.digits(2)?;
        self.literal(":")?;
        let minute = self.digits(2)?;
        self.literal(":")?;
        Some([hour, minute, self.digits(2)?])
    }

    /// Whether everything was read.
    pub(super) fn is_done(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

/// A date written in UTC, in milliseconds since the epoch, as Node's `toUtcMs` reads
/// it: `None` for a day the month does not have or a time past 23:59:60 — never the
/// date it would roll over to — and a second of 60, a leap second, is the next
/// minute's first.
pub(super) fn utc_ms(
    year: i32,
    month: u32,
    day: u16,
    [hour, minute, second]: [u16; 3],
) -> Option<i64> {
    let date = NaiveDate::from_ymd_opt(year, month, u32::from(day))?;
    (hour <= 23 && minute <= 59 && second <= 60).then(|| {
        date.and_time(NaiveTime::MIN).and_utc().timestamp_millis()
            + ((i64::from(hour) * 60 + i64::from(minute)) * 60 + i64::from(second)) * 1_000
    })
}

/// IMF-fixdate, `Sun, 06 Nov 1994 08:49:37 GMT`, the shape senders send.
pub(super) fn imf_fixdate(text: &str) -> Option<i64> {
    let mut date = HttpDateReader(text);
    date.one_of(&HTTP_DATE_DAY_NAMES)?;
    date.literal(", ")?;
    let day = date.digits(2)?;
    date.literal(" ")?;
    let month = date.one_of(&HTTP_DATE_MONTHS)?;
    date.literal(" ")?;
    let year = date.digits(4)?;
    date.literal(" ")?;
    let time = date.time_of_day()?;
    date.literal(" GMT")?;
    date.is_done()?;
    utc_ms(i32::from(year), month, day, time)
}

/// An RFC 850 date, `Sunday, 06-Nov-94 08:49:37 GMT`. Its two-digit year is this
/// century's, unless that is more than 50 years after `now`: then it is the century
/// before's (Node's `readRfc850Date`). Read in December 2026, `75` is 2075 and `77`
/// is 1977.
pub(super) fn rfc_850_date(text: &str, now: DateTime<Utc>) -> Option<i64> {
    let mut date = HttpDateReader(text);
    date.one_of(&HTTP_DATE_LONG_DAY_NAMES)?;
    date.literal(", ")?;
    let day = date.digits(2)?;
    date.literal("-")?;
    let month = date.one_of(&HTTP_DATE_MONTHS)?;
    date.literal("-")?;
    let two_digit_year = date.digits(2)?;
    date.literal(" ")?;
    let time = date.time_of_day()?;
    date.literal(" GMT")?;
    date.is_done()?;

    let this_year = now.year();
    let year = this_year - this_year % 100 + i32::from(two_digit_year);
    // Now, 50 years on, as JavaScript's setUTCFullYear moves it: from a 29 February
    // to the 1 March of a year without one. Past the years chrono knows it is
    // none, and no date is after it, as none is after JavaScript's NaN.
    let lookahead_end =
        NaiveDate::from_ymd_opt(this_year + TWO_DIGIT_YEAR_LOOKAHEAD_YEARS, now.month(), 1)
            .and_then(|first| first.checked_add_days(Days::new(u64::from(now.day() - 1))))
            .map(|day| day.and_time(now.time()).and_utc().timestamp_millis());
    let at = utc_ms(year, month, day, time)?;
    if lookahead_end.is_some_and(|end| at > end) {
        utc_ms(year - 100, month, day, time)
    } else {
        Some(at)
    }
}

/// An asctime date, `Sun Nov  6 08:49:37 1994`, its day `" 6"` or `"06"`.
pub(super) fn asctime_date(text: &str) -> Option<i64> {
    let mut date = HttpDateReader(text);
    date.one_of(&HTTP_DATE_DAY_NAMES)?;
    date.literal(" ")?;
    let month = date.one_of(&HTTP_DATE_MONTHS)?;
    date.literal(" ")?;
    let day = match date.literal(" ") {
        Some(()) => date.digits(1)?,
        None => date.digits(2)?,
    };
    date.literal(" ")?;
    let time = date.time_of_day()?;
    date.literal(" ")?;
    let year = date.digits(4)?;
    date.is_done()?;
    utc_ms(i32::from(year), month, day, time)
}

/// An HTTP date in one of the three shapes RFC 9110 §5.6.7 has recipients read —
/// IMF-fixdate, RFC 850 and asctime — exactly as written, as Node's
/// `Common/Utils/RetryAfter.ts` (`parseHttpDate`) reads it: the time it names, in
/// milliseconds since the epoch, or `None` for any other text. Its day name is not
/// checked against its date. `now` is what an RFC 850 date's two-digit year is read
/// against.
pub(crate) fn parse_http_date(text: &str, now: DateTime<Utc>) -> Option<i64> {
    imf_fixdate(text)
        .or_else(|| rfc_850_date(text, now))
        .or_else(|| asctime_date(text))
}

/// How many milliseconds a `Retry-After` value asks to wait at `now`, held to
/// `0..=5s`, or `None` when it is neither delay-seconds (digits and nothing else) nor
/// an HTTP date, once spaces and tabs around it are left out (Node's
/// `RetryAfter.parseMs` with `minMs: 0` and `maxMs: WEBHOOK_MAX_RETRY_AFTER_MS`).
pub(super) fn retry_after_ms(value: &str, now: DateTime<Utc>) -> Option<u64> {
    let text = value.trim_matches([' ', '\t']);
    let wait_ms = if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        // Digits too many for a number are the ceiling.
        text.parse::<i64>()
            .map_or(i64::MAX, |seconds| seconds.saturating_mul(1_000))
    } else {
        parse_http_date(text, now)? - now.timestamp_millis()
    };
    Some(wait_ms.clamp(0, WEBHOOK_MAX_RETRY_AFTER_MS).unsigned_abs())
}

/// The wait a `Retry-After` header asks for — delay-seconds or an HTTP date — held
/// to `0..=5s`, or `None` when there is none to read (`RetryAfter.msFromHeaders`).
pub(super) fn read_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(http::header::RETRY_AFTER)?.to_str().ok()?;
    retry_after_ms(value, Utc::now()).map(Duration::from_millis)
}

/// Sends an outgoing webhook as Node's `WebhookService` does: `Content-Type`,
/// `User-Agent: OneUptime-Webhook/1.0`, `X-OneUptime-Event` and, with a secret,
/// `X-OneUptime-Signature: sha256=<hex>` over a body of at most `200,000` characters,
/// validated and DNS-pinned via `ou-http-kit` (`SsrfPolicy` + `pinned_client`).
///
/// Up to 3 attempts. An answer of `429` or `5xx` is tried again after the wait its
/// `Retry-After` asks for (at most 5s) or else `retry_delays` ([`WEBHOOK_RETRY_DELAYS`]
/// outside of tests). A request that never reached the receiver (its connection was refused)
/// is tried again after `retry_delays`; a timeout, a reset or a hang-up may come after the
/// receiver took the event, and is never tried again (#12947).
#[allow(clippy::too_many_arguments)]
pub async fn send_signed_webhook(
    policy: &SsrfPolicy,
    raw_url: &str,
    resolved_ips: Vec<IpAddr>,
    secret: Option<&str>,
    event_type: Option<&str>,
    payload: &Value,
    retry_delays: [Duration; 2],
) -> Result<SignedWebhookDelivery, MessagingError> {
    send_signed_webhook_checked(
        policy,
        raw_url,
        resolved_ips,
        secret,
        event_type,
        payload,
        retry_delays,
        &WebhookCertificateCheck::AsEveryRequest,
    )
    .await
    .map(|checked| checked.delivery)
}

/// [`send_signed_webhook`] to a custom channel, as Node's `SignedWebhookPost` sends to one: it
/// is the installation's own service, and a page twice is better than none. So whatever kept it
/// from answering, and an answer of `408`, is tried again too, and never sooner than
/// `retry_delays` ([`OWN_SERVICE_RETRY_DELAYS`] outside of tests).
pub(crate) async fn send_to_custom_channel(
    policy: &SsrfPolicy,
    raw_url: &str,
    resolved_ips: Vec<IpAddr>,
    secret: Option<&str>,
    event_type: &str,
    payload: &Value,
    retry_delays: [Duration; 2],
) -> Result<CheckedWebhookDelivery, MessagingError> {
    send_signed_post(SignedPost {
        policy,
        raw_url,
        resolved_ips,
        secret,
        event_type: Some(event_type),
        payload,
        retry_delays,
        check: &WebhookCertificateCheck::AsEveryRequest,
        to: Receiver::CustomChannel,
    })
    .await
}

/// How a webhook's receiver's certificate is checked, for one request (a playbook's Send Webhook
/// step, `WebhookCertificates`, #10440).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum WebhookCertificateCheck {
    /// As every request of this process checks one: its roots, the web PKI's and those of
    /// `NODE_EXTRA_CA_CERTS`.
    #[default]
    AsEveryRequest,
    /// By this CA certificate, in PEM, alone: the host name and the dates are still checked.
    ByCaCertificate(String),
    /// Not at all.
    Skipped,
}

/// Why a receiver's certificate was refused, as Node's codes for it are grouped
/// (`getHttpStepCertificateFailureMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateRefusal {
    /// Self-signed, or signed by a CA the request does not trust.
    Untrusted,
    /// Past its dates (`CERT_HAS_EXPIRED`).
    Expired,
    /// Before its dates (`CERT_NOT_YET_VALID`).
    NotYetValid,
    /// For another host name (`ERR_TLS_CERT_ALTNAME_INVALID`).
    ForAnotherHost,
    /// Any other refusal, by the code OpenSSL gives it.
    NotVerified(&'static str),
}

/// A webhook sent with its receiver's certificate checked as asked: what became of it, and why
/// the receiver gave no answer, when it gave none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedWebhookDelivery {
    /// What became of it.
    pub delivery: SignedWebhookDelivery,
    /// Why the receiver did not answer the last time it was asked.
    pub no_answer: Option<WhyNoAnswer>,
}

impl CheckedWebhookDelivery {
    /// Why the receiver's certificate was refused, when that is why it was not sent.
    pub fn certificate_refusal(&self) -> Option<&CertificateRefusal> {
        match &self.no_answer {
            Some(WhyNoAnswer::Certificate(refusal)) => Some(refusal),
            _ => None,
        }
    }
}

/// Why `error` refused the receiver's certificate, when it did: the TLS error somewhere in its
/// chain of causes. An I/O error's cause is the error it carries - its `source` is that error's
/// own cause, which would skip it - so the chain is followed into it.
pub(crate) fn certificate_refusal_of(
    error: &(dyn std::error::Error + 'static),
) -> Option<CertificateRefusal> {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = cause {
        if let Some(rustls::Error::InvalidCertificate(problem)) =
            current.downcast_ref::<rustls::Error>()
        {
            return Some(match problem {
                Problem::UnknownIssuer => CertificateRefusal::Untrusted,
                Problem::Expired | Problem::ExpiredContext { .. } => CertificateRefusal::Expired,
                Problem::NotValidYet | Problem::NotValidYetContext { .. } => {
                    CertificateRefusal::NotYetValid
                }
                Problem::NotValidForName | Problem::NotValidForNameContext { .. } => {
                    CertificateRefusal::ForAnotherHost
                }
                Problem::Revoked => CertificateRefusal::NotVerified("CERT_REVOKED"),
                Problem::BadSignature => CertificateRefusal::NotVerified("CERT_SIGNATURE_FAILURE"),
                Problem::InvalidPurpose | Problem::InvalidPurposeContext { .. } => {
                    CertificateRefusal::NotVerified("INVALID_PURPOSE")
                }
                _ => CertificateRefusal::NotVerified("CERT_REJECTED"),
            });
        }
        cause = match current.downcast_ref::<std::io::Error>() {
            Some(io) => io
                .get_ref()
                .map(|carried| carried as &(dyn std::error::Error + 'static)),
            None => current.source(),
        };
    }
    None
}

/// Reads at most `limit` bytes of `resp`'s body, decoded lossily as UTF-8, stopping once `limit`
/// bytes are kept so a streaming or oversized endpoint cannot exhaust worker memory.
pub(crate) async fn read_bounded_body(mut resp: Response, limit: usize) -> String {
    let mut bytes = Vec::new();
    while bytes.len() < limit {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                let take = (limit - bytes.len()).min(chunk.len());
                bytes.extend_from_slice(&chunk[..take]);
            }
            Ok(None) | Err(_) => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// [`send_signed_webhook`], the receiver's certificate checked as `check` says, and why it was
/// refused when it was: a refused certificate is never tried again.
#[allow(clippy::too_many_arguments)]
pub async fn send_signed_webhook_checked(
    policy: &SsrfPolicy,
    raw_url: &str,
    resolved_ips: Vec<IpAddr>,
    secret: Option<&str>,
    event_type: Option<&str>,
    payload: &Value,
    retry_delays: [Duration; 2],
    check: &WebhookCertificateCheck,
) -> Result<CheckedWebhookDelivery, MessagingError> {
    send_signed_post(SignedPost {
        policy,
        raw_url,
        resolved_ips,
        secret,
        event_type,
        payload,
        retry_delays,
        check,
        to: Receiver::Webhook,
    })
    .await
}

/// Who a signed post goes to, which decides what is sent again, and when, and the name it is
/// sent under.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Receiver {
    /// The webhook of a person or a project.
    Webhook,
    /// A custom channel of the installation.
    CustomChannel,
}

impl Receiver {
    /// The `User-Agent` of its requests, which a firewall may let them in by.
    const fn user_agent(self) -> &'static str {
        match self {
            Self::Webhook => WEBHOOK_USER_AGENT,
            Self::CustomChannel => CUSTOM_CHANNEL_USER_AGENT,
        }
    }

    /// Whether one that answered `code` is asked again.
    const fn may_take_it_after(self, code: u16) -> bool {
        is_retryable_webhook_status(code) || (matches!(self, Self::CustomChannel) && code == 408)
    }

    /// Whether one that did not answer, for `error`, is asked again.
    fn may_take_it_after_no_answer(self, error: &reqwest::Error) -> bool {
        self == Self::CustomChannel || error.is_connect()
    }

    /// How long it is left alone when `delay` is due and its `Retry-After` asked for `asked`.
    fn wait(self, delay: Duration, asked: Option<Duration>) -> Duration {
        match (asked, self) {
            (None, _) => delay,
            (Some(asked), Self::Webhook) => asked,
            (Some(asked), Self::CustomChannel) => asked.max(delay),
        }
    }
}

/// A signed post, and how it is made.
struct SignedPost<'a> {
    policy: &'a SsrfPolicy,
    raw_url: &'a str,
    resolved_ips: Vec<IpAddr>,
    secret: Option<&'a str>,
    event_type: Option<&'a str>,
    payload: &'a Value,
    retry_delays: [Duration; 2],
    check: &'a WebhookCertificateCheck,
    to: Receiver,
}

async fn send_signed_post(post: SignedPost<'_>) -> Result<CheckedWebhookDelivery, MessagingError> {
    let SignedPost {
        policy,
        raw_url,
        resolved_ips,
        secret,
        event_type,
        payload,
        retry_delays,
        check,
        to,
    } = post;
    let validated = policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|e| MessagingError::SsrfBlocked(e.to_string()))?;

    if matches!(validated.host(), Some(Host::Domain(_))) && resolved_ips.is_empty() {
        return Err(MessagingError::SsrfBlocked(
            "outbound target blocked by SSRF policy: domain has no resolved IP addresses"
                .to_owned(),
        ));
    }

    let body = payload.to_string();
    if utf16_len(&body) > MAX_WEBHOOK_BODY_LENGTH {
        return Err(MessagingError::Validation(format!(
            "Webhook payload exceeds maximum allowed size of {MAX_WEBHOOK_BODY_LENGTH} bytes."
        )));
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(
        http::header::USER_AGENT,
        HeaderValue::from_static(to.user_agent()),
    );
    if let Some(ev) = event_type.filter(|s| !s.is_empty()) {
        headers.insert(
            HeaderName::from_static("x-oneuptime-event"),
            HeaderValue::from_str(ev).map_err(invalid_header_value)?,
        );
    }
    if let Some(sec) = secret.filter(|s| !s.is_empty()) {
        headers.insert(
            HeaderName::from_static("x-oneuptime-signature"),
            HeaderValue::from_str(&sign_oneuptime_webhook(sec, body.as_bytes()))
                .map_err(invalid_header_value)?,
        );
    }

    let builder = match check {
        WebhookCertificateCheck::AsEveryRequest => trusting_process_roots(Client::builder()),
        WebhookCertificateCheck::ByCaCertificate(pem) => {
            trusting_only(Client::builder(), pem.as_bytes())
        }
        WebhookCertificateCheck::Skipped => {
            trusting_process_roots(Client::builder()).danger_accept_invalid_certs(true)
        }
    };
    let builder = builder
        .redirect(redirect::Policy::none())
        .timeout(WEBHOOK_REQUEST_TIMEOUT);
    // Never a client that is not pinned: a build failure fails the send.
    let client = pinned_client(builder, &validated, resolved_ips)
        .build()
        .map_err(|error| not_answered(WEBHOOK_ENDPOINT, error))?;

    let mut delivery = SignedWebhookDelivery {
        delivered: false,
        status_code: None,
        attempts: 0,
        error: None,
        response_body: None,
    };
    let mut unanswered;
    loop {
        delivery.attempts += 1;
        let retry_after = match client
            .post(validated.clone())
            .headers(headers.clone())
            .body(body.clone())
            .send()
            .outside()
            .await
        {
            Ok(resp) => {
                let status = resp.status();
                let code = status.as_u16();
                let retry_after = read_retry_after(resp.headers());
                let response_body = read_bounded_body(resp, WEBHOOK_MAX_RESPONSE_BYTES).await;
                delivery.status_code = Some(code);
                delivery.response_body = Some(response_body);
                if status.is_success() {
                    delivery.delivered = true;
                    delivery.error = None;
                    return Ok(CheckedWebhookDelivery {
                        delivery,
                        no_answer: None,
                    });
                }
                unanswered = None;
                delivery.error = Some(format!("HTTP {code}"));
                if !to.may_take_it_after(code) {
                    break;
                }
                retry_after
            }
            Err(err) => {
                delivery.status_code = None;
                delivery.response_body = None;
                let is_asked_again =
                    certificate_refusal_of(&err).is_none() && to.may_take_it_after_no_answer(&err);
                unanswered = Some(err);
                if !is_asked_again {
                    break;
                }
                None
            }
        };
        let Some(&delay) = retry_delays.get(delivery.attempts as usize - 1) else {
            break;
        };
        tokio::time::sleep(to.wait(delay, retry_after))
            .outside()
            .await;
    }
    let no_answer = unanswered.as_ref().map(WhyNoAnswer::of);
    if let Some(error) = unanswered {
        let why = not_reached(WEBHOOK_ENDPOINT, error);
        delivery.error = Some(tried(&why, delivery.attempts));
    }
    Ok(CheckedWebhookDelivery {
        delivery,
        no_answer,
    })
}

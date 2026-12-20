use super::*;

// ============================================================================
// Preflight.js::sslFindings
// ============================================================================

/// Validates Let's Encrypt email and account key when `PROVISION_SSL=true` (`Preflight.js::sslFindings`).
pub fn ssl_findings(settings: &Settings) -> Vec<Finding> {
    if settings.trimmed("PROVISION_SSL") != "true" {
        return Vec::new();
    }
    let mut findings = Vec::new();
    let email = settings.trimmed("LETS_ENCRYPT_NOTIFICATION_EMAIL");
    let account_key = settings.trimmed("LETS_ENCRYPT_ACCOUNT_KEY");
    if email.is_empty() {
        findings.push(Finding::new(
            "lets-encrypt-email-missing",
            Level::Warn,
            format!(
                "PROVISION_SSL=true, but LETS_ENCRYPT_NOTIFICATION_EMAIL in {CONFIG_FILE} is empty. Set it to an email address you monitor so Let's Encrypt can send certificate renewal and expiry notices."
            ),
            None,
        ));
    } else if !is_valid_lets_encrypt_email(&email) {
        findings.push(Finding::new(
            "lets-encrypt-email-invalid",
            Level::Warn,
            format!(
                "PROVISION_SSL=true, but LETS_ENCRYPT_NOTIFICATION_EMAIL in {CONFIG_FILE} is {email}, which Let's Encrypt rejects as an invalid contact address. Set it to a real email address you monitor (or leave it empty)."
            ),
            None,
        ));
    }
    if !account_key.is_empty()
        && !is_placeholder_value(&account_key)
        && !is_valid_lets_encrypt_account_key(&account_key)
    {
        findings.push(Finding::new(
            "lets-encrypt-account-key-invalid",
            Level::Warn,
            format!(
                "PROVISION_SSL=true, but LETS_ENCRYPT_ACCOUNT_KEY in {CONFIG_FILE} is not a valid base64-encoded PEM private key. Clear LETS_ENCRYPT_ACCOUNT_KEY= so OneUptime makes its own key and keeps it in its database, or set it to a base64-encoded PEM key."
            ),
            None,
        ));
    }
    findings
}

// ============================================================================
// X.509 / PEM Helpers (shared by TrustedCaCertificates & OwnCertificate)
// ============================================================================

const BEGIN_CERT: &str = "-----BEGIN CERTIFICATE-----";
const END_CERT: &str = "-----END CERTIFICATE-----";
const ENCRYPTED_KEY_MARKERS: [&str; 2] = [
    "-----BEGIN ENCRYPTED PRIVATE KEY-----",
    "Proc-Type: 4,ENCRYPTED",
];

fn certificate_blocks(text: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut at = 0;
    while let Some(found) = text[at..].find(BEGIN_CERT) {
        let begin = at + found;
        let body_start = begin + BEGIN_CERT.len();
        let body = text[body_start..]
            .find(END_CERT)
            .map(|len| &text[body_start..body_start + len])
            .filter(|body| {
                !body.is_empty()
                    && body.chars().all(|c| {
                        c.is_ascii_alphanumeric() || "+/=".contains(c) || c.is_whitespace()
                    })
            });
        match body {
            Some(body) => {
                blocks.push(body);
                at = body_start + body.len() + END_CERT.len();
            }
            None => at = begin + 1,
        }
    }
    blocks
}

fn has_private_key_marker(text: &str) -> bool {
    let mut at = 0;
    while let Some(found) = text[at..].find("-----BEGIN ") {
        let start = at + found + "-----BEGIN ".len();
        let label: String = text[start..]
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == ' ')
            .collect();
        let rest = &text[start + label.len()..];
        if label.ends_with("PRIVATE KEY") && rest.starts_with("-----") {
            return true;
        }
        at = start;
    }
    false
}

#[derive(Debug, Clone)]
struct ParsedCert {
    der: Vec<u8>,
    subject: String,
    valid_from: DateTime<Utc>,
    valid_to: DateTime<Utc>,
    dns_names: Vec<String>,
    ip_names: Vec<Vec<u8>>,
    shown_names: Vec<String>,
    common_names: Vec<String>,
    issuer_org: Option<String>,
    issuer_cn: Option<String>,
}

fn shown_ip_bytes(bytes: &[u8]) -> String {
    match bytes.len() {
        4 => bytes
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join("."),
        16 => bytes
            .chunks(2)
            .map(|pair| format!("{:X}", u16::from_be_bytes([pair[0], pair[1]])))
            .collect::<Vec<_>>()
            .join(":"),
        len => format!("<invalid length={len}>"),
    }
}

fn parse_cert_body(body: &str) -> Option<ParsedCert> {
    let b64: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let der = STANDARD.decode(b64).ok()?;
    let (_, cert) = X509Certificate::from_der(&der).ok()?;
    let mut dns_names = Vec::new();
    let mut ip_names = Vec::new();
    let mut shown_names = Vec::new();
    if let Ok(Some(san)) = cert.subject_alternative_name() {
        for name in &san.value.general_names {
            match name {
                GeneralName::DNSName(dns) => {
                    dns_names.push((*dns).to_string());
                    shown_names.push((*dns).to_string());
                }
                GeneralName::IPAddress(bytes) => {
                    ip_names.push(bytes.to_vec());
                    shown_names.push(shown_ip_bytes(bytes));
                }
                _ => {}
            }
        }
    }
    let common_names: Vec<String> = cert
        .subject()
        .iter_common_name()
        .filter_map(|v| v.as_str().ok().map(str::to_string))
        .collect();
    let issuer_org = cert
        .issuer()
        .iter_organization()
        .filter_map(|v| v.as_str().ok().map(str::to_string))
        .next();
    let issuer_cn = cert
        .issuer()
        .iter_common_name()
        .filter_map(|v| v.as_str().ok().map(str::to_string))
        .next();
    let subject = cert.subject().to_string();
    let valid_from = DateTime::from_timestamp(cert.validity().not_before.timestamp(), 0)
        .unwrap_or(DateTime::<Utc>::MIN_UTC);
    let valid_to = DateTime::from_timestamp(cert.validity().not_after.timestamp(), 0)
        .unwrap_or(DateTime::<Utc>::MIN_UTC);
    Some(ParsedCert {
        der,
        subject,
        valid_from,
        valid_to,
        dns_names,
        ip_names,
        shown_names,
        common_names,
        issuer_org,
        issuer_cn,
    })
}

fn day_of(date: DateTime<Utc>) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn equal_nocase(pattern: &[u8], subject: &[u8]) -> bool {
    pattern.len() == subject.len()
        && pattern
            .iter()
            .zip(subject)
            .all(|(l, r)| *l != 0 && l.eq_ignore_ascii_case(r))
}

fn valid_star(pattern: &[u8]) -> Option<usize> {
    let mut star = None;
    let mut label_start = true;
    let mut hyphen = false;
    let mut idna = false;
    let mut dots = 0;
    for (i, byte) in pattern.iter().enumerate() {
        match byte {
            b'*' => {
                let at_end = i == pattern.len() - 1 || pattern[i + 1] == b'.';
                if star.is_some() || idna || dots > 0 || (!label_start && !at_end) {
                    return None;
                }
                star = Some(i);
                label_start = false;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => {
                if label_start
                    && pattern[i..].len() >= 4
                    && pattern[i..i + 4].eq_ignore_ascii_case(b"xn--")
                {
                    idna = true;
                }
                hyphen = false;
                label_start = false;
            }
            b'.' => {
                if hyphen || label_start {
                    return None;
                }
                label_start = true;
                idna = false;
                dots += 1;
            }
            b'-' => {
                if label_start {
                    return None;
                }
                hyphen = true;
            }
            _ => return None,
        }
    }
    if label_start || hyphen || dots < 2 {
        return None;
    }
    star
}

fn matches_host(pattern: &[u8], subject: &[u8]) -> bool {
    let star = if subject.len() > 1 && subject[0] == b'.' {
        None
    } else {
        valid_star(pattern)
    };
    let Some(star) = star else {
        return equal_nocase(pattern, subject);
    };
    let (prefix, suffix) = (&pattern[..star], &pattern[star + 1..]);
    if subject.len() < prefix.len() + suffix.len()
        || !equal_nocase(prefix, &subject[..prefix.len()])
        || !equal_nocase(&subject[subject.len() - suffix.len()..], suffix)
    {
        return false;
    }
    let matched = &subject[prefix.len()..subject.len() - suffix.len()];
    let whole_label = prefix.is_empty() && suffix.first() == Some(&b'.');
    if !whole_label && subject.len() >= 4 && subject[..4].eq_ignore_ascii_case(b"xn--") {
        return false;
    }
    if matched == b"*" {
        return true;
    }
    matched
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

impl ParsedCert {
    fn names(&self) -> Vec<String> {
        if !self.shown_names.is_empty() {
            return self.shown_names.clone();
        }
        self.common_names
            .first()
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .into_iter()
            .collect()
    }

    fn issuer(&self) -> String {
        [&self.issuer_org, &self.issuer_cn]
            .into_iter()
            .flatten()
            .map(|s| s.trim().to_string())
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| "an unnamed issuer".to_string())
    }

    fn covers(&self, hostname: &str) -> bool {
        let bare = hostname
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(hostname);
        if let Ok(ip) = bare.parse::<IpAddr>() {
            let bytes = match ip {
                IpAddr::V4(v4) => v4.octets().to_vec(),
                IpAddr::V6(v6) => v6.octets().to_vec(),
            };
            return self.ip_names.contains(&bytes);
        }
        let patterns = if self.dns_names.is_empty() {
            &self.common_names
        } else {
            &self.dns_names
        };
        patterns
            .iter()
            .any(|p| matches_host(p.as_bytes(), bare.as_bytes()))
    }
}

fn expand_path(value: &str, cwd: &Path) -> PathBuf {
    if value == "~" || value.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            let rest = value.strip_prefix("~/").unwrap_or("");
            return if rest.is_empty() {
                PathBuf::from(home)
            } else {
                PathBuf::from(home).join(rest)
            };
        }
    }
    let path = Path::new(value);
    if path.is_absolute() {
        normalize_path(path)
    } else {
        normalize_path(&cwd.join(path))
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn is_inside_folder(folder: &Path, file: &Path) -> bool {
    let folder = normalize_path(folder);
    let file = normalize_path(file);
    file != folder && file.starts_with(&folder)
}

// ============================================================================
// TrustedCaCertificates.js
// ============================================================================

/// Resolves `TRUSTED_CA_CERTIFICATES_FILE` relative to `cwd` (`TrustedCaCertificates.js`).
pub fn trusted_ca_file_of(settings: &Settings, cwd: &Path) -> Option<PathBuf> {
    let value = settings.trimmed("TRUSTED_CA_CERTIFICATES_FILE");
    (!value.is_empty()).then(|| expand_path(&value, cwd))
}

/// Validates the custom CA bundle referenced by `TRUSTED_CA_CERTIFICATES_FILE`.
pub fn trusted_ca_file_findings(
    settings: &Settings,
    cwd: &Path,
    now: DateTime<Utc>,
) -> Vec<Finding> {
    let value = settings.trimmed("TRUSTED_CA_CERTIFICATES_FILE");
    if value.is_empty() {
        return Vec::new();
    }
    let file = expand_path(&value, cwd);
    let file_str = file.display();
    let named = format!("TRUSTED_CA_CERTIFICATES_FILE={value} in {CONFIG_FILE}");
    let meta = match fs::metadata(&file) {
        Ok(meta) => meta,
        Err(error) => {
            let not_found = error.kind() == std::io::ErrorKind::NotFound;
            let (id, why) = if not_found {
                ("trusted-ca-file-missing", "does not exist".to_string())
            } else {
                (
                    "trusted-ca-file-inaccessible",
                    format!("cannot be read ({error})"),
                )
            };
            return vec![Finding::fix(
                id,
                format!("{named} names {file_str}, which {why}: Docker Compose would not start OneUptime's containers."),
                format!("Put the PEM file of your certificate authorities at {file_str}, or set TRUSTED_CA_CERTIFICATES_FILE to where it is, or empty, in {CONFIG_FILE}. Then run npm start. See {TRUSTED_CA_DOCS_URL}"),
            )];
        }
    };
    if !meta.is_file() {
        return vec![Finding::fix(
            "trusted-ca-file-not-a-file",
            format!("{named} names {file_str}, which is not a file."),
            format!("Set TRUSTED_CA_CERTIFICATES_FILE to the PEM file of your certificate authorities itself, then run npm start. See {TRUSTED_CA_DOCS_URL}"),
        )];
    }
    let pem = match fs::read_to_string(&file) {
        Ok(pem) => pem,
        Err(error) => {
            return vec![Finding::warn(
                "trusted-ca-file-unreadable",
                format!("{named} names {file_str}, which this user cannot read ({error}), so it was not checked."),
                format!("Make it readable by everyone (chmod 644 {file_str}): certificate authorities' certificates are public."),
            )];
        }
    };
    let blocks = certificate_blocks(&pem);
    let mut certs = Vec::new();
    let mut unreadable = 0usize;
    for body in blocks {
        match parse_cert_body(body) {
            Some(cert) => certs.push(cert),
            None => unreadable += 1,
        }
    }
    if certs.is_empty() {
        return vec![Finding::fix(
            "trusted-ca-file-no-certificate",
            format!("{named} names {file_str}, which holds no certificate in PEM form (-----BEGIN CERTIFICATE-----), so OneUptime would trust nothing more."),
            format!("Put your certificate authorities' certificates in it as PEM. One in DER form converts with: openssl x509 -inform der -in ca.crt -out ca.pem. Then run npm start. See {TRUSTED_CA_DOCS_URL}"),
        )];
    }
    let mut findings = Vec::new();
    if unreadable > 0 {
        let block_word = if unreadable == 1 { "block" } else { "blocks" };
        let verb = if unreadable == 1 {
            "is not one"
        } else {
            "are not certificates"
        };
        findings.push(Finding::warn(
            "trusted-ca-file-invalid-certificates",
            format!(
                "{file_str} holds {unreadable} {block_word} marked as a certificate that {verb}: OneUptime trusts the {} it can read.",
                certs.len()
            ),
            format!("Check what was copied into {file_str}: openssl crl2pkcs7 -nocrl -certfile {file_str} | openssl pkcs7 -print_certs -noout lists what it holds."),
        ));
    }
    for cert in &certs {
        let days = (cert.valid_to - now)
            .num_milliseconds()
            .div_euclid(MILLIS_PER_DAY);
        if days < 0 {
            let mut finding = Finding::warn(
                "trusted-ca-certificate-expiry",
                format!(
                    "{}, a certificate authority in {file_str}, expired on {}: OneUptime refuses the servers it signed.",
                    cert.subject,
                    day_of(cert.valid_to)
                ),
                format!("Put its renewed certificate in {file_str}, then restart OneUptime: npm stop, then npm start."),
            );
            finding.component = Some(cert.subject.clone());
            findings.push(finding);
        } else if days <= TRUSTED_CA_EXPIRY_WARN_DAYS {
            let day_word = if days == 1 { "day" } else { "days" };
            let mut finding = Finding::warn(
                "trusted-ca-certificate-expiry",
                format!(
                    "{}, a certificate authority in {file_str}, expires on {}, in {days} {day_word}: OneUptime then refuses the servers it signed.",
                    cert.subject,
                    day_of(cert.valid_to)
                ),
                format!("Put its renewed certificate in {file_str} before then, and restart OneUptime: npm stop, then npm start."),
            );
            finding.component = Some(cert.subject.clone());
            findings.push(finding);
        }
    }
    if has_private_key_marker(&pem) {
        findings.push(Finding::warn(
            "trusted-ca-file-private-key",
            format!("{file_str} holds a private key besides certificates, and every OneUptime container TRUSTED_CA_CERTIFICATES_FILE reaches can read it."),
            format!("Keep only the certificate authorities' certificates in {file_str}, and the key elsewhere. Then restart OneUptime: npm stop, then npm start."),
        ));
    }
    if (meta.permissions().mode() & 0o004) == 0 {
        findings.push(Finding::warn(
            "trusted-ca-file-permissions",
            format!("{file_str} is not readable by every user of this server, and OneUptime's containers run as users of their own: the app, the global Runner and synthetic monitors' scripts would not trust its certificate authorities."),
            format!("Make it readable by everyone: chmod 644 {file_str}. Certificate authorities' certificates are public. Then restart OneUptime: npm stop, then npm start."),
        ));
    }
    if let Some(soonest) = certs.iter().map(|c| c.valid_to).min() {
        let noun = if certs.len() == 1 {
            "authority"
        } else {
            "authorities"
        };
        findings.push(Finding::ok(
            "trusted-ca-file-valid",
            format!(
                "OneUptime trusts {} certificate {noun} of your own, from {file_str} (TRUSTED_CA_CERTIFICATES_FILE); the first to expire does on {}.",
                certs.len(),
                day_of(soonest),
            ),
        ));
    }
    findings
}

/// Warns when `NODE_TLS_REJECT_UNAUTHORIZED=0` or `NODE_EXTRA_CA_CERTS` are set in `config.env`.
pub fn tls_setting_in_config_findings(settings: &Settings) -> Vec<Finding> {
    let mut findings = Vec::new();
    if settings.trimmed("NODE_TLS_REJECT_UNAUTHORIZED") == "0" {
        findings.push(Finding::warn(
            "insecure-tls-bypass",
            format!("NODE_TLS_REJECT_UNAUTHORIZED=0 in {CONFIG_FILE} has no effect: Docker Compose passes it to no OneUptime container, so they still verify every certificate. Set anywhere else, it turns TLS certificate verification off for every outbound HTTPS request (webhooks, SSO, email, cloud APIs and monitors)."),
            format!("Delete NODE_TLS_REJECT_UNAUTHORIZED from {CONFIG_FILE}. To trust your own certificate authority, put its PEM file on this server and name it in TRUSTED_CA_CERTIFICATES_FILE in {CONFIG_FILE}, then run npm start. See {TRUSTED_CA_DOCS_URL}"),
        ));
    }
    let extra = settings.trimmed("NODE_EXTRA_CA_CERTS");
    if !extra.is_empty() {
        findings.push(Finding::warn(
            "node-extra-ca-certs-in-config",
            format!("NODE_EXTRA_CA_CERTS={extra} in {CONFIG_FILE} has no effect: Docker Compose passes it to no OneUptime container, and {extra} is a path on this server, which they do not have."),
            format!("Rename NODE_EXTRA_CA_CERTS to TRUSTED_CA_CERTIFICATES_FILE in {CONFIG_FILE}, then run npm start: Docker Compose mounts the file in each OneUptime container and points NODE_EXTRA_CA_CERTS at it. See {TRUSTED_CA_DOCS_URL}"),
        ));
    }
    findings
}

// ============================================================================
// OwnCertificate.js + HostCertificate.js
// ============================================================================

fn own_cert_fix_of(id: &str) -> String {
    let files = "the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name";
    match id {
        "own-certificate-file-missing"
        | "own-certificate-not-a-file"
        | "own-certificate-file-too-large" => format!(
            "Put HOST's certificate, followed by its chain, and its private key in {files}, each in PEM form."
        ),
        "own-certificate-no-certificate" | "own-certificate-unreadable" => format!(
            "Put HOST's certificate in PEM form, followed by its chain, in {files}. One in DER form converts with openssl x509 -inform der -in cert.der -out cert.pem; a .pfx file with openssl pkcs12 -in cert.pfx -nokeys -out cert.pem."
        ),
        "own-certificate-no-key" | "own-certificate-key-unreadable" => format!(
            "Put the certificate's private key in PEM form in {files}. A .pfx file gives it with openssl pkcs12 -in cert.pfx -nocerts -nodes -out key.pem."
        ),
        "own-certificate-key-passphrase" => format!(
            "Write the key without its passphrase, with openssl pkey -in key.pem -out key-without-passphrase.pem, and put that in {files}."
        ),
        "own-certificate-key-mismatch" => format!(
            "Put the key the certificate was issued with in {files}: for a pair, openssl x509 -noout -pubkey -in cert.pem and openssl pkey -pubout -in key.pem print the same public key."
        ),
        "own-certificate-not-first" => format!(
            "Put HOST's certificate first in {files}, then the certificates of the authorities that issued it."
        ),
        "own-certificate-wrong-name" => format!(
            "Put a certificate whose names cover HOST in {files}, or set HOST to one of its names. A wildcard covers one level: *.example.com covers oneuptime.example.com."
        ),
        "own-certificate-expired"
        | "own-certificate-not-yet-valid"
        | "own-certificate-expiring" => format!(
            "Put the renewed certificate and its key in {files}: the ingress serves them within a minute or two, with no restart."
        ),
        _ => String::new(),
    }
}

fn read_signing_key(text: &str) -> Result<Arc<dyn SigningKey>, &'static str> {
    if ENCRYPTED_KEY_MARKERS.iter().any(|m| text.contains(m)) {
        return Err("passphrase");
    }
    if !has_private_key_marker(text) {
        return Err("no-key");
    }
    let der = PrivateKeyDer::from_pem_slice(text.as_bytes()).map_err(|_| "unreadable")?;
    rustls::crypto::aws_lc_rs::sign::any_supported_type(&der).map_err(|_| "unreadable")
}

fn cert_matches_key(cert: &ParsedCert, key: &Arc<dyn SigningKey>) -> bool {
    CertifiedKey::new(
        vec![CertificateDer::from(cert.der.clone())],
        Arc::clone(key),
    )
    .keys_match()
    .is_ok()
}

fn hostname_for_cert(host: &str) -> String {
    let value = host.trim().to_ascii_lowercase();
    if value.starts_with('[') {
        return match value.find(']') {
            Some(end) => value[..=end].to_string(),
            None => value,
        };
    }
    if value.split(':').count() > 2 {
        return value;
    }
    match value.rfind(':') {
        Some(colon) => value[..colon].to_string(),
        None => value,
    }
}

/// Validates `SSL_CERTIFICATE_FILE` and `SSL_CERTIFICATE_KEY_FILE` (`OwnCertificate.js`).
pub fn own_certificate_findings(
    settings: &Settings,
    cwd: &Path,
    now: DateTime<Utc>,
) -> Vec<Finding> {
    let cert_val = settings.trimmed("SSL_CERTIFICATE_FILE");
    let key_val = settings.trimmed("SSL_CERTIFICATE_KEY_FILE");
    if cert_val.is_empty() && key_val.is_empty() {
        return Vec::new();
    }
    let mut findings = Vec::new();
    let then = " Then run npm start.";
    if settings.trimmed("PROVISION_SSL") == "true" {
        findings.push(Finding::fix(
            "own-certificate-with-provision-ssl",
            format!("SSL_CERTIFICATE_FILE serves HOST with your own certificate, and PROVISION_SSL=true would have OneUptime order another for it from Let's Encrypt: {CONFIG_FILE} sets both."),
            format!("Set PROVISION_SSL=false in {CONFIG_FILE} to serve your own, or empty SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE to have Let's Encrypt's. Free certificates for custom domains need neither: CUSTOM_DOMAIN_CERTIFICATES=letsencrypt turns them on.{then} See {OWN_CERT_DOCS_URL}"),
        ));
    }
    if cert_val.is_empty() || key_val.is_empty() {
        let (set_name, unset_name) = if !cert_val.is_empty() {
            ("SSL_CERTIFICATE_FILE", "SSL_CERTIFICATE_KEY_FILE")
        } else {
            ("SSL_CERTIFICATE_KEY_FILE", "SSL_CERTIFICATE_FILE")
        };
        findings.push(Finding::fix(
            "own-certificate-incomplete",
            format!("{set_name} is set in {CONFIG_FILE} and {unset_name} is not: the ingress needs both the certificate and its private key."),
            format!("Set both, each to a file in the certs folder (SSL_CERTIFICATE_FILE=./certs/oneuptime.crt, SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key), or empty both.{then} See {OWN_CERT_DOCS_URL}"),
        ));
        return findings;
    }
    let hostname = hostname_for_cert(&settings.trimmed("HOST"));
    if hostname.is_empty() {
        findings.push(Finding::fix(
            "own-certificate-no-host",
            format!("SSL_CERTIFICATE_FILE is set, but HOST in {CONFIG_FILE} is empty, so there is no name to serve your own certificate for."),
            format!("Set HOST to the name people open OneUptime at, which the certificate covers.{then}"),
        ));
        return findings;
    }

    let (texts, key_mode) =
        read_own_certificate_files(&cert_val, &key_val, cwd, then, &mut findings);

    if texts.len() == 2 {
        findings.extend(validate_own_certificate_pair(
            &cert_val, &key_val, &texts[0], &texts[1], &hostname, now, then,
        ));
    }

    if key_mode.is_some_and(|mode| (mode & 0o004) != 0) {
        findings.push(Finding::warn(
            "own-certificate-key-permissions",
            format!("Every user of this server can read the private key in {key_val}."),
            format!(
                "Keep it to its owner: chmod 600 {}. The ingress reads it as root.",
                expand_path(&key_val, cwd).display()
            ),
        ));
    }

    let protocol = settings.trimmed("HTTP_PROTOCOL").to_ascii_lowercase();
    if protocol != "https" {
        let shown = if protocol.is_empty() {
            "empty"
        } else {
            protocol.as_str()
        };
        findings.push(Finding::warn(
            "own-certificate-http-protocol",
            format!("SSL_CERTIFICATE_FILE serves HOST over HTTPS, but HTTP_PROTOCOL in {CONFIG_FILE} is {shown}: OneUptime builds http:// links, and keeps sign-in cookies off HTTPS."),
            format!("Set HTTP_PROTOCOL=https in {CONFIG_FILE}.{then}"),
        ));
    }
    findings
}

fn read_own_certificate_files(
    cert_val: &str,
    key_val: &str,
    cwd: &Path,
    then: &str,
    findings: &mut Vec<Finding>,
) -> (Vec<String>, Option<u32>) {
    let certs_folder = normalize_path(&cwd.join("certs"));
    let real_certs_folder =
        fs::canonicalize(&certs_folder).unwrap_or_else(|_| certs_folder.clone());
    let mut texts: Vec<String> = Vec::new();
    let mut key_mode: Option<u32> = None;

    for (setting, value) in [
        ("SSL_CERTIFICATE_FILE", cert_val),
        ("SSL_CERTIFICATE_KEY_FILE", key_val),
    ] {
        let file = expand_path(value, cwd);
        let is_relative =
            !Path::new(value).is_absolute() && value != "~" && !value.starts_with("~/");
        if !is_relative || !is_inside_folder(&certs_folder, &file) {
            let real_file = fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
            let in_folder = is_inside_folder(&certs_folder, &file)
                || is_inside_folder(&real_certs_folder, &real_file);
            if in_folder {
                let rel = file
                    .strip_prefix(&certs_folder)
                    .or_else(|_| real_file.strip_prefix(&real_certs_folder))
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| {
                        file.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    });
                findings.push(Finding::fix(
                    "own-certificate-outside-certs-folder",
                    format!("{setting}={value} in {CONFIG_FILE} names its file by a path that starts with /, which the ingress, where the certs folder has a path of its own, does not have."),
                    format!("Set {setting}=./certs/{rel} in {CONFIG_FILE}.{then} See {OWN_CERT_DOCS_URL}"),
                ));
            } else {
                let base = file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                findings.push(Finding::fix(
                    "own-certificate-outside-certs-folder",
                    format!("{setting}={value} in {CONFIG_FILE} names a file outside the certs folder, {}, the only folder Docker Compose mounts in the ingress.", certs_folder.display()),
                    format!("Copy it into the certs folder (cp {} {}/), and set {setting}=./certs/{base} in {CONFIG_FILE}.{then} See {OWN_CERT_DOCS_URL}", file.display(), certs_folder.display()),
                ));
            }
            continue;
        }
        if file.exists() {
            let real_file = fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
            if !is_inside_folder(&real_certs_folder, &real_file) {
                findings.push(Finding::fix(
                    "own-certificate-outside-certs-folder",
                    format!("{setting}={value} in {CONFIG_FILE} is a link to {}, outside the certs folder, which the ingress does not see.", real_file.display()),
                    format!("Copy the file itself into the certs folder in place of the link (cp --remove-destination {} {}). When it is renewed, copy it again.{then} See {OWN_CERT_DOCS_URL}", real_file.display(), file.display()),
                ));
                continue;
            }
        }
        let named = format!("{setting} names {value}");
        let meta = match fs::metadata(&file) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let id = "own-certificate-file-missing";
                findings.push(Finding::fix(
                    id,
                    format!("{named}, which does not exist."),
                    format!("{}{then} See {OWN_CERT_DOCS_URL}", own_cert_fix_of(id)),
                ));
                continue;
            }
            Err(error) => {
                findings.push(Finding::warn(
                    "own-certificate-file-unreadable",
                    format!("{named}, which cannot be read ({error}). This user cannot check it, so npm start did not."),
                    format!("Run npm start as the user that owns {}, or check it with sudo npm run doctor.", file.display()),
                ));
                continue;
            }
        };
        if !meta.is_file() {
            let id = "own-certificate-not-a-file";
            findings.push(Finding::fix(
                id,
                format!("{named}, which is not a file."),
                format!("{}{then} See {OWN_CERT_DOCS_URL}", own_cert_fix_of(id)),
            ));
            continue;
        }
        if meta.len() > OWN_CERT_MAX_BYTES {
            let id = "own-certificate-file-too-large";
            findings.push(Finding::fix(
                id,
                format!("{named}, which is larger than 1 MB: no certificate or key is."),
                format!("{}{then} See {OWN_CERT_DOCS_URL}", own_cert_fix_of(id)),
            ));
            continue;
        }
        match fs::read_to_string(&file) {
            Ok(text) => {
                texts.push(text);
                if setting == "SSL_CERTIFICATE_KEY_FILE" {
                    key_mode = Some(meta.permissions().mode());
                }
            }
            Err(error) => {
                findings.push(Finding::warn(
                    "own-certificate-file-unreadable",
                    format!("{named}, which cannot be read ({error}). This user cannot check it, so npm start did not."),
                    format!("Run npm start as the user that owns {}, or check it with sudo npm run doctor.", file.display()),
                ));
            }
        }
    }

    (texts, key_mode)
}

fn validate_own_certificate_pair(
    cert_val: &str,
    key_val: &str,
    cert_pem: &str,
    key_pem: &str,
    hostname: &str,
    now: DateTime<Utc>,
    then: &str,
) -> Vec<Finding> {
    let blocks = certificate_blocks(cert_pem);
    let parsed: Vec<Option<ParsedCert>> = blocks.iter().map(|b| parse_cert_body(b)).collect();
    let unreadable = parsed.iter().filter(|c| c.is_none()).count();
    let certs: Vec<ParsedCert> = parsed.into_iter().flatten().collect();
    let first_cert = certs.first().filter(|_| unreadable == 0);
    let mut pair_findings: Vec<Finding> = Vec::new();
    let push_stop = |list: &mut Vec<Finding>, id: &str, msg: String| {
        list.push(Finding::fix(
            id,
            msg,
            format!("{}{then} See {OWN_CERT_DOCS_URL}", own_cert_fix_of(id)),
        ));
    };

    if blocks.is_empty() {
        push_stop(
            &mut pair_findings,
            "own-certificate-no-certificate",
            format!("{cert_val} (SSL_CERTIFICATE_FILE) holds no certificate in PEM form (-----BEGIN CERTIFICATE-----)."),
        );
    } else if unreadable > 0 {
        let block_word = if unreadable == 1 { "block" } else { "blocks" };
        push_stop(
            &mut pair_findings,
            "own-certificate-unreadable",
            format!("{cert_val} (SSL_CERTIFICATE_FILE) holds {unreadable} {block_word} marked as a certificate that cannot be read as one."),
        );
    }

    if let Some(cert) = first_cert {
        if cert.valid_to <= now {
            push_stop(
                &mut pair_findings,
                "own-certificate-expired",
                format!(
                    "The certificate in {cert_val} expired on {}, so browsers refuse it.",
                    day_of(cert.valid_to)
                ),
            );
        } else if cert.valid_from > now {
            push_stop(
                &mut pair_findings,
                "own-certificate-not-yet-valid",
                format!("The certificate in {cert_val} is valid only from {}, so browsers refuse it until then.", day_of(cert.valid_from)),
            );
        }
        if !cert.covers(hostname) {
            let names = cert.names();
            let listed_names = if names.is_empty() {
                "no name".to_string()
            } else {
                names.join(", ")
            };
            push_stop(
                &mut pair_findings,
                "own-certificate-wrong-name",
                format!("The certificate in {cert_val} is for {listed_names}, which does not cover {hostname}, HOST's name, so browsers refuse it."),
            );
        }
    }

    let key = match read_signing_key(key_pem) {
        Ok(key) => Some(key),
        Err("passphrase") => {
            push_stop(
                &mut pair_findings,
                "own-certificate-key-passphrase",
                format!("The private key in {key_val} (SSL_CERTIFICATE_KEY_FILE) needs a passphrase, which nginx cannot type."),
            );
            None
        }
        Err("no-key") => {
            push_stop(
                &mut pair_findings,
                "own-certificate-no-key",
                format!("{key_val} (SSL_CERTIFICATE_KEY_FILE) holds no private key in PEM form (-----BEGIN PRIVATE KEY-----)."),
            );
            None
        }
        Err(_) => {
            push_stop(
                &mut pair_findings,
                "own-certificate-key-unreadable",
                format!("{key_val} (SSL_CERTIFICATE_KEY_FILE) cannot be read as a private key."),
            );
            None
        }
    };

    if let (Some(cert), Some(key)) = (first_cert, &key) {
        if !cert_matches_key(cert, key) {
            if certs[1..].iter().any(|later| cert_matches_key(later, key)) {
                push_stop(
                    &mut pair_findings,
                    "own-certificate-not-first",
                    format!("The private key in {key_val} belongs to a certificate after the first one in {cert_val}, and nginx serves the first: HOST's certificate has to come first, then its chain."),
                );
            } else {
                push_stop(
                    &mut pair_findings,
                    "own-certificate-key-mismatch",
                    format!("The private key in {key_val} is not the key of the certificate in {cert_val}, so nginx cannot serve them."),
                );
            }
        }
    }

    if let Some(cert) = first_cert.filter(|_| !pair_findings.iter().any(|f| f.level == Level::Fix))
    {
        let days = (cert.valid_to - now)
            .num_milliseconds()
            .div_euclid(MILLIS_PER_DAY);
        if days <= OWN_CERT_EXPIRY_WARN_DAYS {
            let d = days.max(0);
            let day_word = if d == 1 { "day" } else { "days" };
            let id = "own-certificate-expiring";
            pair_findings.push(Finding::warn(
                id,
                format!(
                    "The certificate in {cert_val} expires on {}, in {d} {day_word}.",
                    day_of(cert.valid_to)
                ),
                own_cert_fix_of(id),
            ));
        }
        let names = cert.names();
        let listed_names = if names.is_empty() {
            "no name".to_string()
        } else {
            names.join(", ")
        };
        pair_findings.push(Finding::ok(
            "own-certificate-valid",
            format!(
                "HOST ({hostname}) is served with the certificate in {cert_val}, issued by {} for {listed_names}; it expires on {}.",
                cert.issuer(),
                day_of(cert.valid_to),
            ),
        ));
    }

    pair_findings
}

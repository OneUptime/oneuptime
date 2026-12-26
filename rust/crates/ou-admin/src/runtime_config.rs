//! OneUptime Health's check of this server's own settings, "Environment
//! configuration" (`runtime-config`), as the Node release made it
//! (`InstallationHealthUtil.runtimeConfigFindings` and the facts
//! `AdminHealth.ts`'s `runtimeConfig` read):
//!
//! - whether ENCRYPTION_SECRET is the key the database was encrypted with
//!   (the database's key check, #12874), with Adopt ENCRYPTION_SECRET offered
//!   when the key the data was written with is lost for good (#13026);
//! - NODE_TLS_REJECT_UNAUTHORIZED=0, with which this process checks no server's
//!   certificate (#17957);
//! - ENCRYPTION_SECRET, REGISTER_PROBE_KEY, ONEUPTIME_SECRET and the datastore
//!   passwords still a value the repository ships, and incoming email on
//!   without a webhook secret it may use (what the app says at boot, #12774);
//! - PostgreSQL over TLS without its certificate checked (#12856), telemetry
//!   acknowledged before ClickHouse stores it, and the settings this process
//!   found invalid and ran without (#12772);
//! - the certificate authorities of your own it trusts (NODE_EXTRA_CA_CERTS,
//!   #12974), and what the Helm chart found wrong with its values as it
//!   rendered (CHART_FINDINGS_FILE, #12860).
//!
//! The facts are this process's own: the Node release read every process's
//! where they said them, and this one's where none did, which is what this
//! release reads.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeZone, Utc};
use ou_config::js;
use ou_config::setup::{
    is_shipped_secret_value, usable_inbound_email_webhook_secret, EncryptionSettings, InstallKind,
    SetupConfig,
};
use ou_config::EnvSource;
use ou_http_kit::CertificateCheck;
use ou_setup::key_check::{health_answer, read_for_health, KeyCheckResult};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::health_catalogue::{catalogue, finding, HealthAction, HealthFinding, HealthLink};
use crate::status_health::InstallationHealthLevel;

/// The check (`InstallationHealthCheck.RuntimeConfig`).
pub const RUNTIME_CONFIG_CHECK: &str = "runtime-config";
/// The fix the mismatch offers (`InstallationHealthActionKind.AdoptEncryptionSecret`).
pub const ADOPT_ENCRYPTION_SECRET: &str = "adopt-encryption-secret";
/// The setting the chart sets to its findings' file in the app pod.
pub const CHART_FINDINGS_FILE_SETTING: &str = "CHART_FINDINGS_FILE";
/// The setting that names the file of certificate authorities of your own.
pub const NODE_EXTRA_CA_CERTS: &str = "NODE_EXTRA_CA_CERTS";
/// How long before one of them expires OneUptime Health says so.
pub const TRUSTED_CA_CERTIFICATE_EXPIRY_WARN_DAYS: i64 = 30;
/// How long a sample of the stored values stands for the key check, where
/// the database keeps none (`HEALTH_SAMPLE_KEPT_FOR_MS`).
pub const KEY_CHECK_SAMPLE_KEPT_FOR: Duration = Duration::from_secs(60);
/// The findings.json the chart writes is this version; a later one adds fields.
pub const CHART_FINDINGS_VERSION: i64 = 1;
/// The most chart findings read.
pub const CHART_FINDINGS_LIMIT: usize = 50;
/// The longest text of a chart finding kept.
pub const CHART_FINDING_TEXT_LIMIT: usize = 2000;
/// A setting's name, as a finding shows it.
const SETTING_NAME_MAX_LENGTH: usize = 100;
const SECONDS_IN_A_DAY: i64 = 24 * 60 * 60;

/// What this process says of its own settings
/// (`InstallationHealthRuntimeConfig`), read once from its environment, as
/// the Node release's EnvironmentConfig read them as it started. Names of
/// settings, never their values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeConfigFacts {
    /// NODE_TLS_REJECT_UNAUTHORIZED=0: no server's certificate is checked.
    pub is_tls_verify_disabled: bool,
    /// PostgreSQL over TLS, its certificate not checked.
    pub is_database_tls_unverified: bool,
    /// ENCRYPTION_SECRET unset, blank or a value the repository ships.
    pub is_encryption_secret_shipped: bool,
    /// REGISTER_PROBE_KEY unset or a value the repository ships.
    pub is_register_probe_key_shipped: bool,
    /// ONEUPTIME_SECRET unset or a value the repository ships.
    pub is_cluster_key_shipped: bool,
    /// The datastore passwords that still hold a value the repository ships.
    pub shipped_datastore_passwords: Vec<String>,
    /// INBOUND_EMAIL_DOMAIN set without a webhook secret OneUptime may use.
    pub is_inbound_email_secret_missing: bool,
    /// TELEMETRY_WAIT_FOR_ASYNC_INSERT off.
    pub is_telemetry_fire_and_forget: bool,
    /// ENVIRONMENT (or NODE_ENV) development or test.
    pub is_development: bool,
    /// The file NODE_EXTRA_CA_CERTS names.
    pub trusted_ca_file: Option<String>,
    /// The file CHART_FINDINGS_FILE names.
    pub chart_findings_file: Option<String>,
}

impl RuntimeConfigFacts {
    /// The facts as `env` has them.
    pub fn from_env(env: &EnvSource) -> Self {
        let named = |key: &str| {
            env.get(key)
                .map(|value| js::trim(value).to_string())
                .filter(|value| !value.is_empty())
        };
        let shipped_password = |key: &str, value: Option<&str>| {
            value
                .filter(|value| !js::trim(value).is_empty() && is_shipped_secret_value(Some(value)))
                .map(|_| key.to_string())
        };
        // VALKEY_PASSWORD, or the REDIS_PASSWORD it was called before (`getCacheEnvVar`).
        let valkey_password = env
            .get_non_empty("VALKEY_PASSWORD")
            .or_else(|| env.get_non_empty("REDIS_PASSWORD"));
        let shipped_datastore_passwords = [
            shipped_password("DATABASE_PASSWORD", env.get("DATABASE_PASSWORD")),
            shipped_password("CLICKHOUSE_PASSWORD", env.get("CLICKHOUSE_PASSWORD")),
            shipped_password("VALKEY_PASSWORD", valkey_password.as_deref()),
        ]
        .into_iter()
        .flatten()
        .collect();
        let environment = |key: &str| js::trim(env.get(key).unwrap_or_default()).to_lowercase();
        let is_development = ["development", "test"].contains(&environment("ENVIRONMENT").as_str())
            || ["development", "test"].contains(&environment("NODE_ENV").as_str());
        let telemetry_wait = js::trim(
            env.get("TELEMETRY_WAIT_FOR_ASYNC_INSERT")
                .unwrap_or_default(),
        )
        .to_lowercase();
        Self {
            // What this process's connections go by, not what `env` says of it.
            is_tls_verify_disabled: CertificateCheck::of_process() == CertificateCheck::Skipped,
            is_database_tls_unverified: ou_config::datastores::DatastoreConfig::from_env(env)
                .postgres
                .tls
                .is_some_and(|tls| !tls.verify),
            is_encryption_secret_shipped: encryption_settings(env).is_insecure,
            is_register_probe_key_shipped: is_shipped_secret_value(env.get("REGISTER_PROBE_KEY")),
            is_cluster_key_shipped: is_shipped_secret_value(env.get("ONEUPTIME_SECRET")),
            shipped_datastore_passwords,
            is_inbound_email_secret_missing: env.get_non_empty("INBOUND_EMAIL_DOMAIN").is_some()
                && usable_inbound_email_webhook_secret(env.get("INBOUND_EMAIL_WEBHOOK_SECRET"))
                    .is_none(),
            is_telemetry_fire_and_forget: telemetry_wait == "false" || telemetry_wait == "0",
            is_development,
            trusted_ca_file: named(NODE_EXTRA_CA_CERTS),
            chart_findings_file: named(CHART_FINDINGS_FILE_SETTING),
        }
    }
}

/// ENCRYPTION_SECRET and the key it replaces, as `env` has them.
pub fn encryption_settings(env: &EnvSource) -> EncryptionSettings {
    SetupConfig::from_env(env).encryption
}

/// The key checks samples stood for, by database, for
/// [`KEY_CHECK_SAMPLE_KEPT_FOR`]: a sample reads up to twelve stored values.
fn kept_samples() -> &'static Mutex<HashMap<String, (Instant, KeyCheckResult)>> {
    static SAMPLES: OnceLock<Mutex<HashMap<String, (Instant, KeyCheckResult)>>> = OnceLock::new();
    SAMPLES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// What the database's key check says of ENCRYPTION_SECRET, for OneUptime
/// Health: `"matches"`, `"mismatch"` or `"unknown"`
/// (`EncryptionKeyCheck.toHealthAnswer(readForHealth())`).
pub async fn read_key_check(pool: &PgPool, settings: &EncryptionSettings) -> &'static str {
    let options = pool.connect_options();
    let database = format!(
        "{}:{}/{}",
        options.get_host(),
        options.get_port(),
        options.get_database().unwrap_or_default()
    );
    let kept = {
        let samples = match kept_samples().lock() {
            Ok(samples) => samples,
            Err(poisoned) => poisoned.into_inner(),
        };
        samples
            .get(&database)
            .filter(|(at, _)| at.elapsed() < KEY_CHECK_SAMPLE_KEPT_FOR)
            .map(|(_, result)| result.clone())
    };
    let result = read_for_health(pool, settings).await;
    if let Some(why) = &result.reason {
        tracing::warn!(
            "AdminHealth: could not tell whether ENCRYPTION_SECRET is the key this database was encrypted with: {why}"
        );
    }
    // A sample (no check stored) is kept a minute; a stored check is read every time.
    let result = match (&result.sample, kept) {
        (Some(_), Some(kept)) => kept,
        (Some(_), None) => {
            let mut samples = match kept_samples().lock() {
                Ok(samples) => samples,
                Err(poisoned) => poisoned.into_inner(),
            };
            samples.insert(database, (Instant::now(), result.clone()));
            result
        }
        (None, _) => result,
    };
    health_answer(&result)
}

/// One certificate of the file NODE_EXTRA_CA_CERTS names
/// (`InstallationHealthTrustedCaCertificate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedCaCertificate {
    /// "CN=Example Root CA, O=Example".
    pub subject: String,
    /// Who issued it, written as `subject` is.
    pub issuer: String,
    /// From when it is valid.
    pub valid_from: DateTime<Utc>,
    /// When it expires.
    pub expires_at: DateTime<Utc>,
    /// Whole days left, rounded down; below 0 once it has expired.
    pub days_until_expiry: i64,
    /// SHA-256, as OpenSSL shows it (AB:CD:...).
    pub fingerprint: String,
    /// A certificate authority (basicConstraints CA:TRUE), not a server's own.
    pub is_certificate_authority: bool,
}

/// The file NODE_EXTRA_CA_CERTS names, as read
/// (`InstallationHealthTrustedCaCertificates`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedCaCertificates {
    /// Its certificates, in the file's order.
    pub certificates: Vec<TrustedCaCertificate>,
    /// The blocks marked as certificates that are not one it can read.
    pub unreadable_blocks: u64,
    /// It could not be read.
    pub is_unreadable: bool,
    /// Why it could not be read: the error's code, such as ENOENT.
    pub reason: Option<String>,
}

/// The code Node.js gives an error reading a file (`reasonOf`).
fn file_error_code(error: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::NotFound => "ENOENT",
        ErrorKind::PermissionDenied => "EACCES",
        ErrorKind::IsADirectory => "EISDIR",
        ErrorKind::InvalidData => "ERR_INVALID_DATA",
        _ => "unknown",
    }
    .to_string()
}

/// "CN=Example Root CA, O=Example": each attribute of `name`, in its order.
fn one_line(name: &x509_parser::x509::X509Name<'_>) -> String {
    name.iter_attributes()
        .filter_map(|attribute| {
            let short = x509_parser::objects::oid2abbrev(
                attribute.attr_type(),
                x509_parser::objects::oid_registry(),
            )
            .ok()?;
            let value = attribute.as_str().ok()?;
            Some(format!("{short}={}", js::trim(value)))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The certificates of a PEM bundle, as OpenSSL finds them, and how many
/// blocks marked as certificates are not one it can read: those are skipped
/// (`TrustedCaCertificates.parse`).
fn certificates_of(pem: &str, now: DateTime<Utc>) -> (Vec<TrustedCaCertificate>, u64) {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut certificates = Vec::new();
    let mut unreadable_blocks = 0;
    let mut rest = pem;
    while let Some(start) = rest.find(BEGIN) {
        let after = &rest[start + BEGIN.len()..];
        let Some(end) = after.find(END) else {
            break;
        };
        let body: String = after[..end]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        rest = &after[end + END.len()..];
        let Ok(der) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, body)
        else {
            unreadable_blocks += 1;
            continue;
        };
        let Ok((_, certificate)) = x509_parser::parse_x509_certificate(&der) else {
            unreadable_blocks += 1;
            continue;
        };
        let validity = certificate.validity();
        let (Some(valid_from), Some(expires_at)) = (
            Utc.timestamp_opt(validity.not_before.timestamp(), 0)
                .single(),
            Utc.timestamp_opt(validity.not_after.timestamp(), 0)
                .single(),
        ) else {
            unreadable_blocks += 1;
            continue;
        };
        let fingerprint = Sha256::digest(&der)
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        certificates.push(TrustedCaCertificate {
            subject: one_line(certificate.subject()),
            issuer: one_line(certificate.issuer()),
            valid_from,
            expires_at,
            days_until_expiry: (expires_at - now)
                .num_seconds()
                .div_euclid(SECONDS_IN_A_DAY),
            fingerprint,
            is_certificate_authority: certificate
                .basic_constraints()
                .ok()
                .flatten()
                .is_some_and(|constraints| constraints.value.ca),
        });
    }
    (certificates, unreadable_blocks)
}

/// The file `file` and what it holds, read at `now`. Never fails: a file
/// that cannot be read is said so, with the error's code
/// (`TrustedCaCertificates.readForHealth`).
pub fn read_trusted_ca_certificates(file: &str, now: DateTime<Utc>) -> TrustedCaCertificates {
    match std::fs::read(file) {
        Ok(bytes) => {
            let (certificates, unreadable_blocks) =
                certificates_of(&String::from_utf8_lossy(&bytes), now);
            TrustedCaCertificates {
                certificates,
                unreadable_blocks,
                is_unreadable: false,
                reason: None,
            }
        }
        Err(error) => TrustedCaCertificates {
            certificates: Vec::new(),
            unreadable_blocks: 0,
            is_unreadable: true,
            reason: Some(file_error_code(&error)),
        },
    }
}

/// What the Helm chart found wrong with its values as it rendered
/// (`InstallationHealthChartFinding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartFinding {
    /// The chart's id, the same on every render.
    pub id: String,
    /// "fix" where the chart says ACTION REQUIRED.
    pub is_fix: bool,
    /// What is wrong and why, in the chart's words (English).
    pub words: String,
    /// What to change; none where the chart gives none.
    pub fix: Option<String>,
    /// The Helm value to change.
    pub setting: Option<String>,
    /// The id of the app's own finding that says the same.
    pub covers: Option<String>,
}

/// An id as the chart writes them: lower case words joined by dashes.
fn is_chart_finding_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && id.chars().count() <= 100
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn chart_text(value: Option<&Value>) -> Option<String> {
    let text = js::trim(value?.as_str()?);
    (!text.is_empty()).then(|| text.chars().take(CHART_FINDING_TEXT_LIMIT).collect())
}

/// The findings in a findings.json the chart rendered, or `None` when it is
/// not one (`parseChartFindings`).
pub fn parse_chart_findings(value: &Value) -> Option<Vec<ChartFinding>> {
    let object = value.as_object()?;
    let entries = object.get("findings")?.as_array()?;
    let version = object.get("version")?;
    let is_whole = version.as_i64().is_some()
        || version
            .as_f64()
            .is_some_and(|number| number.fract() == 0.0 && number.is_finite());
    let number = version.as_f64()?;
    if !is_whole || number < CHART_FINDINGS_VERSION as f64 {
        return None;
    }
    let mut findings: Vec<ChartFinding> = Vec::new();
    for entry in entries {
        if findings.len() >= CHART_FINDINGS_LIMIT {
            break;
        }
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let (Some(id), Some(words)) = (chart_text(entry.get("id")), chart_text(entry.get("words")))
        else {
            continue;
        };
        if !is_chart_finding_id(&id) || findings.iter().any(|found| found.id == id) {
            continue;
        }
        findings.push(ChartFinding {
            id,
            is_fix: entry.get("severity").and_then(Value::as_str) == Some("fix"),
            words,
            fix: chart_text(entry.get("fix")),
            setting: chart_text(entry.get("setting")),
            covers: chart_text(entry.get("covers")).filter(|covers| is_chart_finding_id(covers)),
        });
    }
    Some(findings)
}

/// The chart's findings in `file`: `None` when it could not be read or is
/// not the chart's, which is said, never taken for none (`readChartFindings`).
pub fn read_chart_findings(file: &str) -> Option<Vec<ChartFinding>> {
    let text = std::fs::read_to_string(file).ok()?;
    parse_chart_findings(&serde_json::from_str(&text).ok()?)
}

/// What one ask of OneUptime Health reads of this process's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeConfigRead {
    /// What the process read as it started.
    pub facts: RuntimeConfigFacts,
    /// The database's key check: "matches", "mismatch" or "unknown".
    pub key_check: &'static str,
    /// The settings this process found invalid, by name.
    pub invalid_env_vars: Vec<String>,
    /// The file NODE_EXTRA_CA_CERTS names, read; none where it names none.
    pub trusted_ca: Option<TrustedCaCertificates>,
    /// The chart's findings: none where no chart writes them, `Some(None)`
    /// where the file could not be read.
    pub chart_findings: Option<Option<Vec<ChartFinding>>>,
}

impl RuntimeConfigRead {
    /// What `facts` name, read now.
    pub fn read_files(
        facts: RuntimeConfigFacts,
        key_check: &'static str,
        now: DateTime<Utc>,
    ) -> Self {
        let trusted_ca = facts
            .trusted_ca_file
            .as_deref()
            .map(|file| read_trusted_ca_certificates(file, now));
        let chart_findings = facts
            .chart_findings_file
            .as_deref()
            .map(read_chart_findings);
        Self {
            facts,
            key_check,
            invalid_env_vars: ou_config::invalid_settings(),
            trusted_ca,
            chart_findings,
        }
    }
}

/// What the findings of the check need beside what was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeConfigContext {
    /// How this server was installed.
    pub install_kind: InstallKind,
    /// PostgreSQL answers: a key check not read is said only then.
    pub is_postgres_connected: bool,
    /// An admin chose to do without global probes (the setup checklist's
    /// Probes step skipped, with none reporting).
    pub is_probes_step_skipped: bool,
    /// ENCRYPTION_SECRET_PREVIOUS is set: a rotation is under way, and
    /// Adopt ENCRYPTION_SECRET is not offered.
    pub is_encryption_secret_rotating: bool,
}

/// Settings' names as a finding shows them: each an environment variable's
/// name, once (`settingNames`).
fn setting_names(names: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for name in names {
        let trimmed = js::trim(name);
        let is_name = trimmed.len() <= SETTING_NAME_MAX_LENGTH
            && trimmed
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase())
            && trimmed
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if is_name && !kept.iter().any(|seen| seen == trimmed) {
            kept.push(trimmed.to_string());
        }
    }
    kept
}

/// A link to each setting's row in Settings > Configuration (`settingLinksOf`).
pub(crate) fn setting_links(names: &[String]) -> Vec<HealthLink> {
    let configuration = catalogue().admin_path("configuration");
    let mut links: Vec<HealthLink> = Vec::new();
    for entry in names {
        let name: String = js::trim(entry)
            .chars()
            .enumerate()
            .take_while(|(at, c)| {
                c.is_ascii_alphabetic() || *c == '_' || (*at > 0 && c.is_ascii_digit())
            })
            .map(|(_, c)| c)
            .collect();
        if !name.is_empty() && !links.iter().any(|link| link.text == name) {
            links.push(HealthLink {
                text: name.clone(),
                admin_path: format!("{configuration}#{name}"),
            });
        }
    }
    links
}

/// The findings of the certificate authorities of your own
/// (`trustedCaCertificateFindings`): the file unreadable or holding none, or
/// each certificate expired or expiring within
/// [`TRUSTED_CA_CERTIFICATE_EXPIRY_WARN_DAYS`], soonest first.
fn trusted_ca_findings(
    trusted: &TrustedCaCertificates,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let reason = trusted.reason.clone().unwrap_or_else(|| "-".to_string());
    if trusted.is_unreadable || trusted.certificates.is_empty() {
        let built = finding(
            "trusted-ca-certificates-unreadable",
            InstallationHealthLevel::Fix,
            install_kind,
        )
        .value("reason", reason);
        let built = if trusted.is_unreadable {
            built
        } else {
            built.words(catalogue.sentence("trustedCaNoCertificates"))
        };
        return vec![built.build()];
    }
    let mut soon: Vec<&TrustedCaCertificate> = trusted
        .certificates
        .iter()
        .filter(|certificate| {
            certificate.days_until_expiry <= TRUSTED_CA_CERTIFICATE_EXPIRY_WARN_DAYS
        })
        .collect();
    soon.sort_by_key(|certificate| certificate.days_until_expiry);
    soon.into_iter()
        .map(|certificate| {
            let suffix: String = certificate
                .fingerprint
                .chars()
                .filter(char::is_ascii_hexdigit)
                .map(|c| c.to_ascii_lowercase())
                .take(16)
                .collect();
            let id = format!("trusted-ca-certificate-expiry-{suffix}");
            let is_expired = certificate.days_until_expiry < 0;
            let built = finding(
                &id,
                if is_expired {
                    InstallationHealthLevel::Fix
                } else {
                    InstallationHealthLevel::Warn
                },
                install_kind,
            )
            .value("subject", certificate.subject.clone())
            .time("expiresAt", certificate.expires_at);
            let built = if is_expired {
                built
            } else {
                built.words(catalogue.sentence("trustedCaExpiring")).plural(
                    "expiresIn",
                    catalogue.plural(
                        "days",
                        u64::try_from(certificate.days_until_expiry.max(1)).unwrap_or(1),
                    ),
                )
            };
            built.build()
        })
        .collect()
}

/// What the app says once at boot about its settings
/// (`bootWarningFindings`): the three secrets are silent in development.
fn boot_warning_findings(
    read: &RuntimeConfigRead,
    context: &RuntimeConfigContext,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let facts = &read.facts;
    let mut findings = Vec::new();
    if facts.is_register_probe_key_shipped && !facts.is_development {
        findings.push(
            finding(
                "shipped-probe-key",
                if context.is_probes_step_skipped {
                    InstallationHealthLevel::Warn
                } else {
                    InstallationHealthLevel::Fix
                },
                context.install_kind,
            )
            .guide_path(catalogue.guide("registerProbeKey"))
            .build(),
        );
    }
    if facts.is_cluster_key_shipped && !facts.is_development {
        findings.push(
            finding(
                "shipped-cluster-key",
                InstallationHealthLevel::Warn,
                context.install_kind,
            )
            .guide_path(catalogue.guide("oneuptimeSecret"))
            .build(),
        );
    }
    let passwords = setting_names(&facts.shipped_datastore_passwords);
    if !passwords.is_empty() && !facts.is_development {
        findings.push(
            finding(
                "shipped-datastore-password",
                InstallationHealthLevel::Warn,
                context.install_kind,
            )
            .value("settings", passwords.join(", "))
            .guide_path(catalogue.guide("datastorePasswords"))
            .build(),
        );
    }
    if facts.is_inbound_email_secret_missing {
        findings.push(
            finding(
                "inbound-email-secret-missing",
                InstallationHealthLevel::Fix,
                context.install_kind,
            )
            .guide_path(catalogue.guide("inboundEmailSecret"))
            .build(),
        );
    }
    findings
}

/// The chart's findings beside the app's own (`addChartConfigurationFindings`):
/// one the app says too is said once, in the chart's words, with the app's
/// links; a file the chart wrote that could not be read is said.
fn add_chart_findings(
    chart_findings: &Option<Vec<ChartFinding>>,
    facts: &RuntimeConfigFacts,
    findings: &mut Vec<HealthFinding>,
) {
    let Some(chart_findings) = chart_findings else {
        findings.push(
            finding(
                "chart-configuration",
                InstallationHealthLevel::Warn,
                InstallKind::Unknown,
            )
            .build(),
        );
        return;
    };
    // What the app read itself, by its finding's id (`judgeChartFindings`).
    let app_says: BTreeMap<&str, bool> = BTreeMap::from([(
        "inbound-email-secret-missing",
        facts.is_inbound_email_secret_missing,
    )]);
    let mut say: Vec<&ChartFinding> = Vec::new();
    let mut replaces: Vec<String> = Vec::new();
    for chart_finding in chart_findings {
        let app = chart_finding
            .covers
            .as_deref()
            .and_then(|covers| app_says.get(covers).copied());
        if app == Some(false) {
            continue;
        }
        if let (Some(true), Some(covers)) = (app, chart_finding.covers.as_ref()) {
            if !replaces.contains(covers) {
                replaces.push(covers.clone());
            }
        }
        say.push(chart_finding);
    }
    let mut replaced: BTreeMap<String, HealthFinding> = BTreeMap::new();
    findings.retain(|found| {
        if replaces.contains(&found.id) {
            replaced.insert(found.id.clone(), found.clone());
            return false;
        }
        true
    });
    let title = catalogue()
        .finding("chart-configuration")
        .map(|entry| entry.title.clone())
        .unwrap_or_default();
    for chart_finding in say {
        let stood_for = chart_finding
            .covers
            .as_ref()
            .and_then(|covers| replaced.get(covers));
        let mut built = finding(
            &format!("chart-configuration-{}", chart_finding.id),
            if chart_finding.is_fix {
                InstallationHealthLevel::Fix
            } else {
                InstallationHealthLevel::Warn
            },
            InstallKind::Unknown,
        )
        .title(&title)
        .words(&chart_finding.words)
        .fix(chart_finding.fix.as_deref().unwrap_or_default());
        if let Some(setting) = &chart_finding.setting {
            built = built.value("setting", setting.clone());
        }
        // The app's own finding's page and guide; with none, the catalogue's guide.
        if let Some(found) = stood_for {
            built = built
                .admin_path(found.admin_path.as_deref().unwrap_or_default())
                .guide_path(found.guide_path.as_deref().unwrap_or_default());
        }
        findings.push(built.build());
    }
}

/// The findings of the check (`runtimeConfigFindings`, but the shared
/// visitor addresses, a check of their own).
pub fn runtime_config_findings(
    read: &RuntimeConfigRead,
    context: &RuntimeConfigContext,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let facts = &read.facts;
    let mut findings = Vec::new();

    // This process's own, each (`processConfigFindings`). The guide says how to put the first
    // right: no page is about it.
    if facts.is_tls_verify_disabled {
        findings.push(
            finding(
                "insecure-tls-bypass",
                InstallationHealthLevel::Fix,
                context.install_kind,
            )
            .build(),
        );
    }
    if facts.is_encryption_secret_shipped && !facts.is_development {
        findings.push(
            finding(
                "shipped-encryption-secret",
                InstallationHealthLevel::Fix,
                context.install_kind,
            )
            .admin_path(catalogue.admin_path("setup"))
            .build(),
        );
    }

    if let Some(trusted) = &read.trusted_ca {
        findings.extend(trusted_ca_findings(trusted, context.install_kind));
    }
    findings.extend(boot_warning_findings(read, context));

    // A warning, not a fix: a CA given without verification on is not checked by default.
    if facts.is_database_tls_unverified {
        findings.push(
            finding(
                "database-tls-unverified",
                InstallationHealthLevel::Warn,
                context.install_kind,
            )
            .admin_path(catalogue.admin_path("postgres"))
            .build(),
        );
    }
    if facts.is_telemetry_fire_and_forget {
        findings.push(
            finding(
                "telemetry-fire-and-forget",
                InstallationHealthLevel::Warn,
                context.install_kind,
            )
            .guide_path(catalogue.guide("changedDefaults"))
            .build(),
        );
    }

    // Every edition, and in development too: a key the data was not written with breaks it.
    match read.key_check {
        "mismatch" => {
            let mut built = finding(
                "encryption-secret-mismatch",
                InstallationHealthLevel::Fix,
                context.install_kind,
            )
            .guide_path(catalogue.guide("encryptionSecretMismatch"));
            if !context.is_encryption_secret_rotating {
                built = built.action(HealthAction::new(ADOPT_ENCRYPTION_SECRET, BTreeMap::new()));
            }
            findings.push(built.build());
        }
        "unknown" if context.is_postgres_connected => {
            findings.push(
                finding(
                    "encryption-secret-unchecked",
                    InstallationHealthLevel::Warn,
                    context.install_kind,
                )
                .admin_path(catalogue.admin_path("migrations"))
                .build(),
            );
        }
        _ => {}
    }

    let invalid = setting_names(&read.invalid_env_vars);
    if !invalid.is_empty() {
        findings.push(
            finding(
                "invalid-environment-config",
                InstallationHealthLevel::Warn,
                context.install_kind,
            )
            .value("vars", invalid.join(", "))
            .links(setting_links(&invalid))
            .build(),
        );
    }

    if let Some(chart_findings) = &read.chart_findings {
        add_chart_findings(chart_findings, facts, &mut findings);
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair};
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn env(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_pairs(pairs.iter().copied())
    }

    fn context() -> RuntimeConfigContext {
        RuntimeConfigContext {
            install_kind: InstallKind::DockerCompose,
            is_postgres_connected: true,
            is_probes_step_skipped: false,
            is_encryption_secret_rotating: false,
        }
    }

    fn read(facts: RuntimeConfigFacts, key_check: &'static str) -> RuntimeConfigRead {
        RuntimeConfigRead {
            facts,
            key_check,
            invalid_env_vars: Vec::new(),
            trusted_ca: None,
            chart_findings: None,
        }
    }

    fn ids(findings: &[HealthFinding]) -> Vec<(String, InstallationHealthLevel)> {
        findings
            .iter()
            .map(|found| (found.id.clone(), found.level))
            .collect()
    }

    /// The facts as the Node release's EnvironmentConfig read them: names,
    /// never values.
    #[test]
    fn the_facts_are_read_from_the_environment_as_node_reads_them() {
        let shipped = RuntimeConfigFacts::from_env(&env(&[
            ("DATABASE_PASSWORD", "please-change-this-to-random-value"),
            ("CLICKHOUSE_PASSWORD", "a-long-random-value"),
            ("REDIS_PASSWORD", "secret"),
            ("INBOUND_EMAIL_DOMAIN", "inbound.example.com"),
            ("INBOUND_EMAIL_WEBHOOK_SECRET", " Your-Secret "),
            ("TELEMETRY_WAIT_FOR_ASYNC_INSERT", " FALSE "),
            ("DATABASE_SSL_ENABLED", "true"),
            ("DATABASE_SSL_REJECT_UNAUTHORIZED", "false"),
            ("NODE_EXTRA_CA_CERTS", " /etc/ssl/ours.pem "),
            (
                "CHART_FINDINGS_FILE",
                "/etc/oneuptime/chart-findings/findings.json",
            ),
        ]));
        assert!(shipped.is_encryption_secret_shipped);
        assert!(shipped.is_register_probe_key_shipped);
        assert!(shipped.is_cluster_key_shipped);
        assert_eq!(
            shipped.shipped_datastore_passwords,
            vec![
                "DATABASE_PASSWORD".to_string(),
                "VALKEY_PASSWORD".to_string()
            ]
        );
        assert!(shipped.is_inbound_email_secret_missing);
        assert!(shipped.is_telemetry_fire_and_forget);
        assert!(shipped.is_database_tls_unverified);
        assert!(!shipped.is_development);
        assert_eq!(
            shipped.trusted_ca_file.as_deref(),
            Some("/etc/ssl/ours.pem")
        );
        assert_eq!(
            shipped.chart_findings_file.as_deref(),
            Some("/etc/oneuptime/chart-findings/findings.json")
        );

        let own = RuntimeConfigFacts::from_env(&env(&[
            ("ENCRYPTION_SECRET", "a-long-random-encryption-secret"),
            ("REGISTER_PROBE_KEY", "a-long-random-probe-key"),
            ("ONEUPTIME_SECRET", "a-long-random-cluster-key"),
            ("DATABASE_PASSWORD", " "),
            ("INBOUND_EMAIL_DOMAIN", "inbound.example.com"),
            (
                "INBOUND_EMAIL_WEBHOOK_SECRET",
                "a-long-random-webhook-secret",
            ),
            ("DATABASE_SSL_ENABLED", "true"),
            ("NODE_ENV", " Development "),
        ]));
        assert_eq!(
            own,
            RuntimeConfigFacts {
                is_development: true,
                ..RuntimeConfigFacts::default()
            }
        );
    }

    /// What each fact says, as `runtimeConfigFindings` said it.
    #[test]
    fn each_fact_is_a_finding_as_node_said_it() {
        let facts = RuntimeConfigFacts {
            is_tls_verify_disabled: true,
            is_database_tls_unverified: true,
            is_encryption_secret_shipped: true,
            is_register_probe_key_shipped: true,
            is_cluster_key_shipped: true,
            shipped_datastore_passwords: vec![
                "DATABASE_PASSWORD".to_string(),
                "not a name".to_string(),
                "DATABASE_PASSWORD".to_string(),
            ],
            is_inbound_email_secret_missing: true,
            is_telemetry_fire_and_forget: true,
            ..RuntimeConfigFacts::default()
        };
        let mut all = read(facts.clone(), "mismatch");
        all.invalid_env_vars = vec!["DATABASE_MAX_OPEN_CONNECTIONS".to_string(), "x".to_string()];
        let findings = runtime_config_findings(&all, &context());
        assert_eq!(
            ids(&findings),
            vec![
                (
                    "insecure-tls-bypass".to_string(),
                    InstallationHealthLevel::Fix
                ),
                (
                    "shipped-encryption-secret".to_string(),
                    InstallationHealthLevel::Fix
                ),
                (
                    "shipped-probe-key".to_string(),
                    InstallationHealthLevel::Fix
                ),
                (
                    "shipped-cluster-key".to_string(),
                    InstallationHealthLevel::Warn
                ),
                (
                    "shipped-datastore-password".to_string(),
                    InstallationHealthLevel::Warn
                ),
                (
                    "inbound-email-secret-missing".to_string(),
                    InstallationHealthLevel::Fix
                ),
                (
                    "database-tls-unverified".to_string(),
                    InstallationHealthLevel::Warn
                ),
                (
                    "telemetry-fire-and-forget".to_string(),
                    InstallationHealthLevel::Warn
                ),
                (
                    "encryption-secret-mismatch".to_string(),
                    InstallationHealthLevel::Fix
                ),
                (
                    "invalid-environment-config".to_string(),
                    InstallationHealthLevel::Warn
                ),
            ]
        );
        let by_id = |id: &str| findings.iter().find(|found| found.id == id).cloned();
        let mismatch = by_id("encryption-secret-mismatch").unwrap_or_else(|| unreachable!());
        assert_eq!(
            mismatch.action.as_ref().map(|action| action.kind.as_str()),
            Some(ADOPT_ENCRYPTION_SECRET)
        );
        assert_eq!(
            mismatch.guide_path.as_deref(),
            Some(catalogue().guide("encryptionSecretMismatch"))
        );
        let passwords = by_id("shipped-datastore-password").unwrap_or_else(|| unreachable!());
        assert_eq!(passwords.values["settings"], "DATABASE_PASSWORD");
        let invalid = by_id("invalid-environment-config").unwrap_or_else(|| unreachable!());
        assert_eq!(invalid.values["vars"], "DATABASE_MAX_OPEN_CONNECTIONS");
        assert_eq!(
            invalid.links,
            Some(vec![HealthLink {
                text: "DATABASE_MAX_OPEN_CONNECTIONS".to_string(),
                admin_path: format!(
                    "{}#DATABASE_MAX_OPEN_CONNECTIONS",
                    catalogue().admin_path("configuration")
                ),
            }])
        );
        assert_eq!(
            by_id("shipped-encryption-secret").and_then(|found| found.admin_path),
            Some(catalogue().admin_path("setup").to_string())
        );

        // In development the three secrets are silent, as the encryption
        // secret is; a key that is not the database's never is. While a
        // rotation is under way, adopting is not offered.
        let development = read(
            RuntimeConfigFacts {
                is_development: true,
                ..facts.clone()
            },
            "mismatch",
        );
        let rotating = RuntimeConfigContext {
            is_encryption_secret_rotating: true,
            is_probes_step_skipped: true,
            ..context()
        };
        let findings = runtime_config_findings(&development, &rotating);
        assert_eq!(
            ids(&findings),
            vec![
                (
                    "insecure-tls-bypass".to_string(),
                    InstallationHealthLevel::Fix
                ),
                (
                    "inbound-email-secret-missing".to_string(),
                    InstallationHealthLevel::Fix
                ),
                (
                    "database-tls-unverified".to_string(),
                    InstallationHealthLevel::Warn
                ),
                (
                    "telemetry-fire-and-forget".to_string(),
                    InstallationHealthLevel::Warn
                ),
                (
                    "encryption-secret-mismatch".to_string(),
                    InstallationHealthLevel::Fix
                ),
            ]
        );
        assert!(findings.iter().all(|found| found.action.is_none()));
        // Global probes done without: worth a look, not a fix.
        let skipped = runtime_config_findings(
            &read(
                RuntimeConfigFacts {
                    is_register_probe_key_shipped: true,
                    ..RuntimeConfigFacts::default()
                },
                "matches",
            ),
            &rotating,
        );
        assert_eq!(
            ids(&skipped),
            vec![(
                "shipped-probe-key".to_string(),
                InstallationHealthLevel::Warn
            )]
        );

        // A key check not read is said only while PostgreSQL answers.
        let unknown = read(RuntimeConfigFacts::default(), "unknown");
        assert_eq!(
            ids(&runtime_config_findings(&unknown, &context())),
            vec![(
                "encryption-secret-unchecked".to_string(),
                InstallationHealthLevel::Warn
            )]
        );
        let down = RuntimeConfigContext {
            is_postgres_connected: false,
            ..context()
        };
        assert!(runtime_config_findings(&unknown, &down).is_empty());
        assert!(runtime_config_findings(
            &read(RuntimeConfigFacts::default(), "matches"),
            &context()
        )
        .is_empty());
    }

    /// The chart's findings as `parseChartFindings` and
    /// `judgeChartFindings` read them.
    #[test]
    fn the_charts_findings_are_read_and_said_once() {
        assert_eq!(parse_chart_findings(&json!([])), None);
        assert_eq!(parse_chart_findings(&json!({ "findings": [] })), None);
        assert_eq!(
            parse_chart_findings(&json!({ "version": 0, "findings": [] })),
            None
        );
        assert_eq!(
            parse_chart_findings(&json!({ "version": 1.5, "findings": [] })),
            None
        );
        assert_eq!(
            parse_chart_findings(&json!({ "version": 2, "findings": [] })),
            Some(Vec::new())
        );
        let parsed = parse_chart_findings(&json!({
            "version": 1,
            "findings": [
                { "id": "inbound-email-webhook-secret-missing", "severity": "fix",
                  "words": "  The webhook secret is missing. ", "fix": "Set it.",
                  "setting": "inboundEmail.webhookSecret", "covers": "inbound-email-secret-missing" },
                { "id": "Not-An-Id", "words": "left out" },
                { "id": "no-words" },
                { "id": "inbound-email-webhook-secret-missing", "words": "a second time" },
                "not an object",
                { "id": "old-values", "severity": "warning", "words": "Old values.", "covers": "Not An Id" },
            ],
        }))
        .unwrap_or_default();
        assert_eq!(
            parsed,
            vec![
                ChartFinding {
                    id: "inbound-email-webhook-secret-missing".to_string(),
                    is_fix: true,
                    words: "The webhook secret is missing.".to_string(),
                    fix: Some("Set it.".to_string()),
                    setting: Some("inboundEmail.webhookSecret".to_string()),
                    covers: Some("inbound-email-secret-missing".to_string()),
                },
                ChartFinding {
                    id: "old-values".to_string(),
                    is_fix: false,
                    words: "Old values.".to_string(),
                    fix: None,
                    setting: None,
                    covers: None,
                },
            ]
        );

        // The app found it too: said once, in the chart's words, with the app's links.
        let mut found = read(
            RuntimeConfigFacts {
                is_inbound_email_secret_missing: true,
                ..RuntimeConfigFacts::default()
            },
            "matches",
        );
        found.chart_findings = Some(Some(parsed.clone()));
        let findings = runtime_config_findings(&found, &context());
        assert_eq!(
            ids(&findings),
            vec![
                (
                    "chart-configuration-inbound-email-webhook-secret-missing".to_string(),
                    InstallationHealthLevel::Fix
                ),
                (
                    "chart-configuration-old-values".to_string(),
                    InstallationHealthLevel::Warn
                ),
            ]
        );
        assert_eq!(findings[0].sentence, "The webhook secret is missing.");
        assert_eq!(findings[0].values["setting"], "inboundEmail.webhookSecret");
        assert_eq!(
            findings[0].guide_path.as_deref(),
            Some(catalogue().guide("inboundEmailSecret"))
        );
        assert_eq!(findings[1].fix, None);
        // The app read it and found it fine: the chart's is left out.
        let mut fine = read(RuntimeConfigFacts::default(), "matches");
        fine.chart_findings = Some(Some(parsed));
        assert_eq!(
            ids(&runtime_config_findings(&fine, &context())),
            vec![(
                "chart-configuration-old-values".to_string(),
                InstallationHealthLevel::Warn
            )]
        );
        // Written and not read: said, never taken for none.
        let mut unread = read(RuntimeConfigFacts::default(), "matches");
        unread.chart_findings = Some(None);
        assert_eq!(
            ids(&runtime_config_findings(&unread, &context())),
            vec![(
                "chart-configuration".to_string(),
                InstallationHealthLevel::Warn
            )]
        );
        assert_eq!(
            read_chart_findings("/nonexistent/oneuptime/findings.json"),
            None
        );
    }

    fn certificate(common_name: &str, not_after: (i32, u8, u8)) -> Result<String, rcgen::Error> {
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        let mut subject = DistinguishedName::new();
        subject.push(DnType::OrganizationName, "Example");
        subject.push(DnType::CommonName, common_name);
        params.distinguished_name = subject;
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = rcgen::date_time_ymd(not_after.0, not_after.1, not_after.2);
        Ok(params.self_signed(&KeyPair::generate()?)?.pem())
    }

    /// The certificate authorities of your own, as Node.js read the file
    /// NODE_EXTRA_CA_CERTS names, and what OneUptime Health said of them.
    #[test]
    fn the_certificate_authorities_of_your_own_are_read_and_judged() -> TestResult {
        let now = Utc
            .with_ymd_and_hms(2026, 12, 16, 12, 0, 0)
            .single()
            .ok_or("no time")?;
        let folder =
            std::env::temp_dir().join(format!("ou-admin-trusted-ca-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let bundle = folder.join("ca.pem");
        std::fs::write(
            &bundle,
            format!(
                "{}not a certificate\n-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n{}{}",
                certificate("Fine Root", (2030, 1, 1))?,
                certificate("Expiring Root", (2027, 1, 10))?,
                certificate("Expired Root", (2026, 12, 1))?,
            ),
        )?;
        let read_bundle = read_trusted_ca_certificates(&bundle.display().to_string(), now);
        assert!(!read_bundle.is_unreadable);
        let subjects: Vec<(&str, i64)> = read_bundle
            .certificates
            .iter()
            .map(|certificate| (certificate.subject.as_str(), certificate.days_until_expiry))
            .collect();
        assert_eq!(
            subjects,
            vec![
                ("O=Example, CN=Fine Root", 1111),
                ("O=Example, CN=Expiring Root", 24),
                ("O=Example, CN=Expired Root", -16),
            ]
        );
        assert!(read_bundle.certificates.iter().all(|certificate| {
            certificate.fingerprint.len() == 95 && certificate.fingerprint.contains(':')
        }));
        // What the support bundle says of each beside: who issued it, from
        // when, and whether it is an authority; and the block it could not read.
        assert_eq!(read_bundle.unreadable_blocks, 1);
        assert!(read_bundle.certificates.iter().all(|certificate| {
            certificate.issuer == certificate.subject
                && Some(certificate.valid_from)
                    == Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).single()
                && !certificate.is_certificate_authority
        }));

        let findings = trusted_ca_findings(&read_bundle, InstallKind::Kubernetes);
        let expired_suffix: String = read_bundle.certificates[2]
            .fingerprint
            .replace(':', "")
            .to_lowercase()
            .chars()
            .take(16)
            .collect();
        assert_eq!(
            ids(&findings),
            vec![
                (
                    format!("trusted-ca-certificate-expiry-{expired_suffix}"),
                    InstallationHealthLevel::Fix
                ),
                (findings[1].id.clone(), InstallationHealthLevel::Warn),
            ]
        );
        assert!(findings[1].id.starts_with("trusted-ca-certificate-expiry-"));
        assert_eq!(findings[1].values["subject"], "O=Example, CN=Expiring Root");
        assert_eq!(findings[1].values["expiresIn"], "24 days");
        assert_eq!(findings[1].words, catalogue().sentence("trustedCaExpiring"));
        assert_eq!(findings[0].values["expiresAt"], "2026-12-01 00:00 UTC");

        let unreadable =
            read_trusted_ca_certificates(&folder.join("missing.pem").display().to_string(), now);
        let said = trusted_ca_findings(&unreadable, InstallKind::Kubernetes);
        assert_eq!(said[0].id, "trusted-ca-certificates-unreadable");
        assert_eq!(said[0].values["reason"], "ENOENT");
        let empty = folder.join("empty.pem");
        std::fs::write(&empty, "nothing here")?;
        let said = trusted_ca_findings(
            &read_trusted_ca_certificates(&empty.display().to_string(), now),
            InstallKind::Kubernetes,
        );
        assert_eq!(said[0].id, "trusted-ca-certificates-unreadable");
        assert_eq!(said[0].values["reason"], "-");
        assert_eq!(
            said[0].words,
            catalogue().sentence("trustedCaNoCertificates")
        );
        std::fs::remove_dir_all(&folder)?;
        Ok(())
    }
}

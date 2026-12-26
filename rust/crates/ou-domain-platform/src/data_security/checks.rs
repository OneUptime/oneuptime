//! Every check Data Security runs on a store, and what a failing one means (Node's
//! `Types/DataSecurity/DataSecurityCheckCatalog.ts` and `DataTypeNamer.ts` at `9d77202ce4e`).
//!
//! A check reads the facts about one store - its configuration ([`super::posture`]), what was
//! found in it, who can reach it, where it lives - and passes, fails, or cannot tell. A failing
//! check opens one issue on that store, as bad as the check says a failure is for the store's
//! sensitivity; none at all where it says none. Ids are stored on issues and never renamed. The
//! table is Node's, in its order; how to fix each check's failure is the Dashboard's to say.

use super::kinds::{family, kind, kind_info};
use super::posture::{exposure, exposure_of, tls_version_number, Fact, Posture};
use super::risk::{ResidencyViolation, Sensitivity, Severity};
use crate::data_observability::data_type_catalog::DATA_TYPE_CATALOG;
use crate::data_observability::js::js_string;
use chrono::{DateTime, Duration, Utc};
use ou_database_agent::js::{utf16_len, utf16_prefix};
use std::collections::{BTreeSet, HashMap, HashSet};

const ACCESS_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 32"),
    ("CCPA", "1798.150"),
    ("HIPAA", "164.312(a)(1)"),
    ("PCI DSS", "7.2"),
    ("SOC 2", "CC6.1"),
    ("ISO 27001", "A.5.15"),
    ("NIST CSF", "PR.AA-05"),
    ("LGPD", "Art. 46"),
    ("DPDP", "Sec. 8(5)"),
];
const AT_REST_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 32"),
    ("HIPAA", "164.312(a)(2)(iv)"),
    ("PCI DSS", "3.5.1"),
    ("SOC 2", "CC6.1"),
    ("ISO 27001", "A.8.24"),
    ("NIST CSF", "PR.DS-01"),
    ("LGPD", "Art. 46"),
    ("DPDP", "Sec. 8(5)"),
];
const IN_TRANSIT_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 32"),
    ("HIPAA", "164.312(e)(1)"),
    ("PCI DSS", "4.2.1"),
    ("SOC 2", "CC6.7"),
    ("ISO 27001", "A.8.24"),
    ("NIST CSF", "PR.DS-02"),
];
const RECOVERY_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 32"),
    ("HIPAA", "164.308(a)(7)"),
    ("SOC 2", "A1.2"),
    ("ISO 27001", "A.8.13"),
    ("NIST CSF", "PR.DS-11"),
];
const LOGGING_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 32"),
    ("HIPAA", "164.312(b)"),
    ("PCI DSS", "10.2"),
    ("SOC 2", "CC7.2"),
    ("ISO 27001", "A.8.15"),
    ("NIST CSF", "DE.CM-09"),
];
const ACCESS_REVIEW_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 32"),
    ("HIPAA", "164.308(a)(4)"),
    ("PCI DSS", "7.2.4"),
    ("SOC 2", "CC6.2"),
    ("ISO 27001", "A.5.18"),
    ("NIST CSF", "PR.AA-05"),
];
const LEAKAGE_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 32"),
    ("ISO 27001", "A.8.12"),
    ("SOC 2", "CC6.1"),
    ("NIST CSF", "PR.DS-01"),
];
const CARD_CODE_REQUIREMENTS: &[(&str, &str)] = &[("PCI DSS", "3.3.1")];
const CARD_NUMBER_REQUIREMENTS: &[(&str, &str)] = &[("PCI DSS", "3.5.1"), ("PCI DSS", "3.4.1")];
const PASSWORD_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 32"),
    ("PCI DSS", "8.3.2"),
    ("ISO 27001", "A.8.24"),
    ("SOC 2", "CC6.1"),
];
const MINIMISATION_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 5(1)(c)"),
    ("GDPR", "Art. 25"),
    ("CCPA", "1798.100(c)"),
    ("ISO 27001", "A.5.34"),
    ("ISO 27001", "A.8.11"),
    ("LGPD", "Art. 6"),
    ("DPDP", "Sec. 8(7)"),
];
const STALE_DATA_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 5(1)(e)"),
    ("GDPR", "Art. 5(1)(c)"),
    ("GDPR", "Art. 25"),
    ("CCPA", "1798.100(c)"),
    ("ISO 27001", "A.5.34"),
    ("ISO 27001", "A.8.11"),
    ("LGPD", "Art. 6"),
    ("DPDP", "Sec. 8(7)"),
];
const OWNERSHIP_REQUIREMENTS: &[(&str, &str)] = &[("ISO 27001", "A.5.9"), ("NIST CSF", "ID.AM-07")];
const TELEMETRY_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 5(1)(c)"),
    ("GDPR", "Art. 25"),
    ("CCPA", "1798.100(c)"),
    ("ISO 27001", "A.5.34"),
    ("ISO 27001", "A.8.11"),
    ("LGPD", "Art. 6"),
    ("DPDP", "Sec. 8(7)"),
    ("PCI DSS", "3.4.1"),
];
const RESIDENCY_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Arts. 44-49"),
    ("LGPD", "Art. 33"),
    ("DPDP", "Sec. 16"),
];
const AI_PROVIDER_REQUIREMENTS: &[(&str, &str)] = &[
    ("GDPR", "Art. 5(1)(c)"),
    ("GDPR", "Art. 25"),
    ("CCPA", "1798.100(c)"),
    ("ISO 27001", "A.5.34"),
    ("ISO 27001", "A.8.11"),
    ("LGPD", "Art. 6"),
    ("DPDP", "Sec. 8(7)"),
    ("GDPR", "Art. 28"),
];

/// The families that store data.
const STORING_FAMILIES: &[&str] = &[
    family::OBJECT_STORAGE,
    family::DATABASE,
    family::WAREHOUSE,
    family::SEARCH,
    family::CACHE,
    family::FILE_SYSTEM,
    family::SNAPSHOT,
];

/// The families with a network endpoint of their own.
const DATABASE_FAMILIES: &[&str] = &[
    family::DATABASE,
    family::WAREHOUSE,
    family::SEARCH,
    family::CACHE,
];

/// One check (`DataSecurityCheckInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataSecurityCheck {
    /// Its stable id.
    pub id: &'static str,
    /// Its group (`DataSecurityCheckGroup`).
    pub group: &'static str,
    /// The issue's title: what is wrong, in a few words.
    pub title: &'static str,
    /// How bad a failure is, on a Restricted, a Confidential, an Internal and a Public store.
    pub severities: [Option<Severity>; 4],
    /// The families it applies to; every store when none.
    pub families: Option<&'static [&'static str]>,
    /// The kinds it applies to; every store when none.
    pub kinds: Option<&'static [&'static str]>,
    /// The framework requirements it is evidence for.
    pub requirements: &'static [(&'static str, &'static str)],
}

impl DataSecurityCheck {
    /// How bad a failure is on a store of `sensitivity`; none when it is no issue.
    pub const fn severity_on(&self, sensitivity: Sensitivity) -> Option<Severity> {
        self.severities[match sensitivity {
            Sensitivity::Restricted => 0,
            Sensitivity::Confidential => 1,
            Sensitivity::Internal => 2,
            Sensitivity::Public => 3,
        }]
    }

    /// `checkAppliesToKind`: none applies to a store OneUptime declares.
    pub fn applies_to_kind(&self, kind: &str) -> bool {
        let info = kind_info(kind);
        !info.is_some_and(|info| info.is_declared)
            && self.kinds.is_none_or(|kinds| kinds.contains(&kind))
            && self
                .families
                .is_none_or(|families| info.is_some_and(|info| families.contains(&info.family)))
    }
}

/// `SENSITIVE_DATA_IN_TELEMETRY_CHECK_ID`.
pub const SENSITIVE_DATA_IN_TELEMETRY: &str = "sensitive-data-in-telemetry";
/// `SECRETS_IN_TELEMETRY_CHECK_ID`.
pub const SECRETS_IN_TELEMETRY: &str = "secrets-in-telemetry";
/// `NO_OWNER_CHECK_ID`.
pub const NO_OWNER: &str = "no-owner";

/// `FINDING_FRESHNESS_IN_DAYS`: how long a finding counts toward its store after a scan last
/// saw it.
pub const FINDING_FRESHNESS_IN_DAYS: i64 = 30;

/// Since when a scan must have seen what counts toward its store at `now`: in the last thirty
/// days. Where scans are further apart, what the last but one saw, at `before`, counts too, for as
/// long as two of them take, so that nothing lapses while a scan is due.
pub(super) fn counted_since(
    now: DateTime<Utc>,
    scan_interval: Duration,
    before: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    let since = now - Duration::days(FINDING_FRESHNESS_IN_DAYS);
    before.map_or(since, |before| {
        since.min(before.max(now - scan_interval * 2))
    })
}

/// The most unused identities an issue names before it counts the rest.
const MAX_UNUSED_NAMED: usize = 5;
/// The most data types an issue names before it counts the rest.
const MAX_DATA_TYPES_NAMED: usize = 5;
/// The most of one name the evidence takes.
const MAX_NAMED_DATA_TYPE_LENGTH: usize = 80;

/// `DATA_SECURITY_CHECKS`.
pub const DATA_SECURITY_CHECKS: &[DataSecurityCheck] = &[
    DataSecurityCheck {
        id: "public-read",
        group: "Exposure",
        title: "Anyone on the internet can read it",
        severities: [
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::High),
            Some(Severity::Low),
        ],
        families: Some(&[family::OBJECT_STORAGE, family::WAREHOUSE, family::SEARCH]),
        kinds: None,
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "public-write",
        group: "Exposure",
        title: "Anyone on the internet can change it",
        severities: [
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::High),
        ],
        families: Some(&[family::OBJECT_STORAGE, family::WAREHOUSE, family::SEARCH]),
        kinds: None,
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "public-access-not-blocked",
        group: "Exposure",
        title: "Public access is not blocked",
        severities: [
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Low),
            None,
        ],
        families: None,
        kinds: Some(&[kind::AWS_S3_BUCKET]),
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "internet-reachable",
        group: "Exposure",
        title: "The database accepts connections from the internet",
        severities: [
            Some(Severity::High),
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Low),
        ],
        families: Some(DATABASE_FAMILIES),
        kinds: None,
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "open-to-all-addresses",
        group: "Exposure",
        title: "Its firewall lets in every address",
        severities: [
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::High),
            Some(Severity::Medium),
        ],
        families: Some(DATABASE_FAMILIES),
        kinds: None,
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "snapshot-public",
        group: "Exposure",
        title: "A snapshot of it can be restored by anyone",
        severities: [
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::High),
        ],
        families: Some(&[family::DATABASE, family::SNAPSHOT]),
        kinds: None,
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "snapshot-shared-externally",
        group: "Exposure",
        title: "A snapshot of it is shared with other accounts",
        severities: [
            Some(Severity::High),
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Low),
        ],
        families: Some(&[family::DATABASE, family::SNAPSHOT]),
        kinds: None,
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "shared-with-external-accounts",
        group: "Exposure",
        title: "Accounts outside your organization can reach it",
        severities: [
            Some(Severity::High),
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Low),
        ],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "readable-without-credentials",
        group: "Exposure",
        title: "Anyone who reaches it can read it without credentials",
        severities: [
            Some(Severity::Critical),
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Low),
        ],
        families: Some(&[family::SEARCH]),
        kinds: None,
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "not-encrypted-at-rest",
        group: "Encryption",
        title: "Its data is not encrypted at rest",
        severities: [
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Low),
            None,
        ],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: AT_REST_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "no-customer-managed-key",
        group: "Encryption",
        title: "Restricted data is not under your own key",
        severities: [Some(Severity::Medium), None, None, None],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: AT_REST_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "encryption-in-transit-not-enforced",
        group: "Encryption",
        title: "Unencrypted connections are allowed",
        severities: [
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Low),
            None,
        ],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: IN_TRANSIT_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "weak-tls",
        group: "Encryption",
        title: "It accepts TLS older than 1.2",
        severities: [
            Some(Severity::Medium),
            Some(Severity::Medium),
            Some(Severity::Low),
            None,
        ],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: IN_TRANSIT_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "no-backups",
        group: "Recovery",
        title: "It has no backups, or keeps them under 7 days",
        severities: [
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Low),
            None,
        ],
        families: Some(&[family::DATABASE, family::WAREHOUSE]),
        kinds: None,
        requirements: RECOVERY_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "no-point-in-time-recovery",
        group: "Recovery",
        title: "Point-in-time recovery is off",
        severities: [Some(Severity::Medium), Some(Severity::Low), None, None],
        families: None,
        kinds: Some(&[kind::AWS_DYNAMODB_TABLE, kind::AZURE_COSMOSDB_ACCOUNT]),
        requirements: RECOVERY_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "deletion-protection-off",
        group: "Recovery",
        title: "It can be deleted in one step",
        severities: [Some(Severity::Medium), Some(Severity::Low), None, None],
        families: Some(&[family::DATABASE, family::WAREHOUSE]),
        kinds: None,
        requirements: RECOVERY_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "deleted-data-not-recoverable",
        group: "Recovery",
        title: "Deleted or overwritten files cannot be recovered",
        severities: [Some(Severity::Medium), Some(Severity::Low), None, None],
        families: Some(&[family::OBJECT_STORAGE]),
        kinds: None,
        requirements: RECOVERY_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "access-not-logged",
        group: "Visibility",
        title: "Nobody would know who read it",
        severities: [
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Low),
            None,
        ],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: LOGGING_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "shared-key-access",
        group: "Access",
        title: "Anyone with the account key can read everything",
        severities: [Some(Severity::Medium), Some(Severity::Low), None, None],
        families: None,
        kinds: Some(&[kind::AZURE_STORAGE_ACCOUNT]),
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "object-acls-enabled",
        group: "Access",
        title: "Objects can carry their own access rules",
        severities: [Some(Severity::Low), Some(Severity::Low), None, None],
        families: None,
        kinds: Some(&[kind::AWS_S3_BUCKET, kind::GCP_STORAGE_BUCKET]),
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "many-readers",
        group: "Access",
        title: "More than 25 identities can read Restricted data",
        severities: [Some(Severity::Medium), None, None, None],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: ACCESS_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "unused-access",
        group: "Access",
        title: "Identities unused for 90 days can still reach it",
        severities: [Some(Severity::Medium), Some(Severity::Low), None, None],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: ACCESS_REVIEW_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "secrets-stored",
        group: "Data hygiene",
        title: "Secrets are stored in it",
        severities: [
            Some(Severity::High),
            Some(Severity::High),
            Some(Severity::High),
            Some(Severity::High),
        ],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: LEAKAGE_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "card-security-codes-stored",
        group: "Data hygiene",
        title: "Card security codes are stored",
        severities: [
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::Critical),
        ],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: CARD_CODE_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "card-numbers-readable",
        group: "Data hygiene",
        title: "Card numbers are stored readable",
        severities: [
            Some(Severity::High),
            Some(Severity::High),
            Some(Severity::High),
            Some(Severity::High),
        ],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: CARD_NUMBER_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "plaintext-passwords",
        group: "Data hygiene",
        title: "Passwords are stored in plain text",
        severities: [
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::Critical),
        ],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: PASSWORD_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "production-data-in-non-production",
        group: "Data hygiene",
        title: "Production data was copied into a non-production store",
        severities: [Some(Severity::High), Some(Severity::Medium), None, None],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: MINIMISATION_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "stale-sensitive-data",
        group: "Data hygiene",
        title: "Sensitive data nobody has used in 90 days",
        severities: [Some(Severity::Medium), Some(Severity::Low), None, None],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: STALE_DATA_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "new-personal-data-column",
        group: "Data hygiene",
        title: "A new column holds personal data",
        severities: [
            Some(Severity::High),
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Medium),
        ],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: MINIMISATION_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "no-owner",
        group: "Data hygiene",
        title: "Nobody owns this sensitive store",
        severities: [Some(Severity::Medium), Some(Severity::Low), None, None],
        families: None,
        kinds: None,
        requirements: OWNERSHIP_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "sensitive-data-in-telemetry",
        group: "Telemetry",
        title: "Sensitive data is reaching your telemetry",
        severities: [
            Some(Severity::High),
            Some(Severity::Medium),
            Some(Severity::Low),
            None,
        ],
        families: Some(&[family::TELEMETRY]),
        kinds: None,
        requirements: TELEMETRY_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "secrets-in-telemetry",
        group: "Telemetry",
        title: "Secrets are reaching your telemetry",
        severities: [
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::Critical),
            Some(Severity::Critical),
        ],
        families: Some(&[family::TELEMETRY]),
        kinds: None,
        requirements: LEAKAGE_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "residency-violation",
        group: "Residency",
        title: "Data is stored outside the regions it may live in",
        severities: [
            Some(Severity::High),
            Some(Severity::High),
            Some(Severity::Medium),
            None,
        ],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: RESIDENCY_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "sensitive-data-to-ai",
        group: "AI",
        title: "Sensitive data is being sent to an AI provider",
        severities: [
            Some(Severity::Critical),
            Some(Severity::High),
            Some(Severity::Low),
            None,
        ],
        families: None,
        kinds: Some(&[kind::TELEMETRY_AI_CONVERSATIONS]),
        requirements: AI_PROVIDER_REQUIREMENTS,
    },
    DataSecurityCheck {
        id: "sensitive-data-in-ai-store",
        group: "AI",
        title: "Restricted data is in a store used for AI",
        severities: [Some(Severity::High), Some(Severity::Medium), None, None],
        families: Some(STORING_FAMILIES),
        kinds: None,
        requirements: MINIMISATION_REQUIREMENTS,
    },
];

/// `getDataSecurityCheck`.
pub fn check_of(id: &str) -> Option<&'static DataSecurityCheck> {
    DATA_SECURITY_CHECKS.iter().find(|check| check.id == id)
}

/// Everything a check may read about one store (`DataStoreCheckInput`).
#[derive(Debug, Clone)]
pub struct CheckInput<'a> {
    /// Its kind.
    pub kind: &'a str,
    /// The environment it serves.
    pub environment: &'a str,
    /// How sensitive it is.
    pub sensitivity: Sensitivity,
    /// The data types found with at least Medium confidence.
    pub data_type_ids: &'a [String],
    /// Its configuration.
    pub posture: &'a Posture,
    /// Whether a person says anyone may read it.
    pub is_public_by_design: bool,
    /// Whether it has an owner.
    pub has_owner: bool,
    /// When a service was last seen using it, when that can be told.
    pub last_activity_at: Option<DateTime<Utc>>,
    /// How many identities can read it, when access was read.
    pub reader_count: Option<usize>,
    /// Whether these are all of them: no part of who can reach it was left unread.
    pub is_every_reader_known: bool,
    /// The identities not used in 90 days that can reach it, by name, when access was read.
    pub unused_reader_names: Option<Vec<String>>,
    /// Whether it is known of each reader when it last used its access.
    pub is_every_use_known: bool,
    /// A production store this one holds copies of.
    pub copied_from_production_store_name: Option<&'a str>,
    /// For telemetry: the confident data types no scrub rule covers.
    pub unscrubbed_data_type_ids: Vec<String>,
    /// What the project calls its own data types, by id.
    pub data_type_names: &'a HashMap<String, String>,
    /// The AI providers its data was seen to reach.
    pub ai_providers_reached: Vec<String>,
    /// Whether it is tagged as training or retrieval data for AI.
    pub is_ai_data: bool,
    /// The residency rules its region or replicas break.
    pub residency_violations: Vec<ResidencyViolation>,
    /// Whether every region its data is in is known, or no residency rule asks.
    pub is_every_region_known: bool,
    /// The password columns whose values are no password hashes.
    pub plaintext_password_fields: Vec<String>,
    /// The columns added lately whose names say they hold personal data; none when the store's
    /// columns are not known.
    pub new_personal_data_columns: Option<Vec<String>>,
    /// Now.
    pub now: DateTime<Utc>,
}

/// What a check found (`DataSecurityCheckResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckResult {
    /// Nothing is wrong.
    Pass,
    /// Something is.
    Fail {
        /// What the check saw, in one sentence.
        evidence: String,
        /// A severity the evidence itself sets, over the check's own.
        severity: Option<Severity>,
    },
    /// It cannot tell.
    Unknown,
    /// The store's kind has no such thing.
    NotApplicable,
}

fn fail(evidence: impl Into<String>) -> CheckResult {
    CheckResult::Fail {
        evidence: evidence.into(),
        severity: None,
    }
}

/// `factIs`: fails when the fact equals `fail_when`, cannot tell when the reader could not read
/// it, and does not apply when the store's kind has no such fact.
fn fact_is(fact: Fact, fail_when: bool, evidence: &str) -> CheckResult {
    match fact {
        Fact::Absent => CheckResult::NotApplicable,
        Fact::Unknown => CheckResult::Unknown,
        Fact::Is(value) if value == fail_when => fail(evidence),
        Fact::Is(_) => CheckResult::Pass,
    }
}

/// `isSecretType`.
pub fn is_secret_type(data_type_id: &str) -> bool {
    ["-key", "-token", "-secret"]
        .iter()
        .any(|end| data_type_id.ends_with(end))
        || [
            "private-key",
            "password-in-url",
            "connection-string-password",
            "authorization-header",
            "generic-secret",
            "json-web-token",
            "slack-webhook-url",
            "aws-access-key-id",
        ]
        .contains(&data_type_id)
}

/// A finding, as these rules read it (`CheckedFinding`).
#[derive(Debug, Clone, Copy, Default)]
pub struct CheckedFinding<'a> {
    /// `DataConfidence`.
    pub confidence: Option<&'a str>,
    /// How many values matched it.
    pub match_count: i64,
    /// A person confirmed it.
    pub is_confirmed: bool,
    /// OneUptime AI suggested it.
    pub is_ai_suggested: bool,
    /// A scrub rule hides it at ingest.
    pub is_scrubbed: bool,
    /// A verified code fix stopped it.
    pub is_fixed: bool,
}

impl CheckedFinding<'_> {
    /// `isFindingCounted`, of a finding nobody marked not sensitive: a value matched it, or a
    /// person confirmed it - OneUptime AI's suggestions only once confirmed.
    pub fn is_counted(&self) -> bool {
        if self.is_ai_suggested && !self.is_confirmed {
            return false;
        }
        self.is_confirmed || self.match_count > 0
    }

    fn keeps_a_telemetry_issue(&self) -> bool {
        self.is_counted() && !self.is_fixed && self.confidence != Some("Low")
    }

    /// `isUnscrubbedTelemetryFinding`: whether it keeps one of its store's telemetry issues
    /// open.
    pub fn is_unscrubbed_telemetry(&self) -> bool {
        self.keeps_a_telemetry_issue() && !self.is_scrubbed
    }

    /// `isContainedTelemetryFinding`: whether a scrub rule hides what the code still writes.
    pub fn is_contained_telemetry(&self) -> bool {
        self.keeps_a_telemetry_issue() && self.is_scrubbed
    }
}

/// `getTelemetryCheckIdOfDataType`: the telemetry check a data type found unscrubbed fails.
pub fn telemetry_check_of_data_type(data_type_id: &str) -> &'static str {
    if is_secret_type(data_type_id) {
        SECRETS_IN_TELEMETRY
    } else {
        SENSITIVE_DATA_IN_TELEMETRY
    }
}

/// `isTelemetryFindingCheck`.
pub fn is_telemetry_finding_check(check_id: &str) -> bool {
    [SENSITIVE_DATA_IN_TELEMETRY, SECRETS_IN_TELEMETRY].contains(&check_id)
}

/// `customDataTypeId`: the id a project's own data type is found by.
pub fn custom_data_type_id(id: &str) -> String {
    format!("custom:{id}")
}

/// `DataTypeNamer.nameOf`: the catalog's name for a built-in type, the project's own for one of
/// its own - and never such a one's id.
pub fn data_type_name(data_type_id: &str, names: &HashMap<String, String>) -> String {
    if let Some(info) = DATA_TYPE_CATALOG
        .iter()
        .find(|info| info.id == data_type_id)
    {
        return info.name.to_string();
    }
    if !data_type_id.starts_with("custom:") {
        return data_type_id.to_string();
    }
    names
        .get(data_type_id)
        .cloned()
        .unwrap_or_else(|| "A deleted data type".to_string())
}

/// `nameDataTypes`: how many the issue names, and their names, in an order that does not depend
/// on the order they were read in.
fn name_data_types<'a>(
    data_type_ids: impl Iterator<Item = &'a String>,
    names: &HashMap<String, String>,
) -> (usize, String) {
    let ids: BTreeSet<&String> = data_type_ids.collect();
    let mut named: Vec<String> = ids
        .into_iter()
        .map(|id| {
            let name = data_type_name(id, names);
            if utf16_len(&name) > MAX_NAMED_DATA_TYPE_LENGTH {
                format!("{}…", utf16_prefix(&name, MAX_NAMED_DATA_TYPE_LENGTH - 1))
            } else {
                name
            }
        })
        .collect();
    named.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    let count = named.len();
    let shown = named[..count.min(MAX_DATA_TYPES_NAMED)].join(", ");
    let more = count.saturating_sub(MAX_DATA_TYPES_NAMED);
    let rest = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    (count, format!("{shown}{rest}"))
}

fn first(names: &[String], most: usize) -> String {
    names[..names.len().min(most)].join(", ")
}

/// What `check` finds of the store (`DataSecurityCheckInfo.evaluate`).
pub fn evaluate(check: &DataSecurityCheck, input: &CheckInput<'_>) -> CheckResult {
    let posture = input.posture;
    let fact = |key: &str| posture.fact(key);
    match check.id {
        "public-read" if input.is_public_by_design => CheckResult::Pass,
        "public-read" => fact_is(
            fact("publicRead"),
            true,
            posture
                .text("publicReason")
                .unwrap_or("Its access settings let anyone read it without signing in."),
        ),
        "public-write" => fact_is(
            fact("publicWrite"),
            true,
            "Its access settings let anyone write to it without signing in.",
        ),
        "public-access-not-blocked" if input.is_public_by_design => CheckResult::Pass,
        "public-access-not-blocked" => fact_is(
            fact("blockPublicAccess"),
            false,
            "Block Public Access is off, or only partly on, for the bucket and its account.",
        ),
        "internet-reachable" => fact_is(
            fact("publicNetworkAccess"),
            true,
            "Its network settings accept connections from the internet.",
        ),
        "open-to-all-addresses" => fact_is(
            fact("openToAllAddresses"),
            true,
            "A firewall rule allows connections from every address.",
        ),
        "snapshot-public" => fact_is(
            fact("snapshotPublic"),
            true,
            "At least one snapshot is shared with all accounts.",
        ),
        "snapshot-shared-externally" => shared_with(posture, "snapshotSharedWith"),
        "shared-with-external-accounts" => shared_with(posture, "sharedWithExternal"),
        "readable-without-credentials" => readable_without_credentials(input),
        "not-encrypted-at-rest" => {
            fact_is(fact("encryptedAtRest"), false, "Encryption at rest is off.")
        }
        "no-customer-managed-key" => fact_is(
            fact("customerManagedKey"),
            false,
            "It is encrypted with the provider's default key.",
        ),
        "encryption-in-transit-not-enforced" => fact_is(
            fact("encryptionInTransitEnforced"),
            false,
            "It accepts connections without TLS.",
        ),
        "weak-tls" => match fact("minimumTlsVersion") {
            Fact::Absent => CheckResult::NotApplicable,
            _ if posture.is_null("minimumTlsVersion") => CheckResult::Unknown,
            _ => {
                let version = posture.text("minimumTlsVersion").unwrap_or_default();
                if tls_version_number(version) < 1.2 {
                    fail(format!("The minimum TLS version is {version}."))
                } else {
                    CheckResult::Pass
                }
            }
        },
        "no-backups" => no_backups(posture),
        "no-point-in-time-recovery" => fact_is(
            fact("pointInTimeRecovery"),
            false,
            "Point-in-time recovery is off.",
        ),
        "deletion-protection-off" => fact_is(
            fact("deletionProtection"),
            false,
            "Deletion protection is off.",
        ),
        "deleted-data-not-recoverable" => match (fact("versioning"), fact("softDelete")) {
            (Fact::Absent, Fact::Absent) => CheckResult::NotApplicable,
            (Fact::Is(true), _) | (_, Fact::Is(true)) => CheckResult::Pass,
            (Fact::Unknown, _) | (_, Fact::Unknown) => CheckResult::Unknown,
            _ => fail("Versioning and soft delete are off."),
        },
        "access-not-logged" => fact_is(
            fact("accessLogging"),
            false,
            "Reads of the store are not logged.",
        ),
        "shared-key-access" => fact_is(
            fact("sharedKeyAccess"),
            true,
            "Shared key access is allowed.",
        ),
        "object-acls-enabled" => fact_is(
            fact("uniformAccess"),
            false,
            "Object-level access rules are allowed.",
        ),
        "many-readers" => many_readers(input),
        "unused-access" => unused_access(input),
        "secrets-stored" => secrets_stored(input),
        "card-security-codes-stored" => holds(
            input,
            "card-verification-code",
            "Card security codes were found.",
        ),
        "card-numbers-readable" => holds(
            input,
            "credit-card-number",
            "Readable card numbers were found.",
        ),
        "plaintext-passwords" => {
            let fields = &input.plaintext_password_fields;
            if fields.is_empty() {
                CheckResult::Pass
            } else {
                fail(format!("Plain-text passwords in {}.", first(fields, 3)))
            }
        }
        "production-data-in-non-production" => {
            if !super::kinds::is_non_production(input.environment) {
                return CheckResult::NotApplicable;
            }
            match input
                .copied_from_production_store_name
                .filter(|name| !name.is_empty())
            {
                Some(name) => fail(format!("It holds copies of data from {name}.")),
                None => CheckResult::Pass,
            }
        }
        "stale-sensitive-data" => match input.last_activity_at {
            None => CheckResult::Unknown,
            Some(at) => {
                let idle_days = (input.now - at).num_milliseconds().div_euclid(86_400_000);
                if idle_days >= 90 {
                    fail(format!(
                        "No service was seen using it for {idle_days} days."
                    ))
                } else {
                    CheckResult::Pass
                }
            }
        },
        "new-personal-data-column" => match &input.new_personal_data_columns {
            None => CheckResult::NotApplicable,
            Some(columns) if columns.is_empty() => CheckResult::Pass,
            Some(columns) => fail(format!("New columns: {}.", columns.join(", "))),
        },
        NO_OWNER if input.has_owner => CheckResult::Pass,
        NO_OWNER => fail("It has no owner."),
        SENSITIVE_DATA_IN_TELEMETRY => unscrubbed(
            input,
            |id| !is_secret_type(id),
            ["kind of sensitive data is", "kinds of sensitive data are"],
        ),
        SECRETS_IN_TELEMETRY => unscrubbed(
            input,
            is_secret_type,
            ["kind of secret is", "kinds of secret are"],
        ),
        "residency-violation" => match input.residency_violations.first() {
            None if input.is_every_region_known => CheckResult::Pass,
            None => CheckResult::Unknown,
            Some(violation) => fail(format!(
                "{} is outside what \"{}\" allows.",
                violation.region, violation.rule_name
            )),
        },
        "sensitive-data-to-ai" => {
            if input.data_type_ids.is_empty() {
                CheckResult::Pass
            } else if input.ai_providers_reached.is_empty() {
                fail("Found in prompts or responses.")
            } else {
                fail(format!(
                    "Sent to {}.",
                    first(&input.ai_providers_reached, 3)
                ))
            }
        }
        "sensitive-data-in-ai-store" if input.is_ai_data => fail("It is tagged for AI use."),
        _ => CheckResult::NotApplicable,
    }
}

/// Fails when the list under `key` names somebody, cannot tell when nobody could read it, and
/// does not apply when the store's kind has no such list.
fn shared_with(posture: &Posture, key: &str) -> CheckResult {
    match posture.list(key) {
        None if posture.fact(key) == Fact::Absent => CheckResult::NotApplicable,
        None => CheckResult::Unknown,
        Some(names) if names.is_empty() => CheckResult::Pass,
        Some(names) => fail(format!("Shared with {}.", first(&names, 5))),
    }
}

/// A search cluster asked without credentials: anyone who reaches it can read it, or change it.
fn readable_without_credentials(input: &CheckInput<'_>) -> CheckResult {
    if input.posture.fact("anonymousWrite") == Fact::Is(true) {
        return CheckResult::Fail {
            evidence: "It answered without credentials and has no access control of its own: anyone who reaches it can read, change and delete its data.".to_string(),
            severity: Some(if input.sensitivity >= Sensitivity::Confidential {
                Severity::Critical
            } else {
                Severity::High
            }),
        };
    }
    let anonymous_read = input.posture.fact("anonymousRead");
    // A public search index - a website's - is meant to be read by anyone.
    if input.is_public_by_design && anonymous_read != Fact::Absent {
        return CheckResult::Pass;
    }
    fact_is(
        anonymous_read,
        true,
        "It answered a search without credentials: anyone who reaches it can read its documents.",
    )
}

fn no_backups(posture: &Posture) -> CheckResult {
    let enabled = posture.fact("backupsEnabled");
    if enabled == Fact::Is(false) {
        return fail("Automated backups are off.");
    }
    if let Some(days) = posture
        .number("backupRetentionDays")
        .filter(|days| *days < 7.0)
    {
        return fail(format!(
            "Backups are kept for {} day(s).",
            js_string(&serde_json::json!(days))
        ));
    }
    let retention = posture.fact("backupRetentionDays");
    if enabled == Fact::Absent && retention == Fact::Absent {
        return CheckResult::NotApplicable;
    }
    // On, for nobody knows how long, or kept for days while nobody knows whether they are on.
    if posture.is_null("backupsEnabled") || posture.is_null("backupRetentionDays") {
        return CheckResult::Unknown;
    }
    CheckResult::Pass
}

/// The most identities a store of Restricted data is read by.
const MAX_READERS: usize = 25;

/// How evidence names a number that is only what could be read: the few that are left when a part
/// could not be read are never told as all of them.
fn at_least(is_whole: bool) -> &'static str {
    if is_whole {
        ""
    } else {
        "At least "
    }
}

fn many_readers(input: &CheckInput<'_>) -> CheckResult {
    match input.reader_count {
        Some(count) if count > MAX_READERS => fail(format!(
            "{}{count} identities can read it.",
            at_least(input.is_every_reader_known)
        )),
        Some(_) if input.is_every_reader_known => CheckResult::Pass,
        _ => CheckResult::Unknown,
    }
}

fn unused_access(input: &CheckInput<'_>) -> CheckResult {
    let Some(names) = &input.unused_reader_names else {
        return CheckResult::Unknown;
    };
    let is_whole = input.is_every_reader_known && input.is_every_use_known;
    if names.is_empty() {
        return if is_whole {
            CheckResult::Pass
        } else {
            CheckResult::Unknown
        };
    }
    let more = names.len().saturating_sub(MAX_UNUSED_NAMED);
    let rest = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    fail(format!(
        "{}{} {} not used in 90 days can reach it: {}{rest}.",
        at_least(is_whole),
        names.len(),
        if names.len() == 1 {
            "identity"
        } else {
            "identities"
        },
        first(names, MAX_UNUSED_NAMED)
    ))
}

fn secrets_stored(input: &CheckInput<'_>) -> CheckResult {
    let (count, named) = name_data_types(
        input.data_type_ids.iter().filter(|id| is_secret_type(id)),
        input.data_type_names,
    );
    if count == 0 {
        return CheckResult::Pass;
    }
    let exposed = matches!(
        exposure_of(input.posture, Some(input.kind)),
        exposure::PUBLIC | exposure::OTHER_ACCOUNTS
    );
    let kinds = if count == 1 {
        "kind of secret"
    } else {
        "kinds of secret"
    };
    CheckResult::Fail {
        evidence: format!("Found {count} {kinds}: {named}."),
        severity: exposed.then_some(Severity::Critical),
    }
}

fn holds(input: &CheckInput<'_>, data_type_id: &str, evidence: &str) -> CheckResult {
    if input.data_type_ids.iter().any(|id| id == data_type_id) {
        fail(evidence)
    } else {
        CheckResult::Pass
    }
}

fn unscrubbed(
    input: &CheckInput<'_>,
    counts: impl Fn(&str) -> bool,
    [one, several]: [&str; 2],
) -> CheckResult {
    let (count, named) = name_data_types(
        input
            .unscrubbed_data_type_ids
            .iter()
            .filter(|id| counts(id)),
        input.data_type_names,
    );
    if count == 0 {
        return CheckResult::Pass;
    }
    fail(format!(
        "{count} {} not scrubbed: {named}.",
        if count == 1 { one } else { several }
    ))
}

/// A check run on a store (`EvaluatedCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluatedCheck {
    /// The check.
    pub check: &'static DataSecurityCheck,
    /// What it found.
    pub result: CheckResult,
    /// The issue's severity when it failed; none when it is no issue.
    pub severity: Option<Severity>,
}

/// `evaluateDataStoreChecks`: every check that applies to the store and is not turned off, with
/// the severity each failing one's issue has: the project's own, else the evidence's, else the
/// check's for the store's sensitivity.
pub fn evaluate_checks(
    input: &CheckInput<'_>,
    disabled: &HashSet<String>,
    overrides: &HashMap<String, Severity>,
) -> Vec<EvaluatedCheck> {
    DATA_SECURITY_CHECKS
        .iter()
        .filter(|check| !disabled.contains(check.id) && check.applies_to_kind(input.kind))
        .map(|check| {
            let result = evaluate(check, input);
            let severity = match &result {
                CheckResult::Fail { severity, .. } => overrides
                    .get(check.id)
                    .copied()
                    .or(*severity)
                    .or_else(|| check.severity_on(input.sensitivity)),
                _ => None,
            };
            EvaluatedCheck {
                check,
                result,
                severity,
            }
        })
        .collect()
}

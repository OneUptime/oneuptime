//! OneUptime AI's analysis of a Data Security issue, as it is kept and as one reader may read it
//! (Node's `Types/DataSecurity/DataSecurityIssueAnalysis.ts` at `9d77202ce4e`).
//!
//! Data Security's code gathers the facts - each with an id, the kind of record it was read from
//! and the records themselves - and OneUptime AI only writes the verdict and one line on each
//! question, each line naming the facts it rests on. A line that names none is dropped
//! ([`hold_analysis_to_facts`]). Who reads it reads only what they may: a line resting on a fact
//! the reader may not read is hidden from them ([`analysis_view`]). The analysis never changes an
//! issue's status or severity; and it is kept for what it was written from
//! ([`analysis_input_hash`]), so an evaluation with nothing changed makes no model call.

use super::data::Data;
use chrono::{DateTime, Utc};
use ou_database_agent::js::utf16_len;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};

/// The verdict (`DataSecurityAiVerdict`). Stored: never rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The risk is there, and nothing says it is meant to be.
    Real,
    /// The facts say it is meant to be so.
    LikelyByDesign,
    /// The facts say the check misread the store.
    LikelyWrongFinding,
    /// The facts do not say.
    CannotTell,
}

/// `DATA_SECURITY_AI_VERDICTS`, in the order a person reads them.
pub const VERDICTS: [&str; 4] = ["Real", "LikelyByDesign", "LikelyWrongFinding", "CannotTell"];

impl Verdict {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Real => "Real",
            Self::LikelyByDesign => "LikelyByDesign",
            Self::LikelyWrongFinding => "LikelyWrongFinding",
            Self::CannotTell => "CannotTell",
        }
    }

    /// `isDataSecurityAiVerdict`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Real" => Some(Self::Real),
            "LikelyByDesign" => Some(Self::LikelyByDesign),
            "LikelyWrongFinding" => Some(Self::LikelyWrongFinding),
            "CannotTell" => Some(Self::CannotTell),
            _ => None,
        }
    }

    /// `DATA_SECURITY_AI_VERDICT_TITLES`: what the card, the list and the owners' email call it.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Real => "Real",
            Self::LikelyByDesign => "Likely by design",
            Self::LikelyWrongFinding => "Likely a wrong finding",
            Self::CannotTell => "Cannot tell",
        }
    }
}

/// A part of an analysis (`DataSecurityAnalysisPart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Part {
    /// Why that verdict.
    Reason,
    /// What it puts at risk.
    Risk,
    /// What the fix would break.
    Breaks,
    /// The shortest path to fixed.
    Path,
    /// A reason a person could give.
    Draft,
}

/// `DATA_SECURITY_ANALYSIS_PARTS`.
pub const PARTS: [Part; 5] = [
    Part::Reason,
    Part::Risk,
    Part::Breaks,
    Part::Path,
    Part::Draft,
];

impl Part {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reason => "reason",
            Self::Risk => "risk",
            Self::Breaks => "breaks",
            Self::Path => "path",
            Self::Draft => "draft",
        }
    }

    /// `DATA_SECURITY_ANALYSIS_PART_TITLES`: what the card and Markdown heading call it.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Reason => "Why",
            Self::Risk => "What it puts at risk",
            Self::Breaks => "What the fix would break",
            Self::Path => "The shortest path to fixed",
            Self::Draft => "A reason you could give",
        }
    }
}

/// The kind of record a fact was read from (`DataSecurityAnalysisFactSource`): what a reader must
/// be able to read to see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FactSource {
    /// The issue.
    Issue,
    /// The store.
    Store,
    /// Its findings.
    Finding,
    /// Who can reach it.
    Access,
    /// Where its data flows.
    Flow,
    /// A security case.
    SecurityCase,
    /// What OneUptime AI proposed.
    Proposal,
    /// A code repository.
    Code,
    /// Who owns it.
    Owner,
}

impl FactSource {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Issue => "Issue",
            Self::Store => "Store",
            Self::Finding => "Finding",
            Self::Access => "Access",
            Self::Flow => "Flow",
            Self::SecurityCase => "SecurityCase",
            Self::Proposal => "Proposal",
            Self::Code => "Code",
            Self::Owner => "Owner",
        }
    }

    /// `DATA_SECURITY_ANALYSIS_HIDDEN_SOURCE_TITLES`: what a reader is told is hidden from them.
    pub const fn hidden_title(self) -> &'static str {
        match self {
            Self::Issue => "the issue",
            Self::Store => "the store",
            Self::Finding => "where its data was found",
            Self::Access => "who can reach the store",
            Self::Flow => "where the store's data flows",
            Self::SecurityCase => "security cases",
            Self::Proposal => "what OneUptime AI proposed",
            Self::Code => "code repositories",
            Self::Owner => "who owns the store",
        }
    }
}

/// How long ago something was last used or seen, in buckets (`DataSecurityRecency`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recency {
    /// In the last day.
    Day,
    /// In the last week.
    Week,
    /// In the last 30 days.
    Month,
    /// In the last 90 days.
    Quarter,
    /// More than 90 days ago.
    Older,
    /// The cloud records no use since it was made, long ago.
    Never,
    /// The cloud does not say.
    Unknown,
}

impl Recency {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Day => "Day",
            Self::Week => "Week",
            Self::Month => "Month",
            Self::Quarter => "Quarter",
            Self::Older => "Older",
            Self::Never => "Never",
            Self::Unknown => "Unknown",
        }
    }

    /// `isDataSecurityRecency`, an unknown value as [`Recency::Unknown`].
    pub fn read(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some("Day") => Self::Day,
            Some("Week") => Self::Week,
            Some("Month") => Self::Month,
            Some("Quarter") => Self::Quarter,
            Some("Older") => Self::Older,
            Some("Never") => Self::Never,
            _ => Self::Unknown,
        }
    }

    /// `isRecentDataSecurityRecency`: within the 90 days access reviews look back over.
    pub const fn is_recent(self) -> bool {
        matches!(self, Self::Day | Self::Week | Self::Month | Self::Quarter)
    }
}

/// `getDataSecurityRecency`.
pub fn recency(
    at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    has_no_recorded_use: bool,
) -> Recency {
    let Some(at) = at else {
        return if has_no_recorded_use {
            Recency::Never
        } else {
            Recency::Unknown
        };
    };
    let day = 24 * 60 * 60 * 1000;
    let age = now.timestamp_millis() - at.timestamp_millis();
    if age <= day {
        Recency::Day
    } else if age <= 7 * day {
        Recency::Week
    } else if age <= 30 * day {
        Recency::Month
    } else if age <= 90 * day {
        Recency::Quarter
    } else {
        Recency::Older
    }
}

/// `roundDataSecurityCount`: a count as "about how many" - exact below a hundred, else to two
/// significant digits - so a scan that reads a few more rows changes nothing.
pub fn round_count(value: Option<f64>) -> Option<i64> {
    let value = value.filter(|value| value.is_finite() && *value >= 0.0)?;
    // `Math.round`: halves up.
    #[allow(clippy::cast_possible_truncation)]
    let whole = (value + 0.5).floor() as i64;
    if whole < 100 {
        return Some(whole);
    }
    let digits = whole.to_string().len();
    let unit = 10_i64.checked_pow(u32::try_from(digits - 2).ok()?)?;
    Some((whole + unit / 2) / unit * unit)
}

/// The kind of a fact (`DataSecurityAnalysisFactKind`).
#[derive(Debug, Clone, PartialEq)]
pub enum FactBody {
    /// The issue, as its check saw it.
    Issue {
        /// Its check.
        check_id: String,
        /// Its severity.
        severity: String,
    },
    /// What the store holds.
    StoreHolds {
        /// Its data types.
        data_type_ids: Vec<String>,
        /// The names they were sent by.
        data_type_names: Vec<String>,
        /// Its sensitivity.
        sensitivity: String,
        /// About how many records.
        records: Option<f64>,
        /// About how many objects.
        objects: Option<f64>,
    },
    /// How exposed it is.
    StoreExposure {
        /// Its exposure.
        exposure: String,
        /// Whether a person marked it public by design.
        is_public_by_design: bool,
        /// Why its cloud says it is public, in the cloud's words.
        public_reason: Option<String>,
    },
    /// What the store is.
    StoreIdentity {
        /// Its name.
        name: String,
        /// Its kind.
        store_kind: String,
        /// Its environment.
        environment: Option<String>,
        /// Its cloud tags.
        tags: Vec<(String, String)>,
    },
    /// Where a telemetry issue's data sits.
    Place {
        /// The data type.
        data_type_id: String,
        /// Its name.
        data_type_name: String,
        /// Where.
        location: String,
        /// What kind of place.
        location_kind: Option<String>,
    },
    /// Who can reach it, counted.
    Reach {
        /// Identities with a grant.
        identities: f64,
        /// Public grants.
        public_grants: f64,
        /// Grants outside the connected accounts.
        external_grants: f64,
        /// Grants that can write.
        write_grants: f64,
        /// Identities that used their access in the last 90 days.
        used_lately: f64,
    },
    /// One grant.
    Grant {
        /// Who.
        principal: String,
        /// What they are.
        principal_type: String,
        /// How much it allows.
        access_level: String,
        /// Through what.
        granted_via: String,
        /// Whether it is public.
        is_public: bool,
        /// Whether it is outside the connected accounts.
        is_external: bool,
        /// When it was last used.
        last_used: Recency,
        /// Whether the fix takes it away.
        is_removed_by_fix: bool,
    },
    /// A service the service map shows using the store.
    ServiceUse {
        /// The service.
        service_id: Option<String>,
        /// Its name.
        service_name: String,
        /// When it was last seen.
        last_seen: Recency,
    },
    /// No service is seen using it, and nobody used its access lately.
    NothingUsesIt,
    /// A copy of its data in another store.
    Copy {
        /// The other store.
        other_store_id: String,
        /// Its name.
        other_store_name: String,
        /// Its kind.
        other_store_kind: Option<String>,
        /// Its environment.
        other_environment: Option<String>,
        /// The other store holds a copy of this one's data.
        is_copy_of_this_store: bool,
        /// How much they share.
        overlap_percent: Option<f64>,
    },
    /// A security case about the store.
    SecurityCase {
        /// The case.
        security_case_id: String,
    },
    /// A response action that fixes this check on this store.
    Response {
        /// The action.
        action: String,
        /// Whether it can run now.
        is_available: bool,
        /// Why not.
        unavailable_reason: Option<String>,
    },
    /// What OneUptime AI proposed for the issue.
    Proposal {
        /// The proposal.
        proposal_id: String,
        /// Its kind.
        proposal_kind: String,
        /// Where it stands.
        status: String,
    },
    /// The repository, and the files, that declare the store as code.
    DeclaredCode {
        /// The repository.
        repository_id: String,
        /// Its name.
        repository_name: String,
        /// The files.
        paths: Vec<String>,
        /// Terraform, CloudFormation, ...
        code_kind: String,
        /// Why this repository.
        reason: String,
    },
    /// The store's owners.
    Owners {
        /// Their names, for the card alone.
        owner_names: Vec<String>,
        /// How many.
        owners: f64,
    },
    /// Nobody owns the store.
    NoOwner,
}

impl FactBody {
    /// Its kind's stored name.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Issue { .. } => "Issue",
            Self::StoreHolds { .. } => "StoreHolds",
            Self::StoreExposure { .. } => "StoreExposure",
            Self::StoreIdentity { .. } => "StoreIdentity",
            Self::Place { .. } => "Place",
            Self::Reach { .. } => "Reach",
            Self::Grant { .. } => "Grant",
            Self::ServiceUse { .. } => "ServiceUse",
            Self::NothingUsesIt => "NothingUsesIt",
            Self::Copy { .. } => "Copy",
            Self::SecurityCase { .. } => "SecurityCase",
            Self::Response { .. } => "Response",
            Self::Proposal { .. } => "Proposal",
            Self::DeclaredCode { .. } => "DeclaredCode",
            Self::Owners { .. } => "Owners",
            Self::NoOwner => "NoOwner",
        }
    }

    /// `DATA_SECURITY_ANALYSIS_FACT_KIND_SOURCES`.
    pub const fn source(&self) -> FactSource {
        match self {
            Self::Issue { .. } => FactSource::Issue,
            Self::StoreHolds { .. }
            | Self::StoreExposure { .. }
            | Self::StoreIdentity { .. }
            | Self::Response { .. } => FactSource::Store,
            Self::Place { .. } => FactSource::Finding,
            Self::Reach { .. }
            | Self::Grant { .. }
            | Self::ServiceUse { .. }
            | Self::NothingUsesIt => FactSource::Access,
            Self::Copy { .. } => FactSource::Flow,
            Self::SecurityCase { .. } => FactSource::SecurityCase,
            Self::Proposal { .. } => FactSource::Proposal,
            Self::DeclaredCode { .. } => FactSource::Code,
            Self::Owners { .. } | Self::NoOwner => FactSource::Owner,
        }
    }
}

/// One fact of an analysis (`DataSecurityAnalysisFact`).
#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    /// "S1", "R2": what a line names it by.
    pub id: String,
    /// The records it was read from: whoever reads the analysis must be able to read each. None
    /// means the store's records of its source.
    pub record_ids: Vec<String>,
    /// What it says.
    pub body: FactBody,
}

/// The shortest name a line can say of a fact without naming the fact (`MIN_MENTION_LENGTH`).
const MIN_MENTION_LENGTH: usize = 4;

fn number(value: f64) -> Value {
    Data::Number(value).to_value()
}

fn optional_text(map: &mut Map<String, Value>, key: &str, value: Option<&String>) {
    if let Some(value) = value {
        map.insert(key.to_string(), Value::String(value.clone()));
    }
}

impl Fact {
    /// `getAnalysisFactSource`.
    pub const fn source(&self) -> FactSource {
        self.body.source()
    }

    /// `getAnalysisFactMentions`: the names a line could say of the fact without citing it.
    pub fn mentions(&self) -> Vec<String> {
        let names: Vec<&String> = match &self.body {
            FactBody::Grant { principal, .. } => vec![principal],
            FactBody::ServiceUse { service_name, .. } => vec![service_name],
            FactBody::Copy {
                other_store_name, ..
            } => vec![other_store_name],
            FactBody::DeclaredCode {
                repository_name,
                paths,
                ..
            } => std::iter::once(repository_name)
                .chain(paths.iter())
                .collect(),
            FactBody::Owners { owner_names, .. } => owner_names.iter().collect(),
            _ => Vec::new(),
        };
        names
            .into_iter()
            .map(|name| ou_database_agent::js::js_trim(name).to_lowercase())
            .filter(|name| utf16_len(name) >= MIN_MENTION_LENGTH)
            .collect()
    }

    /// The fact as it is kept: plain JSON, what it does not say left out.
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("id".to_string(), json!(self.id));
        map.insert("kind".to_string(), json!(self.body.kind()));
        map.insert("recordIds".to_string(), json!(self.record_ids));
        match &self.body {
            FactBody::Issue { check_id, severity } => {
                map.insert("checkId".to_string(), json!(check_id));
                map.insert("severity".to_string(), json!(severity));
            }
            FactBody::StoreHolds {
                data_type_ids,
                data_type_names,
                sensitivity,
                records,
                objects,
            } => {
                map.insert("dataTypeIds".to_string(), json!(data_type_ids));
                map.insert("dataTypeNames".to_string(), json!(data_type_names));
                map.insert("sensitivity".to_string(), json!(sensitivity));
                if let Some(records) = records {
                    map.insert("records".to_string(), number(*records));
                }
                if let Some(objects) = objects {
                    map.insert("objects".to_string(), number(*objects));
                }
            }
            FactBody::StoreExposure {
                exposure,
                is_public_by_design,
                public_reason,
            } => {
                map.insert("exposure".to_string(), json!(exposure));
                map.insert("isPublicByDesign".to_string(), json!(is_public_by_design));
                optional_text(&mut map, "publicReason", public_reason.as_ref());
            }
            FactBody::StoreIdentity {
                name,
                store_kind,
                environment,
                tags,
            } => {
                map.insert("name".to_string(), json!(name));
                map.insert("storeKind".to_string(), json!(store_kind));
                optional_text(&mut map, "environment", environment.as_ref());
                map.insert(
                    "tags".to_string(),
                    Value::Array(
                        tags.iter()
                            .map(|(key, value)| json!([key, value]))
                            .collect(),
                    ),
                );
            }
            FactBody::Place {
                data_type_id,
                data_type_name,
                location,
                location_kind,
            } => {
                map.insert("dataTypeId".to_string(), json!(data_type_id));
                map.insert("dataTypeName".to_string(), json!(data_type_name));
                map.insert("location".to_string(), json!(location));
                optional_text(&mut map, "locationKind", location_kind.as_ref());
            }
            FactBody::Reach {
                identities,
                public_grants,
                external_grants,
                write_grants,
                used_lately,
            } => {
                map.insert("identities".to_string(), number(*identities));
                map.insert("publicGrants".to_string(), number(*public_grants));
                map.insert("externalGrants".to_string(), number(*external_grants));
                map.insert("writeGrants".to_string(), number(*write_grants));
                map.insert("usedLately".to_string(), number(*used_lately));
            }
            FactBody::Grant {
                principal,
                principal_type,
                access_level,
                granted_via,
                is_public,
                is_external,
                last_used,
                is_removed_by_fix,
            } => {
                map.insert("principal".to_string(), json!(principal));
                map.insert("principalType".to_string(), json!(principal_type));
                map.insert("accessLevel".to_string(), json!(access_level));
                map.insert("grantedVia".to_string(), json!(granted_via));
                map.insert("isPublic".to_string(), json!(is_public));
                map.insert("isExternal".to_string(), json!(is_external));
                map.insert("lastUsed".to_string(), json!(last_used.as_str()));
                map.insert("isRemovedByFix".to_string(), json!(is_removed_by_fix));
            }
            FactBody::ServiceUse {
                service_id,
                service_name,
                last_seen,
            } => {
                optional_text(&mut map, "serviceId", service_id.as_ref());
                map.insert("serviceName".to_string(), json!(service_name));
                map.insert("lastSeen".to_string(), json!(last_seen.as_str()));
            }
            FactBody::Copy {
                other_store_id,
                other_store_name,
                other_store_kind,
                other_environment,
                is_copy_of_this_store,
                overlap_percent,
            } => {
                map.insert("otherStoreId".to_string(), json!(other_store_id));
                map.insert("otherStoreName".to_string(), json!(other_store_name));
                optional_text(&mut map, "otherStoreKind", other_store_kind.as_ref());
                optional_text(&mut map, "otherEnvironment", other_environment.as_ref());
                map.insert(
                    "isCopyOfThisStore".to_string(),
                    json!(is_copy_of_this_store),
                );
                if let Some(overlap) = overlap_percent {
                    map.insert("overlapPercent".to_string(), number(*overlap));
                }
            }
            FactBody::SecurityCase { security_case_id } => {
                map.insert("securityCaseId".to_string(), json!(security_case_id));
            }
            FactBody::Response {
                action,
                is_available,
                unavailable_reason,
            } => {
                map.insert("action".to_string(), json!(action));
                map.insert("isAvailable".to_string(), json!(is_available));
                optional_text(&mut map, "unavailableReason", unavailable_reason.as_ref());
            }
            FactBody::Proposal {
                proposal_id,
                proposal_kind,
                status,
            } => {
                map.insert("proposalId".to_string(), json!(proposal_id));
                map.insert("proposalKind".to_string(), json!(proposal_kind));
                map.insert("status".to_string(), json!(status));
            }
            FactBody::DeclaredCode {
                repository_id,
                repository_name,
                paths,
                code_kind,
                reason,
            } => {
                map.insert("repositoryId".to_string(), json!(repository_id));
                map.insert("repositoryName".to_string(), json!(repository_name));
                map.insert("paths".to_string(), json!(paths));
                map.insert("codeKind".to_string(), json!(code_kind));
                map.insert("reason".to_string(), json!(reason));
            }
            FactBody::Owners {
                owner_names,
                owners,
            } => {
                map.insert("ownerNames".to_string(), json!(owner_names));
                map.insert("owners".to_string(), number(*owners));
            }
            FactBody::NothingUsesIt | FactBody::NoOwner => {}
        }
        Value::Object(map)
    }

    /// `readAnalysisFact`: one kept fact, read defensively - a kind this build does not know is
    /// left out.
    pub fn read(value: &Value) -> Option<Self> {
        let raw = value.as_object()?;
        let text = |key: &str| {
            raw.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let optional = |key: &str| {
            raw.get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let number = |key: &str| {
            raw.get(key)
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite())
        };
        let flag = |key: &str| raw.get(key) == Some(&Value::Bool(true));
        let texts = |key: &str| -> Vec<String> {
            raw.get(key)
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };
        let id = text("id");
        if id.is_empty() {
            return None;
        }
        let body = match raw.get("kind").and_then(Value::as_str)? {
            "Issue" => FactBody::Issue {
                check_id: text("checkId"),
                severity: text("severity"),
            },
            "StoreHolds" => FactBody::StoreHolds {
                data_type_ids: texts("dataTypeIds"),
                data_type_names: texts("dataTypeNames"),
                sensitivity: Some(text("sensitivity"))
                    .filter(|level| {
                        ["Public", "Internal", "Confidential", "Restricted"]
                            .contains(&level.as_str())
                    })
                    .unwrap_or_default(),
                records: number("records"),
                objects: number("objects"),
            },
            "StoreExposure" => FactBody::StoreExposure {
                exposure: text("exposure"),
                is_public_by_design: flag("isPublicByDesign"),
                public_reason: optional("publicReason"),
            },
            "StoreIdentity" => FactBody::StoreIdentity {
                name: text("name"),
                store_kind: text("storeKind"),
                environment: optional("environment"),
                tags: raw
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|pairs| {
                        pairs
                            .iter()
                            .filter_map(|pair| {
                                let pair = pair.as_array()?;
                                Some((
                                    pair.first()?.as_str()?.to_string(),
                                    pair.get(1)?.as_str()?.to_string(),
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            "Place" => FactBody::Place {
                data_type_id: text("dataTypeId"),
                data_type_name: text("dataTypeName"),
                location: text("location"),
                location_kind: optional("locationKind"),
            },
            "Reach" => FactBody::Reach {
                identities: number("identities").unwrap_or(0.0),
                public_grants: number("publicGrants").unwrap_or(0.0),
                external_grants: number("externalGrants").unwrap_or(0.0),
                write_grants: number("writeGrants").unwrap_or(0.0),
                used_lately: number("usedLately").unwrap_or(0.0),
            },
            "Grant" => FactBody::Grant {
                principal: text("principal"),
                principal_type: text("principalType"),
                access_level: text("accessLevel"),
                granted_via: text("grantedVia"),
                is_public: flag("isPublic"),
                is_external: flag("isExternal"),
                last_used: Recency::read(raw.get("lastUsed")),
                is_removed_by_fix: flag("isRemovedByFix"),
            },
            "ServiceUse" => FactBody::ServiceUse {
                service_id: optional("serviceId"),
                service_name: text("serviceName"),
                last_seen: Recency::read(raw.get("lastSeen")),
            },
            "NothingUsesIt" => FactBody::NothingUsesIt,
            "Copy" => FactBody::Copy {
                other_store_id: text("otherStoreId"),
                other_store_name: text("otherStoreName"),
                other_store_kind: optional("otherStoreKind"),
                other_environment: optional("otherEnvironment"),
                is_copy_of_this_store: flag("isCopyOfThisStore"),
                overlap_percent: number("overlapPercent"),
            },
            "SecurityCase" => FactBody::SecurityCase {
                security_case_id: text("securityCaseId"),
            },
            "Response" => FactBody::Response {
                action: text("action"),
                is_available: flag("isAvailable"),
                unavailable_reason: optional("unavailableReason"),
            },
            "Proposal" => FactBody::Proposal {
                proposal_id: text("proposalId"),
                proposal_kind: text("proposalKind"),
                status: text("status"),
            },
            "DeclaredCode" => FactBody::DeclaredCode {
                repository_id: text("repositoryId"),
                repository_name: text("repositoryName"),
                paths: texts("paths"),
                code_kind: text("codeKind"),
                reason: text("reason"),
            },
            "Owners" => FactBody::Owners {
                owner_names: texts("ownerNames"),
                owners: number("owners").unwrap_or(0.0),
            },
            "NoOwner" => FactBody::NoOwner,
            _ => return None,
        };
        Some(Self {
            id,
            record_ids: texts("recordIds"),
            body,
        })
    }
}

/// Which grants a check's fix takes away (`DataSecurityGrantsRemovedByFix`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemovedByFix {
    Public,
    PublicAndExternal,
    Acl,
    Unused,
}

/// `getGrantsTheFixRemoves`.
fn grants_the_fix_removes(check_id: &str) -> Option<RemovedByFix> {
    match check_id {
        "public-read" | "public-write" | "public-access-not-blocked" => Some(RemovedByFix::Public),
        "snapshot-public" | "snapshot-shared-externally" | "shared-with-external-accounts" => {
            Some(RemovedByFix::PublicAndExternal)
        }
        "object-acls-enabled" => Some(RemovedByFix::Acl),
        "unused-access" | "many-readers" => Some(RemovedByFix::Unused),
        _ => None,
    }
}

/// `/\bACLs?\b/i`: whether `text` names an ACL.
fn names_an_acl(text: &str) -> bool {
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len()).any(|start| {
        let window: String = chars.iter().skip(start).take(3).collect();
        if !window.eq_ignore_ascii_case("acl") {
            return false;
        }
        let before = start.checked_sub(1).and_then(|at| chars.get(at).copied());
        if is_word(before) {
            return false;
        }
        let after = chars.get(start + 3).copied();
        if !is_word(after) {
            return true;
        }
        after.is_some_and(|c| c.eq_ignore_ascii_case(&'s'))
            && !is_word(chars.get(start + 4).copied())
    })
}

/// What a grant is, for whether a fix takes it away.
#[derive(Debug, Clone, Copy, Default)]
pub struct GrantFacts<'a> {
    /// Whether it is public.
    pub is_public: bool,
    /// Whether it is outside the connected accounts.
    pub is_external: bool,
    /// Whether nobody used it for 90 days.
    pub is_unused: bool,
    /// Through what it is granted.
    pub granted_via: &'a str,
}

/// `isGrantRemovedByFix`: whether the fix for a check takes this grant away.
pub fn is_grant_removed_by_fix(check_id: &str, grant: &GrantFacts<'_>) -> bool {
    match grants_the_fix_removes(check_id) {
        Some(RemovedByFix::Public) => grant.is_public,
        Some(RemovedByFix::PublicAndExternal) => grant.is_public || grant.is_external,
        Some(RemovedByFix::Acl) => names_an_acl(grant.granted_via),
        Some(RemovedByFix::Unused) => grant.is_unused,
        None => false,
    }
}

/// The longest line kept (`DATA_SECURITY_ANALYSIS_LIMITS.maxLineLength`).
pub const MAX_LINE_LENGTH: usize = 400;
/// The shortest line that says anything.
const MIN_LINE_LENGTH: usize = 8;
/// The most facts one line names.
const MAX_FACTS_PER_LINE: usize = 16;
/// The most facts an analysis keeps.
const MAX_FACTS: usize = 120;

/// `DATA_SECURITY_ANALYSIS_VERSION`: bumped when what the analysis is asked changes.
pub const ANALYSIS_VERSION: i64 = 1;

/// One line of the analysis (`DataSecurityAnalysisLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// OneUptime AI's words: plain text, one line.
    pub text: String,
    /// The ids of the facts it rests on.
    pub facts: Vec<String>,
}

/// The analysis as an issue keeps it (`DataSecurityIssueAnalysisRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisRecord {
    /// What it was asked under.
    pub version: f64,
    /// Its verdict.
    pub verdict: Verdict,
    /// The language its lines are in.
    pub language: String,
    /// Its lines.
    pub lines: BTreeMap<Part, Line>,
    /// Its facts.
    pub facts: Vec<Fact>,
}

impl AnalysisRecord {
    /// `toDataSecurityIssueAnalysisJson`: plain JSON.
    pub fn to_json(&self) -> Value {
        let lines: Map<String, Value> = self
            .lines
            .iter()
            .map(|(part, line)| {
                (
                    part.as_str().to_string(),
                    json!({ "text": line.text, "facts": line.facts }),
                )
            })
            .collect();
        json!({
            "version": number(self.version),
            "verdict": self.verdict.as_str(),
            "language": self.language,
            "lines": lines,
            "facts": self.facts.iter().map(Fact::to_json).collect::<Vec<_>>(),
        })
    }
}

/// OneUptime AI's answer as read, not yet held to its facts (`DataSecurityAnalysisAnswer`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnalysisAnswer {
    /// Its verdict.
    pub verdict: String,
    /// Each line, with the ids it says it rests on.
    pub lines: BTreeMap<Part, (String, Vec<String>)>,
}

/// JavaScript's `\s`.
fn is_space(c: char) -> bool {
    super::strict_answer::is_js_space(c)
}

/// The fact ids a run of `chars` from `start` cites, as `/\s*[([](\s*[A-Z]\d{1,3}\s*(?:[,;]\s*[A-Z]\d{1,3}\s*)*)[)\]]/`
/// matches them: where the match ends, and the ids.
fn cited_ids_at(chars: &[char], start: usize) -> Option<(usize, Vec<String>)> {
    let skip_space = |mut at: usize| {
        while chars.get(at).copied().is_some_and(is_space) {
            at += 1;
        }
        at
    };
    let mut at = skip_space(start);
    if !matches!(chars.get(at), Some('(' | '[')) {
        return None;
    }
    at += 1;
    let mut ids = Vec::new();
    loop {
        at = skip_space(at);
        let letter = chars.get(at).copied().filter(char::is_ascii_uppercase)?;
        at += 1;
        let digits_from = at;
        while chars.get(at).copied().is_some_and(|c| c.is_ascii_digit()) {
            at += 1;
        }
        let digits = at - digits_from;
        if !(1..=3).contains(&digits) {
            return None;
        }
        let id: String = std::iter::once(letter)
            .chain(chars[digits_from..at].iter().copied())
            .collect();
        ids.push(id);
        at = skip_space(at);
        match chars.get(at) {
            Some(',' | ';') => at += 1,
            Some(')' | ']') => return Some((at + 1, ids)),
            _ => return None,
        }
    }
}

/// `withoutFactIds`: the text without the fact ids it cites in brackets - only where every one
/// of them is a fact of the analysis.
fn without_fact_ids(text: &str, ids: &HashSet<String>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        if let Some((end, named)) = cited_ids_at(&chars, at) {
            if !named.iter().all(|id| ids.contains(id)) {
                out.extend(&chars[at..end]);
            }
            at = end;
            continue;
        }
        if let Some(c) = chars.get(at) {
            out.push(*c);
        }
        at += 1;
    }
    out
}

/// `cutLine`: at most [`MAX_LINE_LENGTH`] characters, an ellipsis where it was cut.
fn cut_line(text: &str) -> String {
    if text.chars().count() > MAX_LINE_LENGTH {
        let cut: String = text.chars().take(MAX_LINE_LENGTH - 1).collect();
        format!("{cut}…")
    } else {
        text.to_string()
    }
}

/// `holdLine`: one line held to the facts.
fn hold_line(
    raw: Option<&(String, Vec<String>)>,
    facts: &[Fact],
    ids: &HashSet<String>,
) -> Option<Line> {
    let (text, cited_raw) = raw?;
    let one_line = super::strict_answer::to_one_line(text);
    let text = cut_line(&super::strict_answer::to_one_line(&without_fact_ids(
        &one_line, ids,
    )));
    if text.chars().count() < MIN_LINE_LENGTH {
        return None;
    }
    let mut cited: Vec<String> = Vec::new();
    for id in cited_raw {
        let known = ou_database_agent::js::js_trim(id).to_uppercase();
        if ids.contains(&known) && !cited.contains(&known) {
            cited.push(known);
        }
    }
    if cited.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    for fact in facts {
        if fact
            .mentions()
            .iter()
            .any(|name| lower.contains(name.as_str()))
            && !cited.contains(&fact.id)
        {
            cited.push(fact.id.clone());
        }
    }
    cited.truncate(MAX_FACTS_PER_LINE * 2);
    Some(Line { text, facts: cited })
}

/// `holdAnalysisToFacts`: OneUptime AI's answer held to its facts, or `None` when it gave no
/// verdict of the four. Every line keeps only the ids of facts it was given, and is dropped when
/// it names none or says too little; a verdict without a reason that rests on a fact is Cannot
/// tell; a store of Restricted data is never "Likely by design" on OneUptime AI's word; and the
/// reason a person could give is kept only where the verdict says it is by design or a wrong
/// finding.
pub fn hold_analysis_to_facts(
    answer: &AnalysisAnswer,
    facts: &[Fact],
    language: &str,
) -> Option<AnalysisRecord> {
    let mut verdict = Verdict::parse(&answer.verdict)?;
    let ids: HashSet<String> = facts.iter().map(|fact| fact.id.clone()).collect();
    let mut lines = BTreeMap::new();
    for part in PARTS {
        if let Some(line) = hold_line(answer.lines.get(&part), facts, &ids) {
            lines.insert(part, line);
        }
    }
    if verdict != Verdict::CannotTell && !lines.contains_key(&Part::Reason) {
        verdict = Verdict::CannotTell;
    }
    let is_restricted = facts.iter().any(|fact| {
        matches!(&fact.body, FactBody::StoreHolds { sensitivity, .. } if sensitivity == "Restricted")
    });
    if verdict == Verdict::LikelyByDesign && is_restricted {
        verdict = Verdict::CannotTell;
        lines.remove(&Part::Reason);
    }
    if verdict != Verdict::LikelyByDesign && verdict != Verdict::LikelyWrongFinding {
        lines.remove(&Part::Draft);
    }
    #[allow(clippy::cast_precision_loss)]
    let version = ANALYSIS_VERSION as f64;
    Some(AnalysisRecord {
        version,
        verdict,
        language: language.to_string(),
        lines,
        facts: facts.to_vec(),
    })
}

/// `readDataSecurityIssueAnalysis`: the analysis an issue keeps, read defensively, or `None`. A
/// line whose facts were not kept is left out.
pub fn read_analysis(value: Option<&Value>) -> Option<AnalysisRecord> {
    let raw = value?.as_object()?;
    let verdict = Verdict::parse(raw.get("verdict")?.as_str()?)?;
    let facts: Vec<Fact> = raw
        .get("facts")
        .and_then(Value::as_array)
        .map(|facts| {
            facts
                .iter()
                .filter_map(Fact::read)
                .take(MAX_FACTS)
                .collect()
        })
        .unwrap_or_default();
    let ids: HashSet<&str> = facts.iter().map(|fact| fact.id.as_str()).collect();
    let mut lines = BTreeMap::new();
    if let Some(raw_lines) = raw.get("lines").and_then(Value::as_object) {
        for part in PARTS {
            let Some(line) = raw_lines.get(part.as_str()).and_then(Value::as_object) else {
                continue;
            };
            let text = ou_database_agent::js::js_trim(
                line.get("text").and_then(Value::as_str).unwrap_or_default(),
            )
            .to_string();
            let cited: Vec<String> = line
                .get("facts")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|id| ids.contains(id))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if !text.is_empty() && !cited.is_empty() {
                lines.insert(part, Line { text, facts: cited });
            }
        }
    }
    let version = raw
        .get("version")
        .and_then(Value::as_f64)
        .filter(|version| version.is_finite() && *version != 0.0);
    #[allow(clippy::cast_precision_loss)]
    let version = version.unwrap_or(ANALYSIS_VERSION as f64);
    let language = raw
        .get("language")
        .and_then(Value::as_str)
        .filter(|language| !language.is_empty())
        .unwrap_or("en")
        .to_string();
    Some(AnalysisRecord {
        version,
        verdict,
        language,
        lines,
        facts,
    })
}

/// The analysis as one reader may read it (`DataSecurityIssueAnalysisView`).
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisView {
    /// Its verdict.
    pub verdict: Verdict,
    /// When it was written, when known.
    pub analyzed_at: Option<DateTime<Utc>>,
    /// The language its lines are in.
    pub language: String,
    /// Each line the reader may read.
    pub lines: BTreeMap<Part, Line>,
    /// Each line hidden from the reader, with what they may not read that it rests on.
    pub hidden_lines: BTreeMap<Part, Vec<FactSource>>,
    /// The facts the reader may read.
    pub facts: Vec<Fact>,
}

impl AnalysisView {
    /// Serializes this view as Node's `DataSecurityIssueAnalysisView` JSON wire object.
    pub fn to_json(&self) -> Value {
        let mut lines = Map::new();
        for (part, line) in &self.lines {
            lines.insert(
                part.as_str().to_string(),
                json!({ "text": line.text, "facts": line.facts }),
            );
        }
        let mut hidden_lines = Map::new();
        for (part, sources) in &self.hidden_lines {
            hidden_lines.insert(
                part.as_str().to_string(),
                Value::Array(
                    sources
                        .iter()
                        .map(|source| Value::String(source.as_str().to_string()))
                        .collect(),
                ),
            );
        }
        let mut out = Map::new();
        out.insert("verdict".to_string(), json!(self.verdict.as_str()));
        if let Some(at) = self.analyzed_at {
            out.insert(
                "analyzedAt".to_string(),
                json!(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
            );
        }
        out.insert("language".to_string(), json!(self.language));
        out.insert("lines".to_string(), Value::Object(lines));
        out.insert("hiddenLines".to_string(), Value::Object(hidden_lines));
        out.insert(
            "facts".to_string(),
            Value::Array(self.facts.iter().map(Fact::to_json).collect()),
        );
        Value::Object(out)
    }
}

/// `getAnalysisView`: the analysis as a reader may read it, from the ids of the facts they may
/// read - every fact they may not read left out, and every line resting on one.
pub fn analysis_view(record: &AnalysisRecord, readable: &HashSet<String>) -> AnalysisView {
    analysis_view_at(record, readable, None)
}

/// Like [`analysis_view`], preserving `analyzed_at`.
pub fn analysis_view_at(
    record: &AnalysisRecord,
    readable: &HashSet<String>,
    analyzed_at: Option<DateTime<Utc>>,
) -> AnalysisView {
    let mut lines = BTreeMap::new();
    let mut hidden_lines = BTreeMap::new();
    for (part, line) in &record.lines {
        let mut hidden: Vec<FactSource> = Vec::new();
        for id in &line.facts {
            let Some(fact) = record.facts.iter().find(|fact| &fact.id == id) else {
                continue;
            };
            if !readable.contains(id) && !hidden.contains(&fact.source()) {
                hidden.push(fact.source());
            }
        }
        if hidden.is_empty() {
            lines.insert(*part, line.clone());
        } else {
            hidden_lines.insert(*part, hidden);
        }
    }
    AnalysisView {
        verdict: record.verdict,
        analyzed_at,
        language: record.language.clone(),
        lines,
        hidden_lines,
        facts: record
            .facts
            .iter()
            .filter(|fact| readable.contains(&fact.id))
            .cloned()
            .collect(),
    }
}

/// `sha256Hex`.
pub fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// `getAnalysisInputHash`: what an analysis was written from, in sixty-four hex digits - the data
/// OneUptime AI is sent, the language it writes in, and the version of what it is asked.
pub fn analysis_input_hash(data: &Data, language: &str) -> String {
    sha256_hex(
        &Data::object(vec![
            ("version", Data::int(ANALYSIS_VERSION)),
            ("language", Data::text(language)),
            ("data", data.clone()),
        ])
        .to_stable_text(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn fact(id: &str, body: FactBody) -> Fact {
        Fact {
            id: id.to_string(),
            record_ids: vec![format!("record-{id}")],
            body,
        }
    }

    fn facts() -> Vec<Fact> {
        vec![
            fact(
                "I1",
                FactBody::Issue {
                    check_id: "public-read".to_string(),
                    severity: "Critical".to_string(),
                },
            ),
            fact(
                "S1",
                FactBody::StoreHolds {
                    data_type_ids: vec!["email".to_string()],
                    data_type_names: vec!["Email address".to_string()],
                    sensitivity: "Confidential".to_string(),
                    records: Some(12_000.0),
                    objects: None,
                },
            ),
            fact(
                "R1",
                FactBody::Grant {
                    principal: "analytics-bot".to_string(),
                    principal_type: "Role".to_string(),
                    access_level: "Read".to_string(),
                    granted_via: "Bucket ACL".to_string(),
                    is_public: false,
                    is_external: false,
                    last_used: Recency::Week,
                    is_removed_by_fix: false,
                },
            ),
        ]
    }

    fn answer(verdict: &str, lines: &[(Part, &str, &[&str])]) -> AnalysisAnswer {
        AnalysisAnswer {
            verdict: verdict.to_string(),
            lines: lines
                .iter()
                .map(|(part, text, facts)| {
                    (
                        *part,
                        (
                            (*text).to_string(),
                            facts.iter().map(|id| (*id).to_string()).collect(),
                        ),
                    )
                })
                .collect(),
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn lines_rest_on_the_facts_they_name_and_nothing_else() -> TestResult {
        let record = hold_analysis_to_facts(
            &answer(
                "Real",
                &[
                    (
                        Part::Reason,
                        "Anyone can read it (S1, I1).",
                        &["s1", "I1", "Z9"],
                    ),
                    (Part::Risk, "Analytics-Bot reads it [Q7].", &["S1"]),
                    (Part::Breaks, "Too short", &[]),
                    (Part::Draft, "Accept it, it is fine.", &["S1"]),
                ],
            ),
            &facts(),
            "en",
        )
        .ok_or("an analysis")?;
        assert_eq!(record.verdict, Verdict::Real);
        let reason = record.lines.get(&Part::Reason).cloned();
        assert_eq!(
            reason,
            Some(Line {
                text: "Anyone can read it.".to_string(),
                facts: vec!["S1".to_string(), "I1".to_string()],
            })
        );
        // A name it says rests on that name's fact; brackets citing no fact stay.
        assert_eq!(
            record
                .lines
                .get(&Part::Risk)
                .map(|line| (line.text.as_str(), line.facts.clone())),
            Some((
                "Analytics-Bot reads it [Q7].",
                vec!["S1".to_string(), "R1".to_string()]
            ))
        );
        assert!(!record.lines.contains_key(&Part::Breaks));
        // A reason to accept the risk is kept only for a verdict that offers one.
        assert!(!record.lines.contains_key(&Part::Draft));
        Ok(())
    }

    #[test]
    fn a_verdict_without_a_reason_or_of_restricted_data_by_design_cannot_tell() {
        let none = hold_analysis_to_facts(&answer("LikelyByDesign", &[]), &facts(), "de");
        assert_eq!(none.map(|record| record.verdict), Some(Verdict::CannotTell));
        let mut restricted = facts();
        if let FactBody::StoreHolds { sensitivity, .. } = &mut restricted[1].body {
            *sensitivity = "Restricted".to_string();
        }
        let record = hold_analysis_to_facts(
            &answer(
                "LikelyByDesign",
                &[(Part::Reason, "It is a public website.", &["S1"])],
            ),
            &restricted,
            "en",
        );
        assert_eq!(
            record.as_ref().map(|record| record.verdict),
            Some(Verdict::CannotTell)
        );
        assert_eq!(
            record.map(|record| record.lines.contains_key(&Part::Reason)),
            Some(false)
        );
        assert_eq!(
            hold_analysis_to_facts(&answer("Maybe", &[]), &facts(), "en"),
            None
        );
    }

    #[test]
    fn a_kept_analysis_reads_back_and_hides_what_a_reader_may_not_read() -> TestResult {
        let record = hold_analysis_to_facts(
            &answer(
                "Real",
                &[
                    (Part::Reason, "Anyone can read it.", &["S1"]),
                    (Part::Risk, "analytics-bot reads it weekly.", &["R1"]),
                ],
            ),
            &facts(),
            "en",
        )
        .ok_or("an analysis")?;
        let json = record.to_json();
        assert_eq!(read_analysis(Some(&json)), Some(record.clone()));
        let readable: HashSet<String> = ["I1", "S1"].iter().map(|id| (*id).to_string()).collect();
        let view = analysis_view(&record, &readable);
        assert!(view.lines.contains_key(&Part::Reason));
        assert_eq!(
            view.hidden_lines.get(&Part::Risk),
            Some(&vec![FactSource::Access])
        );
        assert_eq!(view.facts.len(), 2);
        Ok(())
    }

    #[test]
    fn counts_and_times_are_kept_in_buckets() {
        assert_eq!(round_count(Some(12_345.0)), Some(12_000));
        assert_eq!(round_count(Some(99.4)), Some(99));
        assert_eq!(round_count(Some(150.0)), Some(150));
        assert_eq!(round_count(Some(1_250.0)), Some(1_300));
        assert_eq!(round_count(Some(-1.0)), None);
        let now = Utc::now();
        assert_eq!(
            recency(Some(now - Duration::hours(3)), now, false),
            Recency::Day
        );
        assert_eq!(
            recency(Some(now - Duration::days(45)), now, false),
            Recency::Quarter
        );
        assert_eq!(recency(None, now, true), Recency::Never);
        assert_eq!(recency(None, now, false), Recency::Unknown);
    }

    #[test]
    fn a_fix_takes_away_the_grants_its_check_says() {
        let acl = GrantFacts {
            granted_via: "Object ACLs",
            ..GrantFacts::default()
        };
        assert!(is_grant_removed_by_fix("object-acls-enabled", &acl));
        assert!(!is_grant_removed_by_fix(
            "object-acls-enabled",
            &GrantFacts {
                granted_via: "ACLSET",
                ..GrantFacts::default()
            }
        ));
        assert!(is_grant_removed_by_fix(
            "snapshot-public",
            &GrantFacts {
                is_external: true,
                ..GrantFacts::default()
            }
        ));
        assert!(!is_grant_removed_by_fix("public-read", &acl));
    }

    #[test]
    fn the_input_hash_is_the_stable_text_of_what_is_sent() {
        let data = Data::object(vec![("facts", Data::List(Vec::new()))]);
        assert_eq!(
            analysis_input_hash(&data, "en"),
            sha256_hex(r#"{"data":{"facts":[]},"language":"en","version":1}"#)
        );
    }
}

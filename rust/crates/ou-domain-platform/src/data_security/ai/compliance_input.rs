//! Compliance facts and prompts for Records of Processing, Data Protection Impact Assessments,
//! and Audit Evidence (Node's `recordFacts`, `impactAssessmentFacts`, `auditEvidenceFacts`,
//! `buildRecordDraftPrompt`, `buildImpactAssessmentPrompt`, and `buildAuditEvidencePrompt` of
//! `Server/Utils/AI/DataSecurity/DataSecurityAiInput.ts` at `9d77202ce4e`).

use super::compliance_fact_list::{AiComplianceFacts, ComplianceFactList};
use super::data::Data;
use super::facts::round_count;
use super::input::{
    access_level_rank, configuration_facts, customer_text, data_type_names, effective_sensitivity,
    tag_facts, AccessRecord, DataTypeNamer, DeclaredCodeRecord, Marks, OtherStore, Prompt,
    StoreRecord, MAX_ANALYSIS_CODE_PATHS, MAX_CODE_PATH_LENGTH, MAX_ISSUE_VALUE_LENGTH,
    MAX_LISTED_ACCOUNTS, MAX_WORD_LENGTH,
};
use crate::data_security::audit_evidence_reader::EvidenceRequirement;
use crate::data_security::cloud_region_country::cloud_region_location;
use crate::data_security::compliance_facts::kind;
use crate::data_security::impact_assessment::{
    impact_assessment_part_article, impact_assessment_part_ask, ImpactAssessmentTrigger,
    ImpactAssessmentTriggerView,
};
use crate::data_security::record_of_processing::{
    describe_record_transfer, RecordField, RecordFieldStatus, RECORD_LEGAL_BASES, RECORD_PEOPLE,
};
use crate::data_security::store_telemetry_retention::TelemetryStoreRetention;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::HashSet;

/// Most characters of a compliance text field sent to OneUptime AI (`MAX_COMPLIANCE_TEXT_LENGTH`).
pub const MAX_COMPLIANCE_TEXT_LENGTH: usize = 500;
/// Most services listed in a record dossier (`MAX_RECORD_SERVICES`).
pub const MAX_RECORD_SERVICES: usize = 10;
/// Most external hosts listed in a record dossier (`MAX_RECORD_HOSTS`).
pub const MAX_RECORD_HOSTS: usize = 10;
/// Most AI providers listed in a record dossier (`MAX_RECORD_AI_PROVIDERS`).
pub const MAX_RECORD_AI_PROVIDERS: usize = 10;
/// Most copies listed in a record dossier (`MAX_RECORD_COPIES`).
pub const MAX_RECORD_COPIES: usize = 10;
/// Most open issues listed in an impact assessment dossier (`MAX_ASSESSMENT_OPEN_ISSUES`).
pub const MAX_ASSESSMENT_OPEN_ISSUES: usize = 15;
/// Most fixed issues listed in an impact assessment dossier (`MAX_ASSESSMENT_FIXED_ISSUES`).
pub const MAX_ASSESSMENT_FIXED_ISSUES: usize = 10;
/// Most store names listed in a requirement's scope fact (`MAX_EVIDENCE_STORE_NAMES`).
pub const MAX_EVIDENCE_STORE_NAMES: usize = 15;
/// Most accepted risks listed in a requirement's facts (`MAX_EVIDENCE_RISKS`).
pub const MAX_EVIDENCE_RISKS: usize = 10;
/// Most turned-off settings listed in a requirement's facts (`MAX_EVIDENCE_TURNED_OFF`).
pub const MAX_EVIDENCE_TURNED_OFF: usize = 10;

/// One service using a store (`AiRecordService`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordService {
    /// Service id.
    pub service_id: String,
    /// Service name.
    pub name: String,
    /// Optional service description.
    pub description: Option<String>,
}

/// One external host reached via a service (`AiRecordHost`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordHost {
    /// External host name.
    pub host: String,
    /// Name of the service calling it.
    pub via: String,
}

/// One AI provider receiving data from the store or via a service (`AiRecordAiProvider`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordAiProvider {
    /// AI provider name.
    pub provider: String,
    /// Service sending to it, if via a service.
    pub via: Option<String>,
}

/// One copy relationship of a store (`AiRecordCopy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordCopyDossier {
    /// Other store id.
    pub other_store_id: String,
    /// Other store details.
    pub other_store: OtherStore,
    /// True if the other store is a copy of this store.
    pub is_copy_of_this_store: bool,
}

/// One record of processing entry already present on the store (`AiRecordEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordEntry {
    /// Record field.
    pub field: RecordField,
    /// Current text value.
    pub value: String,
    /// Current status.
    pub status: RecordFieldStatus,
}

/// One open or recently fixed issue for an impact assessment (`AiIssueRecord` subset).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssessmentIssueRecord {
    /// Issue id.
    pub id: String,
    /// Issue title.
    pub title: String,
    /// Check id.
    pub check_id: String,
    /// Severity string.
    pub severity: String,
    /// Resolved timestamp (for recently fixed issues).
    pub resolved_at: Option<DateTime<Utc>>,
}

/// Everything a store's record of processing is drafted from (`AiRecordDossier`).
#[derive(Debug, Clone)]
pub struct RecordDossier {
    /// The store itself (allow-listed fields).
    pub store: StoreRecord,
    /// Store description (read for paperwork).
    pub store_description: Option<String>,
    /// Store subject countries.
    pub subject_countries: Vec<String>,
    /// Services using the store.
    pub services: Vec<RecordService>,
    /// External hosts called by those services.
    pub external_hosts: Vec<RecordHost>,
    /// AI providers reached by the store or those services.
    pub ai_providers: Vec<RecordAiProvider>,
    /// Copies of the store's data.
    pub copies: Vec<RecordCopyDossier>,
    /// Telemetry retention signal, when telemetry.
    pub telemetry_retention: Option<TelemetryStoreRetention>,
    /// Declared code owning the store, if found.
    pub declared_code: Option<DeclaredCodeRecord>,
}

/// Everything a store's impact assessment is drafted from (`AiImpactAssessmentDossier`).
#[derive(Debug, Clone)]
pub struct ImpactAssessmentDossier {
    /// Base record dossier.
    pub record_dossier: RecordDossier,
    /// Access grants and services seen reading the store.
    pub access: Vec<AccessRecord>,
    /// Open issues of the store.
    pub open_issues: Vec<AssessmentIssueRecord>,
    /// Issues resolved recently.
    pub fixed_issues: Vec<AssessmentIssueRecord>,
    /// Current record of processing entries.
    pub record: Vec<RecordEntry>,
    /// Timestamp for recency bucketing.
    pub now: DateTime<Utc>,
}

fn is_country_code(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic())
}

fn lower_key(text: &str) -> String {
    text.to_lowercase()
}

fn record_tag_pairs(store: &StoreRecord, marks: &mut Marks) -> Vec<(String, String)> {
    tag_facts(store, marks)
        .into_iter()
        .filter_map(|(k, v)| match v {
            Data::Text(val) => Some((k, val)),
            _ => None,
        })
        .collect()
}

fn add_record_facts(
    dossier: &RecordDossier,
    namer: &DataTypeNamer,
    marks: &mut Marks,
    list: &mut ComplianceFactList,
) {
    add_record_store_facts(dossier, namer, marks, list);
    add_record_relationship_facts(dossier, marks, list);
}

fn add_record_store_facts(
    dossier: &RecordDossier,
    namer: &DataTypeNamer,
    marks: &mut Marks,
    list: &mut ComplianceFactList,
) {
    let store = &dossier.store;

    let name = customer_text(
        store.name.as_deref(),
        MAX_ISSUE_VALUE_LENGTH,
        "store.name",
        marks,
    );
    let description = customer_text(
        dossier.store_description.as_deref(),
        MAX_COMPLIANCE_TEXT_LENGTH,
        "store.description",
        marks,
    );
    list.add(
        "store",
        kind::STORE_IDENTITY,
        vec![
            ("name", Some(Data::text(name))),
            (
                "storeKind",
                Some(Data::text(store.kind.as_deref().unwrap_or_default())),
            ),
            (
                "provider",
                store
                    .provider
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(Data::text),
            ),
            (
                "environment",
                store
                    .environment
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(Data::text),
            ),
            (
                "description",
                (!description.is_empty()).then(|| Data::text(description)),
            ),
        ],
    );

    let dt_names = data_type_names(
        &namer.names_of(&store.data_type_ids),
        "store.dataTypes",
        marks,
    );
    let rounded_records = round_count(store.estimated_records);
    list.add(
        "store:holds",
        kind::STORE_HOLDS,
        vec![
            ("dataTypes", Some(Data::texts(&dt_names))),
            ("categories", Some(Data::texts(&store.data_categories))),
            (
                "sensitivity",
                Some(Data::text(effective_sensitivity(store))),
            ),
            ("records", rounded_records.map(|r| Data::Number(r as f64))),
        ],
    );

    let location = cloud_region_location(store.region.as_deref());
    let region_text = customer_text(
        store.region.as_deref(),
        MAX_WORD_LENGTH,
        "store.region",
        marks,
    );
    let replication_regions: Vec<String> = store
        .posture
        .as_ref()
        .and_then(|p| p.get("replicationRegions"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(MAX_LISTED_ACCOUNTS)
                .enumerate()
                .filter_map(|(index, item)| {
                    let cleaned = customer_text(
                        item.as_str(),
                        MAX_WORD_LENGTH,
                        &format!("store.replicationRegions[{index}]"),
                        marks,
                    );
                    (!cleaned.is_empty()).then_some(cleaned)
                })
                .collect()
        })
        .unwrap_or_default();
    let subject_countries: Vec<String> = dossier
        .subject_countries
        .iter()
        .filter(|code| is_country_code(code))
        .map(|code| code.to_uppercase())
        .collect();
    list.add(
        "store:location",
        kind::LOCATION,
        vec![
            (
                "region",
                (!region_text.is_empty()).then(|| Data::text(region_text)),
            ),
            (
                "country",
                location
                    .as_ref()
                    .and_then(|loc| loc.country)
                    .map(Data::text),
            ),
            ("isInEea", location.map(|loc| Data::Bool(loc.is_in_eea))),
            (
                "replicationRegions",
                Some(Data::texts(&replication_regions)),
            ),
            ("subjectCountries", Some(Data::texts(&subject_countries))),
        ],
    );

    let tags = record_tag_pairs(store, marks);
    if !tags.is_empty() {
        let tag_items: Vec<Data> = tags
            .into_iter()
            .map(|(k, v)| Data::List(vec![Data::text(k), Data::text(v)]))
            .collect();
        list.add(
            "store:tags",
            kind::STORE_TAGS,
            vec![("tags", Some(Data::List(tag_items)))],
        );
    }

    if let Some(posture) = store.posture.as_ref().and_then(Value::as_object) {
        let bool_of = |key: &str| posture.get(key).and_then(Value::as_bool);
        let backups_enabled = bool_of("backupsEnabled");
        let pitr = bool_of("pointInTimeRecovery");
        let versioning = bool_of("versioning");
        let soft_delete = bool_of("softDelete");
        let deletion_protection = bool_of("deletionProtection");
        if [
            backups_enabled,
            pitr,
            versioning,
            soft_delete,
            deletion_protection,
        ]
        .iter()
        .any(Option::is_some)
        {
            let retention_days = posture
                .get("backupRetentionDays")
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite());
            list.add(
                "store:backups",
                kind::BACKUPS,
                vec![
                    ("backupsEnabled", backups_enabled.map(Data::Bool)),
                    ("backupRetentionDays", retention_days.map(Data::Number)),
                    ("pointInTimeRecovery", pitr.map(Data::Bool)),
                    ("versioning", versioning.map(Data::Bool)),
                    ("softDelete", soft_delete.map(Data::Bool)),
                    ("deletionProtection", deletion_protection.map(Data::Bool)),
                ],
            );
        }
    }

    if let Some(retention) = &dossier.telemetry_retention {
        list.add(
            "store:retention",
            kind::TELEMETRY_RETENTION,
            vec![
                ("signal", Some(Data::text(retention.signal))),
                ("days", Some(Data::Number(retention.days as f64))),
                (
                    "maxDays",
                    retention.max_days.map(|days| Data::Number(days as f64)),
                ),
            ],
        );
    }
}

fn add_record_relationship_facts(
    dossier: &RecordDossier,
    marks: &mut Marks,
    list: &mut ComplianceFactList,
) {
    for (index, service) in dossier
        .services
        .iter()
        .take(MAX_RECORD_SERVICES)
        .enumerate()
    {
        let name = customer_text(
            Some(service.name.as_str()),
            MAX_ISSUE_VALUE_LENGTH,
            &format!("services[{index}].name"),
            marks,
        );
        if name.is_empty() {
            continue;
        }
        let desc = customer_text(
            service.description.as_deref(),
            MAX_COMPLIANCE_TEXT_LENGTH,
            &format!("services[{index}].description"),
            marks,
        );
        let key_tail = if service.service_id.is_empty() {
            lower_key(&name)
        } else {
            service.service_id.clone()
        };
        list.add(
            &format!("service:{key_tail}"),
            kind::SERVICE_USE,
            vec![
                ("service", Some(Data::text(name))),
                ("description", (!desc.is_empty()).then(|| Data::text(desc))),
            ],
        );
    }

    for (index, entry) in dossier
        .external_hosts
        .iter()
        .take(MAX_RECORD_HOSTS)
        .enumerate()
    {
        let host = customer_text(
            Some(entry.host.as_str()),
            MAX_ISSUE_VALUE_LENGTH,
            &format!("hosts[{index}].host"),
            marks,
        );
        let via = customer_text(
            Some(entry.via.as_str()),
            MAX_ISSUE_VALUE_LENGTH,
            &format!("hosts[{index}].via"),
            marks,
        );
        if host.is_empty() {
            continue;
        }
        list.add(
            &format!("host:{}:{}", lower_key(&host), lower_key(&via)),
            kind::EXTERNAL_HOST,
            vec![
                ("host", Some(Data::text(host))),
                ("via", Some(Data::text(via))),
            ],
        );
    }

    for (index, entry) in dossier
        .ai_providers
        .iter()
        .take(MAX_RECORD_AI_PROVIDERS)
        .enumerate()
    {
        let provider = customer_text(
            Some(entry.provider.as_str()),
            MAX_WORD_LENGTH,
            &format!("aiProviders[{index}].provider"),
            marks,
        );
        let via = customer_text(
            entry.via.as_deref(),
            MAX_ISSUE_VALUE_LENGTH,
            &format!("aiProviders[{index}].via"),
            marks,
        );
        if provider.is_empty() {
            continue;
        }
        list.add(
            &format!("ai:{}:{}", lower_key(&provider), lower_key(&via)),
            kind::AI_PROVIDER,
            vec![
                ("provider", Some(Data::text(provider))),
                ("via", (!via.is_empty()).then(|| Data::text(via))),
            ],
        );
    }

    for (index, copy) in dossier.copies.iter().take(MAX_RECORD_COPIES).enumerate() {
        let name = customer_text(
            copy.other_store.name.as_deref(),
            MAX_ISSUE_VALUE_LENGTH,
            &format!("copies[{index}].store"),
            marks,
        );
        if name.is_empty() {
            continue;
        }
        let other_location = cloud_region_location(copy.other_store.region.as_deref());
        let other_region = customer_text(
            copy.other_store.region.as_deref(),
            MAX_WORD_LENGTH,
            &format!("copies[{index}].region"),
            marks,
        );
        list.add(
            &format!("copy:{}", copy.other_store_id.to_lowercase()),
            kind::COPY,
            vec![
                ("otherStore", Some(Data::text(name))),
                (
                    "otherRegion",
                    (!other_region.is_empty()).then(|| Data::text(other_region)),
                ),
                (
                    "otherCountry",
                    other_location.and_then(|loc| loc.country).map(Data::text),
                ),
                (
                    "otherEnvironment",
                    copy.other_store
                        .environment
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(Data::text),
                ),
                (
                    "isCopyOfThisStore",
                    Some(Data::Bool(copy.is_copy_of_this_store)),
                ),
            ],
        );
    }

    if let Some(code) = &dossier.declared_code {
        let repo = customer_text(
            Some(code.repository_name.as_str()),
            MAX_ISSUE_VALUE_LENGTH,
            "code.repository",
            marks,
        );
        let paths: Vec<String> = code
            .paths
            .iter()
            .take(MAX_ANALYSIS_CODE_PATHS)
            .enumerate()
            .filter_map(|(index, path)| {
                let cleaned = customer_text(
                    Some(path.as_str()),
                    MAX_CODE_PATH_LENGTH,
                    &format!("code.paths[{index}]"),
                    marks,
                );
                (!cleaned.is_empty()).then_some(cleaned)
            })
            .collect();
        list.add(
            "store:code",
            kind::DECLARED_CODE,
            vec![
                ("repository", Some(Data::text(repo))),
                ("paths", Some(Data::texts(&paths))),
                ("codeKind", Some(Data::text(code.code_kind.as_str()))),
            ],
        );
    }
}

/// `recordFacts`: the facts of a store's record of processing.
pub fn record_facts(dossier: &RecordDossier, namer: &DataTypeNamer) -> AiComplianceFacts {
    let mut marks = Marks::default();
    let mut list = ComplianceFactList::new("F");
    add_record_facts(dossier, namer, &mut marks, &mut list);
    list.into_facts(marks)
}

fn fixed_recency(resolved_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> &'static str {
    let Some(at) = resolved_at else {
        return "in the last 90 days";
    };
    #[allow(clippy::cast_precision_loss)]
    let days =
        (now.timestamp_millis() - at.timestamp_millis()) as f64 / (24.0 * 60.0 * 60.0 * 1000.0);
    if days <= 7.0 {
        "in the last 7 days"
    } else if days <= 30.0 {
        "in the last 30 days"
    } else {
        "in the last 90 days"
    }
}

fn record_field_words(field: RecordField) -> &'static str {
    match field {
        RecordField::Purpose => "purpose",
        RecordField::Retention => "retention",
        RecordField::LegalBasis => "legal basis",
        RecordField::People => "people it is about",
    }
}

fn record_field_status_str(status: RecordFieldStatus) -> &'static str {
    match status {
        RecordFieldStatus::Empty => "Empty",
        RecordFieldStatus::Drafted => "Drafted",
        RecordFieldStatus::Confirmed => "Confirmed",
        RecordFieldStatus::ChangeProposed => "ChangeProposed",
        RecordFieldStatus::Written => "Written",
        RecordFieldStatus::FilledIn => "FilledIn",
    }
}

/// `impactAssessmentFacts`: the facts of a store's impact assessment.
pub fn impact_assessment_facts(
    dossier: &ImpactAssessmentDossier,
    namer: &DataTypeNamer,
) -> AiComplianceFacts {
    let mut marks = Marks::default();
    let mut list = ComplianceFactList::new("F");
    add_record_facts(&dossier.record_dossier, namer, &mut marks, &mut list);

    let store = &dossier.record_dossier.store;

    for entry in &dossier.record {
        let value = customer_text(
            Some(entry.value.as_str()),
            MAX_COMPLIANCE_TEXT_LENGTH,
            &format!("record.{}", entry.field.column()),
            &mut marks,
        );
        if value.is_empty() {
            continue;
        }
        list.add(
            &format!("record:{}", entry.field.column()),
            kind::RECORD_ENTRY,
            vec![
                ("field", Some(Data::text(record_field_words(entry.field)))),
                ("value", Some(Data::text(value))),
                (
                    "status",
                    Some(Data::text(record_field_status_str(entry.status))),
                ),
            ],
        );
    }

    let configuration = configuration_facts(store, &mut marks);
    let public_reason = configuration
        .to_value()
        .get("publicReason")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    list.add(
        "store:exposure",
        kind::EXPOSURE,
        vec![
            (
                "exposure",
                Some(Data::text(store.exposure.as_deref().unwrap_or("Unknown"))),
            ),
            (
                "isPublicByDesign",
                Some(Data::Bool(store.is_public_by_design)),
            ),
            ("publicReason", public_reason.map(Data::text)),
        ],
    );

    if let Some(posture) = store.posture.as_ref().and_then(Value::as_object) {
        let bool_of = |key: &str| posture.get(key).and_then(Value::as_bool);
        let encrypted_at_rest = bool_of("encryptedAtRest");
        let customer_managed_key = bool_of("customerManagedKey");
        let in_transit = bool_of("encryptionInTransitEnforced");
        let min_tls = posture
            .get("minimumTlsVersion")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if encrypted_at_rest.is_some()
            || customer_managed_key.is_some()
            || in_transit.is_some()
            || min_tls.is_some()
        {
            let cleaned_tls = customer_text(
                min_tls,
                MAX_WORD_LENGTH,
                "store.minimumTlsVersion",
                &mut marks,
            );
            list.add(
                "store:encryption",
                kind::ENCRYPTION,
                vec![
                    ("encryptedAtRest", encrypted_at_rest.map(Data::Bool)),
                    ("customerManagedKey", customer_managed_key.map(Data::Bool)),
                    ("encryptionInTransitEnforced", in_transit.map(Data::Bool)),
                    (
                        "minimumTlsVersion",
                        (!cleaned_tls.is_empty()).then(|| Data::text(cleaned_tls)),
                    ),
                ],
            );
        }
    }

    let grants: Vec<&AccessRecord> = dossier
        .access
        .iter()
        .filter(|entry| !entry.is_seen_in_traces)
        .collect();
    let identities: HashSet<&str> = grants
        .iter()
        .map(|entry| entry.principal.as_deref().unwrap_or_default())
        .collect();
    let public_grants = grants.iter().filter(|entry| entry.is_public).count();
    let external_grants = grants
        .iter()
        .filter(|entry| entry.is_external && !entry.is_public)
        .count();
    let write_grants = grants
        .iter()
        .filter(|entry| access_level_rank(entry.access_level.as_deref()) > 0)
        .count();
    let services_seen = dossier.access.len().saturating_sub(grants.len());
    list.add(
        "store:reach",
        kind::REACH,
        vec![
            ("identities", Some(Data::Number(identities.len() as f64))),
            ("publicGrants", Some(Data::Number(public_grants as f64))),
            ("externalGrants", Some(Data::Number(external_grants as f64))),
            ("writeGrants", Some(Data::Number(write_grants as f64))),
            ("servicesSeen", Some(Data::Number(services_seen as f64))),
        ],
    );

    for (index, issue) in dossier
        .open_issues
        .iter()
        .take(MAX_ASSESSMENT_OPEN_ISSUES)
        .enumerate()
    {
        let title = customer_text(
            Some(issue.title.as_str()),
            MAX_ISSUE_VALUE_LENGTH,
            &format!("openIssues[{index}].title"),
            &mut marks,
        );
        list.add(
            &format!("issue:{}", issue.id.to_lowercase()),
            kind::OPEN_ISSUE,
            vec![
                ("title", Some(Data::text(title))),
                ("checkId", Some(Data::text(issue.check_id.as_str()))),
                ("severity", Some(Data::text(issue.severity.as_str()))),
            ],
        );
    }

    for (index, issue) in dossier
        .fixed_issues
        .iter()
        .take(MAX_ASSESSMENT_FIXED_ISSUES)
        .enumerate()
    {
        let title = customer_text(
            Some(issue.title.as_str()),
            MAX_ISSUE_VALUE_LENGTH,
            &format!("fixedIssues[{index}].title"),
            &mut marks,
        );
        list.add(
            &format!("fixed:{}", issue.id.to_lowercase()),
            kind::FIXED_ISSUE,
            vec![
                ("title", Some(Data::text(title))),
                ("checkId", Some(Data::text(issue.check_id.as_str()))),
                (
                    "fixed",
                    Some(Data::text(fixed_recency(issue.resolved_at, dossier.now))),
                ),
            ],
        );
    }

    list.into_facts(marks)
}

/// `auditEvidenceFacts`: the facts of a framework's audit evidence over a period.
pub fn audit_evidence_facts(
    framework: &str,
    period_in_days: i64,
    requirements: &[EvidenceRequirement],
) -> AiComplianceFacts {
    let mut marks = Marks::default();
    let mut list = ComplianceFactList::new("E");

    for entry in requirements {
        let prefix = format!("{}:", entry.requirement);
        let store_names: Vec<String> = entry
            .stores
            .iter()
            .take(MAX_EVIDENCE_STORE_NAMES)
            .enumerate()
            .filter_map(|(index, (_, name))| {
                let cleaned = customer_text(
                    Some(name.as_str()),
                    MAX_ISSUE_VALUE_LENGTH,
                    &format!("{}.stores[{index}]", entry.requirement),
                    &mut marks,
                );
                (!cleaned.is_empty()).then_some(cleaned)
            })
            .collect();
        list.add(
            &format!("{prefix}scope"),
            kind::REQUIREMENT_SCOPE,
            vec![
                ("stores", Some(Data::Number(entry.stores.len() as f64))),
                ("storeNames", Some(Data::texts(&store_names))),
                ("framework", Some(Data::text(framework))),
                ("requirement", Some(Data::text(entry.requirement.as_str()))),
            ],
        );

        // The checks of a requirement that is turned off or not evaluated have no result.
        if entry.checks == 0 || matches!(entry.status.as_str(), "Passing" | "Failing") {
            list.add(
                &format!("{prefix}checks"),
                kind::CHECK_STATE,
                vec![
                    ("checks", Some(Data::Number(entry.checks as f64))),
                    ("failingChecks", Some(Data::texts(&entry.failing_checks))),
                    (
                        "failingStores",
                        Some(Data::Number(entry.failing_stores as f64)),
                    ),
                    ("openIssues", Some(Data::Number(entry.open_issues as f64))),
                ],
            );
        }

        let median_hours = entry.median_hours_to_fix.map(f64::round);
        let median_days = entry
            .median_hours_to_fix
            .map(|hours| ((hours / 24.0) * 10.0).round() / 10.0);
        list.add(
            &format!("{prefix}history"),
            kind::ISSUE_HISTORY,
            vec![
                ("periodInDays", Some(Data::Number(period_in_days as f64))),
                ("opened", Some(Data::Number(entry.opened as f64))),
                ("fixed", Some(Data::Number(entry.fixed as f64))),
                ("stillOpen", Some(Data::Number(entry.still_open as f64))),
                ("medianHoursToFix", median_hours.map(Data::Number)),
                ("medianDaysToFix", median_days.map(Data::Number)),
            ],
        );

        for (index, risk) in entry
            .accepted_risks
            .iter()
            .take(MAX_EVIDENCE_RISKS)
            .enumerate()
        {
            let issue_title = customer_text(
                Some(risk.issue_title.as_str()),
                MAX_ISSUE_VALUE_LENGTH,
                &format!("{}.risks[{index}].issue", entry.requirement),
                &mut marks,
            );
            let store = customer_text(
                Some(risk.store_name.as_str()),
                MAX_ISSUE_VALUE_LENGTH,
                &format!("{}.risks[{index}].store", entry.requirement),
                &mut marks,
            );
            let reason = customer_text(
                Some(risk.accepted_reason.as_str()),
                MAX_COMPLIANCE_TEXT_LENGTH,
                &format!("{}.risks[{index}].reason", entry.requirement),
                &mut marks,
            );
            let until = risk
                .accepted_until
                .map(|dt| dt.format("%Y-%m-%d").to_string());
            list.add(
                &format!("{prefix}risk:{}", risk.issue_id.to_lowercase()),
                kind::ACCEPTED_RISK,
                vec![
                    ("issueTitle", Some(Data::text(issue_title))),
                    ("store", Some(Data::text(store))),
                    ("reason", Some(Data::text(reason))),
                    ("until", until.map(Data::text)),
                ],
            );
        }

        for (index, off) in entry
            .turned_off
            .iter()
            .take(MAX_EVIDENCE_TURNED_OFF)
            .enumerate()
        {
            let resource = customer_text(
                Some(off.resource_name.as_str()),
                MAX_ISSUE_VALUE_LENGTH,
                &format!("{}.turnedOff[{index}].resource", entry.requirement),
                &mut marks,
            );
            let reason = customer_text(
                Some(off.reason.as_str()),
                MAX_COMPLIANCE_TEXT_LENGTH,
                &format!("{}.turnedOff[{index}].reason", entry.requirement),
                &mut marks,
            );
            list.add(
                &format!("{prefix}off:{}", off.id),
                kind::TURNED_OFF,
                vec![
                    ("resource", Some(Data::text(resource))),
                    ("resourceKind", Some(Data::text(off.resource_kind.as_str()))),
                    ("reason", Some(Data::text(reason))),
                    ("isWholeFramework", Some(Data::Bool(off.is_whole_framework))),
                ],
            );
        }
    }

    list.into_facts(marks)
}

/// `buildRecordDraftPrompt`: prompt for drafting a store's record of processing.
pub fn build_record_draft_prompt(
    instructions: &str,
    built: &AiComplianceFacts,
    fields: &[RecordField],
) -> Prompt {
    let draft_names: Vec<String> = fields
        .iter()
        .map(|field| match field {
            RecordField::People => "people".to_string(),
            other => other.column().to_string(),
        })
        .collect();
    let legal_bases: Vec<Data> = RECORD_LEGAL_BASES
        .iter()
        .map(|(value, article, meaning)| {
            Data::Object(vec![
                ("value".to_string(), Data::text(*value)),
                ("article".to_string(), Data::text(*article)),
                ("meaning".to_string(), Data::text(*meaning)),
            ])
        })
        .collect();
    let people: Vec<Data> = RECORD_PEOPLE
        .iter()
        .map(|(value, who)| {
            Data::Object(vec![
                ("value".to_string(), Data::text(*value)),
                ("who".to_string(), Data::text(*who)),
            ])
        })
        .collect();
    let facts = Data::Object(vec![
        ("draft".to_string(), Data::texts(&draft_names)),
        ("legalBases".to_string(), Data::List(legal_bases)),
        ("people".to_string(), Data::List(people)),
        ("facts".to_string(), Data::List(built.data.clone())),
    ]);
    Prompt::new(instructions, facts, &built.marks)
}

fn describe_impact_assessment_trigger(trigger: &ImpactAssessmentTriggerView) -> String {
    match trigger.trigger {
        ImpactAssessmentTrigger::SpecialCategory => format!(
            "It holds special category data (GDPR Article 9): {}.",
            trigger.categories.as_deref().unwrap_or_default().join(", ")
        ),
        ImpactAssessmentTrigger::LargeScale => format!(
            "It holds data about many people: about {} records.",
            trigger.records.unwrap_or(0)
        ),
        ImpactAssessmentTrigger::LeavesCountries => format!(
            "Its data leaves the countries its people are in: {}.",
            trigger
                .transfers
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(describe_record_transfer)
                .collect::<Vec<_>>()
                .join("; ")
        ),
    }
}

/// `buildImpactAssessmentPrompt`: prompt for drafting a store's impact assessment.
pub fn build_impact_assessment_prompt(
    instructions: &str,
    built: &AiComplianceFacts,
    triggers: &[ImpactAssessmentTriggerView],
    parts: &[&str],
) -> Prompt {
    let why: Vec<String> = triggers
        .iter()
        .map(describe_impact_assessment_trigger)
        .collect();
    let part_items: Vec<Data> = parts
        .iter()
        .map(|part| {
            Data::Object(vec![
                ("part".to_string(), Data::text(*part)),
                (
                    "article".to_string(),
                    Data::text(impact_assessment_part_article(part)),
                ),
                (
                    "write".to_string(),
                    Data::text(impact_assessment_part_ask(part)),
                ),
            ])
        })
        .collect();
    let facts = Data::Object(vec![
        ("whyItNeedsOne".to_string(), Data::texts(&why)),
        ("parts".to_string(), Data::List(part_items)),
        ("facts".to_string(), Data::List(built.data.clone())),
    ]);
    Prompt::new(instructions, facts, &built.marks)
}

/// Requirement header passed into [`build_audit_evidence_prompt`].
#[derive(Debug, Clone)]
pub struct AuditEvidencePromptRequirement {
    /// Requirement id (`"Art. 32"`).
    pub requirement: String,
    /// Title.
    pub title: String,
    /// Status string.
    pub status: String,
}

/// `buildAuditEvidencePrompt`: prompt for drafting a framework's audit evidence.
pub fn build_audit_evidence_prompt(
    instructions: &str,
    built: &AiComplianceFacts,
    framework: &str,
    framework_name: &str,
    period_in_days: i64,
    requirements: &[AuditEvidencePromptRequirement],
) -> Prompt {
    let req_items: Vec<Data> = requirements
        .iter()
        .map(|entry| {
            let prefix = format!("{}:", entry.requirement);
            let fact_ids: Vec<String> = built
                .facts
                .iter()
                .filter(|fact| {
                    fact.get("key")
                        .and_then(Value::as_str)
                        .is_some_and(|key| key.starts_with(&prefix))
                })
                .filter_map(|fact| fact.get("id").and_then(Value::as_str).map(str::to_string))
                .collect();
            Data::Object(vec![
                (
                    "requirement".to_string(),
                    Data::text(entry.requirement.as_str()),
                ),
                ("title".to_string(), Data::text(entry.title.as_str())),
                ("status".to_string(), Data::text(entry.status.as_str())),
                ("facts".to_string(), Data::texts(&fact_ids)),
            ])
        })
        .collect();
    let facts = Data::Object(vec![
        ("framework".to_string(), Data::text(framework)),
        ("frameworkName".to_string(), Data::text(framework_name)),
        (
            "periodInDays".to_string(),
            Data::Number(period_in_days as f64),
        ),
        ("requirements".to_string(), Data::List(req_items)),
        ("facts".to_string(), Data::List(built.data.clone())),
    ]);
    Prompt::new(instructions, facts, &built.marks)
}

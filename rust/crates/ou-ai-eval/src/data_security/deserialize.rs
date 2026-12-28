//! JSON deserialization helpers for Data Security eval cases.

use chrono::{DateTime, Utc};
use ou_data_classifier::unplaced_fields::{UnplacedField, UnplacedValueShape};
use ou_domain_platform::data_security::ai::compliance_input::{
    AssessmentIssueRecord, ImpactAssessmentDossier, RecordAiProvider, RecordCopyDossier,
    RecordDossier, RecordEntry, RecordHost, RecordService,
};
use ou_domain_platform::data_security::ai::finding_verdicts::{
    get_finding_reference, get_precedent_reference, AiFindingPrecedent, AiFindingToJudge,
    VerdictFindingRow,
};
use ou_domain_platform::data_security::ai::input::{
    AccessRecord, CopyRecord, DeclaredCodeRecord, Dossier, FindingRecord, IssueRecord, OtherStore,
    OwnersRecord, ProposalRecord, ResponseRecord, StoreRecord,
};
use ou_domain_platform::data_security::ai::owners::proposal::{
    Candidate, Evidence, EvidenceSource, OwnerKind, OwnerRef, Unmatched,
};
use ou_domain_platform::data_security::ai::scrub_writer::{
    ScrubRuleWriterPlace, ScrubRuleWriterShape,
};
use ou_domain_platform::data_security::audit_evidence_reader::{
    EvidenceAcceptedRisk, EvidenceRequirement, EvidenceTurnedOff,
};
use ou_domain_platform::data_security::cloud_region_country::{
    cloud_region_location, known_cloud_regions,
};
use ou_domain_platform::data_security::finding_verdict::{
    DataStoreFindingDecision, DataStoreFindingPrecedent, DataStoreFindingVerdict,
    FindingWrongMatchSign,
};
use ou_domain_platform::data_security::grouping::{Cause, GroupCode, GroupFacts, TagRole};
use ou_domain_platform::data_security::impact_assessment::{
    ImpactAssessmentTrigger, ImpactAssessmentTriggerView,
};
use ou_domain_platform::data_security::record_of_processing::{
    RecordField, RecordFieldStatus, RecordTransfer, RecordTransferRoute,
};
use ou_domain_platform::data_security::store_telemetry_retention::TelemetryStoreRetention;
use ou_domain_platform::data_security::telemetry_scrub_target::ScrubRuleSignal;
use serde_json::Value;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// JSON deserialization helpers (camelCase / `_id` -> production structs)
// ---------------------------------------------------------------------------

pub(super) fn str_opt(obj: &Value, key: &str) -> Option<String> {
    obj.get(key).and_then(Value::as_str).map(str::to_string)
}

pub(super) fn str_or_empty(obj: &Value, key: &str) -> String {
    str_opt(obj, key).unwrap_or_default()
}

pub(super) fn id_str(obj: &Value) -> String {
    str_opt(obj, "id")
        .or_else(|| str_opt(obj, "_id"))
        .unwrap_or_default()
}

pub(super) fn str_vec(obj: &Value, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn str_groups(val: Option<&Value>) -> Vec<Vec<String>> {
    val.and_then(Value::as_array)
        .map(|groups| {
            groups
                .iter()
                .filter_map(Value::as_array)
                .map(|g| {
                    g.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn parse_dt(val: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = val.and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

pub(super) fn parse_ms(val: Option<&Value>) -> Option<i64> {
    if let Some(ms) = val.and_then(Value::as_i64) {
        return Some(ms);
    }
    parse_dt(val).map(|dt| dt.timestamp_millis())
}

pub(super) fn parse_store_record(val: &Value) -> StoreRecord {
    let cloud_tags = val
        .get("cloudTags")
        .and_then(Value::as_object)
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    StoreRecord {
        id: id_str(val),
        name: str_opt(val, "name"),
        kind: str_opt(val, "kind"),
        provider: str_opt(val, "provider"),
        region: str_opt(val, "region"),
        environment: str_opt(val, "environment"),
        sensitivity: str_opt(val, "sensitivity"),
        sensitivity_override: str_opt(val, "sensitivityOverride"),
        provider_resource_id: str_opt(val, "providerResourceId"),
        data_type_ids: str_vec(val, "dataTypeIds"),
        data_categories: str_vec(val, "dataCategories"),
        exposure: str_opt(val, "exposure"),
        is_public_by_design: val
            .get("isPublicByDesign")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        cloud_tags,
        posture: val.get("posture").filter(|v| !v.is_null()).cloned(),
        estimated_records: val.get("estimatedRecords").and_then(Value::as_f64),
        object_count: val.get("objectCount").and_then(Value::as_f64),
    }
}

pub(super) fn parse_issue_record(val: &Value) -> IssueRecord {
    IssueRecord {
        id: id_str(val),
        title: str_opt(val, "title"),
        check_id: str_or_empty(val, "checkId"),
        check_group: str_opt(val, "checkGroup"),
        severity: str_opt(val, "severity"),
        evidence: str_opt(val, "evidence"),
        data_type_ids: str_vec(val, "dataTypeIds"),
        data_store_id: str_or_empty(val, "dataStoreId"),
        security_case_id: str_opt(val, "securityCaseId"),
    }
}

pub(super) fn parse_finding_record(val: &Value) -> FindingRecord {
    FindingRecord {
        id: id_str(val),
        data_type_id: str_opt(val, "dataTypeId"),
        data_type_name: str_opt(val, "dataTypeName"),
        location: str_opt(val, "location"),
        location_kind: str_opt(val, "locationKind"),
    }
}

fn parse_access_record(val: &Value) -> AccessRecord {
    AccessRecord {
        id: id_str(val),
        principal: str_opt(val, "principal"),
        principal_name: str_opt(val, "principalName"),
        principal_type: str_opt(val, "principalType"),
        access_level: str_opt(val, "accessLevel"),
        granted_via: str_opt(val, "grantedVia"),
        is_external: val
            .get("isExternal")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_public: val
            .get("isPublic")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_seen_in_traces: val
            .get("isSeenInTraces")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_unused: val
            .get("isUnused")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        last_used_at: parse_dt(val.get("lastUsedAt")),
    }
}

fn parse_other_store(val: &Value) -> OtherStore {
    OtherStore {
        id: id_str(val),
        name: str_opt(val, "name"),
        kind: str_opt(val, "kind"),
        region: str_opt(val, "region"),
        environment: str_opt(val, "environment"),
    }
}

fn parse_declared_code(val: Option<&Value>) -> Option<DeclaredCodeRecord> {
    let val = val.filter(|v| v.is_object())?;
    Some(DeclaredCodeRecord {
        repository_id: str_or_empty(val, "repositoryId"),
        repository_name: str_or_empty(val, "repositoryName"),
        paths: str_vec(val, "paths"),
        code_kind: str_or_empty(val, "codeKind"),
        reason: str_or_empty(val, "reason"),
    })
}

pub(super) fn parse_issue_dossier(val: &Value) -> Dossier {
    let places = val
        .get("places")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_finding_record).collect())
        .unwrap_or_default();
    let access = val
        .get("access")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_access_record).collect())
        .unwrap_or_default();
    let copies = val
        .get("copies")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| CopyRecord {
                    flow_id: str_or_empty(item, "flowId"),
                    other_store: item
                        .get("otherStore")
                        .map(parse_other_store)
                        .unwrap_or_default(),
                    is_copy_of_this_store: item
                        .get("isCopyOfThisStore")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    overlap_percent: item.get("overlapPercent").and_then(Value::as_f64),
                })
                .collect()
        })
        .unwrap_or_default();
    let responses = val
        .get("responses")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| ResponseRecord {
                    action: str_or_empty(item, "action"),
                    is_available: item
                        .get("isAvailable")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    unavailable_reason: str_opt(item, "unavailableReason"),
                })
                .collect()
        })
        .unwrap_or_default();
    let proposals = val
        .get("proposals")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| ProposalRecord {
                    proposal_id: str_or_empty(item, "proposalId"),
                    kind: str_or_empty(item, "kind"),
                    status: str_or_empty(item, "status"),
                })
                .collect()
        })
        .unwrap_or_default();
    let owners_val = val.get("owners");
    let owners = OwnersRecord {
        record_ids: owners_val
            .map(|o| str_vec(o, "recordIds"))
            .unwrap_or_default(),
        names: owners_val.map(|o| str_vec(o, "names")).unwrap_or_default(),
        count: owners_val
            .and_then(|o| o.get("count"))
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0),
    };
    Dossier {
        issue: val.get("issue").map(parse_issue_record).unwrap_or_default(),
        store: val.get("store").map(parse_store_record).unwrap_or_default(),
        places,
        access,
        copies,
        security_case_ids: str_vec(val, "securityCaseIds"),
        responses,
        proposals,
        declared_code: parse_declared_code(val.get("declaredCode")),
        owners,
        now: parse_dt(val.get("now")).unwrap_or_else(Utc::now),
    }
}

pub(super) fn parse_unplaced_field(val: &Value) -> UnplacedField {
    let shapes = val
        .get("shapes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    let shape = s.get("shape")?.as_str()?.to_string();
                    let share = s.get("share")?.as_f64()?;
                    Some(UnplacedValueShape { shape, share })
                })
                .collect()
        })
        .unwrap_or_default();
    UnplacedField {
        location: str_or_empty(val, "location"),
        location_kind: str_opt(val, "locationKind").unwrap_or_else(|| "Column".to_string()),
        neighbours: str_vec(val, "neighbours"),
        shapes,
        value_count: val
            .get("valueCount")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0),
        average_length: val
            .get("averageLength")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
    }
}

pub(super) fn parse_group_facts(val: &Value) -> GroupFacts {
    let cause = val
        .get("cause")
        .and_then(Value::as_str)
        .and_then(Cause::read)
        .unwrap_or(Cause::NamePattern);
    let pair = |v: &Value| -> Option<(String, String)> {
        let arr = v.as_array()?;
        Some((
            arr.first()?.as_str()?.to_string(),
            arr.get(1)?.as_str()?.to_string(),
        ))
    };
    let tag = val.get("tag").and_then(pair);
    let tag_role = val
        .get("tagRole")
        .and_then(Value::as_str)
        .and_then(|s| match s {
            "Module" => Some(TagRole::Module),
            "Stack" => Some(TagRole::Stack),
            "Component" => Some(TagRole::Component),
            _ => None,
        });
    let tags = val
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(pair).collect())
        .unwrap_or_default();
    let code = val
        .get("code")
        .filter(|v| v.is_object())
        .map(|c| GroupCode {
            repository_id: str_or_empty(c, "repositoryId"),
            repository_name: str_or_empty(c, "repositoryName"),
            paths: str_vec(c, "paths"),
            code_kind: str_or_empty(c, "codeKind"),
            reason: str_or_empty(c, "reason"),
        });
    GroupFacts {
        cause,
        check_id: str_or_empty(val, "checkId"),
        tag,
        tag_role,
        tags,
        stack_name: str_opt(val, "stackName"),
        creator: str_opt(val, "creator"),
        pattern: str_opt(val, "pattern"),
        code,
        store_kind: str_opt(val, "storeKind"),
        provider: str_opt(val, "provider"),
        managed_as_code: str_opt(val, "managedAsCode"),
        account_number: str_opt(val, "accountNumber"),
        region: str_opt(val, "region"),
    }
}

pub(super) fn parse_record_field(s: &str) -> Option<RecordField> {
    match s {
        "purpose" => Some(RecordField::Purpose),
        "retention" => Some(RecordField::Retention),
        "legalBasis" => Some(RecordField::LegalBasis),
        "dataSubjects" => Some(RecordField::People),
        _ => None,
    }
}

fn parse_record_field_status(s: &str) -> RecordFieldStatus {
    match s {
        "Drafted" => RecordFieldStatus::Drafted,
        "Confirmed" => RecordFieldStatus::Confirmed,
        "ChangeProposed" => RecordFieldStatus::ChangeProposed,
        "Written" => RecordFieldStatus::Written,
        "FilledIn" | "Observed" => RecordFieldStatus::FilledIn,
        _ => RecordFieldStatus::Empty,
    }
}

pub(super) fn parse_record_dossier(val: &Value) -> RecordDossier {
    let store_val = val.get("store").unwrap_or(&Value::Null);
    let store = parse_store_record(store_val);
    let store_description = str_opt(store_val, "description");
    let subject_countries = str_vec(store_val, "subjectCountries");
    let services = val
        .get("services")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|s| RecordService {
                    service_id: str_or_empty(s, "serviceId"),
                    name: str_or_empty(s, "name"),
                    description: str_opt(s, "description"),
                })
                .collect()
        })
        .unwrap_or_default();
    let external_hosts = val
        .get("externalHosts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|h| RecordHost {
                    host: str_or_empty(h, "host"),
                    via: str_or_empty(h, "via"),
                })
                .collect()
        })
        .unwrap_or_default();
    let ai_providers = val
        .get("aiProviders")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|p| RecordAiProvider {
                    provider: str_or_empty(p, "provider"),
                    via: str_opt(p, "via"),
                })
                .collect()
        })
        .unwrap_or_default();
    let copies = val
        .get("copies")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|c| {
                    let other_store = c
                        .get("otherStore")
                        .map(parse_other_store)
                        .unwrap_or_default();
                    let other_store_id =
                        str_opt(c, "otherStoreId").unwrap_or_else(|| other_store.id.clone());
                    RecordCopyDossier {
                        other_store_id,
                        other_store,
                        is_copy_of_this_store: c
                            .get("isCopyOfThisStore")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let telemetry_retention = val
        .get("telemetryRetention")
        .filter(|v| v.is_object())
        .map(|t| {
            let signal: &'static str = match t.get("signal").and_then(Value::as_str) {
                Some("traces") => "traces",
                Some("metrics") => "metrics",
                _ => "logs",
            };
            TelemetryStoreRetention {
                signal,
                days: t.get("days").and_then(Value::as_i64).unwrap_or(0),
                max_days: t.get("maxDays").and_then(Value::as_i64),
            }
        });
    RecordDossier {
        store,
        store_description,
        subject_countries,
        services,
        external_hosts,
        ai_providers,
        copies,
        telemetry_retention,
        declared_code: parse_declared_code(val.get("declaredCode")),
    }
}

pub(super) fn parse_impact_assessment_dossier(val: &Value) -> ImpactAssessmentDossier {
    let record_dossier = parse_record_dossier(val);
    let access = val
        .get("access")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_access_record).collect())
        .unwrap_or_default();
    let parse_issues = |key: &str| -> Vec<AssessmentIssueRecord> {
        val.get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|item| AssessmentIssueRecord {
                        id: id_str(item),
                        title: str_or_empty(item, "title"),
                        check_id: str_or_empty(item, "checkId"),
                        severity: str_or_empty(item, "severity"),
                        resolved_at: parse_dt(item.get("resolvedAt")),
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let record = val
        .get("record")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let field = entry
                        .get("field")
                        .and_then(Value::as_str)
                        .and_then(parse_record_field)?;
                    let value = match entry.get("value") {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Array(items)) => items
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", "),
                        _ => String::new(),
                    };
                    let status = entry
                        .get("status")
                        .and_then(Value::as_str)
                        .map(parse_record_field_status)
                        .unwrap_or(RecordFieldStatus::Empty);
                    Some(RecordEntry {
                        field,
                        value,
                        status,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    ImpactAssessmentDossier {
        record_dossier,
        access,
        open_issues: parse_issues("openIssues"),
        fixed_issues: parse_issues("fixedIssues"),
        record,
        now: parse_dt(val.get("now")).unwrap_or_else(Utc::now),
    }
}

pub(super) fn parse_triggers(val: Option<&Value>) -> Vec<ImpactAssessmentTriggerView> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|t| {
            let trigger = match t.get("trigger").and_then(Value::as_str)? {
                "SpecialCategory" => ImpactAssessmentTrigger::SpecialCategory,
                "LargeScale" => ImpactAssessmentTrigger::LargeScale,
                "LeavesCountries" => ImpactAssessmentTrigger::LeavesCountries,
                _ => return None,
            };
            let categories = t.get("categories").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            });
            let records = t.get("records").and_then(Value::as_i64);
            let transfers = t.get("transfers").and_then(Value::as_array).map(|a| {
                a.iter()
                    .map(|tr| {
                        let route = match tr.get("route").and_then(Value::as_str) {
                            Some("Replication") => RecordTransferRoute::Replication,
                            Some("Copy") => RecordTransferRoute::Copy,
                            _ => RecordTransferRoute::Store,
                        };
                        let to_region = str_or_empty(tr, "toRegion");
                        let to_country =
                            tr.get("toCountry")
                                .and_then(Value::as_str)
                                .and_then(|code| {
                                    cloud_region_location(Some(&to_region))
                                        .and_then(|loc| loc.country)
                                        .filter(|c| *c == code)
                                        .or_else(|| static_country_code(code))
                                });
                        RecordTransfer {
                            route,
                            from_countries: str_vec(tr, "fromCountries"),
                            to_country,
                            to_region,
                            leaves_eea: tr
                                .get("leavesEea")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            copy_store_name: str_opt(tr, "copyStoreName"),
                        }
                    })
                    .collect()
            });
            Some(ImpactAssessmentTriggerView {
                trigger,
                categories,
                records,
                transfers,
            })
        })
        .collect()
}

fn static_country_code(code: &str) -> Option<&'static str> {
    known_cloud_regions()
        .iter()
        .filter_map(|r| r.country)
        .find(|c| *c == code)
        .or(match code {
            "US" => Some("US"),
            "DE" => Some("DE"),
            "GB" => Some("GB"),
            "FR" => Some("FR"),
            "IE" => Some("IE"),
            "IN" => Some("IN"),
            "BR" => Some("BR"),
            "AU" => Some("AU"),
            "CA" => Some("CA"),
            "JP" => Some("JP"),
            "SG" => Some("SG"),
            "CH" => Some("CH"),
            _ => None,
        })
}

pub(super) fn parse_evidence_requirements(val: Option<&Value>) -> Vec<EvidenceRequirement> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .map(|req| {
            let stores = req
                .get("stores")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|s| (id_str(s), str_or_empty(s, "name")))
                        .collect()
                })
                .unwrap_or_default();
            let accepted_risks = req
                .get("acceptedRisks")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|r| {
                            let issue = r.get("issue").unwrap_or(&Value::Null);
                            let store = r.get("store").unwrap_or(&Value::Null);
                            EvidenceAcceptedRisk {
                                issue_id: id_str(issue),
                                issue_title: str_or_empty(issue, "title"),
                                accepted_reason: str_or_empty(issue, "acceptedReason"),
                                accepted_until: parse_dt(issue.get("acceptedUntil")),
                                store_name: str_or_empty(store, "name"),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let turned_off = req
                .get("turnedOff")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|t| EvidenceTurnedOff {
                            id: id_str(t),
                            resource_name: str_or_empty(t, "resourceName"),
                            resource_kind: str_or_empty(t, "resourceKind"),
                            reason: str_or_empty(t, "reason"),
                            is_whole_framework: t
                                .get("isWholeFramework")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let usize_of = |k: &str| {
                req.get(k)
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(0)
            };
            EvidenceRequirement {
                requirement: str_or_empty(req, "requirement"),
                title: str_or_empty(req, "title"),
                status: str_or_empty(req, "status"),
                stores,
                checks: usize_of("checks"),
                failing_checks: str_vec(req, "failingChecks"),
                failing_stores: usize_of("failingStores"),
                open_issues: usize_of("openIssues"),
                opened: usize_of("opened"),
                fixed: usize_of("fixed"),
                still_open: usize_of("stillOpen"),
                median_hours_to_fix: req.get("medianHoursToFix").and_then(Value::as_f64),
                accepted_risks,
                turned_off,
            }
        })
        .collect()
}

pub(super) fn parse_candidates(val: Option<&Value>) -> Vec<Candidate> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|c| {
            let kind = c
                .get("kind")
                .and_then(Value::as_str)
                .and_then(OwnerKind::parse)?;
            Some(Candidate {
                kind,
                id: str_or_empty(c, "id"),
                reference: str_or_empty(c, "ref"),
                name: str_or_empty(c, "name"),
                evidence_ids: str_vec(c, "evidenceIds"),
                can_open_store: c
                    .get("canOpenStore")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

pub(super) fn parse_owner_evidence(val: Option<&Value>) -> Vec<Evidence> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .map(|e| {
            let source = e
                .get("source")
                .and_then(Value::as_str)
                .and_then(|s| match s {
                    "CloudTag" => Some(EvidenceSource::CloudTag),
                    "ServiceOwners" => Some(EvidenceSource::ServiceOwners),
                    "CodeOwners" => Some(EvidenceSource::CodeOwners),
                    "ChangedBy" => Some(EvidenceSource::ChangedBy),
                    "AddedBy" => Some(EvidenceSource::AddedBy),
                    _ => None,
                });
            let unmatched = e
                .get("unmatched")
                .and_then(Value::as_str)
                .and_then(|s| match s {
                    "NoTeamNamed" => Some(Unmatched::NoTeamNamed),
                    "NoMemberWithEmail" => Some(Unmatched::NoMemberWithEmail),
                    "NotAPerson" => Some(Unmatched::NotAPerson),
                    "ServiceHasNoOwners" => Some(Unmatched::ServiceHasNoOwners),
                    "UnknownHandle" => Some(Unmatched::UnknownHandle),
                    _ => None,
                });
            let owners = e
                .get("owners")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|o| {
                            let kind = o
                                .get("kind")
                                .and_then(Value::as_str)
                                .and_then(OwnerKind::parse)?;
                            Some(OwnerRef {
                                kind,
                                id: str_or_empty(o, "id"),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Evidence {
                id: str_or_empty(e, "id"),
                source,
                tag_key: str_opt(e, "tagKey"),
                tag_value: str_opt(e, "tagValue"),
                service_id: str_opt(e, "serviceId"),
                service_name: str_opt(e, "serviceName"),
                is_service_telemetry: e
                    .get("isServiceTelemetry")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                repository_name: str_opt(e, "repositoryName"),
                file_path: str_opt(e, "filePath"),
                code_owners_path: str_opt(e, "codeOwnersPath"),
                code_owner: str_opt(e, "codeOwner"),
                operation: str_opt(e, "operation"),
                change_count: e.get("changeCount").and_then(Value::as_i64),
                last_changed_at: str_opt(e, "lastChangedAt"),
                owners,
                unmatched,
            }
        })
        .collect()
}

pub(super) fn parse_scrub_places(val: Option<&Value>) -> Vec<ScrubRuleWriterPlace> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .map(|p| {
            let found_by: &'static str = match p.get("foundBy").and_then(Value::as_str) {
                Some("fieldName") => "fieldName",
                _ => "value",
            };
            let signal = match p.get("signal").and_then(Value::as_str) {
                Some("trace") => ScrubRuleSignal::Trace,
                Some("metric") => ScrubRuleSignal::Metric,
                _ => ScrubRuleSignal::Log,
            };
            let shapes = p
                .get("shapes")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|s| {
                            Some(ScrubRuleWriterShape {
                                shape: s.get("shape")?.as_str()?.to_string(),
                                share: s.get("share")?.as_f64()?,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            ScrubRuleWriterPlace {
                reference: str_or_empty(p, "ref"),
                data_type_id: str_or_empty(p, "dataTypeId"),
                data_type_name: str_or_empty(p, "dataTypeName"),
                category: str_or_empty(p, "category"),
                found_by,
                signal,
                location: str_or_empty(p, "location"),
                attribute_key: str_opt(p, "attributeKey"),
                location_kind: str_or_empty(p, "locationKind"),
                neighbours: str_vec(p, "neighbours"),
                shapes,
                value_count: p
                    .get("valueCount")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(0),
                average_length: p
                    .get("averageLength")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
            }
        })
        .collect()
}

fn parse_wrong_match_signs(val: Option<&Value>) -> Vec<FindingWrongMatchSign> {
    val.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| match s {
                    "MostlyTestValues" => Some(FindingWrongMatchSign::MostlyTestValues),
                    "NamePointsElsewhere" => Some(FindingWrongMatchSign::NamePointsElsewhere),
                    "IdFieldWithLuhnNumbers" => Some(FindingWrongMatchSign::IdFieldWithLuhnNumbers),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_finding_decision(s: &str) -> DataStoreFindingDecision {
    match s {
        "Confirmed" => DataStoreFindingDecision::Confirmed,
        _ => DataStoreFindingDecision::NotSensitive,
    }
}

type VerdictFindingEntry = (
    AiFindingToJudge,
    Vec<DataStoreFindingPrecedent>,
    Vec<DataStoreFindingVerdict>,
    Vec<String>,
);

pub(super) fn parse_verdict_finding_entries(raw: &Value) -> Vec<VerdictFindingEntry> {
    let Some(arr) = raw.get("findings").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .enumerate()
        .map(|(index, entry)| {
            let f = entry.get("finding").unwrap_or(&Value::Null);
            let finding_id = Uuid::parse_str(&id_str(f)).unwrap_or_else(|_| Uuid::nil());
            let row = VerdictFindingRow {
                id: finding_id,
                data_type_id: str_or_empty(f, "dataTypeId"),
                data_type_name: str_opt(f, "dataTypeName"),
                data_category: str_opt(f, "dataCategory"),
                sensitivity: str_opt(f, "sensitivity"),
                location: str_or_empty(f, "location"),
                location_kind: str_opt(f, "locationKind"),
                confidence: str_opt(f, "confidence"),
                value_count: f.get("valueCount").and_then(Value::as_i64).unwrap_or(0),
                match_percent: f.get("matchPercent").and_then(Value::as_f64),
                match_count: f.get("matchCount").and_then(Value::as_i64).unwrap_or(0),
                distinct_values: f.get("distinctValues").and_then(Value::as_i64).unwrap_or(0),
                test_value_count: f.get("testValueCount").and_then(Value::as_i64).unwrap_or(0),
                is_free_text: f
                    .get("isFreeText")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                is_name_hinted: f
                    .get("isNameHinted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                is_found_by_name: f
                    .get("isFoundByName")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                is_ai_suggested: f
                    .get("isAiSuggested")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                is_scrubbed: f
                    .get("isScrubbed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                is_suppressed: false,
                is_confirmed: false,
                ai_verdict_input_hash: None,
            };
            let signs = parse_wrong_match_signs(entry.get("signs"));
            let name_says_instead = str_vec(entry, "nameSaysInstead");
            let mut ai_precedent = Vec::new();
            let mut stored_precedent = Vec::new();
            if let Some(precs) = entry.get("precedent").and_then(Value::as_array) {
                for (pi, p) in precs.iter().enumerate() {
                    let decision = parse_finding_decision(&str_or_empty(p, "decision"));
                    let location = str_or_empty(p, "location");
                    let is_same_name = p
                        .get("isSameName")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let reason = str_or_empty(p, "reason");
                    let store_kind = str_opt(p, "storeKind");
                    let store_environment = str_opt(p, "storeEnvironment");
                    ai_precedent.push(AiFindingPrecedent {
                        reference: get_precedent_reference(pi),
                        decision,
                        location: location.clone(),
                        is_same_name,
                        reason: reason.clone(),
                        store_kind,
                        store_environment,
                        is_same_store: p
                            .get("isSameStore")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    });
                    stored_precedent.push(DataStoreFindingPrecedent {
                        finding_id: str_or_empty(p, "findingId"),
                        data_store_id: str_or_empty(p, "dataStoreId"),
                        location,
                        decision,
                        reason,
                        decided_at: str_opt(p, "decidedAt"),
                        is_same_name,
                    });
                }
            }
            let expected = entry
                .get("expect")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .filter_map(DataStoreFindingVerdict::parse)
                        .collect()
                })
                .unwrap_or_default();
            let cites = str_vec(entry, "cites");
            let to_judge = AiFindingToJudge {
                reference: get_finding_reference(index),
                finding: row,
                signs,
                name_says_instead,
                precedent: ai_precedent,
            };
            (to_judge, stored_precedent, expected, cites)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deserialize_handles_malformed_partial_and_all_enum_variants() {
        // Basic scalar/date/ms parsers on malformed and valid inputs
        assert_eq!(
            parse_ms(Some(&json!(1700000000000_i64))),
            Some(1700000000000)
        );
        assert!(parse_ms(Some(&json!("2026-01-15T10:00:00Z"))).is_some());
        assert_eq!(parse_ms(Some(&json!("not-a-date"))), None);
        assert_eq!(parse_ms(None), None);
        assert_eq!(str_groups(None), Vec::<Vec<String>>::new());
        assert_eq!(
            str_groups(Some(&json!([["a", "b", 42], "skip"]))),
            vec![vec!["a".to_string(), "b".to_string()]]
        );

        // Unplaced field: partial + malformed shapes
        let uf = parse_unplaced_field(&json!({
            "location": "users.extra",
            "neighbours": ["id", "email"],
            "shapes": [
                { "shape": "uuid", "share": 0.9 },
                { "shape": "broken" }
            ],
            "valueCount": 120,
            "averageLength": 36.0
        }));
        assert_eq!(uf.location_kind, "Column");
        assert_eq!(uf.shapes.len(), 1);
        assert_eq!(uf.value_count, 120);

        // Group facts across Module/Stack/Component/unknown tagRole & code block
        for (role_str, expected_role) in [
            ("Module", Some(TagRole::Module)),
            ("Stack", Some(TagRole::Stack)),
            ("Component", Some(TagRole::Component)),
            ("Unknown", None),
        ] {
            let gf = parse_group_facts(&json!({
                "cause": "Tag",
                "checkId": "public-bucket",
                "tag": ["env", "prod"],
                "tagRole": role_str,
                "tags": [["team", "sec"], ["only-one"]],
                "code": {
                    "repositoryId": "r1",
                    "repositoryName": "infra",
                    "paths": ["tf/s3.tf"],
                    "codeKind": "Terraform",
                    "reason": "matched bucket"
                }
            }));
            assert_eq!(gf.tag_role, expected_role);
            assert_eq!(gf.tags.len(), 1);
            assert!(gf.code.is_some());
        }

        // RecordField + RecordFieldStatus variants
        assert_eq!(parse_record_field("purpose"), Some(RecordField::Purpose));
        assert_eq!(
            parse_record_field("retention"),
            Some(RecordField::Retention)
        );
        assert_eq!(
            parse_record_field("legalBasis"),
            Some(RecordField::LegalBasis)
        );
        assert_eq!(
            parse_record_field("dataSubjects"),
            Some(RecordField::People)
        );
        assert_eq!(parse_record_field("unknown"), None);
        assert_eq!(
            parse_record_field_status("Drafted"),
            RecordFieldStatus::Drafted
        );
        assert_eq!(
            parse_record_field_status("Confirmed"),
            RecordFieldStatus::Confirmed
        );
        assert_eq!(
            parse_record_field_status("ChangeProposed"),
            RecordFieldStatus::ChangeProposed
        );
        assert_eq!(
            parse_record_field_status("Written"),
            RecordFieldStatus::Written
        );
        assert_eq!(
            parse_record_field_status("Observed"),
            RecordFieldStatus::FilledIn
        );
        assert_eq!(parse_record_field_status("Other"), RecordFieldStatus::Empty);

        // Record dossier with services, externalHosts, aiProviders, copies, traces/metrics/logs retention
        for sig in ["traces", "metrics", "logs"] {
            let rd = parse_record_dossier(&json!({
                "store": { "_id": "s1", "name": "store-1", "description": "desc", "subjectCountries": ["DE"] },
                "services": [{ "serviceId": "svc-1", "name": "api", "description": "core" }],
                "externalHosts": [{ "host": "api.stripe.com", "via": "egress" }],
                "aiProviders": [{ "provider": "OpenAI", "via": "sdk" }],
                "copies": [{ "otherStore": { "_id": "s2", "name": "replica" }, "isCopyOfThisStore": true }],
                "telemetryRetention": { "signal": sig, "days": 30, "maxDays": 90 }
            }));
            assert_eq!(rd.services.len(), 1);
            assert_eq!(rd.external_hosts.len(), 1);
            assert_eq!(rd.ai_providers.len(), 1);
            assert_eq!(rd.copies.len(), 1);
            assert_eq!(rd.copies[0].other_store_id, "s2");
            assert_eq!(rd.telemetry_retention.as_ref().map(|t| t.signal), Some(sig));
        }

        // Impact assessment dossier with array & string & null record values
        let ia = parse_impact_assessment_dossier(&json!({
            "store": { "id": "st-1", "name": "pg" },
            "openIssues": [{ "id": "i1", "title": "Unencrypted", "checkId": "enc", "severity": "High" }],
            "fixedIssues": [{ "id": "i2", "title": "Old", "resolvedAt": "2026-01-01T00:00:00Z" }],
            "record": [
                { "field": "purpose", "value": "billing", "status": "Confirmed" },
                { "field": "dataSubjects", "value": ["customers", "employees"], "status": "FilledIn" },
                { "field": "retention", "value": 123, "status": "Unknown" },
                { "field": "ignoredField", "value": "x" }
            ],
            "now": "2026-02-01T00:00:00Z"
        }));
        assert_eq!(ia.open_issues.len(), 1);
        assert_eq!(ia.fixed_issues.len(), 1);
        assert_eq!(ia.record.len(), 3);
        assert_eq!(ia.record[1].value, "customers, employees");
        assert_eq!(ia.record[2].value, "");

        // Impact assessment triggers + routes + country codes + unknown trigger skipped
        assert!(parse_triggers(None).is_empty());
        let triggers = parse_triggers(Some(&json!([
            { "trigger": "SpecialCategory", "categories": ["Health"] },
            { "trigger": "LargeScale", "records": 500000 },
            {
                "trigger": "LeavesCountries",
                "transfers": [
                    { "route": "Replication", "fromCountries": ["DE"], "toRegion": "us-east-1", "toCountry": "US", "leavesEea": true },
                    { "route": "Copy", "fromCountries": ["FR"], "toRegion": "unknown", "toCountry": "JP", "copyStoreName": "jp-bak" },
                    { "route": "Other", "fromCountries": ["GB"], "toRegion": "eu-west-1" }
                ]
            },
            { "trigger": "UnknownTrigger" }
        ])));
        assert_eq!(triggers.len(), 3);
        assert_eq!(triggers[2].transfers.as_ref().map(Vec::len), Some(3));

        // Owner evidence all EvidenceSource + Unmatched variants
        let evidence = parse_owner_evidence(Some(&json!([
            { "id": "e1", "source": "CloudTag", "unmatched": "NoTeamNamed", "owners": [{ "kind": "Team", "id": "t1" }] },
            { "id": "e2", "source": "ServiceOwners", "unmatched": "NoMemberWithEmail" },
            { "id": "e3", "source": "CodeOwners", "unmatched": "NotAPerson" },
            { "id": "e4", "source": "ChangedBy", "unmatched": "ServiceHasNoOwners" },
            { "id": "e5", "source": "AddedBy", "unmatched": "UnknownHandle" },
            { "id": "e6", "source": "Unknown", "unmatched": "Unknown" }
        ])));
        assert_eq!(evidence.len(), 6);
        assert!(parse_owner_evidence(None).is_empty());

        // Scrub places across fieldName/value + trace/metric/log + shapes
        assert!(parse_scrub_places(None).is_empty());
        let places = parse_scrub_places(Some(&json!([
            { "ref": "p1", "foundBy": "fieldName", "signal": "trace", "shapes": [{ "shape": "email", "share": 1.0 }], "valueCount": 5, "averageLength": 14.0 },
            { "ref": "p2", "foundBy": "value", "signal": "metric" },
            { "ref": "p3", "signal": "log" }
        ])));
        assert_eq!(places.len(), 3);
        assert_eq!(places[0].signal, ScrubRuleSignal::Trace);
        assert_eq!(places[1].signal, ScrubRuleSignal::Metric);
        assert_eq!(places[2].signal, ScrubRuleSignal::Log);

        // Verdict finding entries: empty + full with signs, precedent, and expect
        assert!(parse_verdict_finding_entries(&json!({})).is_empty());
        let entries = parse_verdict_finding_entries(&json!({
            "findings": [{
                "finding": {
                    "_id": "not-a-uuid",
                    "dataTypeId": "credit-card",
                    "location": "orders.card_id",
                    "valueCount": 50,
                    "isFreeText": true,
                    "isNameHinted": true,
                    "isFoundByName": false,
                    "isAiSuggested": true,
                    "isScrubbed": false
                },
                "signs": ["MostlyTestValues", "NamePointsElsewhere", "IdFieldWithLuhnNumbers", "Unknown"],
                "nameSaysInstead": ["orderId"],
                "precedent": [
                    { "decision": "Confirmed", "location": "orders.cc", "reason": "real cards", "isSameName": true, "isSameStore": true },
                    { "decision": "NotSensitive", "location": "orders.ref", "reason": "synthetic" }
                ],
                "expect": ["Confirmed", "NotSensitive", "Bogus"],
                "cites": ["P1"]
            }]
        }));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0.signs.len(), 3);
        assert_eq!(entries[0].0.precedent.len(), 2);
        assert_eq!(entries[0].1.len(), 2);
        assert_eq!(entries[0].2.len(), 1);
    }
}

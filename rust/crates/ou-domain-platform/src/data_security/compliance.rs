//! How each framework is scored over a project's data stores, and what a resource turned off
//! (Node's `Types/DataSecurity/ComplianceFramework`, `ComplianceRequirementCatalog`,
//! `ComplianceScope` and `DataStoreResource` at `9d77202ce4e`, #9547, #9555).
//!
//! A requirement passes when no open issue of the checks mapped to it sits on a store in the
//! framework's scope, fails when one does, and is not evaluated when no store in scope was read,
//! or when none of its checks could tell anything of those that were.
//! A framework's score is the share of its evaluated requirements that pass. The scope comes from
//! the data: PCI DSS covers the stores where card numbers were found, HIPAA those with health
//! data, the security frameworks every store. Two requirements are met by Data Security itself -
//! an inventory of data and its classification - and pass once every store in scope was read.
//!
//! A resource - a Kubernetes cluster, a Docker or Podman host, a database, a cloud resource or a
//! service - can turn a framework, or one requirement of one, off for the stores whose compliance
//! it owns ([`compliance_owner`]): those stores then leave the framework's scope, or that
//! requirement's, wherever it is scored, and a requirement no store in scope covers any more
//! reads "Turned off". Pure.

use super::checks::DATA_SECURITY_CHECKS;
use crate::security_data_hooks::compliance_catalog::{
    is_compliance_framework, is_data_store_resource_kind,
};
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_database_agent::js::js_trim;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// A framework Data Security reports on (`ComplianceFrameworkInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameworkInfo {
    /// Its name, as people say it and the UI prints it.
    pub framework: &'static str,
    /// The full name, for the framework's page.
    pub full_name: &'static str,
    /// One line on which stores it applies to.
    pub scope: &'static str,
    /// Whether it applies to every store (a security framework) or only to the stores holding
    /// data it protects (a privacy or payment one).
    pub applies_to_every_store: bool,
}

/// `ALL_COMPLIANCE_FRAMEWORKS` with `COMPLIANCE_FRAMEWORK_INFO`, in their order.
pub const FRAMEWORKS: [FrameworkInfo; 9] = [
    FrameworkInfo {
        framework: "GDPR",
        full_name: "EU General Data Protection Regulation",
        scope: "Stores that hold personal data.",
        applies_to_every_store: false,
    },
    FrameworkInfo {
        framework: "CCPA",
        full_name: "California Consumer Privacy Act, as amended by the CPRA",
        scope: "Stores that hold personal information.",
        applies_to_every_store: false,
    },
    FrameworkInfo {
        framework: "HIPAA",
        full_name: "HIPAA Security Rule",
        scope: "Stores that hold health data.",
        applies_to_every_store: false,
    },
    FrameworkInfo {
        framework: "PCI DSS",
        full_name: "PCI DSS v4.0",
        scope: "Stores where card numbers were found.",
        applies_to_every_store: false,
    },
    FrameworkInfo {
        framework: "SOC 2",
        full_name: "SOC 2 Trust Services Criteria",
        scope: "Every data store.",
        applies_to_every_store: true,
    },
    FrameworkInfo {
        framework: "ISO 27001",
        full_name: "ISO/IEC 27001:2022",
        scope: "Every data store.",
        applies_to_every_store: true,
    },
    FrameworkInfo {
        framework: "NIST CSF",
        full_name: "NIST Cybersecurity Framework 2.0",
        scope: "Every data store.",
        applies_to_every_store: true,
    },
    FrameworkInfo {
        framework: "LGPD",
        full_name: "Brazil's General Data Protection Law",
        scope: "Stores that hold personal data of people in Brazil.",
        applies_to_every_store: false,
    },
    FrameworkInfo {
        framework: "DPDP",
        full_name: "India's Digital Personal Data Protection Act, 2023",
        scope: "Stores that hold personal data of people in India.",
        applies_to_every_store: false,
    },
];

/// A framework by its name.
pub fn framework_info(framework: &str) -> Option<&'static FrameworkInfo> {
    FRAMEWORKS.iter().find(|info| info.framework == framework)
}

/// A requirement a framework is scored on (`ComplianceRequirementInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequirementInfo {
    /// Its framework.
    pub framework: &'static str,
    /// The requirement, as the framework names it.
    pub requirement: &'static str,
    /// What it asks.
    pub title: &'static str,
    /// Met by running Data Security itself rather than by a check.
    pub is_met_by_inventory: bool,
}

const fn req(
    framework: &'static str,
    requirement: &'static str,
    title: &'static str,
) -> RequirementInfo {
    RequirementInfo {
        framework,
        requirement,
        title,
        is_met_by_inventory: false,
    }
}

const fn inventory(
    framework: &'static str,
    requirement: &'static str,
    title: &'static str,
) -> RequirementInfo {
    RequirementInfo {
        framework,
        requirement,
        title,
        is_met_by_inventory: true,
    }
}

/// `COMPLIANCE_REQUIREMENTS`.
pub const REQUIREMENTS: [RequirementInfo; 50] = [
    req("GDPR", "Art. 5(1)(c)", "Data minimisation"),
    req("GDPR", "Art. 5(1)(e)", "Storage limitation"),
    req(
        "GDPR",
        "Art. 25",
        "Data protection by design and by default",
    ),
    req("GDPR", "Art. 28", "Processors"),
    inventory("GDPR", "Art. 30", "Records of processing activities"),
    req("GDPR", "Art. 32", "Security of processing"),
    req("GDPR", "Arts. 44-49", "Transfers to third countries"),
    req(
        "CCPA",
        "1798.100(c)",
        "Collection limited to what is necessary",
    ),
    req("CCPA", "1798.150", "Reasonable security procedures"),
    req("HIPAA", "164.308(a)(4)", "Information access management"),
    req("HIPAA", "164.308(a)(7)", "Contingency plan"),
    req("HIPAA", "164.312(a)(1)", "Access control"),
    req("HIPAA", "164.312(a)(2)(iv)", "Encryption and decryption"),
    req("HIPAA", "164.312(b)", "Audit controls"),
    req("HIPAA", "164.312(e)(1)", "Transmission security"),
    req(
        "PCI DSS",
        "3.3.1",
        "Sensitive authentication data is not kept after authorisation",
    ),
    req("PCI DSS", "3.4.1", "Card numbers are masked when displayed"),
    req(
        "PCI DSS",
        "3.5.1",
        "Card numbers are unreadable wherever they are stored",
    ),
    req(
        "PCI DSS",
        "4.2.1",
        "Strong cryptography protects card data in transit",
    ),
    req("PCI DSS", "7.2", "Access is defined and assigned by need"),
    req("PCI DSS", "7.2.4", "Accounts and their access are reviewed"),
    req(
        "PCI DSS",
        "8.3.2",
        "Authentication factors are unreadable when stored",
    ),
    req("PCI DSS", "10.2", "Audit logs record access to card data"),
    req("SOC 2", "A1.2", "Backup and recovery"),
    req("SOC 2", "CC6.1", "Logical access security"),
    req("SOC 2", "CC6.2", "Access is removed when no longer needed"),
    req("SOC 2", "CC6.7", "Transmission of information"),
    req("SOC 2", "CC7.2", "Monitoring of system components"),
    req(
        "ISO 27001",
        "A.5.9",
        "Inventory of information and other associated assets",
    ),
    inventory("ISO 27001", "A.5.12", "Classification of information"),
    req("ISO 27001", "A.5.15", "Access control"),
    req("ISO 27001", "A.5.18", "Access rights"),
    req("ISO 27001", "A.5.34", "Privacy and protection of PII"),
    req("ISO 27001", "A.8.11", "Data masking"),
    req("ISO 27001", "A.8.12", "Data leakage prevention"),
    req("ISO 27001", "A.8.13", "Information backup"),
    req("ISO 27001", "A.8.15", "Logging"),
    req("ISO 27001", "A.8.24", "Use of cryptography"),
    req(
        "NIST CSF",
        "ID.AM-07",
        "Inventories of data and metadata are maintained",
    ),
    req("NIST CSF", "PR.AA-05", "Access permissions are managed"),
    req("NIST CSF", "PR.DS-01", "Data at rest is protected"),
    req("NIST CSF", "PR.DS-02", "Data in transit is protected"),
    req(
        "NIST CSF",
        "PR.DS-11",
        "Backups of data are kept and tested",
    ),
    req("NIST CSF", "DE.CM-09", "Data and its use are monitored"),
    req("LGPD", "Art. 6", "Necessity and purpose limitation"),
    req("LGPD", "Art. 33", "International transfer of data"),
    req("LGPD", "Art. 46", "Security measures"),
    req("DPDP", "Sec. 8(5)", "Reasonable security safeguards"),
    req("DPDP", "Sec. 8(7)", "Erasure when the purpose is served"),
    req("DPDP", "Sec. 16", "Transfer outside India"),
];

/// `getRequirementsOf`: a framework's requirements, in the catalog's order.
pub fn requirements_of(framework: &str) -> impl Iterator<Item = &'static RequirementInfo> + '_ {
    REQUIREMENTS
        .iter()
        .filter(move |info| info.framework == framework)
}

/// `getChecksForRequirement`: the ids of the checks that are evidence for a requirement, in the
/// check catalog's order.
pub fn checks_for_requirement(framework: &str, requirement: &str) -> Vec<&'static str> {
    DATA_SECURITY_CHECKS
        .iter()
        .filter(|check| {
            check
                .requirements
                .iter()
                .any(|(of, named)| *of == framework && *named == requirement)
        })
        .map(|check| check.id)
        .collect()
}

/// A store, as scoring reads it (`ComplianceStoreInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreInput {
    /// Its id.
    pub id: String,
    /// The data types found in it.
    pub data_type_ids: Vec<String>,
    /// The countries whose people's data it holds (from country-bound types).
    pub subject_countries: Vec<String>,
    /// Whether its content was scanned or its configuration read.
    pub is_evaluated: bool,
    /// Whether it is known when a service last used it, which one check judges it by.
    pub is_last_use_known: bool,
}

/// The check that can tell nothing of a store until it is known when a service last used it.
const LAST_USE_CHECK: &str = "stale-sensitive-data";

/// `isStoreInFrameworkScope`: every store for a security framework; for the others, a store
/// holding a data type that framework protects - or, for a country's own law, data of people in
/// that country.
pub fn is_store_in_framework_scope(framework: &str, store: &StoreInput) -> bool {
    if framework_info(framework).is_some_and(|info| info.applies_to_every_store) {
        return true;
    }
    match framework {
        "LGPD" => store
            .subject_countries
            .iter()
            .any(|country| country == "BR"),
        "DPDP" => store
            .subject_countries
            .iter()
            .any(|country| country == "IN"),
        _ => store.data_type_ids.iter().any(|id| {
            built_in_data_type(id).is_some_and(|info| info.frameworks.contains(&framework))
        }),
    }
}

/// How a requirement stands (`ComplianceRequirementStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RequirementStatus {
    /// No open issue fails it.
    Passing,
    /// An open issue fails it.
    Failing,
    /// No store in scope was read, or no check could tell anything of one.
    #[serde(rename = "Not evaluated")]
    NotEvaluated,
    /// Every store in scope is on a resource that turned the requirement off: left out of the
    /// score, as a requirement not evaluated is.
    #[serde(rename = "Turned off")]
    TurnedOff,
}

/// An open issue, as scoring reads it (`ComplianceIssueInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueInput {
    /// Its store.
    pub store_id: String,
    /// Its check.
    pub check_id: String,
}

/// One requirement, scored (`ComplianceRequirementResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequirementResult {
    /// The requirement.
    pub requirement: String,
    /// What it asks.
    pub title: String,
    /// How it stands.
    pub status: RequirementStatus,
    /// The checks that are evidence for it.
    pub check_ids: Vec<String>,
    /// The open issues that fail it.
    pub failing_issue_count: usize,
}

/// One framework, scored (`ComplianceFrameworkResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameworkResult {
    /// The framework.
    pub framework: String,
    /// 0 to 100, or none when nothing could be evaluated.
    pub score: Option<i64>,
    /// The stores in its scope.
    pub stores_in_scope: usize,
    /// The stores it covers by their data, left out because the resource they are on turned it
    /// off.
    pub stores_turned_off: usize,
    /// Its requirements, in the catalog's order.
    pub requirements: Vec<RequirementResult>,
}

/// What the resources a project's stores are on turned off, as one framework's scoring reads it
/// (`ComplianceScopeExclusions`): the stores it leaves out altogether, and for each of its
/// requirements the stores that requirement leaves out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeExclusions {
    /// The stores the framework leaves out.
    pub store_ids: HashSet<String>,
    /// Requirement (as the catalog names it) -> the stores it leaves out.
    pub requirement_store_ids: HashMap<String, HashSet<String>>,
}

/// `Math.round` of a share, as a whole percentage.
fn percent(part: usize, whole: usize) -> i64 {
    // Math.round: half up.
    ((part as f64 / whole as f64) * 100.0 + 0.5).floor() as i64
}

/// `scoreComplianceFramework`.
pub fn score_framework(
    framework: &str,
    stores: &[StoreInput],
    open_issues: &[IssueInput],
    exclusions: &ScopeExclusions,
) -> FrameworkResult {
    let by_data: Vec<&StoreInput> = stores
        .iter()
        .filter(|store| is_store_in_framework_scope(framework, store))
        .collect();
    let in_scope: Vec<&StoreInput> = by_data
        .iter()
        .copied()
        .filter(|store| !exclusions.store_ids.contains(&store.id))
        .collect();
    let requirements: Vec<RequirementResult> = requirements_of(framework)
        .map(|info| {
            let check_ids = checks_for_requirement(framework, info.requirement);
            let result = |status, failing_issue_count| RequirementResult {
                requirement: info.requirement.to_string(),
                title: info.title.to_string(),
                status,
                check_ids: check_ids.iter().map(|id| (*id).to_string()).collect(),
                failing_issue_count,
            };
            // The stores this requirement covers: in scope, and not turned off there.
            let covered: Vec<&StoreInput> =
                match exclusions.requirement_store_ids.get(info.requirement) {
                    Some(turned_off_on) => in_scope
                        .iter()
                        .copied()
                        .filter(|store| !turned_off_on.contains(&store.id))
                        .collect(),
                    None => in_scope.clone(),
                };
            if !in_scope.is_empty() && covered.is_empty() {
                return result(RequirementStatus::TurnedOff, 0);
            }
            if !covered.iter().any(|store| store.is_evaluated) {
                return result(RequirementStatus::NotEvaluated, 0);
            }
            if info.is_met_by_inventory {
                let status = if covered.iter().all(|store| store.is_evaluated) {
                    RequirementStatus::Passing
                } else {
                    RequirementStatus::Failing
                };
                return result(status, 0);
            }
            let covered_ids: HashSet<&str> =
                covered.iter().map(|store| store.id.as_str()).collect();
            let failing = open_issues
                .iter()
                .filter(|issue| {
                    covered_ids.contains(issue.store_id.as_str())
                        && check_ids.contains(&issue.check_id.as_str())
                })
                .count();
            let is_told = check_ids.iter().any(|id| {
                *id != LAST_USE_CHECK
                    || covered
                        .iter()
                        .any(|store| store.is_evaluated && store.is_last_use_known)
            });
            let status = if failing > 0 {
                RequirementStatus::Failing
            } else if is_told {
                RequirementStatus::Passing
            } else {
                RequirementStatus::NotEvaluated
            };
            result(status, failing)
        })
        .collect();
    let scored: Vec<&RequirementResult> = requirements
        .iter()
        .filter(|result| {
            matches!(
                result.status,
                RequirementStatus::Passing | RequirementStatus::Failing
            )
        })
        .collect();
    let passing = scored
        .iter()
        .filter(|result| result.status == RequirementStatus::Passing)
        .count();
    FrameworkResult {
        framework: framework.to_string(),
        score: (!scored.is_empty()).then(|| percent(passing, scored.len())),
        stores_in_scope: in_scope.len(),
        stores_turned_off: by_data.len() - in_scope.len(),
        requirements,
    }
}

/// A resource a store belongs to (`DataStoreResourceRef`): its kind (`DataStoreResourceKind`)
/// and its id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResourceRef {
    /// `KubernetesCluster`, `DockerHost`, `PodmanHost`, `DatabaseServer`, `CloudResource` or
    /// `Service`.
    pub kind: String,
    /// Its id.
    pub id: String,
}

impl ResourceRef {
    /// A resource of `kind`.
    pub fn new(kind: &str, id: &str) -> Self {
        Self {
            kind: kind.to_string(),
            id: id.to_string(),
        }
    }

    /// `getDataStoreResourceKey`: one key per resource, whatever its id's case.
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind, js_trim(&self.id).to_lowercase())
    }
}

/// The resource kinds (`DataStoreResourceKind`).
pub mod resource_kind {
    /// A Kubernetes cluster.
    pub const KUBERNETES_CLUSTER: &str = "KubernetesCluster";
    /// A Docker host.
    pub const DOCKER_HOST: &str = "DockerHost";
    /// A Podman host.
    pub const PODMAN_HOST: &str = "PodmanHost";
    /// A database the Database product monitors.
    pub const DATABASE_SERVER: &str = "DatabaseServer";
    /// A cloud resource.
    pub const CLOUD_RESOURCE: &str = "CloudResource";
    /// A service, for its telemetry.
    pub const SERVICE: &str = "Service";
}

/// `isSameDataStoreResource`.
pub fn is_same_resource(a: Option<&ResourceRef>, b: Option<&ResourceRef>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.key() == b.key())
}

/// Where a monitored database runs, as the Database product records it
/// (`DatabaseServerPlacementInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatabasePlacement {
    /// Its Kubernetes cluster.
    pub kubernetes_cluster_id: Option<String>,
    /// Its Docker host.
    pub docker_host_id: Option<String>,
    /// Its Podman host.
    pub podman_host_id: Option<String>,
}

/// What a store says about where it came from (`DataStorePlacementInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorePlacement {
    /// The cloud resource it is.
    pub cloud_resource_id: Option<String>,
    /// The service whose telemetry it is.
    pub service_id: Option<String>,
    /// The monitored database it is.
    pub database_server_id: Option<String>,
    /// That database's own placement.
    pub database_server: Option<DatabasePlacement>,
}

fn read_id(value: Option<&String>) -> &str {
    value.map_or("", |value| js_trim(value))
}

/// `getDatabasePlatform`: the platform a database runs on - its cluster, else its Docker or
/// Podman host.
pub fn database_platform(placement: Option<&DatabasePlacement>) -> Option<ResourceRef> {
    let placement = placement?;
    [
        (
            resource_kind::KUBERNETES_CLUSTER,
            &placement.kubernetes_cluster_id,
        ),
        (resource_kind::DOCKER_HOST, &placement.docker_host_id),
        (resource_kind::PODMAN_HOST, &placement.podman_host_id),
    ]
    .into_iter()
    .find_map(|(kind, id)| {
        let id = read_id(id.as_ref());
        (!id.is_empty()).then(|| ResourceRef::new(kind, id))
    })
}

/// `getDataStoreResources`: every resource whose pages show the store, the most specific first
/// - a cloud resource, a service, or a database and the platform it runs on.
pub fn store_resources(store: &StorePlacement) -> Vec<ResourceRef> {
    let cloud_resource_id = read_id(store.cloud_resource_id.as_ref());
    if !cloud_resource_id.is_empty() {
        return vec![ResourceRef::new(
            resource_kind::CLOUD_RESOURCE,
            cloud_resource_id,
        )];
    }
    let service_id = read_id(store.service_id.as_ref());
    if !service_id.is_empty() {
        return vec![ResourceRef::new(resource_kind::SERVICE, service_id)];
    }
    let database_server_id = read_id(store.database_server_id.as_ref());
    if database_server_id.is_empty() {
        return Vec::new();
    }
    let mut resources = vec![ResourceRef::new(
        resource_kind::DATABASE_SERVER,
        database_server_id,
    )];
    resources.extend(database_platform(store.database_server.as_ref()));
    resources
}

/// `getDataStoreComplianceOwner`: the one resource a store's compliance is scoped on - the
/// platform its database runs on, else the store's own resource; none for a store no resource
/// holds.
pub fn compliance_owner(store: &StorePlacement) -> Option<ResourceRef> {
    store_resources(store).pop()
}

/// A resource's setting of one framework, or of one requirement of one (`ComplianceScopeSetting`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeSetting {
    /// The resource.
    pub resource: ResourceRef,
    /// The framework.
    pub framework: String,
    /// A requirement of the framework, or empty for the framework itself.
    pub requirement: String,
    /// Whether it is on.
    pub is_enabled: bool,
}

impl ScopeSetting {
    /// `getSettingRequirement`: the requirement it names, or `""` for its whole framework.
    pub fn requirement(&self) -> &str {
        js_trim(&self.requirement)
    }

    /// `getComplianceSettingKey`: one per resource, framework and requirement.
    pub fn key(&self) -> String {
        [
            self.resource.key().as_str(),
            self.framework.as_str(),
            self.requirement(),
        ]
        .join("|")
    }
}

/// A store as scoping reads it (`ComplianceScopeStore`): its id, and the resource its compliance
/// is set on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeStore {
    /// Its id.
    pub id: String,
    /// Its compliance owner.
    pub owner: Option<ResourceRef>,
}

/// `getEffectiveSettings`: one setting per resource, framework and requirement - the last one
/// given wins, at the place the first held, as the server reads its rows oldest first.
pub fn effective_settings(settings: &[ScopeSetting]) -> Vec<&ScopeSetting> {
    let mut order: Vec<String> = Vec::new();
    let mut by_key: HashMap<String, &ScopeSetting> = HashMap::new();
    for setting in settings {
        let key = setting.key();
        if by_key.insert(key.clone(), setting).is_none() {
            order.push(key);
        }
    }
    order
        .iter()
        .filter_map(|key| by_key.get(key).copied())
        .collect()
}

/// `getComplianceScopeExclusions`: the stores and requirements one framework leaves out - those
/// whose owner turned it off, or turned one of its requirements off.
pub fn scope_exclusions(
    framework: &str,
    stores: &[ScopeStore],
    settings: &[ScopeSetting],
) -> ScopeExclusions {
    let mut stores_by_owner: HashMap<String, Vec<&str>> = HashMap::new();
    for store in stores {
        if let Some(owner) = &store.owner {
            stores_by_owner
                .entry(owner.key())
                .or_default()
                .push(store.id.as_str());
        }
    }
    let mut exclusions = ScopeExclusions::default();
    for setting in effective_settings(settings) {
        if setting.is_enabled || setting.framework != framework {
            continue;
        }
        let Some(owned) = stores_by_owner.get(&setting.resource.key()) else {
            continue;
        };
        let requirement = setting.requirement();
        let left_out = if requirement.is_empty() {
            &mut exclusions.store_ids
        } else {
            exclusions
                .requirement_store_ids
                .entry(requirement.to_string())
                .or_default()
        };
        left_out.extend(owned.iter().map(|id| (*id).to_string()));
    }
    exclusions
}

/// What one resource turned off of one framework, as its Compliance page draws it
/// (`ResourceFrameworkScope`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceFrameworkScope {
    /// The framework itself.
    pub is_turned_off: bool,
    /// The requirements it turned off.
    pub turned_off_requirements: Vec<String>,
}

/// `getResourceFrameworkScope`.
pub fn resource_framework_scope(
    resource: &ResourceRef,
    framework: &str,
    settings: &[ScopeSetting],
) -> ResourceFrameworkScope {
    let key = resource.key();
    let mut scope = ResourceFrameworkScope::default();
    for setting in effective_settings(settings) {
        if setting.is_enabled || setting.framework != framework || setting.resource.key() != key {
            continue;
        }
        let requirement = setting.requirement();
        if requirement.is_empty() {
            scope.is_turned_off = true;
        } else {
            scope.turned_off_requirements.push(requirement.to_string());
        }
    }
    scope
}

/// `readComplianceScopeSetting`: a stored setting row read defensively - a resource of a kind
/// this version knows, with an id, a data framework it knows, and whether it is on. Anything else
/// is none and changes nothing.
pub fn read_scope_setting(
    resource_type: &str,
    resource_id: &str,
    framework: &str,
    requirement: Option<&str>,
    is_enabled: Option<bool>,
) -> Option<ScopeSetting> {
    let resource_id = js_trim(resource_id);
    if !is_data_store_resource_kind(resource_type)
        || resource_id.is_empty()
        || !is_compliance_framework(framework)
    {
        return None;
    }
    Some(ScopeSetting {
        resource: ResourceRef::new(resource_type, resource_id),
        framework: framework.to_string(),
        requirement: requirement
            .map(|text| js_trim(text).to_string())
            .unwrap_or_default(),
        is_enabled: is_enabled != Some(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_of(id: &str, data_type_ids: &[&str]) -> StoreInput {
        StoreInput {
            id: id.to_string(),
            data_type_ids: data_type_ids.iter().map(|id| (*id).to_string()).collect(),
            subject_countries: Vec::new(),
            is_evaluated: true,
            is_last_use_known: true,
        }
    }

    fn issue(store_id: &str, check_id: &str) -> IssueInput {
        IssueInput {
            store_id: store_id.to_string(),
            check_id: check_id.to_string(),
        }
    }

    fn status_of(result: &FrameworkResult, requirement: &str) -> Option<RequirementStatus> {
        result
            .requirements
            .iter()
            .find(|each| each.requirement == requirement)
            .map(|each| each.status)
    }

    fn none() -> ScopeExclusions {
        ScopeExclusions::default()
    }

    #[test]
    fn the_catalog_lists_every_requirement_a_check_or_the_inventory_meets() {
        let pairs: Vec<(&str, &str)> = REQUIREMENTS
            .iter()
            .map(|info| (info.framework, info.requirement))
            .collect();
        for check in DATA_SECURITY_CHECKS {
            for (framework, requirement) in check.requirements {
                assert!(
                    pairs.contains(&(*framework, *requirement)),
                    "{} {framework} {requirement}",
                    check.id
                );
            }
        }
        for info in &REQUIREMENTS {
            assert!(
                info.is_met_by_inventory
                    || !checks_for_requirement(info.framework, info.requirement).is_empty(),
                "{} {}",
                info.framework,
                info.requirement
            );
            assert!(!info.title.trim().is_empty());
        }
        let unique: HashSet<(&str, &str)> = pairs.iter().copied().collect();
        assert_eq!(unique.len(), pairs.len());
        for framework in FRAMEWORKS {
            assert!(requirements_of(framework.framework).count() > 0);
        }
        assert_eq!(
            checks_for_requirement("PCI DSS", "3.3.1"),
            vec!["card-security-codes-stored"]
        );
        assert!(checks_for_requirement("GDPR", "Art. 99").is_empty());
    }

    #[test]
    fn a_store_is_in_a_framework_s_scope_by_its_data_or_its_people() {
        assert_eq!(
            FRAMEWORKS
                .iter()
                .filter(|info| info.applies_to_every_store)
                .map(|info| info.framework)
                .collect::<Vec<_>>(),
            vec!["SOC 2", "ISO 27001", "NIST CSF"]
        );
        let cards = store_of("cards", &["credit-card-number"]);
        let emails = store_of("emails", &["email-address"]);
        let health = store_of("health", &["uk-nhs-number"]);
        let secrets = store_of("secrets", &["github-token"]);
        assert!(is_store_in_framework_scope("PCI DSS", &cards));
        assert!(!is_store_in_framework_scope("PCI DSS", &emails));
        assert!(is_store_in_framework_scope("GDPR", &emails));
        assert!(is_store_in_framework_scope("CCPA", &cards));
        assert!(is_store_in_framework_scope("HIPAA", &health));
        assert!(!is_store_in_framework_scope("HIPAA", &emails));
        assert!(!is_store_in_framework_scope("GDPR", &secrets));
        assert!(is_store_in_framework_scope("SOC 2", &secrets));
        assert!(!is_store_in_framework_scope(
            "GDPR",
            &store_of("x", &["custom:a"])
        ));
        let people = |countries: &[&str]| StoreInput {
            subject_countries: countries.iter().map(|c| (*c).to_string()).collect(),
            ..store_of("p", &["email-address"])
        };
        assert!(is_store_in_framework_scope("LGPD", &people(&["BR"])));
        assert!(is_store_in_framework_scope("DPDP", &people(&["IN", "GB"])));
        assert!(!is_store_in_framework_scope("LGPD", &people(&["IN"])));
        assert!(!is_store_in_framework_scope("DPDP", &people(&[])));
    }

    #[test]
    fn a_framework_scores_the_share_of_its_evaluated_requirements_that_pass() {
        // No store in scope: nothing evaluated, nothing scored.
        let result = score_framework(
            "PCI DSS",
            &[store_of("emails", &["email-address"])],
            &[issue("emails", "public-read")],
            &none(),
        );
        assert_eq!((result.score, result.stores_in_scope), (None, 0));
        assert!(result
            .requirements
            .iter()
            .all(|each| each.status == RequirementStatus::NotEvaluated
                && each.failing_issue_count == 0));
        // A store in scope never read.
        let unread = StoreInput {
            is_evaluated: false,
            ..store_of("emails", &["email-address"])
        };
        let result = score_framework("GDPR", &[unread], &[], &none());
        assert_eq!((result.score, result.stores_in_scope), (None, 1));
        assert_eq!(
            status_of(&result, "Art. 32"),
            Some(RequirementStatus::NotEvaluated)
        );
        // Nothing fails.
        let result = score_framework(
            "GDPR",
            &[store_of("emails", &["email-address"])],
            &[],
            &none(),
        );
        assert_eq!(result.score, Some(100));
        assert_eq!(result.requirements.len(), requirements_of("GDPR").count());
        // Open issues on a store in scope fail what their checks cite.
        let result = score_framework(
            "GDPR",
            &[
                store_of("emails", &["email-address"]),
                store_of("secrets", &["github-token"]),
            ],
            &[
                issue("emails", "public-read"),
                issue("emails", "not-encrypted-at-rest"),
                issue("secrets", "residency-violation"),
            ],
            &none(),
        );
        let article32 = result
            .requirements
            .iter()
            .find(|each| each.requirement == "Art. 32");
        assert_eq!(result.stores_in_scope, 1);
        assert_eq!(
            article32.map(|each| each.status),
            Some(RequirementStatus::Failing)
        );
        assert_eq!(article32.map(|each| each.failing_issue_count), Some(2));
        assert!(article32.is_some_and(|each| {
            each.check_ids.contains(&"public-read".to_string())
                && each
                    .check_ids
                    .contains(&"not-encrypted-at-rest".to_string())
        }));
        assert_eq!(
            status_of(&result, "Arts. 44-49"),
            Some(RequirementStatus::Passing)
        );
        let evaluated = requirements_of("GDPR").count();
        assert_eq!(result.score, Some(percent(evaluated - 1, evaluated)));
        assert_eq!(result.score, Some(86));
    }

    #[test]
    fn a_requirement_no_check_could_tell_anything_of_is_not_evaluated() {
        let idle = |id: &str| StoreInput {
            is_last_use_known: false,
            ..store_of(id, &["email-address"])
        };
        let storage_limitation = |stores: &[StoreInput], issues: &[IssueInput]| {
            let result = score_framework("GDPR", stores, issues, &none());
            (status_of(&result, "Art. 5(1)(e)"), result)
        };
        // Its only check needs to know when the store was last used: it is left out of the score.
        // Another requirement has checks that could look.
        let (status, result) = storage_limitation(&[idle("a")], &[]);
        assert_eq!(status, Some(RequirementStatus::NotEvaluated));
        assert_eq!(
            status_of(&result, "Art. 5(1)(c)"),
            Some(RequirementStatus::Passing)
        );
        assert_eq!(result.score, Some(100));
        let (_, result) = storage_limitation(&[idle("a")], &[issue("a", "public-read")]);
        let evaluated = requirements_of("GDPR").count() - 1;
        assert_eq!(result.score, Some(percent(evaluated - 1, evaluated)));
        // One store of which it is known is enough, when that one was read.
        let used = store_of("b", &["phone-number"]);
        let (status, _) = storage_limitation(&[idle("a"), used.clone()], &[]);
        assert_eq!(status, Some(RequirementStatus::Passing));
        let unread = StoreInput {
            is_evaluated: false,
            ..used
        };
        let (status, _) = storage_limitation(&[idle("a"), unread], &[]);
        assert_eq!(status, Some(RequirementStatus::NotEvaluated));
        // An issue found while it was known stays, and fails it.
        let (status, _) = storage_limitation(&[idle("a")], &[issue("a", LAST_USE_CHECK)]);
        assert_eq!(status, Some(RequirementStatus::Failing));
    }

    #[test]
    fn the_inventory_s_requirements_need_every_store_in_scope_read() {
        let a = store_of("a", &["email-address"]);
        let b = store_of("b", &["phone-number"]);
        let b_unread = StoreInput {
            is_evaluated: false,
            ..b.clone()
        };
        let all_read = score_framework("GDPR", &[a.clone(), b], &[], &none());
        let one_unread = score_framework("GDPR", &[a, b_unread], &[], &none());
        assert_eq!(
            status_of(&all_read, "Art. 30"),
            Some(RequirementStatus::Passing)
        );
        assert_eq!(
            status_of(&one_unread, "Art. 30"),
            Some(RequirementStatus::Failing)
        );
        assert_eq!(
            status_of(&one_unread, "Art. 32"),
            Some(RequirementStatus::Passing)
        );
    }

    #[test]
    fn lgpd_and_dpdp_score_the_stores_of_their_people() {
        let stores = [
            StoreInput {
                subject_countries: vec!["BR".to_string()],
                ..store_of("brazil", &["br-cpf", "email-address"])
            },
            StoreInput {
                subject_countries: vec!["IN".to_string()],
                ..store_of("india", &["in-aadhaar"])
            },
        ];
        let issues = [issue("india", "residency-violation")];
        let lgpd = score_framework("LGPD", &stores, &issues, &none());
        let dpdp = score_framework("DPDP", &stores, &issues, &none());
        assert_eq!((lgpd.stores_in_scope, lgpd.score), (1, Some(100)));
        assert_eq!(
            status_of(&lgpd, "Art. 33"),
            Some(RequirementStatus::Passing)
        );
        assert_eq!((dpdp.stores_in_scope, dpdp.score), (1, Some(67)));
        assert_eq!(
            status_of(&dpdp, "Sec. 16"),
            Some(RequirementStatus::Failing)
        );
        let soc2 = score_framework(
            "SOC 2",
            &[
                store_of("public-site", &[]),
                store_of("logs", &["email-address"]),
            ],
            &[issue("public-site", "no-backups")],
            &none(),
        );
        assert_eq!(soc2.stores_in_scope, 2);
        assert_eq!(status_of(&soc2, "A1.2"), Some(RequirementStatus::Failing));
    }

    const CLUSTER: &str = "11111111-1111-4111-8111-111111111111";
    const SERVICE: &str = "66666666-6666-4666-8666-666666666666";
    const BUCKET: &str = "55555555-5555-4555-8555-555555555555";

    fn stores() -> Vec<ScopeStore> {
        let cluster = ResourceRef::new(resource_kind::KUBERNETES_CLUSTER, CLUSTER);
        let service = ResourceRef::new(resource_kind::SERVICE, SERVICE);
        [
            ("orders-db", Some(cluster.clone())),
            ("cache", Some(cluster)),
            ("checkout-logs", Some(service)),
            ("shadow-db", None),
        ]
        .into_iter()
        .map(|(id, owner)| ScopeStore {
            id: id.to_string(),
            owner,
        })
        .collect()
    }

    fn setting(
        kind: &str,
        id: &str,
        framework: &str,
        requirement: &str,
        is_enabled: bool,
    ) -> ScopeSetting {
        ScopeSetting {
            resource: ResourceRef::new(kind, id),
            framework: framework.to_string(),
            requirement: requirement.to_string(),
            is_enabled,
        }
    }

    fn sorted(ids: Option<&HashSet<String>>) -> Vec<String> {
        let mut ids: Vec<String> = ids.into_iter().flatten().cloned().collect();
        ids.sort();
        ids
    }

    #[test]
    fn a_resource_turns_a_framework_or_a_requirement_off_for_its_own_stores() {
        let cluster = resource_kind::KUBERNETES_CLUSTER;
        let off = |framework, requirement| setting(cluster, CLUSTER, framework, requirement, false);
        let exclusions = scope_exclusions("PCI DSS", &stores(), &[off("PCI DSS", "")]);
        assert_eq!(
            sorted(Some(&exclusions.store_ids)),
            vec!["cache", "orders-db"]
        );
        assert!(exclusions.requirement_store_ids.is_empty());
        // Another framework is untouched.
        assert!(scope_exclusions("SOC 2", &stores(), &[off("PCI DSS", "")])
            .store_ids
            .is_empty());
        // A requirement leaves the resource's stores out of that requirement alone; two add up.
        let service_off = setting(resource_kind::SERVICE, SERVICE, "SOC 2", "A1.2", false);
        let exclusions = scope_exclusions("SOC 2", &stores(), std::slice::from_ref(&service_off));
        assert!(exclusions.store_ids.is_empty());
        assert_eq!(
            sorted(exclusions.requirement_store_ids.get("A1.2")),
            vec!["checkout-logs"]
        );
        let exclusions = scope_exclusions("SOC 2", &stores(), &[service_off, off("SOC 2", "A1.2")]);
        assert_eq!(
            sorted(exclusions.requirement_store_ids.get("A1.2")),
            vec!["cache", "checkout-logs", "orders-db"]
        );
        // On, or off then on again: nothing left out.
        let on = setting(cluster, CLUSTER, "PCI DSS", "", true);
        assert!(
            scope_exclusions("PCI DSS", &stores(), std::slice::from_ref(&on))
                .store_ids
                .is_empty()
        );
        assert!(
            scope_exclusions("PCI DSS", &stores(), &[off("PCI DSS", ""), on])
                .store_ids
                .is_empty()
        );
        // A resource with no stores changes nothing; a resource is matched whatever its id's case,
        // and the same id under another kind is another resource.
        let bucket = setting(resource_kind::CLOUD_RESOURCE, BUCKET, "GDPR", "", false);
        assert!(scope_exclusions("GDPR", &stores(), &[bucket])
            .store_ids
            .is_empty());
        let exclusions = scope_exclusions(
            "GDPR",
            &stores(),
            &[
                setting(cluster, &CLUSTER.to_uppercase(), "GDPR", "", false),
                setting(resource_kind::DOCKER_HOST, SERVICE, "GDPR", "", false),
            ],
        );
        assert_eq!(
            sorted(Some(&exclusions.store_ids)),
            vec!["cache", "orders-db"]
        );
    }

    #[test]
    fn a_requirement_no_store_in_scope_covers_reads_turned_off() {
        let stores = [store_of("a", &[]), store_of("b", &[])];
        let mut exclusions = ScopeExclusions::default();
        exclusions.requirement_store_ids.insert(
            "A1.2".to_string(),
            ["a", "b"].iter().map(|id| (*id).to_string()).collect(),
        );
        let result = score_framework("SOC 2", &stores, &[issue("a", "no-backups")], &exclusions);
        assert_eq!(
            status_of(&result, "A1.2"),
            Some(RequirementStatus::TurnedOff)
        );
        assert_eq!(result.score, Some(100));
        exclusions.store_ids.insert("a".to_string());
        let result = score_framework("SOC 2", &stores, &[], &exclusions);
        assert_eq!((result.stores_in_scope, result.stores_turned_off), (1, 1));
    }

    #[test]
    fn a_resource_s_page_reads_what_it_turned_off_the_last_word_standing() {
        let cluster = ResourceRef::new(resource_kind::KUBERNETES_CLUSTER, CLUSTER);
        let settings = [
            setting(&cluster.kind, CLUSTER, "SOC 2", "A1.2", false),
            setting(&cluster.kind, CLUSTER, "SOC 2", "", false),
            setting(&cluster.kind, CLUSTER, "SOC 2", "CC6.1", false),
            setting(&cluster.kind, CLUSTER, "SOC 2", " A1.2 ", true),
            setting(resource_kind::SERVICE, SERVICE, "SOC 2", "CC7.2", false),
        ];
        assert_eq!(
            resource_framework_scope(&cluster, "SOC 2", &settings),
            ResourceFrameworkScope {
                is_turned_off: true,
                turned_off_requirements: vec!["CC6.1".to_string()],
            }
        );
        assert_eq!(effective_settings(&settings).len(), 4);
        assert_eq!(
            settings[0].key(),
            format!("KubernetesCluster:{CLUSTER}|SOC 2|A1.2")
        );
    }

    #[test]
    fn a_stored_setting_is_read_only_when_it_names_what_this_version_knows() {
        assert_eq!(
            read_scope_setting(
                "Service",
                &format!(" {SERVICE} "),
                "GDPR",
                Some(" Art. 32 "),
                None
            ),
            Some(setting(
                resource_kind::SERVICE,
                SERVICE,
                "GDPR",
                "Art. 32",
                true
            ))
        );
        assert_eq!(
            read_scope_setting("Service", SERVICE, "GDPR", None, Some(false)),
            Some(setting(resource_kind::SERVICE, SERVICE, "GDPR", "", false))
        );
        assert_eq!(
            read_scope_setting("Host", SERVICE, "GDPR", None, None),
            None
        );
        assert_eq!(read_scope_setting("Service", " ", "GDPR", None, None), None);
        assert_eq!(
            read_scope_setting("Service", SERVICE, "PSS Baseline", None, None),
            None
        );
    }

    #[test]
    fn a_store_s_compliance_is_owned_by_where_its_database_runs_else_by_its_own_resource() {
        let id = |value: &str| Some(value.to_string());
        let on_cluster = StorePlacement {
            database_server_id: id("db"),
            database_server: Some(DatabasePlacement {
                kubernetes_cluster_id: id("k8s"),
                docker_host_id: id("docker"),
                podman_host_id: None,
            }),
            ..StorePlacement::default()
        };
        assert_eq!(
            store_resources(&on_cluster),
            vec![
                ResourceRef::new(resource_kind::DATABASE_SERVER, "db"),
                ResourceRef::new(resource_kind::KUBERNETES_CLUSTER, "k8s"),
            ]
        );
        assert_eq!(
            compliance_owner(&on_cluster),
            Some(ResourceRef::new(resource_kind::KUBERNETES_CLUSTER, "k8s"))
        );
        let bucket = StorePlacement {
            cloud_resource_id: id(" bucket "),
            service_id: id("svc"),
            database_server_id: id("db"),
            database_server: None,
        };
        assert_eq!(
            compliance_owner(&bucket),
            Some(ResourceRef::new(resource_kind::CLOUD_RESOURCE, "bucket"))
        );
        let telemetry = StorePlacement {
            cloud_resource_id: id("  "),
            service_id: id("svc"),
            ..StorePlacement::default()
        };
        assert_eq!(
            compliance_owner(&telemetry),
            Some(ResourceRef::new(resource_kind::SERVICE, "svc"))
        );
        let database = StorePlacement {
            database_server_id: id("db"),
            database_server: Some(DatabasePlacement::default()),
            ..StorePlacement::default()
        };
        assert_eq!(
            compliance_owner(&database),
            Some(ResourceRef::new(resource_kind::DATABASE_SERVER, "db"))
        );
        assert_eq!(compliance_owner(&StorePlacement::default()), None);
        assert_eq!(
            database_platform(Some(&DatabasePlacement {
                podman_host_id: id("podman"),
                ..DatabasePlacement::default()
            })),
            Some(ResourceRef::new(resource_kind::PODMAN_HOST, "podman"))
        );
        assert_eq!(database_platform(None), None);
        assert!(is_same_resource(
            Some(&ResourceRef::new("Service", "ABC")),
            Some(&ResourceRef::new("Service", "abc"))
        ));
        assert!(!is_same_resource(
            Some(&ResourceRef::new("Service", "abc")),
            None
        ));
    }

    /// What `store_ids` leave out of a framework, and the stores a requirement leaves out.
    fn leaving(store_ids: &[&str], requirement: Option<(&str, &[&str])>) -> ScopeExclusions {
        let ids = |ids: &[&str]| ids.iter().map(|id| (*id).to_string()).collect();
        ScopeExclusions {
            store_ids: ids(store_ids),
            requirement_store_ids: requirement
                .into_iter()
                .map(|(requirement, store_ids)| (requirement.to_string(), ids(store_ids)))
                .collect(),
        }
    }

    fn result_of(
        result: &FrameworkResult,
        requirement: &str,
    ) -> Option<(RequirementStatus, usize)> {
        result
            .requirements
            .iter()
            .find(|each| each.requirement == requirement)
            .map(|each| (each.status, each.failing_issue_count))
    }

    #[test]
    fn scoring_leaves_out_what_the_stores_resources_turned_off() {
        let stores = [
            store_of("orders-db", &["credit-card-number"]),
            store_of("cache", &[]),
            store_of("checkout-logs", &[]),
        ];
        // A public bucket fails SOC 2's CC6.1 on both databases.
        let issues = [
            issue("orders-db", "public-read"),
            issue("cache", "public-read"),
        ];
        // With nothing turned off, scoring is what it always was.
        let plain = score_framework("SOC 2", &stores, &issues, &none());
        assert_eq!(
            plain,
            score_framework("SOC 2", &stores, &issues, &leaving(&[], None))
        );
        assert_eq!((plain.stores_in_scope, plain.stores_turned_off), (3, 0));
        assert_eq!(
            result_of(&plain, "CC6.1"),
            Some((RequirementStatus::Failing, 2))
        );
        // A framework turned off for stores takes them out of scope and counts them as turned
        // off: only the orders database holds card numbers.
        let pci = score_framework("PCI DSS", &stores, &issues, &leaving(&["orders-db"], None));
        assert_eq!(
            (pci.stores_in_scope, pci.stores_turned_off, pci.score),
            (0, 1, None)
        );
        assert!(pci
            .requirements
            .iter()
            .all(|each| each.status == RequirementStatus::NotEvaluated));
        // A requirement turned off for every store in scope reads Turned off, and leaves the
        // score: every other requirement passes.
        let every = ["orders-db", "cache", "checkout-logs"];
        let result = score_framework(
            "SOC 2",
            &stores,
            &issues,
            &leaving(&[], Some(("CC6.1", &every))),
        );
        assert_eq!(
            result_of(&result, "CC6.1"),
            Some((RequirementStatus::TurnedOff, 0))
        );
        assert_eq!(
            (
                result.score,
                result.stores_in_scope,
                result.stores_turned_off
            ),
            (Some(100), 3, 0)
        );
        // Turned off for some stores, it still fails on the others: the cache's issue counts.
        let result = score_framework(
            "SOC 2",
            &stores,
            &issues,
            &leaving(&[], Some(("CC6.1", &["orders-db"]))),
        );
        assert_eq!(
            result_of(&result, "CC6.1"),
            Some((RequirementStatus::Failing, 1))
        );
        // An issue on a store taken out of the framework fails nothing.
        let result = score_framework(
            "SOC 2",
            &stores,
            &issues,
            &leaving(&["orders-db", "cache"], None),
        );
        assert_eq!(
            result_of(&result, "CC6.1"),
            Some((RequirementStatus::Passing, 0))
        );
        assert_eq!(
            (
                result.stores_in_scope,
                result.stores_turned_off,
                result.score
            ),
            (1, 2, Some(100))
        );
        // An inventory requirement counts only the stores it still covers.
        let unread = [
            store_of("read-db", &[]),
            StoreInput {
                is_evaluated: false,
                ..store_of("unread-db", &[])
            },
        ];
        assert_eq!(
            status_of(
                &score_framework("ISO 27001", &unread, &[], &none()),
                "A.5.12"
            ),
            Some(RequirementStatus::Failing)
        );
        assert_eq!(
            status_of(
                &score_framework(
                    "ISO 27001",
                    &unread,
                    &[],
                    &leaving(&[], Some(("A.5.12", &["unread-db"])))
                ),
                "A.5.12"
            ),
            Some(RequirementStatus::Passing)
        );
        // A requirement that only unread stores still cover is not evaluated.
        assert_eq!(
            status_of(
                &score_framework(
                    "SOC 2",
                    &unread,
                    &[],
                    &leaving(&[], Some(("CC6.1", &["read-db"])))
                ),
                "CC6.1"
            ),
            Some(RequirementStatus::NotEvaluated)
        );
        // With nothing in scope, a requirement turned off is simply not evaluated.
        assert_eq!(
            status_of(
                &score_framework(
                    "HIPAA",
                    &[store_of("no-health-data", &[])],
                    &[],
                    &leaving(&[], Some(("164.312(b)", &["no-health-data"])))
                ),
                "164.312(b)"
            ),
            Some(RequirementStatus::NotEvaluated)
        );
    }
}

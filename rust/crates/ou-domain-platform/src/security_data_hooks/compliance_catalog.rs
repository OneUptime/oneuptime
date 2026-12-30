//! The data frameworks the Compliance pages score, and what a compliance setting may name of
//! them (Node's `Types/DataSecurity/ComplianceFramework`, `ComplianceRequirementCatalog` and
//! `DataStoreResource`). They are scored by Data Security's [`compliance`], whose catalog this
//! reads; a Kubernetes cluster's own frameworks are `ou_kubernetes::compliance`'s.

use crate::data_security::compliance::{self, resource_kind};

/// The resources a compliance setting is for (`ALL_DATA_STORE_RESOURCE_KINDS`).
pub const DATA_STORE_RESOURCE_KINDS: [&str; 6] = [
    resource_kind::KUBERNETES_CLUSTER,
    resource_kind::DOCKER_HOST,
    resource_kind::PODMAN_HOST,
    resource_kind::DATABASE_SERVER,
    resource_kind::CLOUD_RESOURCE,
    resource_kind::SERVICE,
];

/// `isComplianceFramework`: one of the data frameworks Data Security scores
/// ([`compliance::FRAMEWORKS`]).
pub fn is_compliance_framework(value: &str) -> bool {
    compliance::framework_info(value).is_some()
}

/// `isRequirementOf`: whether a requirement is one the data framework is scored on
/// ([`compliance::REQUIREMENTS`]).
pub fn is_requirement_of(framework: &str, requirement: &str) -> bool {
    compliance::REQUIREMENTS
        .iter()
        .any(|info| info.framework == framework && info.requirement == requirement)
}

/// `isDataStoreResourceKind`.
pub fn is_data_store_resource_kind(value: &str) -> bool {
    DATA_STORE_RESOURCE_KINDS.contains(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_data_framework_is_scored_on_its_own_requirements() {
        assert!(is_compliance_framework("PCI DSS"));
        assert!(!is_compliance_framework("PCI-DSS"));
        assert!(is_requirement_of("PCI DSS", "3.4.1"));
        assert!(is_requirement_of("GDPR", "Arts. 44-49"));
        assert!(!is_requirement_of("GDPR", "3.4.1"));
        assert!(is_requirement_of("DPDP", "Sec. 16"));
    }

    #[test]
    fn a_setting_is_for_a_resource_that_stores_data() {
        assert!(is_data_store_resource_kind("CloudResource"));
        assert!(!is_data_store_resource_kind("Host"));
    }
}

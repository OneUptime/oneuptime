use super::*;

impl AiResourceType {
    /// Converts from the policy crate's matching enum.
    const fn from_policy_type(kind: ou_resource_policy::AiResourceType) -> Self {
        match kind {
            ou_resource_policy::AiResourceType::DockerHost => Self::DockerHost,
            ou_resource_policy::AiResourceType::PodmanHost => Self::PodmanHost,
            ou_resource_policy::AiResourceType::DockerSwarmCluster => Self::DockerSwarmCluster,
            ou_resource_policy::AiResourceType::ProxmoxCluster => Self::ProxmoxCluster,
            ou_resource_policy::AiResourceType::VMwareVCenter => Self::VMwareVCenter,
            ou_resource_policy::AiResourceType::CephCluster => Self::CephCluster,
            ou_resource_policy::AiResourceType::DatabaseServer => Self::DatabaseServer,
            ou_resource_policy::AiResourceType::Host => Self::Host,
            ou_resource_policy::AiResourceType::AwsAccount => Self::AwsAccount,
            ou_resource_policy::AiResourceType::AzureSubscription => Self::AzureSubscription,
            ou_resource_policy::AiResourceType::GoogleCloudProject => Self::GoogleCloudProject,
            ou_resource_policy::AiResourceType::OpenStackCloud => Self::OpenStackCloud,
            ou_resource_policy::AiResourceType::XcpNgPool => Self::XcpNgPool,
        }
    }
}

#[test]
fn every_ai_resource_type_covers_policy_roundtrip_nouns_tables_and_joins() {
    assert_eq!(AiResourceType::ALL.len(), 13);
    for kind in AiResourceType::ALL {
        let policy = kind.to_policy_type();
        assert_eq!(AiResourceType::from_policy_type(policy), kind);
        assert_eq!(AiResourceType::from_value(kind.as_str()), Some(kind));
        assert!(!kind.noun().is_empty());
        assert!(!kind.display_name().is_empty());
        assert!(!kind.agent_display_name().is_empty());
        assert!(!kind.is_read_only());

        if kind.is_cloud() {
            assert!(kind.cloud().is_some());
            assert!(!kind.has_archive());
            assert_eq!(kind.table(), "CloudAccount");
            assert!(kind.incident_join().is_none());
            assert!(kind.alert_join().is_none());
        } else {
            assert!(kind.cloud().is_none());
            assert!(kind.has_archive());
            assert_eq!(kind.table(), kind.as_str());
            let (inc_tbl, inc_col) = kind.incident_join().unwrap_or(("", ""));
            let (alt_tbl, alt_col) = kind.alert_join().unwrap_or(("", ""));
            assert!(inc_tbl.starts_with("Incident"));
            assert!(alt_tbl.starts_with("Alert"));
            assert!(inc_col.ends_with("Id"));
            assert_eq!(inc_col, alt_col);
        }
    }
    assert_eq!(AiResourceType::from_value("UnknownResource"), None);
    for (kind, stored) in [
        (AiResourceType::AwsAccount, "aws"),
        (AiResourceType::AzureSubscription, "azure"),
        (AiResourceType::GoogleCloudProject, "gcp"),
    ] {
        assert_eq!(kind.cloud().map(CloudProvider::key), Some(stored));
    }
}

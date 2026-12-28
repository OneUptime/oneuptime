//! Which writes need an Enterprise feature, pinned against
//! `ENTERPRISE_FEATURE_BY_TABLE_NAME` and `ENTERPRISE_FEATURE_BY_TABLE_COLUMN`
//! in `Common/Server/Enterprise/EnterpriseEdition.ts`.

use ou_ee::license::{gated_feature_for_column, gated_feature_for_table, EnterpriseFeature};

#[test]
fn enterprise_tables_are_gated_as_node_gates_them() {
    let gated = [
        ("ProjectSCIM", EnterpriseFeature::Scim),
        ("StatusPageSCIM", EnterpriseFeature::Scim),
        ("TeamComplianceSetting", EnterpriseFeature::TeamCompliance),
        ("CustomRole", EnterpriseFeature::CustomRoles),
        ("CustomRolePermission", EnterpriseFeature::CustomRoles),
        ("TeamCustomRole", EnterpriseFeature::CustomRoles),
        ("ApiKeyCustomRole", EnterpriseFeature::CustomRoles),
        ("AuditLogExport", EnterpriseFeature::AuditLogs),
        ("BackupSetting", EnterpriseFeature::Backups),
        ("BackupRun", EnterpriseFeature::Backups),
        (
            "CustomNotificationChannel",
            EnterpriseFeature::CustomNotificationChannels,
        ),
    ];
    for (table, feature) in gated {
        assert_eq!(gated_feature_for_table(table), Some(feature), "{table}");
    }
    assert_eq!(gated_feature_for_table("Monitor"), None);
}

#[test]
fn enterprise_columns_are_gated_as_node_gates_them() {
    let retention_tables = [
        "Service",
        "Host",
        "DockerHost",
        "PodmanHost",
        "DockerSwarmCluster",
        "KubernetesCluster",
        "ProxmoxCluster",
        "OpenStackCloud",
        "CephCluster",
        "StorageArray",
        "VMwareVCenter",
        "XcpNgPool",
        "IoTFleet",
        "CloudResource",
        "ServerlessFunction",
        "DatabaseServer",
        "RumApplication",
    ];
    let mut gated = vec![(
        "Project",
        "telemetryRetentionConfig",
        EnterpriseFeature::TelemetryRetention,
    )];
    for table in retention_tables {
        for column in ["retainTelemetryDataForDays", "telemetryRetentionConfig"] {
            gated.push((table, column, EnterpriseFeature::TelemetryRetention));
        }
    }
    for table in ["StatusPage", "Dashboard", "Form"] {
        gated.push((table, "ipWhitelist", EnterpriseFeature::IpAllowlists));
    }
    gated.push((
        "StatusPage",
        "hidePoweredByOneUptimeBranding",
        EnterpriseFeature::StatusPageBranding,
    ));
    for column in [
        "privateUserSessionLengthInHours",
        "limitSubscribersToPrivateUsers",
        "allowedSubscriberEmailDomains",
    ] {
        gated.push((
            "StatusPage",
            column,
            EnterpriseFeature::StatusPageAccessControls,
        ));
    }
    gated.push((
        "UserNotificationRule",
        "customNotificationChannelId",
        EnterpriseFeature::CustomNotificationChannels,
    ));
    gated.push((
        "UserNotificationSetting",
        "alertByCustomChannel",
        EnterpriseFeature::CustomNotificationChannels,
    ));
    for column in [
        "sessionLengthInMinutes",
        "sessionIdleTimeoutInMinutes",
        "useSeparateSsoSessionLengths",
        "ssoSessionLengthInMinutes",
        "ssoSessionIdleTimeoutInMinutes",
    ] {
        gated.push(("GlobalConfig", column, EnterpriseFeature::SessionLength));
    }

    for (table, column, feature) in gated {
        assert_eq!(
            gated_feature_for_column(table, column, false),
            Some(feature),
            "{table}.{column}"
        );
        // Clearing an enterprise column is always allowed.
        assert_eq!(gated_feature_for_column(table, column, true), None);
    }

    // A retention column outside the resource tables is not an enterprise
    // setting: the usage-billing record keeps its own, and the project's
    // retention is only its per-type config.
    for (table, column) in [
        ("TelemetryUsageBilling", "retainTelemetryDataForDays"),
        ("Project", "retainTelemetryDataForDays"),
        ("Monitor", "telemetryRetentionConfig"),
        ("Dashboard", "hidePoweredByOneUptimeBranding"),
        ("StatusPage", "name"),
    ] {
        assert_eq!(
            gated_feature_for_column(table, column, false),
            None,
            "{table}.{column}"
        );
    }
}

//! Which fields of a record an entry of the audit log holds, and which of them never with their
//! value: what the record's model says of its audit log (Node's `EnableAuditLog`, or
//! `AuditLogCoverage` for a model that says nothing), and what no entry holds
//! (`AuditLogRecorder.getExcludedFields`).

use crate::audit_export::{
    infer_root_resource_column, is_audit_reported_column, is_audit_secret_column,
};
use ou_schema_ir::{PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor};

/// Columns no entry holds: a record's bookkeeping (`AUDIT_LOG_UNRECORDED_COLUMNS`), and the ids of
/// its project and of who made or deleted it.
const AUDIT_SKIPPED_COLUMNS: &[&str] = &[
    "_id",
    "id",
    "createdAt",
    "updatedAt",
    "deletedAt",
    "version",
    "slug",
    "projectId",
    "createdByUserId",
    "deletedByUserId",
];

/// The tables whose model says itself what the audit log keeps of it (`@EnableAuditLog`), each
/// with the columns it leaves out (`ignoreColumns`). The entries of every other table leave out
/// what only OneUptime writes.
const CONFIGURED_TABLES: &[(&str, &[&str])] = &[
    ("Alert", &[]),
    ("AlertSeverity", &[]),
    ("AlertState", &[]),
    ("ApiKey", &[]),
    ("ApiKeyCustomRole", &[]),
    (
        "AuditLogExport",
        &[
            "cursorCreatedAt",
            "cursorEntryId",
            "exportedEntryCount",
            "lastExportedAt",
            "lastAttemptAt",
            "lastError",
            "failingSince",
            "consecutiveFailureCount",
            "nextAttemptAt",
        ],
    ),
    ("CustomRole", &[]),
    ("DataObservabilitySetting", &[]),
    ("DataSecurityCheckSetting", &[]),
    ("DataSecurityComplianceSetting", &[]),
    ("DataSecurityCustomDataType", &[]),
    ("DataSecurityIssue", &[]),
    ("DataSecurityIssuePullRequest", &[]),
    ("DataSecurityResidencyRule", &[]),
    ("DataSecuritySetting", &[]),
    ("DataStore", &[]),
    ("DataStoreFinding", &[]),
    ("DetectionRuleException", &[]),
    ("HostCollectorConfig", &[]),
    (
        "HostCredentialProfile",
        &[
            "isPasswordSet",
            "isSshPrivateKeySet",
            "isSshPassphraseSet",
            "isSnmpCommunitySet",
            "isSnmpV3AuthKeySet",
            "isSnmpV3PrivKeySet",
            "credentialsUpdatedAt",
        ],
    ),
    ("HostLogSession", &[]),
    ("Incident", &[]),
    ("IncidentPostmortemStatus", &[]),
    ("IncidentRole", &[]),
    ("IncidentSeverity", &[]),
    ("IncidentState", &[]),
    ("InventoryItem", &[]),
    ("Label", &[]),
    ("McpOAuthGrant", &["lastUsedAt", "expiresAt", "activatedAt"]),
    ("Monitor", &[]),
    ("MonitorStatus", &[]),
    ("OnCallDutyPolicy", &[]),
    (
        "OpenStackCloud",
        &[
            "otelCollectorStatus",
            "agentVersion",
            "lastSeenAt",
            "regionCount",
            "availabilityZoneCount",
            "hypervisorCount",
            "instanceCount",
            "activeInstanceCount",
            "volumeCount",
            "networkCount",
            "routerCount",
            "floatingIpCount",
            "projectCount",
            "serviceCount",
            "downServiceCount",
            "vcpuCapacity",
            "vcpuAllocated",
            "memoryCapacityBytes",
            "memoryAllocatedBytes",
            "storageCapacityBytes",
            "storageUsedBytes",
            "collectionStatus",
            "collectionErrorCode",
            "collectionError",
            "presentedCertificate",
            "collectionSummary",
            "nextCollectionAt",
            "lastCollectionAt",
            "lastSuccessfulCollectionAt",
            "collectionSettingsVersion",
        ],
    ),
    (
        "OpenStackCloudCheck",
        &[
            "nextApiCheckAt",
            "lastApiCheckAt",
            "apiCheckResult",
            "nextLifecycleCheckAt",
            "lastLifecycleCheckAt",
            "lifecycleRecords",
            "pinnedLifecycleProjectId",
            "settingsVersion",
            "checkError",
        ],
    ),
    ("PacketCapture", &[]),
    ("ScheduledMaintenance", &[]),
    ("ScheduledMaintenanceState", &[]),
    ("SecurityAutomaticResponsePolicy", &[]),
    ("SecurityBlock", &[]),
    ("SecurityBlockCloudWaf", &[]),
    ("SecurityBlocklistFeed", &[]),
    ("SecurityCase", &[]),
    ("SecurityCaseEvidence", &[]),
    ("SecurityCasePriority", &[]),
    ("SecurityCasePullRequest", &[]),
    ("SecurityCaseStatus", &[]),
    ("SecurityCaseTask", &[]),
    ("SecurityEntityCriticality", &[]),
    ("SecurityEntityRisk", &[]),
    (
        "SecurityHunt",
        &[
            "searchedUpToAt",
            "nextRunAt",
            "lastRunAt",
            "lastRunEventCount",
            "lastRunError",
            "lastFoundAt",
            "lastFoundSinceAt",
            "lastFoundEventCount",
        ],
    ),
    ("SecurityPlaybook", &[]),
    ("SecurityPlaybookRun", &[]),
    ("SecurityProtectedEntity", &[]),
    (
        "SecurityUserErasureRequest",
        &[
            "userToErase",
            "namesToErase",
            "progress",
            "status",
            "completedAt",
            "attempts",
            "failureReason",
            "vaultEntriesDeleted",
            "eventsUnnamed",
            "casesUnnamed",
            "proposalsWithdrawn",
        ],
    ),
    (
        "SecurityWatchlist",
        &[
            "valueCount",
            "nextImportAt",
            "lastImportAt",
            "lastImportSucceededAt",
            "lastImportError",
            "lastImportErrorDetail",
            "lastImportLinesLeftOut",
        ],
    ),
    ("SecurityWatchlistItem", &[]),
    ("ServiceAINote", &[]),
    (
        "ServiceLevelObjective",
        &[
            "currentSliPercentage",
            "errorBudgetRemainingPercentage",
            "errorBudgetRemainingSeconds",
            "errorBudgetTotalSeconds",
            "goodEventCount",
            "totalEventCount",
            "errorBudgetTotalEvents",
            "errorBudgetRemainingEvents",
            "firstAccumulatedBucketStartAt",
            "eventAccumulationFingerprint",
            "currentBurnRate",
            "sloStatus",
            "statusChangeNotificationSentAt",
            "currentErrorBudgetPolicyTierId",
            "currentErrorBudgetPolicyTierEnteredAt",
            "deploymentsFrozenAt",
            "lastEvaluatedAt",
            "nextEvaluationAt",
            "lastAccumulatedBucketEndAt",
            "autoAddedMonitors",
        ],
    ),
    (
        "ServiceLevelObjectiveBurnRateRule",
        &[
            "lastAlertCreatedAt",
            "lastAlertResolvedAt",
            "lastIncidentCreatedAt",
            "lastIncidentResolvedAt",
        ],
    ),
    (
        "ServiceLevelObjectiveErrorBudgetPolicyTier",
        &[
            "lastAlertCreatedAt",
            "lastAlertResolvedAt",
            "lastIncidentCreatedAt",
            "lastIncidentResolvedAt",
        ],
    ),
    ("ServiceLevelObjectiveMonitorRule", &[]),
    ("ServiceLevelObjectiveOwnerTeam", &["isOwnerNotified"]),
    ("ServiceLevelObjectiveOwnerUser", &["isOwnerNotified"]),
    ("StatusPage", &[]),
    ("Team", &[]),
    ("TeamCustomRole", &[]),
    (
        "VMwareVCenter",
        &[
            "otelCollectorStatus",
            "agentVersion",
            "lastSeenAt",
            "datacenterCount",
            "clusterCount",
            "hostCount",
            "vmCount",
            "poweredOnVmCount",
            "datastoreCount",
            "resourcePoolCount",
            "datastoreCapacityBytes",
            "datastoreUsedBytes",
            "aiAccessLastVerifiedAt",
            "aiAccessLastError",
            "collectionStatus",
            "collectionErrorCode",
            "collectionError",
            "presentedCertificate",
            "collectionSummary",
            "nextCollectionAt",
            "lastCollectionAt",
            "lastSuccessfulCollectionAt",
            "collectionSettingsVersion",
        ],
    ),
    (
        "XcpNgConnection",
        &[
            "isOpenMetricsSecretSet",
            "isApiTokenSet",
            "isPasswordSet",
            "credentialsUpdatedAt",
            "apiTokenExpiresAt",
            "apiTokenExpiryWarnedAt",
            "xapiAccountKind",
            "xapiPoolId",
            "xapiMasterAddress",
            "xapiPoolHosts",
            "messageWatermark",
            "collectionStatus",
            "collectionErrorCode",
            "collectionError",
            "presentedCertificate",
            "collectionSummary",
            "nextCollectionAt",
            "lastCollectionAt",
            "lastSuccessfulCollectionAt",
            "collectionSettingsVersion",
        ],
    ),
];

/// All an entry says of a record only its own person may read, as a way to reach them is: whose it
/// is, and whether it is verified (`UserNotificationMethodAdminService.writeAuditLog`).
const PERSONAL_RECORD_FACTS: &[&str] = &["userId", "isVerified"];

/// Whether only the person a record of `table` is about may read it: their number, their address,
/// their device. An entry is read by everybody who runs the project.
pub(super) fn is_personal(table: &PgTableDescriptor) -> bool {
    table.read_permissions() == ["CurrentUser"]
}

/// How an entry holds a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Held {
    /// With its value.
    Value,
    /// With the id and the name of the records it names, and nothing else that came with them.
    Reference,
    /// As set or changed, never with its value.
    Marker,
}

/// The fields an entry about a record of one table holds.
pub(super) struct AuditedFields<'a> {
    table: Option<&'a PgTableDescriptor>,
    /// The column that names the record this one belongs to.
    root_column: Option<&'static str>,
    /// The columns the write names, which its entry holds even where the audit log leaves them
    /// out (`includeColumns`).
    named_by_write: &'a [&'a str],
}

impl<'a> AuditedFields<'a> {
    pub(super) fn of(table: Option<&'a PgTableDescriptor>, named_by_write: &'a [&'a str]) -> Self {
        let root = table.and_then(infer_root_resource_column);
        Self {
            table,
            root_column: root.map(|(_, column)| column),
            named_by_write,
        }
    }

    /// How an entry holds the column or the relation `name`; `None` where it leaves it out.
    pub(super) fn held(&self, name: &str) -> Option<Held> {
        // Whatever the write names or hands over.
        if let Some(table) = self.table.filter(|table| is_personal(table)) {
            let is_fact = PERSONAL_RECORD_FACTS.contains(&name);
            return (is_fact && table.find_column(name).is_some()).then_some(Held::Value);
        }
        if AUDIT_SKIPPED_COLUMNS.contains(&name) {
            return None;
        }
        let table_name = self.table.map_or("", |table| table.table_name);
        let column = self.table.and_then(|table| table.find_column(name));
        let relation = self.table.and_then(|table| relation_named(table, name));
        let access = declared_access(column, relation);
        let is_left_out = access.is_some_and(DeclaredAccess::is_unreadable)
            || self.is_left_out(table_name, name, column, access);
        if is_left_out && !self.named_by_write.contains(&name) {
            return None;
        }
        Some(if is_never_told(self.table, name) {
            Held::Marker
        } else if relation.is_some() {
            Held::Reference
        } else {
            Held::Value
        })
    }

    /// Whether the audit log leaves out a field that people may read.
    fn is_left_out(
        &self,
        table_name: &str,
        name: &str,
        column: Option<&PgColumnDescriptor>,
        access: Option<DeclaredAccess>,
    ) -> bool {
        // What the record belongs to is always said.
        if self.root_column == Some(name) {
            return false;
        }
        // What OneUptime's own work rewrites all day, but for what people may change too.
        let may_change = access.is_some_and(|it| !it.update.is_empty());
        if column.is_some_and(|it| it.volatile) && !may_change {
            return true;
        }
        match CONFIGURED_TABLES.iter().find(|(it, _)| *it == table_name) {
            Some((_, left_out)) => left_out.contains(&name),
            None => {
                is_audit_reported_column(table_name, name)
                    || access.is_some_and(|it| it.create.is_empty() && it.update.is_empty())
            }
        }
    }
}

/// Whether no entry about a record of `table` may hold the value of the field `name`, whoever wrote
/// it, and when: nobody may read the field, or it is a secret. A relation names a record, and so
/// holds no secret whatever it is called.
pub(super) fn is_never_told(table: Option<&PgTableDescriptor>, name: &str) -> bool {
    if table.is_some_and(is_personal) {
        return !PERSONAL_RECORD_FACTS.contains(&name);
    }
    let table_name = table.map_or("", |table| table.table_name);
    let column = table.and_then(|table| table.find_column(name));
    let relation = table.and_then(|table| relation_named(table, name));
    declared_access(column, relation).is_some_and(DeclaredAccess::is_unreadable)
        || (relation.is_none() && is_audit_secret_column(table_name, name, column))
}

/// The permissions a model says a field may be set on a create, read and changed with.
#[derive(Clone, Copy)]
struct DeclaredAccess {
    create: &'static [&'static str],
    read: &'static [&'static str],
    update: &'static [&'static str],
}

impl DeclaredAccess {
    fn is_unreadable(self) -> bool {
        self.read.is_empty()
    }
}

fn declared_access(
    column: Option<&PgColumnDescriptor>,
    relation: Option<&PgRelationDescriptor>,
) -> Option<DeclaredAccess> {
    let of_column = column.filter(|it| it.has_declared_access_control());
    let of_relation = relation.filter(|it| it.has_declared_access_control());
    let of_column = of_column.map(|it| DeclaredAccess {
        create: it.create_permissions(),
        read: it.read_permissions(),
        update: it.update_permissions(),
    });
    of_column.or(of_relation.map(|it| DeclaredAccess {
        create: it.create_permissions(),
        read: it.read_permissions(),
        update: it.update_permissions(),
    }))
}

fn relation_named(table: &PgTableDescriptor, name: &str) -> Option<&'static PgRelationDescriptor> {
    table.relations().iter().find(|it| it.property_name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::find_table;

    fn held(table: &str, name: &str) -> Option<Held> {
        AuditedFields::of(find_table(table), &[]).held(name)
    }

    /// Who made a label is in its entries, whose model says itself what they hold; of a note, an
    /// entry leaves out what OneUptime alone writes, and of both, what nobody may read.
    #[test]
    fn an_entry_leaves_out_what_only_oneuptime_writes() {
        for (field, how) in [
            ("note", Held::Value),
            ("incident", Held::Reference),
            ("incidentId", Held::Value),
            ("postedAt", Held::Value),
            ("project", Held::Reference),
        ] {
            let note = held("IncidentInternalNote", field);
            assert_eq!(note, Some(how), "{field}");
        }
        for field in [
            "_id",
            "projectId",
            "createdByUser",
            "isOwnerNotified",
            "lastModifiedByUser",
        ] {
            assert_eq!(held("IncidentInternalNote", field), None, "{field}");
        }
        assert_eq!(held("Label", "createdByUser"), Some(Held::Reference));
        assert_eq!(held("Label", "lastModifiedByUser"), None);
        let goal = "ServiceLevelObjective";
        assert_eq!(held(goal, "currentBurnRate"), None);
        assert_eq!(held(goal, "createdByUser"), Some(Held::Reference));
        // When a status page's next report goes out is OneUptime's to move on, and people's to set.
        assert_eq!(held("StatusPage", "sendNextReportBy"), Some(Held::Value));
        assert_eq!(held("Monitor", "serverMonitorResponse"), None);
        assert_eq!(held("Host", "cpuCores"), None);

        // A write that names a column has it in its entry, but for the record's own bookkeeping.
        let note = find_table("IncidentInternalNote");
        let named = AuditedFields::of(note, &["isOwnerNotified", "_id"]);
        assert_eq!(named.held("isOwnerNotified"), Some(Held::Value));
        assert_eq!(named.held("_id"), None);
        assert_eq!(named.held("lastModifiedByUser"), None);
    }

    /// What a record belongs to is in its entries, though only OneUptime writes it: the form of a
    /// submission.
    #[test]
    fn an_entry_says_what_its_record_belongs_to() {
        assert_eq!(held("FormSubmission", "formId"), Some(Held::Value));
        assert_eq!(held("FormSubmission", "title"), None);
    }

    /// A secret is in an entry as changed, and a switch, a number, a date, a listed value or a
    /// record that is merely called like one with its value (`looksLikeSecretColumn`).
    #[test]
    fn only_a_secret_is_held_without_its_value() {
        for (table, field) in [
            ("ApiKey", "apiKey"),
            ("MonitorSecret", "secretValue"),
            ("StatusPage", "embeddedOverallStatusToken"),
            ("Probe", "key"),
        ] {
            let named = AuditedFields::of(find_table(table), &[field]).held(field);
            assert_eq!(named, Some(Held::Marker), "{table}.{field}");
        }
        for (table, field, how) in [
            ("ApiKeyPermission", "apiKey", Held::Reference),
            ("Host", "hostCredentialProfile", Held::Reference),
            ("MonitorSecret", "secretType", Held::Value),
            ("Project", "aiDailyTokenLimit", Held::Value),
            ("ProjectSCIM", "oauthClientSecretExpiresAt", Held::Value),
            ("StatusPage", "enableMasterPassword", Held::Value),
        ] {
            assert_eq!(held(table, field), Some(how), "{table}.{field}");
        }
    }

    /// Whoever has the link of a shared calendar reads the calendar. So an entry never holds it, nor
    /// a part or a hash of it: only that it was changed, where the write names it.
    #[test]
    fn an_entry_never_holds_the_link_of_a_calendar() {
        for table in [
            "OnCallDutyPolicyScheduleCalendarFeed",
            "ProjectOnCallCalendarFeed",
            "ScheduledMaintenanceCalendarFeed",
        ] {
            for field in ["token", "tokenHash", "tokenHint", "previousTokenHash"] {
                assert_eq!(held(table, field), None, "{table}.{field}");
                let named = AuditedFields::of(find_table(table), &[field]).held(field);
                assert_eq!(named, Some(Held::Marker), "{table}.{field}");
            }
            assert_eq!(held(table, "isEnabled"), Some(Held::Value), "{table}");
        }
    }

    /// The ways to reach a person are theirs alone to read, so an entry says no more of one than
    /// whose it is and whether it is verified, not even where the write names every field it has.
    #[test]
    fn an_entry_never_says_how_a_person_is_reached() -> Result<(), Box<dyn std::error::Error>> {
        for name in [
            "UserCall",
            "UserEmail",
            "UserIncomingCallNumber",
            "UserMattermost",
            "UserMicrosoftTeams",
            "UserPush",
            "UserSlack",
            "UserSMS",
            "UserTelegram",
            "UserWebhook",
            "UserWhatsApp",
        ] {
            let table = find_table(name).ok_or(name)?;
            let columns = table.columns().iter().map(|column| column.name);
            let relations = table.relations().iter().map(|it| it.property_name);
            let every_field: Vec<&str> = columns.chain(relations).collect();
            let entry = AuditedFields::of(Some(table), &every_field);
            let held = every_field
                .iter()
                .filter(|field| entry.held(field).is_some());
            let held: Vec<&str> = held.copied().collect();
            // Nothing verifies a webhook.
            let facts: &[&str] = match name {
                "UserWebhook" => &["userId"],
                _ => &["isVerified", "userId"],
            };
            assert_eq!(held, facts, "{name}");
            assert_eq!(entry.held("userId"), Some(Held::Value), "{name}");
        }
        assert_eq!(held("UserWebhook", "isVerified"), None);
        // Whom OneUptime pages when is no secret from who may change it.
        let rule = "UserNotificationRule";
        assert_eq!(held(rule, "notifyAfterMinutes"), Some(Held::Value));
        assert_eq!(held(rule, "userSmsId"), Some(Held::Value));
        assert_eq!(held(rule, "userSms"), Some(Held::Reference));
        Ok(())
    }

    /// Every table said to have an audit log of its own has one, with the fields left out of it.
    #[test]
    fn the_configured_tables_are_audited() -> Result<(), Box<dyn std::error::Error>> {
        for (name, left_out) in CONFIGURED_TABLES {
            let table = find_table(name).ok_or(*name)?;
            assert!(table.enable_audit_log, "{name}");
            for field in *left_out {
                let is_column = table.find_column(field).is_some();
                let is_field = is_column || relation_named(table, field).is_some();
                assert!(is_field, "{name}.{field}");
            }
        }
        Ok(())
    }
}

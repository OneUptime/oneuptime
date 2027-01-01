//! This release's own PostgreSQL schema migrations, applied after the frozen
//! baseline (`baseline/`): what `oneuptime migrate` applies, what every test
//! database holds ([`crate::testing`]), so a column a migration adds is there
//! for the tests that read it, and what brings a database any release this one
//! upgrades from left to them - a restored backup's ([`run_release_migrations`]).

use crate::baseline::{
    apply_bridge_migrations, inspect_database, pending_bridge_migrations, Baseline,
};
use crate::migration_lock::{acquire_advisory_lock, release_advisory_lock};
use crate::schema_migrations::{
    run_schema_migrations_with, BeforeApplying, MigrationOptions, SendFuture, SqlMigration,
};
use crate::{PgError, SCHEMA_MIGRATION_ADVISORY_LOCK_ID};
use chrono::{DateTime, Utc};
use sqlx::{Connection, PgConnection, PgPool};
use std::collections::BTreeSet;

/// A migration that runs in a transaction, and whose file is named after its time and its name.
macro_rules! migration {
    (timestamp: $timestamp:literal, name: $name:literal) => {
        SqlMigration {
            timestamp: $timestamp,
            name: $name.to_string(),
            sql: include_str!(concat!("../migrations/", $timestamp, "-", $name, ".sql"))
                .to_string(),
            non_transactional: false,
        }
    };
}

/// Ordered registry of PostgreSQL schema migrations owned by the Rust server
/// and applied after the frozen baseline (`rust/crates/ou-db-pg/baseline/`).
///
/// Each migration is recorded in `ou_schema_migrations`, checked against
/// [`crate::validate_online_ddl`], and applied under the PostgreSQL schema
/// migration advisory lock. Append new migrations to [`newest_migrations`] in
/// ascending millisecond-timestamp order; see `Docs/migrations/README.md`.
pub fn rust_schema_migrations() -> Vec<SqlMigration> {
    let mut migrations = vec![
        SqlMigration {
            timestamp: 1_809_354_000_000,
            name: "AddGlobalConfigBlockedEmailDomains".to_string(),
            sql: include_str!("../migrations/1809354000000-AddGlobalConfigBlockedEmailDomains.sql")
                .to_string(),
            non_transactional: false,
        },
        migration!(timestamp: 1_809_354_500_000, name: "DatabaseServerDiscoverySourceAsNode"),
        migration!(timestamp: 1_809_355_000_000, name: "NotificationRulesNameTheirSeverity"),
        migration!(timestamp: 1_809_355_017_034, name: "MarkPostmortemsWaitingForHiddenIncidents"),
        migration!(timestamp: 1_809_355_100_000, name: "OlderWebAuthnKeysSayNothingOfTheirPurpose"),
        migration!(timestamp: 1_809_355_169_340, name: "AddMonitorNoProbeCanCheckReason"),
        migration!(timestamp: 1_809_355_300_000, name: "JudgeWhatRealTimeDetectionRulesMissed"),
        migration!(timestamp: 1_809_356_000_000, name: "ChatAccountsAndWebhooksGetTheirRules"),
        migration!(timestamp: 1_809_356_948_000, name: "MarkStatusPageSubscribersAddedByTeam"),
        migration!(timestamp: 1_809_357_012_000, name: "ReadUploadedCertificateEndDatesAgain"),
        SqlMigration {
            timestamp: 1_809_357_017_078,
            name: "NameTheSizeOfFilesSentWithForms".to_string(),
            sql: include_str!("../migrations/1809357017078-NameTheSizeOfFilesSentWithForms.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_218_834,
            name: "AddSubscriberSendings".to_string(),
            sql: include_str!("../migrations/1809357218834-AddSubscriberSendings.sql").to_string(),
            non_transactional: true,
        },
        SqlMigration {
            timestamp: 1_809_357_367_000,
            name: "BindInfrastructureMonitorStepsAgain".to_string(),
            sql: include_str!(
                "../migrations/1809357367000-BindInfrastructureMonitorStepsAgain.sql"
            )
            .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_430_000,
            name: "AddBegunNotices".to_string(),
            sql: include_str!("../migrations/1809357430000-AddBegunNotices.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_435_000,
            name: "AddNoticeReaders".to_string(),
            sql: include_str!("../migrations/1809357435000-AddNoticeReaders.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_500_000,
            name: "VideoCallConnectionsSayHowTheySignIn".to_string(),
            sql: include_str!(
                "../migrations/1809357500000-VideoCallConnectionsSayHowTheySignIn.sql"
            )
            .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_600_000,
            name: "NetworkSitesAreWorkedOutOnceAfterAnUpdate".to_string(),
            sql: include_str!(
                "../migrations/1809357600000-NetworkSitesAreWorkedOutOnceAfterAnUpdate.sql"
            )
            .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_650_000,
            name: "AddThreatsWaitingForTheirCase".to_string(),
            sql: include_str!("../migrations/1809357650000-AddThreatsWaitingForTheirCase.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_700_000,
            name: "AddIncomingRequestLists".to_string(),
            sql: include_str!("../migrations/1809357700000-AddIncomingRequestLists.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_705_000,
            name: "NamePrivateRecordsByTheirNumber".to_string(),
            sql: include_str!("../migrations/1809357705000-NamePrivateRecordsByTheirNumber.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_710_000,
            name: "AddKeptValues".to_string(),
            sql: include_str!("../migrations/1809357710000-AddKeptValues.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_715_000,
            name: "EndOnCallTimeOfArchivedPolicies".to_string(),
            sql: include_str!("../migrations/1809357715000-EndOnCallTimeOfArchivedPolicies.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_720_000,
            name: "AddWorkflowApprovalsTable".to_string(),
            sql: include_str!("../migrations/1809357720000-AddWorkflowApprovalsTable.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_730_000,
            name: "AddCopiedValues".to_string(),
            sql: include_str!("../migrations/1809357730000-AddCopiedValues.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_740_000,
            name: "AddKeptMembers".to_string(),
            sql: include_str!("../migrations/1809357740000-AddKeptMembers.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_750_000,
            name: "AddWaitingTelemetry".to_string(),
            sql: include_str!("../migrations/1809357750000-AddWaitingTelemetry.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_755_000,
            name: "AddStoredTelemetry".to_string(),
            sql: include_str!("../migrations/1809357755000-AddStoredTelemetry.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_760_000,
            name: "AddChannelsOffToldToOwners".to_string(),
            sql: include_str!("../migrations/1809357760000-AddChannelsOffToldToOwners.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_770_000,
            name: "ListTheServicesOfAiTools".to_string(),
            sql: include_str!("../migrations/1809357770000-ListTheServicesOfAiTools.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_780_000,
            name: "KeepWhatLimitedDeletedResources".to_string(),
            sql: include_str!("../migrations/1809357780000-KeepWhatLimitedDeletedResources.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_790_000,
            name: "LeaveOthersOutOfStoredInsights".to_string(),
            sql: include_str!("../migrations/1809357790000-LeaveOthersOutOfStoredInsights.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_800_000,
            name: "AddWhatInsightsAreAbout".to_string(),
            sql: include_str!("../migrations/1809357800000-AddWhatInsightsAreAbout.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_357_805_000,
            name: "WriteWhatStoredInsightsAreAbout".to_string(),
            sql: include_str!("../migrations/1809357805000-WriteWhatStoredInsightsAreAbout.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_000_000,
            name: "RedactPromptsOfInvestigationsAndFixes".to_string(),
            sql: include_str!(
                "../migrations/1809358000000-RedactPromptsOfInvestigationsAndFixes.sql"
            )
            .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_050_000,
            name: "AddWorkflowSchedules".to_string(),
            sql: include_str!("../migrations/1809358050000-AddWorkflowSchedules.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_100_000,
            name: "NewRumApplicationsSendProductAnalyticsEvents".to_string(),
            sql: include_str!(
                "../migrations/1809358100000-NewRumApplicationsSendProductAnalyticsEvents.sql"
            )
            .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_200_000,
            name: "KeepPullRequestsOfConversationsPrivate".to_string(),
            sql: include_str!(
                "../migrations/1809358200000-KeepPullRequestsOfConversationsPrivate.sql"
            )
            .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_300_000,
            name: "AddBalanceRecharges".to_string(),
            sql: include_str!("../migrations/1809358300000-AddBalanceRecharges.sql").to_string(),
            non_transactional: false,
        },
    ];
    migrations.extend(newest_migrations());
    migrations
}

/// The end of [`rust_schema_migrations`], whose list is too long for one function.
fn newest_migrations() -> Vec<SqlMigration> {
    vec![
        SqlMigration {
            timestamp: 1_809_358_350_000,
            name: "KeepNamesPeopleGiveDataStores".to_string(),
            sql: include_str!("../migrations/1809358350000-KeepNamesPeopleGiveDataStores.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_400_000,
            name: "KeepOneConnectionPerChatTool".to_string(),
            sql: include_str!("../migrations/1809358400000-KeepOneConnectionPerChatTool.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_410_000,
            name: "DescribeFilesOfCustomFields".to_string(),
            sql: include_str!("../migrations/1809358410000-DescribeFilesOfCustomFields.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_420_000,
            name: "WriteDownDeletedProjects".to_string(),
            sql: include_str!("../migrations/1809358420000-WriteDownDeletedProjects.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_430_000,
            name: "ReadCloudConnectionsPutOffForTheirPlan".to_string(),
            sql: include_str!(
                "../migrations/1809358430000-ReadCloudConnectionsPutOffForTheirPlan.sql"
            )
            .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_440_000,
            name: "AddPlaybookWebhookSecrets".to_string(),
            sql: include_str!("../migrations/1809358440000-AddPlaybookWebhookSecrets.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_450_000,
            name: "AddMatchesToWriteAgain".to_string(),
            sql: include_str!("../migrations/1809358450000-AddMatchesToWriteAgain.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_470_000,
            name: "AddEmailsToAllUsers".to_string(),
            sql: include_str!("../migrations/1809358470000-AddEmailsToAllUsers.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_485_000,
            name: "FindTasksByWhatPeopleAddToThem".to_string(),
            sql: include_str!("../migrations/1809358485000-FindTasksByWhatPeopleAddToThem.sql")
                .to_string(),
            non_transactional: true,
        },
        SqlMigration {
            timestamp: 1_809_358_490_000,
            name: "WriteHowLongCallsLasted".to_string(),
            sql: include_str!("../migrations/1809358490000-WriteHowLongCallsLasted.sql")
                .to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_494_000,
            name: "KeepWhenIssuesOpened".to_string(),
            sql: include_str!("../migrations/1809358494000-KeepWhenIssuesOpened.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_530_000,
            name: "KeepItemsPeopleWroteOn".to_string(),
            sql: include_str!("../migrations/1809358530000-KeepItemsPeopleWroteOn.sql").to_string(),
            non_transactional: false,
        },
        SqlMigration {
            timestamp: 1_809_358_540_000,
            name: "KeepScrubRulesOfDeletedServices".to_string(),
            sql: include_str!("../migrations/1809358540000-KeepScrubRulesOfDeletedServices.sql")
                .to_string(),
            non_transactional: false,
        },
        migration!(timestamp: 1_809_358_560_000, name: "HandHostsBackToTelemetry"),
        migration!(timestamp: 1_809_358_570_000, name: "KeepMonitorsPeopleTurnedOff"),
        migration!(timestamp: 1_809_358_580_000, name: "EmptyWhatProjectsKeepNoLonger"),
        migration!(timestamp: 1_809_358_590_000, name: "NoteWhoJoinedWhileAChannelWasOff"),
        migration!(timestamp: 1_809_358_634_000, name: "RememberTheGroupsOfCostViews"),
        migration!(timestamp: 1_809_358_640_000, name: "EmptySettingsBesideConditions"),
        migration!(timestamp: 1_809_358_660_000, name: "KeepWhatProbesSetThemselves"),
        migration!(timestamp: 1_809_358_690_000, name: "NoteSuggestionsOfAiInsights"),
        migration!(timestamp: 1_809_358_720_000, name: "KeepSinceWhenFindingsNeedFixing"),
        migration!(timestamp: 1_809_358_750_000, name: "KeepWhoIsOnCallForEachPolicy"),
        migration!(timestamp: 1_809_358_760_000, name: "KeepRunsForNewSeverities"),
        migration!(timestamp: 1_809_358_770_000, name: "KeepCodeHostRepositoryIds"),
        migration!(timestamp: 1_809_358_780_000, name: "DropMcpAuditLog"),
        SqlMigration {
            timestamp: 1_809_358_790_000,
            name: "DropRedundantLeadingIndexes".to_string(),
            sql: include_str!("../migrations/1809358790000-DropRedundantLeadingIndexes.sql")
                .to_string(),
            non_transactional: true,
        },
        migration!(timestamp: 1_809_358_800_000, name: "EmptyVerifiedAuthenticatorSetupUrls"),
        SqlMigration {
            timestamp: 1_809_359_010_000,
            name: "PutMonitorsAtNetworkSites".to_string(),
            sql: include_str!("../migrations/1809359010000-PutMonitorsAtNetworkSites.sql")
                .to_string(),
            non_transactional: true,
        },
        migration!(timestamp: 1_809_359_020_000, name: "KeepWhoAcknowledgedRecords"),
        SqlMigration {
            timestamp: 1_809_359_021_000,
            name: "FindRecordsByWhoAcknowledgedThem".to_string(),
            sql: include_str!("../migrations/1809359021000-FindRecordsByWhoAcknowledgedThem.sql")
                .to_string(),
            non_transactional: true,
        },
        SqlMigration {
            timestamp: 1_809_359_030_000,
            name: "LetUserOverridesNameASchedule".to_string(),
            sql: include_str!("../migrations/1809359030000-LetUserOverridesNameASchedule.sql")
                .to_string(),
            non_transactional: true,
        },
        migration!(timestamp: 1_809_359_040_000, name: "LimitOnCallSmsAndCalls"),
        SqlMigration {
            timestamp: 1_809_359_041_000,
            name: "FindHeldPages".to_string(),
            sql: include_str!("../migrations/1809359041000-FindHeldPages.sql").to_string(),
            non_transactional: true,
        },
        SqlMigration {
            timestamp: 1_809_359_050_000,
            name: "LimitStatesToLabels".to_string(),
            sql: include_str!("../migrations/1809359050000-LimitStatesToLabels.sql").to_string(),
            non_transactional: true,
        },
        migration!(timestamp: 1_809_359_051_000, name: "LabelByMonitorType"),
        migration!(timestamp: 1_809_359_060_000, name: "LetSubscribersChooseReports"),
        SqlMigration {
            timestamp: 1_809_359_070_000,
            name: "KeepServiceHours".to_string(),
            sql: include_str!("../migrations/1809359070000-KeepServiceHours.sql").to_string(),
            non_transactional: true,
        },
        migration!(timestamp: 1_809_359_080_000, name: "AddTeamMembersWithoutInvitation"),
        migration!(timestamp: 1_809_359_100_000, name: "KeepPriorityAndLinkOfActionItems"),
        migration!(timestamp: 1_809_359_120_000, name: "KeepWhenHealthOfChecksChanged"),
        migration!(timestamp: 1_809_359_160_000, name: "KeepSinceWhenWorkflowsFail"),
        migration!(timestamp: 1_809_359_180_000, name: "KeepProblemsOfVSphereObjects"),
        migration!(timestamp: 1_809_359_190_000, name: "OwnersAndPrivacyByMonitorType"),
        migration!(timestamp: 1_809_359_195_000, name: "ForgetCookiesOfReceivedRequests"),
        SqlMigration {
            timestamp: 1_809_359_200_000,
            name: "ListRecordsOfAProjectByTime".to_string(),
            sql: include_str!("../migrations/1809359200000-ListRecordsOfAProjectByTime.sql")
                .to_string(),
            non_transactional: true,
        },
        SqlMigration {
            timestamp: 1_809_359_201_000,
            name: "FindAcknowledgedRecordsOfAProject".to_string(),
            sql: include_str!("../migrations/1809359201000-FindAcknowledgedRecordsOfAProject.sql")
                .to_string(),
            non_transactional: true,
        },
        migration!(timestamp: 1_809_359_205_000, name: "RenameReservedJsonKey"),
        migration!(timestamp: 1_809_359_210_000, name: "RemovePermissionsOfDeletedLabels"),
        migration!(timestamp: 1_809_359_215_000, name: "KeepWhoseKeysAre"),
        migration!(timestamp: 1_809_359_220_000, name: "KeepWhoseAddressNobodyProved"),
        migration!(timestamp: 1_809_359_222_000, name: "GlobalRecordsHaveNoProject"),
        SqlMigration {
            timestamp: 1_809_359_230_000,
            name: "NameTheProviderOfSsoConsents".to_string(),
            sql: include_str!("../migrations/1809359230000-NameTheProviderOfSsoConsents.sql")
                .to_string(),
            non_transactional: true,
        },
        migration!(timestamp: 1_809_359_240_000, name: "HideWhatPrivacyRulesMadePrivate"),
    ]
}

/// Whether the database keeps which of this server's own migrations it has.
async fn has_rust_migrations(conn: &mut PgConnection) -> Result<bool, PgError> {
    Ok(
        sqlx::query_scalar("SELECT to_regclass('public.ou_schema_migrations') IS NOT NULL")
            .fetch_one(conn)
            .await?,
    )
}

/// Since when this server, and no longer Node's, has written to the database: when the first of
/// its own migrations was applied. None where none was.
pub async fn first_rust_migration_at(pool: &PgPool) -> Result<Option<DateTime<Utc>>, PgError> {
    let mut conn = pool.acquire().await?;
    if !has_rust_migrations(&mut conn).await? {
        return Ok(None);
    }
    Ok(
        sqlx::query_scalar(r#"SELECT min("appliedAt") FROM public.ou_schema_migrations"#)
            .fetch_one(&mut *conn)
            .await?,
    )
}

/// The names of this release's own migrations the database has.
pub async fn applied_rust_migrations(conn: &mut PgConnection) -> Result<BTreeSet<String>, PgError> {
    if !has_rust_migrations(conn).await? {
        return Ok(BTreeSet::new());
    }
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name::text FROM public.ou_schema_migrations")
            .fetch_all(&mut *conn)
            .await?;
    Ok(names.into_iter().collect())
}

/// Applies the post-18.7.0 TypeORM migrations a database lacks, under the schema migration lock,
/// once `before_applying` has run: the names applied, and whether it ran.
pub async fn apply_pending_bridge_migrations(
    pool: &PgPool,
    baseline: &Baseline,
    schema_migrations: &[SqlMigration],
    options: MigrationOptions,
    before_applying: BeforeApplying<'_, '_>,
) -> Result<(Vec<String>, bool), PgError> {
    let lock_policy = options.lock_policy;
    {
        let mut conn = pool.acquire().await?;
        let state = inspect_database(&mut conn).await?;
        if pending_bridge_migrations(&state, baseline).is_empty() {
            return Ok((Vec::new(), false));
        }
    }

    let mut lock_conn = pool.acquire().await?.detach();
    acquire_advisory_lock(
        &mut lock_conn,
        SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
        lock_policy,
    )
    .await?;

    let result = async {
        let state = inspect_database(&mut lock_conn).await?;
        let pending_bridge = pending_bridge_migrations(&state, baseline);
        if pending_bridge.is_empty() {
            return Ok((Vec::new(), false));
        }
        let applied_rust = applied_rust_migrations(&mut lock_conn).await?;
        let all_pending: Vec<String> = pending_bridge
            .iter()
            .map(|bridge| bridge.name.to_string())
            .chain(
                schema_migrations
                    .iter()
                    .filter(|migration| !applied_rust.contains(&migration.name))
                    .map(|migration| migration.name.clone()),
            )
            .collect();
        before_applying(all_pending)
            .await
            .map_err(PgError::BeforeApplying)?;
        let applied = apply_bridge_migrations(&mut lock_conn, pool, baseline, options).await?;
        Ok((applied, true))
    }
    .await;

    release_advisory_lock(&mut lock_conn, SCHEMA_MIGRATION_ADVISORY_LOCK_ID).await;
    let _ = lock_conn.close().await;
    result
}

/// Brings a database an earlier release left - a restored backup's - to this release's schema,
/// as `oneuptime migrate` does: the post-18.7.0 TypeORM migrations it lacks, the baseline, then
/// [`rust_schema_migrations`]. Answers the migrations it applied.
pub fn run_release_migrations(pool: &PgPool) -> SendFuture<'_, Result<Vec<String>, PgError>> {
    Box::pin(async move {
        let baseline = Baseline::embedded()?;
        let migrations = rust_schema_migrations();
        let options = MigrationOptions::default();
        let nothing_first = |_: Vec<String>| -> SendFuture<'static, Result<(), String>> {
            Box::pin(std::future::ready(Ok(())))
        };
        let (mut applied, _) =
            apply_pending_bridge_migrations(pool, baseline, &migrations, options, &nothing_first)
                .await?;
        let report = run_schema_migrations_with(pool, baseline, &migrations, options).await?;
        applied.extend(report.applied);
        Ok(applied)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn rust_schema_migrations_are_ordered_unique_and_online_ddl_safe() {
        let migrations = rust_schema_migrations();
        let mut seen = BTreeSet::new();
        let mut last_ts = i64::MIN;
        for migration in &migrations {
            assert!(
                !migration.name.trim().is_empty(),
                "migration name must not be empty"
            );
            assert!(
                seen.insert(migration.name.as_str()),
                "duplicate Rust schema migration name: {}",
                migration.name
            );
            assert!(
                migration.timestamp >= last_ts,
                "Rust schema migration {} ({}) is out of timestamp order (previous {last_ts})",
                migration.name,
                migration.timestamp
            );
            last_ts = migration.timestamp;
            let violations = crate::validate_online_ddl(&migration.sql);
            assert!(
                violations.is_empty(),
                "Rust schema migration {} violates OnlineDdl rules: {violations:?}",
                migration.name
            );
            // PostgreSQL takes none of these inside a transaction.
            let sql = crate::sql_script::without_literals(&migration.sql).to_uppercase();
            assert!(
                migration.non_transactional || !sql.contains(" CONCURRENTLY "),
                "Rust schema migration {} works CONCURRENTLY: it has to be `non_transactional`",
                migration.name
            );
        }
    }

    /// Every SQL file in `migrations/` is applied: by the baseline, as one
    /// of the Node release's last migrations it holds, or by this registry.
    /// And everything this registry applies is a file there, by its name:
    /// `npm run update` and `oneuptime update` read the folder of the release
    /// they go to, to know whether it changes the database.
    #[test]
    fn every_migration_file_is_applied() -> Result<(), Box<dyn std::error::Error>> {
        let registered: BTreeSet<String> = rust_schema_migrations()
            .iter()
            .map(|migration| format!("{}-{}.sql", migration.timestamp, migration.name))
            .collect();
        let bridged: BTreeSet<String> = crate::baseline::BRIDGE_TYPEORM_MIGRATIONS
            .iter()
            .map(|bridge| {
                let name = bridge.name.trim_end_matches(|c: char| c.is_ascii_digit());
                format!("{}-{name}.sql", bridge.timestamp)
            })
            .collect();
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut files = BTreeSet::new();
        for file in std::fs::read_dir(folder)? {
            files.insert(file?.file_name().to_string_lossy().into_owned());
        }
        let applied: BTreeSet<String> = registered.union(&bridged).cloned().collect();
        assert_eq!(files, applied);
        Ok(())
    }
}

//! Live PostgreSQL execution tests covering all 17 Wave-3 access/files
//! migrations (`postgres_access_files.rs`) and all 7 keys/links migrations
//! (`postgres_keys_and_links.rs`).

use super::postgres_keys_and_links::{
    extract_legacy_snmp_v3_columns, parse_plaintext_api_key, rewrite_old_feed_attachment_links,
};
use super::{run_pre17_data_migration, MIGRATIONS_PRE17};
use crate::migrations_17x::{run_17x_data_migration, MIGRATIONS_17X};
use crate::test_support::{allow, migrated, refuse, TestResult};
use chrono::{Duration, Utc};
use ou_auth::default_notification_settings::DEFAULT_NOTIFICATION_SETTING_EVENTS;
use ou_db_pg::testing::UnreadableRows;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn seed_access_and_file_fixtures(
    pool: &PgPool,
    project_id: Uuid,
    member_id: Uuid,
    former_id: Uuid,
    team_id: Uuid,
) -> Result<(Uuid, Uuid, Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    // Permissions with legacy "Can" prefix
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission")
           VALUES ($1, 1, $2, $3, 'CanReadProject')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await?;

    let api_key_id = Uuid::new_v4();
    let plain_api_key = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey")
           VALUES ($1, 1, $2, 'Key1', 'key-1', $3, $4)"#,
    )
    .bind(api_key_id)
    .bind(project_id)
    .bind(Utc::now() + Duration::days(30))
    .bind(&plain_api_key)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "apiKeyId", "projectId", "permission")
           VALUES ($1, 1, $2, $3, 'CanReadIncident')"#,
    )
    .bind(Uuid::new_v4())
    .bind(api_key_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    // Member's existing incident-created owner setting (for SLA breached channel copy)
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" (
               "_id", "version", "projectId", "userId", "eventType",
               "alertByEmail", "alertBySMS", "alertBySlack"
           ) VALUES ($1, 1, $2, $3, 'Send incident created notification when I am the owner of the incident', true, true, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(member_id)
    .execute(pool)
    .await?;

    // Former member personal notification + project access rows
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" ("_id", "version", "projectId", "userId", "eventType", "alertByEmail")
           VALUES ($1, 1, $2, $3, 'When user is on-call roster', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(former_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode")
           VALUES ($1, 1, $2, $3, 'former@test.com', '123456')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(former_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "McpOAuthGrant" ("_id", "version", "projectId", "userId", "name", "clientId", "scope", "resource", "expiresAt")
           VALUES ($1, 1, $2, $3, 'Grant1', 'cli-1', 'read', 'https://app.test', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(former_id)
    .bind(Utc::now() + Duration::days(7))
    .execute(pool)
    .await?;

    // HashedString envelope secrets on ThreatIntelFeed, DataSource, UserWebhook
    let env_val = r#"{"_type":"HashedString","value":"plain-secret-123"}"#;
    sqlx::query(
        r#"INSERT INTO "ThreatIntelFeed" ("_id", "version", "projectId", "name", "apiToken", "basicAuthPassword")
           VALUES ($1, 1, $2, 'Feed1', $3, $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(env_val)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSource" ("_id", "version", "projectId", "name", "slug", "dataSourceType", "password", "apiToken")
           VALUES ($1, 1, $2, 'DS1', 'ds-1', 'Postgres', $3, $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(env_val)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserWebhook" ("_id", "version", "projectId", "userId", "name", "webhookUrl", "secret")
           VALUES ($1, 1, $2, $3, 'Hook1', 'https://hooks.example.com/a', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(member_id)
    .bind(env_val)
    .execute(pool)
    .await?;

    // A Slack and a Microsoft Teams account that were typed in, and a Slack account that was
    // signed in to (must survive)
    let slack_id = Uuid::new_v4();
    let teams_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSlack" ("_id", "version", "projectId", "userId") VALUES ($1, 1, $2, $3)"#,
    )
    .bind(slack_id)
    .bind(project_id)
    .bind(member_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserMicrosoftTeams" ("_id", "version", "projectId", "userId") VALUES ($1, 1, $2, $3)"#,
    )
    .bind(teams_id)
    .bind(project_id)
    .bind(member_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType", "userSlackId")
           VALUES ($1, 1, $2, $3, 'When on-call policy is executed', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(member_id)
    .bind(slack_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType", "userMicrosoftTeamsId")
           VALUES ($1, 1, $2, $3, 'When on-call policy is executed', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(member_id)
    .bind(teams_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId", "authToken", "workspaceUserId", "workspaceType", "miscData", "createdByUserId")
           VALUES
             ($1, 1, $2, $3, 't1', 'U1', 'Slack', '{"userId":"U1"}'::jsonb, $3),
             ($4, 1, $2, $3, 't2', 'U2', 'MicrosoftTeams', '{"userId":"U2"}'::jsonb, $3),
             ($5, 1, $2, $3, 't3', 'U3', 'Slack', '{"userId":"U3"}'::jsonb, NULL)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(member_id)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(pool)
    .await?;

    // Files & published/private/scheduled records for file visibility migrations
    let file_pub = Uuid::new_v4();
    let file_unshown = Uuid::new_v4();
    let file_priv = Uuid::new_v4();
    let file_future = Uuid::new_v4();
    for (fid, slug, tok, is_pub) in [
        (file_pub, "f-pub", "aabbcc01", false),
        (file_unshown, "f-unshown", "aabbcc02", true),
        (file_priv, "f-priv", "aabbcc03", true),
        (file_future, "f-future", "aabbcc04", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "File" ("_id", "version", "projectId", "file", "name", "fileType", "slug", "isPublic", "imageAccessToken")
               VALUES ($1, 1, $2, $3, $4, 'image/png', $4, $5, $6)"#,
        )
        .bind(fid)
        .bind(project_id)
        .bind(b"png".as_slice())
        .bind(slug)
        .bind(is_pub)
        .bind(tok)
        .execute(pool)
        .await?;
    }

    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_pub = Uuid::new_v4();
    let inc_priv = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Open', 'ak-open', '#ef4444', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'ak-sev1', '#ef4444', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "isVisibleOnStatusPage", "isPrivate", "description")
           VALUES
             ($1, 1, $2, 'PubInc', 'pub-inc', $3, $4, true, false, '![img](/file/image/access-token/aabbcc01)'),
             ($5, 1, $2, 'PrivInc', 'priv-inc', $3, $4, true, true, '![priv](/file/image/access-token/aabbcc03)')"#,
    )
    .bind(inc_pub)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .bind(inc_priv)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageAnnouncement" ("_id", "version", "projectId", "title", "showAnnouncementAt", "description")
           VALUES ($1, 1, $2, 'FutureAnn', $3, '![fut](/file/image/access-token/aabbcc04)')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(Utc::now() + Duration::days(2))
    .execute(pool)
    .await?;

    Ok((
        api_key_id,
        file_pub,
        file_unshown,
        file_priv,
        file_future,
        inc_pub,
    ))
}

#[tokio::test]
async fn pre17_access_files_and_keys_links_migrations_execute_end_to_end() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let project_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    let approver_id = Uuid::new_v4();
    let former_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'AccProj', 'acc-proj')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (uid, email, slug) in [
        (member_id, "mem@acc.test", "mem-acc"),
        (approver_id, "app@acc.test", "app-acc"),
        (former_id, "former@acc.test", "former-acc"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $3)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(slug)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'T', 't-acc')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for uid in [member_id, approver_id] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    let (api_key_id, file_pub, file_unshown, file_priv, file_future, inc_pub) =
        seed_access_and_file_fixtures(&pool, project_id, member_id, former_id, team_id).await?;

    // Seed keys & links fixtures: GlobalConfig.masterApiKey, IncidentFeed attachment link,
    // waiting IncidentPublicNote + PublicNoteApprovalStep, NetworkDevice legacy snmpV3Auth,
    // TelemetryIngestionKey + Monitor + Workflow plaintext presented keys.
    let master_plain = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "masterApiKey")
           VALUES ($1, 1, $2)
           ON CONFLICT ("_id") DO UPDATE SET "masterApiKey" = EXCLUDED."masterApiKey""#,
    )
    .bind(Uuid::nil())
    .bind(&master_plain)
    .execute(&pool)
    .await?;

    let note_id = Uuid::new_v4();
    let feed_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" ("_id", "version", "projectId", "incidentId", "feedInfoInMarkdown", "incidentFeedEventType", "displayColor")
           VALUES ($1, 1, $2, $3, $4, 'PublicNote', '#6b7280')"#,
    )
    .bind(feed_id)
    .bind(project_id)
    .bind(inc_pub)
    .bind(format!(
        "See [doc.pdf](/api/incident-public-note/attachment/{note_id}/{file_pub}) and [hidden.log](/api/incident-episode-internal-note/attachment/{note_id}/{file_pub})"
    ))
    .execute(&pool)
    .await?;

    let step_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "PublicNoteApprovalStep" ("_id", "version", "projectId", "eventType", "order")
           VALUES ($1, 1, $2, 'Incident', 1)"#,
    )
    .bind(step_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "PublicNoteApprovalStepUser" ("publicNoteApprovalStepId", "userId") VALUES ($1, $2)"#,
    )
    .bind(step_id)
    .bind(approver_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "PublicNoteApprovalStepTeam" ("publicNoteApprovalStepId", "teamId") VALUES ($1, $2)"#,
    )
    .bind(step_id)
    .bind(team_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentPublicNote" ("_id", "version", "projectId", "incidentId", "note", "isPublished", "approvalStatus", "approval")
           VALUES ($1, 1, $2, $3, 'Waiting note', false, 'WaitingForApproval', $4::jsonb)"#,
    )
    .bind(note_id)
    .bind(project_id)
    .bind(inc_pub)
    .bind(json!({
        "submittedAt": "2026-06-01T00:00:00.000Z",
        "submittedByUserId": member_id.to_string(),
        "approvals": []
    }))
    .execute(&pool)
    .await?;

    let dev_move = Uuid::new_v4();
    let dev_clear = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "snmpV3Auth", "snmpV3Username")
           VALUES
             ($1, 1, $2, 'SnmpMove', 'snmp-move', '10.0.1.1', $3::jsonb, NULL),
             ($4, 1, $2, 'SnmpClear', 'snmp-clear', '10.0.1.2', $3::jsonb, 'already-set')"#,
    )
    .bind(dev_move)
    .bind(project_id)
    .bind(json!({
        "username": "legacy-user",
        "securityLevel": "authPriv",
        "authProtocol": "SHA",
        "authKey": "ak-secret",
        "privProtocol": "AES",
        "privKey": "pk-secret"
    }))
    .bind(dev_clear)
    .execute(&pool)
    .await?;

    let ing_key_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "version", "projectId", "name", "secretKey")
           VALUES ($1, 1, $2, 'IngKey', $3)"#,
    )
    .bind(ing_key_id)
    .bind(project_id)
    .bind(Uuid::new_v4().to_string())
    .execute(&pool)
    .await?;

    let wf_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "webhookSecretKey", "incomingEmailSecretKey")
           VALUES ($1, 1, $2, 'Wf1', 'wf-1', 'PlainWebhookSecret', $3)"#,
    )
    .bind(wf_id)
    .bind(project_id)
    .bind(Uuid::new_v4().to_string())
    .execute(&pool)
    .await?;

    let migrations = [
        "RemoveCanFromPermissions",
        "AddOnCallNotificationForUsers",
        "AddShiftReminderNotificationSettingsForUsers",
        "RepairHashedStringEnvelopeSecrets",
        "AddIncomingCallMissedNotificationSettingsForUsers",
        "SetFileVisibilityFromPublishedRecords",
        "HideImagesOfPrivateIncidents",
        "HideImagesOfHiddenRecordNotes",
        "RemoveNotificationSettingsOfFormerMembers",
        "HideImagesOfScheduledAnnouncements",
        "RemoveProjectAccessOfFormerMembers",
        "RemoveChatAccountLinksNotMadeBySignIn",
        "RemoveNotificationSettingsOfNonMembers",
        "AddSecurityCaseNotificationSettingsForUsers",
        "AddSecurityCaseTargetAndTaskNotificationSettingsForUsers",
        "AddIncidentSlaBreachedNotificationSettingsForUsers",
        "RewriteFeedAttachmentLinks",
        "AddSecurityHuntNotificationSettingsForUsers",
        "RecordApproversAskedAboutWaitingPublicNotes",
        "HashMasterApiKey",
        "HashProjectApiKeys",
        "SwitchOffRulesLimitedOnlyToDeletedRecords",
        "MoveLegacySnmpV3AuthToColumns",
        "HashPresentedKeysForLookup",
    ];
    let unreadable = UnreadableRows::beside(&pool).await?;
    for name in migrations {
        run_pre17_data_migration(name, &pool, "enc-secret-1", None, None)
            .await
            .ok_or("expected Some")??;
    }
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());

    // Verify outcomes!
    let team_perm: String =
        sqlx::query_scalar(r#"SELECT "permission" FROM "TeamPermission" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(team_perm, "ReadProject");

    let sla_row = sqlx::query(
        r#"SELECT "alertByEmail", "alertBySMS", "alertBySlack"
           FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "userId" = $2
             AND "eventType" = 'Send notification when an incident I own misses an SLA deadline'"#,
    )
    .bind(project_id)
    .bind(member_id)
    .fetch_one(&pool)
    .await?;
    assert!(sla_row.try_get::<bool, _>("alertByEmail")?);
    assert!(sla_row.try_get::<bool, _>("alertBySMS")?);
    assert!(sla_row.try_get::<bool, _>("alertBySlack")?);

    let feed_tok: Option<String> =
        sqlx::query_scalar(r#"SELECT "apiToken" FROM "ThreatIntelFeed" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(feed_tok.as_deref(), Some("plain-secret-123"));

    // Files visibility: file_pub = true, unshown/priv/future = false
    for (fid, expected) in [
        (file_pub, true),
        (file_unshown, false),
        (file_priv, false),
        (file_future, false),
    ] {
        let is_pub: bool = sqlx::query_scalar(r#"SELECT "isPublic" FROM "File" WHERE "_id" = $1"#)
            .bind(fid)
            .fetch_one(&pool)
            .await?;
        assert_eq!(is_pub, expected, "file {fid} visibility mismatch");
    }

    // Former member rows cleaned; the chat account that was signed in to stays connected
    let former_grants: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "McpOAuthGrant" WHERE "userId" = $1"#)
            .bind(former_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(former_grants, 0);
    let kept_tokens: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "WorkspaceUserAuthToken" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(kept_tokens, 1);

    // Feed attachment link rewritten + unserved stripped
    let feed_md: String =
        sqlx::query_scalar(r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "_id" = $1"#)
            .bind(feed_id)
            .fetch_one(&pool)
            .await?;
    assert!(feed_md.contains(&format!("/attachment/{project_id}/{note_id}/{file_pub}")));
    assert!(!feed_md.contains("incident-episode-internal-note"));

    // PublicNoteApprovalRequest recorded for approver (2 rows: Notifications + Chat)
    let req_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "PublicNoteApprovalRequest" WHERE "noteId" = $1 AND "userId" = $2"#,
    )
    .bind(note_id)
    .bind(approver_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(req_count, 2);

    // Master & Project API keys hashed with 4-char hint
    let key_row = sqlx::query(r#"SELECT "apiKey", "apiKeyHint" FROM "ApiKey" WHERE "_id" = $1"#)
        .bind(api_key_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(key_row.try_get::<String, _>("apiKey")?.len(), 64);
    assert_eq!(
        key_row
            .try_get::<Option<String>, _>("apiKeyHint")?
            .map(|s| s.len()),
        Some(4)
    );

    // SNMPv3 moved on dev_move, cleared on dev_clear
    let snmp_moved = sqlx::query(
        r#"SELECT "snmpV3Username", "snmpV3Auth" FROM "NetworkDevice" WHERE "_id" = $1"#,
    )
    .bind(dev_move)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        snmp_moved
            .try_get::<Option<String>, _>("snmpV3Username")?
            .as_deref(),
        Some("legacy-user")
    );
    assert_eq!(snmp_moved.try_get::<Option<Value>, _>("snmpV3Auth")?, None);

    // Presented keys hashed
    let ing_hash: Option<String> = sqlx::query_scalar(
        r#"SELECT "secretKeyHash" FROM "TelemetryIngestionKey" WHERE "_id" = $1"#,
    )
    .bind(ing_key_id)
    .fetch_one(&pool)
    .await?;
    assert!(ing_hash.is_some());
    let wf_hash: Option<String> =
        sqlx::query_scalar(r#"SELECT "webhookSecretKeyHash" FROM "Workflow" WHERE "_id" = $1"#)
            .bind(wf_id)
            .fetch_one(&pool)
            .await?;
    assert!(wf_hash.is_some());

    // Cover waiting-note edge cases (is_asked_again when all steps already approved,
    // published+WaitingForApproval, Rejected skipped) AND refusal error-redaction paths!
    let note_all_approved = Uuid::new_v4();
    let note_rejected = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentPublicNote" ("_id", "version", "projectId", "incidentId", "note", "isPublished", "approvalStatus", "approval")
           VALUES
             ($1, 1, $2, $3, 'Re-ask note', true, 'WaitingForApproval', $4::jsonb),
             ($5, 1, $2, $3, 'Rejected note', false, 'Rejected', $4::jsonb)"#,
    )
    .bind(note_all_approved)
    .bind(project_id)
    .bind(inc_pub)
    .bind(json!({
        "submittedAt": "2026-06-02T00:00:00.000Z",
        "submittedByUserId": member_id.to_string(),
        "approvals": [{ "stepId": step_id.to_string() }]
    }))
    .bind(note_rejected)
    .execute(&pool)
    .await?;
    run_pre17_data_migration(
        "RecordApproversAskedAboutWaitingPublicNotes",
        &pool,
        "enc-secret-1",
        None,
        None,
    )
    .await
    .ok_or("expected Some")??;
    let asked_again: bool = sqlx::query_scalar(
        r#"SELECT "isAskedAgain" FROM "PublicNoteApprovalRequest"
           WHERE "noteId" = $1 AND "kind" = 'Notifications' LIMIT 1"#,
    )
    .bind(note_all_approved)
    .fetch_one(&pool)
    .await?;
    assert!(asked_again);

    // Trigger refusal paths for error logging + redact_error across keys/links & access_files.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "masterApiKey" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(Uuid::new_v4().to_string())
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "ApiKey" SET "apiKey" = $2 WHERE "_id" = $1"#)
        .bind(api_key_id)
        .bind(Uuid::new_v4().to_string())
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "NetworkDevice" SET "snmpV3Auth" = '{"username":"u2","authKey":"s1"}'::jsonb, "snmpV3Username" = NULL WHERE "_id" = $1"#,
    )
    .bind(dev_move)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "NetworkDevice" SET "snmpV3Auth" = '{}'::jsonb WHERE "_id" = $1"#)
        .bind(dev_clear)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "TelemetryIngestionKey" SET "secretKeyHash" = NULL WHERE "_id" = $1"#)
        .bind(ing_key_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" ("_id", "version", "projectId", "incidentId", "feedInfoInMarkdown", "incidentFeedEventType", "displayColor")
           VALUES ($1, 1, $2, $3, $4, 'PublicNote', '#6b7280')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(inc_pub)
    .bind(format!(
        "[f](/api/incident-public-note/attachment/{note_id}/{file_pub})"
    ))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId", "authToken", "workspaceUserId", "workspaceType", "miscData", "createdByUserId")
           VALUES ($1, 1, $2, $3, 't9', 'U9', 'Slack', '{"userId":"U9"}'::jsonb, $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(member_id)
    .execute(&pool)
    .await?;

    for (table, op, migration) in [
        ("GlobalConfig", "UPDATE", "HashMasterApiKey"),
        ("ApiKey", "UPDATE", "HashProjectApiKeys"),
        ("NetworkDevice", "UPDATE", "MoveLegacySnmpV3AuthToColumns"),
        (
            "TelemetryIngestionKey",
            "UPDATE",
            "HashPresentedKeysForLookup",
        ),
        ("IncidentFeed", "UPDATE", "RewriteFeedAttachmentLinks"),
        (
            "PublicNoteApprovalRequest",
            "INSERT",
            "RecordApproversAskedAboutWaitingPublicNotes",
        ),
        (
            "ThreatIntelFeed",
            "UPDATE",
            "RepairHashedStringEnvelopeSecrets",
        ),
        (
            "WorkspaceUserAuthToken",
            "DELETE",
            "RemoveChatAccountLinksNotMadeBySignIn",
        ),
    ] {
        refuse(&pool, table, op).await?;
        run_pre17_data_migration(migration, &pool, "enc-secret-1", None, None)
            .await
            .ok_or("expected Some")??;
        allow(&pool, table, op).await?;
    }

    // Pure edge cases for postgres_keys_and_links helpers
    assert_eq!(
        rewrite_old_feed_attachment_links("", &project_id.to_string()).1,
        0
    );
    assert_eq!(rewrite_old_feed_attachment_links("text", "bad-uuid").1, 0);
    assert_eq!(
        rewrite_old_feed_attachment_links(
            "[x](/api/incident-public-note/attachment/not-a-uuid/not-a-uuid)",
            &project_id.to_string()
        )
        .1,
        0
    );
    assert_eq!(
        rewrite_old_feed_attachment_links(
            &format!("[line1\nline2](/api/incident-episode-internal-note/attachment/{note_id}/{file_pub})"),
            &project_id.to_string()
        )
        .1,
        0
    );
    assert!(parse_plaintext_api_key("not-a-uuid").is_none());
    assert!(extract_legacy_snmp_v3_columns(&json!("not-obj"), None).is_none());
    assert!(extract_legacy_snmp_v3_columns(&json!({"username": "  "}), None).is_none());

    // Waiting note on ScheduledMaintenancePublicNote + IncidentEpisodePublicNote!
    let sm_state = Uuid::new_v4();
    let sm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sched', 'ak-sched', '#000', 1)"#,
    )
    .bind(sm_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
           VALUES ($1, 1, $2, 'Maint', 'ak-maint', $3, now(), now() + interval '1 hour')"#,
    )
    .bind(sm_id)
    .bind(project_id)
    .bind(sm_state)
    .execute(&pool)
    .await?;
    let sm_step = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "PublicNoteApprovalStep" ("_id", "version", "projectId", "eventType", "order")
           VALUES ($1, 1, $2, 'ScheduledMaintenance', 1)"#,
    )
    .bind(sm_step)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "PublicNoteApprovalStepUser" ("publicNoteApprovalStepId", "userId") VALUES ($1, $2)"#,
    )
    .bind(sm_step)
    .bind(approver_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenancePublicNote" ("_id", "version", "projectId", "scheduledMaintenanceId", "note", "isPublished", "approvalStatus", "approval")
           VALUES ($1, 1, $2, $3, 'Wait maint', false, 'WaitingForApproval', $4::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sm_id)
    .bind(json!({ "submittedAt": "2026-06-03T00:00:00.000Z", "approvals": [123, {"stepId": ""}] }))
    .execute(&pool)
    .await?;
    run_pre17_data_migration(
        "RecordApproversAskedAboutWaitingPublicNotes",
        &pool,
        "enc-secret-1",
        None,
        None,
    )
    .await
    .ok_or("expected Some")??;

    Ok(())
}

/// A chat account of the test below: whose it is, in which chat, and whether they signed in to it,
/// wrote the link through the API, or did both.
struct ChatAccount {
    of: Uuid,
    chat: &'static str,
    account: &'static str,
    signed_in: bool,
    typed: bool,
}

impl ChatAccount {
    /// The table of the notification methods made from accounts of this chat, the column with the
    /// account, and the column by which a rule uses such a method.
    fn method(&self) -> (&'static str, &'static str, &'static str) {
        match self.chat {
            "Slack" => ("UserSlack", "slackUserId", "userSlackId"),
            _ => (
                "UserMicrosoftTeams",
                "microsoftTeamsUserId",
                "userMicrosoftTeamsId",
            ),
        }
    }

    /// What the older releases stored about the account beside its ID: Slack's sign-in told them
    /// the ID alone, Microsoft's the name and the address too.
    fn details(&self) -> Value {
        match self.chat {
            "Slack" => json!({ "userId": self.account }),
            _ => json!({
                "userId": self.account,
                "displayName": "Mia Example",
                "email": "mia@acme.example.com",
            }),
        }
    }

    /// Stores its links as the older releases wrote them, a notification method made from it and
    /// a rule that uses the method. A sign-in wrote its link as OneUptime, so that link names
    /// nobody; one written through the API names who sent it.
    async fn store(&self, pool: &PgPool, project: Uuid) -> TestResult {
        for writer in [
            self.signed_in.then_some(None),
            self.typed.then_some(Some(self.of)),
        ]
        .into_iter()
        .flatten()
        {
            sqlx::query(
                r#"INSERT INTO "WorkspaceUserAuthToken"
                   ("_id", "version", "projectId", "userId", "authToken", "workspaceUserId",
                    "workspaceType", "miscData", "createdByUserId")
                   VALUES ($1, 1, $2, $3, 'a-token', $4, $5, $6, $7)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(self.of)
            .bind(self.account)
            .bind(self.chat)
            .bind(self.details())
            .bind(writer)
            .execute(pool)
            .await?;
        }
        let (table, account, used_by) = self.method();
        let method = Uuid::new_v4();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "userId", "{account}")
               VALUES ($1, 1, $2, $3, $4)"#
        )))
        .bind(method)
        .bind(project)
        .bind(self.of)
        .bind(self.account)
        .execute(pool)
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserNotificationRule"
               ("_id", "version", "projectId", "userId", "ruleType", "{used_by}")
               VALUES ($1, 1, $2, $3, 'When on-call policy is executed', $4)"#
        )))
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(self.of)
        .bind(method)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// How many links that a sign-in made, links that were typed in, methods and rules are left.
    async fn left(&self, pool: &PgPool) -> Result<[i64; 4], sqlx::Error> {
        let (table, account, used_by) = self.method();
        let (signed_in, typed, methods, rules) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT
                 (SELECT COUNT(*) FROM "WorkspaceUserAuthToken"
                  WHERE "userId" = $1 AND "workspaceUserId" = $2 AND "createdByUserId" IS NULL),
                 (SELECT COUNT(*) FROM "WorkspaceUserAuthToken"
                  WHERE "userId" = $1 AND "workspaceUserId" = $2 AND "createdByUserId" IS NOT NULL),
                 (SELECT COUNT(*) FROM "{table}" WHERE "userId" = $1 AND "{account}" = $2),
                 (SELECT COUNT(*) FROM "UserNotificationRule" AS "rule"
                  JOIN "{table}" AS "method" ON "method"."_id" = "rule"."{used_by}"
                  WHERE "method"."userId" = $1 AND "method"."{account}" = $2)"#
        )))
        .bind(self.of)
        .bind(self.account)
        .fetch_one(pool)
        .await?;
        Ok([signed_in, typed, methods, rules])
    }
}

/// Whoever signed in to Slack or Microsoft Teams stays connected by the upgrade, and goes on being
/// paged there. Only an account that was typed in through an old release's API is disconnected,
/// with the methods and the rules made from that one account.
#[tokio::test]
async fn an_account_somebody_signed_in_to_stays_connected_and_goes_on_being_paged() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', 'acme')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let [mia, ben] = [("mia", Uuid::new_v4()), ("ben", Uuid::new_v4())];
    for (name, id) in [mia, ben] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $3)"#,
        )
        .bind(id)
        .bind(format!("{name}@acme.example.com"))
        .bind(name)
        .execute(&pool)
        .await?;
    }
    let account = |of: (&str, Uuid), chat, account, signed_in, typed| ChatAccount {
        of: of.1,
        chat,
        account,
        signed_in,
        typed,
    };
    let accounts = [
        (account(mia, "Slack", "U1", true, false), [1, 0, 1, 1]),
        (
            account(mia, "MicrosoftTeams", "T1", true, false),
            [1, 0, 1, 1],
        ),
        (account(ben, "Slack", "U2", false, true), [0, 0, 0, 0]),
        (
            account(ben, "MicrosoftTeams", "T2", false, true),
            [0, 0, 0, 0],
        ),
        // What Ben has beside the account that was typed in is his.
        (account(ben, "Slack", "U3", true, false), [1, 0, 1, 1]),
        (account(ben, "Slack", "U4", true, true), [1, 0, 1, 1]),
        (
            account(ben, "MicrosoftTeams", "T4", true, true),
            [1, 0, 1, 1],
        ),
    ];
    for (account, _) in &accounts {
        account.store(&pool, project).await?;
    }

    // An upgrade that was cut short runs the step again.
    for _ in 0..2 {
        run_pre17_data_migration(
            "RemoveChatAccountLinksNotMadeBySignIn",
            &pool,
            "enc-secret-1",
            None,
            None,
        )
        .await
        .ok_or("expected Some")??;
    }

    for (account, left) in &accounts {
        assert_eq!(
            account.left(&pool).await?,
            *left,
            "links of a sign-in, typed links, methods and rules of {} {}",
            account.chat,
            account.account
        );
    }
    Ok(())
}

/// A notification that is newer than an installation starts for its people as it does for somebody
/// who joins a project today, whichever step of the upgrade brings it.
#[tokio::test]
async fn a_notification_that_an_upgrade_brings_is_switched_on_as_for_a_new_member() -> TestResult {
    let Some((_db, pool)) = migrated().await? else {
        return Ok(());
    };
    let member = Uuid::new_v4();
    sqlx::query(
        r#"WITH "project" AS (
               INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'Acme', 'acme')
               RETURNING "_id"
           ), "person" AS (
               INSERT INTO "User" ("_id", "version", "email", "slug")
               VALUES ($1, 1, 'mia@acme.example.com', 'mia')
           ), "team" AS (
               INSERT INTO "Team" ("version", "projectId", "name", "slug")
               SELECT 1, "_id", 'Members', 'members' FROM "project"
               RETURNING "_id", "projectId"
           )
           INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           SELECT 1, "projectId", "_id", $1, true FROM "team""#,
    )
    .bind(member)
    .execute(&pool)
    .await?;

    let steps = MIGRATIONS_PRE17
        .iter()
        .chain(MIGRATIONS_17X)
        .filter(|name| name.starts_with("Add") && name.ends_with("ForUsers"));
    for step in steps {
        let ran = match run_pre17_data_migration(step, &pool, "enc-secret-1", None, None).await {
            Some(ran) => ran,
            None => run_17x_data_migration(step, &pool, None, None)
                .await
                .ok_or("a step that nothing runs")?,
        };
        ran.map_err(|error| format!("{step}: {error}"))?;
    }

    let brought: Vec<(String, bool, bool)> = sqlx::query_as(
        r#"SELECT "eventType", "alertByEmail", "alertByPush"
           FROM "UserNotificationSetting" WHERE "userId" = $1"#,
    )
    .bind(member)
    .fetch_all(&pool)
    .await?;
    let reminders = brought
        .iter()
        .filter(|(event, ..)| event.contains("on-call shift"))
        .count();
    assert_eq!(reminders, 2, "{brought:?}");
    let other: Vec<_> = brought
        .iter()
        .filter(|(event, email, push)| {
            !email || *push != DEFAULT_NOTIFICATION_SETTING_EVENTS.contains(&(event.as_str(), true))
        })
        .collect();
    assert!(
        other.is_empty(),
        "not as for who joins a project today: {other:?}"
    );
    Ok(())
}

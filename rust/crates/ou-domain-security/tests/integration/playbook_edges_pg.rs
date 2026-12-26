//! Behavioral & edge-branch integration tests for `ou-domain-security` playbooks (`#16240`),
//! covering `respond`, `automate`, `actions`, `notify`, `data_store_response`, `address_blocks`,
//! `containment`, `targets`, `investigate`, and `lines`.

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany, WorkspaceMessaging,
    WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_domain_platform::security_case_ai_runs::AiStep;
use ou_domain_platform::security_data_hooks::security_block_rules::{
    Action as BlockAction, BlockDuration,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_playbook_one_step::{
    OneStepBlockRunRequest, OneStepBlockRunStarter,
};
use ou_domain_platform::security_protected_entities::ProtectedEntityRule;
use ou_domain_platform::security_signals::entities::{
    SecurityEntity, ENTITY_DATA_STORE, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_USER,
};
use ou_domain_security::playbook::action::PlaybookAction;
use ou_domain_security::playbook::actions::{execute, CaseRow, StepContext};
use ou_domain_security::playbook::address_blocks::{
    block as block_addresses, lift as lift_addresses, lift_one as lift_one_address,
    BlockAddressConfig, BlockStepRequest,
};
use ou_domain_security::playbook::automate::{ca_certificate_refusal, certificate_refusal_message};
use ou_domain_security::playbook::data_store_response::{
    get_case_data_store_keys, response_action_of,
};
use ou_domain_security::playbook::engine::{execute_run, move_run, Run};
use ou_domain_security::playbook::investigate::{formatted_date, ocsf_severity_name};
use ou_domain_security::playbook::lines::{
    ai_step, ai_step_failed, approval_requested, one_step, one_step_failed, playbook_cancelled,
    playbook_failed, playbook_finished, playbook_started, playbook_step, playbook_stopped,
    value_list, CaseValues, StepName,
};
use ou_domain_security::playbook::notify::{
    data_store_key_of_entity_value, get_case_data_store_keys as notify_store_keys,
    is_data_store_entity_value,
};
use ou_domain_security::playbook::respond::{
    build_evidence_note_markdown, build_runbook_inputs, build_runbook_step_executions,
    describe_runbook_refusal, distinct_values, get_evidence_window, EvidenceException,
    EvidenceReplay, RequestEvidence, RunbookStartRefusal,
};
use ou_domain_security::playbook::result::{
    RunStatus, StepStatus, Target, TargetReason, TargetState,
};
use ou_domain_security::playbook::run_hooks::{
    start_ai_step_run, start_one_step_run, EngineOneStepRunStarter, OneStepRunRequest,
    SecurityPlaybookRunHooks,
};
use ou_domain_security::playbook::step::{parse_steps, Step};
use ou_domain_security::playbook::targets::describe_target;
use ou_jobs::PgJobQueue;
use ou_markdown::FeedMarkdown;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::CertificateRefusal;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug)]
struct FlakyMailTransport {
    fail_to: Arc<Mutex<Vec<String>>>,
    sent: Arc<Mutex<Vec<EmailMessage>>>,
}

#[async_trait]
impl MailTransport for FlakyMailTransport {
    fn provider_name(&self) -> &'static str {
        "FlakyMail"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let recipient = message.to.as_str();
        let should_fail = self
            .fail_to
            .lock()
            .iter()
            .any(|addr| addr == "*" || addr == recipient);
        if should_fail {
            return Err(EmailError::Validation(format!(
                "SMTP timeout for {recipient}"
            )));
        }
        self.sent.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for FlakyMailTransport {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Self {
            fail_to: Arc::clone(&self.fail_to),
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Self {
            fail_to: Arc::clone(&self.fail_to),
            sent: Arc::clone(&self.sent),
        })
    }
}

#[derive(Debug, Default)]
struct NoopMessaging;

#[async_trait]
impl WorkspaceMessaging for NoopMessaging {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }
    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }
    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }
    async fn post_message(&self, _message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        Vec::new()
    }
    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}
    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }
    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}
    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}
    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}
    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}
    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }
    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
}

fn ctx_for<'a>(
    deps: &'a ExecutorDeps,
    run: &'a Run,
    step: &'a Step,
    case: &'a CaseRow,
) -> StepContext<'a> {
    StepContext {
        deps,
        run,
        case,
        step,
        number: 1,
        targets: None,
        ssrf_policy: None,
        containment_transport: None,
        clouds: None,
        code_tasks: None,
    }
}

fn step(action: PlaybookAction, cfg: Value) -> TestResult<Step> {
    let steps = parse_steps(Some(&json!([{
        "id": "s1",
        "action": action.as_str(),
        "config": cfg
    }])))
    .map_err(|e| format!("parse_steps({}): {e}", action.as_str()))?;
    steps
        .into_iter()
        .next()
        .ok_or_else(|| "expected one parsed step".into())
}

fn mk_target(
    entity_type: &str,
    value: &str,
    reason: TargetReason,
    state: TargetState,
    detail: Option<&str>,
    protected_by: Option<&str>,
    unvouched_proxy: Option<&str>,
) -> Target {
    Target {
        entity_type: entity_type.to_owned(),
        value: value.to_owned(),
        reason,
        state,
        detail: detail.map(str::to_owned),
        protected_by: protected_by.map(str::to_owned),
        unvouched_proxy: unvouched_proxy.map(str::to_owned),
        undone_at: None,
        undone_by_user_id: None,
    }
}

#[test]
fn pure_helpers_respond_automate_targets_investigate_and_lines() {
    // 1. respond.rs: describe_runbook_refusal all 6 variants
    for (refusal, needle) in [
        (RunbookStartRefusal::NotFound, "no longer exists"),
        (RunbookStartRefusal::TurnedOff, "turned off"),
        (RunbookStartRefusal::NoSteps, "no steps"),
        (
            RunbookStartRefusal::ProjectBlocked,
            "cannot run on their own",
        ),
        (RunbookStartRefusal::NotQueued, "could not queue"),
        (RunbookStartRefusal::ProductSwitchedOff, "Runbooks"),
    ] {
        let msg = describe_runbook_refusal(refusal, "Contain Host");
        assert!(msg.contains(needle), "{refusal:?}: {msg}");
    }

    // 2. respond.rs: build_runbook_inputs (protected user/host withheld, target chosen, dedup)
    let values = CaseValues {
        number: "SEC-42".into(),
        title: "Suspicious login".into(),
        priority: "High".into(),
        status: "New".into(),
        assignee: "Ana".into(),
        url: "https://oneuptime.test/c/1".into(),
        entities: "198.51.100.7".into(),
        detections: "3".into(),
    };
    let entities = vec![
        SecurityEntity {
            entity_type: ENTITY_USER.into(),
            value: "ceo@acme.test".into(),
        },
        SecurityEntity {
            entity_type: ENTITY_USER.into(),
            value: "bob@acme.test".into(),
        },
        SecurityEntity {
            entity_type: ENTITY_HOST.into(),
            value: "dc-01".into(),
        },
        SecurityEntity {
            entity_type: ENTITY_IP_ADDRESS.into(),
            value: "198.51.100.7".into(),
        },
        SecurityEntity {
            entity_type: ENTITY_IP_ADDRESS.into(),
            value: "198.51.100.7".into(),
        },
    ];
    let rules = vec![
        ProtectedEntityRule {
            entity_type: ENTITY_USER.into(),
            value: "ceo@acme.test".into(),
        },
        ProtectedEntityRule {
            entity_type: ENTITY_HOST.into(),
            value: "dc-01".into(),
        },
    ];
    let targets = vec![
        mk_target(
            ENTITY_USER,
            "ceo@acme.test",
            TargetReason::GroupedOn,
            TargetState::Protected,
            None,
            Some("ceo@acme.test"),
            None,
        ),
        mk_target(
            ENTITY_USER,
            "bob@acme.test",
            TargetReason::GroupedOn,
            TargetState::Proposed,
            None,
            None,
            None,
        ),
    ];
    let built = build_runbook_inputs("c1", &values, "IR", &entities, &targets, &rules);
    assert_eq!(built.withheld.len(), 2);
    assert_eq!(built.inputs["user"], json!("bob@acme.test"));
    assert_eq!(built.inputs["ips"], json!(["198.51.100.7"]));

    // 3. respond.rs: build_runbook_step_executions
    assert!(build_runbook_step_executions(None).is_empty());
    let execs = build_runbook_step_executions(Some(&json!([
        { "id": "a", "order": "2", "type": "Shell", "requireApproval": true },
        { "id": "a-approval", "order": 1.0, "type": "Shell", "requireApproval": true },
        { "id": "m", "order": 3, "type": "Manual", "requireApproval": true }
    ])));
    assert_eq!(execs.len(), 3);
    assert_eq!(
        execs[1]["step"]["requireApprovalBeforeRunning"],
        json!(true)
    );
    let execs_last = build_runbook_step_executions(Some(&json!([
        { "id": "last", "order": 1, "type": "Shell", "requireApproval": true },
        { "id": "last-approval", "order": 0, "type": "Manual" }
    ])));
    assert_eq!(execs_last.len(), 3);
    assert_eq!(execs_last[2]["step"]["id"], json!("last-approval-2"));
    let execs_anon = build_runbook_step_executions(Some(&json!([
        { "order": 0, "type": "Shell", "requireApproval": true }
    ])));
    assert_eq!(
        execs_anon[1]["step"]["id"],
        json!("approval-after-last-step")
    );

    // 4. respond.rs: get_evidence_window clamping + distinct_values + build_evidence_note_markdown
    let now = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).single();
    let Some(now) = now else {
        return;
    };
    let old_case = CaseRow {
        id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        number: String::new(),
        title: "Case".into(),
        description: String::new(),
        source: "DetectionRule".into(),
        grouping_key: String::new(),
        status_id: None,
        priority_id: None,
        entities: Vec::new(),
        detection_count: 1,
        assigned_to_user_id: None,
        assigned_to_team_id: None,
        incident_id: None,
        mitre_tactics: Vec::new(),
        mitre_techniques: Vec::new(),
        first_detected_at: Some(now - ChronoDuration::days(90)),
        last_detected_at: Some(now - ChronoDuration::hours(5)),
        created_at: None,
    };
    let (w_start, w_end) = get_evidence_window(&old_case, now);
    assert_eq!(w_end, now - ChronoDuration::hours(4));
    assert_eq!(w_start, w_end - ChronoDuration::days(30));
    assert_eq!(
        distinct_values([" a ", "", "a", "b", "c"], 2),
        vec!["a", "b"]
    );

    let dash = DashboardUrl::from_env(&EnvSource::from_pairs([(
        "DASHBOARD_URL",
        "https://dash.test",
    )]));
    let note = build_evidence_note_markdown(
        &dash,
        old_case.project_id,
        "",
        &[
            RequestEvidence {
                trace_id: "tr1".into(),
                span_id: "sp1".into(),
                session_id: "sess-1".into(),
                exception_fingerprint: String::new(),
                request_outcome: "Reached App".into(),
                message: "POST /login".into(),
                last_seen: Some(now),
            },
            RequestEvidence {
                trace_id: "tr2".into(),
                span_id: String::new(),
                session_id: String::new(),
                exception_fingerprint: String::new(),
                request_outcome: String::new(),
                message: String::new(),
                last_seen: None,
            },
        ],
        &[
            EvidenceReplay {
                session_id: "sess-1".into(),
                rum_application_id: Uuid::new_v4(),
                is_pinned: true,
            },
            EvidenceReplay {
                session_id: "sess-2".into(),
                rum_application_id: Uuid::new_v4(),
                is_pinned: false,
            },
        ],
        &[EvidenceException {
            id: Uuid::new_v4(),
            label: "TypeError: boom".into(),
        }],
    );
    assert!(note.as_str().contains("this case"));
    assert!(note.as_str().contains("spanId=sp1"));
    assert!(note.as_str().contains("kept past its retention"));
    assert!(note.as_str().contains("could not be kept"));
    assert!(note.as_str().contains("TypeError: boom"));

    // 5. automate.rs: ca_certificate_refusal & certificate_refusal_message
    assert!(ca_certificate_refusal("-----BEGIN RSA PRIVATE KEY-----\nabc").is_some());
    assert!(ca_certificate_refusal(&"A".repeat(70_000)).is_some());
    assert!(ca_certificate_refusal("not a cert").is_some());
    assert!(ca_certificate_refusal(
        "-----BEGIN CERTIFICATE-----\nnot-valid-b64\n-----END CERTIFICATE-----"
    )
    .is_some());
    assert!(ca_certificate_refusal("-----BEGIN CERTIFICATE-----\nunclosed").is_some());
    for (refusal, has_ca, needle) in [
        (
            CertificateRefusal::Untrusted,
            true,
            "not signed by the step's CA",
        ),
        (CertificateRefusal::Untrusted, false, "self-signed"),
        (CertificateRefusal::Expired, false, "expired"),
        (CertificateRefusal::NotYetValid, false, "not valid yet"),
        (CertificateRefusal::ForAnotherHost, false, "api.test"),
        (CertificateRefusal::NotVerified("E_CERT"), false, "E_CERT"),
    ] {
        assert!(certificate_refusal_message(refusal, "api.test", has_ca).contains(needle));
    }

    // 6. targets.rs: describe_target across every branch
    let base_target = mk_target(
        ENTITY_IP_ADDRESS,
        "198.51.100.9",
        TargetReason::GroupedOn,
        TargetState::Protected,
        Some("Office VPN."),
        Some("198.51.100.0/24"),
        None,
    );
    assert_eq!(describe_target(&base_target), "protected: Office VPN");
    let mut t2 = base_target.clone();
    t2.detail = None;
    assert_eq!(describe_target(&t2), "protected (matches 198.51.100.0/24)");
    t2.protected_by = None;
    assert_eq!(describe_target(&t2), "protected");
    t2.state = TargetState::LeftOut;
    assert_eq!(describe_target(&t2), "left out by the approver");
    t2.state = TargetState::Proposed;
    t2.unvouched_proxy = Some(String::new());
    assert!(describe_target(&t2).contains("can't name"));
    t2.unvouched_proxy = Some("10.0.0.5".into());
    assert!(describe_target(&t2).contains("10.0.0.5"));
    t2.unvouched_proxy = None;
    t2.reason = TargetReason::ThreatIntel;
    assert_eq!(describe_target(&t2), "known to threat intel");
    t2.reason = TargetReason::GroupedOn;
    assert_eq!(describe_target(&t2), "what the case is grouped on");

    // 7. investigate.rs + lines.rs + data_store_response.rs + notify.rs pure helpers
    for (id, name) in [
        (1, "Informational"),
        (2, "Low"),
        (3, "Medium"),
        (4, "High"),
        (5, "Critical"),
        (6, "Fatal"),
        (99, "Other"),
        (0, "Unknown"),
    ] {
        assert_eq!(ocsf_severity_name(id), name);
    }
    assert!(formatted_date(now).contains("UTC"));

    assert_eq!(value_list(&["a", "b"]).as_str(), "`a`, `b`");
    for trig in [
        "Case Opened",
        "Detection Added",
        "Triaged as Likely Malicious",
        "Manual",
    ] {
        assert!(playbook_started("PB", trig).as_str().contains("PB"));
    }
    assert!(playbook_cancelled("PB").as_str().contains("Cancelled"));
    assert!(playbook_finished("PB", 1, 2, 3)
        .as_str()
        .contains("failed and the run went on"));
    assert!(playbook_stopped("PB", 2, "")
        .as_str()
        .contains("as it says to"));
    assert!(playbook_stopped("PB", 2, "condition false")
        .as_str()
        .contains("condition false"));
    let sn = StepName {
        playbook: "PB",
        number: 1,
        title: "Block",
    };
    assert!(playbook_failed(sn).as_str().contains("Block"));
    assert!(playbook_step(sn, &FeedMarkdown::as_markdown("ok"))
        .as_str()
        .contains("ok"));
    assert!(one_step(&FeedMarkdown::as_markdown("did it"))
        .as_str()
        .contains("did it"));
    assert!(one_step_failed("Block").as_str().contains("did not finish"));
    assert!(
        ai_step("OneUptime AI", &FeedMarkdown::as_markdown("blocked"))
            .as_str()
            .contains("OneUptime AI")
    );
    assert!(ai_step_failed("OneUptime AI", "Block")
        .as_str()
        .contains("did not finish"));
    assert!(!approval_requested(sn, &[]).as_str().contains(" on "));
    assert!(approval_requested(sn, &["1.2.3.4".into()])
        .as_str()
        .contains("1.2.3.4"));

    assert!(response_action_of(PlaybookAction::BlockDataStorePublicAccess).is_some());
    assert!(response_action_of(PlaybookAction::RevokeDataStoreSharing).is_some());
    assert!(response_action_of(PlaybookAction::AddCaseNote).is_none());
    assert!(is_data_store_entity_value("data-store:s3://bucket"));
    assert!(!is_data_store_entity_value("data-store:"));
    assert_eq!(
        data_store_key_of_entity_value("DATA-STORE:s3://b"),
        "s3://b"
    );
    assert_eq!(data_store_key_of_entity_value("plain"), "");
    let ds_ents = vec![
        SecurityEntity {
            entity_type: ENTITY_DATA_STORE.into(),
            value: "data-store:s3://b1".into(),
        },
        SecurityEntity {
            entity_type: "Other".into(),
            value: "data-store:s3://b2".into(),
        },
        SecurityEntity {
            entity_type: ENTITY_USER.into(),
            value: "alice".into(),
        },
    ];
    assert_eq!(
        get_case_data_store_keys(&ds_ents),
        vec!["s3://b1", "s3://b2"]
    );
    assert_eq!(notify_store_keys(&ds_ents), vec!["s3://b1", "s3://b2"]);
}

#[tokio::test]
async fn live_pg_playbook_step_edges_status_notify_data_store_respond_automate_and_blocks(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
               "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.test', 587, 'sec@test', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType",
               "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort",
               "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "securityCaseNumberPrefix", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Edges', $2, 'SEC-', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("edges-{}", project.simple()))
    .execute(&pool)
    .await?;

    let new_status = Uuid::new_v4();
    let closed_status = Uuid::new_v4();
    let high_priority = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "isClosedStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $3, 'New', 'new', '#3b82f6', TRUE, FALSE, 1, NOW(), NOW()),
                  ($2, 1, $3, 'Closed', 'closed', '#10b981', FALSE, TRUE, 2, NOW(), NOW())"#,
    )
    .bind(new_status)
    .bind(closed_status)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isHighPriority", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'High', 'high', '#ef4444', TRUE, 2, NOW(), NOW())"#,
    )
    .bind(high_priority)
    .bind(project)
    .execute(&pool)
    .await?;

    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'SecOps', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project)
    .bind(format!("secops-{}", team_id.simple()))
    .execute(&pool)
    .await?;

    let ana = Uuid::new_v4();
    let ben = Uuid::new_v4();
    for (uid, name, email) in [
        (ana, "Ana Lee", "ana@edges.test"),
        (ben, "Ben Ito", "ben@edges.test"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "timezone", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, 'UTC', NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(email)
        .bind(format!("u-{}", uid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team_id)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix", "title", "source",
               "securityCaseStatusId", "securityCasePriorityId", "assignedToTeamId", "entities", "detectionCount", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 1, 'SEC-1', 'Edge Case', 'DetectionRule', $3, $4, $5, $6, 2, NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project)
    .bind(new_status)
    .bind(high_priority)
    .bind(team_id)
    .bind(json!([
        { "type": "IpAddress", "value": "198.51.100.44" },
        { "type": "DataStore", "value": "data-store:s3://missing-bucket" }
    ]))
    .execute(&pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    ou_domain_incidents::hooks::register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let messaging: Arc<dyn WorkspaceMessaging> = Arc::new(NoopMessaging);
    ou_domain_security::register_model_hooks(&mut hooks, Some(pool.clone()), messaging.clone())?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "playbook-edges-secret".to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));

    let fail_to = Arc::new(Mutex::new(Vec::<String>::new()));
    let sent = Arc::new(Mutex::new(Vec::<EmailMessage>::new()));
    let env = EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", "playbook-edges-secret"),
        ("DASHBOARD_URL", "https://dash.test"),
    ]);
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(FlakyMailTransport {
            fail_to: Arc::clone(&fail_to),
            sent: Arc::clone(&sent),
        }),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://dash.test/admin".to_owned(),
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(env)
    .with_mail_service(mail)
    .with_workspace_messaging(messaging);

    let case = ou_domain_security::playbook::actions::read_case(&deps, project, case_id)
        .await?
        .ok_or("case missing")?;
    let run = Run {
        id: Uuid::new_v4(),
        project_id: project,
        case_id,
        playbook_name: "Edge Playbook".into(),
        trigger: "Manual".into(),
        triggered_by_user_id: Some(ana),
        automatic_response_policy_id: None,
        is_one_step: false,
    };

    // 1. SetCasePriority already-set skip & missing priority fail; SetCaseStatus closing with Undetermined + missing
    let s_same_prio = step(
        PlaybookAction::SetCasePriority,
        json!({ "priorityId": high_priority }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_same_prio, &case))
            .await
            .status,
        StepStatus::Skipped
    );
    let s_bad_prio = step(
        PlaybookAction::SetCasePriority,
        json!({ "priorityId": Uuid::new_v4() }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_bad_prio, &case))
            .await
            .status,
        StepStatus::Failed
    );

    let s_same_st = step(
        PlaybookAction::SetCaseStatus,
        json!({ "statusId": new_status }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_same_st, &case))
            .await
            .status,
        StepStatus::Skipped
    );
    let s_bad_st = step(
        PlaybookAction::SetCaseStatus,
        json!({ "statusId": Uuid::new_v4() }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_bad_st, &case))
            .await
            .status,
        StepStatus::Failed
    );
    let s_close = step(
        PlaybookAction::SetCaseStatus,
        json!({ "statusId": closed_status }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_close, &case)).await.status,
        StepStatus::Succeeded
    );
    let verdict: Option<String> =
        sqlx::query_scalar(r#"SELECT "verdict" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(case_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(verdict.as_deref(), Some("Undetermined"));

    // 2. AddCaseTasks with missing/non-member assignee + duplicate skip; AddCaseLabels empty skip
    let s_tasks = step(
        PlaybookAction::AddCaseTasks,
        json!({ "tasks": ["Triage logs"], "assigneeUserId": Uuid::new_v4() }),
    )?;
    let task_out = execute(&ctx_for(&deps, &run, &s_tasks, &case)).await;
    assert_eq!(task_out.status, StepStatus::Succeeded);
    assert!(task_out
        .summary
        .as_str()
        .contains("no longer in the project"));
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_tasks, &case)).await.status,
        StepStatus::Skipped
    );

    let s_labels = step(
        PlaybookAction::AddCaseLabels,
        json!({ "labelIds": [Uuid::new_v4()] }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_labels, &case))
            .await
            .status,
        StepStatus::Skipped
    );

    // 3. EmailPeople: nobody -> fail; partial failure -> succeeded with details; total failure -> fail
    let s_no_mail = step(
        PlaybookAction::EmailPeople,
        json!({ "userIds": [Uuid::new_v4()], "message": "Hi" }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_no_mail, &case))
            .await
            .status,
        StepStatus::Failed
    );

    let s_mail = step(
        PlaybookAction::EmailPeople,
        json!({ "userIds": [ana], "teamIds": [team_id], "message": "Case {{caseNumber}} for {{caseAssignee}}" }),
    )?;
    *fail_to.lock() = vec!["ben@edges.test".into()];
    let partial = execute(&ctx_for(&deps, &run, &s_mail, &case)).await;
    assert_eq!(partial.status, StepStatus::Succeeded);
    assert!(partial.summary.as_str().contains("1 could not be emailed"));
    assert!(partial.details.is_some());

    *fail_to.lock() = vec!["*".into()];
    let all_fail = execute(&ctx_for(&deps, &run, &s_mail, &case)).await;
    assert_eq!(all_fail.status, StepStatus::Failed);
    assert!(all_fail
        .error
        .as_deref()
        .is_some_and(|e| e.contains("No email was sent")));
    fail_to.lock().clear();

    // 4. PostStatusPageAnnouncement: missing page fail + real page with notifySubscribers=true
    let s_sp_miss = step(
        PlaybookAction::PostStatusPageAnnouncement,
        json!({ "statusPageIds": [Uuid::new_v4()], "announcementTitle": "T", "announcementDescription": "D" }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_sp_miss, &case))
            .await
            .status,
        StepStatus::Failed
    );
    let sp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Public Status', $3, NOW(), NOW())"#,
    )
    .bind(sp_id)
    .bind(project)
    .bind(format!("sp-{}", sp_id.simple()))
    .execute(&pool)
    .await?;
    let s_sp_ok = step(
        PlaybookAction::PostStatusPageAnnouncement,
        json!({ "statusPageIds": [sp_id], "announcementTitle": "Investigating", "announcementDescription": "Looking into it", "notifySubscribers": true }),
    )?;
    let sp_out = execute(&ctx_for(&deps, &run, &s_sp_ok, &case)).await;
    assert_eq!(sp_out.status, StepStatus::Succeeded);
    assert!(sp_out
        .details
        .as_ref()
        .is_some_and(|d| d.as_str().contains("are being notified")));

    // 5. RunRunbook: missing + empty steps; PreserveEvidence without ClickHouse; FixWithAi without CH
    let s_rb_miss = step(
        PlaybookAction::RunRunbook,
        json!({ "runbookId": Uuid::new_v4() }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_rb_miss, &case))
            .await
            .status,
        StepStatus::Failed
    );
    let empty_rb = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "steps", "isEnabled", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Empty RB', $3, '[]'::jsonb, TRUE, NOW(), NOW())"#,
    )
    .bind(empty_rb)
    .bind(project)
    .bind(format!("rb-{}", empty_rb.simple()))
    .execute(&pool)
    .await?;
    let s_rb_empty = step(PlaybookAction::RunRunbook, json!({ "runbookId": empty_rb }))?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_rb_empty, &case))
            .await
            .status,
        StepStatus::Failed
    );

    let s_ev = step(PlaybookAction::PreserveEvidence, json!({}))?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_ev, &case)).await.status,
        StepStatus::Skipped
    );
    let s_fix = step(PlaybookAction::FixWithAi, json!({}))?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_fix, &case)).await.status,
        StepStatus::Skipped
    );

    // 6. NotifyDataStoreOwners & DataStoreResponse: missing store, unowned store, publicByDesign
    let s_dso = step(
        PlaybookAction::NotifyDataStoreOwners,
        json!({ "message": "Check {{caseTitle}}" }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_dso, &case)).await.status,
        StepStatus::Skipped
    );
    let s_bpa = step(PlaybookAction::BlockDataStorePublicAccess, json!({}))?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_bpa, &case)).await.status,
        StepStatus::Skipped
    );
    let s_rds = step(PlaybookAction::RevokeDataStoreSharing, json!({}))?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_rds, &case)).await.status,
        StepStatus::Skipped
    );

    let ds1 = Uuid::new_v4();
    let ds2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "isPublicByDesign", "createdAt", "updatedAt")
           VALUES ($1, 1, $3, 'Public Assets', 's3://pub-bucket', 'AWS S3 Bucket', 'AWS', TRUE, NOW(), NOW()),
                  ($2, 1, $3, '', 's3://unowned-bucket', 'AWS S3 Bucket', 'AWS', FALSE, NOW(), NOW())"#,
    )
    .bind(ds1)
    .bind(ds2)
    .bind(project)
    .execute(&pool)
    .await?;
    let mut ds_case = case.clone();
    ds_case.entities = vec![
        SecurityEntity {
            entity_type: ENTITY_DATA_STORE.into(),
            value: "data-store:s3://pub-bucket".into(),
        },
        SecurityEntity {
            entity_type: ENTITY_DATA_STORE.into(),
            value: format!("data-store:{ds2}"),
        },
    ];
    let dso_unowned = execute(&ctx_for(&deps, &run, &s_dso, &ds_case)).await;
    assert_eq!(dso_unowned.status, StepStatus::Skipped);
    assert!(dso_unowned.summary.as_str().contains("2 data stores"));
    let bpa_out = execute(&ctx_for(&deps, &run, &s_bpa, &ds_case)).await;
    assert!(bpa_out
        .details
        .as_ref()
        .is_some_and(|d| d.as_str().contains("public by design")));

    // 7. Containment missing connectionId + empty targets skipped
    let s_cont_empty = step(
        PlaybookAction::SuspendOktaUser,
        json!({ "connectionId": Uuid::new_v4() }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_cont_empty, &case))
            .await
            .status,
        StepStatus::Skipped
    );

    // 8. Automate: RunWorkflow missing workflow + SendWebhook bad CA cert + blocked project
    let s_wf_miss = step(
        PlaybookAction::RunWorkflow,
        json!({ "workflowId": Uuid::new_v4() }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_wf_miss, &case))
            .await
            .status,
        StepStatus::Failed
    );
    let mut s_wh_ca = step(
        PlaybookAction::SendWebhook,
        json!({ "url": "https://webhook.example/hook?key=secret123" }),
    )?;
    s_wh_ca.config.insert(
        "caCertificate".into(),
        json!("-----BEGIN PRIVATE KEY-----\nabc"),
    );
    let wh_ca_out = execute(&ctx_for(&deps, &run, &s_wh_ca, &case)).await;
    assert_eq!(wh_ca_out.status, StepStatus::Failed);
    assert!(!wh_ca_out
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("secret123"));

    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = TRUE WHERE "_id" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    let s_wh_blk = step(
        PlaybookAction::SendWebhook,
        json!({ "url": "https://webhook.example/hook" }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_wh_blk, &case))
            .await
            .status,
        StepStatus::Failed
    );
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = FALSE WHERE "_id" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;

    // 9. Address blocks: invalid IP refused, valid IP created with no destinations, duplicate AlreadyBlocked, then lift
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" ("_id", "version", "projectId", "securityCaseId", "playbookName", "status", "trigger", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Edge Playbook', 'Running', 'Manual', NOW(), NOW())"#,
    )
    .bind(run.id)
    .bind(project)
    .bind(case_id)
    .execute(&pool)
    .await?;
    let blk_req = BlockStepRequest {
        project_id: project,
        run_id: run.id,
        security_case_id: case_id,
        reason: Some("Edge block"),
        config: BlockAddressConfig {
            block_action: BlockAction::Block,
            duration: BlockDuration::OneHour,
        },
        targets: vec![
            mk_target(
                ENTITY_IP_ADDRESS,
                "not-an-ip",
                TargetReason::GroupedOn,
                TargetState::Proposed,
                None,
                None,
                None,
            ),
            mk_target(
                ENTITY_IP_ADDRESS,
                "198.51.100.44",
                TargetReason::GroupedOn,
                TargetState::Proposed,
                None,
                None,
                None,
            ),
        ],
        person_id: Some(ana),
        automatic_response: None,
        source: None,
        ssrf_policy: None,
        transport: None,
    };
    let blk_res = block_addresses(&deps, blk_req.clone()).await;
    assert_eq!(blk_res.status, StepStatus::Failed);
    let blk_targets = blk_res.targets.as_ref().ok_or("expected block targets")?;
    assert_eq!(blk_targets[0].state, TargetState::Failed);
    assert!(blk_targets[1]
        .detail
        .as_deref()
        .is_some_and(|d| d.contains("nothing enforces your blocklist")));
    let blk_dup = block_addresses(&deps, blk_req).await;
    let dup_targets = blk_dup.targets.as_ref().ok_or("expected dup targets")?;
    assert_eq!(dup_targets[1].state, TargetState::AlreadyDone);

    let lift_res = lift_addresses(
        &deps,
        project,
        vec![mk_target(
            ENTITY_IP_ADDRESS,
            "198.51.100.44",
            TargetReason::GroupedOn,
            TargetState::Proposed,
            None,
            None,
            None,
        )],
        Some("Lifted in edge test"),
    )
    .await;
    assert_eq!(lift_res.status, StepStatus::Succeeded);

    // 10. Investigate: CheckThreatIntel & LookUpEntityActivity on empty entities skip
    let mut empty_case = case.clone();
    empty_case.entities.clear();
    let s_ti = step(PlaybookAction::CheckThreatIntel, json!({}))?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_ti, &empty_case))
            .await
            .status,
        StepStatus::Skipped
    );
    let s_act = step(PlaybookAction::LookUpEntityActivity, json!({}))?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_act, &empty_case))
            .await
            .status,
        StepStatus::Skipped
    );

    // 11. lift_one edges: invalid IP, active covering CIDR refusal, not blocked, and exact lift.
    let root_props = InteractionProps::root();
    let bad_lift = lift_one_address(&deps, project, "not-an-ip", &root_props, None, None).await;
    assert_eq!(bad_lift.state, TargetState::NotFound);

    let none_lift =
        lift_one_address(&deps, project, "198.51.100.77", &root_props, None, None).await;
    assert_eq!(none_lift.state, TargetState::AlreadyDone);

    sqlx::query(
        r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "value", "indicatorType", "state", "action", "reach", "source", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, '198.51.100.0/24', 'IpRange', 'Active', 'Block', 'Edge', 'Manual', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(&pool)
    .await?;
    let cidr_lift =
        lift_one_address(&deps, project, "198.51.100.77", &root_props, None, None).await;
    assert_eq!(cidr_lift.state, TargetState::Failed);
    assert!(cidr_lift
        .detail
        .contains("blocked by the range 198.51.100.0/24"));

    sqlx::query(
        r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "value", "indicatorType", "state", "action", "reach", "source", "securityPlaybookRunId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, '203.0.113.55', 'IpAddress', 'Active', 'Block', 'Edge', 'Playbook', $3, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(run.id)
    .execute(&pool)
    .await?;
    let exact_lift = lift_one_address(
        &deps,
        project,
        "203.0.113.55",
        &root_props,
        Some("Verified false positive"),
        Some(run.id),
    )
    .await;
    assert_eq!(exact_lift.state, TargetState::Done);
    assert_eq!(exact_lift.detail, "lifted");

    // 12. Execute BlockAddress (one-step with automatic_response_policy_id) & LiftAddressBlock
    //     with trigger = "OneUptime AI" (select_targets path + AI lift reason).
    let mut ai_run = run.clone();
    ai_run.trigger = "OneUptime AI".into();
    ai_run.is_one_step = true;
    let mut ip_case = case.clone();
    ip_case.grouping_key = "entity:203.0.113.99".into();
    ip_case.entities = vec![SecurityEntity {
        entity_type: ENTITY_IP_ADDRESS.into(),
        value: "203.0.113.99".into(),
    }];
    let s_blk_exec = step(
        PlaybookAction::BlockAddress,
        json!({ "blockAction": "Block", "duration": "OneHour" }),
    )?;
    let blk_exec_out = execute(&ctx_for(&deps, &ai_run, &s_blk_exec, &ip_case)).await;
    assert_eq!(blk_exec_out.status, StepStatus::Failed);
    assert!(blk_exec_out
        .error
        .as_deref()
        .is_some_and(|e| e.contains("Not enforced anywhere")));
    assert_eq!(
        blk_exec_out
            .targets
            .as_ref()
            .and_then(|t| t.first())
            .map(|t| t.state),
        Some(TargetState::Done)
    );
    let s_lift_exec = step(PlaybookAction::LiftAddressBlock, json!({}))?;
    let lift_exec_out = execute(&ctx_for(&deps, &ai_run, &s_lift_exec, &ip_case)).await;
    assert_eq!(lift_exec_out.status, StepStatus::Succeeded);

    // 13. NotifyDataStoreOwners: owned store (2 owners -> 1 succeeds + 1 fails -> partial; then 1
    //     failing owner -> total failure), plus empty entities & missing store skips.
    let s_dso_exec = step(
        PlaybookAction::NotifyDataStoreOwners,
        json!({ "message": "Check {{caseNumber}}" }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &run, &s_dso_exec, &empty_case))
            .await
            .status,
        StepStatus::Skipped
    );
    sqlx::query(
        r#"INSERT INTO "DataStoreOwnerUser" ("_id", "version", "projectId", "dataStoreId", "userId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW()), ($5, 1, $2, $3, $6, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(ds1)
    .bind(ana)
    .bind(Uuid::new_v4())
    .bind(ben)
    .execute(&pool)
    .await?;
    *fail_to.lock() = vec!["ben@edges.test".into()];
    let dso_partial = execute(&ctx_for(&deps, &run, &s_dso_exec, &ds_case)).await;
    assert_eq!(dso_partial.status, StepStatus::Succeeded);
    assert!(dso_partial
        .summary
        .as_str()
        .contains("could not be emailed"));
    assert!(dso_partial
        .details
        .as_ref()
        .is_some_and(|d| d.as_str().contains("Not emailed:")));

    // Delete Ana's ownership so only failing Ben remains -> total failure.
    sqlx::query(r#"DELETE FROM "DataStoreOwnerUser" WHERE "dataStoreId" = $1 AND "userId" = $2"#)
        .bind(ds1)
        .bind(ana)
        .execute(&pool)
        .await?;
    let dso_fail = execute(&ctx_for(&deps, &run, &s_dso_exec, &ds_case)).await;
    assert_eq!(dso_fail.status, StepStatus::Failed);
    assert!(dso_fail
        .error
        .as_deref()
        .is_some_and(|e| e.contains("No email was sent.")));
    fail_to.lock().clear();

    // 14. RunWorkflow: disabled workflow, non-webhook trigger, HTTP 500 JSON failure, and HTTP 200 success.
    let wf_disabled = Uuid::new_v4();
    let wf_manual = Uuid::new_v4();
    let wf_live = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled", "triggerId", "webhookSecretKey", "createdAt", "updatedAt")
           VALUES
             ($1, 1, $4, 'Disabled WF', 'disabled-wf', FALSE, 'webhook', 'wf-secret-1', NOW(), NOW()),
             ($2, 1, $4, 'Manual WF', 'manual-wf', TRUE, 'manual', 'wf-secret-2', NOW(), NOW()),
             ($3, 1, $4, 'Live Webhook WF', 'live-wf', TRUE, 'webhook', 'wf-secret-live-999', NOW(), NOW())"#,
    )
    .bind(wf_disabled)
    .bind(wf_manual)
    .bind(wf_live)
    .bind(project)
    .execute(&pool)
    .await?;

    let s_wf_dis = step(
        PlaybookAction::RunWorkflow,
        json!({ "workflowId": wf_disabled.to_string() }),
    )?;
    let out_wf_dis = execute(&ctx_for(&deps, &run, &s_wf_dis, &case)).await;
    assert_eq!(out_wf_dis.status, StepStatus::Failed);
    assert!(out_wf_dis
        .error
        .as_deref()
        .is_some_and(|e| e.contains("is disabled")));

    let s_wf_man = step(
        PlaybookAction::RunWorkflow,
        json!({ "workflowId": wf_manual.to_string() }),
    )?;
    let out_wf_man = execute(&ctx_for(&deps, &run, &s_wf_man, &case)).await;
    assert_eq!(out_wf_man.status, StepStatus::Failed);
    assert!(out_wf_man
        .error
        .as_deref()
        .is_some_and(|e| e.contains("Webhook trigger")));

    let wf_listener = TcpListener::bind("127.0.0.1:0").await?;
    let wf_port = wf_listener.local_addr()?.port();
    let wf_server = tokio::spawn(async move {
        for status_and_body in [
            (
                "500 Internal Server Error",
                r#"{"message":"workflow queue full"}"#,
            ),
            ("200 OK", r#"{"ok":true}"#),
        ] {
            if let Ok((mut stream, _)) = wf_listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status_and_body.0,
                    status_and_body.1.len(),
                    status_and_body.1
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        }
    });
    let mut deps_wf = deps.clone();
    deps_wf.env = Arc::new(EnvSource::from_pairs([
        ("SERVER_APP_HOSTNAME", "127.0.0.1"),
        ("APP_PORT", &wf_port.to_string()),
    ]));
    let s_wf_live = step(
        PlaybookAction::RunWorkflow,
        json!({ "workflowId": wf_live.to_string() }),
    )?;
    let out_wf_500 = execute(&ctx_for(&deps_wf, &run, &s_wf_live, &case)).await;
    assert_eq!(out_wf_500.status, StepStatus::Failed);
    assert!(out_wf_500
        .error
        .as_deref()
        .is_some_and(|e| e.contains("workflow queue full")));
    let out_wf_200 = execute(&ctx_for(&deps_wf, &run, &s_wf_live, &case)).await;
    assert_eq!(out_wf_200.status, StepStatus::Succeeded);
    assert!(out_wf_200.summary.as_str().contains("Live Webhook WF"));
    let _ = wf_server.await;

    // 15. PreserveEvidence with a SecurityDetection row when ClickHouse is None records unreachable detail.
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" ("_id", "version", "projectId", "securityCaseId", "title", "source", "fingerprint", "ruleName", "eventUid", "firstSeenAt", "lastSeenAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Edge Detection', 'Detection Rule', 'fp-edge-1', 'Edge Rule', 'ev-edge-1', NOW(), NOW(), NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(case_id)
    .execute(&pool)
    .await?;
    let s_ev2 = step(PlaybookAction::PreserveEvidence, json!({}))?;
    let ev2_out = execute(&ctx_for(&deps, &run, &s_ev2, &case)).await;
    assert_eq!(ev2_out.status, StepStatus::Skipped);
    assert!(ev2_out.details.as_ref().is_some_and(|d| d
        .as_str()
        .contains("Security event storage is not reachable")));

    assert!(find_table("SecurityBlock").is_some());
    Ok(())
}

#[tokio::test]
async fn live_pg_engine_run_hooks_escalate_containment_and_block_edges() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "securityCaseNumberPrefix", "createdAt", "updatedAt")
           VALUES ($1, 1, 'EngineEdges', $2, 'SEC-', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("eng-edges-{}", project.simple()))
    .execute(&pool)
    .await?;

    let new_status = Uuid::new_v4();
    let high_priority = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "isClosedStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'New', 'new', '#3b82f6', TRUE, FALSE, 1, NOW(), NOW())"#,
    )
    .bind(new_status)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isHighPriority", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'High', 'high', '#ef4444', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(high_priority)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'SecOps', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project)
    .bind(format!("team-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "timezone", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Alice Sec', 'alice@eng.test', $2, TRUE, 'UTC', NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("u-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'ProjectOwner', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team_id)
    .execute(&pool)
    .await?;

    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix", "title", "source",
               "securityCaseStatusId", "securityCasePriorityId", "entities", "detectionCount", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 1, 'SEC-1', 'Engine Edge Case', 'DetectionRule', $3, $4, $5, 1, NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project)
    .bind(new_status)
    .bind(high_priority)
    .bind(json!([
        { "type": "IpAddress", "value": "198.51.100.77" },
        { "type": "User", "value": "bob@evil.test" }
    ]))
    .execute(&pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    ou_domain_incidents::hooks::register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let messaging: Arc<dyn WorkspaceMessaging> = Arc::new(NoopMessaging);
    ou_domain_security::register_model_hooks(&mut hooks, Some(pool.clone()), messaging.clone())?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "eng-edge-secret".to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", "eng-edge-secret"),
        ("DASHBOARD_URL", "https://dash.test"),
    ]))
    .with_workspace_messaging(messaging.clone());

    let run_table = find_table("SecurityPlaybookRun").ok_or("SecurityPlaybookRun table")?;
    let root = InteractionProps::root();
    let _no_pool_hooks = SecurityPlaybookRunHooks::new(None, messaging);

    // 1. run_hooks validation branches: missing playbook/case, unknown playbook, 0-step playbook, unknown case
    assert!(service
        .create(
            run_table,
            serde_json::Map::from_iter([("projectId".to_string(), json!(project))]),
            &root,
            Vec::new(),
        )
        .await
        .is_err());

    let empty_pb = Uuid::new_v4();
    let stop_pb = Uuid::new_v4();
    let fail_cont_pb = Uuid::new_v4();
    let hold_pb = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Sec OnCall', 'sec-oncall', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(project)
    .execute(&pool)
    .await?;
    for (pb_id, name, steps) in [
        (empty_pb, "Empty PB", json!([])),
        (
            stop_pb,
            "Stop PB",
            json!([
                { "id": "s1", "action": "Add Case Note", "config": { "note": "step 1" } },
                { "id": "s2", "action": "Stop Run", "config": { "reason": "Contained early" } },
                { "id": "s3", "action": "Add Case Note", "config": { "note": "never runs" } }
            ]),
        ),
        (
            fail_cont_pb,
            "Continue & Fail PB",
            json!([
                { "id": "s1", "action": "Set Case Priority", "config": { "priorityId": Uuid::new_v4() }, "continueOnFailure": true },
                { "id": "s2", "action": "Add Case Note", "config": { "note": "ran after fail" }, "runIf": { "match": "All", "rules": [{ "stepId": "s1", "outcome": "Succeeded" }] } },
                { "id": "s3", "action": "Set Case Priority", "config": { "priorityId": Uuid::new_v4() }, "continueOnFailure": false }
            ]),
        ),
        (
            hold_pb,
            "Hold PB",
            json!([
                { "id": "s1", "action": "Page On-Call", "config": { "onCallPolicyId": policy_id } }
            ]),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybook" ("_id", "version", "projectId", "name", "steps", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(pb_id)
        .bind(project)
        .bind(name)
        .bind(steps)
        .execute(&pool)
        .await?;
    }

    assert!(service
        .create(
            run_table,
            serde_json::Map::from_iter([
                ("projectId".to_string(), json!(project)),
                ("securityCaseId".to_string(), json!(case_id)),
                ("securityPlaybookId".to_string(), json!(Uuid::new_v4())),
            ]),
            &root,
            Vec::new(),
        )
        .await
        .is_err());
    assert!(service
        .create(
            run_table,
            serde_json::Map::from_iter([
                ("projectId".to_string(), json!(project)),
                ("securityCaseId".to_string(), json!(case_id)),
                ("securityPlaybookId".to_string(), json!(empty_pb)),
            ]),
            &root,
            Vec::new(),
        )
        .await
        .is_err());
    assert!(service
        .create(
            run_table,
            serde_json::Map::from_iter([
                ("projectId".to_string(), json!(project)),
                ("securityCaseId".to_string(), json!(Uuid::new_v4())),
                ("securityPlaybookId".to_string(), json!(stop_pb)),
            ]),
            &root,
            Vec::new(),
        )
        .await
        .is_err());

    // 2. Stop step run + duplicate refusal + cancel refusal on finished run
    let user_props =
        props_of_person_in_project(&pool, &user_id.to_string(), &project.to_string()).await?;
    let created_stop = service
        .create(
            run_table,
            serde_json::Map::from_iter([
                ("projectId".to_string(), json!(project)),
                ("securityCaseId".to_string(), json!(case_id)),
                ("securityPlaybookId".to_string(), json!(stop_pb)),
            ]),
            &user_props,
            Vec::new(),
        )
        .await?;
    let stop_run_id = Uuid::parse_str(
        created_stop
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("stop run id")?,
    )?;
    // Duplicate active run of same playbook refused
    assert!(service
        .create(
            run_table,
            serde_json::Map::from_iter([
                ("projectId".to_string(), json!(project)),
                ("securityCaseId".to_string(), json!(case_id)),
                ("securityPlaybookId".to_string(), json!(stop_pb)),
            ]),
            &user_props,
            Vec::new(),
        )
        .await
        .is_err());
    // Non-cancel status update by user refused
    assert!(service
        .update_one_by_id(
            run_table,
            stop_run_id,
            serde_json::Map::from_iter([("status".to_string(), json!("Succeeded"))]),
            None,
            &user_props,
        )
        .await
        .is_err());

    execute_run(&deps, stop_run_id).await?;
    // Calling execute_run again on non-queued run is a no-op
    execute_run(&deps, stop_run_id).await?;
    let stop_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(stop_run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stop_status, RunStatus::Succeeded.as_str());
    // Cancelling already-finished run is refused
    assert!(service
        .update_one_by_id(
            run_table,
            stop_run_id,
            serde_json::Map::from_iter([("status".to_string(), json!("Cancelled"))]),
            None,
            &user_props,
        )
        .await
        .is_err());

    // 3. Continue-on-failure + condition-skip + terminal failure run
    let created_fc = service
        .create(
            run_table,
            serde_json::Map::from_iter([
                ("projectId".to_string(), json!(project)),
                ("securityCaseId".to_string(), json!(case_id)),
                ("securityPlaybookId".to_string(), json!(fail_cont_pb)),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let fc_run_id = Uuid::parse_str(
        created_fc
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("fc run id")?,
    )?;
    execute_run(&deps, fc_run_id).await?;
    let fc_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(fc_run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(fc_status, RunStatus::Failed.as_str());

    // 4. User cancels a Queued run -> stamps completedAt and records feed item
    let created_cancel = service
        .create(
            run_table,
            serde_json::Map::from_iter([
                ("projectId".to_string(), json!(project)),
                ("securityCaseId".to_string(), json!(case_id)),
                ("securityPlaybookId".to_string(), json!(stop_pb)),
            ]),
            &user_props,
            Vec::new(),
        )
        .await?;
    let cancel_run_id = Uuid::parse_str(
        created_cancel
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("cancel run id")?,
    )?;
    service
        .update_one_by_id(
            run_table,
            cancel_run_id,
            serde_json::Map::from_iter([("status".to_string(), json!("Cancelled"))]),
            None,
            &user_props,
        )
        .await?;
    let cancelled_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "completedAt" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(cancel_run_id)
            .fetch_one(&pool)
            .await?;
    assert!(cancelled_at.is_some());

    // 5. One-step starter + AI step starter error & duplicate paths
    let starter = EngineOneStepRunStarter::new(Arc::clone(&service));
    assert!(start_one_step_run(
        &service,
        &OneStepRunRequest {
            project_id: project,
            security_case_id: case_id,
            user_id: Some(user_id),
            automatic_response_policy_id: None,
            policy_name: None,
            step: json!({ "id": "s1", "action": "Add Case Note", "config": { "note": "x" } }),
            targets: vec![],
        },
    )
    .await
    .is_err());
    assert!(start_one_step_run(
        &service,
        &OneStepRunRequest {
            project_id: project,
            security_case_id: case_id,
            user_id: None,
            automatic_response_policy_id: None,
            policy_name: None,
            step: json!({ "id": "s1", "action": "Block Address", "config": { "action": "Block" } }),
            targets: vec![json!({ "entityType": "IpAddress", "value": "198.51.100.77", "reason": "GroupedOn", "state": "Proposed" })],
        },
    )
    .await
    .is_err());
    let one_step_id = starter
        .start(OneStepBlockRunRequest {
            project_id: project,
            security_case_id: case_id,
            user_id,
            step: json!({ "id": "s1", "action": "Block Address", "requireApproval": false, "config": { "blockAction": "Block" } }),
            targets: vec![json!({
                "type": ENTITY_IP_ADDRESS,
                "value": "198.51.100.77",
                "reason": TargetReason::GroupedOn.as_str(),
                "state": TargetState::Proposed.as_str()
            })],
        })
        .await?;
    assert_ne!(one_step_id, Uuid::nil());
    // Executing the one-step block run fails (no destinations) and covers one_step_failed!
    execute_run(&deps, one_step_id).await?;

    assert!(start_ai_step_run(
        &service,
        &AiStep {
            run_id: Uuid::new_v4(),
            project_id: project,
            security_case_id: case_id,
            step: json!({ "id": "s1", "action": "Stop Run", "config": {} }),
            targets: None,
        },
    )
    .await
    .is_err());
    let ai_fail_run = start_ai_step_run(
        &service,
        &AiStep {
            run_id: Uuid::new_v4(),
            project_id: project,
            security_case_id: case_id,
            step: json!({ "id": "s1", "action": "Set Case Priority", "config": { "priorityId": Uuid::new_v4() } }),
            targets: None,
        },
    )
    .await?;
    let ai_fail_id = Uuid::parse_str(
        ai_fail_run
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("ai fail id")?,
    )?;
    execute_run(&deps, ai_fail_id).await?;

    // 6. AI Hold: Waiting -> Holding (waits), TakenByPerson (skipped), Resolved (skipped), and PageOnCall without AlertSeverity (fails)
    sqlx::query(r#"UPDATE "SecurityCase" SET "aiHoldOutcome" = 'Holding' WHERE "_id" = $1"#)
        .bind(case_id)
        .execute(&pool)
        .await?;
    let hold_run = service
        .create(
            run_table,
            serde_json::Map::from_iter([
                ("projectId".to_string(), json!(project)),
                ("securityCaseId".to_string(), json!(case_id)),
                ("securityPlaybookId".to_string(), json!(hold_pb)),
                ("trigger".to_string(), json!("Case Opened")),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let hold_run_id = Uuid::parse_str(
        hold_run
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("hold run id")?,
    )?;
    execute_run(&deps, hold_run_id).await?;
    let hold_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(hold_run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(hold_status, RunStatus::WaitingForOneUptimeAi.as_str());

    // Now end hold as TakenByPerson and re-queue -> PageOnCall is skipped with TakenByPerson wording!
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiHoldOutcome" = 'TakenByPerson', "aiHoldEndedAt" = NOW() + INTERVAL '5 minutes' WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .execute(&pool)
    .await?;
    assert!(
        move_run(
            &pool,
            hold_run_id,
            RunStatus::WaitingForOneUptimeAi,
            RunStatus::Queued,
        )
        .await?
    );
    execute_run(&deps, hold_run_id).await?;
    let after_taken: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(hold_run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(after_taken, RunStatus::Succeeded.as_str());

    // Repeat with Resolved hold outcome
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiHoldOutcome" = 'Resolved', "aiHoldEndedAt" = NOW() + INTERVAL '5 minutes' WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .execute(&pool)
    .await?;
    let hold_run2 = service
        .create(
            run_table,
            serde_json::Map::from_iter([
                ("projectId".to_string(), json!(project)),
                ("securityCaseId".to_string(), json!(case_id)),
                ("securityPlaybookId".to_string(), json!(hold_pb)),
                ("trigger".to_string(), json!("Case Opened")),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let hold_run2_id = Uuid::parse_str(
        hold_run2
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("hold run 2 id")?,
    )?;
    execute_run(&deps, hold_run2_id).await?;

    // 7. Escalate edges: missing policy, no AlertSeverity, missing incident on case, missing IncidentSeverity, already declared, AI declare
    let case_row = ou_domain_security::playbook::actions::read_case(&deps, project, case_id)
        .await?
        .ok_or("case missing")?;
    let ai_run = Run {
        id: Uuid::new_v4(),
        project_id: project,
        case_id,
        playbook_name: "AI Run".to_string(),
        trigger: "OneUptime AI".to_string(),
        triggered_by_user_id: None,
        automatic_response_policy_id: None,
        is_one_step: true,
    };

    // Missing policy -> fail
    let s_missing_pol = step(
        PlaybookAction::PageOnCall,
        json!({ "onCallPolicyId": Uuid::new_v4() }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_missing_pol, &case_row))
            .await
            .status,
        StepStatus::Failed
    );
    // Valid policy but NO AlertSeverity -> fail
    let s_no_alert_sev = step(
        PlaybookAction::PageOnCall,
        json!({ "onCallPolicyId": policy_id }),
    )?;
    let no_sev_out = execute(&ctx_for(&deps, &ai_run, &s_no_alert_sev, &case_row)).await;
    assert_eq!(no_sev_out.status, StepStatus::Failed);
    assert!(no_sev_out
        .error
        .as_deref()
        .is_some_and(|e| e.contains("no alert severities")));

    // Case points to deleted/non-existent incident -> fail
    let mut case_missing_inc = case_row.clone();
    case_missing_inc.incident_id = Some(Uuid::new_v4());
    let miss_inc_out = execute(&ctx_for(&deps, &ai_run, &s_no_alert_sev, &case_missing_inc)).await;
    assert_eq!(miss_inc_out.status, StepStatus::Failed);
    assert!(miss_inc_out
        .error
        .as_deref()
        .is_some_and(|e| e.contains("No incident has the ID")));

    // DeclareIncident already declared -> skipped
    let s_decl_missing_sev = step(
        PlaybookAction::DeclareIncident,
        json!({ "incidentSeverityId": Uuid::new_v4() }),
    )?;
    assert_eq!(
        execute(&ctx_for(
            &deps,
            &ai_run,
            &s_decl_missing_sev,
            &case_missing_inc
        ))
        .await
        .status,
        StepStatus::Skipped
    );
    // DeclareIncident missing severity -> failed
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_decl_missing_sev, &case_row))
            .await
            .status,
        StepStatus::Failed
    );

    // 8. Containment invalid connectionId + address_blocks lift_one covering CIDR refusal + lift empty skipped
    let mut s_bad_conn = step(
        PlaybookAction::SuspendOktaUser,
        json!({ "connectionId": Uuid::new_v4() }),
    )?;
    s_bad_conn
        .config
        .insert("connectionId".to_string(), json!("not-a-uuid"));
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_bad_conn, &case_row))
            .await
            .status,
        StepStatus::Failed
    );
    let empty_lift = lift_addresses(&deps, project, vec![], None).await;
    assert_eq!(empty_lift.status, StepStatus::Skipped);

    // Insert active CIDR block 198.51.100.0/24 and verify lift_one refuses single IP covered by range
    let block_table = find_table("SecurityBlock").ok_or("SecurityBlock table")?;
    service
        .create(
            block_table,
            serde_json::Map::from_iter([
                ("projectId".to_string(), json!(project)),
                ("value".to_string(), json!("198.51.100.0/24")),
                ("action".to_string(), json!("Block")),
                ("reach".to_string(), json!("Edge")),
                ("source".to_string(), json!("Manual")),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let covered = lift_one_address(&deps, project, "198.51.100.77", &root, Some("FP"), None).await;
    assert_eq!(covered.state, TargetState::Failed);
    assert!(covered
        .detail
        .contains("blocked by the range 198.51.100.0/24"));

    let not_blocked = lift_one_address(&deps, project, "203.0.113.55", &root, None, None).await;
    assert_eq!(not_blocked.state, TargetState::AlreadyDone);
    let invalid_ip = lift_one_address(&deps, project, "not-an-ip", &root, None, None).await;
    assert_eq!(invalid_ip.state, TargetState::NotFound);

    // 8b. AssignCase (user+team), AddCaseLabels (real label), AddCaseTasks (real assignee),
    //     CheckThreatIntel/LookUpEntityActivity (empty entities & missing CH),
    //     SendWebhook (loopback HTTP 200 & HTTP 400 logged to WebhookLog),
    //     RunWorkflow (missing & non-JSON 500 & unreachable secret redaction),
    //     NotifyDataStoreOwners (no stores & multiple unowned stores),
    //     BlockAddress protected IP & LiftAddressBlock via AI execute,
    //     PostToMicrosoftTeams failure,
    //     RunRunbook with Runbooks product switched off.
    let label_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Triage', 'triage', '#3b82f6', NOW(), NOW())"#,
    )
    .bind(label_id)
    .bind(project)
    .execute(&pool)
    .await?;
    let s_assign = step(
        PlaybookAction::AssignCase,
        json!({ "userId": user_id, "teamId": team_id }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_assign, &case_row))
            .await
            .status,
        StepStatus::Succeeded
    );
    let s_lbl = step(
        PlaybookAction::AddCaseLabels,
        json!({ "labelIds": [label_id] }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_lbl, &case_row))
            .await
            .status,
        StepStatus::Succeeded
    );
    let s_tsk = step(
        PlaybookAction::AddCaseTasks,
        json!({ "tasks": ["Verify host"], "assigneeUserId": user_id }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_tsk, &case_row))
            .await
            .status,
        StepStatus::Succeeded
    );

    let mut empty_case = case_row.clone();
    empty_case.entities.clear();
    let s_ti = step(PlaybookAction::CheckThreatIntel, json!({}))?;
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_ti, &empty_case))
            .await
            .status,
        StepStatus::Skipped
    );
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_ti, &case_row))
            .await
            .status,
        StepStatus::Failed
    );
    let s_act = step(PlaybookAction::LookUpEntityActivity, json!({ "hours": 24 }))?;
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_act, &empty_case))
            .await
            .status,
        StepStatus::Skipped
    );
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_act, &case_row))
            .await
            .status,
        StepStatus::Failed
    );

    let s_teams = step(
        PlaybookAction::PostToMicrosoftTeams,
        json!({ "channelName": "sec-ops", "microsoftTeamsTeamId": "team-1", "message": "Hello {{case.number}}" }),
    )?;
    let teams_out = execute(&ctx_for(&deps, &ai_run, &s_teams, &case_row)).await;
    assert_eq!(teams_out.status, StepStatus::Failed);

    // NotifyDataStoreOwners: empty case -> skipped; two unowned stores -> skipped with plural wording
    let s_ds_own = step(PlaybookAction::NotifyDataStoreOwners, json!({}))?;
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_ds_own, &empty_case))
            .await
            .status,
        StepStatus::Skipped
    );
    for (idx, key) in [(1, "s3://unowned-1"), (2, "s3://unowned-2")] {
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'AwsS3Bucket', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(format!("Bucket {idx}"))
        .bind(key)
        .execute(&pool)
        .await?;
    }
    let mut ds_case = case_row.clone();
    ds_case.entities = vec![
        SecurityEntity {
            entity_type: ENTITY_DATA_STORE.to_string(),
            value: "data-store:s3://unowned-1".to_string(),
        },
        SecurityEntity {
            entity_type: ENTITY_DATA_STORE.to_string(),
            value: "data-store:s3://unowned-2".to_string(),
        },
    ];
    let ds_own_out = execute(&ctx_for(&deps, &ai_run, &s_ds_own, &ds_case)).await;
    assert_eq!(ds_own_out.status, StepStatus::Skipped);
    assert!(ds_own_out
        .summary
        .as_str()
        .contains("none of the 2 data stores"));
    // Single unowned store exercises singular wording in notify_data_store_owners
    let mut one_ds_case = ds_case.clone();
    one_ds_case.entities.truncate(1);
    let one_ds_out = execute(&ctx_for(&deps, &ai_run, &s_ds_own, &one_ds_case)).await;
    assert_eq!(one_ds_out.status, StepStatus::Skipped);
    assert!(one_ds_out
        .summary
        .as_str()
        .contains("the data store the case is about has none"));

    // start_ai_step_run missing case + concurrent different-action and duplicate-target AI runs
    assert!(start_ai_step_run(
        &service,
        &AiStep {
            run_id: Uuid::new_v4(),
            project_id: project,
            security_case_id: Uuid::new_v4(),
            step: json!({ "id": "s1", "action": "Set Case Priority", "config": { "priorityId": high_priority } }),
            targets: None,
        },
    )
    .await
    .is_err());
    let _ai_block_1 = start_ai_step_run(
        &service,
        &AiStep {
            run_id: Uuid::new_v4(),
            project_id: project,
            security_case_id: case_id,
            step: json!({ "id": "s1", "action": "Block Address", "config": { "blockAction": "Block" } }),
            targets: Some(vec![json!({
                "type": ENTITY_IP_ADDRESS,
                "value": "203.0.113.10",
                "reason": TargetReason::GroupedOn.as_str(),
                "state": TargetState::Proposed.as_str()
            })]),
        },
    )
    .await?;
    // Different action on same case succeeds even while another AI run is queued
    let _ai_prio_other = start_ai_step_run(
        &service,
        &AiStep {
            run_id: Uuid::new_v4(),
            project_id: project,
            security_case_id: case_id,
            step: json!({ "id": "s1", "action": "Set Case Priority", "config": { "priorityId": high_priority } }),
            targets: None,
        },
    )
    .await?;
    // Same action + same target is refused
    assert!(start_ai_step_run(
        &service,
        &AiStep {
            run_id: Uuid::new_v4(),
            project_id: project,
            security_case_id: case_id,
            step: json!({ "id": "s1", "action": "Block Address", "config": { "blockAction": "Block" } }),
            targets: Some(vec![json!({
                "type": ENTITY_IP_ADDRESS,
                "value": "203.0.113.10",
                "reason": TargetReason::GroupedOn.as_str(),
                "state": TargetState::Proposed.as_str()
            })]),
        },
    )
    .await
    .is_err());

    // SendWebhook to local loopback mock (HTTP 400 + HTTP 200)
    let wh_listener = TcpListener::bind("127.0.0.1:0").await?;
    let wh_port = wh_listener.local_addr()?.port();
    let wh_server = tokio::spawn(async move {
        for (status, body) in [("400 Bad Request", "bad input"), ("200 OK", "accepted")] {
            if let Ok((mut stream, _)) = wh_listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        }
    });
    let mut deps_wh = deps.clone();
    deps_wh.env = Arc::new(EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", "eng-edge-secret"),
        ("DASHBOARD_URL", "https://dash.test"),
        ("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true"),
        ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
        ("DISABLE_RUNBOOKS", "true"),
    ]));
    let s_wh = step(
        PlaybookAction::SendWebhook,
        json!({ "url": format!("http://127.0.0.1:{wh_port}/hook") }),
    )?;
    // A run of the playbook: what a webhook is signed with is its step's in there.
    let hold_run = Run {
        id: hold_run2_id,
        is_one_step: false,
        ..ai_run.clone()
    };
    let wh_400 = execute(&ctx_for(&deps_wh, &hold_run, &s_wh, &case_row)).await;
    assert_eq!(wh_400.status, StepStatus::Failed);
    let wh_200 = execute(&ctx_for(&deps_wh, &hold_run, &s_wh, &case_row)).await;
    assert_eq!(wh_200.status, StepStatus::Succeeded);
    let _ = wh_server.await;

    // RunWorkflow missing workflow -> failed
    let s_wf_miss = step(
        PlaybookAction::RunWorkflow,
        json!({ "workflowId": Uuid::new_v4() }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps_wh, &ai_run, &s_wf_miss, &case_row))
            .await
            .status,
        StepStatus::Failed
    );

    // Protected IP + LiftAddressBlock through execute (AI lift reason)
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" ("_id", "version", "projectId", "entityType", "value", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'IP Address', '203.0.113.99', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(&pool)
    .await?;
    let prot_out = block_addresses(
        &deps,
        BlockStepRequest {
            project_id: project,
            run_id: ai_run.id,
            security_case_id: case_id,
            reason: Some("Test protect"),
            config: BlockAddressConfig {
                block_action: BlockAction::Block,
                duration: BlockDuration::OneHour,
            },
            targets: vec![Target {
                entity_type: ENTITY_IP_ADDRESS.to_string(),
                value: "203.0.113.99".to_string(),
                reason: TargetReason::GroupedOn,
                state: TargetState::Proposed,
                detail: None,
                protected_by: None,
                undone_by_user_id: None,
                undone_at: None,
                unvouched_proxy: None,
            }],
            person_id: None,
            automatic_response: None,
            source: None,
            ssrf_policy: None,
            transport: None,
        },
    )
    .await;
    assert_eq!(prot_out.status, StepStatus::Failed);

    let s_lift = step(PlaybookAction::LiftAddressBlock, json!({}))?;
    let mut lift_ctx = ctx_for(&deps, &ai_run, &s_lift, &case_row);
    let lift_targets = vec![Target {
        entity_type: ENTITY_IP_ADDRESS.to_string(),
        value: "203.0.113.55".to_string(),
        reason: TargetReason::GroupedOn,
        state: TargetState::Proposed,
        detail: None,
        protected_by: None,
        undone_by_user_id: None,
        undone_at: None,
        unvouched_proxy: None,
    }];
    lift_ctx.targets = Some(&lift_targets);
    let lift_out = execute(&lift_ctx).await;
    assert_eq!(lift_out.status, StepStatus::Succeeded);

    // 9. Deleted case causes execute_run to fail cleanly via CASE_GONE error recovery path
    let gone_run = service
        .create(
            run_table,
            serde_json::Map::from_iter([
                ("projectId".to_string(), json!(project)),
                ("securityCaseId".to_string(), json!(case_id)),
                ("securityPlaybookId".to_string(), json!(stop_pb)),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let gone_run_id = Uuid::parse_str(
        gone_run
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("gone run id")?,
    )?;
    sqlx::query(r#"UPDATE "SecurityCase" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(case_id)
        .execute(&pool)
        .await?;
    execute_run(&deps, gone_run_id).await?;
    let gone_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(gone_run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(gone_status, RunStatus::Failed.as_str());

    Ok(())
}

#[tokio::test]
async fn live_pg_respond_automate_escalate_and_block_deep_edges() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "securityCaseNumberPrefix", "createdAt", "updatedAt")
           VALUES ($1, 1, 'DeepEdges', $2, 'SEC-', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("deep-edges-{}", project.simple()))
    .execute(&pool)
    .await?;

    let new_status = Uuid::new_v4();
    let closed_status = Uuid::new_v4();
    let high_priority = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "isClosedStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $3, 'New', 'new', '#3b82f6', TRUE, FALSE, 1, NOW(), NOW()),
                  ($2, 1, $3, 'Closed', 'closed', '#10b981', FALSE, TRUE, 2, NOW(), NOW())"#,
    )
    .bind(new_status)
    .bind(closed_status)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isHighPriority", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'High', 'high', '#ef4444', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(high_priority)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'SEV-1', 'sev-1', '#ef4444', 1, NOW(), NOW())"#,
    )
    .bind(inc_sev)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ef4444', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "timezone", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Dee Sec', 'dee@deep.test', $2, TRUE, 'UTC', NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("u-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix", "title", "source",
               "securityCaseStatusId", "securityCasePriorityId", "assignedToUserId", "mitreTactics", "mitreTechniques", "entities", "detectionCount", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 1, 'SEC-1', 'Deep Case', 'DetectionRule', $3, $4, $5, $6, $7, $8, 1, NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project)
    .bind(new_status)
    .bind(high_priority)
    .bind(user_id)
    .bind(json!(["Initial Access"]))
    .bind(json!(["T1190"]))
    .bind(json!([{ "type": "IP Address", "value": "198.51.100.88" }]))
    .execute(&pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    ou_domain_incidents::hooks::register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let messaging: Arc<dyn WorkspaceMessaging> = Arc::new(NoopMessaging);
    ou_domain_security::register_model_hooks(&mut hooks, Some(pool.clone()), messaging.clone())?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "deep-secret".to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", "deep-secret"),
        ("DASHBOARD_URL", "https://dash.test"),
        ("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true"),
        ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
    ]))
    .with_workspace_messaging(messaging);

    let _exec_policy = ou_domain_security::executors::SecurityResponseExecutor::new(deps.clone())
        .with_ssrf_policy(ou_http_kit::ssrf::SsrfPolicy::default());

    let case_row = ou_domain_security::playbook::actions::read_case(&deps, project, case_id)
        .await?
        .ok_or("deep case missing")?;
    let ai_run = Run {
        id: Uuid::new_v4(),
        project_id: project,
        case_id,
        playbook_name: "AI Deep".to_string(),
        trigger: "OneUptime AI".to_string(),
        triggered_by_user_id: None,
        automatic_response_policy_id: None,
        is_one_step: true,
    };

    // 1. RunRunbook with Runbooks product switched off -> ProductSwitchedOff refusal
    let rb_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "steps", "isEnabled", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, '', $3, $4, TRUE, NOW(), NOW())"#,
    )
    .bind(rb_id)
    .bind(project)
    .bind(format!("rb-{}", rb_id.simple()))
    .bind(json!([{ "id": "s1", "order": 1, "type": "Manual", "title": "Check" }]))
    .execute(&pool)
    .await?;
    let mut deps_off = deps.clone();
    deps_off.env = Arc::new(EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", "deep-secret"),
        ("SERVER_PRODUCTS", "security-events"),
    ]));
    let s_rb = step(PlaybookAction::RunRunbook, json!({ "runbookId": rb_id }))?;
    let rb_off = execute(&ctx_for(&deps_off, &ai_run, &s_rb, &case_row)).await;
    assert_eq!(rb_off.status, StepStatus::Failed);
    assert!(rb_off
        .error
        .as_deref()
        .is_some_and(|e| e.contains("switched off")));

    // 2. RunRunbook when job queue table does not exist -> rolls back RunbookExecution to Failed + NotQueued!
    sqlx::query("DROP TABLE ou_jobs").execute(&pool).await?;
    let rb_nq = execute(&ctx_for(&deps, &ai_run, &s_rb, &case_row)).await;
    assert_eq!(rb_nq.status, StepStatus::Failed);
    let rb_exec_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "RunbookExecution" WHERE "runbookId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(rb_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rb_exec_status, "Failed");

    // Now ensure PgJobQueue schema for subsequent steps
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    // 3. PostStatusPageAnnouncement with empty statusPageIds -> Failed
    let mut s_sp_empty = step(
        PlaybookAction::PostStatusPageAnnouncement,
        json!({ "statusPageIds": [Uuid::new_v4()], "announcementTitle": "T", "announcementDescription": "D" }),
    )?;
    s_sp_empty
        .config
        .insert("statusPageIds".to_string(), json!([]));
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_sp_empty, &case_row))
            .await
            .status,
        StepStatus::Failed
    );

    // 4. SendWebhook invalid caCertificate + HTTP 500 (retryable)
    let mut s_wh_bad_ca = step(
        PlaybookAction::SendWebhook,
        json!({ "url": "https://127.0.0.1:1/hook" }),
    )?;
    s_wh_bad_ca
        .config
        .insert("caCertificate".to_string(), json!("not-a-cert"));
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_wh_bad_ca, &case_row))
            .await
            .status,
        StepStatus::Failed
    );

    // 5. RunWorkflow: plain-text HTTP 500 + connection refused with secret redaction
    let wf_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled", "triggerId", "webhookSecretKey", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Deep WF', 'deep-wf', TRUE, 'webhook', 'super-secret-wf-key', NOW(), NOW())"#,
    )
    .bind(wf_id)
    .bind(project)
    .execute(&pool)
    .await?;
    let wf_listener = TcpListener::bind("127.0.0.1:0").await?;
    let wf_port = wf_listener.local_addr()?.port();
    let wf_server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = wf_listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let body = "plain failure";
            let resp = format!(
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });
    let mut deps_wf = deps.clone();
    deps_wf.env = Arc::new(EnvSource::from_pairs([
        ("SERVER_APP_HOSTNAME", "127.0.0.1"),
        ("APP_PORT", &wf_port.to_string()),
    ]));
    let s_wf = step(PlaybookAction::RunWorkflow, json!({ "workflowId": wf_id }))?;
    let wf_500 = execute(&ctx_for(&deps_wf, &ai_run, &s_wf, &case_row)).await;
    assert_eq!(wf_500.status, StepStatus::Failed);
    assert!(wf_500
        .error
        .as_deref()
        .is_some_and(|e| e.contains("answered 500")));
    let _ = wf_server.await;
    // Now server is closed -> connection refused redacts secret key!
    let wf_refused = execute(&ctx_for(&deps_wf, &ai_run, &s_wf, &case_row)).await;
    assert_eq!(wf_refused.status, StepStatus::Failed);
    assert!(!wf_refused
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("super-secret-wf-key"));

    // 6. AI DeclareIncident succeeds (by **OneUptime AI**), and second call with stale case_row (incident_id = None) skips!
    let s_decl = step(
        PlaybookAction::DeclareIncident,
        json!({ "incidentSeverityId": inc_sev }),
    )?;
    let decl_ok = execute(&ctx_for(&deps, &ai_run, &s_decl, &case_row)).await;
    assert_eq!(decl_ok.status, StepStatus::Succeeded);
    let decl_dup = execute(&ctx_for(&deps, &ai_run, &s_decl, &case_row)).await;
    assert_eq!(decl_dup.status, StepStatus::Skipped);

    // 7. SetCaseStatus with explicit verdict, AddCaseTasks with invalid UUID assignee, AI run succeeding via execute_run
    let s_close_v = step(
        PlaybookAction::SetCaseStatus,
        json!({ "statusId": closed_status, "verdict": "Malicious" }),
    )?;
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_close_v, &case_row))
            .await
            .status,
        StepStatus::Succeeded
    );
    let mut s_bad_assignee = step(
        PlaybookAction::AddCaseTasks,
        json!({ "tasks": ["Check alert"] }),
    )?;
    s_bad_assignee
        .config
        .insert("assigneeUserId".to_string(), json!("not-a-uuid"));
    assert_eq!(
        execute(&ctx_for(&deps, &ai_run, &s_bad_assignee, &case_row))
            .await
            .status,
        StepStatus::Succeeded
    );

    let ai_ok = start_ai_step_run(
        &service,
        &AiStep {
            run_id: Uuid::new_v4(),
            project_id: project,
            security_case_id: case_id,
            step: json!({ "id": "s1", "action": "Set Case Status", "config": { "statusId": new_status } }),
            targets: None,
        },
    )
    .await?;
    let ai_ok_id = Uuid::parse_str(
        ai_ok
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("ai ok id")?,
    )?;
    execute_run(&deps, ai_ok_id).await?;

    // 8. block_addresses with empty targets (skipped) and ASN indicator (find_indicator_protection)
    let empty_block = block_addresses(
        &deps,
        BlockStepRequest {
            project_id: project,
            run_id: ai_run.id,
            security_case_id: case_id,
            reason: None,
            config: BlockAddressConfig {
                block_action: BlockAction::Block,
                duration: BlockDuration::OneHour,
            },
            targets: vec![],
            person_id: None,
            automatic_response: None,
            source: None,
            ssrf_policy: None,
            transport: None,
        },
    )
    .await;
    assert_eq!(empty_block.status, StepStatus::Skipped);

    let asn_block = block_addresses(
        &deps,
        BlockStepRequest {
            project_id: project,
            run_id: ai_run.id,
            security_case_id: case_id,
            reason: Some("Bad ASN"),
            config: BlockAddressConfig {
                block_action: BlockAction::Block,
                duration: BlockDuration::OneHour,
            },
            targets: vec![Target {
                entity_type: ENTITY_IP_ADDRESS.to_string(),
                value: "AS64512".to_string(),
                reason: TargetReason::GroupedOn,
                state: TargetState::Proposed,
                detail: None,
                protected_by: None,
                undone_by_user_id: None,
                undone_at: None,
                unvouched_proxy: None,
            }],
            person_id: None,
            automatic_response: None,
            source: None,
            ssrf_policy: None,
            transport: None,
        },
    )
    .await;
    assert_eq!(asn_block.status, StepStatus::Failed);

    Ok(())
}

//! What OneUptime does because somebody asked it to is in the audit log as their change (#17318):
//! each point of the documentation's list, done by a person of the project on the server as it is
//! composed, and its entry read back.
//!
//! Two points need another service, and are done where that is stood in for: an incoming call
//! policy's number is bought, attached and released in ou-notifications (`phone_numbers_pg.rs`),
//! and teams are joined by signing in with SSO in ou-auth (`session_audit_pg.rs`).

use std::collections::HashMap;
use std::sync::Arc;

use axum::http::StatusCode;
use ou_app::enterprise::EnterpriseModule;
use ou_db_pg::{AuditEvent, RecordingAuditEmitter};
use uuid::Uuid;

use crate::support::{
    compose_with, image, mounted, on_a_stack_of_its_own, post_json, signed_in_owner, AuditLogging,
    Services, TestResult,
};

const GUIDE: &str = include_str!(
    "../../../../../packages/App/FeatureSet/Docs/Content/en/configuration/audit-logs.md"
);

/// How each point of the guide's list begins. Whoever adds one adds what does it to [`DEEDS`].
const POINTS: [&str; 6] = [
    "- Starting, approving, completing, skipping and cancelling a runbook run.",
    "- What a rule changes when someone runs it: the labels and owners it adds, the records a \
     privacy rule makes private, the devices a site assignment rule moves, the devices and \
     monitors an auto import rule creates, and what a status page or SLO monitor rule changes on \
     its page or SLO.",
    "- Buying, attaching and releasing an incoming call policy's phone number.",
    "- Resolving a data alert someone marks as expected or not an issue.",
    "- Resetting a calendar feed's link.",
    "- The teams someone joins when they sign in with SSO.",
];

/// What the person asks for, and the entries it leaves in their name. A change is told with its
/// record and the columns it changed; `{made}` is what the request before it made.
const DEEDS: &[(&str, &str, &[&str])] = &[
    ("runbook/run/{runbook}", "{}", &["create RunbookExecution"]),
    (
        "runbook/execution/{to_approve}/step/restart/complete",
        "{}",
        &["update RunbookExecution {to_approve}: stepExecutions"],
    ),
    (
        "runbook/execution/{to_complete}/step/look/complete",
        "{}",
        &["update RunbookExecution {to_complete}: stepExecutions"],
    ),
    (
        "runbook/execution/{to_skip}/step/look/skip",
        "{}",
        &["update RunbookExecution {to_skip}: stepExecutions"],
    ),
    (
        "runbook/execution/{to_cancel}/cancel",
        "{}",
        &["update RunbookExecution {to_cancel}: status, stepExecutions"],
    ),
    (
        "rule-run/IncidentLabelRule/{label_rule}/run",
        "{}",
        &["update Incident {incident}: labels"],
    ),
    (
        "rule-run/IncidentOwnerRule/{owner_rule}/run",
        "{}",
        &["create IncidentOwnerTeam"],
    ),
    (
        "rule-run/IncidentPrivacyRule/{privacy_rule}/run",
        "{}",
        &["update Incident {incident}: isPrivate, isVisibleOnStatusPage"],
    ),
    (
        "network-site-assignment-rule/{site_rule}/run",
        "{}",
        &["update NetworkDevice {device}: siteId"],
    ),
    (
        "network-device-auto-import-rule/{import_rule}/run",
        "{}",
        &["create NetworkDevice", "create Monitor"],
    ),
    (
        "rule-run/StatusPageMonitorRule/{page_rule}/run",
        "{}",
        &["create StatusPageResource"],
    ),
    (
        "rule-run/ServiceLevelObjectiveMonitorRule/{slo_rule}/run",
        "{}",
        &["update ServiceLevelObjective {slo}: autoAddedMonitors, monitors"],
    ),
    (
        "data-observability/alerts/{expected}/feedback",
        r#"{"feedback": "Expected"}"#,
        &[
            "create AlertStateTimeline",
            "update Alert {expected}: currentAlertStateId",
        ],
    ),
    (
        "data-observability/alerts/{no_issue}/feedback",
        r#"{"feedback": "Not an Issue"}"#,
        &[
            "create AlertStateTimeline",
            "update Alert {no_issue}: currentAlertStateId",
        ],
    ),
    (
        "on-call-calendar/schedule-feed/{schedule}/publish",
        "{}",
        &["create OnCallDutyPolicyScheduleCalendarFeed"],
    ),
    (
        "on-call-calendar/schedule-feed/{schedule}/rotate",
        "{}",
        &["update OnCallDutyPolicyScheduleCalendarFeed {made}: rotatedAt, tokenHint"],
    ),
    (
        "on-call-calendar/project-feed/publish",
        "{}",
        &["create ProjectOnCallCalendarFeed"],
    ),
    (
        "on-call-calendar/project-feed/rotate",
        "{}",
        &["update ProjectOnCallCalendarFeed {made}: rotatedAt, tokenHint"],
    ),
    (
        "scheduled-maintenance-calendar/project-feed/publish",
        "{}",
        &["create ScheduledMaintenanceCalendarFeed"],
    ),
    (
        "scheduled-maintenance-calendar/project-feed/rotate",
        "{}",
        &["update ScheduledMaintenanceCalendarFeed {made}: rotatedAt, tokenHint"],
    ),
];

/// The records the deeds are done to, as the tables keep them: four runs of a runbook that wait for
/// a person, and rules nobody has run yet, each with a record it matches.
const SEED: &str = r#"
INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
VALUES ('{runbook}', 1, '{project}', 'Restart', 'restart', true,
    '[{"id": "look", "type": "Manual", "title": "Look at the queue", "order": 1}]');
INSERT INTO "RunbookExecution" ("_id", "version", "projectId", "runbookId", "runbookNameSnapshot",
    "status", "triggerType", "stepExecutions")
SELECT "run", 3, '{project}', '{runbook}', 'Restart', 'WaitingForManualStep', 'Manual',
    jsonb_build_array(jsonb_build_object('status', 'WaitingForUser', 'step', "step"))
FROM (VALUES
    ('{to_approve}'::uuid, '{"id": "restart", "type": "Bash", "title": "Restart the API", "order": 1,
        "requireApprovalBeforeRunning": true, "config": {"script": "restart api"}}'::jsonb),
    ('{to_complete}', '{"id": "look", "type": "Manual", "title": "Look at the queue", "order": 1}'),
    ('{to_skip}', '{"id": "look", "type": "Manual", "title": "Look at the queue", "order": 1}'),
    ('{to_cancel}', '{"id": "look", "type": "Manual", "title": "Look at the queue", "order": 1}')
) AS "waiting" ("run", "step");

INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
VALUES ('{label}', 1, '{project}', 'Payments', 'payments', '#2563eb');
INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
VALUES ('{identified}', 1, '{project}', 'Identified', 'identified', '#ef4444', 1, true);
INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
VALUES ('{critical}', 1, '{project}', 'Critical', 'critical', '#ef4444', 1);
INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
VALUES ('{incident}', 1, '{project}', 'Payments fail', 'payments-fail', '{identified}', '{critical}');
INSERT INTO "IncidentLabelRule" ("_id", "version", "projectId", "name", "isEnabled", "incidentTitlePattern")
VALUES ('{label_rule}', 1, '{project}', 'Label payments', true, 'Payments.*');
INSERT INTO "IncidentLabelRuleLabelToAdd" ("incidentLabelRuleId", "labelId")
VALUES ('{label_rule}', '{label}');
INSERT INTO "IncidentOwnerRule" ("_id", "version", "projectId", "name", "isEnabled", "incidentTitlePattern")
VALUES ('{owner_rule}', 1, '{project}', 'Own payments', true, 'Payments.*');
INSERT INTO "IncidentOwnerRuleOwnerTeam" ("incidentOwnerRuleId", "teamId")
SELECT '{owner_rule}', "_id" FROM "Team" WHERE "projectId" = '{project}';
INSERT INTO "IncidentPrivacyRule" ("_id", "version", "projectId", "name", "isEnabled", "incidentTitlePattern")
VALUES ('{privacy_rule}', 1, '{project}', 'Hide payments', true, 'Payments.*');

INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug")
VALUES ('{site}', 1, '{project}', 'Berlin', 'berlin');
INSERT INTO "NetworkSiteAssignmentRule" ("_id", "version", "projectId", "siteId", "subnetCidr")
VALUES ('{site_rule}', 1, '{project}', '{site}', '10.30.0.0/24');
INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname")
VALUES ('{device}', 1, '{project}', 'leaf-5', 'leaf-5', '10.30.0.5');
INSERT INTO "Probe" ("_id", "version", "projectId", "key", "name", "slug", "probeVersion")
VALUES ('{probe}', 1, '{project}', 'probe-{probe}', 'Office', 'office-{probe}', '18.8.0');
INSERT INTO "NetworkDeviceDiscoveryScan" ("_id", "version", "projectId", "probeId", "cidr", "status",
    "completedAt", "discoveredDevices")
VALUES ('{scan}', 1, '{project}', '{probe}', '10.20.0.0/24', 'Completed', NOW(),
    '[{"ipAddress": "10.20.0.10", "sysName": "leaf-10", "snmpReachable": true, "pingReachable": true}]');
INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType",
    "monitoringInterval", "monitorSteps")
VALUES ('{template}', 1, '{project}', 'Switch', 'switch', 'Network Device', '* * * * *',
    '{"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [{"_type": "MonitorStep", "value": {
        "id": "step", "networkDeviceMonitor": {"networkDeviceId": ""}, "monitorCriteria": {
            "_type": "MonitorCriteria", "value": {"monitorCriteriaInstanceArray": []}}}}]}}');
INSERT INTO "NetworkDeviceAutoImportRule" ("_id", "version", "projectId", "name", "isEnabled",
    "isExclusion", "includePingOnlyHosts", "ipMatchTarget", "monitorTemplateId")
VALUES ('{import_rule}', 1, '{project}', 'Import the office', true, false, true, '10.20.0.0/24', '{template}');

INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
VALUES ('{operational}', 1, '{project}', 'Operational', 'operational', '#22c55e', true, 1);
INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
VALUES ('{monitor}', 1, '{project}', 'Checkout', 'checkout', 'API', '{operational}');
INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
VALUES ('{page}', 1, '{project}', 'Shop', 'shop-{page}');
INSERT INTO "StatusPageMonitorRule" ("_id", "version", "projectId", "statusPageId", "name", "isEnabled", "monitorNamePattern")
VALUES ('{page_rule}', 1, '{project}', '{page}', 'Show the checkout', true, 'Checkout.*');
INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug", "targetPercentage")
VALUES ('{slo}', 1, '{project}', 'Checkout', 'checkout', 99.9);
INSERT INTO "ServiceLevelObjectiveMonitorRule" ("_id", "version", "projectId", "serviceLevelObjectiveId", "name", "isEnabled", "monitorNamePattern")
VALUES ('{slo_rule}', 1, '{project}', '{slo}', 'Watch the checkout', true, 'Checkout.*');

INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
VALUES ('{open}', 1, '{project}', 'Identified', '#ef4444', 1, true, false),
       ('{resolved}', 1, '{project}', 'Resolved', '#22c55e', 3, false, true);
INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
VALUES ('{high}', 1, '{project}', 'High', 'high', '#f97316', 1);
INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId")
VALUES ('{expected}', 1, '{project}', 'orders is late', '{open}', '{high}'),
       ('{no_issue}', 1, '{project}', 'refunds is late', '{open}', '{high}');
INSERT INTO "AlertStateTimeline" ("version", "projectId", "alertId", "alertStateId")
SELECT 1, '{project}', "_id", '{open}' FROM "Alert";
INSERT INTO "DataAlert" ("version", "projectId", "alertId")
SELECT 1, '{project}', "_id" FROM "Alert";

INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug")
VALUES ('{schedule}', 1, '{project}', 'Primary', 'primary');
"#;

/// The ids of the records that a text names in braces, each made when its name is first read.
struct Records(HashMap<String, String>);

impl Records {
    /// `text`, with the id of each record it names.
    fn ids_in(&mut self, text: &str) -> String {
        let mut told = String::new();
        for (index, part) in text.split('{').enumerate() {
            let named = part.split_once('}').filter(|(name, _)| {
                let is_letter = |letter: char| letter.is_ascii_lowercase() || letter == '_';
                index > 0 && !name.is_empty() && name.chars().all(is_letter)
            });
            if let Some((name, rest)) = named {
                let id = self.0.entry(name.to_string());
                told.push_str(id.or_insert_with(|| Uuid::new_v4().to_string()));
                told.push_str(rest);
            } else {
                told.push_str(if index > 0 { "{" } else { "" });
                told.push_str(part);
            }
        }
        told
    }
}

/// What `log` was told since it held `events` and `updates`, in the words of [`DEEDS`]: that of
/// `person` in `project`. The records they made come first.
fn told_since(
    log: &RecordingAuditEmitter,
    (events, updates): (usize, usize),
    (person, project): (&str, &str),
) -> (Vec<String>, Option<String>) {
    let is_theirs = |event: &AuditEvent| {
        event.actor_type == "User"
            && event.user_id.as_deref() == Some(person)
            && event.tenant_id.as_deref() == Some(project)
    };
    let mut told = Vec::new();
    let mut made = None;
    for event in log
        .events()
        .iter()
        .skip(events)
        .filter(|event| is_theirs(event))
    {
        told.push(format!(
            "{} {}",
            event.operation.to_lowercase(),
            event.table_name
        ));
        made = Some(event.record_id.clone());
    }
    let updates = log.updates().into_iter().skip(updates);
    for update in updates.filter(|update| is_theirs(&update.event)) {
        let changed = |column: &&String| update.before.get(*column) != update.after.get(*column);
        let mut columns: Vec<&str> = update
            .after
            .keys()
            .filter(changed)
            .map(String::as_str)
            .collect();
        columns.sort_unstable();
        let (table, record) = (&update.event.table_name, &update.event.record_id);
        told.push(format!("update {table} {record}: {}", columns.join(", ")));
    }
    (told, made)
}

#[test]
fn what_oneuptime_does_because_somebody_asked_is_in_the_audit_log_as_theirs() -> TestResult {
    let (_, list) = GUIDE
        .split_once("whether or not the project stores system events:\n\n")
        .ok_or("no list in the guide")?;
    let (list, _) = list.split_once("\n\n").ok_or("no end of the list")?;
    let points: Vec<&str> = list.lines().collect();
    assert_eq!(points.len(), POINTS.len(), "{points:#?}");
    for (point, begins) in points.iter().zip(POINTS) {
        assert!(point.starts_with(begins), "{point}");
    }

    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let files = image()?;
        // No workers, which would move the waiting runs along.
        let env = services.env(&[("ENABLED_FEATURES", "identity,base-api,runbook")]);
        let module = Arc::new(AuditLogging::default());
        let enterprise = Arc::clone(&module) as Arc<dyn EnterpriseModule>;
        let server = compose_with(&env, files.path(), Vec::new(), Some(enterprise)).await?;
        mounted(&server).await?;

        let pool = services.db.connect().await?;
        let (person, project) = (Uuid::new_v4(), Uuid::new_v4());
        let cookie = signed_in_owner(&pool, &env, person, project).await?;
        let (person, project) = (person.to_string(), project.to_string());
        let mut records = Records(HashMap::from([("project".to_string(), project.clone())]));
        sqlx::raw_sql(sqlx::AssertSqlSafe(records.ids_in(SEED)))
            .execute(&pool)
            .await?;

        let headers = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];
        let log = &module.audit;
        for (path, body, leaves) in DEEDS {
            let before = (log.events().len(), log.updates().len());
            // Runbook runs are asked for at the server's root, everything else under `/api`.
            let root = if path.starts_with("runbook/") {
                ""
            } else {
                "/api"
            };
            let path = records.ids_in(&format!("{root}/{path}"));
            let leaves: Vec<String> = leaves.iter().map(|entry| records.ids_in(entry)).collect();
            let body = serde_json::from_str(body)?;
            let answer = post_json(&server.router, &path, &body, &headers).await?;
            assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.body);
            let (told, made) = told_since(log, before, (&person, &project));
            assert_eq!(told, leaves, "{path}: {}", answer.body);
            if let Some(made) = made {
                records.0.insert("made".to_string(), made);
            }
        }
        Ok(())
    })
}

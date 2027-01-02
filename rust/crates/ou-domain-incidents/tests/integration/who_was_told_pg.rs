//! "Who was told" on an incident or an alert, asked over HTTP on PostgreSQL: each reader is told
//! what their role lets them read, and of the rest only how much there is.

use crate::on_call_world::{
    Kind, Level, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN, FAY, PROJECT,
};
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::build_router;
use ou_domain_incidents::pg::PgIncidentsStore;
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, NotificationDispatcher, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, SystemClock,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "who-was-told";

/// The kinds of record that say who was told about them, as their addresses name them.
const KINDS: [(Kind, &str); 2] = [(Kind::Incident, "incident"), (Kind::Alert, "alert")];

async fn run_sql(w: &OnCallWorld, sql: String) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&w.pool)
        .await?;
    Ok(())
}

/// What the server answers Cat about who was told of a record.
struct Asked<'a> {
    world: &'a OnCallWorld,
    plan: PlanType,
    /// What her role in the project lets her do.
    permissions: Vec<UserPermission>,
}

impl<'a> Asked<'a> {
    /// By somebody who may read incidents and alerts, and what else `permissions` say.
    fn by(world: &'a OnCallWorld, permissions: impl IntoIterator<Item = UserPermission>) -> Self {
        let records = ["ReadProjectIncident", "ReadAlert"].map(UserPermission::allow);
        Self {
            world,
            plan: PlanType::Enterprise,
            permissions: records.into_iter().chain(permissions).collect(),
        }
    }

    /// About the incident or the alert `record`, as `kind` names it in its address.
    async fn about(&self, kind: &str, record: Uuid) -> TestResult<Value> {
        let members = InMemoryAuthResolver::new(SECRET);
        members.add_project(ProjectAuthState {
            project_id: PROJECT.to_string(),
            is_blocked: false,
            current_plan: Some(self.plan),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        members.set_user_global_permissions(
            CAT.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![PROJECT.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        members.set_user_tenant_permissions(
            CAT.to_string(),
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: self.permissions.clone(),
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = members.sign_user_jwt(&UserSessionClaims {
            user_id: CAT.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let world = self.world;
        let state = IncidentsDomainState::new(
            Arc::new(members),
            Arc::new(PgIncidentsStore::new(world.pool.clone())),
            Arc::clone(&world.store),
            Arc::new(ReferenceAiDraftProvider),
            Arc::new(ReferenceTranscriptProvider::default()),
            Arc::clone(&world.live) as Arc<dyn NotificationDispatcher>,
            SECRET,
            Arc::new(SystemClock),
            IncidentsSharedParts::in_process(),
        );
        state.set_record_service(Arc::clone(&world.service));
        let request = Request::builder()
            .uri(format!("/who-was-told/{kind}/{record}"))
            .header(HEADER_PROJECT_ID, PROJECT.to_string())
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())?;
        let answer = build_router(state).oneshot(request).await?;
        let status = answer.status();
        let body = to_bytes(answer.into_body(), usize::MAX).await?;
        let body: Value = serde_json::from_slice(&body)?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(body)
    }
}

/// The `field` of each item of `list`, in alphabetical order.
fn each<'a>(list: &'a Value, field: &str) -> Vec<&'a str> {
    let items = list.as_array().into_iter().flatten();
    let mut said: Vec<&str> = items.filter_map(|item| item[field].as_str()).collect();
    said.sort_unstable();
    said
}

/// Opens a record that names `policies`, and waits until each has paged its one person.
async fn open(w: &OnCallWorld, kind: Kind, policies: &[Uuid]) -> TestResult<Uuid> {
    let record = w.open(kind, Severity::Critical, policies).await?;
    w.wait_for_people(kind, record, policies.len()).await?;
    w.settle().await;
    Ok(record)
}

/// Whoever may read what is on call for `policy` alone: `policy` gets a label, and their role is
/// limited to it.
async fn on_call_for(w: &OnCallWorld, policy: Uuid) -> TestResult<UserPermission> {
    let label = Uuid::new_v4();
    let labelled = format!(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ('{label}', 1, '{PROJECT}', 'Checkout', 'checkout', '#22c55e');
           INSERT INTO "OnCallDutyPolicyLabel" ("onCallDutyPolicyId", "labelId")
           VALUES ('{policy}', '{label}');"#
    );
    run_sql(w, labelled).await?;
    Ok(UserPermission::allow("OnCallViewer").with_labels([label.to_string()]))
}

/// The policy's name, its levels, whom it paged and when are told only to those who may read the
/// policy. Everybody else is told that there is a run more.
#[tokio::test]
async fn a_run_of_a_policy_the_reader_may_not_read_is_only_counted() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let security = w.policy("Security", &[(&[BOB], 30)]).await?;
    let limited = on_call_for(&w, payments).await?;
    for (kind, slug) in KINDS {
        let record = open(&w, kind, &[payments, security]).await?;

        let told = Asked::by(&w, [limited.clone()]).about(slug, record).await?;
        assert_eq!(each(&told["runs"], "policyName"), ["Payments"], "{told}");
        assert_eq!(each(&told["people"], "name"), ["Ada Lovelace"], "{told}");
        let page = &told["people"][0]["pages"][0];
        assert_eq!(page["policyName"], "Payments", "{told}");
        assert_eq!(page["levelName"], "Level 1", "{told}");
        assert_eq!(told["hiddenRunCount"], 1, "{told}");
        let hidden = [security.to_string(), BOB.to_string()];
        for name in ["Security", "Bob"]
            .into_iter()
            .chain(hidden.iter().map(String::as_str))
        {
            assert!(!told.to_string().contains(name), "{name}: {told}");
        }

        let owner = UserPermission::allow("ProjectOwner");
        let told = Asked::by(&w, [owner]).about(slug, record).await?;
        assert_eq!(
            each(&told["runs"], "policyName"),
            ["Payments", "Security"],
            "{told}"
        );
        assert_eq!(
            each(&told["people"], "name"),
            ["Ada Lovelace", "Bob Kahn"],
            "{told}"
        );
        assert_eq!(told["hiddenRunCount"], 0, "{told}");
    }
    Ok(())
}

/// A role that may read no run at all is told how many there are.
#[tokio::test]
async fn whoever_may_read_no_run_is_told_how_many_there_are() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let security = w.policy("Security", &[(&[BOB], 30)]).await?;
    for (kind, slug) in KINDS {
        let record = open(&w, kind, &[payments, security]).await?;
        let told = Asked::by(&w, []).about(slug, record).await?;
        for list in ["runs", "people", "notPaged"] {
            assert_eq!(
                told[list].as_array().map(Vec::len),
                Some(0),
                "{list}: {told}"
            );
        }
        assert_eq!(told["hiddenRunCount"], 2, "{told}");
    }
    Ok(())
}

/// On a plan that does not include on-call, runs are neither shown nor counted.
#[tokio::test]
async fn runs_are_neither_shown_nor_counted_on_a_plan_without_on_call() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 30)]).await?;
    for (kind, slug) in KINDS {
        let record = open(&w, kind, &[payments]).await?;
        let mut asked = Asked::by(&w, [UserPermission::allow("ProjectOwner")]);
        asked.plan = PlanType::Free;
        let told = asked.about(slug, record).await?;
        assert_eq!(told["runs"].as_array().map(Vec::len), Some(0), "{told}");
        assert_eq!(told["hiddenRunCount"], 0, "{told}");
        assert!(!told.to_string().contains("Payments"), "{told}");
    }
    Ok(())
}

/// A direct page runs no policy, so there is none to read it by: whoever may read runs is told
/// of it, and a role limited to some policies that there is one more.
#[tokio::test]
async fn a_direct_page_is_told_to_whoever_may_read_runs() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let limited = on_call_for(&w, payments).await?;
    for (kind, slug) in KINDS {
        let record = open(&w, kind, &[payments]).await?;
        let direct_page = format!(
            r#"WITH run AS (
                   INSERT INTO "OnCallDutyPolicyExecutionLog" ("version", "projectId", "{}", "status",
                       "statusMessage", "userNotificationEventType", "onCallPolicyExecutionRepeatCount")
                   VALUES (1, '{PROJECT}', '{record}', 'Execution Completed', 'Paged.', '{event}', 1)
                   RETURNING "_id")
               INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("version", "projectId",
                   "onCallDutyPolicyExecutionLogId", "{}", "alertSentToUserId", "status",
                   "statusMessage", "userNotificationEventType")
               SELECT 1, '{PROJECT}', "_id", '{record}', '{BOB}', 'Notification Sent', 'Sent.', '{event}'
               FROM run"#,
            kind.triggered_by(),
            kind.triggered_by(),
            event = kind.event_type(),
        );
        run_sql(&w, direct_page).await?;

        let told = Asked::by(&w, [UserPermission::allow("OnCallViewer")])
            .about(slug, record)
            .await?;
        assert_eq!(
            each(&told["people"], "name"),
            ["Ada Lovelace", "Bob Kahn"],
            "{told}"
        );
        let runs = told["runs"].as_array().ok_or("no runs")?;
        let direct: Vec<&Value> = runs
            .iter()
            .filter(|run| run["isDirectPage"] == true)
            .collect();
        assert_eq!((runs.len(), direct.len()), (2, 1), "{told}");
        assert_eq!(direct[0]["policyName"], "", "{told}");
        assert!(direct[0]["policyId"].is_null(), "{told}");
        assert_eq!(told["hiddenRunCount"], 0, "{told}");

        let told = Asked::by(&w, [limited.clone()]).about(slug, record).await?;
        assert_eq!(each(&told["people"], "name"), ["Ada Lovelace"], "{told}");
        assert_eq!(told["hiddenRunCount"], 1, "{told}");
    }
    Ok(())
}

/// One answer lists the latest 500 runs, and says that there are more. The older ones are no
/// runs that the reader may not read.
#[tokio::test]
async fn more_runs_than_one_answer_lists_are_not_counted_as_hidden() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let security = w.policy("Security", &[(&[BOB], 30)]).await?;
    let limited = on_call_for(&w, payments).await?;
    for (kind, slug) in KINDS {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        for (policy, runs) in [(payments, 502), (security, 3)] {
            let runs = format!(
                r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("version", "projectId", "onCallDutyPolicyId",
                       "{}", "status", "statusMessage", "userNotificationEventType",
                       "lastExecutedEscalationRuleOrder", "onCallPolicyExecutionRepeatCount", "createdAt")
                   SELECT 1, '{PROJECT}', '{policy}', '{record}', 'Execution Completed', 'Run ' || n, '{}', 1, 1,
                       now() - n * interval '1 minute'
                   FROM generate_series(1, {runs}) n"#,
                kind.triggered_by(),
                kind.event_type(),
            );
            run_sql(&w, runs).await?;
        }
        let told = Asked::by(&w, [limited.clone()]).about(slug, record).await?;
        let runs = told["runs"].as_array().ok_or("no runs")?;
        assert_eq!(runs.len(), 500);
        assert_eq!(runs[0]["statusMessage"], "Run 500");
        assert_eq!(runs[499]["statusMessage"], "Run 1");
        assert_eq!(told["isTruncated"], true);
        assert_eq!(told["hiddenRunCount"], 3);
    }
    Ok(())
}

/// Writes a row of `log` about the record, with `columns` as its texts, `minute` minutes after
/// the first.
async fn log(
    w: &OnCallWorld,
    (kind, record): (&str, Uuid),
    log: &str,
    minute: u8,
    columns: &[(&str, &str)],
) -> TestResult {
    let names: Vec<String> = columns
        .iter()
        .map(|(name, _)| format!(r#""{name}""#))
        .collect();
    let values: Vec<String> = columns
        .iter()
        .map(|(_, value)| format!("'{value}'"))
        .collect();
    let row = format!(
        r#"INSERT INTO "{log}" ("version", "projectId", "{kind}Id", "createdAt", {})
           VALUES (1, '{PROJECT}', '{record}', timestamptz '2026-06-10 12:00Z' + interval '{minute} minutes', {})"#,
        names.join(", "),
        values.join(", "),
    );
    run_sql(w, row).await
}

/// A status page of the project.
async fn status_page(w: &OnCallWorld) -> TestResult<Uuid> {
    let page = Uuid::new_v4();
    run_sql(
        w,
        format!(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{page}', 1, '{PROJECT}', 'Public', 'public')"#
        ),
    )
    .await?;
    Ok(page)
}

/// Each of the eight logs tells whom a notification went to, or where. A webhook's address can
/// hold its key, so only its host is told.
#[tokio::test]
async fn each_log_tells_whom_or_what_its_notifications_went_to() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let page = status_page(&w).await?.to_string();
    let (ada, bob) = (ADA.to_string(), BOB.to_string());
    let nameless = format!(r#"UPDATE "User" SET "name" = NULL WHERE "_id" = '{BOB}'"#);
    run_sql(&w, nameless).await?;
    for (kind, slug) in KINDS {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        let logs: [(&str, &[(&str, &str)]); 12] = [
            (
                "EmailLog",
                &[
                    ("userId", &ada),
                    ("toEmail", "ada@example.com"),
                    ("subject", "Checkout down"),
                    ("status", "Success"),
                ],
            ),
            (
                "SmsLog",
                &[
                    ("userId", &bob),
                    ("toNumber", "+14155550101"),
                    ("status", "Delivered"),
                ],
            ),
            (
                "CallLog",
                &[
                    ("toNumber", "+14155550199"),
                    ("callData", "{}"),
                    ("status", "Missed Call"),
                ],
            ),
            (
                "PushNotificationLog",
                &[
                    ("deviceName", "Phone of Ada"),
                    ("title", "Checkout down"),
                    ("status", "Success"),
                ],
            ),
            (
                "WhatsAppLog",
                &[("toNumber", "+14155550188"), ("status", "Queued")],
            ),
            (
                "TelegramLog",
                &[("toChatId", "98765"), ("status", "Success")],
            ),
            (
                "WebhookLog",
                &[
                    ("webhookUrl", "https://hooks.example.com/services/SECRET"),
                    ("status", "Error"),
                    ("statusMessage", "It answered 500."),
                ],
            ),
            (
                "WorkspaceNotificationLog",
                &[
                    ("workspaceType", "MicrosoftTeams"),
                    ("actionType", "SendMessage"),
                    ("channelId", "19:c1"),
                    ("channelName", "Incidents"),
                    ("status", "Success"),
                ],
            ),
            (
                "WorkspaceNotificationLog",
                &[
                    ("workspaceType", "Slack"),
                    ("actionType", "SendMessage"),
                    ("channelId", "C123"),
                    ("channelName", "#incidents"),
                    ("threadId", "1700000001.000002"),
                    ("status", "Success"),
                ],
            ),
            // The rest is no message to anybody of the project.
            (
                "WorkspaceNotificationLog",
                &[
                    ("workspaceType", "Slack"),
                    ("actionType", "CreateChannel"),
                    ("channelName", "made for it"),
                    ("status", "Success"),
                ],
            ),
            (
                "EmailLog",
                &[
                    ("statusPageId", &page),
                    ("toEmail", "subscriber@example.com"),
                    ("subject", "Checkout down"),
                    ("status", "Success"),
                ],
            ),
            (
                "SmsLog",
                &[
                    ("statusPageId", &page),
                    ("toNumber", "+14155550177"),
                    ("status", "Error"),
                ],
            ),
        ];
        for (minute, (table, columns)) in (0..).zip(logs) {
            log(&w, (slug, record), table, minute, columns).await?;
        }

        let owner = UserPermission::allow("ProjectOwner");
        let told = Asked::by(&w, [owner]).about(slug, record).await?;
        let of = |list: &str, field: &str| -> Vec<Value> {
            let items = told[list].as_array().into_iter().flatten();
            items.map(|item| item[field].clone()).collect()
        };
        assert_eq!(
            of("people", "name"),
            ["Ada Lovelace", "bob@example.com"],
            "{told}"
        );
        assert_eq!(of("people", "status"), ["Told", "Told"], "{told}");
        assert_eq!(
            of("channels", "name"),
            [
                "+14155550199",
                "Phone of Ada",
                "+14155550188",
                "98765",
                "hooks.example.com",
                "Incidents",
                "#incidents"
            ],
            "{told}"
        );
        assert_eq!(
            of("channels", "channel"),
            [
                "Call",
                "Push",
                "WhatsApp",
                "Telegram",
                "Webhook",
                "Microsoft Teams",
                "Slack"
            ],
            "{told}"
        );
        assert_eq!(
            of("channels", "status"),
            ["Told", "Told", "Sending", "Told", "Failed", "Told", "Told"],
            "{told}"
        );
        assert_eq!(
            told["channels"][6]["notifications"][0]["messageUrl"],
            "https://slack.com/archives/C123/p1700000001000002"
        );
        let why = &told["channels"][4]["notifications"][0]["statusMessage"];
        assert_eq!(why, "It answered 500.", "{told}");
        assert_eq!(told["hiddenNotificationCount"], 0, "{told}");
        for untold in ["SECRET", "made for it", "subscriber@example.com", "50177"] {
            assert!(!told.to_string().contains(untold), "{untold}: {told}");
        }

        // Whoever may read emails alone is told of the rest how much there is, and who may read
        // none of the logs is told of all.
        let emails = UserPermission::allow("ReadEmailLog");
        let told = Asked::by(&w, [emails]).about(slug, record).await?;
        assert_eq!(each(&told["people"], "name"), ["Ada Lovelace"], "{told}");
        assert_eq!(told["channels"], json!([]), "{told}");
        assert_eq!(told["hiddenNotificationCount"], 8, "{told}");
        let told = Asked::by(&w, []).about(slug, record).await?;
        assert_eq!(told["people"], json!([]), "{told}");
        assert_eq!(told["channels"], json!([]), "{told}");
        assert_eq!(told["hiddenNotificationCount"], 9, "{told}");
    }
    Ok(())
}

/// A project that has run out of balance sends no SMS: whoever it was for was not told.
#[tokio::test]
async fn whoever_was_to_get_a_message_that_was_never_sent_was_not_told() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let why = "The project has too little balance to send this SMS.";
    let ada = ADA.to_string();
    for (kind, slug) in KINDS {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        let sms = [
            ("userId", ada.as_str()),
            ("toNumber", "+14155550101"),
            ("status", "Low Balance"),
            ("statusMessage", why),
        ];
        log(&w, (slug, record), "SmsLog", 0, &sms).await?;
        let told = Asked::by(&w, [UserPermission::allow("ReadSmsLog")])
            .about(slug, record)
            .await?;
        let person = &told["people"][0];
        assert_eq!(person["name"], "Ada Lovelace", "{told}");
        assert_eq!(person["status"], "Failed", "{told}");
        assert_eq!(person["failedCount"], 1, "{told}");
        assert_eq!(person["notifications"][0]["status"], "Failed", "{told}");
        assert_eq!(person["notifications"][0]["statusMessage"], why, "{told}");
    }
    Ok(())
}

/// Each person that a run paged with why it paged them: through their team, on call in a
/// schedule, or for somebody who is away. The run names who acknowledged it.
#[tokio::test]
async fn a_run_says_why_it_paged_each_person_and_who_acknowledged_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let platform = w.team("Platform", &[BOB]).await?;
    let nights = w.schedule("Nights", &[DAN]).await?;
    w.away(ADA, Some(FAY), Utc::now() + Duration::hours(1))
        .await?;
    let level = Level {
        people: &[ADA],
        teams: &[platform],
        schedules: &[nights],
        minutes: 30,
        ..Level::default()
    };
    let payments = w.policy_of("Payments", &[level]).await?;
    for (kind, slug) in KINDS {
        let record = w.open(kind, Severity::Critical, &[payments]).await?;
        w.wait_for_people(kind, record, 3).await?;
        w.settle().await;
        let acknowledge = format!("/on-call-page/acknowledge/{slug}/{record}");
        w.request(BOB, Method::POST, &acknowledge).await?;
        w.settle().await;

        let ask = async || {
            let owner = UserPermission::allow("ProjectOwner");
            Asked::by(&w, [owner]).about(slug, record).await
        };
        let told = ask().await?;
        let run = &told["runs"][0];
        assert_eq!(run["policyName"], "Payments", "{told}");
        assert_eq!(run["acknowledgedByName"], "Bob Kahn", "{told}");
        assert!(run["acknowledgedAt"].is_string(), "{told}");
        assert_eq!(each(&told["people"], "name").len(), 3, "{told}");
        for (name, stands, why, reason) in [
            ("Bob Kahn", "Acknowledged", "teamName", "Platform"),
            ("Dan Rather", "Told", "scheduleName", "Nights"),
            ("Fay Wray", "Told", "coveringForName", "Ada Lovelace"),
        ] {
            let people = told["people"].as_array().into_iter().flatten();
            let person = people
                .filter(|person| person["name"] == name)
                .collect::<Vec<_>>();
            let [person] = person.as_slice() else {
                return Err(format!("{name}: {told}").into());
            };
            assert_eq!(person["status"], stands, "{name}: {told}");
            assert_eq!(person["pages"].as_array().map(Vec::len), Some(1), "{told}");
            let page = &person["pages"][0];
            assert_eq!(page["runId"], run["id"], "{name}: {told}");
            assert_eq!(page["levelOrder"], 1, "{name}: {told}");
            assert_eq!(page["levelName"], "Level 1", "{name}: {told}");
            assert_eq!(page["channels"], json!(["Email"]), "{name}: {told}");
            for one in ["teamName", "scheduleName", "coveringForName"] {
                let said = if one == why {
                    json!(reason)
                } else {
                    Value::Null
                };
                assert_eq!(page[one], said, "{name}, {one}: {told}");
            }
        }

        // A level is told by its name of today, and one that is gone by the name it had.
        let level = |change: &str| {
            format!(
                r#"UPDATE "OnCallDutyPolicyEscalationRule" SET {change}
                   WHERE "onCallDutyPolicyId" = '{payments}'"#
            )
        };
        run_sql(&w, level(r#""name" = 'First line'"#)).await?;
        let told = ask().await?;
        assert_eq!(
            told["people"][0]["pages"][0]["levelName"], "First line",
            "{told}"
        );
        run_sql(&w, level(r#""deletedAt" = now()"#)).await?;
        let told = ask().await?;
        assert_eq!(
            told["people"][0]["pages"][0]["levelName"], "Level 1",
            "{told}"
        );
        run_sql(&w, level(r#""deletedAt" = NULL, "name" = 'Level 1'"#)).await?;
    }
    Ok(())
}

/// An incident says whether its status page subscribers were told of it, and how many messages
/// went out to them, to whoever may read the logs that are counted. An alert has none.
#[tokio::test]
async fn an_incidents_subscribers_are_counted_and_never_listed() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let page = status_page(&w).await?.to_string();
    for (kind, slug) in KINDS {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        for (minute, status) in (0..).zip(["Success", "Marked as Spam", "Error", "Bounced"]) {
            let email = [
                ("statusPageId", page.as_str()),
                ("toEmail", "subscriber@example.com"),
                ("subject", "Checkout down"),
                ("status", status),
            ];
            log(&w, (slug, record), "EmailLog", minute, &email).await?;
        }
        for (minute, status) in (4..).zip(["Sent", "Low Balance", "Undelivered", "Failed"]) {
            let sms = [
                ("statusPageId", page.as_str()),
                ("toNumber", "+14155550177"),
                ("status", status),
            ];
            log(&w, (slug, record), "SmsLog", minute, &sms).await?;
        }
        if kind == Kind::Incident {
            run_sql(
                &w,
                format!(
                    r#"UPDATE "Incident" SET "subscriberNotificationStatusOnIncidentCreated" = 'Success',
                           "subscriberNotificationStatusMessage" = 'Sent to 8 subscribers.'
                       WHERE "_id" = '{record}'"#
                ),
            )
            .await?;
        }
        let logs = ["ReadEmailLog", "ReadSmsLog"].map(UserPermission::allow);
        for (permissions, sent, failed, are_readable) in
            [(logs.to_vec(), 3, 5, true), (Vec::new(), 0, 0, false)]
        {
            let told = Asked::by(&w, permissions).about(slug, record).await?;
            let expected = match kind {
                Kind::Incident => json!({
                    "status": "Success",
                    "statusMessage": "Sent to 8 subscribers.",
                    "sentCount": sent,
                    "failedCount": failed,
                    "areCountsReadable": are_readable,
                }),
                _ => Value::Null,
            };
            assert_eq!(told["subscribers"], expected, "{told}");
            assert_eq!(told["channels"], json!([]), "{told}");
            assert_eq!(told["hiddenNotificationCount"], 0, "{told}");
            assert!(
                !told.to_string().contains("subscriber@example.com"),
                "{told}"
            );
        }
    }
    Ok(())
}

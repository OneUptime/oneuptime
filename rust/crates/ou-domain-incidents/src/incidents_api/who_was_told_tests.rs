use super::answer::{channel_of, Told};
use super::log_status::{Delivery, LogKind, StatusLine};
use super::read::{host_of, Log, Run, Step, Why};
use super::*;
use crate::state::{
    AlertRecord, InMemoryIncidentsStore, InMemoryOnCallStore, IncidentRecord, IncidentsDomainState,
    IncidentsStore, ManualClock, PrivacyScope,
};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_notifications::held_messages::{HELD, SENT_IN_SUMMARY};
use serde_json::json;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

const ANSWERED: &str = "Call ID: CA1342fe. The call was answered and lasted 42 seconds.";
const TAKEN_BY_THE_GATEWAY: &str = "Sent to the SMS and call gateway (HTTP 200).";

/// A minute of the hour the record was opened in.
fn at(minute: u32) -> String {
    format!("2026-11-17T10:{minute:02}:00.000Z")
}

fn run() -> Run {
    Run {
        id: "run-1".to_string(),
        policy_id: Some("policy-1".to_string()),
        policy_name: "Default".to_string(),
        is_direct_page: false,
        status: "Executing".to_string(),
        status_message: String::new(),
        user_notification_event_type: None,
        started_at: at(0),
        acknowledged_at: None,
        acknowledged_by_name: None,
    }
}

/// A step of that run about `user_id`, or about a target that reached nobody.
fn step(id: &str, user_id: Option<&str>, status: &str) -> Step {
    Step {
        id: id.to_string(),
        run_id: "run-1".to_string(),
        user_id: user_id.map(str::to_string),
        user_name: None,
        status: status.to_string(),
        status_message: String::new(),
        created_at: at(1),
        is_acknowledged: false,
        acknowledged_at: None,
        channels: Vec::new(),
        why: Why::default(),
        covering_for_name: None,
    }
}

/// A log of a notification to nobody by name.
fn log(id: &str, kind: LogKind, status: &str) -> Log {
    Log {
        id: id.to_string(),
        kind,
        status: status.to_string(),
        status_message: None,
        error_code: None,
        created_at: at(1),
        user_id: None,
        user_name: None,
        is_on_call_page: false,
        address: None,
        workspace_type: None,
        channel_id: None,
        channel_name: None,
        thread_id: None,
    }
}

/// A log of a notification to Ana.
fn to_ana(id: &str, kind: LogKind, status: &str) -> Log {
    Log {
        user_id: Some("ana".to_string()),
        ..log(id, kind, status)
    }
}

/// A log of a message in a channel of Slack.
fn in_slack(id: &str, status: &str) -> Log {
    Log {
        workspace_type: Some("Slack".to_string()),
        channel_id: Some("C1".to_string()),
        channel_name: Some("#incidents".to_string()),
        ..log(id, LogKind::Workspace, status)
    }
}

fn told(steps: Vec<Step>, logs: Vec<Log>) -> Value {
    json!(Told::of(&[run()], steps, logs))
}

/// The `field` of each item of `list`, in its order.
fn each<'a>(list: &'a Value, field: &str) -> Vec<&'a str> {
    let items = list.as_array().into_iter().flatten();
    items.filter_map(|item| item[field].as_str()).collect()
}

/// A notification that did not go out is never counted as sent, and one that did is no failure:
/// every status that a log has.
#[test]
fn every_status_of_every_log_says_whether_its_notification_went_out() {
    use Delivery::{Delivered, Failed, NotAnswered, Sending, Sent};
    let logs: [(LogKind, &[(&str, Delivery)]); 8] = [
        (
            LogKind::Email,
            &[
                ("Success", Sent),
                ("Error", Failed),
                ("Delivered", Delivered),
                ("Bounced", Failed),
                ("Marked as Spam", Sent),
            ],
        ),
        (
            LogKind::Sms,
            &[
                ("Success", Sent),
                ("Error", Failed),
                ("Low Balance", Failed),
                ("Sending", Sending),
                ("Sent", Sent),
                ("Delivered", Delivered),
                ("Undelivered", Failed),
                ("Failed", Failed),
                (HELD, Sending),
                (SENT_IN_SUMMARY, Sent),
            ],
        ),
        (
            LogKind::Call,
            &[
                ("Calling", Sent),
                ("Success", Sent),
                ("Error", Failed),
                ("Low Balance", Failed),
                ("Missed Call", NotAnswered),
                ("Busy", NotAnswered),
                ("Voicemail", NotAnswered),
                (HELD, Sending),
                (SENT_IN_SUMMARY, Sent),
            ],
        ),
        (LogKind::Push, &[("Success", Sent), ("Error", Failed)]),
        (
            LogKind::WhatsApp,
            &[
                ("Success", Sent),
                ("Sent", Sent),
                ("Delivered", Delivered),
                ("Read", Delivered),
                ("Failed", Failed),
                ("Deleted", Failed),
                ("Warning", Sent),
                ("Queued", Sending),
                ("Error", Failed),
                ("Low Balance", Failed),
                ("Not Verified", Failed),
                ("Unknown", Failed),
            ],
        ),
        (
            LogKind::Telegram,
            &[
                ("Success", Sent),
                ("Sent", Sent),
                ("Delivered", Delivered),
                ("Read", Delivered),
                ("Failed", Failed),
                ("Queued", Sending),
                ("Error", Failed),
                ("Low Balance", Failed),
                ("Not Verified", Failed),
                ("Unknown", Failed),
            ],
        ),
        (LogKind::Webhook, &[("Success", Sent), ("Error", Failed)]),
        (LogKind::Workspace, &[("Success", Sent), ("Error", Failed)]),
    ];
    assert_eq!(logs.map(|(kind, _)| kind), LogKind::ALL);
    for (kind, statuses) in logs {
        for (status, delivery) in statuses {
            assert_eq!(
                Delivery::of(kind, status, None),
                *delivery,
                "{kind:?}: {status}"
            );
        }
        for unknown in ["", "Odd"] {
            assert_eq!(
                Delivery::of(kind, unknown, None),
                Failed,
                "{kind:?}: {unknown}"
            );
        }
    }
    let out = [Sending, Sent, Delivered, NotAnswered, Failed].map(Delivery::is_out);
    assert_eq!(out, [false, true, true, true, false]);
}

/// A call that somebody picked up reached them. The server's own gateway says nothing of a
/// message after it took it.
#[test]
fn a_logs_message_says_whether_a_call_was_picked_up_and_whether_a_gateway_has_the_last_word() {
    for (kind, status, message, line, delivery) in [
        (
            LogKind::Call,
            "Success",
            ANSWERED,
            Some(StatusLine::Answered),
            Delivery::Delivered,
        ),
        (
            LogKind::Call,
            "Success",
            TAKEN_BY_THE_GATEWAY,
            Some(StatusLine::SentToGateway),
            Delivery::Sent,
        ),
        (
            LogKind::Call,
            "Success",
            "Call ID: CA1342fe",
            None,
            Delivery::Sent,
        ),
        (
            LogKind::Call,
            "Calling",
            "Call ID: CA1342fe",
            None,
            Delivery::Sent,
        ),
        (
            LogKind::Sms,
            "Sent",
            TAKEN_BY_THE_GATEWAY,
            Some(StatusLine::SentToGateway),
            Delivery::Sent,
        ),
        (
            LogKind::Sms,
            "Sent",
            "Delivery status: Sent. Message ID: SM1342fe.",
            None,
            Delivery::Sent,
        ),
        (LogKind::Telegram, "Sent", "", None, Delivery::Sent),
    ] {
        let said = StatusLine::of(kind, status, Some(message));
        assert_eq!(said, line, "{kind:?} {status}: {message}");
        assert_eq!(
            Delivery::of(kind, status, said),
            delivery,
            "{kind:?} {status}: {message}"
        );
        let mut log = to_ana("log", kind, status);
        log.status_message = Some(message.to_string());
        let told = told(Vec::new(), vec![log]);
        let notification = &told["people"][0]["notifications"][0];
        let mut in_the_logs_words = json!({ "kind": kind, "status": status });
        if let Some(line) = line {
            in_the_logs_words["line"] = json!(line);
        }
        assert_eq!(notification["logStatus"], in_the_logs_words, "{told}");
        // What the log says of one that went out names its provider's id.
        assert!(notification.get("statusMessage").is_none(), "{told}");
        assert!(!told.to_string().contains("1342fe"), "{told}");
        assert_eq!(told["people"][0]["status"], "Told", "{told}");
        assert_eq!(told["people"][0]["failedCount"], 0, "{told}");
    }
}

#[test]
fn a_notification_is_told_by_the_channel_it_went_out_by() {
    for (kind, channel) in [
        (LogKind::Email, "Email"),
        (LogKind::Sms, "SMS"),
        (LogKind::Call, "Call"),
        (LogKind::Push, "Push"),
        (LogKind::WhatsApp, "WhatsApp"),
        (LogKind::Telegram, "Telegram"),
        (LogKind::Webhook, "Webhook"),
    ] {
        assert_eq!(channel_of(&log("log", kind, "Success")), channel);
    }
    for (workspace, channel) in [
        ("Slack", "Slack"),
        ("MicrosoftTeams", "Microsoft Teams"),
        ("Mattermost", "Mattermost"),
        ("Matrix", "Matrix"),
    ] {
        let message = Log {
            workspace_type: Some(workspace.to_string()),
            ..log("log", LogKind::Workspace, "Success")
        };
        assert_eq!(channel_of(&message), channel);
    }
}

#[test]
fn what_became_of_a_page_is_told_by_its_steps_status() {
    for (status, outcome) in [
        ("Successfully Acknowledged", "Acknowledged"),
        ("Skipped", "Skipped"),
        ("Error", "Failed"),
        ("Notification Sent", "Paged"),
        ("Passed On", "Paged"),
        ("Already Paged", "Paged"),
        ("Started", "Paged"),
        ("Executing", "Paged"),
    ] {
        let told = told(vec![step("step", Some("ana"), status)], Vec::new());
        assert_eq!(
            told["people"][0]["pages"][0]["status"], outcome,
            "{status}: {told}"
        );
    }
    let mut answered = step("step", Some("ana"), "Notification Sent");
    answered.is_acknowledged = true;
    let told = told(vec![answered], Vec::new());
    assert_eq!(told["people"][0]["status"], "Acknowledged", "{told}");
}

/// Somebody is told once something of theirs went out, and has failed only when nothing did.
#[test]
fn a_person_stands_where_the_best_of_their_pages_and_notifications_does() {
    let page = |status: &str| step("step", Some("ana"), status);
    let by_sms = Step {
        channels: vec!["SMS"],
        ..page("Notification Sent")
    };
    let sms = |status: &str| to_ana("log", LogKind::Sms, status);
    for (stands, pages, notifications) in [
        (
            "Acknowledged",
            vec![page("Successfully Acknowledged")],
            vec![sms("Failed")],
        ),
        ("Told", vec![], vec![sms("Failed"), sms("Delivered")]),
        // By a step that kept its channels, with no log they may read.
        ("Told", vec![by_sms], vec![]),
        // By a step older than the channels that steps keep.
        ("Told", vec![page("Notification Sent")], vec![]),
        ("Sending", vec![], vec![sms("Sending"), sms("Failed")]),
        (
            "Sending",
            vec![page("Notification Sent")],
            vec![sms("Sending"), sms("Failed")],
        ),
        ("Sending", vec![page("Started")], vec![]),
        ("Sending", vec![page("Executing")], vec![sms("Failed")]),
        ("Failed", vec![], vec![sms("Failed"), sms("Low Balance")]),
        (
            "Failed",
            vec![page("Notification Sent")],
            vec![sms("Low Balance")],
        ),
        ("Failed", vec![page("Error")], vec![]),
        ("Skipped", vec![page("Skipped"), page("Skipped")], vec![]),
    ] {
        let told = told(pages, notifications);
        assert_eq!(told["people"][0]["status"], stands, "{told}");
    }
}

#[test]
fn somebody_who_was_paged_and_emailed_is_one_person_with_both_in_order_of_time() {
    let paged = Step {
        user_name: Some("Ana Lopez".to_string()),
        channels: vec!["SMS"],
        why: Why {
            level_order: Some(1),
            level_name: Some("First line".to_string()),
            team_name: Some("Platform".to_string()),
            ..Why::default()
        },
        ..step("page", Some("ana"), "Notification Sent")
    };
    let email = Log {
        user_id: Some("ANA".to_string()),
        created_at: at(5),
        ..to_ana("email", LogKind::Email, "Success")
    };
    let sms = Log {
        created_at: at(2),
        is_on_call_page: true,
        ..to_ana("sms", LogKind::Sms, "Delivered")
    };
    let told = told(vec![paged], vec![email, sms]);
    assert_eq!(told["people"].as_array().map(Vec::len), Some(1), "{told}");
    let ana = &told["people"][0];
    assert_eq!(
        (&ana["userId"], &ana["name"], &ana["status"]),
        (&json!("ana"), &json!("Ana Lopez"), &json!("Told")),
    );
    assert_eq!(
        ana["pages"],
        json!([{
            "id": "page",
            "runId": "run-1",
            "policyName": "Default",
            "isDirectPage": false,
            "status": "Paged",
            "statusMessage": "",
            "channels": ["SMS"],
            "pagedAt": at(1),
            "levelOrder": 1,
            "levelName": "First line",
            "teamName": "Platform",
        }])
    );
    assert_eq!(each(&ana["notifications"], "id"), ["sms", "email"]);
    assert_eq!(
        ana["notifications"][0],
        json!({
            "id": "sms",
            "kind": "SMS",
            "channel": "SMS",
            "status": "Delivered",
            "logStatus": { "kind": "SMS", "status": "Delivered" },
            "sentAt": at(2),
            "isOnCallPage": true,
        })
    );
    assert_eq!(
        (&ana["firstAt"], &ana["lastAt"]),
        (&json!(at(1)), &json!(at(5)))
    );
}

#[test]
fn a_page_says_when_it_was_acknowledged_and_a_person_when_they_first_did() {
    let acknowledged = |id: &str, minute| Step {
        is_acknowledged: true,
        acknowledged_at: Some(at(minute)),
        ..step(id, Some("ana"), "Successfully Acknowledged")
    };
    let told = told(
        vec![acknowledged("later", 9), acknowledged("first", 3)],
        Vec::new(),
    );
    let ana = &told["people"][0];
    assert_eq!(ana["status"], "Acknowledged");
    assert_eq!(ana["acknowledgedAt"], at(3));
    assert_eq!(each(&ana["pages"], "acknowledgedAt"), [at(9), at(3)]);
}

#[test]
fn whoever_was_not_paged_is_told_with_the_reason() {
    let opted_out = "Skipped: Dan Wu opted out of on-call notifications for this severity.";
    let nobody = "No one was on call in this schedule.";
    let dan = Step {
        user_name: Some("Dan Wu".to_string()),
        status_message: opted_out.to_string(),
        ..step("dan", Some("dan"), "Skipped")
    };
    let night = Step {
        status_message: nobody.to_string(),
        why: Why {
            level_order: Some(2),
            schedule_name: Some("Night shift".to_string()),
            ..Why::default()
        },
        ..step("gap", None, "Skipped")
    };
    let told = told(vec![dan, night], Vec::new());
    assert_eq!(each(&told["people"], "name"), ["Dan Wu"], "{told}");
    assert_eq!(told["people"][0]["status"], "Skipped", "{told}");
    assert_eq!(
        told["people"][0]["pages"][0]["statusMessage"], opted_out,
        "{told}"
    );
    assert_eq!(
        told["notPaged"],
        json!([{
            "id": "gap",
            "runId": "run-1",
            "policyName": "Default",
            "isDirectPage": false,
            "statusMessage": nobody,
            "at": at(1),
            "levelOrder": 2,
            "scheduleName": "Night shift",
        }])
    );
}

#[test]
fn a_notification_that_did_not_arrive_says_why() {
    let unreachable = Log {
        status_message: Some("The number is unreachable.".to_string()),
        error_code: Some("30003".to_string()),
        ..to_ana("failed", LogKind::Sms, "Undelivered")
    };
    let rang_out = Log {
        status_message: Some("The call was not answered: it rang out.".to_string()),
        ..to_ana("rang out", LogKind::Call, "Missed Call")
    };
    let told = told(Vec::new(), vec![unreachable, rang_out]);
    let ana = &told["people"][0];
    assert_eq!(
        each(&ana["notifications"], "status"),
        ["Failed", "Not Answered"]
    );
    assert_eq!(
        each(&ana["notifications"], "statusMessage"),
        [
            "The number is unreachable.",
            "The call was not answered: it rang out."
        ]
    );
    assert_eq!(each(&ana["notifications"], "errorCode"), ["30003"]);
    // A phone that rang is no failure.
    assert_eq!(
        (&ana["status"], &ana["failedCount"]),
        (&json!("Told"), &json!(1))
    );
}

#[test]
fn each_slack_notification_links_to_its_own_post() {
    let post = |status: &str, ts: &str| Log {
        thread_id: Some(ts.into()),
        ..in_slack(ts, status)
    };
    let logs = vec![
        post("Error", "1700000000.000001"),
        post("Success", "1700000001.000002"),
        post("Success", "1700000002.000003"),
    ];
    let result = told(vec![], logs);
    let notifications = &result["channels"][0]["notifications"];
    assert!(notifications[0].get("messageUrl").is_none());
    assert_eq!(
        notifications[1]["messageUrl"],
        "https://slack.com/archives/C1/p1700000001000002"
    );
    assert_eq!(
        notifications[2]["messageUrl"],
        "https://slack.com/archives/C1/p1700000002000003"
    );
    for log in [
        in_slack("old", "Success"),
        post("Success", "1700000001.00?002"),
        Log {
            channel_id: Some("D123".into()),
            ..post("Success", "1700000001.000002")
        },
        Log {
            workspace_type: Some("MicrosoftTeams".into()),
            ..post("Success", "1700000001.000002")
        },
    ] {
        assert!(told(vec![], vec![log])["channels"][0]["notifications"][0]
            .get("messageUrl")
            .is_none());
    }
}

#[test]
fn what_went_to_no_person_is_told_by_where_it_went() {
    let webhook = Log {
        address: Some("hooks.example.com".to_string()),
        created_at: at(2),
        ..log("webhook", LogKind::Webhook, "Error")
    };
    let archived = Log {
        status_message: Some("Error from Slack is_archived".to_string()),
        created_at: at(4),
        ..in_slack("archived", "Error")
    };
    let told = told(
        Vec::new(),
        vec![in_slack("sent", "Success"), webhook, archived],
    );
    assert_eq!(told["people"], json!([]));
    let channels = &told["channels"];
    assert_eq!(each(channels, "channel"), ["Slack", "Webhook"], "{told}");
    assert_eq!(
        each(channels, "name"),
        ["#incidents", "hooks.example.com"],
        "{told}"
    );
    assert_eq!(each(channels, "status"), ["Told", "Failed"], "{told}");
    assert_eq!(channels[0]["failedCount"], 1, "{told}");
    assert_eq!(channels[0]["workspaceType"], "Slack", "{told}");
    assert_eq!(
        each(&channels[0]["notifications"], "id"),
        ["sent", "archived"]
    );
    assert_eq!(
        (&channels[0]["firstAt"], &channels[0]["lastAt"]),
        (&json!(at(1)), &json!(at(4)))
    );
}

#[test]
fn a_direct_page_names_no_policy() {
    let direct = Run {
        policy_id: None,
        policy_name: String::new(),
        is_direct_page: true,
        ..run()
    };
    let paged = vec![
        step("page", Some("ana"), "Notification Sent"),
        step("nobody", None, "Skipped"),
    ];
    let told = json!(Told::of(&[direct], paged, Vec::new()));
    for page in [&told["people"][0]["pages"][0], &told["notPaged"][0]] {
        assert_eq!(
            (&page["policyName"], &page["isDirectPage"]),
            (&json!(""), &json!(true)),
            "{told}"
        );
    }
}

/// Two of the same moment keep their places, in whichever order their logs are read.
#[test]
fn those_told_first_come_first_and_those_of_one_moment_by_name() {
    let person = |name: &str, minute| Log {
        user_id: Some(format!("id of {name}")),
        user_name: Some(name.to_string()),
        created_at: at(minute),
        ..log(name, LogKind::Email, "Success")
    };
    let webhook = |minute| Log {
        address: Some("hooks.example.com".to_string()),
        created_at: at(minute),
        ..log("webhook", LogKind::Webhook, "Success")
    };
    let slack = Log {
        created_at: at(5),
        ..in_slack("slack", "Success")
    };
    let logs = vec![
        person("Late", 9),
        person("Bob", 4),
        person("Ann", 4),
        person("Early", 2),
        webhook(5),
        slack.clone(),
    ];
    for logs in [logs.clone(), logs.into_iter().rev().collect()] {
        let told = told(Vec::new(), logs);
        assert_eq!(
            each(&told["people"], "name"),
            ["Early", "Ann", "Bob", "Late"]
        );
        assert_eq!(
            each(&told["channels"], "name"),
            ["#incidents", "hooks.example.com"]
        );
    }
    let told = told(Vec::new(), vec![slack, webhook(4)]);
    assert_eq!(
        each(&told["channels"], "name"),
        ["hooks.example.com", "#incidents"]
    );
}

/// A webhook's path and query can hold its key.
#[test]
fn only_the_host_of_a_webhooks_address_is_told() {
    for (address, host) in [
        (
            "https://hooks.example.com/services/T0/B0/SECRET",
            "hooks.example.com",
        ),
        ("https://example.com:8443/hook?key=1", "example.com:8443"),
        ("example.com/hook/SECRET", "example.com"),
        ("", ""),
    ] {
        assert_eq!(host_of(address), host, "{address}");
    }
}

fn incident(id: &str, project_id: &str, privacy: PrivacyScope) -> IncidentRecord {
    IncidentRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        title: "API outage".to_string(),
        description: String::new(),
        current_incident_state_id: Uuid::new_v4().to_string(),
        incident_severity_id: None,
        incident_number: 1,
        incident_number_with_prefix: "INC-1".to_string(),
        declared_at: None,
        created_at: Utc::now(),
        root_cause: None,
        postmortem_note: String::new(),
        postmortem_attachment_ids: Vec::new(),
        monitor_ids: Vec::new(),
        label_ids: Vec::new(),
        service_ids: Vec::new(),
        status_page_ids: Vec::new(),
        status_pages_notified_on_creation: Vec::new(),
        privacy,
        is_visible_on_status_page: true,
    }
}

fn alert(id: &str, project_id: &str) -> AlertRecord {
    AlertRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        title: "CPU alert".to_string(),
        description: String::new(),
        current_alert_state_id: Uuid::new_v4().to_string(),
        alert_severity_id: None,
        alert_number: 1,
        alert_number_with_prefix: "ALT-1".to_string(),
        created_at: Utc::now(),
        monitor_id: None,
        label_ids: Vec::new(),
        service_ids: Vec::new(),
        affected_resource_id: None,
        series_fingerprint: None,
        privacy: PrivacyScope::default(),
    }
}

/// The rows of the logs and the runs are read as whoever asks, which takes PostgreSQL:
/// `tests/integration/who_was_told_pg.rs` has them. What is asked of the record itself is here.
#[tokio::test]
async fn a_record_that_the_reader_may_not_see_is_not_found(
) -> Result<(), Box<dyn std::error::Error>> {
    ou_testkit::trace_everything();
    let [project_id, owner_id, viewer_id, outage, private, cpu] =
        [(); 6].map(|()| Uuid::new_v4().to_string());
    let now = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .ok_or("no such time")?;

    let records = Arc::new(InMemoryIncidentsStore::default());
    let owners_alone = PrivacyScope {
        is_private: true,
        owner_user_ids: vec![owner_id.clone()],
        owner_team_ids: Vec::new(),
    };
    for (id, privacy) in [(&outage, PrivacyScope::default()), (&private, owners_alone)] {
        records
            .upsert_incident(incident(id, &project_id, privacy))
            .await?;
    }
    records.upsert_alert(alert(&cpu, &project_id)).await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("who-was-told-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.clone(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    let mut tokens = Vec::new();
    for (user_id, permissions) in [
        (&owner_id, vec!["ProjectOwner"]),
        (&viewer_id, vec!["ReadProjectIncident", "ReadProjectAlert"]),
    ] {
        resolver.set_user_global_permissions(
            user_id.clone(),
            UserGlobalAccessPermission {
                project_ids: vec![project_id.clone()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            user_id.clone(),
            project_id.clone(),
            UserTenantAccessPermission {
                permissions: permissions.into_iter().map(UserPermission::allow).collect(),
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        tokens.push(resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.clone(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?);
    }
    let [owner, viewer] = tokens.as_slice() else {
        return Err("two people ask".into());
    };

    let state = IncidentsDomainState::new(
        resolver,
        records,
        Arc::new(InMemoryOnCallStore::default()),
        Arc::new(crate::state::ReferenceAiDraftProvider),
        Arc::new(crate::state::ReferenceTranscriptProvider::default()),
        Arc::new(crate::state::RecordingNotificationDispatcher::default()),
        "test-secret-0123456789abcdef0123",
        Arc::new(ManualClock::new(now)),
        crate::state::IncidentsSharedParts::in_process(),
    );
    let router = crate::build_router(state);

    let nowhere = Uuid::new_v4().to_string();
    for (kind, record, token, expected) in [
        ("incident", outage.as_str(), owner, StatusCode::OK),
        ("incident", outage.as_str(), viewer, StatusCode::OK),
        ("incident", private.as_str(), owner, StatusCode::OK),
        ("incident", private.as_str(), viewer, StatusCode::NOT_FOUND),
        ("incident", nowhere.as_str(), owner, StatusCode::NOT_FOUND),
        ("incident", "not-an-id", owner, StatusCode::BAD_REQUEST),
        ("alert", cpu.as_str(), owner, StatusCode::OK),
        ("alert", nowhere.as_str(), owner, StatusCode::NOT_FOUND),
        ("alert", "not-an-id", owner, StatusCode::BAD_REQUEST),
    ] {
        let request = Request::builder()
            .method(Method::GET)
            .uri(format!("/who-was-told/{kind}/{record}"))
            .header(HEADER_PROJECT_ID, &project_id)
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())?;
        let answer = router.clone().oneshot(request).await?;
        let status = answer.status();
        let body = answer.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&body)?;
        assert_eq!(status, expected, "{kind} {record}: {body}");
        if status != StatusCode::OK {
            continue;
        }
        let record_kind = if kind == "alert" { "Alert" } else { "Incident" };
        assert_eq!(
            body,
            json!({
                "recordKind": record_kind,
                "recordId": record,
                "checkedAt": "2026-06-15T12:00:00.000Z",
                "people": [],
                "channels": [],
                "notPaged": [],
                "runs": [],
                "hiddenNotificationCount": 0,
                "hiddenRunCount": 0,
                "isTruncated": false,
            })
        );
    }
    Ok(())
}

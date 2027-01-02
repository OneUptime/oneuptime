use super::*;
use crate::criteria::NotJudged;
use crate::evaluation_summary::MonitorEvaluationSummary;
use crate::probe_agreement::VerdictAgreement;
use crate::records::SuppressingParent;
use serde_json::{json, Map, Value};
use uuid::Uuid;

const DASHBOARD_WORDS: &str =
    include_str!("../../../../../packages/App/FeatureSet/Dashboard/src/Locales/en.json");

fn at(minute: u32) -> DateTime<Utc> {
    DateTime::from_timestamp(1_767_225_600 + i64::from(minute) * 60, 0).unwrap_or_default()
}

fn api_down() -> NamedRecord {
    NamedRecord {
        id: Uuid::from_u128(7),
        title: Some("API is down".to_string()),
        is_private: false,
        number: Some(12),
        number_with_prefix: Some("INC-12".to_string()),
        created_at: Some(at(1)),
    }
}

fn of_criteria(kind: RecordKind) -> RecordEvent<'static> {
    RecordEvent {
        kind,
        criteria_id: Some("offline"),
        series: None,
        at: at(5),
    }
}

/// Every sentence an event was filled from, with those inside them.
fn templates(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                match value {
                    Value::String(text)
                        if name == "template" || name == "one" || name == "term" =>
                    {
                        found.push(text.clone());
                    }
                    value => templates(value, found),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| templates(item, found)),
        _ => {}
    }
}

/// The title and the message of an event, whose sentences the Dashboard has in every language.
fn told(event: &MonitorEvaluationEvent) -> (&str, &str) {
    let words: Map<String, Value> = serde_json::from_str(DASHBOARD_WORDS).unwrap_or_default();
    let mut sentences = Vec::new();
    templates(&json!(event), &mut sentences);
    for sentence in sentences {
        let has_words = sentence.split("{{").any(|part| {
            let (_, outside) = part.split_once("}}").unwrap_or(("", part));
            outside.contains(char::is_alphabetic)
        });
        assert!(
            !has_words || words.contains_key(&sentence),
            "the Dashboard has no words for {sentence:?}"
        );
    }
    (&event.title, event.message.as_deref().unwrap_or_default())
}

#[test]
fn an_evaluation_says_which_records_it_opened_and_resolved() {
    let record = api_down();
    let opened = |kind: RecordKind, criteria: Option<&str>, stands_for: Option<usize>| {
        of_criteria(kind).opened(&record, criteria, stands_for)
    };
    let resolved = |kind: RecordKind, by: ResolvedBy| of_criteria(kind).resolved(&record, by);
    for (event, expected) in [
        (
            opened(RecordKind::Incident, Some("Offline"), None),
            (
                "Incident created: API is down",
                "Incident triggered from criteria \"Offline\".",
            ),
        ),
        (
            opened(RecordKind::Alert, None, None),
            (
                "Alert created: API is down",
                "Alert triggered from criteria \"Unnamed criteria\".",
            ),
        ),
        (
            opened(RecordKind::Incident, Some("Offline"), Some(12)),
            (
                "Incident created: API is down",
                "Incident triggered from criteria \"Offline\" for 12 more series: an evaluation opens at most 50 incidents of a criteria at once, and this one stands for the rest.",
            ),
        ),
        (
            opened(RecordKind::Alert, Some("Offline"), Some(12)),
            (
                "Alert created: API is down",
                "Alert triggered from criteria \"Offline\" for 12 more series: an evaluation opens at most 50 alerts of a criteria at once, and this one stands for the rest.",
            ),
        ),
        (
            resolved(RecordKind::Incident, ResolvedBy::Recovery),
            (
                "Incident resolved: API is down",
                "Incident auto-resolved because autoresolve is enabled for this criteria.",
            ),
        ),
        (
            resolved(RecordKind::Alert, ResolvedBy::Recovery),
            (
                "Alert resolved: API is down",
                "Alert auto-resolved because autoresolve is enabled for this criteria.",
            ),
        ),
        (
            resolved(RecordKind::Incident, ResolvedBy::ReportedValue),
            (
                "Incident resolved: API is down",
                "Incident auto-resolved because the incoming payload reported this key as resolved.",
            ),
        ),
        (
            resolved(RecordKind::Alert, ResolvedBy::ReportedValue),
            (
                "Alert resolved: API is down",
                "Alert auto-resolved because the incoming payload reported this key as resolved.",
            ),
        ),
        (
            resolved(RecordKind::Incident, ResolvedBy::ReportedMonitor),
            (
                "Incident resolved: API is down",
                "Incident auto-resolved because a request with no value to group by reported recovered.",
            ),
        ),
        (
            resolved(RecordKind::Alert, ResolvedBy::ReportedMonitor),
            (
                "Alert resolved: API is down",
                "Alert auto-resolved because a request with no value to group by reported recovered.",
            ),
        ),
        (
            resolved(RecordKind::Incident, ResolvedBy::Log),
            (
                "Incident resolved: API is down",
                "Incident auto-resolved because a log that resolves its group arrived.",
            ),
        ),
        (
            resolved(RecordKind::Alert, ResolvedBy::Log),
            (
                "Alert resolved: API is down",
                "Alert auto-resolved because a log that resolves its group arrived.",
            ),
        ),
        (
            of_criteria(RecordKind::Incident).left_open(&record),
            (
                "Incident left open: API is down",
                "A request reported this incident recovered, but Auto Resolve Incident is off in its criteria, so the incident stays open. Turn on Auto Resolve Incident, under More fields in the criteria's incident, to resolve it on recovery.",
            ),
        ),
        (
            of_criteria(RecordKind::Alert).left_open(&record),
            (
                "Alert left open: API is down",
                "A request reported this alert recovered, but Auto Resolve Alert is off in its criteria, so the alert stays open. Turn on Auto Resolve Alert, under More fields in the criteria's alert, to resolve it on recovery.",
            ),
        ),
    ] {
        assert_eq!(told(&event), expected);
    }
}

#[test]
fn an_event_names_the_record_the_criteria_and_the_series_it_is_about() {
    let record = api_down();
    let of_series = RecordEvent {
        series: Some("disk-c"),
        ..of_criteria(RecordKind::Incident)
    };
    let event = json!(of_series.not_opened(NotOpened::AlreadyOpen {
        record: &record,
        series: Some("Disk: C:"),
    }));
    let field = |name: &str| event[name].clone();
    assert_eq!(field("type"), "incident-skipped");
    assert_eq!(field("relatedCriteriaId"), "offline");
    assert_eq!(field("relatedIncidentId"), record.id.to_string());
    assert_eq!(field("relatedIncidentNumber"), 12);
    assert_eq!(field("relatedIncidentNumberWithPrefix"), "INC-12");
    assert_eq!(field("relatedIncidentCreatedAt"), json!(at(1)));
    assert_eq!(field("seriesFingerprint"), "disk-c");
    assert_eq!(field("at"), json!(at(5)));
    assert_eq!(field("relatedAlertId"), Value::Null);

    // An alert has its own fields, and is dated when it was opened.
    let event = json!(of_criteria(RecordKind::Alert).opened(&record, None, None));
    assert_eq!(event["type"], "alert-created");
    assert_eq!(event["relatedAlertNumber"], 12);
    assert_eq!(event["relatedAlertNumberWithPrefix"], "INC-12");
    assert_eq!(event["at"], json!(at(1)));
    for absent in [
        "relatedIncidentId",
        "relatedAlertCreatedAt",
        "seriesFingerprint",
    ] {
        assert!(event.get(absent).is_none(), "{absent}");
    }

    // The monitor as a whole is no series, and a record without a title goes by its id.
    let of_monitor = RecordEvent {
        series: Some(WHOLE_MONITOR_FINGERPRINT),
        ..of_criteria(RecordKind::Incident)
    };
    let untitled = NamedRecord {
        id: record.id,
        ..NamedRecord::default()
    };
    let event = of_monitor.resolved(&untitled, ResolvedBy::Recovery);
    assert_eq!(event.series_fingerprint, None);
    assert_eq!(event.title, format!("Incident resolved: {}", record.id));
}

/// Issue #18807: whoever reads the monitor reads its log, and not all of them may open a private
/// record.
#[test]
fn an_event_about_a_private_record_names_it_by_its_number() {
    let private = NamedRecord {
        is_private: true,
        ..api_down()
    };
    let unnumbered = NamedRecord {
        number: None,
        number_with_prefix: None,
        ..private.clone()
    };
    for (kind, label, named) in [
        (RecordKind::Incident, "Incident", "private incident"),
        (RecordKind::Alert, "Alert", "private alert"),
    ] {
        let about = of_criteria(kind);
        let is_open = NotOpened::AlreadyOpen {
            record: &private,
            series: None,
        };
        for (did, event) in [
            ("created", about.opened(&private, Some("Offline"), None)),
            ("resolved", about.resolved(&private, ResolvedBy::Recovery)),
            ("left open", about.left_open(&private)),
            ("already active", about.not_opened(is_open)),
        ] {
            assert_eq!(told(&event).0, format!("{label} {did}: {named} INC-12"));
            let event = json!(event).to_string();
            assert!(!event.contains("API is down"), "{event}");
        }
        let event = about.left_open(&unnumbered);
        assert_eq!(told(&event).0, format!("{label} left open: {named}"));
        assert_eq!(private.name(kind), format!("{named} INC-12"));
    }
}

#[test]
fn an_evaluation_says_why_it_opened_nothing() {
    let record = api_down();
    let parents = |names: &[(&str, &str)]| DependencySuppression {
        suppressing_parents: names
            .iter()
            .map(|(monitor, status)| SuppressingParent {
                monitor_id: Uuid::nil(),
                monitor_name: (*monitor).to_string(),
                status_name: (*status).to_string(),
            })
            .collect(),
        ..DependencySuppression::default()
    };
    let one_parent = parents(&[("Core router", "Offline")]);
    let two_parents = parents(&[("Core router", "Offline"), ("DNS", "Degraded")]);
    let of_monitor = |kind: RecordKind, why: NotOpened<'_>| of_criteria(kind).not_opened(why);
    let of_series = |kind: RecordKind, why: NotOpened<'_>| {
        let event = RecordEvent {
            series: Some("disk-c"),
            ..of_criteria(kind)
        };
        event.not_opened(why)
    };
    for (event, expected) in [
        (
            of_monitor(RecordKind::Incident, NotOpened::TurnedOff),
            (
                "Incident creation skipped",
                "Automatic incident creation is disabled by environment configuration.",
            ),
        ),
        (
            of_monitor(RecordKind::Alert, NotOpened::TurnedOff),
            (
                "Alert creation skipped",
                "Automatic alert creation is disabled by environment configuration.",
            ),
        ),
        (
            of_monitor(RecordKind::Incident, NotOpened::NoTitle),
            (
                "Incident creation skipped",
                "Skipped creating an incident because the incident title is blank.",
            ),
        ),
        (
            of_monitor(RecordKind::Alert, NotOpened::NoTitle),
            (
                "Alert creation skipped",
                "Skipped creating an alert because the alert title is blank.",
            ),
        ),
        (
            of_monitor(RecordKind::Incident, NotOpened::NoSeverity),
            (
                "Incident creation skipped",
                "Skipped creating an incident because the project has no incident severity configured.",
            ),
        ),
        (
            of_monitor(RecordKind::Alert, NotOpened::NoSeverity),
            (
                "Alert creation skipped",
                "Skipped creating an alert because the project has no alert severity configured.",
            ),
        ),
        (
            of_monitor(
                RecordKind::Incident,
                NotOpened::AlreadyOpen {
                    record: &record,
                    series: None,
                },
            ),
            (
                "Incident already active: API is down",
                "Skipped creating a new incident because an active incident exists for this criteria.",
            ),
        ),
        (
            of_series(
                RecordKind::Alert,
                NotOpened::AlreadyOpen {
                    record: &record,
                    series: Some("Disk: C:"),
                },
            ),
            (
                "Alert already active: API is down",
                "Skipped creating a new alert because an active alert exists for this criteria and series (Disk: C:).",
            ),
        ),
        (
            of_monitor(RecordKind::Incident, NotOpened::Parents(&one_parent)),
            (
                "Incident suppressed by monitor dependency",
                "Skipped creating incidents because parent monitor \"Core router\" is Offline. This monitor's status still updates normally; open incidents still auto-resolve.",
            ),
        ),
        (
            of_series(RecordKind::Alert, NotOpened::Parents(&two_parents)),
            (
                "Alert suppressed by monitor dependency",
                "Skipped creating an alert for this series because parent monitors \"Core router\" is Offline, \"DNS\" is Degraded. This monitor's status still updates normally; open alerts still auto-resolve.",
            ),
        ),
        (
            of_monitor(
                RecordKind::Incident,
                NotOpened::MonitorInMaintenance("the database 7 this monitor watches is"),
            ),
            (
                "Incident suppressed by scheduled maintenance",
                "Skipped creating incidents because the database 7 this monitor watches is under an active scheduled maintenance window. This monitor's status still updates normally; open incidents still auto-resolve.",
            ),
        ),
        (
            of_series(RecordKind::Alert, NotOpened::SeriesInMaintenance),
            (
                "Alert suppressed by scheduled maintenance",
                "Skipped creating an alert because the resource for this series is under an active scheduled maintenance window.",
            ),
        ),
        (
            of_series(
                RecordKind::Incident,
                NotOpened::EarlierBand {
                    criteria: Some("Critical"),
                    series: Some("Disk: C:"),
                },
            ),
            (
                "Incident left to \"Critical\"",
                "Skipped creating an incident for this series (Disk: C:) because \"Critical\", listed before this criteria, checks the same thing and matched it too. A series in two bands of one check gets one incident, from the first.",
            ),
        ),
        (
            of_monitor(
                RecordKind::Alert,
                NotOpened::EarlierBand {
                    criteria: None,
                    series: None,
                },
            ),
            (
                "Alert left to \"Unnamed criteria\"",
                "Skipped creating an alert because \"Unnamed criteria\", listed before this criteria, checks the same thing and matched too. Two bands of one check open one alert, from the first.",
            ),
        ),
        (
            of_monitor(RecordKind::Incident, NotOpened::Failed("no such owner")),
            (
                "Incident creation failed",
                "Could not create an incident: no such owner",
            ),
        ),
        (
            of_series(RecordKind::Alert, NotOpened::Failed("no such owner")),
            (
                "Alert creation failed",
                "Could not create an alert for series disk-c: no such owner",
            ),
        ),
    ] {
        assert_eq!(told(&event), expected);
    }
}

#[test]
fn many_parents_are_one_text() {
    let suppressing_parents = (0..40)
        .map(|number| SuppressingParent {
            monitor_id: Uuid::nil(),
            monitor_name: format!("Switch {number}"),
            status_name: "Offline".to_string(),
        })
        .collect();
    let suppression = DependencySuppression {
        suppressing_parents,
        ..DependencySuppression::default()
    };
    let reason = parents_in_the_way(&suppression);
    assert_eq!(reason.english(), suppression.reason());
    assert!(json!(reason)["values"]["parents"].is_string());
}

#[test]
fn an_evaluation_says_what_became_of_the_status() {
    let by_criteria = StatusChangedBy::Criteria(Some("offline"), Some("Offline"));
    let nothing = |is_met: bool| StatusChangedBy::Nothing { is_met };
    for (status, by, expected) in [
        (
            Some("Offline"),
            by_criteria,
            (
                "Monitor status updated",
                "Monitor status changed to \"Offline\" because criteria \"Offline\" was met.",
            ),
        ),
        (
            None,
            StatusChangedBy::Criteria(None, None),
            (
                "Monitor status updated",
                "Monitor status changed because criteria \"Unnamed criteria\" was met.",
            ),
        ),
        (
            Some("Operational"),
            nothing(true),
            (
                "Monitor status reverted",
                "Monitor status reverted to \"Operational\" because no criteria that changes the status was met.",
            ),
        ),
        (
            None,
            nothing(true),
            (
                "Monitor status reverted",
                "Monitor status reverted to its default state because no criteria that changes the status was met.",
            ),
        ),
        (
            Some("Operational"),
            nothing(false),
            (
                "Monitor status reverted",
                "Monitor status reverted to \"Operational\" because no monitoring criteria were met.",
            ),
        ),
        (
            None,
            nothing(false),
            (
                "Monitor status reverted",
                "Monitor status reverted to its default state because no monitoring criteria were met.",
            ),
        ),
        (
            Some("Degraded"),
            StatusChangedBy::OtherSteps,
            (
                "Monitor status updated",
                "Monitor status changed to \"Degraded\", the worst status of the monitor's other steps.",
            ),
        ),
        (
            None,
            StatusChangedBy::OtherSteps,
            (
                "Monitor status updated",
                "Monitor status changed to the worst status of the monitor's other steps.",
            ),
        ),
    ] {
        assert_eq!(told(&status_changed(status, by, at(5))), expected);
    }
    let event = json!(status_changed(Some("Offline"), by_criteria, at(5)));
    assert_eq!(event["type"], "monitor-status-changed");
    assert_eq!(event["relatedCriteriaId"], "offline");

    let names = ["Back to normal", "Fast again"];
    let criteria =
        |names: &'static [&'static str], is_met: bool| StatusKeptFor::Criteria { names, is_met };
    for (kept_for, expected) in [
        (
            StatusKeptFor::Series {
                names: "Disk: C:; Disk: D:",
                more: 0,
            },
            "The monitor keeps its status: it waits for Disk: C:; Disk: D: to meet a criteria that brings it back.",
        ),
        (
            StatusKeptFor::Series {
                names: "Disk: C:; Disk: D:; Disk: E:",
                more: 2,
            },
            "The monitor keeps its status: it waits for Disk: C:; Disk: D:; Disk: E: and 2 more to meet a criteria that brings it back.",
        ),
        (
            StatusKeptFor::UnreadSeries,
            "The monitor keeps its status: this check read none of the series it waits for.",
        ),
        (
            StatusKeptFor::SilentSeries {
                names: "Host: web-1",
                more: 1,
            },
            "The monitor keeps its status: nothing is heard of Host: web-1 and 1 more, so nobody knows whether it has recovered.",
        ),
        (
            StatusKeptFor::WorseStep {
                number: 2,
                criteria: Some("Offline"),
            },
            "The monitor keeps its status: it has the worst status of all its steps, and step 2 met \"Offline\" when it was last checked.",
        ),
        (
            StatusKeptFor::WorseStep {
                number: 3,
                criteria: None,
            },
            "The monitor keeps its status: it has the worst status of all its steps, and step 3 met no criteria that changes the status when it was last checked.",
        ),
        (
            StatusKeptFor::Criteria {
                names: &names,
                is_met: false,
            },
            "The monitor keeps its status: no criteria matched, and it comes back only when \"Back to normal\", \"Fast again\" is met.",
        ),
        (
            criteria(&["Back to normal"], true),
            "The monitor keeps its status: no criteria that changes the status matched, and it comes back only when \"Back to normal\" is met.",
        ),
        (
            criteria(&[], false),
            "The monitor keeps its status: no criteria matched, and it comes back only when a criteria that brings it back is met.",
        ),
        (
            criteria(&[], true),
            "The monitor keeps its status: no criteria that changes the status matched, and it comes back only when a criteria that brings it back is met.",
        ),
    ] {
        let event = status_kept(kept_for, at(5));
        assert_eq!(told(&event), ("Monitor status kept", expected));
        assert_eq!(event.event_type, EventType::MonitorStatusKept);
    }
}

#[test]
fn an_evaluation_says_how_many_probes_agree() {
    let agreement = |on_all: Option<usize>, on_status: Option<usize>| ProbeAgreementResult {
        has_agreement: on_all.is_some(),
        agreement_count: on_all.unwrap_or(1),
        required_count: 2,
        total_active_probes: 3,
        agreed_criteria_id: on_all.map(|_| "slow".to_string()),
        agreed_root_cause: None,
        agreed_probe_names: Vec::new(),
        status_agreement: VerdictAgreement {
            has_agreement: on_status.is_some(),
            agreement_count: on_status.unwrap_or(1),
            agreed_criteria_id: None,
            agreed_root_cause: None,
            agreed_probe_names: Vec::new(),
        },
    };
    let reached = "Probe agreement reached: 2/2 probes agree (3 active probes total).";
    let status_reached =
        "Probe agreement on the monitor's status reached: 3/2 probes agree (3 active probes total).";
    let status_missed = "Probe agreement on the monitor's status not reached: 1/2 probes agree (3 active probes total). Keeping its status.";
    for (agreement, sets_status, expected) in [
        (agreement(Some(2), Some(2)), true, vec![reached]),
        (
            agreement(Some(2), Some(3)),
            false,
            vec![reached, status_reached],
        ),
        (agreement(Some(2), None), false, vec![reached, status_missed]),
        (
            agreement(None, Some(3)),
            true,
            vec![
                "Probe agreement not reached: 1/2 probes agree (3 active probes total). Nothing opens or resolves.",
                status_reached,
            ],
        ),
        (
            agreement(None, None),
            true,
            vec!["Probe agreement not reached: 1/2 probes agree (3 active probes total). Skipping status change."],
        ),
    ] {
        let events = probe_agreement(&agreement, sets_status, at(5));
        let words: Vec<&str> = events.iter().map(|event| told(event).1).collect();
        assert_eq!(words, expected);
        for event in &events {
            assert_eq!(event.title, "Probe Agreement Check");
            assert_eq!(event.event_type, EventType::ProbeAgreement);
        }
    }
}

#[test]
fn a_check_that_was_not_judged_says_why() {
    let query = NotJudged("The query of this monitor is empty.".to_string());
    for (summary, title, message) in [
        (
            MonitorEvaluationSummary::without_answer(at(5), None),
            "Not evaluated: the probe cannot send pings",
            "The host was not pinged. That does not say whether the host is up, so this check opened and resolved nothing. Pick a probe that can send pings, or give this one its pings back.",
        ),
        (
            MonitorEvaluationSummary::without_answer(at(5), Some(443)),
            "Not evaluated: the probe cannot send pings",
            "The probe connected to TCP port 443 of the host instead, and nothing came back. That does not say whether the host is up, so this check opened and resolved nothing. Pick a probe that can send pings, or give this one its pings back.",
        ),
        (
            MonitorEvaluationSummary::given_up(at(5)),
            "Not evaluated: OneUptime failed to evaluate this check",
            "Something went wrong on the OneUptime server each time it tried to evaluate this check, so it was given up and opened or resolved nothing. The next check is evaluated as usual. The server's own log says what went wrong.",
        ),
        (
            MonitorEvaluationSummary::not_judged(at(5), &query),
            "Not evaluated: this monitor cannot be checked as it is set up",
            "The query of this monitor is empty. Until that is corrected, this monitor opens and resolves nothing.",
        ),
        (
            MonitorEvaluationSummary::still_waits(at(65), at(5)),
            "Not evaluated yet: this check waits for memory",
            "This check was due at Jan 1, 2026, 00:05 UTC. Other checks of this server hold the memory that it needs, so it still waits and is tried again every few seconds. Until it is evaluated, this monitor opens and resolves nothing, and the checks that fall due meanwhile are left out.",
        ),
    ] {
        assert_eq!(summary.events.len(), 1);
        for event in &summary.events {
            assert_eq!(told(event), (title, message));
            assert_eq!(event.event_type, EventType::NotEvaluated);
            assert!(event.title_sentence.is_some() && event.message_sentence.is_some());
        }
    }
}

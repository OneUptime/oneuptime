//! What a new incident or alert starts as, and what is said of it once it is there.

use uuid::Uuid;

use super::*;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn severities() -> Vec<PgRow> {
    ["Critical", "Low "]
        .iter()
        .map(|name| args(json!({ "_id": Uuid::nil().to_string(), "name": name })))
        .collect()
}

fn created(subject: Subject) -> Record {
    Record {
        subject,
        id: Uuid::nil(),
        row: args(json!({
            "incidentNumber": 12,
            "incidentNumberWithPrefix": "INC-12",
            "alertNumber": 3,
            "alertNumberWithPrefix": "ALT-3",
        })),
    }
}

#[test]
fn a_record_starts_where_every_new_one_does_unless_it_says_otherwise() {
    for (asked, start) in [
        (json!({}), Ok(None)),
        (json!({ "initialState": null }), Ok(None)),
        (json!({ "initialState": "  " }), Ok(None)),
        (
            json!({ "initialState": "acknowledged" }),
            Ok(Some(Start::Acknowledged)),
        ),
        (
            json!({ "initialState": " Resolved " }),
            Ok(Some(Start::Resolved)),
        ),
        (json!({ "initialState": "created" }), Err(())),
        (json!({ "initialState": true }), Err(())),
    ] {
        assert_eq!(requested_start(&args(asked.clone())), start, "{asked}");
    }
}

#[test]
fn a_severity_is_the_one_named_else_the_first_of_the_project() {
    let severities = severities();
    for (named, taken) in [
        (None, Some(("Critical", false))),
        (Some("low"), Some(("Low ", true))),
        (Some(" CRITICAL "), Some(("Critical", true))),
        (Some("SEV1"), Some(("Critical", false))),
        (Some(" "), Some(("Critical", false))),
    ] {
        assert_eq!(
            pick_severity(&severities, named).map(|(row, is_named)| (name_of(row), is_named)),
            taken,
            "{named:?}"
        );
    }
    assert!(pick_severity(&[], Some("Critical")).is_none());
    assert_eq!(
        severity_not_found(Subject::Alert, "SEV\"1", &severities),
        "No alert severity of this project is named \"SEV\\\"1\", so it took the first, Critical. The project's alert severities: Critical, Low ."
    );
}

#[test]
fn a_new_incident_is_told_with_all_that_was_decided_for_it() {
    let to_link = ToLink {
        linked: Vec::new(),
        not_linked: vec!["No host with ID 1 exists.".to_string()],
    };
    let result = Told {
        title: "Checkout is down",
        description: "The disk filled up.",
        severity: "Critical",
        severity_not_found: Some("No such severity.".to_string()),
        start: Some(Start::Resolved),
        to_link: &to_link,
    }
    .of(&created(Subject::Incident));
    assert_eq!(
        result.text_for_llm.lines().collect::<Vec<_>>(),
        [
            "Successfully created incident #12 (\"Checkout is down\", severity Critical).",
            "It started in the project's resolved state: no on-call policy paged anyone, and it is not grouped into an episode, remediated or investigated, and no Slack or Microsoft Teams channel is opened for it. Its rules, owners and feed ran as for any new incident.",
            "No such severity.",
            "Not linked: No host with ID 1 exists.",
            "It is linked to no infrastructure or service, and OneUptime AI fixes only what an incident is linked to. When you know what it is about, link it with add_incident_affected_resources.",
            "- id=00000000-0000-0000-0000-000000000000 | incidentNumber=12 | title=Checkout is down | severity=Critical",
        ]
    );
    assert_eq!(result.citation.english(), "Created incident #12");
    let widget = result.card.map(|card| card.to_widget("w1", "c1"));
    let of = |pointer: &str| {
        widget
            .as_ref()
            .and_then(|widget| widget.pointer(pointer))
            .cloned()
    };
    assert_eq!(
        of("/data/heading"),
        Some(json!("INC-12 · Checkout is down"))
    );
    assert_eq!(
        of("/data/subheading"),
        Some(json!("Severity: Critical · Started resolved"))
    );
    assert_eq!(
        of("/data/fields"),
        Some(json!([{ "label": "Description", "value": "The disk filled up." }]))
    );
}

#[test]
fn a_new_alert_is_known_by_its_number_with_the_prefix() {
    let result = Told {
        title: "Disk is filling up",
        description: "",
        severity: "",
        severity_not_found: None,
        start: None,
        to_link: &ToLink::default(),
    }
    .of(&created(Subject::Alert));
    assert_eq!(
        result.text_for_llm.lines().next(),
        Some("Successfully created alert ALT-3 (\"Disk is filling up\", severity ).")
    );
    assert_eq!(result.citation.english(), "Created alert ALT-3");
    let widget = result.card.map(|card| card.to_widget("w1", "c1"));
    let of = |pointer: &str| {
        widget
            .as_ref()
            .and_then(|widget| widget.pointer(pointer))
            .cloned()
    };
    assert_eq!(of("/data/subheading"), None);
    assert_eq!(of("/data/fields"), Some(json!([])));
}

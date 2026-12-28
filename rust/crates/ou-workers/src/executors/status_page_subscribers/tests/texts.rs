//! What the messages about each kind of event say: OneUptime's own, those a page has a template
//! for, and the body a webhook is sent.

use super::subscribed::{merged, TestResult};
use super::*;
use crate::executors::status_page_subscribers::event_on_page::EventOnPage;
use crate::executors::status_page_subscribers::own_email::{own_email, subject};
use crate::executors::status_page_subscribers::own_texts::{own_chat, own_sms};
use crate::executors::status_page_subscribers::webhook_body::webhook_body;
use crate::executors::status_page_subscribers::SubscriberNotificationJobKind as Kind;
use ou_markdown::email::render_email_markdown;
use ou_notifications::handlebars::escape_html;
use ou_notifications::slack::markdown_to_webhook_text;
use ou_notifications::subscriber_messages::ResourcesInWords;
use ou_notifications::telephony_config::is_gsm7_outside_links;

pub(super) const KINDS: [Kind; 15] = [
    Kind::IncidentCreated,
    Kind::IncidentPostmortemPublished,
    Kind::IncidentNoteCreated,
    Kind::IncidentNoteUpdated,
    Kind::IncidentStateChanged,
    Kind::EpisodeCreated,
    Kind::EpisodeNoteCreated,
    Kind::EpisodeNoteUpdated,
    Kind::EpisodeStateChanged,
    Kind::ScheduledMaintenanceCreated,
    Kind::ScheduledMaintenanceNoteCreated,
    Kind::ScheduledMaintenanceNoteUpdated,
    Kind::ScheduledMaintenanceStateChanged,
    Kind::AnnouncementCreated,
    Kind::AnnouncementUpdated,
];

const UNSUBSCRIBE: &str = "https://status.acme.test/unsubscribe/1-abc";

/// What `kind` is about, as it is read. The states and the severity have names that OneUptime
/// gives a new project.
fn event(kind: Kind) -> EventNotificationPayload {
    let subject = kind.subject();
    let id = |is: Subject| (subject == is).then(|| Uuid::from_u128(7));
    let text = |words: &str| MessageValue::of_markdown(words);
    let at = |hour| Utc.with_ymd_and_hms(2026, 12, 20, hour, 0, 0).single();
    let (place, state) = match subject {
        Subject::Incident | Subject::Episode => ("incidents", Some("Resolved")),
        Subject::Maintenance => ("scheduled-events", Some("Ongoing")),
        Subject::Announcement => ("announcements", None),
    };
    let is_incident = matches!(subject, Subject::Incident | Subject::Episode);
    let is_note = kind.meta().table.ends_with("PublicNote");
    let region = IncidentCustomField {
        name: "Region".to_owned(),
        variable_key: Some("region".to_owned()),
        field_type: Some("Text".to_owned()),
        is_included: true,
        value: Some(json!("EU & US")),
    };
    EventNotificationPayload {
        title: "Checkout is down".to_owned(),
        description: text("Orders **fail**."),
        details_path: format!("/{place}/7"),
        incident_number: "7".to_owned(),
        severity_name: is_incident.then(|| "Major Incident".to_owned()),
        severity_color: is_incident.then(|| "#dc2626".to_owned()),
        state_name: state.map(str::to_owned),
        state_color: state.map(|_| "#10b981".to_owned()),
        is_new_state: kind.is_state_change(),
        note: is_note.then(|| text("We are *on it*.")),
        postmortem: (kind == Kind::IncidentPostmortemPublished)
            .then(|| text("A disk was **full**.")),
        posted_at: at(1),
        starts_at: at(2),
        ends_at: at(4),
        incident_labels: vec!["eu".to_owned(), "shop".to_owned()],
        incident_custom_fields: IncidentCustomFields(
            (subject == Subject::Incident)
                .then_some(region)
                .into_iter()
                .collect(),
        ),
        incident_id: id(Subject::Incident),
        episode_id: id(Subject::Episode),
        scheduled_maintenance_id: id(Subject::Maintenance),
        announcement_id: id(Subject::Announcement),
        ..EventNotificationPayload::default()
    }
}

/// The resources of a page with the group "Core".
fn core_and_website() -> ResourcesInWords {
    ResourcesInWords {
        text: "Core: API; Website".to_owned(),
        html: "Core: API<br/>Website".to_owned(),
    }
}

/// #17205: people's filters and help desks go by the subjects, which are those of the Node.js
/// releases: of OneUptime's own email, of the email of a page's template that names none, and of
/// the first in German.
#[test]
fn every_email_has_the_subject_it_had_in_node() {
    let page = page_dated_in(&json!(["UTC"]));
    let affected = core_and_website();
    let (incident, maintenance) = ("[Incident]", "[Scheduled Maintenance]");
    let table = [
        (
            Kind::IncidentCreated,
            false,
            incident,
            incident,
            "[Vorfall]",
        ),
        (
            Kind::IncidentPostmortemPublished,
            false,
            "[Postmortem]",
            "[Postmortem]",
            "[Nachbearbeitung]",
        ),
        (
            Kind::IncidentNoteCreated,
            false,
            "[Update Incident]",
            "[Incident Update]",
            "[Vorfall-Update]",
        ),
        // A note that was posted with a state change tells of the state.
        (
            Kind::IncidentNoteCreated,
            true,
            "[Resolved Incident]",
            "[Incident Resolved]",
            "[Vorfall: Behoben]",
        ),
        (
            Kind::IncidentNoteUpdated,
            false,
            "[Incident Note Updated]",
            "[Incident Note Updated]",
            "[Vorfallnotiz aktualisiert]",
        ),
        (
            Kind::IncidentStateChanged,
            true,
            "[Resolved Incident]",
            "[Incident Resolved]",
            "[Vorfall: Behoben]",
        ),
        (Kind::EpisodeCreated, false, incident, incident, "[Vorfall]"),
        (
            Kind::EpisodeNoteCreated,
            false,
            "[Update Incident]",
            "[Incident Update]",
            "[Vorfall-Update]",
        ),
        (
            Kind::EpisodeNoteUpdated,
            false,
            "[Incident Note Updated]",
            "[Incident Note Updated]",
            "[Vorfallnotiz aktualisiert]",
        ),
        (
            Kind::EpisodeStateChanged,
            true,
            "[Resolved Incident]",
            "[Incident Resolved]",
            "[Vorfall: Behoben]",
        ),
        (
            Kind::ScheduledMaintenanceCreated,
            false,
            maintenance,
            maintenance,
            "[Geplante Wartung]",
        ),
        (
            Kind::ScheduledMaintenanceNoteCreated,
            false,
            "[Update Scheduled Maintenance]",
            "[Scheduled Maintenance Update]",
            "[Wartungs-Update]",
        ),
        (
            Kind::ScheduledMaintenanceNoteCreated,
            true,
            "[Ongoing Scheduled Maintenance]",
            "[Scheduled Maintenance Ongoing]",
            "[Geplante Wartung: Laufend]",
        ),
        (
            Kind::ScheduledMaintenanceNoteUpdated,
            false,
            "[Scheduled Maintenance Note Updated]",
            "[Scheduled Maintenance Note Updated]",
            "[Wartungsnotiz aktualisiert]",
        ),
        (
            Kind::ScheduledMaintenanceStateChanged,
            true,
            "[Ongoing Scheduled Maintenance]",
            "[Scheduled Maintenance Ongoing]",
            "[Geplante Wartung: Laufend]",
        ),
        (
            Kind::AnnouncementCreated,
            false,
            "[Announcement]",
            "[Announcement]",
            "[Ankündigung]",
        ),
        (
            Kind::AnnouncementUpdated,
            false,
            "[Announcement Updated]",
            "[Announcement Updated]",
            "[Ankündigung aktualisiert]",
        ),
    ];
    for kind in KINDS {
        assert!(table.iter().any(|row| row.0 == kind), "{kind:?}");
    }
    for (kind, is_new_state, own, of_template, in_german) in table {
        let payload = EventNotificationPayload {
            is_new_state,
            ..event(kind)
        };
        let event = EventOnPage::new(kind, &payload, &page, &affected);
        let of = |is_page_template: bool, language: &str| {
            let translator = ServerTranslator::for_reader(Some(language));
            subject(&event, is_page_template, &translator)
        };
        let expected = |start: &str| format!("{start} Checkout is down");
        assert_eq!(of(false, "en"), expected(own), "{kind:?}");
        assert_eq!(of(true, "en"), expected(of_template), "{kind:?}");
        assert_eq!(of(false, "de"), expected(in_german), "{kind:?}");
    }
}

/// OneUptime's own email of every kind names the event, what it affects and what the team wrote,
/// and a state only when the event moved to it (#17082), or of maintenance that it tells of for the
/// first time. The line an inbox shows after the subject says what is new (#17205).
#[test]
fn every_email_says_what_happened_and_what_is_new() -> TestResult {
    let page = page_dated_in(&json!(["America/New_York", "UTC"]));
    let affected = core_and_website();
    let english = ServerTranslator::for_reader(Some("en"));
    let severity = "Major Incident";
    let resources = "Core: API<br/>Website";
    let description = "Orders <strong>fail</strong>.";
    let note = "We are <em>on it</em>.";
    let field = "EU &amp; US";
    let starts = "Dec 19, 2026, 9:00 PM EST<br/>Dec 20, 2026, 2:00 AM UTC";
    for (kind, is_new_state, preview, says) in [
        (
            Kind::IncidentCreated,
            false,
            "Major Incident · Core: API; Website · Orders fail. · Acme Status",
            &[severity, "#dc2626", resources, description, field][..],
        ),
        (
            Kind::IncidentPostmortemPublished,
            false,
            "Major Incident · Core: API; Website · A disk was full. · Acme Status",
            &[severity, resources, "A disk was <strong>full</strong>.", field],
        ),
        (
            Kind::IncidentNoteCreated,
            false,
            "Major Incident · Core: API; Website · We are on it. · Acme Status",
            &[severity, resources, note, field],
        ),
        (
            Kind::IncidentNoteCreated,
            true,
            "Resolved · Major Incident · Core: API; Website · We are on it. · Acme Status",
            &[severity, resources, note, field, "Resolved", "#10b981"],
        ),
        (
            Kind::IncidentNoteUpdated,
            false,
            "Major Incident · Core: API; Website · We are on it. · Acme Status",
            &[severity, resources, note, field],
        ),
        (
            Kind::IncidentStateChanged,
            true,
            "Resolved · Major Incident · Checkout is down · Acme Status",
            &[
                "Incident on Core: API; Website is Resolved",
                "#10b981",
                resources,
                field,
            ],
        ),
        (
            Kind::EpisodeCreated,
            false,
            "Major Incident · Core: API; Website · Orders fail. · Acme Status",
            &[severity, "#dc2626", resources, description],
        ),
        (
            Kind::EpisodeNoteCreated,
            false,
            "Major Incident · Core: API; Website · We are on it. · Acme Status",
            &[resources, note],
        ),
        (
            Kind::EpisodeNoteUpdated,
            false,
            "Major Incident · Core: API; Website · We are on it. · Acme Status",
            &[resources, note],
        ),
        (
            Kind::EpisodeStateChanged,
            true,
            "Resolved · Major Incident · Checkout is down · Acme Status",
            &["Incident on Core: API; Website is Resolved", "#10b981"],
        ),
        (
            Kind::ScheduledMaintenanceCreated,
            false,
            "Checkout is down · Dec 19, 2026, 9:00 PM EST, Dec 20, 2026, 2:00 AM UTC · Orders fail. · Acme Status",
            &[resources, description, starts, "Ongoing"],
        ),
        (
            Kind::ScheduledMaintenanceNoteCreated,
            false,
            "Core: API; Website · We are on it. · Acme Status",
            &[resources, note],
        ),
        (
            Kind::ScheduledMaintenanceNoteCreated,
            true,
            "Ongoing · Core: API; Website · We are on it. · Acme Status",
            &[resources, note, "Ongoing", "#10b981"],
        ),
        (
            Kind::ScheduledMaintenanceNoteUpdated,
            false,
            "Core: API; Website · We are on it. · Acme Status",
            &[resources, note],
        ),
        (
            Kind::ScheduledMaintenanceStateChanged,
            true,
            "Ongoing · Checkout is down · Acme Status",
            &[resources, "Ongoing", "#10b981"],
        ),
        (
            Kind::AnnouncementCreated,
            false,
            "Core: API; Website · Orders fail. · Acme Status",
            &[description],
        ),
        (
            Kind::AnnouncementUpdated,
            false,
            "Core: API; Website · Orders fail. · Acme Status",
            &[description],
        ),
    ] {
        let payload = EventNotificationPayload {
            is_new_state,
            ..event(kind)
        };
        let event = EventOnPage::new(kind, &payload, &page, &affected);
        let email = own_email(&event, UNSUBSCRIBE, &english);
        assert_eq!(email.vars["preheader"], json!(preview), "{kind:?}");
        let template = email.template_type.as_deref().ok_or("no template")?;
        let html = render_email_template(template, &Value::Object(email.vars))?;
        for said in ["Checkout is down", UNSUBSCRIBE].iter().chain(says) {
            assert!(html.contains(said), "{kind:?} does not say {said}: {html}");
        }
        for state in ["Resolved", "Ongoing"] {
            let is_told = is_new_state || kind == Kind::ScheduledMaintenanceCreated;
            let is_told = is_told && payload.state_name.as_deref() == Some(state);
            assert_eq!(html.contains(state), is_told, "{kind:?}: {html}");
        }
    }
    Ok(())
}

/// A page's own footer is shown as it was typed, on the lines it has, and a link in it is one.
/// Without a custom footer, the Dashboard default footer is used, translated into the email's
/// language.
#[test]
fn every_email_ends_with_the_footer_that_was_typed() -> TestResult {
    let page = LoadedStatusPage {
        footer_text: Some(
            "Shop & Co. <Berlin>\n<a href=\"https://example.com/help\">Get help</a>".to_owned(),
        ),
        ..page_dated_in(&json!(["UTC"]))
    };
    let shown =
        "Shop &amp; Co. &lt;Berlin&gt;<br/><a href=\"https://example.com/help\">Get help</a>";
    let affected = core_and_website();
    let english = ServerTranslator::for_reader(Some("en"));
    let german = ServerTranslator::for_reader(Some("de"));
    for kind in KINDS {
        let payload = event(kind);
        let event = EventOnPage::new(kind, &payload, &page, &affected);
        let email = own_email(&event, UNSUBSCRIBE, &english);
        let template = email.template_type.as_deref().ok_or("no template")?;
        let html = render_email_template(template, &Value::Object(email.vars))?;
        assert!(html.contains(shown), "{kind:?}: {html}");
    }

    // Without custom footer text, the default matches Dashboard's DEFAULT_SUBSCRIBER_EMAIL_FOOTER_TEXT
    // in English and translates into the subscriber's language.
    let default_page = LoadedStatusPage {
        footer_text: None,
        default_language: "de".to_owned(),
        ..page_dated_in(&json!(["UTC"]))
    };
    let expected_en =
        "This is an automated email sent to you because you are subscribed to this Status Page.";
    let expected_de = "Dies ist eine automatische E-Mail, die an Sie gesendet wurde, weil Sie diese Statusseite abonniert haben.";
    let payload = event(Kind::IncidentCreated);
    let default_event = EventOnPage::new(Kind::IncidentCreated, &payload, &default_page, &affected);
    let en_mail = own_email(&default_event, UNSUBSCRIBE, &english);
    let en_html = render_email_template(
        en_mail.template_type.as_deref().ok_or("no template")?,
        &Value::Object(en_mail.vars),
    )?;
    assert!(en_html.contains(expected_en), "{en_html}");
    assert!(
        !en_html.contains("You are receiving this email because you subscribed to status updates.")
    );
    let de_mail = own_email(&default_event, UNSUBSCRIBE, &german);
    let de_html = render_email_template(
        de_mail.template_type.as_deref().ok_or("no template")?,
        &Value::Object(de_mail.vars),
    )?;
    assert!(de_html.contains(expected_de), "{de_html}");

    // The one event whose own template has a name for it.
    let kind = Kind::ScheduledMaintenanceCreated;
    let payload = event(kind);
    let values = EventOnPage::new(kind, &payload, &page, &affected).template_values("");
    let placeholder = "{{subscriberEmailNotificationFooterText}}";
    assert_eq!(values.in_email(placeholder, UNSUBSCRIBE), shown);
    let default_values =
        EventOnPage::new(kind, &payload, &default_page, &affected).template_values("");
    assert_eq!(
        default_values.in_email(placeholder, UNSUBSCRIBE),
        expected_de
    );
    Ok(())
}

/// #20881: what is over when subscribers hear of it for the first time is told as over, not as
/// new: in OneUptime's own email, text message and chat message. Their filters go by the start of
/// the subject, which stays.
#[test]
fn what_is_over_is_not_told_as_new() -> TestResult {
    let page = page_dated_in(&json!(["UTC"]));
    let affected = core_and_website();
    let english = ServerTranslator::for_reader(Some("en"));
    for kind in [Kind::IncidentCreated, Kind::EpisodeCreated] {
        let said = |is_over: bool, state: &str| -> TestResult<[String; 5]> {
            let payload = EventNotificationPayload {
                is_over,
                state_name: Some(state.to_owned()),
                ..event(kind)
            };
            let event = EventOnPage::new(kind, &payload, &page, &affected);
            let email = own_email(&event, UNSUBSCRIBE, &english);
            let template = email.template_type.as_deref().ok_or("no template")?;
            let preheader = email.vars["preheader"].as_str().unwrap_or_default();
            Ok([
                email.subject.clone(),
                preheader.to_owned(),
                render_email_template(template, &Value::Object(email.vars.clone()))?,
                own_sms(&event, UNSUBSCRIBE, &english),
                own_chat(&event, UNSUBSCRIBE, &english).into_string(),
            ])
        };
        let new = "A new incident has been reported that may affect the services you&#x27;re subscribed to.";
        let over = "An incident that affected services you&#x27;re subscribed to is over.";
        // A state of the project's own that comes after Resolved is told by its name.
        for state in ["Resolved", "Reviewed & closed"] {
            let [subject, preheader, html, sms, chat] = said(true, state)?;
            assert_eq!(subject, "[Incident] Checkout is down", "{kind:?}");
            let line = format!(
                "{state} · Major Incident · Core: API; Website · Orders fail. · Acme Status"
            );
            assert_eq!(preheader, line, "{kind:?}");
            let in_html = state.replace('&', "&amp;");
            let heading = format!(">Incident on Core: API; Website is {in_html}</h1>");
            for told in [
                heading.as_str(),
                over,
                "Checkout is down",
                "Current State",
                &in_html,
                "#10b981",
                "Major Incident",
                "Orders <strong>fail</strong>.",
            ] {
                assert!(html.contains(told), "{kind:?} does not say {told}: {html}");
            }
            for untold in ["New Incident", new] {
                assert!(!html.contains(untold), "{kind:?} says {untold}: {html}");
            }
            let text = format!(
                "Incident Checkout is down on Acme Status is {state}. \
                 Details: https://status.acme.test/incidents/7. Unsub: {UNSUBSCRIBE}"
            );
            assert_eq!(sms, text, "{kind:?}");
            assert!(chat.contains("**Status:** "), "{kind:?}: {chat}");
            assert!(chat.contains(state), "{kind:?}: {chat}");
        }

        let [subject, preheader, html, sms, chat] = said(false, "Acknowledged")?;
        assert_eq!(subject, "[Incident] Checkout is down", "{kind:?}");
        assert!(preheader.starts_with("Major Incident · "), "{preheader}");
        for told in [">New Incident: Checkout is down</h1>", new] {
            assert!(html.contains(told), "{kind:?} does not say {told}: {html}");
        }
        let text = "Incident Checkout is down (Major Incident) on Acme Status. Impact: ";
        assert!(sms.starts_with(text), "{sms}");
        for text in [preheader, html, sms, chat] {
            for untold in ["Acknowledged", "Current State", "Status:**", " is over"] {
                assert!(!text.contains(untold), "{kind:?} says {untold}: {text}");
            }
        }
    }
    Ok(())
}

/// #20881: it is told in every language a status page has.
#[test]
fn what_is_over_is_told_in_every_language() -> TestResult {
    let page = page_dated_in(&json!(["UTC"]));
    let affected = core_and_website();
    for language in [
        "de", "fr", "es", "it", "pt", "nl", "da", "no", "sv", "ru", "ja", "ko", "zh-CN", "zh-TW",
        "hi", "fa", "ar",
    ] {
        let translator = ServerTranslator::for_reader(Some(language));
        for kind in [Kind::IncidentCreated, Kind::EpisodeCreated] {
            let payload = EventNotificationPayload {
                is_over: true,
                ..event(kind)
            };
            let event = EventOnPage::new(kind, &payload, &page, &affected);
            let mut email = own_email(&event, UNSUBSCRIBE, &translator);
            let template = email.template_type.as_deref().ok_or("no template")?;
            email
                .vars
                .insert("emailLanguage".to_owned(), json!(language));
            let html = render_email_template(template, &Value::Object(email.vars))?;
            for words in [
                "An incident that affected services you're subscribed to is over.",
                "Current State",
                "Resolved",
            ] {
                assert!(translator.has_translation(words), "{language}: {words}");
                let told = escape_html(&translator.translate_text(words));
                assert!(html.contains(&told), "{language} lacks {told}: {html}");
            }
        }
    }
    Ok(())
}

/// #17084: OneUptime's own names of states and severities are in the reader's language in every
/// message, and in the page's in its templates. A webhook is sent the stored name, and a name
/// the project gave reads as written everywhere.
#[test]
fn a_state_and_a_severity_are_named_in_the_reader_s_language() {
    let page = LoadedStatusPage {
        default_language: "fr".to_owned(),
        ..page_dated_in(&json!(["UTC"]))
    };
    let affected = core_and_website();
    let german = ServerTranslator::for_reader(Some("de"));
    let said = |payload: &EventNotificationPayload, kind: Kind, template: &str| {
        let event = EventOnPage::new(kind, payload, &page, &affected);
        let email = own_email(&event, UNSUBSCRIBE, &german);
        let of_email = |name: &str| email.vars.get(name).cloned().unwrap_or_default();
        (
            email.subject.clone(),
            [
                of_email("emailTitle"),
                of_email("incidentState"),
                of_email("eventState"),
            ],
            of_email("incidentSeverity"),
            own_sms(&event, UNSUBSCRIBE, &german),
            own_chat(&event, UNSUBSCRIBE, &german).into_string(),
            event.template_values("").in_text(template, ""),
            webhook_body(&event, UNSUBSCRIBE)["data"].clone(),
        )
    };

    let template = "{{incidentState}}, {{incidentSeverity}}";
    let resolved = event(Kind::IncidentStateChanged);
    let (subject, email, severity, sms, chat, own_template, webhook) =
        said(&resolved, Kind::IncidentStateChanged, template);
    assert_eq!(subject, "[Vorfall: Behoben] Checkout is down");
    let heading = "Vorfall bei Core: API; Website: Behoben";
    assert_eq!(email, [json!(heading), json!("Behoben"), Value::Null]);
    assert_eq!(severity, "Schwerwiegender Vorfall");
    let sentence = "Vorfall Checkout is down auf Acme Status: Behoben. ";
    assert!(sms.starts_with(sentence), "{sms}");
    for line in [
        "\n**Schweregrad:** Schwerwiegender Vorfall\n",
        "\n**Status:** Behoben\n",
    ] {
        assert!(chat.contains(line), "{chat}");
    }
    let french = ServerTranslator::for_reader(Some("fr"));
    let in_french = ["Resolved", "Major Incident"].map(|name| french.translate_text(name));
    assert_ne!(in_french, ["Resolved", "Major Incident"].map(str::to_owned));
    assert_eq!(own_template, in_french.join(", "));
    assert_eq!(webhook["incidentState"], "Resolved");
    assert_eq!(webhook["incidentSeverity"], "Major Incident");

    let created = event(Kind::IncidentCreated);
    let (_, _, _, sms, ..) = said(&created, Kind::IncidentCreated, "");
    let sentence = "Vorfall Checkout is down (Schwerwiegender Vorfall) auf Acme Status. ";
    assert!(sms.starts_with(sentence), "{sms}");

    let ongoing = event(Kind::ScheduledMaintenanceStateChanged);
    let (subject, email, _, sms, chat, own_template, webhook) = said(
        &ongoing,
        Kind::ScheduledMaintenanceStateChanged,
        "{{scheduledMaintenanceState}}",
    );
    assert_eq!(subject, "[Geplante Wartung: Laufend] Checkout is down");
    assert_eq!(email[2], "Laufend");
    assert!(sms.contains("Laufend"), "{sms}");
    assert!(chat.contains("\n**Status:** Laufend\n"), "{chat}");
    assert_eq!(own_template, french.translate_text("Ongoing"));
    assert_eq!(webhook["scheduledMaintenanceState"], "Ongoing");

    // A state and a severity that the project named itself.
    let own_names = EventNotificationPayload {
        state_name: Some("Being repaired".to_owned()),
        severity_name: Some("Sev 1".to_owned()),
        ..resolved
    };
    let (subject, email, severity, sms, chat, own_template, webhook) =
        said(&own_names, Kind::IncidentStateChanged, template);
    assert_eq!(subject, "[Vorfall: Being repaired] Checkout is down");
    assert_eq!(email[1], "Being repaired");
    assert_eq!(severity, "Sev 1");
    assert!(sms.contains(": Being repaired. "), "{sms}");
    assert!(chat.contains("\n**Schweregrad:** Sev 1\n"), "{chat}");
    assert!(chat.contains("\n**Status:** Being repaired\n"), "{chat}");
    assert_eq!(own_template, "Being repaired, Sev 1");
    assert_eq!(webhook["incidentState"], "Being repaired");
}

/// #17085: one character that GSM-7 lacks doubles what a text message costs. OneUptime's own
/// text says such a one with its plain look-alike; in another script, where nothing is won, it
/// stays.
#[test]
fn oneuptime_s_own_text_message_is_written_in_the_characters_that_cost_least() {
    let page = page_dated_in(&json!(["UTC"]));
    let title = "Shop “down” – slow… 😀 it’s €5";
    let affected = core_and_website();
    let sms = |payload: &EventNotificationPayload, kind: Kind, language: &str| {
        let event = EventOnPage::new(kind, payload, &page, &affected);
        let translator = ServerTranslator::for_reader(Some(language));
        own_sms(&event, UNSUBSCRIBE, &translator)
    };
    for kind in KINDS {
        let payload = EventNotificationPayload {
            title: title.to_owned(),
            ..event(kind)
        };
        for language in ["en", "de"] {
            let text = sms(&payload, kind, language);
            assert!(is_gsm7_outside_links(&text), "{kind:?}: {text}");
            assert!(text.contains(r#"Shop "down" - slow... it's €5"#), "{text}");
            let details = format!("{}{}. ", page.url, payload.details_path);
            assert!(text.contains(&details), "{text}");
            assert!(text.ends_with(UNSUBSCRIBE), "{text}");
        }
    }
    let created = EventNotificationPayload {
        title: title.to_owned(),
        severity_name: Some("Critical Incident".to_owned()),
        ..event(Kind::IncidentCreated)
    };
    let links = |details: &str, unsubscribe: &str| {
        format!("{details}https://status.acme.test/incidents/7{unsubscribe}{UNSUBSCRIBE}")
    };
    for (language, expected) in [
        (
            "en",
            "Incident Shop \"down\" - slow... it's €5 (Critical Incident) on Acme Status. Impact: Core: API; Website. "
                .to_owned()
                + &links("Details: ", ". Unsub: "),
        ),
        (
            "de",
            "Vorfall Shop \"down\" - slow... it's €5 (Kritischer Vorfall) auf Acme Status. Betroffen: Core: API; Website. "
                .to_owned()
                + &links("Details: ", ". Abbestellen: "),
        ),
    ] {
        assert_eq!(sms(&created, Kind::IncidentCreated, language), expected);
    }
    // After a Chinese full stop there is no space.
    let chinese = sms(&created, Kind::IncidentCreated, "zh-CN");
    assert!(chinese.contains("Shop “down” – slow…"), "{chinese}");
    assert!(chinese.contains("（严重事件）。影响："), "{chinese}");
    assert!(chinese.contains("。详情："), "{chinese}");
    let persian = sms(&created, Kind::IncidentCreated, "fa");
    assert!(persian.contains("Shop “down” – slow…"), "{persian}");
    assert!(persian.contains("حادثه بحرانی"), "{persian}");
    for text in [chinese, persian] {
        assert!(text.contains(UNSUBSCRIBE), "{text}");
    }
}

/// #17083: whatever a title, a name or a custom field holds reads in Slack and Microsoft Teams
/// as it was typed: it mentions nobody, and is no link and no formatting. In OneUptime's own
/// message of every kind, and in a page's own template.
#[test]
fn a_name_mentions_nobody_and_is_no_link_in_a_chat_message() {
    const TYPED: &str =
        "<!channel> <!here> <!everyone> <@U0123> & <https://evil.example|click> [a](b) *a* db_main_1";
    let clean_page = page_dated_in(&json!(["UTC"]));
    let clean_resources = core_and_website();
    let english = ServerTranslator::for_reader(Some("en"));
    let mut told = 0;
    for kind in KINDS {
        let page = LoadedStatusPage {
            name: TYPED.to_owned(),
            ..page_dated_in(&json!(["UTC"]))
        };
        let resources = ResourcesInWords {
            text: TYPED.to_owned(),
            ..ResourcesInWords::default()
        };
        let clean = event(kind);
        let mut field_as_typed = clean.incident_custom_fields.0.clone();
        for field in &mut field_as_typed {
            field.value = Some(json!(TYPED));
        }
        let subject = match kind.subject() {
            Subject::Incident => "incident",
            Subject::Episode => "episode",
            Subject::Maintenance => "scheduledMaintenance",
            Subject::Announcement => "announcement",
        };
        for (what, payload, page, resources) in [
            ("statusPageName", clean.clone(), &page, &clean_resources),
            ("resourcesAffected", clean.clone(), &clean_page, &resources),
            (
                "Title",
                EventNotificationPayload {
                    title: TYPED.to_owned(),
                    ..clean.clone()
                },
                &clean_page,
                &clean_resources,
            ),
            (
                "Severity",
                EventNotificationPayload {
                    severity_name: clean.severity_name.as_ref().map(|_| TYPED.to_owned()),
                    ..clean.clone()
                },
                &clean_page,
                &clean_resources,
            ),
            (
                "State",
                EventNotificationPayload {
                    state_name: clean.state_name.as_ref().map(|_| TYPED.to_owned()),
                    ..clean.clone()
                },
                &clean_page,
                &clean_resources,
            ),
            (
                "customFields.region",
                EventNotificationPayload {
                    incident_custom_fields: IncidentCustomFields(field_as_typed),
                    ..clean.clone()
                },
                &clean_page,
                &clean_resources,
            ),
        ] {
            let event = EventOnPage::new(kind, &payload, page, resources);
            let name = match what {
                "Title" | "Severity" | "State" => format!("{subject}{what}"),
                name => name.to_owned(),
            };
            let template = format!("**Now:** {{{{{name}}}}}");
            let of_template = event.template_values("").in_chat(&template, UNSUBSCRIBE);
            let own = own_chat(&event, UNSUBSCRIBE, &english).into_string();
            // A value that a page's own template places can be no link, no HTML and no mention.
            // Its stars work there, as they did in the Node.js releases.
            for (markdown, shown) in [
                (own, "[a](b) *a* db_main_1"),
                (of_template, "[a](b) <em>a</em> db_main_1"),
            ] {
                let slack = markdown_to_webhook_text(&markdown);
                for mention in ["<!", "<@", "<https://evil.example"] {
                    assert!(!slack.contains(mention), "{kind:?}, {what}: {slack}");
                }
                // Microsoft Teams reads Markdown.
                let teams = render_email_markdown(&markdown);
                for link in ["href=\"b\"", ">click</a>"] {
                    assert!(!teams.contains(link), "{kind:?}, {what}: {teams}");
                }
                let is_placed = slack.contains("db_main_1");
                assert_eq!(is_placed, teams.contains(shown), "{teams}");
                told += usize::from(is_placed);
            }
        }
    }
    // Each of the 15 kinds has the page's name, the title and the resources, 9 a severity, and 5
    // a custom field, all in both messages. OneUptime's own names 3 new states, and 7 kinds
    // offer theirs to a template.
    assert_eq!(told, 2 * (3 * 15 + 9 + 5) + 3 + 7);
}

/// A chat message names its page and what happened, then the details, what the team wrote, and
/// the links. A state that did not change is no news.
#[test]
fn oneuptime_s_own_chat_message_reads_as_one_text() {
    let page = page_dated_in(&json!(["UTC"]));
    let affected = core_and_website();
    let chat = |kind: Kind, is_new_state: bool| {
        let payload = EventNotificationPayload {
            is_new_state,
            ..event(kind)
        };
        let event = EventOnPage::new(kind, &payload, &page, &affected);
        let english = ServerTranslator::for_reader(Some("en"));
        own_chat(&event, UNSUBSCRIBE, &english).into_string()
    };
    let links = |place: &str| {
        format!(
            "[View Status Page](https://status.acme.test/{place}/7) | [Unsubscribe]({UNSUBSCRIBE})"
        )
    };
    assert_eq!(
        chat(Kind::IncidentNoteCreated, true),
        format!(
            "## Acme Status — \\[Incident Resolved\\] Checkout is down\n\n\
             **Resources Affected:** Core: API; Website\n**Severity:** Major Incident\n\
             **Status:** Resolved\n\nWe are *on it*.\n\n**Region:** EU & US\n\n{}",
            links("incidents")
        )
    );
    let plain_note = chat(Kind::IncidentNoteCreated, false);
    assert!(!plain_note.contains("**Status:**"), "{plain_note}");
    assert_eq!(
        chat(Kind::ScheduledMaintenanceCreated, false),
        format!(
            "## Acme Status — \\[Scheduled Maintenance\\] Checkout is down\n\n\
             **Scheduled Date:** Dec 20, 2026, 2:00 AM UTC\n\
             **Resources Affected:** Core: API; Website\n\nOrders **fail**.\n\n{}",
            links("scheduled-events")
        )
    );
}

/// #17086: a subject and a text message show their text as it is, so a page's own template gets
/// a note, a description and the like without their formatting there, and with it in Slack and
/// Microsoft Teams. What an event does not have stays as written.
#[test]
fn a_page_s_own_template_gets_plain_text_in_a_subject_and_a_text_message() {
    const NOTE: &str = "First **bold** & <b>raw</b> [good](https://ok.example/a?x=1&y=2) \
                        [bad](javascript:alert(1)) ![pic](https://pic.example/p.png)\n\n- one\n- two";
    const PLAIN: &str = "First bold & raw good bad pic\n\none\ntwo";
    let page = page_dated_in(&json!(["UTC"]));
    let affected = core_and_website();
    let rich = IncidentCustomField {
        name: "Rich".to_owned(),
        variable_key: Some("rich".to_owned()),
        field_type: Some("Markdown".to_owned()),
        is_included: true,
        value: Some(json!(
            "**bold** [x](https://ok.example/a) ![p](https://pic.example/p.png)"
        )),
    };
    for kind in KINDS {
        let written = || MessageValue::of_markdown(NOTE);
        let clean = event(kind);
        let payload = EventNotificationPayload {
            description: written(),
            note: clean.note.as_ref().map(|_| written()),
            postmortem: clean.postmortem.as_ref().map(|_| written()),
            incident_custom_fields: IncidentCustomFields(vec![rich.clone()]),
            ..clean
        };
        let event = EventOnPage::new(kind, &payload, &page, &affected);
        let values = event.template_values("");
        let text = |template: &str| values.in_text(template, UNSUBSCRIBE);
        let offered: &[&str] = match kind {
            Kind::IncidentCreated | Kind::IncidentStateChanged => &["incidentDescription"],
            Kind::IncidentPostmortemPublished => &["postmortemNote"],
            Kind::IncidentNoteCreated
            | Kind::IncidentNoteUpdated
            | Kind::EpisodeNoteCreated
            | Kind::EpisodeNoteUpdated => &["note"],
            Kind::EpisodeCreated => &["episodeDescription"],
            Kind::EpisodeStateChanged => &[],
            Kind::ScheduledMaintenanceCreated | Kind::ScheduledMaintenanceStateChanged => {
                &["scheduledMaintenanceDescription"]
            }
            Kind::ScheduledMaintenanceNoteCreated | Kind::ScheduledMaintenanceNoteUpdated => {
                &["note", "scheduledMaintenanceDescription"]
            }
            Kind::AnnouncementCreated | Kind::AnnouncementUpdated => &["announcementDescription"],
        };
        for name in [
            "note",
            "postmortemNote",
            "incidentDescription",
            "episodeDescription",
            "scheduledMaintenanceDescription",
            "announcementDescription",
        ] {
            let placeholder = format!("{{{{{name}}}}}");
            let is_offered = offered.contains(&name);
            let (plain, chat) = if is_offered {
                (PLAIN, NOTE)
            } else {
                (placeholder.as_str(), placeholder.as_str())
            };
            assert_eq!(text(&placeholder), plain, "{kind:?}");
            let in_chat = values.in_chat(&placeholder, UNSUBSCRIBE);
            assert_eq!(in_chat, chat, "{kind:?}");
        }
        let field = "{{incident.customFields.rich}}";
        let is_incident = kind.subject() == Subject::Incident;
        let expected = if is_incident { "bold x p" } else { field };
        assert_eq!(text(field), expected, "{kind:?}");
    }
}

/// An announcement need not touch any resource, and names none then. An incident's new state is
/// told with the word for it, as the Node.js releases told it.
#[test]
fn an_event_that_touches_no_resource_of_the_page_names_none() {
    let page = page_dated_in(&json!(["UTC"]));
    let nothing = ResourcesInWords::default();
    let german = ServerTranslator::for_reader(Some("de"));
    for kind in KINDS {
        let payload = event(kind);
        let event = EventOnPage::new(kind, &payload, &page, &nothing);
        let is_state = matches!(kind, Kind::IncidentStateChanged | Kind::EpisodeStateChanged);
        let (own, in_template) = if is_state {
            ("Keine", "[None]")
        } else {
            ("", "[]")
        };
        let email = own_email(&event, UNSUBSCRIBE, &german);
        assert_eq!(email.vars["resourcesAffected"], json!(own), "{kind:?}");
        let values = event.template_values("");
        let filled = values.in_text("[{{resourcesAffected}}]", UNSUBSCRIBE);
        assert_eq!(filled, in_template, "{kind:?}");
        let chat = own_chat(&event, UNSUBSCRIBE, &german).into_string();
        assert!(!chat.contains("Betroffene Ressourcen"), "{kind:?}: {chat}");
    }
}

/// Each name that the Dashboard lists for an event's templates has a value in them
/// (`SubscriberNotificationTemplateVariables.ts`).
#[test]
fn every_name_the_dashboard_offers_has_a_value() -> TestResult {
    let read = |name: &str| {
        let folder = "../../../packages/Common/Types/StatusPage";
        std::fs::read_to_string(format!("{}/{folder}/{name}.ts", env!("CARGO_MANIFEST_DIR")))
    };
    let types = read("StatusPageSubscriberNotificationEventType")?;
    let list = read("SubscriberNotificationTemplateVariables")?;
    let start = list
        .find("switch (eventType)")
        .ok_or("the list by event type")?;
    let names_in = |text: &str| -> Vec<String> {
        let names = text.split("name: \"").skip(1);
        let names = names.filter_map(|rest| rest.split('"').next());
        names.map(str::to_owned).collect()
    };
    let common = &list[..start];
    let common = &common[common
        .find("getAvailableVariablesForEventType")
        .ok_or("the common names")?..];
    let of_every_event = names_in(common);
    assert_eq!(of_every_event.len(), 4, "{of_every_event:?}");

    let page = page_dated_in(&json!(["UTC"]));
    let affected = core_and_website();
    for kind in KINDS {
        // The member of the enum that has the event type's words, and the names under its case.
        let words = format!("= \"{}\"", kind.meta().custom_template_event_type);
        let member = types.lines().find(|line| line.contains(&words));
        let member = member.and_then(|line| line.split('=').next());
        let member = member.ok_or(words)?.trim();
        let case = format!("EventType.{member}:");
        let from = list[start..].find(&case).ok_or(case)? + start;
        let to = list[from..].find("];").ok_or("the end of the names")? + from;
        let mut names = names_in(&list[from..to]);
        if list[from..to].contains("...INCIDENT_VARIABLES") {
            names.extend(["incidentLabels", "affectedStatusPages"].map(str::to_owned));
        }
        assert!(names.len() > 1, "{kind:?}: {names:?}");

        let payload = event(kind);
        let event = EventOnPage::new(kind, &payload, &page, &affected);
        let values = event.template_values("Acme Status");
        for name in of_every_event.iter().chain(&names) {
            let placeholder = format!("{{{{{name}}}}}");
            let value = values.in_text(&placeholder, UNSUBSCRIBE);
            assert!(
                !value.is_empty() && value != placeholder,
                "{kind:?}: {name}"
            );
        }
    }
    Ok(())
}

/// #17082: what a webhook is sent has every field of the Node.js releases, by its name and with
/// its value; and a state by these names only when the event moved to it. A field that only the
/// Rust server sends has another name.
#[test]
fn a_webhook_is_sent_what_the_node_js_releases_sent() {
    /// Fields of the Rust server's own.
    const MORE: [&str; 11] = [
        "title",
        "description",
        "state",
        "severity",
        "startsAt",
        "endsAt",
        // On messages where Node left them out.
        "incidentDescription",
        "episodeDescription",
        "scheduledStartTime",
        "scheduledEndTime",
        "resourcesAffected",
    ];
    let page = page_dated_in(&json!(["UTC"]));
    let affected = core_and_website();
    let id = Uuid::from_u128(7).to_string();
    let incident = json!({
        "incidentId": id,
        "incidentNumber": "7",
        "incidentTitle": "Checkout is down",
        "incidentSeverity": "Major Incident",
        "resourcesAffected": "Core: API; Website",
        "detailsUrl": "https://status.acme.test/incidents/7",
        "customFields": { "region": { "name": "Region", "type": "Text", "value": "EU & US" } },
    });
    let episode = json!({
        "episodeId": id,
        "episodeTitle": "Checkout is down",
        "incidentSeverity": "Major Incident",
        "resourcesAffected": "Core: API; Website",
        "detailsUrl": "https://status.acme.test/incidents/7",
    });
    let maintenance = json!({
        "scheduledMaintenanceId": id,
        "scheduledMaintenanceTitle": "Checkout is down",
        "scheduledMaintenanceDescription": "Orders **fail**.",
        "resourcesAffected": "Core: API; Website",
        "detailsUrl": "https://status.acme.test/scheduled-events/7",
    });
    let announcement = json!({
        "announcementId": id,
        "announcementTitle": "Checkout is down",
        "announcementDescription": "Orders **fail**.",
        "detailsUrl": "https://status.acme.test/announcements/7",
        // Which the Rust server sends as well.
        "resourcesAffected": "Core: API; Website",
        "title": "Checkout is down",
        "description": "Orders **fail**.",
    });
    let note = json!({ "note": "We are *on it*." });
    let resolved = json!({ "incidentState": "Resolved" });
    let ongoing = json!({ "scheduledMaintenanceState": "Ongoing" });
    let with = |record: &Value, more: &Value| merged(record.clone(), more.clone());
    for (kind, is_new_state, event_type, expected) in [
        (
            Kind::IncidentCreated,
            false,
            "IncidentCreated",
            with(
                &incident,
                &json!({ "incidentDescription": "Orders **fail**." }),
            ),
        ),
        (
            Kind::IncidentPostmortemPublished,
            false,
            "IncidentPostmortemPublished",
            with(
                &incident,
                &json!({ "postmortemNote": "A disk was **full**." }),
            ),
        ),
        (
            Kind::IncidentNoteCreated,
            false,
            "IncidentNoteCreated",
            with(&incident, &note),
        ),
        (
            Kind::IncidentNoteCreated,
            true,
            "IncidentNoteCreated",
            with(&with(&incident, &note), &resolved),
        ),
        (
            Kind::IncidentNoteUpdated,
            false,
            "IncidentNoteUpdated",
            with(&incident, &note),
        ),
        (
            Kind::IncidentStateChanged,
            true,
            "IncidentStateChanged",
            with(
                &with(&incident, &resolved),
                &json!({ "incidentDescription": "Orders **fail**." }),
            ),
        ),
        (
            Kind::EpisodeCreated,
            false,
            "EpisodeCreated",
            with(
                &episode,
                &json!({ "episodeDescription": "Orders **fail**." }),
            ),
        ),
        (
            Kind::EpisodeNoteCreated,
            false,
            "EpisodeNoteCreated",
            with(&episode, &note),
        ),
        (
            Kind::EpisodeNoteUpdated,
            false,
            "EpisodeNoteUpdated",
            with(&episode, &note),
        ),
        (
            Kind::EpisodeStateChanged,
            true,
            "EpisodeStateChanged",
            with(&episode, &resolved),
        ),
        (
            Kind::ScheduledMaintenanceCreated,
            false,
            "ScheduledMaintenanceCreated",
            with(
                &maintenance,
                &json!({
                    "scheduledStartTime": "Dec 20, 2026, 2:00 AM UTC",
                    "scheduledEndTime": "Dec 20, 2026, 4:00 AM UTC",
                }),
            ),
        ),
        (
            Kind::ScheduledMaintenanceNoteCreated,
            false,
            "ScheduledMaintenanceNoteCreated",
            with(&maintenance, &note),
        ),
        (
            Kind::ScheduledMaintenanceNoteCreated,
            true,
            "ScheduledMaintenanceNoteCreated",
            with(&with(&maintenance, &note), &ongoing),
        ),
        (
            Kind::ScheduledMaintenanceNoteUpdated,
            false,
            "ScheduledMaintenanceNoteUpdated",
            with(&maintenance, &note),
        ),
        (
            Kind::ScheduledMaintenanceStateChanged,
            true,
            "ScheduledMaintenanceStateChanged",
            with(&maintenance, &ongoing),
        ),
        (
            Kind::AnnouncementCreated,
            false,
            "AnnouncementCreated",
            announcement.clone(),
        ),
        (
            Kind::AnnouncementUpdated,
            false,
            "AnnouncementUpdated",
            announcement.clone(),
        ),
    ] {
        let payload = EventNotificationPayload {
            is_new_state,
            ..event(kind)
        };
        let event = EventOnPage::new(kind, &payload, &page, &affected);
        let mut body = webhook_body(&event, UNSUBSCRIBE);
        let data = body
            .as_object_mut()
            .and_then(|body| body.remove("data"))
            .unwrap_or_default();
        assert_eq!(
            body,
            json!({
                "eventType": event_type,
                "statusPageId": page.id.to_string(),
                "statusPageName": "Acme Status",
                "statusPageUrl": "https://status.acme.test",
                "unsubscribeUrl": UNSUBSCRIBE,
            })
        );
        for (name, value) in expected.as_object().into_iter().flatten() {
            assert_eq!(&data[name], value, "{kind:?}: {name}");
        }
        for name in data.as_object().into_iter().flat_map(|data| data.keys()) {
            let is_known = expected.get(name).is_some() || MORE.contains(&name.as_str());
            assert!(is_known, "{kind:?}: {name}");
        }
    }
}

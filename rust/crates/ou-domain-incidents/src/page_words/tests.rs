//! The words of a page, for each kind of record, and in other languages than English.

use super::call::{names_value, CallMessage, PageCall};
use super::email::{EmailRecord, EpisodeMember};
use super::open_since::{News, OpenSince};
use super::sms::text_message;
use super::{AskedFor, PageLinks, PageWords, PagedAgain, PushWords};
use crate::policy_runs::execute_pending::PendingRecordKind;
use chrono::{TimeZone, Utc};
use ou_i18n::{ServerTranslator, SUPPORTED_LOCALES};
use ou_markdown::render_email_markdown;
use ou_notifications::email_templates::{render_email, EmailEnvelope, EmailRenderSettings};
use ou_notifications::subscriber_messages::DefaultNames;
use ou_notifications::telephony_config::count_sms_segments;
use ou_notifications::{set_installation_brand, InstallationBrand};
use serde_json::{json, Map, Value};
use std::iter;
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const LINK: &str = "https://oneuptime.example.com/l/a1b2c3";
const LINKS: PageLinks<'_> = PageLinks {
    view: "https://oneuptime.example.com/dashboard/p/incidents/1",
    acknowledge: "https://oneuptime.example.com/l/seen",
    escalate: "https://oneuptime.example.com/l/up",
};

/// Which numbers the four kinds have.
const fn number_of(kind: PendingRecordKind) -> &'static str {
    match kind {
        PendingRecordKind::Incident => "INC-42",
        PendingRecordKind::Alert => "ALERT-7",
        PendingRecordKind::IncidentEpisode => "#3",
        PendingRecordKind::AlertEpisode => "AE-5",
    }
}

fn page(kind: PendingRecordKind, language: &str) -> PageWords<'static> {
    PageWords {
        translator: ServerTranslator::for_reader(Some(language)),
        kind,
        number: number_of(kind),
        title: "Checkout API is down",
        project: "Acme Prod",
        severity: "High",
        again: None,
        open_since: None,
        asked_for: None,
        is_observer: false,
    }
}

fn again(kind: PendingRecordKind, language: &str) -> PageWords<'static> {
    PageWords {
        again: Some(PagedAgain {
            after_minutes: Some(90),
        }),
        ..page(kind, language)
    }
}

fn observer(kind: PendingRecordKind) -> PageWords<'static> {
    PageWords {
        is_observer: true,
        ..page(kind, "en")
    }
}

fn alice() -> AskedFor {
    AskedFor {
        by: "Alice Kim".to_string(),
        ..AskedFor::default()
    }
}

fn started_a_policy() -> AskedFor {
    AskedFor {
        policy: "Database escalation".to_string(),
        level: Some(2),
        team: "SRE".to_string(),
        ..alice()
    }
}

/// A record whose texts are formatted, and that affects a host and a monitor.
const RECORD: EmailRecord<'_> = EmailRecord {
    description: "**Card payments** fail.\n\n- see [the runbook](https://wiki.example.com/pay)",
    root_cause: "The *payments-db* disk is full <now>",
    severity_color: "#dc2626",
    state: "Identified",
    state_color: "#ca8a04",
    resources: Some("Checkout API, web-1"),
    members: &[],
    member_count: 0,
};

fn html_of(envelope: &EmailEnvelope) -> TestResult<String> {
    Ok(render_email(envelope, &EmailRenderSettings::default(), true)?.body)
}

/// HTML without the white space that only lays out its source.
fn packed(html: &str) -> String {
    let words: Vec<&str> = html.split_whitespace().collect();
    words.join(" ").replace("> <", "><")
}

/// The pages that `node_page_words.json` has the words of.
struct Recorded {
    number: &'static str,
    project: &'static str,
    again: Option<PagedAgain>,
    asked_for: Option<AskedFor>,
    is_observer: bool,
}

impl Recorded {
    fn of(name: &str) -> Option<Self> {
        let first = Self {
            number: "INC-42",
            project: "Acme Prod",
            again: None,
            asked_for: None,
            is_observer: false,
        };
        let asked = |asked: AskedFor| Some(asked);
        let again = |after_minutes| Some(PagedAgain { after_minutes });
        let started = |level, team: &str, schedule: &str| {
            Some(AskedFor {
                policy: "Database escalation".to_string(),
                level,
                team: team.to_string(),
                schedule: schedule.to_string(),
                ..alice()
            })
        };
        let team = || AskedFor {
            team: "SRE".to_string(),
            ..alice()
        };
        let schedule = || AskedFor {
            schedule: "Weekdays".to_string(),
            ..alice()
        };
        let (project, number) = match name {
            "pagedSchedule" | "observerPagedYou" => ("", first.number),
            "noNumber" => (first.project, ""),
            _ => (first.project, first.number),
        };
        let (again, asked_for) = match name {
            "first" | "noNumber" | "observer" => (None, None),
            "again" => (again(Some(90)), None),
            "againNoMinutes" => (again(None), None),
            "againHour" => (again(Some(60)), None),
            "paged" => (
                None,
                asked(AskedFor {
                    message: "Please look\nat the checkout".to_string(),
                    ..alice()
                }),
            ),
            "pagedNobody" => (None, asked(AskedFor::default())),
            "pagedTeam" | "observerPaged" => (None, asked(team())),
            "pagedSchedule" | "observerPagedSchedule" => (None, asked(schedule())),
            "observerPagedYou" => (None, asked(alice())),
            "policy" => (None, started(Some(2), "SRE", "")),
            "policySchedule" => (None, started(Some(1), "", "Weekdays")),
            "policyDirect" => (None, started(Some(1), "", "")),
            "policyNoLevel" => (None, started(None, "", "")),
            _ => return None,
        };
        Some(Self {
            number,
            project,
            again,
            asked_for,
            is_observer: name.starts_with("observer"),
        })
    }

    fn words<'a>(
        &'a self,
        kind: PendingRecordKind,
        translator: ServerTranslator,
        severity: &'a str,
    ) -> PageWords<'a> {
        PageWords {
            translator,
            kind,
            number: self.number,
            title: "Checkout API is down",
            project: self.project,
            severity,
            again: self.again,
            open_since: None,
            asked_for: self.asked_for.as_ref(),
            is_observer: self.is_observer,
        }
    }
}

/// What OneUptime calls the severities of a kind of record.
const fn severity_names(kind: PendingRecordKind) -> DefaultNames {
    match kind {
        PendingRecordKind::Incident | PendingRecordKind::IncidentEpisode => {
            DefaultNames::IncidentSeverities
        }
        PendingRecordKind::Alert | PendingRecordKind::AlertEpisode => DefaultNames::AlertSeverities,
    }
}

/// The sentences of a call, as the recorded ones are written: "n" names the record's number, "a"
/// is said after the question, "r" is said again.
fn sentences(call: &PageCall) -> Value {
    let sentences = call.sentences.iter().map(|sentence| {
        let marks = [
            (sentence.record_number.is_some(), "n"),
            (sentence.is_after_question, "a"),
            (sentence.is_repeated, "r"),
        ];
        let marks: String = marks
            .iter()
            .filter(|(is_so, _)| *is_so)
            .map(|(_, mark)| *mark)
            .collect();
        json!([marks, sentence.text])
    });
    Value::from_iter(sentences)
}

/// The languages of a call beside English.
const CALLED_IN: [&str; 17] = [
    "de", "fr", "es", "it", "pt", "nl", "da", "no", "sv", "ru", "ja", "ko", "zh-CN", "zh-TW", "hi",
    "ar", "fa",
];

/// The question of a call, and what it says to no key, to 1 and to a key that does nothing.
fn keys(call: &PageCall) -> Value {
    json!([call.question, call.no_key, call.answered, call.wrong_key])
}

/// What `page` says, as the recorded texts have it.
fn said(recorded: &Recorded, kind: PendingRecordKind, language: &str, is_first: bool) -> Value {
    let t = ServerTranslator::for_reader(Some(language));
    let names = severity_names(kind);
    let page = recorded.words(kind, t, "");
    let push = page.push();
    let severities: &[&str] = if is_first {
        &["Critical Incident", "High", ""]
    } else {
        &["High"]
    };
    let texts: Vec<String> = severities
        .iter()
        .map(|severity| {
            let severity = names.in_language(severity, &t);
            text_message(&recorded.words(kind, t, &severity), LINK)
        })
        .collect();
    let mut said = Map::new();
    said.insert("subject".to_string(), json!(page.email_subject()));
    said.insert("push".to_string(), json!([push.title, push.body]));
    said.insert("headline".to_string(), json!(page.chat_headline()));
    said.insert("why".to_string(), json!(page.chat_why()));
    let asked = recorded.asked_for.as_ref();
    let more = [
        ("quoted", asked.and_then(|asked| asked.quoted_message(t))),
        ("wrote", asked.and_then(|asked| asked.message_line(t))),
        ("line", page.again_line().or_else(|| page.asked_for_line())),
    ];
    for (name, line) in more {
        said.extend(line.map(|line| (name.to_string(), json!(line))));
    }
    said.insert("sms".to_string(), json!(texts));
    let t = ServerTranslator::plain(Some(language));
    let calls = severities.iter().map(|severity| {
        let severity = names.in_language(severity, &t);
        let page = recorded.words(kind, t, &severity);
        sentences(&page.call(&CallMessage::default()))
    });
    said.insert("calls".to_string(), Value::from_iter(calls));
    Value::Object(said)
}

/// The words around a page: its buttons, and what its email says of what is not known.
fn words_around(kind: PendingRecordKind, language: &str, recorded: &Value) -> Vec<String> {
    let first = page(kind, language);
    let observer = PageWords {
        is_observer: true,
        ..first.clone()
    };
    let nothing = EmailRecord {
        root_cause: " ",
        resources: Some(""),
        ..RECORD
    };
    let word = |name: &str| recorded.get(name).and_then(Value::as_str).unwrap_or("?");
    let link = |name: &str, address: &str| format!("[{}]({address})", word(name));
    let (markdown, to_an_observer) = (first.chat_markdown(&LINKS), observer.chat_markdown(&LINKS));
    let vars = observer.email(&nothing, &LINKS).vars;
    let var = |name: &str| vars.get(name).and_then(Value::as_str).unwrap_or_default();
    let untitled = PageWords {
        title: "",
        number: "",
        ..first.clone()
    };
    let said_to_keys = |is_observer: bool| {
        let page = PageWords {
            translator: ServerTranslator::plain(Some(language)),
            is_observer,
            ..first.clone()
        };
        keys(&page.call(&CallMessage::default()))
    };
    [
        ("keys", recorded.get("keys") == Some(&said_to_keys(false))),
        (
            "observerKeys",
            recorded.get("observerKeys") == Some(&said_to_keys(true)),
        ),
        ("view", markdown.contains(&link("view", LINKS.view))),
        (
            "acknowledge",
            markdown.contains(&link("acknowledge", LINKS.acknowledge)),
        ),
        (
            "escalate",
            markdown.contains(&link("escalate", LINKS.escalate)),
        ),
        (
            "seen",
            to_an_observer.contains(&link("seen", LINKS.acknowledge)),
        ),
        (
            "tap",
            first
                .telegram_html(&LINKS)
                .contains(&format!(">{}</a>", word("tap").replace('"', "&quot;"))),
        ),
        (
            "noRootCause",
            var("rootCause") == render_email_markdown(word("noRootCause")),
        ),
        (
            "noResources",
            var("resourcesAffected") == word("noResources"),
        ),
        ("emailWhy", var("observerPageWhy") == word("emailWhy")),
        (
            "label",
            untitled
                .chat_markdown(&LINKS)
                .contains(&format!("📋 **{}**", word("label"))),
        ),
    ]
    .into_iter()
    .filter(|(_, is_same)| !is_same)
    .map(|(name, _)| format!("{language} {kind:?} {name}: {:?}", word(name)))
    .collect()
}

/// `node_page_words.json` has what the last version on Node wrote: people know a page by it. Only
/// the severity that push and chat messages name since is not in it, and what is written more evenly
/// since: French holds "30 minutes" together too, and no blank follows "1 時間 30 分" either.
#[test]
fn a_page_reads_as_it_always_did_in_every_language() -> TestResult {
    let recorded: Map<String, Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/node_page_words.json"))?;
    let (mut different, mut pages) = (Vec::new(), 0);
    for (key, recorded) in recorded.iter().filter(|(key, _)| *key != "callMessages") {
        let parts: Vec<&str> = key.split(' ').collect();
        let [language, kind, name] = parts[..] else {
            return Err(format!("what is {key}?").into());
        };
        let kind = PendingRecordKind::ALL
            .into_iter()
            .find(|known| format!("{known:?}") == kind)
            .ok_or("a kind of record")?;
        match name {
            "words" => different.extend(words_around(kind, language, recorded)),
            "members" => {
                let html = packed(&member_list_of(kind, language));
                if recorded.get("html") != Some(&json!(html)) {
                    different.push(format!("{key}: {html}"));
                }
            }
            _ => {
                let page = Recorded::of(name).ok_or_else(|| format!("what is {key}?"))?;
                let ours = said(&page, kind, language, name == "first");
                if &ours != recorded {
                    different.push(format!("{key}:\n  {recorded}\n  {ours}"));
                }
            }
        }
        pages += 1;
    }
    assert!(different.is_empty(), "{}", different.join("\n"));
    assert_eq!(pages, 242);
    Ok(())
}

/// The recorded list: two members, one of them with monitors.
fn member_list_of(kind: PendingRecordKind, language: &str) -> String {
    let link = |id: &str| format!("https://oneuptime.example.com/dashboard/p/incidents/{id}");
    let members = [
        EpisodeMember {
            number: "INC-42".to_string(),
            title: "Checkout <API> is down".to_string(),
            is_private: false,
            link: link("1"),
            monitors: "Checkout API, Payments".to_string(),
        },
        EpisodeMember {
            number: "#7".to_string(),
            title: "Card payments & refunds fail".to_string(),
            is_private: false,
            link: link("2"),
            monitors: String::new(),
        },
    ];
    list_of(kind, language, &members)
}

/// The list that the email of an episode's page has of `members`.
fn list_of(kind: PendingRecordKind, language: &str, members: &[EpisodeMember]) -> String {
    let record = EmailRecord {
        members,
        member_count: members.len(),
        ..RECORD
    };
    let vars = page(kind, language).email(&record, &LINKS).vars;
    let list = if kind == PendingRecordKind::IncidentEpisode {
        "incidentsList"
    } else {
        "alertsList"
    };
    vars.get(list)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Who is paged about an episode need not be allowed to read each of its records.
#[test]
fn the_email_of_an_episode_says_of_a_private_record_only_that_it_is_private() {
    let member = EpisodeMember {
        number: "#7".to_string(),
        title: "The laptop of a director".to_string(),
        is_private: true,
        link: LINKS.view.to_string(),
        monitors: "Checkout API".to_string(),
    };
    for (kind, language, said) in [
        (PendingRecordKind::IncidentEpisode, "en", "Private incident"),
        (PendingRecordKind::AlertEpisode, "en", "Private alert"),
        (PendingRecordKind::IncidentEpisode, "de", "Privater Vorfall"),
        (PendingRecordKind::AlertEpisode, "de", "Private Warnung"),
    ] {
        let list = list_of(kind, language, std::slice::from_ref(&member));
        for part in ["#7", &format!(">{said}</a>"), "Checkout API"] {
            assert!(list.contains(part), "{kind:?} {language}: {part} in {list}");
        }
        assert!(!list.contains(&member.title), "{kind:?} {language}: {list}");
    }
}

#[test]
fn a_push_says_how_bad_it_is_and_what_kind_of_record_it_is_about() {
    let push = |title: &str, body: &str| PushWords {
        title: title.to_string(),
        body: body.to_string(),
    };
    assert_eq!(
        PendingRecordKind::ALL.map(|kind| page(kind, "en").push()),
        [
            push("New Incident INC-42: Checkout API is down", "Severity: High\nA new incident has been created: INC-42 (Checkout API is down) in Acme Prod. Click to view details."),
            push("New Alert ALERT-7: Checkout API is down", "Severity: High\nA new alert has been created: ALERT-7 (Checkout API is down) in Acme Prod. Click to view details."),
            push("New Incident Episode #3: Checkout API is down", "Severity: High\nA new incident episode has been created: #3 (Checkout API is down) in Acme Prod. Click to view details."),
            push("New Alert Episode AE-5: Checkout API is down", "Severity: High\nA new alert episode has been created: AE-5 (Checkout API is down) in Acme Prod. Click to view details."),
        ]
    );
    assert_eq!(
        again(PendingRecordKind::AlertEpisode, "en").push(),
        push("Alert Episode AE-5 still not resolved: Checkout API is down", "Severity: High\nAlert Episode AE-5 (Checkout API is down) in Acme Prod is still not resolved 1 hour 30 minutes after it was acknowledged. Click to view details.")
    );
    let german = PageWords {
        severity: "Kritischer Vorfall",
        ..page(PendingRecordKind::Incident, "de-AT")
    };
    assert_eq!(
        german.push(),
        push("Neuer Vorfall INC-42: Checkout API is down", "Schweregrad: Kritischer Vorfall\nNeuer Vorfall: INC-42 (Checkout API is down) in Acme Prod. Tippen Sie für Details.")
    );
    let without_a_severity = PageWords {
        severity: " ",
        ..page(PendingRecordKind::Incident, "en")
    };
    assert_eq!(
        without_a_severity.push().body,
        "A new incident has been created: INC-42 (Checkout API is down) in Acme Prod. Click to view details."
    );
}

/// The service of a custom channel reads English, whatever language the person does, and gets the
/// words that Node sent: `node_page_words.json` has them.
#[test]
fn a_custom_channel_gets_the_whole_push_message_in_english() -> TestResult {
    let recorded: Map<String, Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/node_page_words.json"))?;
    let german = ServerTranslator::for_reader(Some("de"));
    let mut pages = 0;
    for kind in PendingRecordKind::ALL {
        let in_english = format!("en {kind:?} ");
        for (key, recorded) in &recorded {
            let page = key.strip_prefix(&in_english).and_then(Recorded::of);
            let Some(page) = page else { continue };
            let words = page.words(kind, german, "Hoch").custom_channel();
            assert_eq!(json!([words.title, words.body]), recorded["push"], "{key}");
            pages += 1;
        }
    }
    assert_eq!(pages, 35);

    let documented = PageWords {
        title: "API latency high",
        project: "Agency A",
        ..page(PendingRecordKind::Incident, "de")
    };
    let words = documented.custom_channel();
    let docs = include_str!(
        "../../../../../packages/App/FeatureSet/Docs/Content/en/self-hosted/custom-notification-channels.md"
    );
    let shown = format!(
        "\"title\": \"{}\",\n  \"message\": \"{}\",",
        words.title, words.body
    );
    assert!(docs.contains(&shown), "{shown}");
    let title = "Checkout API is down in eu-west-1. ".repeat(20);
    let long = PageWords {
        title: &title,
        ..documented
    };
    assert!(long.custom_channel().title.ends_with(title.trim()));
    Ok(())
}

/// A push service takes 4 KB, and refuses the whole message when it is longer.
#[test]
fn a_push_stays_short_enough_to_be_sent() {
    let (title, message) = (
        "決済が失敗しています".repeat(50),
        "至急ご確認ください".repeat(55),
    );
    let project = "本番環境".repeat(25);
    let asked = AskedFor {
        message,
        ..started_a_policy()
    };
    for (again, asked_for) in [
        (None, None),
        (
            Some(PagedAgain {
                after_minutes: Some(90),
            }),
            None,
        ),
        (None, Some(&asked)),
    ] {
        let push = PageWords {
            title: &title,
            project: &project,
            again,
            asked_for,
            ..page(PendingRecordKind::IncidentEpisode, "ja")
        }
        .push();
        let bytes = push.title.len() + push.body.len();
        assert!(bytes < 2_200, "{bytes} bytes: {push:?}");
        assert!(push.body.contains('…'), "{push:?}");
    }
}

fn text(page: &PageWords<'_>, severity: &str) -> String {
    text_message(
        &PageWords {
            severity,
            ..page.clone()
        },
        LINK,
    )
}

#[test]
fn a_text_message_names_the_severity_the_kind_and_the_number() {
    let texts = PendingRecordKind::ALL.map(|kind| text(&page(kind, "en"), "High"));
    let said = |what: &str| {
        format!("OneUptime: {what} in Acme Prod: Checkout API is down. Ack or escalate: {LINK}")
    };
    assert_eq!(
        texts,
        [
            said("High incident INC-42"),
            said("High alert ALERT-7"),
            said("High incident episode #3"),
            said("High alert episode AE-5"),
        ]
    );
    let incident = page(PendingRecordKind::Incident, "en");
    // A severity that ends with the kind is not followed by it.
    assert_eq!(
        text(&incident, "Critical Incident"),
        said("Critical Incident INC-42")
    );
    assert_eq!(text(&incident, ""), said("Incident INC-42"));
    assert_eq!(
        text(&again(PendingRecordKind::Incident, "en"), "Critical Incident"),
        format!("OneUptime: Critical Incident INC-42 in Acme Prod is still not resolved: Checkout API is down. Ack or escalate: {LINK}")
    );
    let german = page(PendingRecordKind::Incident, "de");
    assert_eq!(
        text(&german, "Hoch"),
        format!("OneUptime: Vorfall INC-42 (Hoch) im Projekt Acme Prod: Checkout API is down. Bestätigen oder eskalieren: {LINK}")
    );
    assert_eq!(
        text(&german, "Kritischer Vorfall"),
        format!("OneUptime: Kritischer Vorfall INC-42 im Projekt Acme Prod: Checkout API is down. Bestätigen oder eskalieren: {LINK}")
    );
}

/// The project goes first, then the title is cut, never the link; and a character that the text
/// messages' alphabet has not makes the text no longer.
#[test]
fn a_text_message_keeps_to_one_part_where_it_can() {
    let of = |title: &str, project: &str| {
        text(
            &PageWords {
                title,
                project,
                ..page(PendingRecordKind::Incident, "en")
            },
            "Critical Incident",
        )
    };
    let without_project = of(
        "Checkout API is down in eu-west-1",
        "The Payments Platform Of Acme, Production",
    );
    assert_eq!(
        without_project,
        format!("OneUptime: Critical Incident INC-42: Checkout API is down in eu-west-1. Ack or escalate: {LINK}")
    );
    let cut = of(
        "Checkout API is down in eu-west-1, customers cannot pay by card and orders are lost since noon",
        "Acme Prod",
    );
    assert_eq!(count_sms_segments(&cut), 1, "{cut}");
    assert!(
        cut.starts_with("OneUptime: Critical Incident INC-42: Checkout API is down in eu-west-1"),
        "{cut}"
    );
    assert!(
        cut.ends_with(&format!("... Ack or escalate: {LINK}")),
        "{cut}"
    );
    let curly = of(
        "The “Checkout” page is down 🔥 – customers can’t pay",
        "Acme",
    );
    assert_eq!(count_sms_segments(&curly), 1, "{curly}");
    assert!(
        curly.contains("The \"Checkout\" page is down - customers can't pay"),
        "{curly}"
    );
    // A text that cannot be one part is two, with all of its title.
    let link = format!("{LINK}{}", "0".repeat(90));
    let long = PageWords {
        severity: "Critical Incident",
        ..page(PendingRecordKind::Incident, "en")
    };
    let long = text_message(&long, &link);
    assert_eq!(count_sms_segments(&long), 2, "{long}");
    assert!(
        long.contains(": Checkout API is down. ") && long.ends_with(&link),
        "{long}"
    );
}

fn go_by(name: &'static str) {
    set_installation_brand(Arc::new(move || InstallationBrand {
        product_name: Some(name.to_string()),
        ..InstallationBrand::default()
    }));
}

/// A longer name of the installation's own takes the project's place, not a second part.
#[test]
fn a_text_message_makes_room_for_the_installation_s_name() {
    let title = "Checkout API is down in eu-west-1 since noon today";
    let incident = PageWords {
        title,
        ..page(PendingRecordKind::Incident, "en")
    };
    let of_oneuptime = text(&incident, "Critical Incident");
    assert_eq!(
        of_oneuptime,
        format!(
            "OneUptime: Critical Incident INC-42 in Acme Prod: {title}. Ack or escalate: {LINK}"
        )
    );
    assert_eq!(count_sms_segments(&of_oneuptime), 1);

    go_by("Acme Operations Center");
    let named = text(&incident, "Critical Incident");
    assert_eq!(
        named,
        format!(
            "Acme Operations Center: Critical Incident INC-42: {title}. Ack or escalate: {LINK}"
        )
    );
    assert_eq!(count_sms_segments(&named), 1);
}

#[test]
fn a_chat_message_opens_the_record_in_the_installation_by_its_name() {
    let incident = page(PendingRecordKind::Incident, "en");
    let german = page(PendingRecordKind::Incident, "de");
    go_by("Acme & Sons");
    assert!(incident
        .telegram_html(&LINKS)
        .contains(">View incident in Acme &amp; Sons</a>"));
    assert!(german
        .telegram_html(&LINKS)
        .contains(">Vorfall in Acme &amp; Sons ansehen</a>"));
    go_by("Acme Ops");
    assert!(incident
        .chat_markdown(&LINKS)
        .contains("[View incident in Acme Ops]("));
}

#[test]
fn a_chat_message_says_what_happened_how_bad_it_is_why_you_and_what_to_do() {
    let markdown = |page: &PageWords<'_>| page.chat_markdown(&LINKS);
    let view = |kind: &str| format!("🔎 [View {kind} in OneUptime]({})", LINKS.view);
    let answers = format!(
        "✅ [Acknowledge]({})\n\n⬆️ [Can't take it? Escalate]({})",
        LINKS.acknowledge, LINKS.escalate
    );
    let first = |kind: &str, number: &str| {
        format!("🚨 **New {kind} assigned to you**\n\n📋 **{number} — Checkout API is down**\n\n⚠️ Severity: High\n\n👤 You're getting this because you're on call.\n\n{}\n\n{answers}", view(kind))
    };
    assert_eq!(
        PendingRecordKind::ALL.map(|kind| markdown(&page(kind, "en"))),
        [
            first("incident", "INC-42"),
            first("alert", "ALERT-7"),
            first("incident episode", "#3"),
            first("alert episode", "AE-5"),
        ]
    );
    assert_eq!(
        markdown(&again(PendingRecordKind::AlertEpisode, "en")),
        format!("🚨 **Alert episode still not resolved**\n\n📋 **AE-5 — Checkout API is down**\n\n⚠️ Severity: High\n\n👤 You're getting this because it is still not resolved 1 hour 30 minutes after it was acknowledged.\n\n{}\n\n{answers}", view("alert episode"))
    );
    assert_eq!(
        markdown(&observer(PendingRecordKind::Alert)),
        format!("🚨 **You're paged as an observer**\n\n📋 **ALERT-7 — Checkout API is down**\n\n⚠️ Severity: High\n\n👤 You're paged as an observer, to keep you informed: the people responding stay on this alert. Acknowledging this page only says you've seen it. It does not acknowledge the alert.\n\n{}\n\n✅ [I've seen it]({})", view("alert"), LINKS.acknowledge)
    );
    let asked = AskedFor {
        message: "Please look\nat the checkout".to_string(),
        ..alice()
    };
    let by_alice = PageWords {
        asked_for: Some(&asked),
        ..page(PendingRecordKind::Incident, "en")
    };
    assert_eq!(
        markdown(&by_alice),
        format!("🚨 **Alice Kim paged you**\n\n📋 **INC-42 — Checkout API is down**\n\n⚠️ Severity: High\n\n💬 “Please look at the checkout”\n\n👤 You're getting this because Alice Kim paged you by name.\n\n{}\n\n{answers}", view("incident"))
    );
    // What people typed cannot become a mention, an image or a link that hides where it goes.
    let typed = PageWords {
        title: "<!channel> ![x](https://e.example/x.png) **down**",
        ..page(PendingRecordKind::Incident, "en")
    };
    let typed = markdown(&typed);
    assert!(!typed.contains("<!channel>"), "{typed}");
    assert!(!typed.contains("![x](https://e.example"), "{typed}");
}

#[test]
fn a_telegram_message_says_the_same_in_html() {
    let telegram = |page: &PageWords<'_>| page.telegram_html(&LINKS);
    let first = |icon: &str, kind: &str, number: &str| {
        format!("{icon} <b>New {kind} assigned to you</b>\n\n📋 <b>{number} — Checkout API is down</b>\n\n⚠️ Severity: High\n\n👤 You're getting this because you're on call.\n\n🔎 <a href=\"{}\">View {kind} in OneUptime</a>\n\n✅ <a href=\"{}\">Tap to acknowledge</a>\n\n⬆️ <a href=\"{}\">Can't take it? Escalate</a>", LINKS.view, LINKS.acknowledge, LINKS.escalate)
    };
    assert_eq!(
        PendingRecordKind::ALL.map(|kind| telegram(&page(kind, "en"))),
        [
            first("🔥", "incident", "INC-42"),
            first("🚨", "alert", "ALERT-7"),
            first("🔥", "incident episode", "#3"),
            first("🔔", "alert episode", "AE-5"),
        ]
    );
    let to_an_observer = telegram(&PageWords {
        title: "Disk > 90% & rising on <db-1>",
        ..observer(PendingRecordKind::Incident)
    });
    assert!(
        to_an_observer.contains("📋 <b>INC-42 — Disk &gt; 90% &amp; rising on &lt;db-1&gt;</b>"),
        "{to_an_observer}"
    );
    assert!(
        to_an_observer.ends_with(&format!(
            "✅ <a href=\"{}\">I've seen it</a>",
            LINKS.acknowledge
        )),
        "{to_an_observer}"
    );
}

#[test]
fn a_phone_shows_what_happened_and_how_bad_it_is_before_the_chat_is_opened() {
    let incident = page(PendingRecordKind::Incident, "en");
    assert_eq!(
        incident.chat_notification(),
        "🚨 New incident assigned to you: INC-42 (High) — Checkout API is down"
    );
    let long = PageWords {
        title: &"Checkout is down ".repeat(30),
        ..again(PendingRecordKind::Alert, "en")
    };
    let shown = long.chat_notification();
    assert!(
        shown.starts_with("🚨 Alert still not resolved: ALERT-7 (High) — Checkout is down")
            && shown.ends_with('…')
            && shown.chars().count() <= 200,
        "{shown}"
    );
    let bare = PageWords {
        number: "",
        severity: "",
        title: "",
        ..page(PendingRecordKind::AlertEpisode, "en")
    };
    assert_eq!(
        bare.chat_notification(),
        "🚨 New alert episode assigned to you: Alert Episode"
    );
}

#[test]
fn an_email_shows_the_records_texts_formatted_and_what_it_affects() -> TestResult {
    for kind in PendingRecordKind::ALL {
        let html = html_of(&page(kind, "en").email(&RECORD, &LINKS))?;
        for shown in [
            "<strong>Card payments</strong> fail.",
            "<a href=\"https://wiki.example.com/pay\"",
            "The <em>payments-db</em> disk is full &lt;now&gt;",
            "Checkout API, web-1",
            "Checkout API is down",
            number_of(kind),
            "Identified",
            LINKS.acknowledge,
            LINKS.escalate,
        ] {
            assert!(html.contains(shown), "{kind:?} has no {shown}: {html}");
        }
        assert!(
            !html.contains("**Card") && !html.contains("&lt;strong"),
            "{html}"
        );

        let nothing_known = EmailRecord {
            root_cause: "",
            resources: Some(""),
            ..RECORD
        };
        let html = html_of(&page(kind, "en").email(&nothing_known, &LINKS))?;
        let none = format!("No root cause identified for this {}", kind.noun());
        assert!(html.contains(&none), "{html}");
        assert!(html.contains("No resources identified"), "{html}");
        // One that could not be read is no statement that there are none.
        let unread = EmailRecord {
            resources: None,
            ..RECORD
        };
        let html = html_of(&page(kind, "en").email(&unread, &LINKS))?;
        assert!(!html.contains("Resources Affected"), "{html}");
    }
    Ok(())
}

#[test]
fn an_emails_subject_says_what_it_is_about_or_that_it_comes_again() {
    let subjects = |of: fn(PendingRecordKind, &str) -> PageWords<'static>| {
        PendingRecordKind::ALL.map(|kind| of(kind, "en").email(&RECORD, &LINKS).subject)
    };
    assert_eq!(
        subjects(page),
        [
            "ACTION REQUIRED: Incident INC-42 created - Checkout API is down",
            "ACTION REQUIRED: Alert ALERT-7 created - Checkout API is down",
            "ACTION REQUIRED: Incident Episode #3 created - Checkout API is down",
            "ACTION REQUIRED: Alert Episode AE-5 created - Checkout API is down",
        ]
    );
    assert_eq!(
        subjects(again),
        [
            "ACTION REQUIRED: Incident INC-42 still not resolved - Checkout API is down",
            "ACTION REQUIRED: Alert ALERT-7 still not resolved - Checkout API is down",
            "ACTION REQUIRED: Incident Episode #3 still not resolved - Checkout API is down",
            "ACTION REQUIRED: Alert Episode AE-5 still not resolved - Checkout API is down",
        ]
    );
}

#[test]
fn an_inbox_shows_what_matters_beside_the_subject() {
    let record = EmailRecord {
        root_cause: "The *payments-db* disk is full",
        ..RECORD
    };
    let beside = |page: &PageWords<'_>| {
        let vars = page.email(&record, &LINKS).vars;
        vars.get("preheader").cloned().unwrap_or_default()
    };
    assert_eq!(
        beside(&page(PendingRecordKind::Incident, "en")),
        "High · Identified · Checkout API, web-1 · The payments-db disk is full"
    );
    assert_eq!(
        beside(&again(PendingRecordKind::Alert, "en")),
        "This alert in the project Acme Prod is still not resolved 1 hour 30 minutes after it was acknowledged. · High · Identified · Checkout API, web-1 · The payments…"
    );
}

/// An email that says why it comes says it in its first line.
#[test]
fn an_email_says_who_asked_for_the_page_and_why_it_comes_to_you() -> TestResult {
    let mut asked = started_a_policy();
    asked.message = "Please look\nat <the checkout>".to_string();
    let by_policy = PageWords {
        asked_for: Some(&asked),
        ..page(PendingRecordKind::AlertEpisode, "en")
    };
    let email = by_policy.email(&RECORD, &LINKS);
    assert_eq!(
        email.subject,
        "ACTION REQUIRED: Alice Kim started Database escalation for Alert Episode AE-5 - Checkout API is down"
    );
    let html = html_of(&email)?;
    for shown in [
        "Alice Kim started Database escalation for Alert Episode AE-5 in the project Acme Prod. You&#x27;re getting this because you&#x27;re a member of SRE, on level 2 of Database escalation.",
        "Alice Kim wrote: “Please look at &lt;the checkout&gt;”",
        "Acknowledge Alert Episode",
    ] {
        assert!(html.contains(shown), "no {shown}: {html}");
    }
    assert!(!html.contains("has been created in the project"), "{html}");

    let html = html_of(&again(PendingRecordKind::Alert, "en").email(&RECORD, &LINKS))?;
    assert!(
        html.contains("This alert in the project Acme Prod is still not resolved 1 hour 30 minutes after it was acknowledged."),
        "{html}"
    );
    assert!(!html.contains("has been created in the project"), "{html}");
    Ok(())
}

#[test]
fn an_observer_is_told_that_others_respond_and_what_the_button_does() -> TestResult {
    for kind in PendingRecordKind::ALL {
        let page = observer(kind);
        let noun = kind.noun();
        let email = page.email(&RECORD, &LINKS);
        assert_eq!(
            email.subject,
            format!("FYI (observer): {} - Checkout API is down", page.record())
        );
        let html = html_of(&email)?;
        for shown in [
            format!("the people responding stay on this {noun}. Acknowledging this page only says you&#x27;ve seen it. It does not acknowledge the {noun}."),
            format!("to keep you informed about this {noun} while the people responding stay on it."),
            "I&#x27;ve seen it".to_string(),
        ] {
            assert!(html.contains(&shown), "no {shown}: {html}");
        }
        for not_theirs in ["ACTION REQUIRED", LINKS.escalate] {
            assert!(!html.contains(not_theirs), "{not_theirs}: {html}");
        }
        let push = page.push();
        assert_eq!(
            push.title,
            format!("FYI: {}: Checkout API is down", page.record())
        );
        assert_eq!(
            push.body,
            format!("Severity: High\nYou're paged as an observer, in Acme Prod: the people responding stay on this {noun}. Tap to view.")
        );
        assert_eq!(
            text(&page, "High"),
            format!("OneUptime FYI (observer): High {noun} {} in Acme Prod: Checkout API is down. Mark seen: {LINK}", number_of(kind))
        );
    }
    Ok(())
}

/// Its template, its state and its buttons are in the person's language too, and an email in
/// English says no language.
#[test]
fn an_email_is_in_one_language() -> TestResult {
    let german = PageWords {
        severity: "Kritischer Vorfall",
        ..page(PendingRecordKind::Incident, "de")
    };
    let record = EmailRecord {
        root_cause: "",
        state: "Identifiziert",
        resources: Some(""),
        ..RECORD
    };
    let email = german.email(&record, &LINKS);
    assert_eq!(email.language.as_deref(), Some("de"));
    let html = html_of(&email)?;
    for shown in [
        "Vorfall INC-42: Checkout API is down",
        "Vorfall bestätigen",
        "Keine Ressourcen ermittelt",
        "Für diesen Vorfall wurde keine Grundursache ermittelt",
        "Identifiziert",
    ] {
        assert!(html.contains(shown), "no {shown}: {html}");
    }
    assert!(!html.contains("ACTION REQUIRED"), "{html}");
    let english = page(PendingRecordKind::Incident, "en").email(&RECORD, &LINKS);
    assert_eq!(english.language, None);
    Ok(())
}

/// The recorded texts have what calls said for a project's Call Message.
#[test]
fn a_call_says_a_projects_own_message() -> TestResult {
    let recorded: Map<String, Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/node_page_words.json"))?;
    let messages = recorded.get("callMessages").and_then(Value::as_array);
    let messages = messages.ok_or("no messages")?;
    assert_eq!(messages.len(), 23);
    for message in messages {
        let of = |name: &str, otherwise: &'static str| {
            let value = message.get(name).and_then(Value::as_str);
            value.unwrap_or(otherwise).to_string()
        };
        let (template, title) = (of("template", ""), of("title", "Checkout API is down"));
        let resources = of("resourcesAffected", "Checkout API, payments-db");
        let description = of("description", "Error rate is above 5% in eu-west-1. See https://runbooks.example.com/checkout?x=1 (or www.example.com) for more.");
        let own = CallMessage {
            template: &template,
            severity: "Critical Incident",
            state: "Created",
            resources: &resources,
            description: &description,
        };
        let incident = PageWords {
            title: &title,
            ..page(PendingRecordKind::Incident, "en")
        };
        let call = incident.call(&own);
        let details = call.sentences.last().ok_or("a call without words")?;
        // Ours ends as a sentence, and is the title where the message says nothing.
        let said = of("said", "?");
        let expected = if said.is_empty() { &title } else { &said };
        let ours = details.text.trim_end_matches('.');
        assert_eq!(ours, expected.trim_end_matches('.'), "{template}");
        assert!(
            details.is_after_question && details.is_repeated,
            "{template}"
        );
        let names_the_number = !said.is_empty() && said.contains("INC-42");
        assert_eq!(details.record_number.is_some(), names_the_number, "{said}");
    }
    let template = "{{ severity }} on {{resourcesAffected}}. {{title}";
    assert!(names_value(template, "severity") && names_value(template, "resourcesAffected"));
    assert!(!names_value(template, "title") && !names_value(template, "description"));
    Ok(())
}

/// 3 resolves what the page is about, on a call of OneUptime's own gateway. An observer is asked
/// what every call asks them.
#[test]
fn a_call_that_takes_3_says_so_in_its_language() {
    let of = |language, is_observer| {
        let page = PageWords {
            translator: ServerTranslator::plain(Some(language)),
            is_observer,
            ..page(PendingRecordKind::Incident, language)
        };
        let usual = page.call(&CallMessage::default());
        (usual.question.clone(), page.with_resolve_key(usual))
    };
    let (_, english) = of("en", false);
    assert_eq!(
        english.question,
        "Press 1 to acknowledge, 2 to escalate, or 3 to resolve."
    );
    let done = english.resolved.unwrap_or_default();
    assert_eq!(done, "It is resolved. Good bye.");
    for language in CALLED_IN {
        let (_, call) = of(language, false);
        for key in ["1", "2", "3"] {
            assert!(call.question.contains(key), "{language}: {}", call.question);
        }
        assert_ne!(call.question, english.question, "{language}");
        assert!(
            call.resolved.is_some_and(|words| words != done),
            "{language}"
        );
        let (usual, observer) = of(language, true);
        assert_eq!((observer.question, observer.resolved), (usual, None));
    }
}

#[test]
fn a_call_is_in_one_language_and_says_which_key_does_what() {
    let mut english = Vec::new();
    for language in iter::once("en").chain(CALLED_IN) {
        let mut said = Vec::new();
        for kind in PendingRecordKind::ALL {
            for name in [
                "first",
                "again",
                "againNoMinutes",
                "paged",
                "pagedTeam",
                "pagedSchedule",
                "policyDirect",
                "observer",
                "observerPaged",
                "observerPagedYou",
                "observerPagedSchedule",
            ] {
                let recorded = Recorded::of(name);
                let words = recorded.as_ref().map(|recorded| {
                    recorded.words(kind, ServerTranslator::plain(Some(language)), "P1")
                });
                let Some(call) = words.map(|page| page.call(&CallMessage::default())) else {
                    continue;
                };
                let is_answered_by_2 = call.question.contains('2');
                assert!(call.question.contains('1'), "{language}: {}", call.question);
                assert_eq!(
                    is_answered_by_2,
                    !name.starts_with("observer"),
                    "{language}"
                );
                // The title is the project's own words.
                let of_ours = call.sentences.iter().filter(|said| !said.is_after_question);
                said.extend(of_ours.map(|said| said.text.clone()));
                said.extend([call.question, call.no_key, call.wrong_key, call.answered]);
            }
        }
        if language == "en" {
            english = said;
            continue;
        }
        for sentence in &said {
            assert!(!english.contains(sentence), "{language}: {sentence}");
        }
    }
}

/// A page about a record that is not new says what is so and since when it is open, on every
/// channel and in every language, without calling it new or created (#20883).
#[test]
fn a_page_about_a_record_that_is_not_new_says_what_is_so_and_since_when() -> TestResult {
    let Some(at) = Utc.with_ymd_and_hms(2026, 12, 27, 14, 5, 0).single() else {
        return Ok(());
    };
    let same_day = at + chrono::Duration::hours(2);
    let next_day = at + chrono::Duration::days(1);
    let open = |news, paged_at| OpenSince {
        at,
        news,
        timezone: Some("UTC".to_string()),
        clock_format: Some("12h".to_string()),
        paged_at,
    };

    // A brand-new record keeps its exact words and adds no Open Since row.
    let created = open(Some(News::Created), same_day);
    let fresh = PageWords {
        open_since: Some(&created),
        ..page(PendingRecordKind::Incident, "en")
    };
    let baseline = page(PendingRecordKind::Incident, "en");
    assert_eq!(fresh.push(), baseline.push());
    assert_eq!(fresh.email_subject(), baseline.email_subject());
    assert_eq!(fresh.chat_headline(), baseline.chat_headline());
    assert_eq!(fresh.chat_notification(), baseline.chat_notification());
    assert_eq!(fresh.custom_channel(), baseline.custom_channel());
    assert_eq!(
        fresh.call(&CallMessage::default()),
        baseline.call(&CallMessage::default())
    );
    let fresh_email = fresh.email(&RECORD, &LINKS);
    assert!(!fresh_email.vars.contains_key("openSince"));
    assert!(!fresh_email.vars.contains_key("openSinceInfo"));

    // Raised to Critical: every channel says so and since when, never "New" or "created".
    let raised = open(Some(News::Severity), same_day);
    let incident = PageWords {
        severity: "Critical",
        open_since: Some(&raised),
        ..page(PendingRecordKind::Incident, "en")
    };
    assert_eq!(
        incident.push(),
        PushWords {
            title: "Incident INC-42 now has severity Critical: Checkout API is down".to_string(),
            body: "Severity: Critical\nOpen since Dec 27, 2026, 2:05 PM UTC. Checkout API is down, in Acme Prod. Click to view details.".to_string(),
        }
    );
    assert_eq!(
        incident.email_subject(),
        "ACTION REQUIRED: Incident INC-42 now has severity Critical - Checkout API is down"
    );
    let email = incident.email(&RECORD, &LINKS);
    assert_eq!(
        email.vars.get("openSince").and_then(Value::as_str),
        Some("Dec 27, 2026, 2:05 PM UTC")
    );
    assert_eq!(
        email.vars.get("openSinceInfo").and_then(Value::as_str),
        Some("Incident INC-42 now has severity Critical. Open since Dec 27, 2026, 2:05 PM UTC.")
    );
    let html = render_email(&email, &EmailRenderSettings::default(), true)?.body;
    assert!(html.contains("Open Since"), "{html}");
    assert!(html.contains("Dec 27, 2026, 2:05 PM UTC"), "{html}");
    assert!(!html.contains("has been created"), "{html}");
    assert_eq!(
        incident.chat_headline(),
        "Incident INC-42 now has severity Critical"
    );
    assert_eq!(
        incident.chat_notification(),
        "🚨 Incident INC-42 now has severity Critical: Checkout API is down"
    );
    let chat = incident.chat_markdown(&LINKS);
    assert!(
        chat.contains("🕒 Open since Dec 27, 2026, 2:05 PM UTC"),
        "{chat}"
    );
    assert!(!chat.contains("New incident"), "{chat}");
    let call = incident.call(&CallMessage::default());
    let spoken: Vec<&str> = call
        .sentences
        .iter()
        .map(|sentence| sentence.text.as_str())
        .collect();
    assert_eq!(
        spoken,
        [
            "This is a call from Acme Prod.",
            "Incident INC-42 now has severity Critical.",
            "Open since 2:05 PM UTC.",
            "Checkout API is down.",
        ]
    );
    // On another day, the call includes the date in the spoken time.
    let next_day_open = open(None, next_day);
    let held = PageWords {
        severity: "Critical",
        open_since: Some(&next_day_open),
        ..page(PendingRecordKind::Incident, "en")
    };
    let held_call = held.call(&CallMessage::default());
    let held_spoken: Vec<&str> = held_call
        .sentences
        .iter()
        .map(|sentence| sentence.text.as_str())
        .collect();
    assert_eq!(
        held_spoken,
        [
            "This is a call from Acme Prod.",
            "Critical incident INC-42 is still not resolved.",
            "Open since Dec 27, 2026, 2:05 PM UTC.",
            "Checkout API is down.",
        ]
    );
    assert_eq!(
        held.email_subject(),
        "ACTION REQUIRED: Incident INC-42 still not resolved - Checkout API is down"
    );
    // Reopened episode.
    let reopened = open(Some(News::Reopened), same_day);
    let episode = PageWords {
        open_since: Some(&reopened),
        ..page(PendingRecordKind::IncidentEpisode, "en")
    };
    assert_eq!(
        episode.email_subject(),
        "ACTION REQUIRED: Incident Episode #3 was reopened - Checkout API is down"
    );
    assert_eq!(
        episode.chat_notification(),
        "🚨 Incident Episode #3 was reopened (High): Checkout API is down"
    );
    // SMS keeps its compact form without adding parts.
    assert_eq!(
        text_message(&incident, LINK),
        text_message(
            &PageWords {
                severity: "Critical",
                ..baseline
            },
            LINK
        )
    );
    // Every supported language translates the non-new page sentences (none falls back to English).
    for &language in SUPPORTED_LOCALES {
        if language == "en" {
            continue;
        }
        let raised_words = PageWords {
            severity: "Critical",
            open_since: Some(&raised),
            ..page(PendingRecordKind::Incident, language)
        };
        assert_ne!(
            raised_words.email_subject(),
            incident.email_subject(),
            "{language}"
        );
        assert!(
            !raised_words.push().body.contains("Open since "),
            "{language}: {}",
            raised_words.push().body
        );
        let reopened_words = PageWords {
            open_since: Some(&reopened),
            ..page(PendingRecordKind::AlertEpisode, language)
        };
        assert!(
            !reopened_words.chat_headline().contains("was reopened"),
            "{language}: {}",
            reopened_words.chat_headline()
        );
    }
    Ok(())
}

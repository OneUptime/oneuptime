//! What a domain controller writes to its Security log, as Windows writes it and as each shipper
//! sends it (#14351): which of it becomes a security event, what that says, and that the scan asks
//! the database for it. `windows_security_log.json` holds the events, their fields in Windows' own
//! order; `stays` names where one that nobody has to hear of ends: at the host's `query`, or at
//! the `filter` behind it. The reader leaves those out as well, as a host may send all it has.

use ou_security::log_parsers::windows::windows_prefilter_groups;
use ou_security::log_parsers::windows_record::get_string_insert_names;
use ou_security::log_parsers::{matches_security_log_prefilter, parse_security_log_line};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{json, Map, Value};

use super::common::log_line;

const EVENTS: &str = include_str!("../fixtures/log_parsers/windows_security_log.json");
const PROVIDER: &str = "Microsoft-Windows-Security-Auditing";
const HOST: &str = "DC01.corp.example.com";
const REFUSED: &str = "0x8010000000000000";

fn events() -> Vec<Value> {
    let events: Vec<Value> = serde_json::from_str(EVENTS).unwrap_or_default();
    assert!(events.len() > 40, "{}", events.len());
    events
}

fn text<'a>(event: &'a Value, key: &str) -> &'a str {
    event[key].as_str().unwrap_or_default()
}

/// The event's fields, in Windows' order.
fn fields(event: &Value) -> Vec<(&str, &str)> {
    let fields = event["fields"].as_array().map_or(&[][..], Vec::as_slice);
    fields
        .iter()
        .map(|field| {
            (
                field[0].as_str().unwrap_or_default(),
                field[1].as_str().unwrap_or_default(),
            )
        })
        .collect()
}

/// A value as OTLP's JSON writes it.
fn any_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => json!({ "kvlistValue": { "values": map
            .iter()
            .map(|(key, value)| json!({ "key": key, "value": any_value(value) }))
            .collect::<Vec<_>>() } }),
        Value::Array(list) => {
            json!({ "arrayValue": { "values": list.iter().map(any_value).collect::<Vec<_>>() } })
        }
        Value::String(text) => json!({ "stringValue": text }),
        other => json!({ "intValue": other.to_string() }),
    }
}

/// The event as XML, as Windows renders it.
fn xml(event: &Value, keywords: &str) -> String {
    let data: String = fields(event)
        .iter()
        .map(|(name, value)| {
            let value = value.replace('&', "&amp;").replace('<', "&lt;");
            format!("<Data Name='{name}'>{value}</Data>")
        })
        .collect();
    format!(
        "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System>\
         <Provider Name='{PROVIDER}' Guid='{{54849625-5478-4994-a5ba-3e3b0328c30d}}'/>\
         <EventID>{}</EventID><Version>0</Version><Level>0</Level><Task>14080</Task>\
         <Opcode>0</Opcode><Keywords>{keywords}</Keywords>\
         <TimeCreated SystemTime='2026-12-27T10:00:00.1234567Z'/>\
         <EventRecordID>81542</EventRecordID><Correlation/><Channel>Security</Channel>\
         <Computer>{HOST}</Computer><Security/></System><EventData>{data}</EventData></Event>",
        event["id"]
    )
}

/// The event as each shipper sends it.
fn as_sent(event: &Value) -> Vec<(&'static str, String)> {
    let id = &event["id"];
    let refused = text(event, "keywords") == REFUSED;
    let keywords = if refused {
        REFUSED
    } else {
        "0x8020000000000000"
    };
    let words = if refused {
        "Audit Failure"
    } else {
        "Audit Success"
    };
    let named: Map<String, Value> = fields(event)
        .iter()
        .map(|(name, value)| ((*name).to_owned(), json!(value)))
        .collect();
    let collector = json!({
        "event_id": { "id": id, "qualifiers": 0 },
        "provider": { "name": PROVIDER, "guid": "{54849625-5478-4994-a5ba-3e3b0328c30d}" },
        "system_time": "2026-12-27T10:00:00.1234567Z",
        "computer": HOST,
        "channel": "Security",
        "record_id": 81542,
        "level": "Information",
        "keywords": [words],
        "message": "",
        "event_data": named,
    });
    let mut nxlog = named.clone();
    nxlog.extend(
        json!({
            "EventTime": "2026-12-27 10:00:00",
            "Hostname": HOST,
            "Keywords": if refused { "9227875636482146304" } else { "9232379236109516800" },
            "Severity": "INFO",
            "EventID": id,
            "SourceName": PROVIDER,
            "RecordNumber": 81542,
            "Channel": "Security",
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
    );
    let winlogbeat = json!({
        "@timestamp": "2026-12-27T10:00:00.123Z",
        "event": { "code": id.to_string(), "provider": PROVIDER },
        "winlog": {
            "channel": "Security",
            "computer_name": HOST,
            "event_id": id.to_string(),
            "provider_name": PROVIDER,
            "record_id": "81542",
            "keywords": [words],
            "event_data": named,
        },
    });
    let fluent_bit = json!({
        "ProviderName": PROVIDER,
        "EventID": id,
        "Level": 0,
        "Keywords": keywords,
        "TimeCreated": "2026-12-27 10:00:00 +0000",
        "EventRecordID": 81542,
        "Channel": "Security",
        "Computer": HOST,
        "Message": "",
        "StringInserts": fields(event).iter().map(|(_, value)| *value).collect::<Vec<_>>(),
    });
    vec![
        ("the collector", any_value(&collector).to_string()),
        ("the collector, as JSON", collector.to_string()),
        ("NXLog", Value::Object(nxlog).to_string()),
        ("Winlogbeat", winlogbeat.to_string()),
        ("Fluent Bit", fluent_bit.to_string()),
        ("XML", xml(event, keywords)),
    ]
}

/// What is read of the event, as each shipper sends it.
fn read(event: &Value) -> Vec<(&'static str, Option<NormalizedEvent>)> {
    as_sent(event)
        .into_iter()
        .map(|(shipper, body)| {
            let mut events = parse_security_log_line(&log_line(&body));
            assert!(events.len() < 2, "{}, {shipper}", text(event, "name"));
            let read = events.pop();
            if read.is_some() {
                assert!(
                    matches_security_log_prefilter(&body),
                    "not asked for: {}, {shipper}",
                    text(event, "name")
                );
            }
            (shipper, read)
        })
        .collect()
}

fn named<'a>(events: &'a [Value], name: &str) -> Option<&'a Value> {
    events.iter().find(|event| text(event, "name") == name)
}

#[test]
fn of_the_security_log_what_somebody_has_to_hear_of_is_read_from_every_shipper() {
    for event in events() {
        for (shipper, read) in read(&event) {
            let says = read.as_ref().map(|event| event.message.as_str());
            let expected = event["says"].as_str();
            assert_eq!(says, expected, "{}, {shipper}", text(&event, "name"));
            assert!(expected.is_some() != event["stays"].is_string());
        }
    }
}

/// Class, activity, status, severity, account, account it is about, thing it is about, technique.
const READ_AS: [(&str, [&str; 8]); 18] = [
    (
        "a person copies the password hashes",
        [
            "Entity Management",
            "Read",
            "Success",
            "High",
            "jsmith",
            "",
            "%{0f1e2d3c-4b5a-4a9b-8879-6a5b4c3d2e1f}",
            "T1003.006",
        ],
    ),
    (
        "a person is refused the password hashes",
        [
            "Entity Management",
            "Read",
            "Failure",
            "High",
            "jsmith",
            "",
            "%{0f1e2d3c-4b5a-4a9b-8879-6a5b4c3d2e1f}",
            "T1003.006",
        ],
    ),
    (
        "a ticket in RC4 for a service account",
        [
            "Authorize Session",
            "Service Ticket",
            "Success",
            "Low",
            "jsmith",
            "svc-sql",
            "",
            "",
        ],
    ),
    (
        "a person edits a group policy",
        [
            "Entity Management",
            "Update",
            "Success",
            "Medium",
            "jsmith",
            "",
            "CN={31B2F340-016D-11D2-945F-00C04FB984F9},CN=Policies,CN=System,DC=corp,DC=example,DC=com",
            "T1484.001",
        ],
    ),
    (
        "a person makes a group policy",
        [
            "Entity Management",
            "Create",
            "Success",
            "Medium",
            "jsmith",
            "",
            "CN={A1B2C3D4-E5F6-4711-8899-AABBCCDDEEFF},CN=Policies,CN=System,DC=corp,DC=example,DC=com",
            "T1484.001",
        ],
    ),
    (
        "a person deletes a group policy",
        [
            "Entity Management",
            "Delete",
            "Success",
            "Medium",
            "jsmith",
            "",
            "CN={A1B2C3D4-E5F6-4711-8899-AABBCCDDEEFF},CN=Policies,CN=System,DC=corp,DC=example,DC=com",
            "T1484.001",
        ],
    ),
    (
        "a person links a group policy to a unit",
        [
            "Entity Management",
            "Update",
            "Success",
            "Medium",
            "jsmith",
            "",
            "OU=Servers,DC=corp,DC=example,DC=com",
            "T1484.001",
        ],
    ),
    (
        "a domain controller edits a group policy",
        [
            "Entity Management",
            "Update",
            "Success",
            "Medium",
            "",
            "",
            "CN={A1B2C3D4-E5F6-4711-8899-AABBCCDDEEFF},CN=Policies,CN=System,DC=corp,DC=example,DC=com",
            "T1484.001",
        ],
    ),
    (
        "a person changes the password policy",
        [
            "Entity Management",
            "Update",
            "Success",
            "Medium",
            "jsmith",
            "",
            "CORP",
            "T1484",
        ],
    ),
    (
        "a domain controller applies the lockout policy",
        [
            "Entity Management",
            "Update",
            "Success",
            "Medium",
            "",
            "",
            "CORP",
            "T1484",
        ],
    ),
    (
        "a person adds a trust",
        [
            "Entity Management",
            "Create",
            "Success",
            "Medium",
            "jsmith",
            "",
            "partner.example.net",
            "T1484.002",
        ],
    ),
    (
        "a person removes a trust",
        [
            "Entity Management",
            "Delete",
            "Success",
            "Medium",
            "jsmith",
            "",
            "partner.example.net",
            "T1484.002",
        ],
    ),
    (
        "a person changes a trust",
        [
            "Entity Management",
            "Update",
            "Success",
            "Medium",
            "jsmith",
            "",
            "S-1-5-21-4444444444-5555555555-6666666666",
            "T1484.002",
        ],
    ),
    (
        "the system renews the password of a trust",
        [
            "Entity Management",
            "Update",
            "Success",
            "Medium",
            "",
            "",
            "S-1-5-21-4444444444-5555555555-6666666666",
            "T1484.002",
        ],
    ),
    (
        "a person turns auditing off",
        [
            "Event Log Activity",
            "Update",
            "Success",
            "Medium",
            "jsmith",
            "",
            "{0cce9223-69ae-11d9-bed3-505054503030}",
            "T1685",
        ],
    ),
    (
        "a group policy sets what is audited",
        [
            "Event Log Activity",
            "Update",
            "Success",
            "Medium",
            "",
            "",
            "{0cce9223-69ae-11d9-bed3-505054503030}",
            "T1685",
        ],
    ),
    (
        "a person is refused the reset of a password",
        [
            "Account Change",
            "Password Reset",
            "Failure",
            "Low",
            "jsmith",
            "alice",
            "",
            "",
        ],
    ),
    (
        "a person signs out",
        [
            "Authentication",
            "Logoff",
            "Success",
            "Informational",
            "jsmith",
            "",
            "",
            "",
        ],
    ),
];

#[test]
fn each_says_who_did_what_to_what_and_keeps_windows_own_fields() {
    let events = events();
    for (name, expected) in READ_AS {
        let event = named(&events, name);
        assert!(event.is_some(), "{name}");
        for (shipper, read) in event.map(read).unwrap_or_default() {
            assert!(read.is_some(), "{name}, {shipper}");
            let Some(read) = read else { continue };
            assert_eq!(
                [
                    read.class_name.as_str(),
                    read.activity_name.as_str(),
                    read.status_name.as_str(),
                    read.severity_name.as_str(),
                    read.principal_user.as_str(),
                    read.target_user.as_str(),
                    read.target_resource.as_str(),
                    read.mitre_techniques.first().map_or("", String::as_str),
                ],
                expected,
                "{name}, {shipper}"
            );
            // What a rule of the project's own asks by.
            for (field, value) in event.map(fields).unwrap_or_default() {
                let kept = read.attributes.get(field).and_then(Value::as_str);
                if !value.trim().is_empty() {
                    assert_eq!(kept.map(str::trim), Some(value.trim()), "{name}, {field}");
                }
            }
        }
    }
}

/// A copy or a ticket has the controller it was asked of as its target, a change the one it was
/// made on as the host it came from; only a ticket and a sign-in have an address.
#[test]
fn each_says_on_which_machine() {
    let events = events();
    for (name, principal_host, target_host, principal_ip) in [
        ("a person copies the password hashes", "", HOST, ""),
        (
            "a ticket in RC4 for a service account",
            "",
            HOST,
            "10.0.5.20",
        ),
        ("a person edits a group policy", HOST, "", ""),
        ("a person changes the password policy", HOST, "", ""),
        ("a person adds a trust", HOST, "", ""),
        ("a person turns auditing off", HOST, "", ""),
        ("a person signs out", "", HOST, ""),
        ("a sign-in of logon type 10", "DC01", HOST, "10.0.5.20"),
    ] {
        for (shipper, read) in named(&events, name).map(read).unwrap_or_default() {
            let read = read.unwrap_or_default();
            assert_eq!(
                [
                    read.principal_host.as_str(),
                    read.target_host.as_str(),
                    read.principal_ip.as_str()
                ],
                [principal_host, target_host, principal_ip],
                "{name}, {shipper}"
            );
        }
    }
}

/// Those that a host with a filter of its own, or with none, sends all day. Two are told from
/// what somebody does by the name of an account alone, which the reader looks at.
#[test]
fn a_domain_controllers_everyday_events_are_not_asked_of_the_database() {
    for (name, is_asked) in [
        ("a domain controller copies the domain from another", false),
        ("Microsoft Entra Connect copies the password hashes", true),
        (
            "a person copies the domain without its password hashes",
            false,
        ),
        ("a ticket in RC4 for a computer", false),
        ("a ticket in RC4 for the ticket service itself", true),
        ("a ticket in AES for a service account", false),
        ("a person reads the domain", false),
        ("a person edits an account", false),
        ("a network session ends", false),
    ] {
        let events = events();
        let event = named(&events, name);
        assert!(event.is_some(), "{name}");
        for (shipper, body) in event.map(as_sent).unwrap_or_default() {
            assert_eq!(
                matches_security_log_prefilter(&body),
                is_asked,
                "{name}, {shipper}"
            );
        }
    }
}

/// The names stand in a table for each event, as Fluent Bit sends the values alone.
#[test]
fn the_fields_of_an_event_that_is_read_are_known_by_their_place() {
    for event in events().iter().filter(|event| event["says"].is_string()) {
        let id = event["id"].as_u64().and_then(|id| u16::try_from(id).ok());
        let fields = fields(event);
        let names = get_string_insert_names(PROVIDER, id.unwrap_or_default(), fields.len());
        for (place, (name, _)) in fields.iter().enumerate() {
            assert_eq!(names.get(place), Some(name), "{} {place}", event["id"]);
        }
    }
}

#[test]
fn the_accounts_that_copy_the_domain_all_day_are_told_from_a_person_whatever_their_case() {
    let events = events();
    let copy = named(&events, "a person copies the password hashes");
    for (account, is_read) in [
        ("jsmith", true),
        ("Administrator", true),
        ("DC$01", true),
        ("DC02$", false),
        ("dc02$", false),
        ("MSOL_0a1b2c3d4e5f", false),
        ("msol_0a1b2c3d4e5f", false),
        ("backup-MSOL_1", true),
        // Windows says that it does not know who: somebody all the same.
        ("-", true),
    ] {
        let mut copy = copy.cloned().unwrap_or_default();
        copy["fields"][1][1] = json!(account);
        for (shipper, read) in read(&copy) {
            assert_eq!(read.is_some(), is_read, "{account}, {shipper}");
        }
    }
}

#[test]
fn a_ticket_is_read_in_rc4_for_an_account_that_a_person_may_have_given_its_password() {
    let events = events();
    let ticket = named(&events, "a ticket in RC4 for a service account");
    for (service, cipher, is_read) in [
        ("svc-sql", "0x17", true),
        ("svc-sql", "0x12", false),
        ("svc-sql", "0x11", false),
        ("svc-sql", "0xFFFFFFFF", false),
        ("FS01$", "0x17", false),
        ("krbtgt", "0x17", false),
        ("KRBTGT", "0x17", false),
        ("krbtgt_24601", "0x17", false),
        ("krbtgt/PARTNER.EXAMPLE.NET", "0x17", false),
        ("svc-krbtgt", "0x17", true),
    ] {
        let mut ticket = ticket.cloned().unwrap_or_default();
        ticket["fields"][2][1] = json!(service);
        ticket["fields"][5][1] = json!(cipher);
        for (shipper, read) in read(&ticket) {
            assert_eq!(read.is_some(), is_read, "{service} {cipher}, {shipper}");
        }
    }
    // Who asked, without the realm; and an account that has none.
    for (asked_by, user) in [
        ("jsmith@CORP.EXAMPLE.COM", "jsmith"),
        ("j@smith@CORP.EXAMPLE.COM", "j@smith"),
        ("jsmith", "jsmith"),
        ("FS01$@CORP.EXAMPLE.COM", "FS01$"),
    ] {
        let mut ticket = ticket.cloned().unwrap_or_default();
        ticket["fields"][0][1] = json!(asked_by);
        for (shipper, read) in read(&ticket) {
            let user_read = read.map(|event| event.principal_user);
            assert_eq!(user_read.as_deref(), Some(user), "{asked_by}, {shipper}");
        }
    }
}

/// Windows says in the keywords whether it refused what the event is about.
#[test]
fn what_windows_refused_is_a_failure_however_the_keywords_are_written() {
    let events = events();
    let reset = named(&events, "a person is refused the reset of a password");
    for (keywords, status) in [
        (json!("Audit Failure"), "Failure"),
        (json!("0x8010000000000000"), "Failure"),
        (json!("-9218868437227405312"), "Failure"),
        (json!(-9_218_868_437_227_405_312_i64), "Failure"),
        (json!("9227875636482146304"), "Failure"),
        (json!("Audit Success"), "Success"),
        (json!("0x8020000000000000"), "Success"),
        (json!(-9_214_364_837_600_034_816_i64), "Success"),
        (json!("9232379236109516800"), "Success"),
        (json!(null), "Success"),
        (json!("-"), "Success"),
    ] {
        let mut body = json!({
            "EventID": 4724,
            "SourceName": PROVIDER,
            "Hostname": HOST,
            "Keywords": keywords,
        });
        for (name, value) in reset.map(fields).unwrap_or_default() {
            body[name] = json!(value);
        }
        let read = parse_security_log_line(&log_line(&body.to_string()));
        assert_eq!(read.len(), 1, "{keywords}");
        for event in read {
            let refused = event.message.starts_with("Refused: Account CORP\\alice");
            assert_eq!(event.status_name, status, "{keywords}");
            assert_eq!(
                refused,
                status == "Failure",
                "{keywords}: {}",
                event.message
            );
        }
    }
}

/// Each provider's words, and what the readers of the domain's events add to them.
#[test]
fn the_scan_asks_for_the_security_log_in_four_groups() {
    let of_the_log: Vec<_> = windows_prefilter_groups()
        .into_iter()
        .filter(|group| group.requires == "microsoft-windows-security-auditing")
        .collect();
    assert_eq!(of_the_log.len(), 4);
    let lowered = |words: &Vec<String>| words.iter().all(|word| *word == word.to_lowercase());
    for group in &of_the_log {
        for words in [&group.requires_any_of, &group.any_of, &group.none_of] {
            assert!(
                lowered(words),
                "the database compares in small letters: {words:?}"
            );
        }
    }
}

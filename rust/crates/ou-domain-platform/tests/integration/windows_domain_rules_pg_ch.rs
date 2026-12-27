//! The rules of the library over Windows' event logs, those about a domain above all (#14351): each
//! finds what it is about in what a domain controller writes and nothing in the controller's
//! everyday events, and what is found opens an alert, from the log line on. A domain's events are
//! the ones the reader's own test reads.

use crate::common::library_rules::add_library_rule;
use crate::detection_rules_pg_ch::{hooked_service, seed_project};
use crate::security_log_scan_pg_ch::{add_source, events_of, log_row, store};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::testing::fresh_pool;
use ou_domain_platform::detection_rule_evaluator::evaluate_due_detection_rules;
use ou_domain_platform::security_event_rows::{build_security_event_row, TelemetryServiceMetadata};
use ou_domain_platform::security_log_scan::scan_logs_for_security_events;
use ou_domain_platform::security_rule_library::all_library_rules;
use ou_security::log_parsers::{parse_security_log_line, SecurityLogLine};
use ou_security::sigma::rule_set::parse_definition;
use ou_security::sigma::screen::{screen_row, ScreenVerdict};
use ou_security::sigma::{DetectionRuleDefinition, SigmaRule};
use ou_testkit::or_skip;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const EVENTS: &str =
    include_str!("../../../ou-security/tests/fixtures/log_parsers/windows_security_log.json");
const SECURITY: &str = "Microsoft-Windows-Security-Auditing";
const TICKETS: &str = "Crackable Kerberos tickets requested for many services";

/// An event as the collector sends it.
fn sent(provider: &str, id: &Value, fields: &BTreeMap<&str, &str>) -> Value {
    json!({
        "event_id": { "id": id, "qualifiers": 0 },
        "provider": { "name": provider },
        "computer": "DC01.corp.example.com",
        "level": "Information",
        "event_data": fields,
    })
}

/// One of the domain's events as the collector sends it.
fn sent_of_the_domain(event: &Value) -> Value {
    let fields = event["fields"].as_array().into_iter().flatten();
    let fields = fields
        .filter_map(|field| Some((field[0].as_str()?, field[1].as_str()?)))
        .collect();
    sent(SECURITY, &event["id"], &fields)
}

fn named(events: &[Value], name: &str) -> TestResult<Value> {
    let event = events.iter().find(|event| event["name"] == name);
    Ok(event.ok_or("no such event")?.clone())
}

/// The rules of the library that are one rule, and not several of which each is one step.
fn single_rules() -> TestResult<Vec<SigmaRule>> {
    let mut rules = Vec::new();
    for entry in all_library_rules() {
        if let DetectionRuleDefinition::Single { rule, .. } =
            parse_definition(&entry.sigma_rule_yaml, None)?
        {
            rules.push(rule);
        }
    }
    Ok(rules)
}

/// The titles of the rules that find what is read of a log line. Each names the attack that the
/// event names.
fn rules_that_find<'a>(rules: &'a [SigmaRule], body: &Value) -> Vec<&'a str> {
    let service = TelemetryServiceMetadata {
        service_id: Uuid::nil(),
        entity_type: "OpenTelemetry",
        retention_days: 15,
    };
    let line = SecurityLogLine {
        body: body.to_string(),
        time: Utc::now(),
        ..SecurityLogLine::default()
    };
    let mut found = Vec::new();
    for event in parse_security_log_line(&line) {
        let row = build_security_event_row(&event, Uuid::nil(), &service, event.time);
        for rule in rules {
            if screen_row(rule, &row) == ScreenVerdict::Yes {
                for technique in &event.mitre_techniques {
                    assert!(rule.mitre_techniques.contains(technique), "{}", rule.title);
                }
                found.push(rule.title.as_str());
            }
        }
    }
    found
}

#[test]
fn each_rule_finds_the_events_of_a_domain_it_is_about_and_no_everyday_one() -> TestResult {
    let events: Vec<Value> = serde_json::from_str(EVENTS)?;
    let rules = single_rules()?;
    for event in &events {
        // One that stays on the host is no security event either where a host sends all it has.
        let expected = event["rules"].as_array().cloned().unwrap_or_default();
        let found = rules_that_find(&rules, &sent_of_the_domain(event));
        assert_eq!(json!(found), json!(expected), "{}", event["name"]);
    }
    Ok(())
}

/// A provider's event, its fields, and the titles of the rules that find it.
type Case = (
    &'static str,
    u16,
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
);

/// What each of the library's other rules over Windows' events finds, and its neighbour.
#[test]
fn a_windows_event_is_found_by_the_rule_that_is_about_it_and_its_neighbour_by_none() -> TestResult {
    const EVENT_LOG: &str = "Microsoft-Windows-Eventlog";
    const SERVICES: &str = "Service Control Manager";
    const SYSMON: &str = "Microsoft-Windows-Sysmon";
    const DEFENDER: &str = "Microsoft-Windows-Windows Defender";
    const LSASS: (&str, &str) = ("TargetImage", r"C:\Windows\system32\lsass.exe");
    let rules = single_rules()?;
    let cases: [Case; 20] = [
        (EVENT_LOG, 1102, &[], &["Windows event log cleared"]),
        (EVENT_LOG, 104, &[], &["Windows event log cleared"]),
        (
            SERVICES,
            7045,
            &[
                ("ServiceName", "updater"),
                ("ImagePath", r"%COMSPEC% /c C:\Windows\Temp\setup.cmd"),
            ],
            &["Service installed that runs a command or a script"],
        ),
        (
            SECURITY,
            4697,
            &[
                ("ServiceName", "svc"),
                (
                    "ServiceFileName",
                    r"C:\Users\alice\AppData\Local\Temp\svc.exe",
                ),
            ],
            &["Service installed that runs a command or a script"],
        ),
        (
            SERVICES,
            7045,
            &[
                ("ServiceName", "Backup Agent"),
                (
                    "ImagePath",
                    r#""C:\Program Files\Backup\agent.exe" -service"#,
                ),
            ],
            &[],
        ),
        (
            SYSMON,
            10,
            &[
                ("SourceImage", r"C:\Users\alice\procdump64.exe"),
                LSASS,
                ("GrantedAccess", "0x1fffff"),
            ],
            &["LSASS memory read by another process"],
        ),
        (
            SYSMON,
            10,
            &[
                ("SourceImage", r"C:\Windows\System32\svchost.exe"),
                LSASS,
                ("GrantedAccess", "0x1000"),
            ],
            &[],
        ),
        (
            DEFENDER,
            1116,
            &[("Threat Name", "Trojan:Win32/Wacatac.B!ml")],
            &["Microsoft Defender found malware"],
        ),
        (
            DEFENDER,
            1118,
            &[("Threat Name", "Trojan:Win32/Wacatac.B!ml")],
            &["Microsoft Defender found malware"],
        ),
        // It removed what it had found.
        (
            DEFENDER,
            1117,
            &[("Threat Name", "Trojan:Win32/Wacatac.B!ml")],
            &[],
        ),
        (
            DEFENDER,
            5001,
            &[],
            &["Microsoft Defender protection turned off"],
        ),
        (DEFENDER, 5007, &[("New Value", "x")], &[]),
        (
            SECURITY,
            4728,
            &[
                ("MemberName", "CN=Mallory,DC=corp,DC=example,DC=com"),
                ("TargetUserName", "Domain Admins"),
            ],
            &["Member added to a Windows administrators group"],
        ),
        (
            SECURITY,
            4728,
            &[
                ("MemberName", "CN=Bob,DC=corp,DC=example,DC=com"),
                ("TargetUserName", "Finance"),
            ],
            &[],
        ),
        (
            SECURITY,
            4740,
            &[("TargetUserName", "alice")],
            &["Windows account locked out"],
        ),
        (SECURITY, 4767, &[("TargetUserName", "alice")], &[]),
        (
            SECURITY,
            4624,
            &[
                ("TargetUserName", "alice"),
                ("LogonType", "10"),
                ("IpAddress", "198.51.100.23"),
            ],
            &["Remote Desktop sign-in from the internet"],
        ),
        // From the office, through a gateway that names no address, and at the keyboard.
        (
            SECURITY,
            4624,
            &[
                ("TargetUserName", "alice"),
                ("LogonType", "10"),
                ("IpAddress", "10.20.0.7"),
            ],
            &[],
        ),
        (
            SECURITY,
            4624,
            &[
                ("TargetUserName", "alice"),
                ("LogonType", "10"),
                ("IpAddress", "-"),
            ],
            &[],
        ),
        (
            SECURITY,
            4624,
            &[
                ("TargetUserName", "alice"),
                ("LogonType", "2"),
                ("IpAddress", "198.51.100.23"),
            ],
            &[],
        ),
    ];
    for (provider, id, fields, expected) in cases {
        let event = sent(provider, &json!(id), &fields.iter().copied().collect());
        assert_eq!(rules_that_find(&rules, &event), expected, "{event}");
    }
    Ok(())
}

/// What the guide on Active Directory shows for a service that may copy the directory: a rule that
/// leaves its account out, and no other.
#[test]
fn the_exception_that_the_guide_shows_leaves_out_one_account() -> TestResult {
    const GUIDE: &str = include_str!(
        "../../../../../packages/App/FeatureSet/Docs/Content/en/telemetry/active-directory.md"
    );
    const COPIED: &str = "Password hashes of a Windows domain requested";
    let shown = GUIDE
        .split_once("```yaml\n")
        .and_then(|(_, rest)| rest.split_once("```"))
        .ok_or("no example")?
        .0;
    let entry = all_library_rules()
        .iter()
        .find(|entry| entry.title == COPIED)
        .ok_or("no such rule")?;
    let (header, _) = entry
        .sigma_rule_yaml
        .split_once("detection:")
        .ok_or("no detection")?;
    let DetectionRuleDefinition::Single { rule, .. } =
        parse_definition(&format!("{header}{shown}"), None)?
    else {
        return Err("a rule of several steps".into());
    };
    let rules = [rule];
    let events: Vec<Value> = serde_json::from_str(EVENTS)?;
    let mut copy = sent_of_the_domain(&named(&events, "a person copies the password hashes")?);
    assert_eq!(rules_that_find(&rules, &copy), [COPIED]);
    copy["event_data"]["SubjectUserName"] = json!("svc-backup");
    assert!(rules_that_find(&rules, &copy).is_empty());
    Ok(())
}

/// What the Rule Library's own test held of every rule, before the server had the engine.
#[test]
fn every_rule_of_the_library_is_one_the_engine_reads() -> TestResult {
    assert!(all_library_rules().len() > 100);
    for entry in all_library_rules() {
        let definition = parse_definition(&entry.sigma_rule_yaml, None)
            .map_err(|reason| format!("{}: {reason}", entry.title))?;
        let header = definition.header();
        assert_eq!((&header.id, &header.title), (&entry.id, &entry.title));
        assert!(!header.mitre_tactics.is_empty(), "{}", entry.title);
        assert!(!header.mitre_techniques.is_empty(), "{}", entry.title);
        assert!((1..=1440).contains(&entry.evaluation_interval_in_minutes));
        assert!(entry.match_count_threshold >= 1);
        if let DetectionRuleDefinition::Correlation {
            unresolved_references,
            ..
        } = definition
        {
            assert!(unresolved_references.is_empty(), "{}", entry.title);
            assert_eq!(entry.group_by_field, None, "{}", entry.title);
        }
    }
    Ok(())
}

#[tokio::test]
async fn what_somebody_does_to_the_domain_opens_an_alert_that_names_them() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let tables = ["LogItemV3", "SecurityEventItemV1"];
    let (_chdb, ch) = or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = seed_project(&pool).await?.project_id;
    let events: Vec<Value> = serde_json::from_str(EVENTS)?;
    let now = Utc::now();
    add_source(&pool, project, now - Duration::minutes(10)).await?;
    let mut titles = Vec::new();
    for entry in all_library_rules() {
        if events.iter().any(|event| {
            event["rules"]
                .as_array()
                .is_some_and(|rules| rules.contains(&json!(entry.title)))
        }) {
            add_library_rule(&pool, project, entry, false).await?;
            titles.push(entry.title.as_str());
        }
    }
    assert_eq!(titles.len(), 6, "{titles:?}");
    // They have run before: each run judges what arrived since the last one.
    sqlx::query(r#"UPDATE "DetectionRule" SET "lastEvaluatedAt" = $1"#)
        .bind(now - Duration::minutes(10))
        .execute(&pool)
        .await?;

    // Each event once, and tickets in RC4: one person for five services, one for four, and a
    // service that asks for its one again and again, as it does every day.
    let mut written = events.clone();
    let ticket = named(&events, "a ticket in RC4 for a service account")?;
    let ask = |user: &str, service: &str| {
        let mut ticket = ticket.clone();
        ticket["fields"][0][1] = json!(format!("{user}@CORP.EXAMPLE.COM"));
        ticket["fields"][2][1] = json!(service);
        ticket
    };
    for service in ["svc-sql", "svc-web", "svc-mail", "svc-backup", "svc-print"] {
        written.push(ask("mallory", service));
        if service != "svc-print" {
            written.push(ask("alice", service));
        }
    }
    written.extend((0..40).map(|_| ask("svc-report", "svc-sql")));
    let arrived = now - Duration::minutes(4);
    let rows: Vec<Value> = written
        .iter()
        .enumerate()
        .map(|(record, event)| {
            let mut body = sent_of_the_domain(event);
            body["record_id"] = json!(record + 1);
            log_row(project, &body.to_string(), arrived, arrived)
        })
        .collect();
    store(&ch, "LogItemV3", &rows).await?;

    let deps = ExecutorDeps::new(
        pool.clone(),
        hooked_service(&pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone());
    let scan = scan_logs_for_security_events(&deps, StdDuration::from_secs(300)).await?;
    assert_eq!(scan.sources_failed, 0, "{scan:?}");
    let read = written
        .iter()
        .filter(|event| event["says"].is_string())
        .count();
    assert_eq!(events_of(&ch, project).await?.len(), read);

    // Rules read the events that came at least two minutes ago.
    let later = Utc::now() + Duration::minutes(3);
    let judged = evaluate_due_detection_rules(&deps, later, StdDuration::from_secs(300)).await?;
    assert_eq!((judged.rules_evaluated, judged.rules_failed), (6, 0));
    let alerts: Vec<String> = sqlx::query_scalar(
        r#"SELECT "title" FROM "Alert" WHERE "projectId" = $1 ORDER BY "title""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let mut expected: Vec<String> = titles
        .into_iter()
        .map(|title| {
            let whom = match title {
                TICKETS => "mallory",
                "Windows auditing turned off" => "DC01.corp.example.com",
                _ => "jsmith",
            };
            format!("[Detection] {title} \u{2014} {whom}")
        })
        .collect();
    expected.sort();
    assert_eq!(alerts, expected);
    Ok(())
}

//! What Ask AI and an investigation are told of security cases and of the playbooks that can be
//! run on them. The project calls the statuses and priorities of its cases by words of its own;
//! project B has a case about the same address, which nobody of project A is told of.

use chrono::{Duration, Utc};
use ou_db_pg::{InteractionProps, UserPermission};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::ai_only::run;
use crate::harness::{iso, TestResult, PROJECT_A, PROJECT_B};
use crate::resources::make;
use crate::responses::id;
use crate::shared_reads::{a_run_about, member, person, AnyResult, Server};
use crate::shared_telemetry::fields;
use crate::shown::shown_to;

const ADDRESS: &str = "198.51.100.7";

/// Someone who may read all there is of security, OneUptime in a run of its own, and OneUptime.
fn askers() -> AnyResult<[InteractionProps; 3]> {
    let viewer = person(vec![UserPermission::allow("SecurityViewer")]);
    Ok([viewer, a_run_about(&[])?, InteractionProps::root()])
}

/// The cases of the tests, each as the test names it.
struct Cases {
    brute_force: String,
    card_testing: String,
    theirs: String,
}

/// What a project calls a status of its cases, and which of OneUptime's own it stands for.
async fn status(
    pool: &PgPool,
    project: &str,
    (order, name, flag): (i32, &str, Option<&str>),
) -> AnyResult<String> {
    let mut row = json!({ "name": name, "color": "#000000", "order": order });
    if let Some(flag) = flag {
        row[flag] = json!(true);
    }
    make(pool, "SecurityCaseStatus", project, row).await
}

async fn seed_cases(pool: &PgPool) -> AnyResult<Cases> {
    let now = Utc::now();
    let ago = |hours: i64| iso(now - Duration::hours(hours));
    let fresh = status(pool, PROJECT_A, (1, "Fresh", Some("isNewStatus"))).await?;
    status(pool, PROJECT_A, (2, "Taken", Some("isAcknowledgedStatus"))).await?;
    let waiting = status(pool, PROJECT_A, (3, "With the bank", None)).await?;
    status(pool, PROJECT_A, (4, "Boxed in", Some("isContainedStatus"))).await?;
    let done = status(pool, PROJECT_A, (5, "Done", Some("isClosedStatus"))).await?;
    let duplicate = status(pool, PROJECT_A, (6, "Duplicate", None)).await?;
    let priority =
        |name: &str, order: i32| json!({ "name": name, "color": "#000000", "order": order });
    let now_or_never = make(
        pool,
        "SecurityCasePriority",
        PROJECT_A,
        priority("Now or never", 1),
    )
    .await?;
    let some_day = make(
        pool,
        "SecurityCasePriority",
        PROJECT_A,
        priority("Some day", 2),
    )
    .await?;
    let address = |value: &str| json!({ "type": "IP Address", "value": value });

    let brute_force = make(
        pool,
        "SecurityCase",
        PROJECT_A,
        json!({
            "title": "Brute force from 198.51.100.7", "caseNumberWithPrefix": "CASE-1",
            "securityCaseStatusId": fresh, "securityCasePriorityId": now_or_never,
            "description": "It used password=hunter22.", "groupingKey": "entity:198.51.100.7",
            "entities": [address(ADDRESS)], "mitreTactics": ["Credential Access"],
            "detectionCount": 2, "createdAt": ago(3), "aiVerdict": "Likely Malicious",
            "aiSuggestedSecurityCasePriorityId": some_day,
        }),
    )
    .await?;
    // Gathered by its person, and about the address too.
    let new_key = json!({
        "title": "New admin key", "caseNumberWithPrefix": "CASE-2", "createdAt": ago(2),
        "securityCaseStatusId": waiting, "securityCasePriorityId": some_day,
        "groupingKey": "entity:ana@example.com",
        "entities": [{ "type": "User", "value": "ana@example.com" }, address(ADDRESS)],
    });
    make(pool, "SecurityCase", PROJECT_A, new_key).await?;
    let card_testing = make(
        pool,
        "SecurityCase",
        PROJECT_A,
        json!({
            "title": "Card testing", "caseNumberWithPrefix": "CASE-3", "createdAt": ago(20),
            "securityCaseStatusId": done, "securityCasePriorityId": some_day,
            "verdict": "False Positive", "closingNote": "Our own test cards.",
            "closedAt": ago(19), "incidentId": id("Customer data was copied"),
        }),
    )
    .await?;
    let again = json!({
        "title": "Card testing, again", "caseNumberWithPrefix": "CASE-4", "createdAt": ago(10),
        "securityCaseStatusId": duplicate, "securityCasePriorityId": some_day,
        "groupingKey": "entity:198.51.100.77", "entities": [address("198.51.100.77")],
    });
    make(pool, "SecurityCase", PROJECT_A, again).await?;

    let their_status = status(pool, PROJECT_B, (1, "New", Some("isNewStatus"))).await?;
    let their_priority = make(pool, "SecurityCasePriority", PROJECT_B, priority("High", 1)).await?;
    let theirs = make(
        pool,
        "SecurityCase",
        PROJECT_B,
        json!({
            "title": "Theirs", "caseNumberWithPrefix": "CASE-1",
            "securityCaseStatusId": their_status, "securityCasePriorityId": their_priority,
            "groupingKey": "entity:198.51.100.7", "entities": [address(ADDRESS)],
        }),
    )
    .await?;
    for (minutes, title) in [(30, "SSH brute force"), (5, "Signed in after many tries")] {
        let detection = json!({
            "securityCaseId": brute_force, "title": title, "fingerprint": title,
            "source": "Detection Rule", "severity": "High", "entities": [address(ADDRESS)],
            "eventCount": 412, "lastSeenAt": iso(now - Duration::minutes(minutes)),
            "sampleMessage": "Failed password for alice@example.com from 198.51.100.7",
        });
        make(pool, "SecurityDetection", PROJECT_A, detection).await?;
    }
    Ok(Cases {
        brute_force,
        card_testing,
        theirs,
    })
}

#[tokio::test]
async fn the_cases_of_a_list_are_those_its_statuses_count_as() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    seed_cases(&server.pool).await?;
    let [viewer, a_run, oneuptime] = askers()?;
    // Not everyone who reads what a run writes may open the private incident of one case, so a
    // run is not told of that case.
    for (props, is_run) in [(viewer, false), (a_run, true), (oneuptime, false)] {
        let told = |arguments: Value| server.told(&props, "query_security_cases", arguments);
        // Open until a status that closes a case, whatever the project calls each.
        let open = told(json!({})).await?;
        assert!(
            open.starts_with("Security cases (open) - 2 found\n"),
            "{open}"
        );
        assert_eq!(
            fields(&open, "title"),
            ["New admin key", "Brute force from 198.51.100.7"]
        );
        assert_eq!(fields(&open, "status"), ["With the bank", "Fresh"]);
        assert_eq!(fields(&open, "priority"), ["Some day", "Now or never"]);
        assert_eq!(
            fields(&open, "entities"),
            [
                "User: ana@example.com, IP Address: 198.51.100.7",
                "IP Address: 198.51.100.7"
            ]
        );
        assert_eq!(fields(&open, "aiVerdict"), ["Likely Malicious"]);

        let closed = told(json!({ "status": "closed" })).await?;
        let (titles, verdicts, found) = if is_run {
            (vec!["Card testing, again"], vec![], 3)
        } else {
            let titles = vec!["Card testing, again", "Card testing"];
            (titles, vec!["False Positive"], 4)
        };
        assert_eq!(fields(&closed, "title"), titles);
        assert_eq!(fields(&closed, "verdict"), verdicts);
        let all = told(json!({ "status": "All" })).await?;
        assert!(
            all.starts_with(&format!("Security cases (all) - {found} found\n")),
            "{all}"
        );

        // About an address: gathered by it, or naming it beside whom they are gathered by.
        let about = told(json!({ "status": "all", "entity": ADDRESS })).await?;
        assert!(
            about.starts_with("Security cases (all, about 198.51.100.7) - 2 found\n"),
            "{about}"
        );
        assert_eq!(
            fields(&about, "title"),
            ["New admin key", "Brute force from 198.51.100.7"]
        );
        let ana = told(json!({ "entity": "Ana@Example.com" })).await?;
        assert_eq!(fields(&ana, "title"), ["New admin key"]);

        let next = told(json!({ "limit": 1, "skip": 1 })).await?;
        assert!(
            next.starts_with(
                "Security cases (open) - 2 found\nShowing rows 2\u{2013}2 of 2 total."
            ),
            "{next}"
        );
        assert_eq!(fields(&next, "title"), ["Brute force from 198.51.100.7"]);
        let unknown = json!({ "status": "New" });
        let refused = server
            .answer(&props, "query_security_cases", unknown)
            .await?;
        assert_eq!(
            refused.map(|told| told.text),
            Err("status must be one of: open, closed, all.".to_owned())
        );
    }
    Ok(())
}

#[tokio::test]
async fn one_case_is_told_with_what_fired_on_it_and_how_it_was_closed() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let cases = seed_cases(&server.pool).await?;
    let one = |id: &str| json!({ "securityCaseId": id });
    for props in askers()? {
        let outcome = server
            .answer(&props, "query_security_cases", one(&cases.brute_force))
            .await??;
        let told = &outcome.text;
        assert!(
            told.starts_with("Security case CASE-1 Brute force from 198.51.100.7 (2 detections)\n"),
            "{told}"
        );
        for part in [
            "status=Fresh",
            "priority=Now or never",
            "mitreTactics=Credential Access",
            "aiVerdict=Likely Malicious",
            "aiSuggestedPriority=Some day",
            "\n\nDetections (latest first):\n- detection=Signed in after many tries | severity=High",
            "sampleEventMessage=Failed password for alice@example.com from 198.51.100.7",
        ] {
            assert!(told.contains(part), "no {part:?} in {told}");
        }
        // Who it is about stays; the secret does not.
        assert!(!told.contains("hunter22"), "{told}");
        assert_eq!(outcome.row_count, Some(3));
        assert_eq!(
            outcome.details.and_then(|details| details.target),
            Some(json!({
                "type": "SecurityCaseView",
                "params": { "securityCaseId": cases.brute_force },
            }))
        );

        for (asked, why) in [
            (
                cases.theirs.as_str(),
                "Security case not found (or you do not have access to it).",
            ),
            (
                "CASE-1",
                "securityCaseId must be a security case's ID: list cases with query_security_cases first.",
            ),
        ] {
            let refused = server
                .answer(&props, "query_security_cases", one(asked))
                .await?;
            assert_eq!(refused.map(|told| told.text), Err(why.to_owned()));
        }
    }

    // The incident it declared is private: named to those who may open it, and only to them. A
    // run, whose readers may not all open it, is not told of the case.
    let [viewer, a_run, oneuptime] = askers()?;
    let refused = server
        .answer(&a_run, "query_security_cases", one(&cases.card_testing))
        .await?;
    let not_found = "Security case not found (or you do not have access to it).";
    assert_eq!(refused.map(|told| told.text), Err(not_found.to_owned()));
    for (props, declared) in [
        (viewer, "one that is not readable with your permissions"),
        (oneuptime, "Incident Customer data was copied"),
    ] {
        let told = server
            .told(&props, "query_security_cases", one(&cases.card_testing))
            .await?;
        for part in [
            "status=Done",
            "verdict=False Positive",
            "closingNote=Our own test cards.",
        ] {
            assert!(told.contains(part), "no {part:?} in {told}");
        }
        assert_eq!(fields(&told, "declaredIncident"), [declared], "{told}");
        assert!(told.ends_with("Detections (latest first):\n(no rows found)"));
    }
    Ok(())
}

/// `#16994`: a list of cases is shown as a table and one case as its card, and each source is
/// said in the reader's language. What the project calls a status and a priority is data.
#[tokio::test]
async fn cases_are_shown_in_a_table_and_one_as_its_card() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let cases = seed_cases(&server.pool).await?;
    let viewer = person(vec![UserPermission::allow("SecurityViewer")]);
    let tool = "query_security_cases";

    let about = json!({ "entity": ADDRESS });
    assert_eq!(
        shown_to(&viewer, &server, tool, about.clone()).await?,
        json!({
            "id": "", "type": "Table", "title": "Security cases (2)",
            "data": {
                "columns": [
                    { "key": "case", "title": "Case", "type": "text" },
                    { "key": "title", "title": "Title", "type": "text" },
                    { "key": "status", "title": "Status", "type": "text" },
                    { "key": "priority", "title": "Priority", "type": "text" },
                    { "key": "aiVerdict", "title": "AI Verdict", "type": "text" },
                ],
                "rows": [
                    {
                        "case": "CASE-2", "title": "New admin key", "status": "With the bank",
                        "priority": "Some day",
                    },
                    {
                        "case": "CASE-1", "title": "Brute force from 198.51.100.7",
                        "status": "Fresh", "priority": "Now or never",
                        "aiVerdict": "Likely Malicious",
                    },
                ],
                "tableWords": {
                    "title": {
                        "template": "Security cases ({{count}})",
                        "values": { "count": { "figure": 2 } },
                    },
                    "cells": [{}, { "aiVerdict": { "term": "Likely Malicious" } }],
                },
            },
        })
    );
    let one = json!({ "securityCaseId": cases.brute_force });
    assert_eq!(
        shown_to(&viewer, &server, tool, one.clone()).await?,
        json!({
            "id": "", "type": "ResourceCard", "title": "Security case",
            "data": {
                "resourceType": "Security case",
                "heading": "CASE-1 Brute force from 198.51.100.7",
                "subheading": "Fresh · Now or never",
                "statusColor": "#000000",
                "fields": [
                    { "label": "Detections", "value": "2" },
                    { "label": "Entities", "value": "IP Address: 198.51.100.7" },
                ],
                "words": {
                    "kind": { "term": "Security case" },
                    "line": ["Fresh", "Now or never"],
                    "facts": [
                        { "label": { "term": "Detections" }, "value": { "figure": 2 } },
                        {
                            "label": { "term": "Entities" },
                            "value": { "list": [{
                                "template": "{{type}}: {{value}}",
                                "values": { "type": { "term": "IP Address" }, "value": ADDRESS },
                            }] },
                        },
                    ],
                },
                "origin": "Read",
            },
        })
    );

    let cases_alone = person(vec![UserPermission::allow("ReadSecurityCase")]);
    let count = json!({ "figure": 2 });
    let case = "CASE-1 Brute force from 198.51.100.7";
    for (reader, arguments, words) in [
        (
            &viewer,
            about,
            json!({
                "template": "Security cases (open, about {{entity}}) - {{count}} found",
                "values": { "entity": ADDRESS, "count": count },
            }),
        ),
        (
            &viewer,
            one.clone(),
            json!({
                "template": "Security case {{case}} ({{detections}})",
                "values": {
                    "case": case,
                    "detections": {
                        "list": [{ "template": "{{count}} detections", "count": 2 }],
                    },
                },
            }),
        ),
        // How much fired is not told to whoever may not read it.
        (
            &cases_alone,
            one,
            json!({
                "template": "{{kind}} {{name}}",
                "values": { "kind": { "term": "Security case" }, "name": case },
            }),
        ),
    ] {
        let source = server.answer(reader, tool, arguments).await??.details;
        assert_eq!(source.and_then(|source| source.words), Some(words));
    }
    Ok(())
}

#[tokio::test]
async fn what_fired_on_a_case_is_read_to_its_end_by_whoever_may_read_it() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let cases = seed_cases(&server.pool).await?;
    let (case, project) = (&cases.card_testing, PROJECT_A);
    run(
        &server.pool,
        format!(
            r#"INSERT INTO "SecurityDetection"
                   (version, "projectId", "securityCaseId", fingerprint, source, title, "lastSeenAt")
               SELECT 1, '{project}'::uuid, '{case}'::uuid, 'ping-' || n, 'Detection Rule', 'Ping ' || n,
                      now() - n * interval '1 minute'
                 FROM generate_series(1, 21) AS n;"#
        ),
    )
    .await?;
    let viewer = person(vec![UserPermission::allow("SecurityViewer")]);
    let read = |skip: i32| json!({ "securityCaseId": case, "skip": skip });
    let first = server
        .told(&viewer, "query_security_cases", read(0))
        .await?;
    assert!(
        first.starts_with("Security case CASE-3 Card testing (21 detections)\n"),
        "{first}"
    );
    assert!(
        first.contains("\nShowing rows 1\u{2013}20 of 21 total. Pass skip to page further.\n- detection=Ping 1 |"),
        "{first}"
    );
    let last = server
        .told(&viewer, "query_security_cases", read(20))
        .await?;
    assert_eq!(fields(&last, "detection"), ["Ping 21"]);

    // Who may read cases and not detections reads the case, and is told what is left out.
    let cases_alone = person(vec![UserPermission::allow("ReadSecurityCase")]);
    let told = server
        .told(&cases_alone, "query_security_cases", read(0))
        .await?;
    assert!(
        told.starts_with("Security case CASE-3 Card testing\nCase:\n"),
        "{told}"
    );
    assert!(told.contains("status=Done"), "{told}");
    assert!(
        told.ends_with("\n\nDetections: not readable with your permissions."),
        "{told}"
    );

    // And who may read no case is told none of it.
    for tool in ["query_security_cases", "query_security_playbooks"] {
        let refused = server.answer(&member(), tool, json!({})).await??;
        assert!(!refused.success, "{tool}: {refused:?}");
    }
    Ok(())
}

#[tokio::test]
async fn the_playbooks_that_are_on_are_told_with_their_steps() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    let least = json!({ "name": "Now or never", "color": "#000000", "order": 1 });
    let least = make(pool, "SecurityCasePriority", PROJECT_A, least).await?;
    let steps = json!([
        { "id": "look", "action": "Check Threat Intel", "config": {} },
        { "id": "note", "action": "Add Case Note", "config": { "note": "Looked." },
          "onlyIfThreatIntelMatched": true },
    ]);
    for (project, playbook) in [
        (
            PROJECT_A,
            json!({
                "name": "Look at a stolen key", "description": "For keys", "isEnabled": true,
                "trigger": "Manual", "minimumSecurityCasePriorityId": least, "steps": steps,
            }),
        ),
        (
            PROJECT_A,
            json!({
                "name": "From another time", "isEnabled": true, "trigger": "Manual",
                "steps": [{ "id": "one", "action": "Send a fax", "config": {} }],
            }),
        ),
        (
            PROJECT_A,
            json!({ "name": "Not now", "isEnabled": false, "trigger": "Manual", "steps": steps }),
        ),
        (
            PROJECT_B,
            json!({ "name": "Theirs", "isEnabled": true, "trigger": "Manual", "steps": steps }),
        ),
    ] {
        make(pool, "SecurityPlaybook", project, playbook).await?;
    }
    for props in askers()? {
        let told = |arguments: Value| server.told(&props, "query_security_playbooks", arguments);
        let all = told(json!({})).await?;
        assert!(
            all.starts_with("Security playbooks that are on (2)\n"),
            "{all}"
        );
        assert_eq!(
            fields(&all, "name"),
            ["From another time", "Look at a stolen key"]
        );
        assert_eq!(fields(&all, "minimumPriority"), ["Now or never"]);
        assert_eq!(
            fields(&all, "steps"),
            [
                "(its steps could not be read)",
                "Check entities against threat intel, then Add a note (only if threat intel matched)"
            ]
        );
        let next = told(json!({ "limit": 1, "skip": 1 })).await?;
        assert!(
            next.starts_with("Security playbooks that are on (2)\nShowing rows 2\u{2013}2"),
            "{next}"
        );
        assert_eq!(fields(&next, "name"), ["Look at a stolen key"]);
    }
    Ok(())
}

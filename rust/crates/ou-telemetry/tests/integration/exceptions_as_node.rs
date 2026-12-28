//! What an exception is grouped by, beside what Node grouped it by, so that a known error is found
//! again after the update: `fixtures/node_exception_fingerprints.json.gz` was written by Node's own
//! code (`StackTraceParser`, `ExceptionSanitizer`, `ExceptionGrouping`, `getOccurrenceFingerprints`,
//! `LogExceptionExtractor`), for what its tests know, for the runtimes and languages named in it, and
//! for lines and messages drawn from their pieces.

use flate2::read::GzDecoder;
use ou_telemetry::exception::{
    compute_occurrence_fingerprints, extract_exception_from_log, fold_separated_numbers_v3,
    fold_separated_numbers_v4, grouping_keys, normalize_exception_text, parse_stack_trace,
    sha256_hex, ExceptionContent, ExceptionGroupingBasis,
};
use ou_telemetry::exception_store::{
    resolve_groups, ExceptionGroupLookup, GroupResolution, GroupResolutionCandidate,
};
use ou_telemetry::otlp_codec::LogItemV3;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::OnceLock;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &[u8] = include_bytes!("../fixtures/node_exception_fingerprints.json.gz");
const SECRET: &str = "recorded-exception-fingerprints-secret";
const PROJECT: &str = "0192f1a0-0000-7000-8000-000000010898";
const SERVICE: &str = "0192f1a0-0000-7000-8000-000000010899";

/// The cases of one part of the table, none when it cannot be read: each test says how many it needs.
fn node(part: &str) -> &'static [Value] {
    static TABLE: OnceLock<Value> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut json = String::new();
        let read = GzDecoder::new(NODE).read_to_string(&mut json);
        let table = read.ok().and_then(|_| serde_json::from_str(&json).ok());
        table.unwrap_or_default()
    });
    let cases = table[part].as_array().map(Vec::as_slice);
    cases.unwrap_or_default()
}

/// Fails with the first few cases that differ, and how many there are.
#[track_caller]
fn assert_same(checked: usize, differences: &[String]) {
    let first: Vec<&String> = differences.iter().take(12).collect();
    assert!(
        differences.is_empty(),
        "{} of {checked} differ:\n{}",
        differences.len(),
        first.into_iter().cloned().collect::<Vec<_>>().join("\n")
    );
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn content(value: &Value) -> ExceptionContent {
    ExceptionContent {
        exception_type: text(value, "exceptionType").to_string(),
        message: text(value, "message").to_string(),
        stack_trace: text(value, "stackTrace").to_string(),
    }
}

/// The JDK's own frames are never the application's; Node took those of `jdk.` for it. Java names
/// a frame's file without its folder, so a JavaScript function called `jdk.x` is none of them.
fn in_app_now(function: &Value, file: &Value, in_app: &Value) -> Value {
    let (function, file) = (function.as_str(), file.as_str());
    let is_the_jdk_s = function.is_some_and(|it| it.starts_with("jdk."))
        && file.is_some_and(|it| !it.contains('/'));
    json!(in_app == &Value::Bool(true) && !is_the_jdk_s)
}

#[test]
fn a_stack_trace_is_read_as_node_read_it() {
    let cases = node("traces");
    assert!(cases.len() > 5_000);
    let mut differences = Vec::new();
    for case in cases {
        let trace = text(case, "trace");
        let ours: Vec<Value> = parse_stack_trace(trace)
            .iter()
            .map(|frame| {
                json!([
                    frame.function_name,
                    frame.file_name,
                    frame.line_number,
                    frame.column_number,
                    frame.in_app
                ])
            })
            .collect();
        let mut theirs = case["frames"].as_array().cloned().unwrap_or_default();
        for frame in &mut theirs {
            frame[4] = in_app_now(&frame[0], &frame[1], &frame[4]);
            // A line or column too large to be one: Node kept the number, a row cannot.
            for number in [2, 3] {
                if frame[number]
                    .as_f64()
                    .is_some_and(|it| it > f64::from(u32::MAX))
                {
                    frame[number] = Value::Null;
                }
            }
        }
        if ours != theirs {
            differences.push(format!("{trace:?}\n  ours {ours:?}\n  Node {theirs:?}"));
        }
    }
    assert_same(cases.len(), &differences);
}

#[test]
fn a_message_is_told_apart_from_another_as_node_did() {
    let cases = node("messages");
    assert!(cases.len() > 5_000);
    let mut differences = Vec::new();
    for case in cases {
        let message = case[0].as_str().unwrap_or_default();
        let v2 = normalize_exception_text(message);
        let v3 = fold_separated_numbers_v3(&v2);
        let v4 = fold_separated_numbers_v4(&v3);
        let ours = json!([message, v2, v3, v4]);
        if ours != *case {
            differences.push(format!("{ours}\n  Node {case}"));
        }
    }
    assert_same(cases.len(), &differences);
}

/// The fingerprints an exception is found under and the one a new one gets, as Node wrote them.
fn answer(arrived: &ExceptionContent, stored: Option<&ExceptionContent>) -> Value {
    let found = compute_occurrence_fingerprints(PROJECT, SERVICE, arrived, stored, SECRET);
    let rekeys: BTreeMap<&String, &String> = found.rekeys.iter().collect();
    json!([
        found.fingerprint_v1,
        found.primary_fingerprint,
        found.candidates,
        rekeys.into_iter().collect::<Vec<_>>()
    ])
}

/// Whether version 4 groups it by the frames of every run, where Node had those of one.
fn is_of_every_run(arrived: &ExceptionContent) -> bool {
    let [v2, _, v4] = grouping_keys(arrived);
    v4.basis != ExceptionGroupingBasis::Message && v4 != v2
}

#[test]
fn an_exception_node_made_is_found_under_the_same_fingerprints() {
    let cases = node("exceptions");
    assert!(cases.len() > 1_300);
    let mut differences = Vec::new();
    let mut of_every_run = Vec::new();
    for case in cases {
        let arrived = content(&case["arrived"]);
        let stored = case.get("stored").map(content);
        let [v2, _, v4] = grouping_keys(&arrived);
        let ours = answer(&arrived, stored.as_ref());
        if json!([v2.basis.as_str(), v2.parts]) != json!([case["basis"], case["parts"]]) {
            differences.push(format!("{arrived:?}\n  ours {v2:?}\n  Node {case}"));
            continue;
        }
        if is_of_every_run(&arrived) {
            // Found under every fingerprint of Node's, and moved to the one of every run.
            let theirs = &case["answer"];
            let primary = &ours[1];
            let moves = theirs[2].as_array().is_some_and(|theirs| {
                let candidates = ours[2]
                    .as_array()
                    .is_some_and(|ours| ours.starts_with(theirs));
                candidates
                    && theirs.iter().all(|fingerprint| {
                        let rekeys = ours[3].as_array();
                        rekeys.is_some_and(|all| all.contains(&json!([fingerprint, primary])))
                    })
            });
            if !moves {
                differences.push(format!("not moved: {ours}\n  Node {case}"));
            }
            of_every_run.push(text(case, "name").to_string());
            continue;
        }
        let same = match case.get("answer") {
            Some(theirs) => ours == *theirs,
            None => sha256_hex(&ours.to_string()).starts_with(text(case, "digest")),
        };
        // The table names version 4's parts where they are others than version 2's.
        let theirs = case.get("v4").unwrap_or(&case["parts"]);
        if !same || json!(v4.parts) != *theirs {
            differences.push(format!(
                "{arrived:?}\n  ours {ours} {:?}\n  Node {case}",
                v4.parts
            ));
        }
    }
    assert_same(cases.len(), &differences);
    of_every_run.sort();
    assert_eq!(of_every_run, OF_EVERY_RUN, "{of_every_run:#?}");
}

/// The traces of the table that Node grouped by what differs from run to run.
const OF_EVERY_RUN: [&str; 15] = [
    "Java 11, module \"\", reflection by a generated accessor",
    "Java 11, module \"\", the first calls by reflection",
    "Java 11, module \"\", the same with another number",
    "Java 11, module \"java.base/\", reflection by a generated accessor",
    "Java 11, module \"java.base/\", the same with another number",
    "Java 11, module \"java.base@11.0.21/\", reflection by a generated accessor",
    "Java 11, module \"java.base@11.0.21/\", the same with another number",
    "Java 17, a proxy",
    "Java 21, reflection without modules",
    "Java, a class of Byte Buddy made at run time",
    "Java, a class of Hibernate made at run time",
    "Java, more than fifty frames, a generated accessor",
    "Java, more than fifty frames, the first calls by reflection",
    "Java, only a generated accessor",
    "Java, only frames of reflection",
];

fn case_named(name: &str) -> ExceptionContent {
    let mut cases = node("exceptions").iter();
    let case = cases.find(|case| text(case, "name") == name);
    assert!(case.is_some(), "no case {name}");
    content(&case.unwrap_or(&Value::Null)["arrived"])
}

#[test]
fn an_error_of_a_java_program_is_one_exception_on_every_run() {
    let same = [
        &[
            "Java 8, reflection by a generated accessor",
            "Java 8, the same with another number",
            "Java 8, a number of four digits",
            "Java 8, the first calls by reflection",
            "Java 8, a constructor",
            "Java 8, a serialization constructor",
            "Java, lines that end in \\r\\n",
        ][..],
        &[
            "Java 11, module \"\", reflection by a generated accessor",
            "Java 11, module \"\", the same with another number",
            "Java 11, module \"\", the first calls by reflection",
            "Java 11, module \"java.base/\", reflection by a generated accessor",
            "Java 11, module \"java.base/\", the same with another number",
            "Java 11, module \"java.base/\", the first calls by reflection",
            "Java 11, module \"java.base@11.0.21/\", reflection by a generated accessor",
            "Java 21, reflection",
            "Java 21, reflection without modules",
        ],
        &[
            "Java, more than fifty frames, a generated accessor",
            "Java, more than fifty frames, the first calls by reflection",
        ],
    ];
    for names in same {
        let of = |name: &str| answer(&case_named(name), None)[1].clone();
        for name in names {
            assert_eq!(of(name), of(names[0]), "{name} beside {}", names[0]);
        }
    }

    // The number of a class made while the program runs is another on the next run.
    for (made, next) in [
        ("$Proxy45.", "$Proxy7."),
        ("$HibernateProxy$fQ2xWm1A.", "$HibernateProxy$7hTr0oPz."),
        ("$ByteBuddy$k3JzPq9T.", "$ByteBuddy$Zx81LmQa."),
    ] {
        let mut found = 0;
        for case in node("exceptions") {
            let arrived = content(&case["arrived"]);
            if !arrived.stack_trace.contains(made) {
                continue;
            }
            found += 1;
            let mut again = arrived.clone();
            again.stack_trace = arrived.stack_trace.replace(made, next);
            assert_eq!(
                answer(&arrived, None)[1],
                answer(&again, None)[1],
                "{}",
                arrived.stack_trace
            );
        }
        assert!(found > 0, "no trace with {made}");
    }

    // Another line of the program is another error.
    assert_ne!(
        answer(&case_named("Java 8, a proxy"), None)[1],
        answer(&case_named("Java 8, with a cause"), None)[1]
    );
}

#[test]
fn the_jdk_s_own_frames_are_never_the_application_s() {
    let mut own = 0;
    for case in node("exceptions") {
        let frames = parse_stack_trace(text(&case["arrived"], "stackTrace"));
        for frame in &frames {
            if frame.function_name.starts_with("jdk.") && frame.file_name.contains(".java") {
                own += 1;
                assert!(!frame.in_app, "{frame:?}");
            }
        }
    }
    assert!(own >= 10, "{own}");
    let trace = case_named("Java 17, the HTTP client").stack_trace;
    let frames = parse_stack_trace(&trace);
    let first = frames.iter().find(|frame| frame.in_app);
    assert_eq!(
        first.map(|frame| (frame.file_name.as_str(), frame.line_number)),
        Some(("Cart.java", Some(42)))
    );
}

#[tokio::test]
async fn an_exception_node_made_in_one_run_is_found_in_the_next() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, service) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Shop', $1, 1)"#)
        .bind(&project)
        .execute(&pool)
        .await?;
    let occurrence = |name: &str| GroupResolutionCandidate {
        project_id: project.clone(),
        primary_entity_id: service.clone(),
        fingerprints: compute_occurrence_fingerprints(
            &project,
            &service,
            &case_named(name),
            None,
            SECRET,
        ),
        stored_only_fingerprints: Vec::new(),
    };
    let first = occurrence("Java 11, module \"\", reflection by a generated accessor");
    let next = occurrence("Java 11, module \"\", the same with another number");
    let before_any = occurrence("Java 11, module \"\", the first calls by reflection");

    // Node made it under version 2's, the last that a trace with frames had.
    let made: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "TelemetryException" ("version", "projectId", "primaryEntityId", "primaryEntityType", "fingerprint")
           VALUES (1, $1::uuid, $2::uuid, 'Service', $3) RETURNING "_id""#,
    )
    .bind(&project)
    .bind(&service)
    .bind(&first.fingerprints.hashes.v2)
    .fetch_one(&pool)
    .await?;
    let of_every_run = first.fingerprints.primary_fingerprint.clone();
    assert_ne!(of_every_run, first.fingerprints.hashes.v2);

    for occurrences in [
        vec![first.clone()],
        vec![next.clone(), first.clone()],
        vec![before_any, next],
    ] {
        let chosen = GroupResolution::Chosen(of_every_run.clone());
        let expected = vec![chosen; occurrences.len()];
        let now_ms = chrono::Utc::now().timestamp_millis();
        let lookup = ExceptionGroupLookup::of_pool(&pool);
        let resolved = resolve_groups(&lookup, &occurrences, now_ms).await;
        assert_eq!(resolved, expected);
    }
    let kept: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "fingerprint" FROM "TelemetryException"
           WHERE "projectId" = $1::uuid AND "formerFingerprintOfTelemetryExceptionId" IS NULL"#,
    )
    .bind(&project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(kept, vec![(made, of_every_run)]);
    Ok(())
}

/// A log record of the table: its body, attributes, severity and whether it names a span.
fn log_row(log: &Value) -> serde_json::Result<LogItemV3> {
    let attributes = log["attributes"].as_object().into_iter().flatten();
    let attributes: BTreeMap<String, String> = attributes
        .map(|(key, value)| {
            let text = value
                .as_str()
                .map_or_else(|| value.to_string(), String::from);
            (key.clone(), text)
        })
        .collect();
    let in_a_span = log["hasTraceAndSpan"] == true;
    serde_json::from_value(json!({
        "_id": "0192f1a0-0000-7000-8000-000000010890",
        "createdAt": "2026-12-25 00:00:00",
        "projectId": PROJECT,
        "primaryEntityId": SERVICE,
        "primaryEntityType": "Service",
        "time": "2026-12-25 00:00:00.000000000",
        "timeUnixNano": 1,
        "severityText": "Error",
        "severityNumber": log["severityNumber"].as_i64().unwrap_or_default(),
        "attributes": attributes,
        "entityKeys": [],
        "serviceEntityKey": "",
        "hostEntityKey": "",
        "k8sPodEntityKey": "",
        "k8sNodeEntityKey": "",
        "k8sClusterEntityKey": "",
        "containerEntityKey": "",
        "traceId": in_a_span.then_some("0af7651916cd43dd8448eb211c80319c"),
        "spanId": in_a_span.then_some("b7ad6b7169203331"),
        "sessionId": "",
        "body": log["body"].as_str(),
        "observedTimeUnixNano": null,
        "droppedAttributesCount": null,
        "flags": null,
        "retentionDate": "2027-01-09 00:00:00",
    }))
}

#[test]
fn a_log_holds_the_exception_node_found_in_it() -> TestResult {
    // A row holds what was sent as a number or a list as text, which Node read nothing of. No SDK
    // sends an exception's type or stack trace so.
    let is_text = |case: &&Value| {
        let attributes = &case["log"]["attributes"];
        let parts = [
            "exception.type",
            "exception.message",
            "exception.stacktrace",
        ];
        let mut sent = parts.iter().filter_map(|part| attributes.get(part));
        sent.all(Value::is_string)
    };
    let cases: Vec<&Value> = node("logs").iter().filter(is_text).collect();
    assert!(cases.len() > 850, "{}", cases.len());
    let mut differences = Vec::new();
    for case in &cases {
        let row = log_row(&case["log"])?;
        let found = extract_exception_from_log(&row, &row, SECRET, chrono::Utc::now(), 15);
        let ours = found.map(|(row, _)| {
            let frames = row.parsed_frames.unwrap_or_default();
            json!({
                "exceptionType": row.exception_type.unwrap_or_default(),
                "message": row.message.unwrap_or_default(),
                "stackTrace": row.stack_trace.unwrap_or_default(),
                "parsedFrames": serde_json::from_str::<Value>(&frames).unwrap_or_default(),
            })
        });
        let theirs = Some(&case["extracted"])
            .filter(|it| !it.is_null())
            .map(|it| {
                let mut frames: Value =
                    serde_json::from_str(text(it, "parsedFrames")).unwrap_or_default();
                for frame in frames.as_array_mut().into_iter().flatten() {
                    frame["inApp"] =
                        in_app_now(&frame["functionName"], &frame["fileName"], &frame["inApp"]);
                }
                json!({
                    "exceptionType": it["exceptionType"],
                    "message": it["message"],
                    "stackTrace": it["stackTrace"],
                    "parsedFrames": frames,
                })
            });
        if ours != theirs {
            differences.push(format!(
                "{}\n  ours {ours:?}\n  Node {theirs:?}",
                case["log"]
            ));
        }
    }
    assert_same(cases.len(), &differences);
    Ok(())
}

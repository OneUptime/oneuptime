use super::storage_map::*;
use super::*;
use serde::de::Deserialize;

use serde_json::json;
use std::time::{Duration, Instant};

/// What Node's `FeedMarkdown.reportedValue` answered (at `9d77202ce4e`): a fence's diagram
/// word is broken wherever it sits in the info string, right after the fence among them, after
/// the first fence run of a line wherever the run is, and spelled with character references.
#[test]
fn a_reported_diagram_fence_is_broken_as_node_broke_it() {
    let j = '\u{2060}';
    for (value, node) in [
        ("```mermaid", format!("```{j}mermaid")),
        ("~~~Mermaid\nx", format!("~~~{j}Mermaid\nx")),
        ("``` mermaid", format!("``` {j}mermaid")),
        ("```\u{2060}mermaid", format!("```{j}mermaid")),
        ("```js", "```js".to_string()),
        ("x ```mermaid", format!("x ```{j}mermaid")),
        ("````mermaid", format!("````{j}mermaid")),
        (
            "a\n  ```\tMERMAID graph",
            format!("a\n  ```\t{j}MERMAID graph"),
        ),
        ("```js mermaid", format!("```js {j}mermaid")),
        ("``mermaid", "``mermaid".to_string()),
        ("~~mermaid ```mermaid", format!("~~mermaid ```{j}mermaid")),
        ("```&#109;ermaid", format!("```{j}&#109;ermaid")),
        ("```&#x4D;ERMAID", format!("```{j}&#x4D;ERMAID")),
        ("```&#8288;mermaid", "```&#8288;mermaid".to_string()),
        ("```mermaidmermaid", format!("```{j}mermaid{j}mermaid")),
        ("```mer\nmaid", "```mer\nmaid".to_string()),
        (
            "```mermaid\r\n~~~mermaid",
            format!("```{j}mermaid\r\n~~~{j}mermaid"),
        ),
        ("> ```mermaid", format!("> ```{j}mermaid")),
        ("``` ```mermaid", format!("``` ```{j}mermaid")),
        (
            "```&#1099999999;mermaid",
            format!("```&#1099999999;{j}mermaid"),
        ),
        ("\u{1F642}```mermaid", format!("\u{1F642}```{j}mermaid")),
        ("```\u{1F642}mermaid", format!("```\u{1F642}{j}mermaid")),
        ("```mermai", "```mermai".to_string()),
        ("```&#109ermaid", "```&#109ermaid".to_string()),
    ] {
        assert_eq!(neutralize_reported_value(value), node, "{value:?}");
    }
}

/// A title has a body's fields in the order they were sent (#17101).
#[test]
fn a_title_has_a_bodys_fields_in_the_order_they_were_sent() {
    let body = r#"{"status":"failed","job":"nightly","result":{"files":12,"bytes":0}}"#;
    let sorted =
        json!({ "status": "failed", "job": "nightly", "result": { "files": 12, "bytes": 0 } });
    for (monitor_type, template, check) in [
        ("API", "{{responseBody}}", json!({ "responseBody": body })),
        (
            "Incoming Request",
            "{{requestBody}}",
            json!({ "requestBody": body }),
        ),
        (
            "Incoming Request",
            "{{requestBody}}",
            json!({ "requestBody": sorted, "requestBodyText": body }),
        ),
    ] {
        let monitor = MonitorIdentity {
            monitor_type: monitor_type.to_string(),
            ..MonitorIdentity::default()
        };
        let title = render_title(template, &storage_map(&monitor, &check, &[template])).text;
        assert_eq!(
            title,
            "{\n  \"status\": \"failed\",\n  \"job\": \"nightly\",\n  \"result\": {\n    \"files\": 12,\n    \"bytes\": 0\n  }\n}",
            "{monitor_type}"
        );
    }
}

fn entry(key: &str, value: Json) -> (String, Json) {
    (key.to_string(), value)
}

fn own(value: &Json, key: &str) -> Option<Json> {
    value.own(key).map(Cow::into_owned)
}

#[test]
fn keeps_keys_in_javascripts_order() {
    assert_eq!(
        Json::parse(r#"{"b":1,"2":2,"a":3,"1":4,"b":5,"01":6}"#),
        Some(Json::Object(vec![
            entry("1", Json::Number(4.0)),
            entry("2", Json::Number(2.0)),
            entry("b", Json::Number(5.0)),
            entry("a", Json::Number(3.0)),
            entry("01", Json::Number(6.0)),
        ]))
    );
    assert_eq!(Json::parse("{"), None);
    assert_eq!(
        Json::parse(r#"[1, "x", null, true, -2]"#),
        Some(Json::Array(vec![
            Json::Number(1.0),
            Json::String("x".to_string()),
            Json::Null,
            Json::Bool(true),
            Json::Number(-2.0),
        ]))
    );
    assert!(is_index_key("4294967294"));
    assert!(!is_index_key("4294967295"));
    assert!(!is_index_key(""));
}

#[test]
fn an_object_of_many_fields_is_read_in_a_time_in_line_with_their_number() {
    let fields = 200_000;
    let field = |n: usize| format!(r#""field-{n}":{n}"#);
    let body = format!(
        "{{{}}}",
        (0..fields).map(field).collect::<Vec<_>>().join(",")
    );
    let monitor = MonitorIdentity {
        monitor_type: "API".to_string(),
        ..MonitorIdentity::default()
    };
    let template = "{{responseBody.field-0}} to {{responseBody.field-199999}}";
    let map = storage_map(&monitor, &json!({ "responseBody": body }), &[template]);
    assert_eq!(render_text(Some(template), &map).text, "0 to 199999");
    assert_eq!(render_markdown(Some(template), &map).text, "0 to 199999");
}

#[test]
fn a_body_no_text_names_is_not_read() {
    let of = |monitor_type: &str, check: Value, texts: &[&str]| {
        let monitor = MonitorIdentity {
            monitor_type: monitor_type.to_string(),
            ..MonitorIdentity::default()
        };
        storage_map(&monitor, &check, texts)
    };
    let one = Json::Object(vec![entry("a", Json::Number(1.0))]);
    for (monitor_type, name) in [
        ("API", "responseBody"),
        ("Website", "responseBody"),
        ("Incoming Request", "requestBody"),
    ] {
        let check = json!({ name: r#"{"a":1}"#, "responseCode": 200, "requestMethod": "POST" });
        let path = format!("{{{{{name}.a}}}}");
        let map = of(monitor_type, check.clone(), &["", "Down", &path]);
        assert_eq!(own(&map, name), Some(one.clone()), "{monitor_type}");
        let map = of(
            monitor_type,
            check,
            &["{{responseStatusCode}} {{requestMethod}}"],
        );
        assert_eq!(own(&map, name), None, "{monitor_type}");
        assert!(own(&map, "monitorType").is_some(), "{monitor_type}");
    }
}

#[test]
fn a_body_longer_than_a_probe_reads_stays_a_text() {
    let body = |spaces: usize| format!("[{}]", " ".repeat(spaces));
    let longest = body(MAX_JSON_BODY_BYTES - 2);
    assert_eq!(Json::of_body(&longest), Json::Array(Vec::new()));
    let longer = body(MAX_JSON_BODY_BYTES - 1);
    assert_eq!(Json::of_body(&longer), Json::String(longer.clone()));
    assert_eq!(Json::of_body("<html>"), Json::String("<html>".to_string()));
}

#[test]
fn a_list_or_an_object_takes_the_room_its_values_need() {
    let read = Json::parse(r#"{"list":[1,2,3],"object":{"a":1},"sorted":{"b":1,"2":2,"1":3}}"#);
    let entries = match read {
        Some(Json::Object(entries)) => entries,
        _ => Vec::new(),
    };
    assert_eq!((entries.len(), entries.capacity()), (3, 3));
    for (key, value) in &entries {
        let (length, room) = match value {
            Json::Array(items) => (items.len(), items.capacity()),
            Json::Object(fields) => (fields.len(), fields.capacity()),
            _ => (0, 1),
        };
        assert_eq!(room, length, "{key}");
    }
}

#[test]
fn markdown_has_a_copy_of_what_its_text_names() {
    let map = Json::Object(vec![
        entry("named", Json::String("a|b".to_string())),
        entry("left", Json::String("c".to_string())),
    ]);
    let copy = markdown_storage_map(&map, "{{named}}");
    assert!(own(&copy, "named").is_some());
    assert_eq!(own(&copy, "left"), None);
}

#[test]
fn a_reported_name_is_kept_once_when_it_is_neutralized() {
    let map = Json::Object(vec![
        entry("a <b", Json::Number(1.0)),
        entry("a <\u{2060}b", Json::Number(2.0)),
        entry("c", Json::Number(3.0)),
    ]);
    let neutralized = markdown_storage_map(&Json::Object(vec![entry("body", map)]), "{{body}}");
    let kept = Json::Object(vec![
        entry("a <\u{2060}b", Json::Number(1.0)),
        entry("c", Json::Number(3.0)),
    ]);
    assert_eq!(own(&neutralized, "body"), Some(kept));
}

#[test]
fn finds_placeholders_on_their_own_lines() {
    let found = placeholders("a {{b}} {{c\n}} {{d {{e}}");
    let inner: Vec<&str> = found.map(|found| found.inner).collect();
    assert_eq!(inner, ["b", "d {{e"]);
    assert!(placeholders("no braces").next().is_none());
}

/// As Node's search does, it takes a time in line with the text's length. One that read on to the
/// line's end from each of these would take hours.
#[test]
fn a_line_of_many_placeholders_is_read_once() {
    assert_eq!(placeholders(&"{{a}}".repeat(200_000)).count(), 200_000);
    assert_eq!(find_each_opening(&"{{#each".repeat(200_000), 0), None);
}

#[test]
fn writes_values_as_javascript_does() {
    assert_eq!(
        write_text(&Json::from(&json!({"a": [1, {"b": "x\"\n\u{1}"}], "c": {}, "d": []}))),
        "{\n  \"a\": [\n    1,\n    {\n      \"b\": \"x\\\"\\n\\u0001\"\n    }\n  ],\n  \"c\": {},\n  \"d\": []\n}"
    );
    assert_eq!(write_text(&Json::Null), "null");
    assert_eq!(pretty(&Json::Number(f64::NAN), 0), "null");
    assert_eq!(quoted("\u{8}\u{c}\r\t\\"), "\"\\b\\f\\r\\t\\\\\"");
    assert_eq!(
        own(&Json::from(&json!(1)), "x"),
        None,
        "a number has no keys of its own"
    );
    assert_eq!(
        own(&Json::String("ab".to_string()), "1"),
        Some(Json::String("b".to_string()))
    );
}

#[test]
fn reads_dates_as_node_writes_them() {
    assert_eq!(
        date_text(&json!({"_type": "DateTime", "value": "2026-01-02T03:04:05+01:00"})),
        Json::String("2026-01-02T02:04:05.000Z".to_string())
    );
    assert_eq!(
        date_text(&json!({"_type": "DateTime", "value": "not a date"})),
        Json::Null
    );
    assert_eq!(
        date_text(&json!("as written")),
        Json::String("as written".to_string())
    );
}

#[test]
fn reads_bodies_as_node_parses_them() {
    let empty = Json::Object(Vec::new());
    assert_eq!(response_body(None), empty);
    assert_eq!(response_body(Some(&json!(false))), empty);
    assert_eq!(response_body(Some(&json!(0))), empty);
    assert_eq!(response_body(Some(&json!(""))), empty);
    assert_eq!(response_body(Some(&json!("\"\""))), empty);
    assert_eq!(response_body(Some(&json!("[1]"))), Json::from(&json!([1])));
    assert_eq!(
        response_body(Some(&json!("not json"))),
        Json::String("not json".to_string())
    );
    assert_eq!(response_body(Some(&json!(7))), Json::Number(7.0));
    assert_eq!(
        response_body(Some(&json!({"a": 1}))),
        Json::from(&json!({"a": 1}))
    );
}

#[test]
fn reads_values_as_javascript_reads_them() {
    let items = vec![
        Json::Null,
        Json::Bool(true),
        Json::Number(1.0),
        Json::String("x".to_string()),
        Json::Array(Vec::new()),
        Json::Object(vec![entry("a", Json::Number(1.0))]),
    ];
    let value = Json::from(&json!([null, true, 1, "x", [], {"a": 1}]));
    assert_eq!(value, Json::Array(items.clone()));
    let truthy: Vec<bool> = items.iter().map(Json::is_truthy).collect();
    assert_eq!(truthy, [false, true, true, true, true, true]);
    assert!(!Json::Number(f64::NAN).is_truthy());
    assert!(!Json::String(String::new()).is_truthy());
    // What Node finds of each: an object's own key, an array's or a
    // string's index (in UTF-16 units) or length, nothing of the rest.
    let object = Json::from(&json!({"a": 1}));
    assert_eq!(own(&object, "a"), Some(Json::Number(1.0)));
    assert_eq!(own(&object, "b"), None);
    assert_eq!(own(&value, "length"), Some(Json::Number(6.0)));
    assert_eq!(own(&value, "1"), Some(Json::Bool(true)));
    let text = Json::String("h\u{e9}\u{1f600}".to_string());
    assert_eq!(own(&text, "length"), Some(Json::Number(4.0)));
    assert_eq!(own(&text, "1"), Some(Json::String("\u{e9}".to_string())));
    assert_eq!(own(&text, "9"), None);
    assert_eq!(own(&text, "x"), None);
    assert_eq!(own(&Json::Null, "length"), None);
    // `{}` for what JSON cannot write.
    let written = Json::Object(vec![
        entry("list", value.clone()),
        entry("none", Json::Number(f64::INFINITY)),
    ]);
    assert_eq!(
        pretty(&written, 0),
        "{\n  \"list\": [\n    null,\n    true,\n    1,\n    \"x\",\n    [],\n    {\n      \"a\": 1\n    }\n  ],\n  \"none\": null\n}"
    );
    assert_eq!(pretty(&Json::Object(Vec::new()), 0), "{}");
}

#[test]
fn says_what_it_reads_as_serde_asks() {
    let bytes: serde::de::value::BytesDeserializer<'_, serde::de::value::Error> =
        serde::de::value::BytesDeserializer::new(b"x");
    let refused = Json::deserialize(bytes)
        .err()
        .map(|error| error.to_string());
    assert!(refused.is_some_and(|message| message.contains("JSON")));
}

#[test]
fn finds_paths_as_node_finds_them() {
    let map = Json::from(&json!({
        "a.b": "short",
        "a.b.c": "long",
        "x": {"y.z": "dotted"},
        "list": [{"n": "first"}, 0, {"n": "last"}],
        "items": [0, false, "", null],
        "none": null,
    }));
    // A key holding dots: the shortest that spells the path, and nothing is in what it names.
    assert_eq!(
        deep_find(&map, "a.b"),
        Some(Json::String("short".to_string()))
    );
    assert_eq!(deep_find(&map, "a.b.c"), None);
    assert_eq!(deep_find(&Json::Null, "a.b"), None);
    assert_eq!(
        deep_find(&map, "x.y.z"),
        Some(Json::String("dotted".to_string()))
    );
    assert_eq!(
        deep_find(&map, "list[0].n"),
        Some(Json::String("first".to_string()))
    );
    assert_eq!(
        deep_find(&map, "list[last].n"),
        Some(Json::String("last".to_string()))
    );
    // An item is there whatever it is, by its number as by its key.
    for (number, item) in [
        Json::Number(0.0),
        Json::Bool(false),
        Json::String(String::new()),
        Json::Null,
    ]
    .iter()
    .enumerate()
    {
        for path in [format!("items[{number}]"), format!("items.{number}")] {
            assert_eq!(deep_find(&map, &path).as_ref(), Some(item), "{path}");
        }
    }
    assert_eq!(deep_find(&map, "items[last]"), Some(Json::Null));
    // An index that is none, a list that is not one, a path through nothing.
    assert_eq!(deep_find(&map, "items[4]"), None);
    assert_eq!(deep_find(&map, "items[0].n"), None);
    assert_eq!(deep_find(&map, "list[-1]"), None);
    assert_eq!(deep_find(&map, "list]0["), None);
    assert_eq!(deep_find(&map, "x[last]"), None);
    assert_eq!(deep_find(&map, "none.a"), None);
    assert_eq!(deep_find(&map, ".a"), None);
}

/// A loop may ask for the same long path as often as it has items, and then there is no room left.
#[test]
fn a_path_is_split_once_and_only_when_there_is_room_to_read_it() {
    let map = Json::from(&json!({ "a": { "b": 1 } }));
    let path = ValuePath::from("a.b");
    assert_eq!(path.value_in(&map, &TextRoom::of_megabytes(0)), None);
    assert!(path.parts.get().is_none());

    let room = TextRoom::of_megabytes(1);
    let found = path.value_in(&map, &room).map(Cow::into_owned);
    assert_eq!(found, Some(Json::Number(1.0)));
    let parts = path.parts.get().map(Vec::as_ptr);
    assert!(parts.is_some());
    assert!(path.value_in(&map, &room).is_some());
    assert_eq!(path.parts.get().map(Vec::as_ptr), parts);
}

/// What is read to find the names counts like the text, whether they name something or not.
#[test]
fn the_names_of_a_text_are_looked_up_within_its_room() {
    let many: serde_json::Map<String, Value> =
        (0..20_000).map(|n| (format!("k{n}"), json!(n))).collect();
    let map = Json::from(&json!({
        "many": many,
        "body": "x".repeat(200_000),
        "rows": vec![json!({"name": "disk"}); 1_000],
    }));
    let filled = |named: &str| {
        let template = format!("{{{{#each rows}}}}{{{{{named}}}}} {{{{/each}}}}");
        let room = TextRoom::of_megabytes(1);
        let text = match replace_in_place(&template, &map, &room) {
            Replaced::Whole(value) => write_text(&value),
            Replaced::Text(text) => text,
        };
        (text, room.check().is_ok())
    };
    assert_eq!(filled("name"), ("disk ".repeat(1_000), true));
    for named in ["many.k19999", "many.k", "many.a.b", "body.length", "body.5"] {
        let (text, has_room) = filled(named);
        assert!(!has_room, "{named}: {} bytes", text.len());
    }
    // Named once, each of them is there.
    for (named, value) in [
        ("many.k19999", "19999"),
        ("body.length", "200000"),
        ("body.5", "x"),
    ] {
        let text = process(Some(&format!("{{{{{named}}}}}.")), &map);
        assert_eq!(text, format!("{value}."));
    }
}

/// A loop in a loop reads what the element has before what the check has.
#[test]
fn a_loop_in_a_loop_reads_its_element_first() {
    let map = Json::from(&json!({
        "name": "check",
        "rows": [{"name": "r1", "rows": [{"x": 1}]}, {"name": "r2"}],
        "a.b": [{"x": 3}],
    }));
    let template = "{{#each rows}}{{name}}:{{#each rows}}{{x}}{{name}},{{/each}}{{#each a.b}}{{x}}{{/each}};{{/each}}";
    assert_eq!(
        process(Some(template), &map),
        "r1:1r1,3;r2:{{x}}r1,{{x}}r2,3;"
    );
}

/// What a text takes of the values it names has a limit, and the text says so.
#[test]
fn what_a_text_takes_of_its_values_has_a_limit() {
    const NOTE: &str =
        "\n\nSome values are left out here: to fill in all of them takes more than 16 MB of text.";
    // With a little room for looking its name up.
    let long = "x".repeat(1024 * 1024 - 100);
    let map = Json::from(&json!({
        "responseBody": long,
        "rows": vec![json!({"name": "disk", "sizes": [1, 2]}); 100],
    }));
    let named = |times: usize| process(Some(&"{{responseBody}}\n".repeat(times)), &map);

    assert_eq!(named(16).len(), 16 * (long.len() + 1));
    let cut = named(17);
    assert_eq!(cut.len(), 16 * (long.len() + 1) + 17 + NOTE.len());
    assert!(cut.ends_with(&format!("x\n{{{{responseBody}}}}\n{NOTE}")));

    // Loops in loops, with a million rounds between them.
    for inner in ["{{name}}", "{{#each sizes}}{{this}}{{/each}}", ""] {
        let open = "{{#each rows}}".repeat(3);
        let template = format!("{open}{inner}.{}", "{{/each}}".repeat(3));
        let text = process(Some(&template), &map);
        assert!(text.ends_with(NOTE), "{inner:?}: {} bytes", text.len());
    }
}

/// A long text that a loop goes over is copied where a template names it and nowhere else: a loop
/// in that loop may have hundreds of thousands of rounds.
#[test]
fn a_loop_over_a_long_text_copies_it_only_where_it_is_named() {
    const LONG: usize = 4 * 1024 * 1024;
    let filled = |over: &str, rounds: usize, body: &str| {
        let map = Json::from(&json!({
            "long": ["~".repeat(LONG)],
            "short": ["~"],
            "many": vec![0; rounds],
            "name": "disk",
        }));
        let template =
            format!("{{{{#each {over}}}}}{{{{#each many}}}}{body}{{{{/each}}}}.{{{{/each}}}}");
        let started = Instant::now();
        let text = process(Some(&template), &map);
        // To copy it in each round takes some twenty seconds.
        let took = started.elapsed();
        assert!(took < Duration::from_secs(5), "{template} took {took:?}");
        text
    };
    const ROUNDS: usize = 200_000;
    for (body, text) in [
        ("", ""),
        ("-", "-"),
        ("{{name}}", "disk"),
        ("{{that}}", "{{that}}"),
    ] {
        let expected = format!("{}.", text.repeat(ROUNDS));
        assert!(filled("short", ROUNDS, body) == expected, "{body:?}");
        assert!(filled("long", ROUNDS, body) == expected, "{body:?}");
    }
    // Where it is named it is there as often as there is room for it, and the text says so.
    let text = filled("long", 50_000, "{{this}}");
    assert_eq!(text.matches('~').count(), 3 * LONG);
    assert_eq!(text.matches("{{this}}").count(), 50_000 - 3);
    assert!(text.ends_with("more than 16 MB of text."));
}

#[test]
fn maps_each_checked_type_as_node_maps_it() {
    let check = json!({
        "responseBody": "{\"ok\":true}",
        "responseHeaders": {"server": "shop"},
        "responseCode": 200,
        "responseTimeInMs": 5,
        "isOnline": true,
        "failureCause": "none",
        "isTimeout": false,
        "sslResponse": {
            "commonName": "shop.example",
            "expiresAt": {"_type": "DateTime", "value": "2027-01-01T00:00:00.000Z"},
        },
    });
    let map = |monitor_type: &str| {
        let monitor = MonitorIdentity {
            id: "m".to_string(),
            name: Some("Shop".to_string()),
            description: None,
            slug: Some(String::new()),
            monitor_type: monitor_type.to_string(),
        };
        storage_map(&monitor, &check, &["{{responseBody}} {{requestBody}}"])
    };
    // Each type's own values, the series' (none) and the monitor's, but
    // never a value the monitor does not have.
    let has = |map: &Json, keys: &[&str]| keys.iter().all(|key| map.own(key).is_some());
    let identity = [
        "seriesResourceSuffix",
        "seriesResourceSummary",
        "seriesResourceBlock",
        "seriesDebugCommands",
        "monitorName",
        "monitorId",
        "monitorType",
    ];
    let website = map("Website");
    assert!(has(&website, &identity));
    assert!(has(
        &website,
        &[
            "responseBody",
            "responseHeaders",
            "responseStatusCode",
            "responseTimeInMs",
            "isOnline"
        ]
    ));
    assert_eq!(
        own(&website, "responseBody"),
        Some(Json::from(&json!({"ok": true})))
    );
    assert!(!has(&website, &["monitorDescription"]) && !has(&website, &["monitorSlug"]));
    let ping = map("Ping");
    assert!(has(
        &ping,
        &["isOnline", "responseTimeInMs", "failureCause", "isTimeout"]
    ));
    assert!(!has(&ping, &["responseBody"]));
    let certificate = map("SSL Certificate");
    assert_eq!(
        own(&certificate, "expiresAt"),
        Some(Json::String("2027-01-01T00:00:00.000Z".to_string()))
    );
    assert!(has(
        &certificate,
        &["isOnline", "commonName", "failureCause"]
    ));
    assert!(!has(&certificate, &["createdAt"]));
    let dns = map("DNS");
    assert!(has(&dns, &identity));
    assert!(has(&dns, &["isOnline", "responseTimeInMs", "failureCause"]));
    let manual = map("Manual");
    assert!(has(&manual, &identity));
    assert!(!has(&manual, &["isOnline"]));
}

#[test]
fn covers_each_loops_title_truncation_and_all_storage_map_types() {
    // 1. to_title_line: whitespace collapsing + UTF-16 truncation + high-surrogate boundary
    assert_eq!(to_title_line("  hello\t\n  world  "), "hello world");
    let long = "a".repeat(200);
    let cut = to_title_line(&long);
    assert_eq!(cut.len(), 150);
    assert!(cut.ends_with("..."));
    // Place a 2-unit emoji right across index 146..148 so end steps back before surrogate pair
    let emoji_edge = format!("{}\u{1F600}tail", "a".repeat(146));
    let cut_emoji = to_title_line(&emoji_edge);
    assert!(cut_emoji.ends_with("...") && !cut_emoji.contains('\u{FFFD}'));

    // 2. title_storage_map for Incoming Email, Exceptions, non-object maps, and other types
    let email_map = Json::from(&json!({
        "emailSubject": format!("  {}\nline2  ", "s".repeat(180)),
        "emailFrom": "a@example.com",
        "emailBody": 123
    }));
    let email_titled = title_storage_map("Incoming Email", &email_map);
    assert!(own(&email_titled, "emailSubject")
        .and_then(|v| match v {
            Json::String(s) => Some(s.ends_with("...")),
            _ => None,
        })
        .unwrap_or(false));
    assert_eq!(
        *title_storage_map("Incoming Email", &Json::Null),
        Json::Null
    );

    let exc_map = Json::from(&json!({
        "exceptions": [
            {"message": "e".repeat(180), "url": "https://example.com/very/long/url", "count": 5},
            "not-an-object"
        ],
        "other": "keep"
    }));
    let exc_titled = title_storage_map("Exceptions", &exc_map);
    assert_eq!(*title_storage_map("Exceptions", &Json::Null), Json::Null);
    assert!(exc_titled.own("exceptions").is_some());
    // A title of another type reads the values themselves.
    assert!(matches!(
        title_storage_map("Website", &email_map),
        Cow::Borrowed(map) if *map == email_map
    ));

    // 3. `{{#each}}` nested loops, scalar items (`{{this}}`), `@index`, malformed/unclosed tags, budget cap
    let monitor = MonitorIdentity {
        id: "m1".to_string(),
        name: Some("M".to_string()),
        description: Some("D".to_string()),
        slug: Some("m".to_string()),
        monitor_type: "Incoming Request".to_string(),
    };
    let req_check = json!({
        "requestBody": r#"{"groups":[{"name":"g1","tags":["t1","t2"]}],"nums":[10,20]}"#,
        "requestHeaders": {"x-a": "1"},
        "requestMethod": "POST",
        "incomingRequestReceivedAt": "2026-01-01T00:00:00Z"
    });
    let tpl = "{{#each requestBody.groups}}{{@index}}:{{name}}({{#each tags}}{{this}},{{/each}}){{/each}}|{{#each requestBody.nums}}{{this}};{{/each}}|{{#eachno_ws x}}{{/each}}|{{#each unclosed\n}}|{{#each missing}}x{{/each}}|{{#each requestBody.nums}}unclosed|{{no_close";
    let sm = storage_map(&monitor, &req_check, &[tpl]);
    let rendered = match replace_in_place(tpl, &sm, &TextRoom::of_megabytes(1)) {
        Replaced::Text(s) => s,
        Replaced::Whole(v) => write_text(&v),
    };
    assert!(rendered.contains("0:g1(t1,t2,)"), "{rendered}");
    assert!(rendered.contains("10;20;"), "{rendered}");
    assert!(is_loop_control_tag("#each items"));
    assert!(is_loop_control_tag("/each"));
    assert!(is_loop_control_tag("@index"));
    assert!(!is_loop_control_tag("#eachx"));
    assert_eq!(
        replace_placeholders_in_text("{{unclosed", false, &TextRoom::of_megabytes(1), &|_| None),
        "{{unclosed"
    );

    // 4. storage_map_before_check + all remaining storage_map monitor types
    let before = storage_map_before_check(&monitor);
    assert_eq!(
        own(&before, "monitorSlug"),
        Some(Json::String("m".to_string()))
    );

    let mk = |mt: &str, check: serde_json::Value| {
        let m = MonitorIdentity {
            id: "id".to_string(),
            name: Some("Mon".to_string()),
            description: None,
            slug: None,
            monitor_type: mt.to_string(),
        };
        storage_map(&m, &check, &["{{requestBody}} {{responseBody}}"])
    };

    // Incoming Email (onlyCheckForIncomingEmailReceivedAt=true with empty fields, and with date)
    let em_empty = mk(
        "Incoming Email",
        json!({"onlyCheckForIncomingEmailReceivedAt": true, "emailReceivedAt": "2026-01-01T00:00:00Z"}),
    );
    assert_eq!(
        own(&em_empty, "emailReceivedAt"),
        Some(Json::String(String::new()))
    );
    let em_bad_date = mk(
        "Incoming Email",
        json!({"emailSubject": "Hi", "emailReceivedAt": {"_type": "DateTime", "value": "bad"}}),
    );
    assert_eq!(
        own(&em_bad_date, "emailReceivedAt"),
        Some(Json::String(String::new()))
    );

    // Custom JavaScript Code & Synthetic Monitor (camelCase executionTimeInMs + logMessages)
    let cc = mk(
        "Custom JavaScript Code",
        json!({
            "customCodeMonitorResponse": {"executionTimeInMs": 42, "logMessages": ["ok"]}
        }),
    );
    assert_eq!(own(&cc, "executionTimeInMs"), Some(Json::Number(42.0)));
    let syn = mk(
        "Synthetic Monitor",
        json!({
            "syntheticMonitorResponse": [{"executionTimeInMs": 99, "logMessages": ["step1"], "browserType": "Chrome"}]
        }),
    );
    assert!(syn.own("syntheticResponses").is_some());

    // External Status Page (single component, multi component, componentStatuses)
    let esp1 = mk(
        "External Status Page",
        json!({
            "externalStatusPageResponse": {
                "componentName": "API",
                "componentNames": ["API", "Web"],
                "componentStatuses": [{"name": "API", "status": "degraded", "description": "slow", "groupName": "Core"}]
            }
        }),
    );
    assert_eq!(
        own(&esp1, "componentName"),
        Some(Json::String("API".to_string()))
    );
    let esp2 = mk(
        "External Status Page",
        json!({
            "externalStatusPageResponse": {
                "componentNames": ["Auth", "Billing"]
            }
        }),
    );
    assert_eq!(
        own(&esp2, "componentName"),
        Some(Json::String("Auth, Billing".to_string()))
    );
    let esp3 = mk(
        "External Status Page",
        json!({
            "externalStatusPageResponse": {
                "componentName": "Solo"
            }
        }),
    );
    assert_eq!(
        own(&esp3, "componentNames"),
        Some(Json::Array(vec![Json::String("Solo".to_string())]))
    );

    // Exceptions
    let exc = mk(
        "Exceptions",
        json!({"exceptionCount": 3, "exceptions": [{"message": "boom"}]}),
    );
    assert_eq!(own(&exc, "exceptionCount"), Some(Json::Number(3.0)));

    // Network Device: tables (skip empty key), systemInfo overwrite, SNMP traps (rising + falling RMON, interface OID, non-string value)
    let nd = mk(
        "Network Device",
        json!({
            "isOnline": true,
            "snmpResponse": {
                "tables": [
                    {"key": ""},
                    {
                        "key": "vpn",
                        "name": "VPN Tunnels",
                        "columns": [{"oid": "1.2.3", "name": "Status"}, {"oid": "1.2.4", "name": "TX Power (dBm)"}, {"oid": "1.2.5", "name": "%"}],
                        "rows": [
                            {"index": "1", "label": "Berlin", "cells": {
                                "1.2.3": {"raw": 1, "display": "up", "numeric": 1, "isHealthy": true},
                                "1.2.4": {"raw": -20, "display": "-20", "numeric": -20},
                                "1.2.5": {"raw": null, "display": ""}
                            }},
                            {"index": "2", "label": "Paris", "cells": {"1.2.3": {"raw": 0, "display": "down", "numeric": 0, "isHealthy": false}}}
                        ]
                    },
                    {"key": "fans", "name": "Fans", "columns": [], "rows": [], "failureCause": "Request timed out"}
                ],
                "systemInfo": {"sysName": "sw-1", "sysLocation": "dc1"}
            },
            "snmpTrapResponse": {
                "trapOid": "1.3.6.1.2.1.16.0.1",
                "sourceIpAddress": "10.0.0.2",
                "varbinds": [
                    {"oid": "1.3.6.1.2.1.2.2.1.2.1", "value": "eth0"},
                    {"oid": "1.3.6.1.2.1.16.3.1.1.3.1", "value": "ifInErrors"},
                    {"oid": "1.3.6.1.2.1.16.3.1.1.5.1", "value": 999},
                    {"oid": "1.3.6.1.2.1.16.3.1.1.7.1", "value": 500}
                ]
            }
        }),
    );
    let title = "{{tables.vpn.unhealthyRowCount}} of {{tables.vpn.rowCount}} in {{tables.vpn.name}}: \
                 {{tables.vpn.unhealthyRows.0.name}} ({{tables.vpn.unhealthyRows.0.index}}) is \
                 {{tables.vpn.unhealthyRows.0.values.status}}, {{tables.vpn.rows.0.name}} \
                 {{tables.vpn.rows.0.values.status}} with {{tables.vpn.rows.0.values.tx_power_dbm}}; \
                 {{tables.fans.rowCount}} fans: {{tables.fans.failureCause}}";
    assert_eq!(
        render_text(Some(title), &nd).text,
        "1 of 2 in VPN Tunnels: Paris (2) is down, Berlin up with -20; 0 fans: Request timed out"
    );
    assert_eq!(
        own(&nd, "trapAlarmDirection"),
        Some(Json::String("rising".to_string()))
    );
    assert_eq!(
        own(&nd, "trapInterface"),
        Some(Json::String("eth0".to_string()))
    );
    let nd_fall = mk(
        "Network Device",
        json!({
            "snmpTrapResponse": {"trapOid": "1.3.6.1.2.1.16.0.2", "varbinds": []}
        }),
    );
    assert_eq!(
        own(&nd_fall, "trapAlarmDirection"),
        Some(Json::String("falling".to_string()))
    );

    // Probe Status: 0 probes, 1 behind (monitors+devices / devices only / monitors only), 2 connected + 1/2 behind, 1 connected, 2 connected, 1/2 disconnected, fallback counts
    for (payload, expect) in [
        (json!({"probes": []}), "watches no probe"),
        (
            json!({"probes": [{"probeName": "P1", "isConnected": true, "isBehind": true, "behindOn": ["MonitorChecks", "DevicePolls"], "lastAliveAt": "2026-01-01T00:00:00Z"}]}),
            "monitors and network devices",
        ),
        (
            json!({"probes": [{"probeName": "P1", "isConnected": true, "isBehind": true, "behindOn": ["DevicePolls"]}]}),
            "network devices are polled",
        ),
        (
            json!({"probes": [{"probeName": "P1", "isConnected": true, "isBehind": true, "behindOn": ["MonitorChecks"]}]}),
            "monitors are checked",
        ),
        (
            json!({"probes": [{"probeName": "P1", "isConnected": true, "isBehind": true}, {"probeName": "P2", "isConnected": true}]}),
            "All 2 probes are connected; 1 is behind",
        ),
        (
            json!({"probes": [{"probeName": "P1", "isConnected": true, "isBehind": true}, {"probeName": "P2", "isConnected": true, "isBehind": true}]}),
            "2 are behind",
        ),
        (
            json!({"probes": [{"probeName": "P1", "isConnected": true}]}),
            "P1 is connected.",
        ),
        (
            json!({"probes": [{"probeName": "P1", "isConnected": true}, {"probeName": "P2", "isConnected": true}]}),
            "All 2 probes are connected.",
        ),
        (
            json!({"probes": [{"probeName": "P1", "isConnected": false}]}),
            "P1 is disconnected.",
        ),
        (
            json!({"probes": [{"probeName": "P1", "isConnected": false}, {"probeName": "P2", "isConnected": true}]}),
            "1 of 2 probes is disconnected",
        ),
        (
            json!({"probes": [], "connectedProbesCount": 2, "disconnectedProbesCount": 0, "probesBehindCount": 0}),
            "All 2 probes are connected.",
        ),
    ] {
        let ps = mk("Probe Status", payload);
        let summary = match own(&ps, "probeStatusSummary") {
            Some(Json::String(s)) => s,
            other => format!("{other:?}"),
        };
        assert!(summary.contains(expect), "{expect} vs {summary}");
    }
}

/// Issue #17687: "Port monitor: {{trapAlarmCounter}} {{trapAlarmDirection}} on {{trapInterface}}"
/// was sent as "Port monitor:   on " for the alarm of a 64-bit counter, and with an OID, the wrong
/// threshold and no port for that of a 32-bit one.
#[test]
fn the_title_of_a_trap_names_its_counter_and_its_port() {
    let told = |title: &str, trap: Value| {
        let check = json!({ "snmpTrapResponse": trap });
        let monitor = MonitorIdentity {
            monitor_type: "Network Device".to_string(),
            ..MonitorIdentity::default()
        };
        render_text(Some(title), &storage_map(&monitor, &check, &[title])).text
    };
    let title = "{{trapAlarmCounter}} {{trapAlarmDirection}} on {{trapInterface}}: \
                 {{trapAlarmValue}} past {{trapAlarmThreshold}}";
    let varbinds = |table: &str, columns: &[(u8, &str)]| -> Vec<Value> {
        let varbind = |(column, value): &(u8, &str)| json!({ "oid": format!("{table}.{column}.4"), "value": value });
        columns.iter().map(varbind).collect()
    };
    let credit_loss = [
        (3, "1.3.6.1.4.1.9.9.289.1.2.1.1.37.16793600"),
        (5, "3"),
        (8, "1"),
        (9, "0"),
    ];
    assert_eq!(
        told(
            title,
            json!({
                "trapOid": "1.3.6.1.2.1.16.29.2.0.1",
                "varbinds": varbinds("1.3.6.1.2.1.16.29.1.1.1.1", &credit_loss),
            })
        ),
        "Credit loss rising on fc1/5: 3 past 1"
    );
    let discards = [
        (3, "1.3.6.1.4.1.9.9.289.1.2.1.1.35.16793600"),
        (5, "2"),
        (11, "7"),
        (12, "1"),
    ];
    assert_eq!(
        told(
            title,
            json!({
                "trapOid": "1.3.6.1.4.1.9.10.93.2.0.2",
                "varbinds": varbinds("1.3.6.1.4.1.9.10.93.1.1.1.1", &discards),
                "interfaceName": "esx13-hba0",
            })
        ),
        "Timeout discards falling on esx13-hba0: 2 past 4294967303"
    );
    let errors = [
        (3, "1.3.6.1.2.1.2.2.1.14.10101"),
        (5, "2"),
        (7, "100"),
        (8, "5"),
    ];
    assert_eq!(
        told(
            title,
            json!({
                "trapOid": "1.3.6.1.2.1.16.0.2",
                "varbinds": varbinds("1.3.6.1.2.1.16.3.1.1", &errors),
            })
        ),
        "Inbound errors falling on ifIndex 10101: 2 past 5"
    );
    // A link trap with the index of its port alone, of a device that was never walked.
    let link_down = json!({
        "trapOid": "1.3.6.1.6.3.1.1.5.3",
        "varbinds": [{ "oid": "1.3.6.1.2.1.2.2.1.1.10101", "value": "10101" }],
    });
    let title = "Link down: {{trapInterface}}{{trapAlarmCounter}}";
    assert_eq!(told(title, link_down), "Link down: ifIndex 10101");
}

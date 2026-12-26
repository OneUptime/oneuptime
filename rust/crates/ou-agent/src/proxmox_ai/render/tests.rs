//! How the API's data is printed (Node's `renderProxmoxData`).

use super::*;
use serde_json::json;

fn printed(data: &str, format: ProxmoxOutputFormat) -> String {
    let data = js_json::parse(data).unwrap_or_default();
    let mut is_secret_name = |name: &str| ["password", "encryption-key"].contains(&name);
    let rendered = render(&data, format, 100_000, &mut is_secret_name);
    assert_eq!(rendered.omitted, 0);
    rendered.text
}

#[test]
fn a_column_or_an_entry_that_is_a_secrets_is_masked_in_a_table() {
    let storages = r#"[{"storage":"pbs","type":"pbs","password":"s3cret","encryption-key":"k"},{"storage":"local","type":"dir"}]"#;
    let table = [
        "type  encryption-key  password    storage",
        "pbs   [redacted]      [redacted]  pbs",
        "dir                               local",
    ];
    assert_eq!(
        printed(storages, ProxmoxOutputFormat::Text),
        table.join("\n")
    );
    let pending = r#"[{"key":"password","value":"old","pending":"new"},{"key":"cores","value":2,"pending":4}]"#;
    let table = [
        "key       pending     value",
        "password  [redacted]  [redacted]",
        "cores     4           2",
    ];
    assert_eq!(
        printed(pending, ProxmoxOutputFormat::Text),
        table.join("\n")
    );
}

#[test]
fn a_value_on_its_own_is_itself_and_a_list_of_them_has_one_on_each_line() {
    for (data, format, text) in [
        (
            r#"["a",1,true,null]"#,
            ProxmoxOutputFormat::Text,
            "a\n1\ntrue\n",
        ),
        (r#""UPID:pve1:""#, ProxmoxOutputFormat::Text, "UPID:pve1:"),
        ("null", ProxmoxOutputFormat::Text, ""),
        ("[]", ProxmoxOutputFormat::Text, ""),
        ("null", ProxmoxOutputFormat::JsonPretty, "null"),
        ("[]", ProxmoxOutputFormat::JsonPretty, "[]"),
        ("{}", ProxmoxOutputFormat::Json, "{}"),
        // A line break in a value would break the lines the redactor reads.
        (
            r#"["a\nb","c\u0000d"]"#,
            ProxmoxOutputFormat::Text,
            "\"a\\nb\"\n\"c\\u0000d\"",
        ),
    ] {
        assert_eq!(printed(data, format), text, "{data}");
    }
}

#[test]
fn json_is_what_javascript_writes_with_the_fields_in_the_apis_order() {
    let data = r#"{"d":{"e":null,"f":[]},"a":[1,{"b":"c"}],"g":"h"}"#;
    assert_eq!(printed(data, ProxmoxOutputFormat::Json), data);
    let whole = js_json::parse(data).map(|data| js_json::stringify_indented(&data));
    assert_eq!(Some(printed(data, ProxmoxOutputFormat::JsonPretty)), whole);
    let list = r#"[{"id":"qemu/101","tags":["infra","dns"]},{"id":"lxc/200"}]"#;
    assert_eq!(printed(list, ProxmoxOutputFormat::Json), list);
    let whole = js_json::parse(list).map(|list| js_json::stringify_indented(&list));
    assert_eq!(Some(printed(list, ProxmoxOutputFormat::JsonPretty)), whole);
}

#[test]
fn what_does_not_fit_is_left_out_by_whole_entries_and_counted() -> Result<(), serde_json::Error> {
    let entry = json!({ "n": 1, "t": "x".repeat(100) });
    let list = JsValue::Array((0..100).map(|_| JsValue::from(entry.clone())).collect());
    let fields = (0..100).map(|n| (format!("field{n}"), JsValue::from(entry.clone())));
    let object = JsValue::Object(fields.collect());
    let mut none = |_: &str| false;
    for format in [ProxmoxOutputFormat::Json, ProxmoxOutputFormat::JsonPretty] {
        let rendered = render(&list, format, 1_000, &mut none);
        let shown: Vec<serde_json::Value> = serde_json::from_str(&rendered.text)?;
        assert!((1..100).contains(&shown.len()));
        assert_eq!(shown.len() + rendered.omitted, 100);
        assert!(shown.iter().all(|shown| *shown == entry));

        let rendered = render(&object, format, 1_000, &mut none);
        let shown: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&rendered.text)?;
        assert!((1..100).contains(&shown.len()));
        assert_eq!(shown.len() + rendered.omitted, 100);
    }
    for data in [&list, &object] {
        let rendered = render(data, ProxmoxOutputFormat::Text, 1_000, &mut none);
        assert!(rendered.omitted > 0 && rendered.text.len() < 2_000);
    }
    // One entry is always shown, however long it is.
    let long = JsValue::Array(vec![JsValue::from("y".repeat(5_000))]);
    let rendered = render(&long, ProxmoxOutputFormat::Text, 1_000, &mut none);
    assert_eq!((rendered.text.len(), rendered.omitted), (5_000, 0));
    Ok(())
}

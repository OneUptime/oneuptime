//! The For Each step, as Node's `ForEach.ts` runs it: once over a list,
//! mapping each item through a template, extracting one field of each, or
//! keeping the items whose field holds a value.

use ou_config::js_json::{JsObject, JsValue};
use ou_config::{TextRoom, TextTooLong};

use crate::components::{ComponentRunOutcome, FOREACH_DEFAULT_MAX_ITEMS, FOREACH_HARD_MAX_ITEMS};
use crate::js;
use crate::json_tolerant::parse_tolerant;
use crate::step_log::StepLog;

/// `parseItemsList`: a list, JSON text holding one, or text with one item
/// per line, or per comma. None when the value cannot be a list.
fn parse_items_list(raw: Option<&JsValue>) -> Option<Vec<JsValue>> {
    let text = match raw {
        None | Some(JsValue::Null) => return Some(Vec::new()),
        Some(JsValue::Array(items)) => return Some(items.clone()),
        Some(JsValue::String(text)) => js::js_trim(text),
        Some(_) => return None,
    };
    if text.starts_with('[') {
        return match parse_tolerant(text) {
            Ok(JsValue::Array(items)) => Some(items),
            _ => None,
        };
    }
    let pieces: Vec<&str> = if text.contains('\n') {
        text.split('\n').collect()
    } else if text.contains(',') {
        text.split(',').collect()
    } else {
        vec![text]
    };
    Some(
        pieces
            .into_iter()
            .map(js::js_trim)
            .filter(|piece| !piece.is_empty())
            .map(JsValue::from)
            .collect(),
    )
}

/// A list index as JavaScript reads a property name: `0`, or digits that do
/// not start with `0`.
fn array_index(segment: &str) -> Option<usize> {
    let canonical = segment == "0"
        || (!segment.starts_with('0')
            && !segment.is_empty()
            && segment.bytes().all(|b| b.is_ascii_digit()));
    if canonical {
        segment.parse().ok()
    } else {
        None
    }
}

/// `readPathFromItem`: a dotted path into objects and lists. A list is read
/// by index, and its `length` is how many items it holds. Members objects
/// and lists inherit in JavaScript (`toString`, `map`, ...) are not data and
/// read as missing.
fn read_item_path(item: &JsValue, path: &str) -> Option<JsValue> {
    let path = js::js_trim(path);
    if path.is_empty() || path == "this" {
        return Some(item.clone());
    }
    let mut current = item;
    let mut segments = path.split('.').peekable();
    while let Some(segment) = segments.next() {
        if matches!(segment, "__proto__" | "prototype" | "constructor") {
            return None;
        }
        current = match current {
            JsValue::Object(map) => map.get(segment)?,
            // A number has no fields, so a length ends the path.
            JsValue::Array(items) if segment == "length" => {
                let length = JsValue::Number(items.len() as f64);
                return segments.peek().is_none().then_some(length);
            }
            JsValue::Array(items) => items.get(array_index(segment)?)?,
            _ => return None,
        };
    }
    Some(current.clone())
}

/// `renderItemTemplate`: each `{{ name }}` (no braces inside, something
/// between them) becomes `@index`, the item (`this`) or a path into it.
fn render_item_template(
    template: &str,
    item: &JsValue,
    index: usize,
    room: &TextRoom,
) -> Result<String, TextTooLong> {
    room.take(template.len())?;
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        let after = &rest[open + 2..];
        let inner_len = after.find(['{', '}']).unwrap_or(after.len());
        if inner_len == 0 || !after[inner_len..].starts_with("}}") {
            // Not a placeholder here; look again one character on.
            out.push_str(&rest[..=open]);
            rest = &rest[open + 1..];
            continue;
        }
        out.push_str(&rest[..open]);
        let key = js::js_trim(&after[..inner_len]);
        let text = match key {
            "@index" => index.to_string(),
            "this" => js::to_text(Some(item)),
            path => js::to_text(read_item_path(item, path).as_ref()),
        };
        room.take(text.len())?;
        out.push_str(&text);
        rest = &after[inner_len + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

/// `Number(max-items)`, floored into 1 to 1000; nothing, NaN or an infinity
/// is the default of 100.
fn max_items(raw: Option<&JsValue>) -> usize {
    let number = match raw {
        None | Some(JsValue::Null) => return FOREACH_DEFAULT_MAX_ITEMS,
        Some(value) => js::value_to_number(value),
    };
    if !number.is_finite() {
        return FOREACH_DEFAULT_MAX_ITEMS;
    }
    number.floor().clamp(1.0, FOREACH_HARD_MAX_ITEMS as f64) as usize
}

/// `value?.toString()`.
fn text_arg(args: &JsObject, key: &str) -> Option<String> {
    js::to_string_unless_null(args.get(key))
}

/// `value ? value.toString().trim() : ""`.
fn trimmed_truthy_arg(args: &JsObject, key: &str) -> String {
    js::js_trim(&js::truthy_to_string(args.get(key))).to_string()
}

fn failed(message: String) -> ComponentRunOutcome {
    let mut values = returned(Vec::new(), String::new());
    values.insert("error".to_string(), message.into());
    ComponentRunOutcome::ok("error", values)
}

fn returned(results: Vec<JsValue>, joined: String) -> JsObject {
    let count = JsValue::Number(results.len() as f64);
    let first = results.first().cloned().unwrap_or_default();
    JsObject::from([
        ("results", JsValue::Array(results)),
        ("joined", joined.into()),
        ("count", count),
        ("first", first),
    ])
}

/// Runs the For Each step.
pub(crate) fn run_for_each(
    args: &JsObject,
    logs: &mut StepLog,
    room: &TextRoom,
) -> ComponentRunOutcome {
    for_each(args, logs, room)
        .unwrap_or_else(|too_long| failed(format!("The results come to {too_long}.")))
}

/// The step, with `room` for the text of its results.
fn for_each(
    args: &JsObject,
    logs: &mut StepLog,
    room: &TextRoom,
) -> Result<ComponentRunOutcome, TextTooLong> {
    let Some(mut items) = parse_items_list(args.get("items")) else {
        let not_a_list = "Items List must be an array, JSON array, or delimited list.";
        return Ok(failed(not_a_list.to_string()));
    };

    let max_items = max_items(args.get("max-items"));
    if items.len() > max_items {
        logs.push(format!(
            "For Each truncated input list from {} to {max_items} items.",
            items.len()
        ));
        items.truncate(max_items);
    }

    let operation = text_arg(args, "operation")
        .map(|text| js::js_trim(&text).to_lowercase())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "map-template".to_string());

    let results: Vec<JsValue> = match operation.as_str() {
        "map-template" => {
            let template = text_arg(args, "template").unwrap_or_else(|| "{{this}}".to_string());
            items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    render_item_template(&template, item, index, room).map(JsValue::String)
                })
                .collect::<Result<_, _>>()?
        }
        "pluck" => {
            let field_path = trimmed_truthy_arg(args, "field-path");
            if field_path.is_empty() {
                let no_path = "Field Path is required for Extract Field.";
                return Ok(failed(no_path.to_string()));
            }
            items
                .iter()
                .filter_map(|item| read_item_path(item, &field_path))
                .collect()
        }
        "filter" => {
            let filter_field = trimmed_truthy_arg(args, "filter-field");
            let expected = text_arg(args, "filter-value").unwrap_or_default();
            items
                .into_iter()
                .filter(|item| {
                    let candidate = if filter_field.is_empty() {
                        Some(item.clone())
                    } else {
                        read_item_path(item, &filter_field)
                    };
                    js::to_text(candidate.as_ref()) == expected
                })
                .collect()
        }
        other => return Ok(failed(format!("Unsupported For Each operation: {other}"))),
    };

    let delimiter = text_arg(args, "delimiter")
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "\n".to_string());
    let joined = js::join_texts(&results, &js::unescape_delimiter(&delimiter), room)?;
    let port = if results.is_empty() {
        "empty"
    } else {
        "success"
    };
    Ok(ComponentRunOutcome::ok(port, returned(results, joined)))
}

#[cfg(test)]
mod tests {
    //! Every expected value here is what Node's ForEach step returns for the
    //! same arguments.

    use super::*;
    use serde_json::{json, Map, Value};

    /// The port taken, the values returned and the log.
    fn run(args: Value) -> (String, Value, Vec<String>) {
        let mut logs = StepLog::default();
        let args: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
        let room = TextRoom::of_megabytes(1);
        let outcome = run_for_each(&args.into(), &mut logs, &room);
        (
            outcome.execute_port,
            outcome.return_values.into(),
            logs.to_vec(),
        )
    }

    fn results(args: Value) -> Value {
        run(args).1["results"].clone()
    }

    fn joined(args: Value) -> Value {
        run(args).1["joined"].clone()
    }

    #[test]
    fn items_are_a_list_json_text_or_one_per_line_or_comma() {
        let lists = [
            (json!(["a", "b"]), json!(["a", "b"])),
            (json!("[1, 2.5, \"x\"]"), json!(["1", "2.5", "x"])),
            (json!("a\r\n\n b \nc"), json!(["a", "b", "c"])),
            (json!("a, b,,c"), json!(["a", "b", "c"])),
            (json!(" solo "), json!(["solo"])),
            // As people write a list by hand.
            (json!("['eu', 'us']"), json!(["eu", "us"])),
            (
                json!("[ // regions\n \"eu\", /* and */ 'us', ]"),
                json!(["eu", "us"]),
            ),
        ];
        for (items, expected) in lists {
            assert_eq!(results(json!({ "items": items })), expected);
        }
        let (port, values, logs) = run(json!({ "items": ["a", "b"] }));
        assert_eq!(
            (port.as_str(), values, logs),
            (
                "success",
                json!({ "results": ["a", "b"], "joined": "a\nb", "count": 2, "first": "a" }),
                vec![]
            )
        );
        for nothing in [
            json!({}),
            json!({ "items": null }),
            json!({ "items": "  " }),
        ] {
            let (port, values, _) = run(nothing);
            assert_eq!(
                (port.as_str(), values),
                (
                    "empty",
                    json!({ "results": [], "joined": "", "count": 0, "first": null })
                )
            );
        }
        for not_a_list in [
            json!("[1,"),
            json!("[eu, us]"),
            json!(5),
            json!({ "a": 1 }),
            json!(true),
        ] {
            let (port, values, _) = run(json!({ "items": not_a_list }));
            assert_eq!(port, "error");
            assert_eq!(
                values,
                json!({ "results": [], "joined": "", "count": 0, "first": null, "error": "Items List must be an array, JSON array, or delimited list." })
            );
        }
    }

    #[test]
    fn max_items_is_read_as_number_reads_it() {
        let limits = [
            (json!(2.7), 2),
            (json!("3"), 3),
            (json!(-5), 1),
            (json!(""), 1),
            (json!(true), 1),
            (json!("abc"), 5),
            (json!("0x2"), 2),
            (json!([2]), 2),
            (Value::Null, 5),
        ];
        for (limit, count) in limits {
            let (_, values, _) = run(json!({ "items": [1, 2, 3, 4, 5], "max-items": limit }));
            assert_eq!(values["count"], json!(count));
        }
        let (_, _, logs) = run(json!({ "items": [1, 2, 3, 4, 5], "max-items": 2.7 }));
        assert_eq!(logs, ["For Each truncated input list from 5 to 2 items."]);
        assert_eq!(max_items(Some(&json!(5000).into())), FOREACH_HARD_MAX_ITEMS);
        assert_eq!(
            max_items(Some(&"Infinity".into())),
            FOREACH_DEFAULT_MAX_ITEMS
        );
    }

    #[test]
    fn the_operation_is_read_as_text() {
        let pluck = json!({ "items": ["a"], "operation": "  PLUCK ", "field-path": "this" });
        assert_eq!(results(pluck), json!(["a"]));
        assert_eq!(
            results(json!({ "items": ["a"], "operation": [] })),
            json!(["a"])
        );
        for (operation, error) in [
            (json!(5), "Unsupported For Each operation: 5"),
            (json!("nope"), "Unsupported For Each operation: nope"),
        ] {
            let (port, values, _) = run(json!({ "items": ["a"], "operation": operation }));
            assert_eq!((port.as_str(), &values["error"]), ("error", &json!(error)));
        }
    }

    #[test]
    fn templates_fill_in_placeholders_as_nodes_pattern_finds_them() {
        let template = "{{@index}}:{{this}}|{{{this}}}|{{}}|{{  }}|{{a}|{{ n }}";
        assert_eq!(
            results(json!({ "items": [{ "n": 1 }], "template": template })),
            json!(["0:{\"n\":1}|{{\"n\":1}}|{{}}|{\"n\":1}|{{a}|1"])
        );
        assert_eq!(
            results(
                json!({ "items": [5.0, 1e21, true, null, { "b": [1, { "c": 2 }] }], "template": "<{{this}}>" })
            ),
            json!(["<5>", "<1e+21>", "<true>", "<>", "<{\"b\":[1,{\"c\":2}]}>"])
        );
        assert_eq!(
            results(json!({ "items": ["a"], "template": 5 })),
            json!(["5"])
        );
        assert_eq!(
            results(json!({ "items": ["a"], "template": null })),
            json!(["a"])
        );
    }

    #[test]
    fn paths_read_objects_and_lists() {
        let template = "{{user.name}} {{tags.0}} {{tags.1}} {{tags.2}} {{tags.01}} {{tags.length}} \
                        {{tags.length.x}} {{__proto__}} {{user.constructor}} {{missing.deep}} {{user.name.first}}";
        let item = json!({ "user": { "name": "ann" }, "tags": ["x", "y"] });
        assert_eq!(
            results(json!({ "items": [item], "template": template })),
            json!(["ann x y   2     "])
        );
    }

    #[test]
    fn pluck_keeps_what_each_item_holds_at_the_path() {
        let items = json!([{ "a": 1 }, { "a": null }, { "b": 2 }, [10, 20]]);
        let (_, values, _) =
            run(json!({ "items": items, "operation": "pluck", "field-path": "a" }));
        assert_eq!(
            values,
            json!({ "results": [1, null], "joined": "1\n", "count": 2, "first": 1 })
        );
        let by_index =
            json!({ "items": [[10, 20], [30]], "operation": "pluck", "field-path": " 1 " });
        assert_eq!(results(by_index), json!([20]));
        for field_path in [Value::Null, json!(0), json!("  ")] {
            let (port, values, _) = run(
                json!({ "items": [{ "a": 1 }], "operation": "pluck", "field-path": field_path }),
            );
            assert_eq!(
                (port.as_str(), &values["error"]),
                ("error", &json!("Field Path is required for Extract Field."))
            );
        }
    }

    #[test]
    fn filter_keeps_items_whose_field_reads_as_the_value() {
        let items = json!([{ "s": "open" }, { "s": "closed" }, { "s": 5.0 }, {}, { "s": null }]);
        let filter = |field: Value, value: Value| {
            results(
                json!({ "items": items, "operation": "filter", "filter-field": field, "filter-value": value }),
            )
        };
        assert_eq!(filter(json!("s"), json!("open")), json!([{ "s": "open" }]));
        assert_eq!(filter(json!(" s "), json!(5)), json!([{ "s": 5 }]));
        assert_eq!(filter(json!("s"), Value::Null), json!([{}, { "s": null }]));
        assert_eq!(filter(Value::Null, json!({ "a": 1 })), json!([]));
        let whole =
            json!({ "items": ["x", "y", { "a": 1 }], "operation": "filter", "filter-value": "y" });
        assert_eq!(results(whole), json!(["y"]));
        let (port, _, _) = run(json!({ "items": [], "operation": "filter" }));
        assert_eq!(port, "empty");
    }

    #[test]
    fn what_the_results_come_to_has_a_limit() {
        let long = "x".repeat(100_000);
        let numbers: Vec<usize> = (0..200).collect();
        let too_long = |args: Value| {
            let args = args.as_object().cloned().unwrap_or_default();
            for_each(
                &args.into(),
                &mut StepLog::default(),
                &TextRoom::of_megabytes(1),
            )
            .is_err()
        };
        // Many items in a long template, a long item many times over, and a long delimiter.
        assert!(too_long(json!({ "items": numbers, "template": long })));
        assert!(too_long(
            json!({ "items": [long], "template": "{{this}}".repeat(11) })
        ));
        assert!(too_long(json!({ "items": numbers, "delimiter": long })));
        assert!(!too_long(json!({ "items": [long, long] })));
    }

    #[test]
    fn the_delimiter_joins_the_results() {
        let delimiters = [
            (json!("|"), "a|b"),
            (json!("\\t-\\n-\\r"), "a\t-\n-\rb"),
            (json!(""), "a\nb"),
            (Value::Null, "a\nb"),
            (json!(0), "a0b"),
        ];
        for (delimiter, expected) in delimiters {
            assert_eq!(
                joined(json!({ "items": ["a", "b"], "delimiter": delimiter })),
                json!(expected)
            );
        }
    }
}

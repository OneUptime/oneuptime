//! Handlebars pinned to Node's: every case of
//! `tests/fixtures/node_handlebars/cases.json` was rendered by the `handlebars`
//! package Node's notification service renders its emails with (4.7.10), with the
//! test helpers below registered in both. The output must be the same bytes; an
//! error must be an error, in Handlebars' words where Handlebars raised it (not
//! for its parser's errors, which it words with its grammar tables, nor for what
//! JavaScript throws).

use ou_notifications::handlebars::{
    js_to_number, render, HandlebarsError, HelperCall, Helpers, JsValue, Template,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    handlebars_version: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    template: String,
    context: Value,
    partials: BTreeMap<String, String>,
    output: Option<String>,
    error: Option<String>,
    exception: Option<bool>,
}

/// The helpers `ab85-gen-handlebars.js` registers, as it writes them.
struct TestHelpers;

impl Helpers for TestHelpers {
    fn has(&self, name: &str) -> bool {
        matches!(
            name,
            "upper"
                | "safe"
                | "join"
                | "hashKeys"
                | "wrap"
                | "typeOf"
                | "ret"
                | "ctxOf"
                | "counter"
                | "num"
                | "eq"
                | "inv"
        )
    }

    fn call<'a>(
        &self,
        name: &str,
        call: &HelperCall<'a, '_>,
    ) -> Result<JsValue<'a>, HandlebarsError> {
        match name {
            // A helper called without parameters is handed its options first.
            "upper" if call.params().is_empty() => Ok(JsValue::string("[OBJECT OBJECT]")),
            "upper" => Ok(JsValue::string(call.param(0).to_js_string().to_uppercase())),
            "safe" => Ok(JsValue::safe(call.param(0).to_js_string())),
            "join" => Ok(JsValue::string(
                call.params()
                    .iter()
                    .map(JsValue::to_js_string)
                    .collect::<Vec<_>>()
                    .join("|"),
            )),
            "hashKeys" => Ok(JsValue::string(
                call.hash()
                    .iter()
                    .map(|(key, value)| format!("{key}={}", value.to_js_string()))
                    .collect::<Vec<_>>()
                    .join(","),
            )),
            "wrap" => Ok(JsValue::string(format!(
                "[{}|{}]",
                call.render_block(call.this())?,
                call.render_inverse(call.this())?
            ))),
            "typeOf" => Ok(JsValue::string(call.param(0).type_of())),
            "ret" => Ok(call.param(0)),
            "ctxOf" => Ok(JsValue::string(call.render_block(call.param(0))?)),
            "num" => Ok(JsValue::number(js_to_number(&call.param(0)))),
            "eq" => Ok(JsValue::boolean(
                call.param(0).strict_equals(&call.param(1)),
            )),
            "inv" => Ok(JsValue::string(call.render_inverse(call.this())?)),
            "counter" => {
                let slot = match call.data_slot("counter") {
                    Some(slot) => slot,
                    None => {
                        let slot = Rc::new(RefCell::new(json!({ "n": 0 })));
                        call.set_data_slot("counter", Rc::clone(&slot));
                        slot
                    }
                };
                let mut counter = slot.borrow_mut();
                let n = counter.get("n").and_then(Value::as_f64).unwrap_or(0.0) + 1.0;
                if let Some(object) = counter.as_object_mut() {
                    object.insert("n".to_string(), json!(n));
                }
                Ok(JsValue::number(n))
            }
            _ => Err(HandlebarsError::new(format!("Missing helper: \"{name}\""))),
        }
    }
}

/// What a case renders to here, or the error it raises.
fn render_case(case: &Case) -> Result<String, HandlebarsError> {
    let mut partials = BTreeMap::new();
    for (name, source) in &case.partials {
        partials.insert(name.clone(), Template::compile(source)?);
    }
    let template = Template::compile(&case.template)?;
    render(&template, &case.context, &partials, &TestHelpers)
}

/// Whether Node's error for a case is one this port words as Node does.
fn worded_as_node(case: &Case) -> bool {
    case.exception == Some(true)
        && case
            .error
            .as_deref()
            .is_some_and(|error| !error.starts_with("Parse error"))
}

#[test]
fn templates_render_as_nodes_handlebars_renders_them() -> TestResult {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_handlebars/cases.json"
    );
    let fixture: Fixture = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    assert_eq!(fixture.handlebars_version, "4.7.10");
    assert!(fixture.cases.len() > 200);
    let mut differences = Vec::new();
    for case in &fixture.cases {
        let rendered = render_case(case);
        match (&case.output, &case.error, rendered) {
            (Some(expected), _, Ok(actual)) if *expected == actual => {}
            (Some(expected), _, actual) => differences.push(format!(
                "{}: Node rendered {expected:?}, this {actual:?}",
                case.name
            )),
            (None, Some(expected), Err(actual)) => {
                if worded_as_node(case) && actual.message() != expected {
                    differences.push(format!(
                        "{}: Node raised {expected:?}, this {:?}",
                        case.name,
                        actual.message()
                    ));
                }
            }
            (None, expected, actual) => differences.push(format!(
                "{}: Node raised {expected:?}, this {actual:?}",
                case.name
            )),
        }
    }
    if differences.is_empty() {
        Ok(())
    } else {
        Err(differences.join("\n").into())
    }
}

/// What OneUptime's templates never use is refused, with an error that says so,
/// rather than rendered other than Node renders it.
#[test]
fn what_the_templates_never_use_is_refused() -> TestResult {
    let refused = [
        ("{{{{raw}}}} {{x}} {{{{/raw}}}}", "Raw blocks"),
        ("{{#> layout}}x{{/layout}}", "Partial blocks"),
        (
            "{{#each items as |item|}}{{item}}{{/each}}",
            "Block parameters",
        ),
        ("{{*decorate}}", "Decorators"),
        (
            "{{#*decorate}}x{{/decorate}}",
            "Decorators other than inline",
        ),
        ("{{> (partialName)}}", "Partials named by a sub-expression"),
    ];
    for (template, what) in refused {
        let rendered = Template::compile(template)
            .and_then(|template| render(&template, &json!({}), &BTreeMap::new(), &TestHelpers));
        let Err(error) = rendered else {
            return Err(format!("{template:?} rendered").into());
        };
        assert_eq!(
            error.message(),
            format!("{what} are not supported in OneUptime's email templates"),
            "{template:?}"
        );
        assert_eq!(error.to_string(), error.message());
    }
    Ok(())
}

/// A helper's call, in a log, shows what the helper was called with.
#[test]
fn a_helper_call_shows_what_it_was_called_with() -> TestResult {
    struct Shows(RefCell<String>);

    impl Helpers for Shows {
        fn has(&self, name: &str) -> bool {
            name == "show"
        }

        fn call<'a>(
            &self,
            _: &str,
            call: &HelperCall<'a, '_>,
        ) -> Result<JsValue<'a>, HandlebarsError> {
            *self.0.borrow_mut() = format!("{call:?}");
            Ok(JsValue::Undefined)
        }
    }

    let shows = Shows(RefCell::new(String::new()));
    let template = Template::compile("{{#show 1 a=\"x\"}}{{/show}}")?;
    render(&template, &json!({}), &BTreeMap::new(), &shows)?;
    let shown = shows.0.borrow();
    assert!(
        shown.starts_with("HelperCall { name: \"show\", params: ["),
        "{shown}"
    );
    assert!(shown.contains("hash: [(\"a\", "), "{shown}");
    assert!(shown.ends_with("is_block: true, .. }"), "{shown}");
    Ok(())
}

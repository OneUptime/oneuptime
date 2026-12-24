//! A sender's own email text that nests blocks, `else if`s or expressions without end: refused in
//! words, not followed a step of the thread's stack for every level.

use ou_notifications::email_templates::render_email_text;
use ou_testkit::on_a_server_thread;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Far more levels than a thread's stack has room for: a text of about a megabyte.
const DEEP: usize = 60_000;

/// What the refusal of a text nested too deeply says.
const TOO_DEEP: &str = "This text nests its blocks and expressions too deeply";

/// `text` rendered on a server's thread with an incident to name, or why it was refused.
fn rendered(text: String) -> std::io::Result<Result<String, String>> {
    on_a_server_thread(move || {
        render_email_text(&text, &json!({"incident": "Checkout is down"}))
            .map_err(|error| error.to_string())
    })
}

/// `inner` between `count` of `open` and as many of `close`.
fn within(open: &str, count: usize, inner: &str, close: &str) -> String {
    format!("{}{inner}{}", open.repeat(count), close.repeat(count))
}

#[test]
fn blocks_in_blocks_without_end_are_refused() -> TestResult {
    let text = within("{{#if incident}}", DEEP, "{{incident}}", "{{/if}}");
    let refused = rendered(text)?.err().ok_or("the text was rendered")?;
    assert!(refused.contains(TOO_DEEP), "{refused}");
    Ok(())
}

#[test]
fn else_ifs_without_end_are_refused() -> TestResult {
    let links = "{{else if other}}".repeat(DEEP);
    let refused = rendered(format!("{{{{#if other}}}}{links}{{{{/if}}}}"))?
        .err()
        .ok_or("the text was rendered")?;
    assert!(refused.contains(TOO_DEEP), "{refused}");
    Ok(())
}

#[test]
fn expressions_in_expressions_without_end_are_refused() -> TestResult {
    let inner = within("(concat ", DEEP, "incident", ")");
    let refused = rendered(format!("{{{{concat {inner}}}}}"))?
        .err()
        .ok_or("the text was rendered")?;
    assert!(refused.contains(TOO_DEEP), "{refused}");
    Ok(())
}

#[test]
fn a_text_nested_far_deeper_than_people_write_is_rendered() -> TestResult {
    let blocks = within("{{#if incident}}", 60, "{{incident}}", "{{/if}}");
    assert_eq!(rendered(blocks)??, "Checkout is down");

    let links = "{{else if other}}".repeat(60);
    let chain = format!("{{{{#if other}}}}{links}{{{{else}}}}{{{{incident}}}}{{{{/if}}}}");
    assert_eq!(rendered(chain)??, "Checkout is down");

    let expressions = within("(concat ", 60, "incident", ")");
    assert_eq!(
        rendered(format!("{{{{concat {expressions}}}}}"))??,
        "Checkout is down"
    );
    Ok(())
}

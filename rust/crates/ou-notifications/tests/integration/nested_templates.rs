//! A sender's own email text that nests blocks, `else if`s or expressions without end, or that
//! grows without end: refused in words.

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

/// What an email's own text comes to with its values has a limit, however it grows.
#[test]
fn a_text_that_grows_without_end_is_refused() {
    let long = "x".repeat(1024 * 1024);
    let values = json!({
        "long": long,
        "lines": "\n".repeat(200_000),
        "rows": vec![json!({"name": "disk"}); 1_000],
    });
    let rendered = |text: &str| {
        render_email_text(text, &values)
            .map(|text| text.len())
            .map_err(|error| error.to_string())
    };
    assert_eq!(rendered(&"{{long}}".repeat(15)), Ok(15 * long.len()));

    let loops = within("{{#each @root.rows}}", 2, "{{name}}", "{{/each}}");
    // Each partial hands the next one its text twice.
    let mut doubled = "{{> twice0 text=long}}".to_string();
    for level in 0..5 {
        let next = level + 1;
        doubled += &format!(
            "{{{{#*inline \"twice{level}\"}}}}{{{{> twice{next} text=(concat text text)}}}}{{{{/inline}}}}"
        );
    }
    doubled += "{{#*inline \"twice5\"}}{{text.length}}{{/inline}}";
    let indented = format!(
        "{{{{#*inline \"lines\"}}}}{{{{{{lines}}}}}}{{{{/inline}}}}\n{}{{{{> lines}}}}\n",
        " ".repeat(100)
    );
    let grown = ["{{long}}".repeat(17), loops, doubled, indented].map(|text| rendered(&text));
    let refused = "With its values, this email is more than 16 MB of text".to_string();
    assert_eq!(grown, [(); 4].map(|()| Err(refused.clone())));
}

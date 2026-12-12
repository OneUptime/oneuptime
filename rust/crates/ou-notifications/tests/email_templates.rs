//! The email template engine: OneUptime's Handlebars helpers (`ifCond`, `concat`,
//! `t`, `emailStart`, `emailEnd`) as Minijinja functions, and template errors.

use ou_notifications::email::{EmailError, EmailTemplateEngine};
use serde_json::json;
use std::collections::HashMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Renders `source` with the default engine and a few variables.
fn render(source: &str) -> Result<String, EmailError> {
    let vars = json!({ "yes": true, "no": false, "n": 3, "name": "Ada" });
    let (html, _) = EmailTemplateEngine::default().render(source, &vars, None)?;
    Ok(html)
}

/// Whether `condition` holds, as an `{% if %}` in a template reads it.
fn holds(condition: &str) -> Result<bool, EmailError> {
    let html = render(&format!(
        "{{% if {condition} %}}yes{{% else %}}no{{% endif %}}"
    ))?;
    Ok(html == "yes")
}

#[test]
fn if_cond_and_requires_both_sides_true() -> TestResult {
    assert!(holds("ifCond(yes, '&&', yes)")?);
    assert!(!holds("ifCond(yes, '&&', no)")?);
    Ok(())
}

#[test]
fn if_cond_or_requires_one_side_true() -> TestResult {
    assert!(holds("ifCond(no, '||', yes)")?);
    assert!(!holds("ifCond(no, '||', no)")?);
    Ok(())
}

#[test]
fn if_cond_is_false_for_an_operator_it_does_not_know() -> TestResult {
    // Node's `ifCond` falls through to `options.inverse` for any other operator.
    assert!(!holds("ifCond(n, 'contains', n)")?);
    Ok(())
}

#[test]
fn if_cond_is_false_without_a_value_to_compare() -> TestResult {
    assert!(holds("ifCond(n, n)")?);
    assert!(!holds("ifCond(n)")?);
    assert!(!holds("ifCond(n, '==', n, n)")?);
    Ok(())
}

#[test]
fn concat_writes_none_and_undefined_parts_as_nothing() -> TestResult {
    // Node's `concat` helper skips null and undefined arguments.
    assert_eq!(
        render("{{ concat('a', none, missing, 1, name) }}")?,
        "a1Ada"
    );
    Ok(())
}

#[test]
fn t_fills_placeholders_from_a_map_only() -> TestResult {
    let mut engine = EmailTemplateEngine::new();
    engine.add_locale(
        "de",
        HashMap::from([("greeting".to_owned(), "Hallo {{name}}!".to_owned())]),
    );
    let vars = json!({ "name": "Ada" });
    let (filled, _) = engine.render("{{ t('greeting', {'name': name}) }}", &vars, Some("de"))?;
    assert_eq!(filled, "Hallo Ada!");
    // A number has no names to fill, so the text keeps its placeholder.
    let (kept, _) = engine.render("{{ t('greeting', 5) }}", &vars, Some("de"))?;
    assert_eq!(kept, "Hallo {{name}}!");
    // A key without a translation is its own text.
    let (untranslated, _) = engine.render("{{ t('Welcome') }}", &vars, Some("de"))?;
    assert_eq!(untranslated, "Welcome");
    Ok(())
}

#[test]
fn email_start_without_a_name_says_oneuptime() -> TestResult {
    for source in ["{{ emailStart() }}", "{{ emailStart('   ') }}"] {
        let html = render(source)?;
        assert!(html.contains(r#"alt="OneUptime""#), "{html}");
        assert!(html.contains(r#"<span aria-hidden="true">OneUptime</span>"#));
    }
    Ok(())
}

#[test]
fn email_start_without_the_logo_writes_the_name_only() -> TestResult {
    let html = render("{{ emailStart('Acme & Co', false) }}")?;
    assert!(html.contains("<header><span>Acme &amp; Co</span></header><main>"));
    assert!(!html.contains("<img"));
    Ok(())
}

#[test]
fn email_end_writes_its_footer_or_the_default() -> TestResult {
    assert!(render("{{ emailEnd('Sent by <Acme>') }}")?
        .contains("<footer><p>Sent by &lt;Acme&gt;</p></footer>"));
    for source in ["{{ emailEnd() }}", "{{ emailEnd('  ') }}"] {
        assert!(render(source)?.contains("<footer><p>Powered by OneUptime</p></footer>"));
    }
    Ok(())
}

#[test]
fn a_template_that_does_not_parse_is_a_template_error() {
    let err = render("{{ unclosed");
    assert!(
        matches!(&err, Err(EmailError::Template(msg)) if msg.contains("syntax error")),
        "{err:?}"
    );
}

#[test]
fn a_template_that_fails_to_render_is_a_template_error() {
    let err = render("{{ noSuchHelper() }}");
    assert!(
        matches!(&err, Err(EmailError::Template(msg)) if msg.contains("unknown function")),
        "{err:?}"
    );
}

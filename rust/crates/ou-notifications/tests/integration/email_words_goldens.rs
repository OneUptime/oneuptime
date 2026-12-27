//! Node's email words and helpers, called directly, pinned (`fixtures/node_email_templates/words.json`,
//! written by Node's own `getServerTranslator("en", { readByAPerson: true })`, `NoBreakSpaces`,
//! `ReadingDirection`, `HtmlMarkup`, `EmailLanguage`, `EmailBranding`, `EmailServerKind`,
//! `EmailSize.getRecordLink`, `ProductBrandingUtil` and the Handlebars the notification service
//! registers its helpers on).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ou_markdown::email::EmailLogo;
use ou_notifications::email_templates::{
    email_branding_variables, email_server_kind_variables, record_link, replace_product_name,
    with_branded_subject, EmailBranding, EmailHelpers, EmailPartials, EMAIL_HELPERS,
};
use ou_notifications::email_words::{
    email_html_value, email_value_direction, format_number, mailto_href, remove_html_markup,
    replace_html_markup, set_apart_in_sentence, template_around,
    text_reading_direction_by_most_letters, translate_plural, translate_template, translate_text,
    with_duration_words_held, with_meaning_key_as_its_word, with_numbers_kept_with_units,
    WordValue, WordValues, MEANING_KEYS,
};
use ou_notifications::handlebars::{render, Template};
use serde_json::{json, Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WORDS: &str = include_str!("../fixtures/node_email_templates/words.json");
const LOGO_PLACEHOLDER: &str = "{{ONEUPTIME_LOGO_DATA_URL}}";

fn words() -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(WORDS)?)
}

fn cases<'v>(fixture: &'v Value, name: &str) -> Result<&'v Vec<Value>, Box<dyn std::error::Error>> {
    let cases = fixture[name].as_array().ok_or(format!("no {name}"))?;
    assert!(!cases.is_empty(), "{name} has no cases");
    Ok(cases)
}

fn text<'v>(case: &'v Value, field: &str) -> Result<&'v str, Box<dyn std::error::Error>> {
    Ok(case[field].as_str().ok_or(format!("{field} of {case}"))?)
}

/// A JSON number, or a number as JavaScript writes it (`String(value)`), read back to
/// the same number.
fn number(value: &Value) -> Result<f64, Box<dyn std::error::Error>> {
    match value {
        Value::Number(number) => Ok(number.as_f64().ok_or("number")?),
        Value::String(text) => Ok(match text.as_str() {
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            "NaN" => f64::NAN,
            written => written.parse()?,
        }),
        other => Err(format!("not a number: {other}").into()),
    }
}

/// A sentence's values as the email helpers pass them.
fn word_values(values: &Value) -> Result<WordValues, Box<dyn std::error::Error>> {
    let object = values.as_object().ok_or("values")?;
    object
        .iter()
        .map(|(name, value)| {
            let value = match value {
                Value::Number(_) => WordValue::Number(number(value)?),
                Value::String(text) => WordValue::Text(text.clone()),
                other => return Err(format!("value {other}").into()),
            };
            Ok((name.clone(), value))
        })
        .collect()
}

#[test]
fn registered_helpers_and_meaning_keys_are_nodes() -> TestResult {
    let fixture = words()?;
    let node: Vec<&str> = cases(&fixture, "registeredHelpers")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut ours = EMAIL_HELPERS.to_vec();
    ours.sort_unstable();
    assert_eq!(ours, node);
    let keys: Vec<&str> = cases(&fixture, "meaningKeys")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(MEANING_KEYS.to_vec(), keys);
    for key in MEANING_KEYS {
        let word = with_meaning_key_as_its_word(key);
        assert!(word.len() < key.len() && key.starts_with(word), "{key}");
    }
    assert_eq!(with_meaning_key_as_its_word("Open"), "Open");
    Ok(())
}

#[test]
fn texts_templates_and_plurals_are_written_as_nodes() -> TestResult {
    let fixture = words()?;
    for case in cases(&fixture, "texts")? {
        assert_eq!(
            translate_text(text(case, "text")?),
            text(case, "output")?,
            "{case}"
        );
    }
    for case in cases(&fixture, "templates")? {
        let values = word_values(&case["values"])?;
        assert_eq!(
            translate_template(text(case, "template")?, &values),
            text(case, "output")?,
            "{case}"
        );
    }
    for case in cases(&fixture, "plurals")? {
        let values = word_values(&case["values"])?;
        assert_eq!(
            translate_plural(
                text(case, "one")?,
                text(case, "other")?,
                number(&case["count"])?,
                &values
            ),
            text(case, "output")?,
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn numbers_are_written_as_english_writes_them() -> TestResult {
    let fixture = words()?;
    for case in cases(&fixture, "numbers")? {
        let mut value = number(&case["value"])?;
        if case["negativeZero"] == Value::Bool(true) {
            value = -0.0;
        }
        assert_eq!(format_number(value), text(case, "output")?, "{case}");
    }
    Ok(())
}

#[test]
fn spaces_are_held_as_nodes() -> TestResult {
    let fixture = words()?;
    for case in cases(&fixture, "durations")? {
        assert_eq!(
            with_duration_words_held(text(case, "text")?),
            text(case, "output")?,
            "{case}"
        );
    }
    for case in cases(&fixture, "units")? {
        assert_eq!(
            with_numbers_kept_with_units(
                text(case, "words")?,
                text(case, "english")?,
                case["durationWords"] == Value::Bool(true)
            ),
            text(case, "output")?,
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn sentences_part_around_their_slot_as_nodes() -> TestResult {
    let fixture = words()?;
    for case in cases(&fixture, "around")? {
        let values = word_values(&case["values"])?;
        let (before, after) =
            template_around(text(case, "template")?, text(case, "slot")?, &values);
        assert_eq!(before, text(&case["output"], "before")?, "{case}");
        assert_eq!(after, text(&case["output"], "after")?, "{case}");
    }
    for case in cases(&fixture, "apart")? {
        assert_eq!(
            set_apart_in_sentence(text(case, "value")?),
            text(case, "output")?,
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn directions_and_markup_are_read_as_nodes() -> TestResult {
    let fixture = words()?;
    for case in cases(&fixture, "directions")? {
        let direction = text_reading_direction_by_most_letters(text(case, "text")?);
        assert_eq!(
            direction.map(|d| d.as_str()),
            case["output"].as_str(),
            "{case}"
        );
    }
    for case in cases(&fixture, "markup")? {
        let html = text(case, "html")?;
        assert_eq!(remove_html_markup(html), text(case, "removed")?, "{case}");
        assert_eq!(
            replace_html_markup(html, |markup| format!("[{markup}]")),
            text(case, "replaced")?,
            "{case}"
        );
    }
    for case in cases(&fixture, "values")? {
        let value = case["value"].as_str().unwrap_or_default();
        assert_eq!(
            email_value_direction(value).as_str(),
            text(case, "direction")?,
            "{case}"
        );
        assert_eq!(email_html_value(value), text(case, "html")?, "{case}");
        let vars = serde_json::json!({ "value": case["value"] });
        let written = render(
            &Template::compile("{{tNumber value}}")?,
            &vars,
            &EmailPartials,
            &EmailHelpers,
        )?;
        assert_eq!(
            written,
            ou_notifications::handlebars::escape_html(text(case, "number")?)
        );
    }
    for case in cases(&fixture, "mailto")? {
        assert_eq!(
            mailto_href(text(case, "address")?),
            text(case, "output")?,
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn the_installation_is_named_as_nodes() -> TestResult {
    let fixture = words()?;
    for case in cases(&fixture, "productNames")? {
        assert_eq!(
            replace_product_name(text(case, "text")?, text(case, "name")?),
            text(case, "output")?,
            "{case}"
        );
    }
    for case in cases(&fixture, "branding")? {
        let branding = case["branding"].as_object().map(|branding| EmailBranding {
            product_name: branding
                .get("productName")
                .and_then(Value::as_str)
                .map(str::to_string),
            website_url: branding
                .get("websiteUrl")
                .and_then(Value::as_str)
                .map(str::to_string),
            email_logo_url: None,
        });
        let variables: Map<String, Value> = email_branding_variables(branding.as_ref())
            .into_iter()
            .map(|(name, value)| {
                let value = value.replace(EmailLogo::data_url(), LOGO_PLACEHOLDER);
                (name.to_string(), Value::String(value))
            })
            .collect();
        assert_eq!(
            Value::Object(variables.clone()),
            case["variables"],
            "{case}"
        );
        let renamed = variables.get("isBrandRenamed") == Some(&Value::String("true".into()));
        assert_eq!(
            with_branded_subject("Welcome to OneUptime - OneUptime's news", renamed),
            text(case, "subject")?,
            "{case}"
        );
    }
    let logo = email_branding_variables(Some(&EmailBranding {
        product_name: Some("Acme".to_string()),
        website_url: None,
        email_logo_url: Some("https://acme.example/logo.png".to_string()),
    }));
    assert_eq!(
        logo,
        vec![
            ("brandProductName", "Acme".to_string()),
            ("isBrandRenamed", "true".to_string()),
            ("brandLogoUrl", "https://acme.example/logo.png".to_string()),
        ]
    );
    for case in cases(&fixture, "serverKind")? {
        let variables: BTreeMap<String, Value> = email_server_kind_variables(
            case["billing"] == Value::Bool(true),
            case["email"].as_str(),
        )
        .into_iter()
        .map(|(name, value)| (name.to_string(), Value::String(value)))
        .collect();
        assert_eq!(
            serde_json::to_value(variables)?,
            case["variables"],
            "{case}"
        );
    }
    for case in cases(&fixture, "recordLinks")? {
        let vars = case["vars"].as_object().ok_or("vars")?;
        assert_eq!(
            record_link(vars).as_deref(),
            case["output"].as_str(),
            "{case}"
        );
    }
    // JavaScript's `trim` takes a byte order mark away and leaves a next-line character.
    for (url, link) in [
        ("\u{FEFF}https://x/a\u{FEFF}", Some("https://x/a")),
        ("https://x/a\u{85}", Some("https://x/a\u{85}")),
        ("\u{85}https://x/a", None),
    ] {
        let vars = json!({ "detailsUrl": url });
        let vars = vars.as_object().ok_or("vars")?;
        assert_eq!(record_link(vars).as_deref(), link, "{url:?}");
    }
    Ok(())
}

/// Helpers that claim a name Node has no helper for, to reach the email helpers' own
/// answer to one.
struct ClaimingEveryHelper;

impl ou_notifications::handlebars::Helpers for ClaimingEveryHelper {
    fn has(&self, _: &str) -> bool {
        true
    }

    fn call<'a>(
        &self,
        name: &str,
        call: &ou_notifications::handlebars::HelperCall<'a, '_>,
    ) -> Result<
        ou_notifications::handlebars::JsValue<'a>,
        ou_notifications::handlebars::HandlebarsError,
    > {
        ou_notifications::handlebars::Helpers::call(&EmailHelpers, name, call)
    }
}

#[test]
fn helpers_answer_as_nodes() -> TestResult {
    let fixture = words()?;
    for case in cases(&fixture, "helpers")? {
        let source = text(case, "source")?;
        let rendered = render(
            &Template::compile(source)?,
            &case["vars"],
            &EmailPartials,
            &EmailHelpers,
        );
        match (rendered, case["output"].as_str()) {
            (Ok(output), Some(expected)) => assert_eq!(output, expected, "{source}"),
            (Err(error), None) => {
                let expected = text(case, "error")?;
                if case["exception"] == Value::Bool(true) {
                    assert_eq!(error.message(), expected, "{source}");
                } else {
                    assert_eq!(
                        error.message(),
                        format!("TypeError: {expected}"),
                        "{source}"
                    );
                }
            }
            (rendered, _) => return Err(format!("{source}: {rendered:?} for {case}").into()),
        }
    }
    let missing = render(
        &Template::compile("{{nope 1}}")?,
        &Value::Null,
        &EmailPartials,
        &ClaimingEveryHelper,
    );
    assert_eq!(
        missing.map_err(|error| error.message().to_string()),
        Err("Missing helper: \"nope\"".to_string())
    );
    Ok(())
}

fn collect_crate_sources(dir: &Path, out: &mut Vec<PathBuf>) -> TestResult {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if name != "tests" {
                collect_crate_sources(&path, out)?;
            }
        } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" {
            out.push(path);
        }
    }
    Ok(())
}

fn has_standalone_oneuptime_word(text: &str) -> bool {
    let bytes = text.as_bytes();
    let needle = b"OneUptime";
    let mut start = 0;
    while let Some(offset) = text[start..].find("OneUptime") {
        let pos = start + offset;
        let end = pos + needle.len();
        let before_ok =
            pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric() && bytes[pos - 1] != b'_';
        let after_ok =
            end == bytes.len() || !bytes[end].is_ascii_alphanumeric() && bytes[end] != b'_';
        if before_ok && after_ok {
            return true;
        }
        start = end;
    }
    false
}

/// Every literal email subject takes the installation's product name rather than writing
/// "OneUptime" in code (Node's `EmailSubjectsNameTheProduct.test.ts`). Only subjects rendered
/// with `is_subject_literal: false` (which passes through `with_branded_subject`) may write
/// "OneUptime" as a template placeholder.
#[test]
fn no_literal_email_subject_names_oneuptime() -> TestResult {
    let crates_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("crates dir")?;
    let mut files = Vec::new();
    for entry in fs::read_dir(crates_root)? {
        let src = entry?.path().join("src");
        if src.is_dir() {
            collect_crate_sources(&src, &mut files)?;
        }
    }
    files.sort();
    assert!(
        files.len() > 500,
        "expected > 500 crate source files, found {}",
        files.len()
    );
    let mut offenders = Vec::new();
    for file in &files {
        let content = fs::read_to_string(file)?;
        let lines: Vec<&str> = content.lines().collect();
        for (idx, raw) in lines.iter().enumerate() {
            let trimmed = raw.trim();
            if trimmed == "#[cfg(test)]" {
                let next = lines.get(idx + 1).copied().unwrap_or_default().trim();
                if next.starts_with("mod ") || next.starts_with("#[path") {
                    break;
                }
            }
            if trimmed.starts_with("//") {
                continue;
            }
            let Some(after) = trimmed.strip_prefix("subject:") else {
                continue;
            };
            let next_line = lines.get(idx + 1).copied().unwrap_or_default().trim();
            let combined = format!("{after} {next_line}");
            if !combined.contains('"') || !has_standalone_oneuptime_word(&combined) {
                continue;
            }
            let is_branded_template = lines
                .get(idx + 1..=(idx + 4).min(lines.len().saturating_sub(1)))
                .unwrap_or_default()
                .iter()
                .any(|line| line.trim().starts_with("is_subject_literal: false"));
            if !is_branded_template {
                let rel = file.strip_prefix(crates_root).unwrap_or(file);
                offenders.push(format!("{}:{}: {trimmed}", rel.display(), idx + 1));
            }
        }
    }
    assert_eq!(offenders, Vec::<String>::new());
    Ok(())
}

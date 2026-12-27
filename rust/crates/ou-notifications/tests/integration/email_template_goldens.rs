//! Every Node email template, rendered as Node's own `MailService.render` renders it
//! (`fixtures/node_email_templates/renders.json`: each template with no variables, with
//! every variable it reads set to rich, plain and right-to-left values, and senders' own
//! bodies and subjects; `renders_de_ar.json`: each of those written in German and in
//! Arabic). A rendered body is pinned whole where the fixture holds it, and by its
//! length and SHA-256 elsewhere, which keeps the fixtures small.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use ou_markdown::email::EmailLogo;
use ou_notifications::email_templates::{
    is_email_template, render_email, render_email_template, EmailEnvelope, EmailRenderError,
    EmailRenderSettings, RenderedEmail, PARTIAL_SOURCES, TEMPLATE_SOURCES,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const RENDERS: &str = include_str!("../fixtures/node_email_templates/renders.json");
const RENDERS_DE_AR: &str = include_str!("../fixtures/node_email_templates/renders_de_ar.json");

/// Email templates, where `ou-notifications` keeps them.
fn templates_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("templates")
}

fn file_names(dir: &PathBuf, strip: &str) -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
    let mut names = BTreeSet::new();
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name().to_string_lossy().to_string();
        if name.ends_with(".hbs") {
            names.insert(name.trim_end_matches(strip).to_string());
        }
    }
    Ok(names)
}

#[test]
fn every_node_template_and_partial_is_compiled_in() -> TestResult {
    let dir = templates_dir();
    let ours: BTreeSet<String> = TEMPLATE_SOURCES
        .iter()
        .map(|(name, _)| name.to_string())
        .collect();
    assert_eq!(ours, file_names(&dir, "")?);
    let partials: BTreeSet<String> = PARTIAL_SOURCES
        .iter()
        .map(|(name, _)| name.to_string())
        .collect();
    assert_eq!(partials, file_names(&dir.join("Partials"), ".hbs")?);

    // Every EmailTemplateType names one of them.
    let types = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/Common/Types/Email/EmailTemplateType.ts"),
    )?;
    let mut named = 0;
    for line in types.lines() {
        if let Some((_, value)) = line.split_once(" = \"") {
            let file = value.trim_end_matches("\",");
            assert!(is_email_template(file), "{file}");
            named += 1;
        }
    }
    assert!(named > 100, "{named} template types");
    Ok(())
}

/// A case's envelope rendered as Node's render did it.
fn rendered(envelope: &Value) -> Result<RenderedEmail, Box<dyn std::error::Error>> {
    let envelope: EmailEnvelope = serde_json::from_value(envelope.clone())?;
    Ok(render_email(
        &envelope,
        &EmailRenderSettings::default(),
        true,
    )?)
}

/// What the style sheet has beyond Node's: the colours of a table and of code in rich text on a
/// dark screen, where Node's showed the cells' dark text on the dark card.
const DARK_RICH_TEXT: [&str; 4] = [
    ".st-Rich table, .st-Rich td { border-color: #334155 !important; }",
    ".st-Rich th { background-color: #0f172a !important; color: #94a3b8 !important; }",
    ".st-Rich td { color: #e2e8f0 !important; }",
    ".st-Rich code { background-color: #0f172a !important; color: #e2e8f0 !important; }",
];

/// Whether `email` is what Node rendered for `case`: its subject, and its body whole
/// or by its length and SHA-256.
fn renders_as_node(
    email: &RenderedEmail,
    case: &Value,
    placeholder: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
    let body: String = email
        .body
        .replace(EmailLogo::data_url(), placeholder)
        .split_inclusive('\n')
        .filter(|line| !DARK_RICH_TEXT.contains(&line.trim()))
        .collect();
    let subject = email.subject.replace(EmailLogo::data_url(), placeholder);
    let same_body = match case["body"].as_str() {
        Some(expected) => body == expected,
        None => {
            body.len() as u64 == case["bodyBytes"].as_u64().ok_or("bytes")?
                && hex::encode(Sha256::digest(body.as_bytes()))
                    == case["bodySha256"].as_str().ok_or("sha")?
        }
    };
    Ok(same_body && subject == case["subject"].as_str().ok_or("subject")?)
}

/// The templates that say something else than Node's, and why. None of their renders is Node's.
const WRITTEN_ANEW: [(&str, &str); 2] = [
    (
        "EnterpriseLicenseExpiryReminder.hbs",
        "It names everything that stops with the license. Node's named three things, and said that on-call was not affected.",
    ),
    (
        "SloOwnerStatusChanged.hbs",
        "It names the two statuses that owners are told of. Node's promised word of every change.",
    ),
];

/// Whether the case called `name` renders a template that was written anew.
fn is_written_anew(name: &str) -> bool {
    WRITTEN_ANEW
        .iter()
        .any(|(template, _)| name.starts_with(template))
}

#[test]
fn every_template_renders_as_nodes() -> TestResult {
    let fixture: Value = serde_json::from_str(RENDERS)?;
    assert_eq!(fixture["handlebars"], "4.7.10");
    let placeholder = fixture["logoPlaceholder"].as_str().ok_or("placeholder")?;
    assert_eq!(
        hex::encode(Sha256::digest(EmailLogo::data_url().as_bytes())),
        fixture["logoDataUrlSha256"].as_str().ok_or("logo")?,
        "the logo is Node's"
    );
    let cases = fixture["cases"].as_array().ok_or("cases")?;
    assert!(cases.len() > 600, "{} cases", cases.len());
    let mut templates = BTreeSet::new();
    let mut differ = Vec::new();
    for case in cases {
        let name = case["name"].as_str().ok_or("name")?;
        let email = rendered(&case["envelope"]).map_err(|error| format!("{name}: {error}"))?;
        if let Some(template) = case["envelope"]["templateType"].as_str() {
            templates.insert(template.to_string());
        }
        if renders_as_node(&email, case, placeholder)? == is_written_anew(name) {
            differ.push(name.to_string());
        }
    }
    assert_eq!(
        differ,
        Vec::<String>::new(),
        "rendered other than Node renders them, or written anew and still Node's"
    );
    let ours = TEMPLATE_SOURCES.iter().map(|(name, _)| *name);
    let without: Vec<&str> = ours.filter(|name| !templates.contains(*name)).collect();
    // Node had every other email.
    assert_eq!(without, ["NewSignIn.hbs"], "templates without goldens");
    Ok(())
}

/// What Node's translator does in other languages that the server's translator
/// (`ou_i18n`) does not yet: it keeps a number with its unit by a no-break space
/// ("24\u{a0}Stunden"), writes the decimals of a count and a `tNumber` the language's way
/// ("1.234,5"), and sets no number apart with isolates in a right-to-left sentence. These
/// renders, and no others, still differ from Node's.
const DIFFER_IN_GERMAN_AND_ARABIC: [&str; 36] = [
    "AcknowledgeAlert.hbs rich [ar]",
    "AcknowledgeAlert.hbs rtl [ar]",
    "AcknowledgeAlertEpisode.hbs rich [ar]",
    "AcknowledgeAlertEpisode.hbs rtl [ar]",
    "AcknowledgeIncident.hbs rich [ar]",
    "AcknowledgeIncident.hbs rtl [ar]",
    "AcknowledgeIncidentEpisode.hbs rich [ar]",
    "AcknowledgeIncidentEpisode.hbs rtl [ar]",
    "ConfirmEmailChange.hbs empty [ar]",
    "ConfirmEmailChange.hbs empty [de]",
    "ConfirmEmailChange.hbs plain [ar]",
    "ConfirmEmailChange.hbs plain [de]",
    "ConfirmEmailChange.hbs rich [ar]",
    "ConfirmEmailChange.hbs rich [de]",
    "ConfirmEmailChange.hbs rtl [ar]",
    "ConfirmEmailChange.hbs rtl [de]",
    "ConfirmStatusPageSubscription.hbs empty [ar]",
    "ConfirmStatusPageSubscription.hbs empty [de]",
    "ConfirmStatusPageSubscription.hbs plain [ar]",
    "ConfirmStatusPageSubscription.hbs plain [de]",
    "ConfirmStatusPageSubscription.hbs rich [ar]",
    "ConfirmStatusPageSubscription.hbs rich [de]",
    "ConfirmStatusPageSubscription.hbs rtl [ar]",
    "ConfirmStatusPageSubscription.hbs rtl [de]",
    "SignInSettingsCleared.hbs plain [ar]",
    "SignInSettingsCleared.hbs rich [ar]",
    "SignInSettingsCleared.hbs rich [de]",
    "SignInSettingsCleared.hbs rtl [ar]",
    "body 3 literal=false [ar]",
    "body 3 literal=false [de]",
    "body 3 literal=true [ar]",
    "body 3 literal=true [de]",
    "body 4 literal=false [ar]",
    "body 4 literal=false [de]",
    "body 4 literal=true [ar]",
    "body 4 literal=true [de]",
];

#[test]
fn every_template_renders_in_german_and_arabic_as_nodes_but_for_numbers() -> TestResult {
    let english: Value = serde_json::from_str(RENDERS)?;
    let envelopes: BTreeMap<&str, &Value> = english["cases"]
        .as_array()
        .ok_or("cases")?
        .iter()
        .filter_map(|case| Some((case["name"].as_str()?, &case["envelope"])))
        .collect();
    let fixture: Value = serde_json::from_str(RENDERS_DE_AR)?;
    assert_eq!(fixture["handlebars"], english["handlebars"]);
    assert_eq!(fixture["logoDataUrlSha256"], english["logoDataUrlSha256"]);
    let placeholder = fixture["logoPlaceholder"].as_str().ok_or("placeholder")?;
    let cases = fixture["cases"].as_array().ok_or("cases")?;
    assert_eq!(cases.len(), 2 * envelopes.len());
    let mut differ = Vec::new();
    for case in cases {
        let name = case["name"].as_str().ok_or("name")?;
        let language = case["language"].as_str().ok_or("language")?;
        let mut envelope = (*envelopes.get(name).ok_or(name)?).clone();
        envelope["language"] = Value::from(language);
        let email = rendered(&envelope).map_err(|error| format!("{name}: {error}"))?;
        if renders_as_node(&email, case, placeholder)? == is_written_anew(name) {
            differ.push(format!("{name} [{language}]"));
        }
    }
    differ.sort();
    assert_eq!(differ, DIFFER_IN_GERMAN_AND_ARABIC);
    Ok(())
}

#[test]
fn an_unknown_template_is_not_rendered() -> TestResult {
    let envelope = EmailEnvelope {
        template_type: Some("../../Secret.hbs".to_string()),
        ..EmailEnvelope::default()
    };
    let error = render_email(&envelope, &EmailRenderSettings::default(), true)
        .err()
        .ok_or("rendered")?;
    assert_eq!(
        error.to_string(),
        "ENOENT: no such file or directory, open 'FeatureSet/Notification/Templates/../../Secret.hbs'"
    );
    assert!(!is_email_template("../../Secret.hbs"));
    assert!(matches!(
        render_email_template("Nope.hbs", &Value::Null),
        Err(EmailRenderError::UnknownTemplate(_))
    ));
    Ok(())
}

#[test]
fn the_defaults_every_email_gets() -> TestResult {
    let envelope = EmailEnvelope {
        subject: "{{year}} OneUptime {{brandProductName}} {{isSelfHosted}}".to_string(),
        body: Some(
            "{{year}}|{{brandProductName}}|{{isBrandRenamed}}|{{brandWebsiteUrl}}|{{brandLogoUrl}}|{{#if oneUptimeLogoUrl}}logo{{/if}}|{{isSelfHosted}}|{{serverSupportEmail}}|{{emailLanguage}}|{{emailDirection}}|{{isEmailRightToLeft}}"
                .to_string(),
        ),
        vars: serde_json::from_value(serde_json::json!({
            "year": 0,
            "brandProductName": "Sender's",
            "isSelfHosted": "false",
            "emailLanguage": "de",
        }))?,
        ..EmailEnvelope::default()
    };
    let settings = EmailRenderSettings {
        year: Some("2040".to_string()),
        server_support_email: Some(" help@example.com ".to_string()),
        ..EmailRenderSettings::default()
    };
    let email = render_email(&envelope, &settings, true)?;
    assert_eq!(email.subject, "2040 OneUptime OneUptime true");
    assert_eq!(
        email.body,
        "2040|OneUptime||||logo|true|help@example.com|||"
    );

    // Without its logo, as an email goes when its images are refused; on OneUptime
    // Cloud, which names no server support address; in Arabic.
    let arabic = EmailEnvelope {
        language: Some("ar".to_string()),
        ..envelope.clone()
    };
    let cloud = EmailRenderSettings {
        is_billing_enabled: true,
        ..settings.clone()
    };
    let email = render_email(&arabic, &cloud, false)?;
    assert_eq!(email.body, "2040|OneUptime|||||||ar|rtl|true");

    // An installation that renamed itself names itself in a subject's own words.
    let renamed = EmailRenderSettings {
        branding: Some(ou_notifications::email_templates::EmailBranding {
            product_name: Some("Acme".to_string()),
            website_url: Some("https://acme.example".to_string()),
            email_logo_url: None,
        }),
        ..settings.clone()
    };
    let email = render_email(&envelope, &renamed, true)?;
    assert_eq!(email.subject, "2040 Acme Acme true");
    assert_eq!(
        email.body,
        "2040|Acme|true|https://acme.example|||true|help@example.com|||"
    );

    // A literal subject is sent as it is; a year the sender names is kept; with no
    // year set, the current one.
    let literal = EmailEnvelope {
        subject: "{{year}} as it is".to_string(),
        is_subject_literal: true,
        body: Some("{{year}}".to_string()),
        vars: serde_json::from_value(serde_json::json!({ "year": "1999" }))?,
        ..EmailEnvelope::default()
    };
    let email = render_email(&literal, &EmailRenderSettings::default(), true)?;
    assert_eq!(email.subject, "{{year}} as it is");
    assert_eq!(email.body, "1999");
    let this_year = EmailEnvelope {
        body: Some("{{year}}".to_string()),
        ..EmailEnvelope::default()
    };
    let email = render_email(&this_year, &EmailRenderSettings::default(), true)?;
    assert_eq!(email.body.len(), 4);
    assert!(email.body.starts_with("20"));

    // A body or subject Handlebars cannot read is not sent.
    let broken = EmailEnvelope {
        body: Some("{{#if}}".to_string()),
        ..EmailEnvelope::default()
    };
    assert!(matches!(
        render_email(&broken, &EmailRenderSettings::default(), true),
        Err(EmailRenderError::Template(_))
    ));
    let broken_subject = EmailEnvelope {
        subject: "{{> Nope}}".to_string(),
        ..EmailEnvelope::default()
    };
    let error = render_email(&broken_subject, &EmailRenderSettings::default(), true)
        .err()
        .ok_or("rendered")?;
    assert_eq!(error.to_string(), "The partial Nope could not be found");
    Ok(())
}

#[test]
fn a_cut_text_links_to_what_the_email_is_about() -> TestResult {
    let note = ou_markdown::email::EMAIL_TRUNCATED_TEXT_NOTE_HTML;
    let envelope = EmailEnvelope {
        body: Some(format!("<p>text</p>{note}")),
        vars: serde_json::from_value(serde_json::json!({
            "incidentViewLink": "https://example.com/incidents/1",
        }))?,
        ..EmailEnvelope::default()
    };
    let email = render_email(&envelope, &EmailRenderSettings::default(), true)?;
    assert!(email
        .body
        .contains("<a href=\"https://example.com/incidents/1\" style=\"color:#64748b;\">"));
    Ok(())
}

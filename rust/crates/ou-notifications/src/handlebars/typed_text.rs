//! Names, titles and whatever else people and other systems wrote are text in every email.
//!
//! A template prints a value as the text it is (`{{name}}`, `plainText=name`) or as HTML
//! (`{{{name}}}`, `text=name`). These tests read every template the way it is drawn, so a value is
//! followed into the partials and the sentences it is given to. What stands as HTML has to be HTML
//! that the server itself writes ([`OWN_MARKUP`]), and every other value is drawn with markup in
//! it, in each place that shows it.

mod drawing;
mod walk;

use super::{escape_html, Template};
use crate::email_templates::{render_email_template, EMAIL_LANGUAGE_VARIABLE_NAMES};
use drawing::{marked, Drawing};
use ou_markdown::email::EmailPlainText;
use std::collections::BTreeSet;
use std::error::Error;
use walk::{Emails, Place, Walk};

type TestResult = Result<(), Box<dyn Error>>;

/// What an email prints as HTML, because the server writes it as HTML: by the reason why nothing
/// that somebody typed is markup in it. A name, a title or a sentence with one never belongs here:
/// `plainText=` and `plainInfo=` show it.
const OWN_MARKUP: [(&str, &[&str]); 7] = [
    (
        "A text in Markdown, drawn as HTML with the markup typed in it shown as text.",
        &[
            "alertDescription",
            "alertEpisodeDescription",
            "announcementDescription",
            "caseDescription",
            "dataStoreDescription",
            "episodeDescription",
            "eventDescription",
            "incidentDescription",
            "incidentEpisodeDescription",
            "messageHtml",
            "monitorDescription",
            "note",
            "pipelineDescription",
            "postmortemNote",
            "remediationNotes",
            "resourceDescription",
            "rootCause",
            "scheduledMaintenanceDescription",
            "stateChangeRootCause",
            "statusPageDescription",
            "tableDescription",
        ],
    ),
    (
        "A date in each of the reader's time zones, on a line of its own.",
        &[
            "alerts[].addedAt",
            "callStartedAt",
            "createdAt",
            "deadline",
            "declaredAt",
            "dueTime",
            "expiresAt",
            "incidents[].addedAt",
            "lastAlive",
            "lastHeartbeat",
            "openedAt",
            "rosterEndsAt",
            "rosterStartsAt",
            "rosterTurnEndsAt",
            "scheduledAt",
            "showAnnouncementAt",
            "startsAt",
            "stateChangedAt",
            "statusChangedAt",
        ],
    ),
    (
        "A list or a table, whose maker escapes each name in it.",
        &[
            "alertsList",
            "customFieldRows[].renderedHtml",
            "incidentsList",
            "resourcesAffected",
        ],
    ),
    (
        "Sentences of our own with a link or a word in bold, whose maker escapes the values in them.",
        &[
            "expiryNote",
            "ignoreNote",
            "message",
            "moreTextHtml",
            "preferencesHtml",
            "rollupIntroHtml",
        ],
    ),
    ("Digits that the server draws.", &["code"]),
    (
        "OneUptime's own logo, which only the server gives.",
        &["oneUptimeLogoUrl"],
    ),
    (
        "A whole email in a status page's own template: its values are escaped where they are filled in.",
        &["body"],
    ),
];

/// The values that `walk` finds printed as HTML.
fn printed_as_html<'w>(walk: &'w Walk<'_>) -> BTreeSet<&'w str> {
    let html = walk.places.iter().filter(|place| place.is_html);
    html.map(|place| place.value.as_str()).collect()
}

/// A value that is new here has to be shown as text, or be written by the server as HTML.
#[test]
fn an_email_prints_only_markup_of_our_own_as_html() -> TestResult {
    let emails = Emails::read()?;
    let own: BTreeSet<&str> = OWN_MARKUP
        .iter()
        .flat_map(|(_, values)| values.iter().copied())
        .collect();
    let mut typed = Vec::new();
    let mut unused = own.clone();
    for (name, template) in &emails.templates {
        let walk = Walk::through(&emails, template).map_err(|error| format!("{name}: {error}"))?;
        for value in printed_as_html(&walk) {
            unused.remove(value);
            if !own.contains(value) {
                typed.push(format!("{value} in {name}"));
            }
        }
    }
    assert_eq!(typed, Vec::<String>::new());
    assert_eq!(unused, BTreeSet::new(), "nothing prints these as HTML");
    Ok(())
}

/// `<b>name</b>` in a value is read as it was typed, on the screen and in the plain part, in every
/// place that shows the value and in every form of the email that has the place: also in one that
/// is read from right to left.
#[test]
fn what_people_typed_is_shown_as_typed_in_every_email() -> TestResult {
    let emails = Emails::read()?;
    let mut wrong = Vec::new();
    for (name, template) in &emails.templates {
        let walk = Walk::through(&emails, template).map_err(|error| format!("{name}: {error}"))?;
        let own = printed_as_html(&walk);
        let is_typed = |place: &&Place| {
            let value = place.value.as_str();
            !own.contains(value) && !EMAIL_LANGUAGE_VARIABLE_NAMES.contains(&value)
        };
        let places: Vec<&Place> = walk.places.iter().filter(is_typed).collect();
        for drawing in Drawing::of_all(&places) {
            let html = render_email_template(name, &drawing.variables(&walk, &own))
                .map_err(|error| format!("{name}: {error}"))?;
            let plain = EmailPlainText::from_html(&html, None);
            for place in &drawing.places {
                let typed = marked(&place.value);
                let is_escaped = html.contains(&escape_html(&typed)) && !html.contains(&typed);
                if !is_escaped || (place.is_in_text && !plain.contains(&typed)) {
                    wrong.push(format!("{name}: {place:?}"));
                }
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
    Ok(())
}

/// The tests above see a name in a place for HTML, also one inside a sentence or a list.
#[test]
fn a_name_in_a_place_for_html_is_found() -> TestResult {
    let emails = Emails::read()?;
    for (source, value, is_html) in [
        ("{{name}}", "name", false),
        ("{{{name}}}", "name", true),
        ("{{{tHtml name}}}", "name", false),
        ("{{{emailHtmlValue name}}}", "name", true),
        (
            "{{#each rows}}{{{this.name}}}{{/each}}",
            "rows[].name",
            true,
        ),
        (
            "{{> DetailBoxField title=\"Name:\" text=name }}",
            "name",
            true,
        ),
        (
            "{{> DetailBoxField title=\"Name:\" plainText=name }}",
            "name",
            false,
        ),
        ("{{> InfoBlock info=(concat \"Hi \" name) }}", "name", true),
        (
            "{{> InfoBlock plainInfo=(concat \"Hi \" name) }}",
            "name",
            false,
        ),
        (
            "{{> InfoBlock info=(textWithLinksHtml name) }}",
            "name",
            false,
        ),
    ] {
        let template = Template::compile(source)?;
        let walk = Walk::through(&emails, &template)?;
        let found = walk
            .places
            .iter()
            .map(|place| (&*place.value, place.is_html));
        let found: BTreeSet<(&str, bool)> = found.collect();
        assert_eq!(found, BTreeSet::from([(value, is_html)]), "{source}");
    }
    Ok(())
}

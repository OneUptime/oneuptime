//! What a visitor wrote in a form, made harmless before it is stored (`neutralizeFormAnswers`),
//! and the private notes that a submission and the messages after it leave on their record
//! (`Common/Server/Utils/Form/FormSubmissionNote.ts`).
//!
//! Anybody with a form's link can send it, and nobody reads it over before it is shown to every
//! responder, posted to the project's Slack and Microsoft Teams channels and emailed to the
//! owners. So nothing in it acts on its own: no picture is fetched, no diagram is drawn, nobody is
//! mentioned, and what is text for its author is text everywhere.

use super::validation::is_whole_email_address;
use super::*;
use ou_config::js;
use ou_markdown::{
    neutralize_chat_control_sequences, neutralize_untrusted_markdown, neutralize_untrusted_value,
    FeedMarkdown, MarkdownArg, MarkdownText,
};

/// How an answer is laid out in the note (`FormNoteAnswerFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormNoteAnswerFormat {
    /// One line of text, a number, a date, a choice, a yes or no.
    SingleLine,
    /// Several lines of plain text.
    MultiLine,
    /// Markdown, as its author wrote it.
    Markdown,
}

impl FormNoteAnswerFormat {
    pub(super) fn of(field_type: &str) -> Self {
        match field_type {
            "Markdown" => Self::Markdown,
            "LongText" => Self::MultiLine,
            _ => Self::SingleLine,
        }
    }
}

/// An answer to one of the form's own questions, as the note shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormNoteAnswer {
    /// The question.
    pub label: String,
    /// The answer as a person reads it: made harmless already, unless the form's template gave it.
    pub display_value: String,
    /// How it is laid out.
    pub format: FormNoteAnswerFormat,
}

fn is_title(binding: &FormFieldBinding) -> bool {
    matches!(binding, FormFieldBinding::TargetField { definition, .. } if definition.key == "title")
}

/// The checked answers as they are stored, with nothing left in them that acts when it is shown
/// (`neutralizeFormAnswers`):
///
/// - the title, which others place into texts of their own, is broken wherever Markdown would
///   read a link, a picture, a diagram or HTML in it;
/// - other text loses its chat mentions;
/// - a Markdown answer keeps its formatting, but its pictures become links and its diagrams code.
///
/// The breaks are invisible. A choice, a number or a date was checked against its question. The name
/// of whoever sent it is stored as they typed it: the note escapes it, and a workflow is handed it
/// without its mentions.
pub(crate) fn neutralize_form_answers(
    built: &BuiltPublicForm,
    mut answers: Map<String, Value>,
) -> Map<String, Value> {
    for field in &built.all_fields {
        let (Some(binding), Some(Value::String(answer))) =
            (built.bindings.get(&field.id), answers.get_mut(&field.id))
        else {
            continue;
        };
        if matches!(binding, FormFieldBinding::Submitter { .. }) {
            continue;
        }
        let stored = match field.field_type.as_str() {
            _ if is_title(binding) => neutralize_untrusted_value(answer),
            "Markdown" => neutralize_untrusted_markdown(answer),
            "Text" | "LongText" => neutralize_chat_control_sequences(answer),
            _ => continue,
        };
        *answer = stored;
    }
    answers
}

/// Refuses a title that does not fit its column (`assertStoredTitleFits`): one that was short
/// enough as it was typed may not be any more, since each break in it adds an invisible character.
pub(crate) fn check_stored_title_fits(
    built: &BuiltPublicForm,
    answers: &Map<String, Value>,
) -> Result<(), String> {
    for field in &built.all_fields {
        let Some(FormFieldBinding::TargetField { definition, .. }) = built.bindings.get(&field.id)
        else {
            continue;
        };
        let (Some(Value::String(title)), "title", Some(max_length)) = (
            answers.get(&field.id),
            definition.key,
            definition.max_length,
        ) else {
            continue;
        };
        if js::utf16_len(title) > max_length {
            return Err(format!(
                "{} cannot be more than {max_length} characters.",
                field.label
            ));
        }
    }
    Ok(())
}

/// Whether every renderer takes the whole of `address` from `<address>`. Any other character
/// would end the link early somewhere, or have a mail client write to another address.
fn is_carried_whole(address: &str) -> bool {
    address
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b".@_~$'*+-".contains(&byte))
}

/// The address of whoever sent it, as a note writes it (`getFormSubmitterEmailText`): `<address>`,
/// a link with its address written out when `<address>` would not carry it whole, or plain text when
/// it is not one whole address.
fn sender_address(address: &str) -> MarkdownText {
    let address = js::trim(address);
    if address.is_empty() {
        return MarkdownText::default();
    }
    if !is_whole_email_address(address) {
        return FeedMarkdown::builder().text(address).build();
    }
    if is_carried_whole(address) {
        return FeedMarkdown::as_markdown(&format!("<{address}>"));
    }
    let mut link = String::from("mailto:");
    for character in address.chars() {
        if character.is_ascii_alphanumeric() || ".@_~!$'*+-".contains(character) {
            link.push(character);
        } else {
            link.push_str(&format!("%{:02X}", u32::from(character)));
        }
    }
    FeedMarkdown::link(MarkdownArg::Text(address), &link)
}

fn form_named(form_name: &str) -> MarkdownText {
    let form_name = js::trim(form_name);
    if form_name.is_empty() {
        return FeedMarkdown::as_markdown("a form");
    }
    FeedMarkdown::builder()
        .lit("the form **")
        .text(form_name)
        .lit("**")
        .build()
}

fn answer_text(answer: &FormNoteAnswer) -> MarkdownText {
    let value = answer.display_value.as_str();
    match answer.format {
        FormNoteAnswerFormat::Markdown => FeedMarkdown::as_markdown(value).trim(),
        FormNoteAnswerFormat::SingleLine => FeedMarkdown::builder().text(js::trim(value)).build(),
        FormNoteAnswerFormat::MultiLine => {
            let value = value.replace("\r\n", "\n");
            let lines: Vec<MarkdownArg<'_>> = value
                .split(['\r', '\n'])
                .map(|line| MarkdownArg::Text(js::trim(line)))
                .collect();
            // Two spaces end a line that the next one is not to be joined to.
            FeedMarkdown::join(&lines, "  \n")
        }
    }
}

fn paragraphs(parts: &[MarkdownText]) -> String {
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&parts, "\n\n").into_string()
}

/// The private note a submission leaves on its record (`getFormSubmissionNote`): the form and who
/// sent it, the template it started from, then each answer to the form's own questions under its
/// question.
pub fn build_form_submission_note(
    form_name: &str,
    submitter_name: Option<&str>,
    submitter_email: Option<&str>,
    template_name: Option<&str>,
    answers: &[FormNoteAnswer],
) -> String {
    let form = form_named(form_name);
    let name = js::trim(submitter_name.unwrap_or_default());
    let address = sender_address(submitter_email.unwrap_or_default());
    let sentence = FeedMarkdown::builder();
    let sentence = match (name.is_empty(), address.is_empty()) {
        (false, false) => sentence
            .lit("Submitted through ")
            .markdown(&form)
            .lit(" by ")
            .text(name)
            .lit(" (")
            .markdown(&address)
            .lit(")."),
        (false, true) => sentence
            .lit("Submitted through ")
            .markdown(&form)
            .lit(" by ")
            .text(name)
            .lit("."),
        (true, false) => sentence
            .lit("Submitted through ")
            .markdown(&form)
            .lit(" by ")
            .markdown(&address)
            .lit("."),
        (true, true) => sentence
            .lit("Submitted anonymously through ")
            .markdown(&form)
            .lit("."),
    };
    let mut parts = vec![sentence.build()];

    let template_name = js::trim(template_name.unwrap_or_default());
    if !template_name.is_empty() {
        parts.push(
            FeedMarkdown::builder()
                .lit("Started from the template **")
                .text(template_name)
                .lit("**.")
                .build(),
        );
    }

    for answer in answers {
        let value = answer_text(answer);
        if value.is_empty() {
            continue;
        }
        let label = match js::trim(&answer.label) {
            "" => "Question",
            label => label,
        };
        // A Markdown answer gets a paragraph of its own, so that a list or a table in it starts
        // where it should.
        let after_label = match answer.format {
            FormNoteAnswerFormat::Markdown => "**\n\n",
            FormNoteAnswerFormat::SingleLine | FormNoteAnswerFormat::MultiLine => "**  \n",
        };
        parts.push(
            FeedMarkdown::builder()
                .lit("**")
                .text(label)
                .lit(after_label)
                .markdown(&value)
                .build(),
        );
    }
    paragraphs(&parts)
}

/// The private note that a message from somebody following a request leaves on its record
/// (`getFormFollowUpNote`): who wrote through which form, then what they wrote. A message that is
/// files alone says so.
pub(crate) fn build_form_follow_up_note(
    form_name: &str,
    author_name: Option<&str>,
    author_email: &str,
    message: &str,
) -> String {
    let form = form_named(form_name);
    let name = js::trim(author_name.unwrap_or_default());
    let address = sender_address(author_email);
    let sentence = FeedMarkdown::builder();
    let sentence = match (name.is_empty(), address.is_empty()) {
        (false, false) => sentence
            .text(name)
            .lit(" (")
            .markdown(&address)
            .lit(") wrote on this request through "),
        (false, true) => sentence.text(name).lit(" wrote on this request through "),
        (true, false) => sentence
            .markdown(&address)
            .lit(" wrote on this request through "),
        (true, true) => sentence.lit("Somebody following this request wrote through "),
    };
    let sentence = sentence.markdown(&form).lit(":").build();
    let message = FeedMarkdown::written_outside(message).trim();
    let message = if message.is_empty() {
        FeedMarkdown::as_markdown("They sent the attached files.")
    } else {
        message
    };
    paragraphs(&[sentence, message])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Node's `FormSubmissionNote.ts` and `FeedMarkdown.ts` answered (at `9d77202ce4e`).
    const NODE: &str = include_str!("fixtures/node_form_notes.json");

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn node(part: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        let all: Value = serde_json::from_str(NODE)?;
        let cases = all[part].as_array().cloned().unwrap_or_default();
        assert!(!cases.is_empty(), "no cases of {part}");
        Ok(cases)
    }

    fn text<'a>(case: &'a Value, key: &str) -> Option<&'a str> {
        case[key].as_str()
    }

    #[test]
    fn a_submissions_note_is_nodes_character_for_character() -> TestResult {
        for case in node("notes")? {
            let answers: Vec<FormNoteAnswer> = case["answers"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|answer| {
                    let written = text(answer, "displayValue").unwrap_or_default();
                    // As `neutralize_form_answers` hands a visitor's on.
                    let (format, display_value) = match text(answer, "format") {
                        Some("Markdown") => (
                            FormNoteAnswerFormat::Markdown,
                            neutralize_untrusted_markdown(written),
                        ),
                        Some("MultiLine") => (FormNoteAnswerFormat::MultiLine, written.into()),
                        _ => (FormNoteAnswerFormat::SingleLine, written.into()),
                    };
                    FormNoteAnswer {
                        label: text(answer, "label").unwrap_or_default().to_string(),
                        display_value,
                        format,
                    }
                })
                .collect();
            let note = build_form_submission_note(
                text(&case, "formName").unwrap_or_default(),
                text(&case, "submitterName"),
                text(&case, "submitterEmail"),
                text(&case, "templateName"),
                &answers,
            );
            assert_eq!(Some(note.as_str()), text(&case, "note"), "{case:#}");
        }
        Ok(())
    }

    #[test]
    fn a_replys_note_is_nodes_character_for_character() -> TestResult {
        for case in node("replies")? {
            let note = build_form_follow_up_note(
                text(&case, "formName").unwrap_or_default(),
                text(&case, "authorName"),
                text(&case, "authorEmail").unwrap_or_default(),
                text(&case, "message").unwrap_or_default(),
            );
            assert_eq!(Some(note.as_str()), text(&case, "note"), "{case:#}");
        }
        Ok(())
    }

    #[test]
    fn the_senders_address_links_to_itself_or_is_text() -> TestResult {
        for case in node("emails")? {
            let address = text(&case, "email").unwrap_or_default();
            assert_eq!(
                Some(sender_address(address).as_str()),
                text(&case, "text"),
                "{address:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn answers_are_stored_as_node_stored_them() -> TestResult {
        let field = |id: &str, field_type: &str| PublicFormField {
            id: id.to_string(),
            label: id.to_string(),
            field_type: field_type.to_string(),
            is_required: false,
            help_text: None,
            options: None,
            max_length: None,
            is_file_field: false,
            default_value: None,
            is_hidden: false,
            visible_when: None,
        };
        let title = INCIDENT_TARGET_FIELDS
            .iter()
            .find(|definition| definition.key == "title")
            .ok_or("an incident has a title")?;
        let question = |field_type: &str| FormFieldBinding::Question {
            label: String::new(),
            field_type: field_type.to_string(),
        };
        let custom_field = || FormFieldBinding::TargetCustomField {
            label: String::new(),
            custom_field_name: "Where".to_string(),
            custom_field_type: "Text".to_string(),
        };
        let bound = [
            (
                field("title", "Text"),
                FormFieldBinding::TargetField {
                    label: String::new(),
                    definition: title,
                },
                "title",
            ),
            (field("line", "Text"), custom_field(), "plain"),
            (field("lines", "LongText"), question("LongText"), "plain"),
            (
                field("markdown", "Markdown"),
                question("Markdown"),
                "markdown",
            ),
            (field("choice", "Dropdown"), question("Dropdown"), "text"),
            (
                field("name", "Text"),
                FormFieldBinding::Submitter {
                    label: String::new(),
                    submitter_field: FormSubmitterField::Name,
                },
                "text",
            ),
        ];
        let built = BuiltPublicForm {
            public_json: json!({}),
            public_fields: Vec::new(),
            all_fields: bound.iter().map(|(field, _, _)| field.clone()).collect(),
            locked_field_ids: HashSet::new(),
            bindings: bound
                .iter()
                .map(|(field, binding, _)| (field.id.clone(), binding.clone()))
                .collect(),
            stored_templates: Vec::new(),
            public_templates: Vec::new(),
        };
        for case in node("texts")? {
            let written = &case["text"];
            let answers: Map<String, Value> = bound
                .iter()
                .map(|(field, _, _)| (field.id.clone(), written.clone()))
                .collect();
            let stored = neutralize_form_answers(&built, answers);
            for (field, _, as_node) in &bound {
                assert_eq!(
                    stored[&field.id], case[*as_node],
                    "{} of {written}",
                    field.id
                );
            }
        }

        // Three breaks are added to it, so it can be 497 characters long.
        let stored_title_of = |length: usize| {
            let title = format!("![<!here>](x){}", "a".repeat(length - 13));
            let written = Map::from_iter([("title".to_string(), json!(title))]);
            neutralize_form_answers(&built, written)
        };
        assert_eq!(
            check_stored_title_fits(&built, &stored_title_of(497)),
            Ok(())
        );
        assert_eq!(
            check_stored_title_fits(&built, &stored_title_of(498)),
            Err("title cannot be more than 500 characters.".to_string())
        );
        Ok(())
    }
}

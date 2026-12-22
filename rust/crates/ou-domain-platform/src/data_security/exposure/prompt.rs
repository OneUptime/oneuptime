//! What OneUptime AI is asked to write of an exposure's assessment (Node's
//! `Server/Utils/AI/DataSecurity/ExposureAssessmentPrompt.ts`, and `buildExposureAssessmentPrompt`
//! of `DataSecurityAiInput.ts`, at `9d77202ce4e`, #10377).
//!
//! Plain code worked the assessment out: the window, who could read the data and whether reads
//! were logged, whose data it was, the secrets to rotate, and which breach laws may apply with
//! their deadlines. OneUptime AI only explains and drafts from those facts: what it means, a
//! notice to the regulator, a notice to the people affected and an internal summary - and, once a
//! person says the organization holds the data for another, a notice to the data's owner with
//! each of its laws' deadlines and what they ask of it (#11513). It is told the facts as
//! `ai::exposure_facts` builds them, writes each part from them alone, citing them, and writes a
//! placeholder for what only the team knows; its answer is held to the facts before it is kept
//! ([`super::drafts::hold_drafts_to_facts`]). Nothing it writes is sent: a person edits and
//! copies it.
//!
//! This module holds what it is asked, in OneUptime's own words, and the answer's shape; every
//! fact is the builder's.

use super::drafts::{
    DraftAnswer, DraftedPart, MAX_EXPOSURE_DRAFT_LENGTH, MAX_EXPOSURE_EXPLANATION_LENGTH,
};
use super::stored::{DraftPart, DRAFT_PARTS};
use crate::data_security::ai::compliance_fact_list::AiComplianceFacts;
use crate::data_security::ai::data::Data;
use crate::data_security::ai::input::Prompt;
use crate::data_security::ai::strict_answer::{read_strict_answer, Shape};
use crate::data_security::compliance_facts::fact_text;
use serde_json::Value;

/// The most the answer may be (`EXPOSURE_ASSESSMENT_MAX_TOKENS`): room for five parts, the notice
/// to the data's owner among them (#11513).
pub const EXPOSURE_ASSESSMENT_MAX_TOKENS: u32 = 5000;

/// How it is sampled (`EXPOSURE_ASSESSMENT_TEMPERATURE`): as little as a model takes.
pub const EXPOSURE_ASSESSMENT_TEMPERATURE: f64 = 0.0;

/// `getExposureAssessmentInstructions`: what OneUptime AI is asked, in the language whose code is
/// `language`.
pub fn exposure_assessment_instructions(language: &str) -> String {
    [
        "You are OneUptime AI, writing up the assessment of a data exposure: a data store that was open to people who should not have read it. A person, usually with counsel, reviews and edits what you write before anything is sent. It is a draft, not legal advice, and nothing you write is sent by OneUptime.".to_string(),
        "The user message lists the parts to write and what each asks (write), the id of the notice that is due first when one is known (dueFirst), and the facts OneUptime's plain code worked out, each with an id (F1, F2...): the store and what it holds, its exposure issues, when the exposure started and ended (in UTC), whether reads were logged and who could read it, the secrets found in it by type and place, where the people live, whether a person said the organization holds the data for another organization that owns it, and each breach law of OneUptime's table with whether it may apply, who must be told, its deadline and what a person still checks - and, for a notice owed to the data's owner (toDataOwner), what its law says of the deadline (deadlineWords) and what the notice must carry (note).".to_string(),
        "Write each part from the facts alone. Never invent a date, a time, a number, a count of people, a law, a regulator, a recipient or a measure the team took. Where a part needs something the facts do not say - who the team is, a contact, a measure, the date people were told - write a placeholder in square brackets, such as [contact details of your data protection officer]. Name only the laws the facts name, by the names the facts give them. Write every number and date exactly as a fact gives it: a date as its day, month and year in UTC, a deadline in the units the fact gives (hours, calendar days, business days). When reads were not logged, say the data should be treated as read; never say nobody read it.".to_string(),
        "Plain words for a reader who is not a lawyer or an engineer. Say what is known and what is not. A notice to the regulator follows what the notice due first asks: the nature of the breach, the categories and approximate numbers of people and records, its likely consequences and the measures taken. A notice to the people tells them what happened, what kinds of their data, what was done and what they can do. A notice to the data's owner is from the organization that holds the data to the one it holds it for: it says what happened and when it was found, then names each notice owed to the data's owner that may apply - its law, its deadline as the fact words it, and what the fact says the notice must carry - and gives the owner what it needs for the notices that are its own to send; it never says those were sent.".to_string(),
        "Cite in facts the ids of every fact a part rests on. A part the facts say nothing for is null.".to_string(),
        format!("Write in the language whose code is \"{language}\". Markdown paragraphs and lists only: no headings, no tables, no links, no ids in the words."),
        format!("Answer with one JSON object and nothing else: {{\"explanation\": {{\"markdown\": \"...\", \"facts\": [\"F1\"]}}, \"ownerNotice\": {{...}}, \"regulatorNotice\": {{...}}, \"peopleNotice\": {{...}}, \"internalSummary\": {{...}}}}, one key per part asked, and none for a part not asked. The explanation is at most {MAX_EXPOSURE_EXPLANATION_LENGTH} characters, each notice at most {MAX_EXPOSURE_DRAFT_LENGTH}."),
    ]
    .join("\n\n")
}

/// `partShape`: one part, or `null`, or none - its Markdown cut at twice the most a part keeps,
/// and the ids it cites.
fn part_shape(max_length: usize) -> Shape {
    Shape::optional(Shape::nullable(Shape::Object(vec![
        ("markdown", Shape::text(max_length * 2)),
        (
            "facts",
            Shape::list(Shape::text(10).one_line().refused_when_too_long(), 120),
        ),
    ])))
}

/// `EXPOSURE_ASSESSMENT_ANSWER_SHAPE`.
fn answer_shape() -> Shape {
    Shape::Object(
        DRAFT_PARTS
            .into_iter()
            .map(|part| {
                (
                    part.as_str(),
                    part_shape(if part == DraftPart::Explanation {
                        MAX_EXPOSURE_EXPLANATION_LENGTH
                    } else {
                        MAX_EXPOSURE_DRAFT_LENGTH
                    }),
                )
            })
            .collect(),
    )
}

/// `readExposureAssessmentAnswer`: the answer, read strictly, as the parts it wrote; `None` when it
/// is not one.
pub fn read_exposure_assessment_answer(content: Option<&str>) -> Option<DraftAnswer> {
    let read = read_strict_answer(content?, &answer_shape())?;
    let mut answer = DraftAnswer::new();
    for part in DRAFT_PARTS {
        let Some(value) = read.get(part.as_str()).and_then(Value::as_object) else {
            continue;
        };
        answer.insert(
            part,
            DraftedPart {
                markdown: value
                    .get("markdown")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                facts: value
                    .get("facts")
                    .and_then(Value::as_array)
                    .map(|ids| {
                        ids.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
            },
        );
    }
    Some(answer)
}

/// `buildCaseExposurePrompt` (`buildExposureAssessmentPrompt`): the parts to write and what each
/// asks, the fact of the notice due first - `due_first`, the rule of the obligation the view says
/// is most urgent, when it is one of the facts - and the assessment's facts.
pub fn case_exposure_prompt(
    built: &AiComplianceFacts,
    parts: &[DraftPart],
    due_first: Option<&str>,
    language: &str,
) -> Prompt {
    let due_first = due_first.and_then(|rule_id| {
        let key = format!("obligation:{rule_id}");
        built
            .facts
            .iter()
            .find(|fact| fact_text(fact, "key") == key)
            .map(|fact| Data::text(fact_text(fact, "id")))
    });
    Prompt::new(
        &exposure_assessment_instructions(language),
        Data::without_empty(vec![
            (
                "write",
                Some(Data::List(
                    parts
                        .iter()
                        .map(|part| {
                            Data::object(vec![
                                ("part", Data::text(part.as_str())),
                                ("write", Data::text(part.ask())),
                            ])
                        })
                        .collect(),
                )),
            ),
            ("dueFirst", due_first),
            ("facts", Some(Data::List(built.data.clone()))),
        ]),
        &built.marks,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_answer_is_read_strictly_as_the_parts_it_wrote() {
        let content = json!({
            "explanation": { "markdown": "It was open.", "facts": ["F1", " F2 ", "F123456789012"] },
            "regulatorNotice": null,
            "peopleNotice": { "markdown": "Your data.", "facts": [] },
            "notAPart": { "markdown": "Ignored.", "facts": ["F1"] },
        })
        .to_string();
        let answer = read_exposure_assessment_answer(Some(&content));
        assert_eq!(
            answer,
            Some(DraftAnswer::from([
                (
                    DraftPart::Explanation,
                    DraftedPart {
                        markdown: "It was open.".to_string(),
                        // An id is put on one line; one too long is left out.
                        facts: vec!["F1".to_string(), "F2".to_string()],
                    }
                ),
                (
                    DraftPart::PeopleNotice,
                    DraftedPart {
                        markdown: "Your data.".to_string(),
                        facts: Vec::new(),
                    }
                ),
            ]))
        );
        // In a code fence, as a model may write it.
        assert!(
            read_exposure_assessment_answer(Some(&format!("```json\n{content}\n```"))).is_some()
        );
        assert_eq!(
            read_exposure_assessment_answer(Some("{}")),
            Some(DraftAnswer::new())
        );
    }

    #[test]
    fn an_answer_that_is_not_the_object_asked_for_is_none() {
        for content in [
            "The store was open.",
            "Here it is: {\"explanation\": null}",
            "{\"explanation\": {\"markdown\": \"It was open.\"}}",
            "{\"explanation\": {\"markdown\": 7, \"facts\": []}}",
            "[]",
        ] {
            assert_eq!(
                read_exposure_assessment_answer(Some(content)),
                None,
                "{content}"
            );
        }
        assert_eq!(read_exposure_assessment_answer(None), None);
    }

    #[test]
    fn a_part_s_words_are_cut_at_twice_what_a_part_keeps() {
        let long = "x".repeat(MAX_EXPOSURE_EXPLANATION_LENGTH * 3);
        let content = json!({ "explanation": { "markdown": long, "facts": ["F1"] } }).to_string();
        let answer = read_exposure_assessment_answer(Some(&content)).unwrap_or_default();
        assert_eq!(
            answer
                .get(&DraftPart::Explanation)
                .map(|part| part.markdown.chars().count()),
            Some(MAX_EXPOSURE_EXPLANATION_LENGTH * 2)
        );
    }

    #[test]
    fn the_prompt_asks_for_each_part_with_the_notice_due_first_and_the_facts() {
        let built = AiComplianceFacts {
            facts: vec![
                json!({ "id": "F1", "key": "store", "kind": "StoreIdentity" }),
                json!({ "id": "F2", "key": "obligation:gdpr-art-33", "kind": "BreachObligation" }),
            ],
            data: vec![Data::object(vec![("id", Data::text("F1"))])],
            ..AiComplianceFacts::default()
        };
        let prompt = case_exposure_prompt(
            &built,
            &[DraftPart::Explanation, DraftPart::RegulatorNotice],
            Some("gdpr-art-33"),
            "de",
        );
        assert!(prompt
            .instructions
            .contains("You are OneUptime AI, writing up the assessment of a data exposure"));
        assert!(prompt
            .instructions
            .contains("Write in the language whose code is \"de\"."));
        assert!(prompt
            .instructions
            .contains("The explanation is at most 1200 characters, each notice at most 6000."));
        assert_eq!(
            prompt.data.to_value(),
            json!({
                "write": [
                    { "part": "explanation", "write": DraftPart::Explanation.ask() },
                    { "part": "regulatorNotice", "write": DraftPart::RegulatorNotice.ask() },
                ],
                "dueFirst": "F2",
                "facts": [{ "id": "F1" }],
            })
        );
        // Sent in the order it was built: what to write first.
        assert!(prompt
            .data
            .to_json_text()
            .starts_with("{\"write\":[{\"part\":\"explanation\""));
        // A notice due first that is none of the facts is left out.
        let prompt = case_exposure_prompt(
            &built,
            &[DraftPart::PeopleNotice],
            Some("hipaa-164-404"),
            "en",
        );
        assert!(prompt.data.get("dueFirst").is_none());
        let prompt = case_exposure_prompt(&built, &[DraftPart::PeopleNotice], None, "en");
        assert!(prompt.data.get("dueFirst").is_none());
    }
}

//! What OneUptime AI is asked about a Data Security issue: its analysis (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityIssuePrompt.ts` at `9d77202ce4e`).
//!
//! The analysis is told what OneUptime knows about the issue, as facts each with an id
//! ([`super::input::analysis_facts`]), and answers one strict JSON object: the verdict and one line
//! on each question, each naming the facts it rests on. This module holds what it is asked, in
//! OneUptime's own words; every fact is the builder's.

use super::facts::{AnalysisAnswer, Part, MAX_LINE_LENGTH, PARTS, VERDICTS};
use super::input::{analysis_facts, DataTypeNamer, Dossier, Marks, Prompt};
use super::strict_answer::{read_strict_answer, Shape};
use crate::data_security::checks::is_telemetry_finding_check;
use ou_ai::ai_context::AiContextActivity;
use serde_json::Value;
use std::collections::BTreeMap;

/// The most the analysis's answer may be (`DATA_SECURITY_ANALYSIS_MAX_TOKENS`).
pub const ANALYSIS_MAX_TOKENS: u32 = 1500;
/// How it is sampled: low, so the same facts get the same verdict
/// (`DATA_SECURITY_ANALYSIS_TEMPERATURE`).
pub const ANALYSIS_TEMPERATURE: f64 = 0.2;

/// The languages the analysis is written in, by code, with their English names
/// (`SUPPORTED_DASHBOARD_LANGUAGES`).
const LANGUAGE_NAMES: [(&str, &str); 18] = [
    ("en", "English"),
    ("de", "German"),
    ("fr", "French"),
    ("es", "Spanish"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("nl", "Dutch"),
    ("da", "Danish"),
    ("no", "Norwegian"),
    ("sv", "Swedish"),
    ("ru", "Russian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("zh-CN", "Chinese (Simplified)"),
    ("zh-TW", "Chinese (Traditional)"),
    ("hi", "Hindi"),
    ("fa", "Persian"),
    ("ar", "Arabic"),
];

/// `getAnalysisLanguageName`: the language a code names, in English; English for one it does not.
pub fn analysis_language_name(language: &str) -> &'static str {
    LANGUAGE_NAMES
        .iter()
        .find(|(code, _)| *code == language)
        .map_or("English", |(_, name)| name)
}

const ANALYST_ROLE: &str = "You are OneUptime's data security analyst. OneUptime Data Security found an issue on one of the team's data stores, and a person must decide quickly what to do about it. The user message holds what OneUptime knows about the issue, as facts, each with an id.";

const ANALYST_QUESTIONS: [&str; 7] = [
    "Answer from the facts alone:",
    "- verdict: is the issue real? One of: \"Real\" - the risk is there, and nothing in the facts says it is meant to be; \"LikelyByDesign\" - the facts say it is meant to be so, such as a public website's images, a public dataset or a store marked public by design, and nothing sensitive is at risk; \"LikelyWrongFinding\" - the facts say the check misread the store, such as a field a detector misread, or a data type the store's name, kind or tags show it cannot hold; \"CannotTell\" - the facts do not say. Never answer \"LikelyByDesign\" for a store of Restricted data: secrets, card numbers, health records.",
    "- reason: why that verdict, in one sentence.",
    "- risk: what the issue puts at risk: the data and about how many records, who can reach it (the riskiest first), copies of its data in other stores, and the security cases on it.",
    "- breaks: what the fix would break: the services seen using the store and how recently, the identities that used their access in the last 90 days, and the grants the fix removes that something still uses. When nothing uses it, say that nothing OneUptime can see uses it.",
    "- path: the shortest path to fixed: what contains it now (the response action and whether it can run, or the change OneUptime AI proposed), then what fixes the cause (the code that declares the store), and who should do it (the store's owners, or that nobody owns it).",
    "- draft: only when the verdict is \"LikelyByDesign\" or \"LikelyWrongFinding\", the reason a person would give for accepting the risk, or for saying it is not an issue, in one sentence. Otherwise null.",
];

const TELEMETRY_NOTE: &str = "This issue is in a service's telemetry. Its fix is a scrub rule at ingest, then a change to the code that writes the data. A scrub rule hides the data in OneUptime only, so anything that searches or charts by that attribute sees it masked.";

/// `getAnalystRules`.
fn analyst_rules(language_name: &str) -> [String; 4] {
    [
        format!(
            "Write reason, risk, breaks, path and draft each as one or two plain sentences of at most {} characters, in {language_name}. No Markdown, no links, and no fact ids in the text.",
            MAX_LINE_LENGTH - 100
        ),
        "Name stores, identities, services and repositories as the facts name them, and copy numbers exactly. Never invent a fact: say only what the facts say.".to_string(),
        "Each of them lists, in facts, the ids of the facts it rests on, such as I1, S1 or R2. A line that rests on no fact is dropped.".to_string(),
        format!(
            "Answer with JSON only, exactly: {{\"verdict\": \"{}\", \"reason\": {{\"text\": \"...\", \"facts\": [\"S2\"]}}, \"risk\": {{\"text\": \"...\", \"facts\": [\"S1\", \"R0\"]}}, \"breaks\": {{\"text\": \"...\", \"facts\": [\"U1\"]}}, \"path\": {{\"text\": \"...\", \"facts\": [\"A1\", \"D1\", \"O1\"]}}, \"draft\": null}}",
            VERDICTS[0]
        ),
    ]
}

/// `getDataSecurityAnalystInstructions`: the four questions, the verdicts, how to write each line
/// and in which language, and that every line names its facts; a telemetry issue's fix said for
/// what it is.
pub fn analyst_instructions(check_id: &str, language: &str) -> String {
    let mut lines: Vec<String> = vec![ANALYST_ROLE.to_string()];
    if is_telemetry_finding_check(check_id) {
        lines.push(TELEMETRY_NOTE.to_string());
    }
    lines.extend(ANALYST_QUESTIONS.iter().map(|line| (*line).to_string()));
    lines.extend(analyst_rules(analysis_language_name(language)));
    lines.join("\n")
}

/// `buildIssueAnalysisPrompt` (`buildAnalyzeIssuePrompt`): the analyst's instructions after the
/// team's AI context, and the issue's facts as data.
pub fn issue_analysis_prompt(
    dossier: &Dossier,
    language: &str,
    namer: &DataTypeNamer,
    ai_context: Option<&AiContextActivity>,
) -> Prompt {
    let mut marks = Marks::default();
    let built = analysis_facts(dossier, namer, &mut marks);
    let instructions = analyst_instructions(&dossier.issue.check_id, language);
    let instructions = match ai_context {
        Some(context) => context.with_prompt(&instructions),
        None => instructions,
    };
    Prompt::new(&instructions, built.data, &marks)
}

/// The most a line of the answer may be before it is cut.
const MAX_ANSWER_LINE_LENGTH: usize = 1000;
/// The most fact ids a line may name.
const MAX_ANSWER_FACT_IDS: usize = 24;

fn answer_line() -> Shape {
    Shape::optional(Shape::nullable(Shape::Object(vec![
        ("text", Shape::text(MAX_ANSWER_LINE_LENGTH).one_line()),
        (
            "facts",
            Shape::list(
                Shape::text(12).refused_when_too_long().one_line(),
                MAX_ANSWER_FACT_IDS,
            ),
        ),
    ])))
}

/// `DATA_SECURITY_ANALYSIS_ANSWER`: a verdict of the four, and each line as its text and the ids
/// of the facts it rests on; a line may be null or left out.
pub fn analysis_answer_shape() -> Shape {
    Shape::Object(vec![
        (
            "verdict",
            Shape::text(40)
                .refused_when_too_long()
                .one_line()
                .one_of(&VERDICTS),
        ),
        ("reason", answer_line()),
        ("risk", answer_line()),
        ("breaks", answer_line()),
        ("path", answer_line()),
        ("draft", answer_line()),
    ])
}

/// `readDataSecurityAnalysisAnswer`: OneUptime AI's answer as the analysis reads it, before it is
/// held to its facts, or `None`: not one JSON object of the shape asked for.
pub fn read_analysis_answer(content: &str) -> Option<AnalysisAnswer> {
    let answer = read_strict_answer(content, &analysis_answer_shape())?;
    let verdict = answer.get("verdict")?.as_str()?.to_string();
    let mut lines = BTreeMap::new();
    for part in PARTS {
        let Some(line) = answer.get(part.as_str()).and_then(Value::as_object) else {
            continue;
        };
        let text = line
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let facts = line
            .get("facts")
            .and_then(Value::as_array)
            .map(|facts| {
                facts
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        lines.insert(part, (text, facts));
    }
    Some(AnalysisAnswer { verdict, lines })
}

/// The part an answer's key is.
pub fn part_named(name: &str) -> Option<Part> {
    PARTS.into_iter().find(|part| part.as_str() == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_analyst_is_asked_in_the_issues_language_and_told_a_telemetry_fix_for_what_it_is() {
        let asked = analyst_instructions("public-read", "de");
        assert!(asked.starts_with("You are OneUptime's data security analyst."));
        assert!(asked.contains("of at most 300 characters, in German."));
        assert!(!asked.contains("This issue is in a service's telemetry."));
        assert!(asked.ends_with(
            "\"path\": {\"text\": \"...\", \"facts\": [\"A1\", \"D1\", \"O1\"]}, \"draft\": null}"
        ));
        assert!(analyst_instructions("secrets-in-telemetry", "xx")
            .contains("This issue is in a service's telemetry."));
        assert_eq!(analysis_language_name("zh-TW"), "Chinese (Traditional)");
        assert_eq!(analysis_language_name("xx"), "English");
    }

    #[test]
    fn the_answer_is_read_as_its_shape() {
        let answer = read_analysis_answer(
            r#"{"verdict": "Real", "reason": {"text": "It is open.", "facts": ["S2"]}, "risk": null, "draft": null}"#,
        );
        assert_eq!(
            answer.as_ref().map(|answer| answer.verdict.as_str()),
            Some("Real")
        );
        assert_eq!(
            answer.map(|answer| answer.lines.keys().copied().collect::<Vec<_>>()),
            Some(vec![Part::Reason])
        );
        assert_eq!(read_analysis_answer(r#"{"verdict": "Unsure"}"#), None);
    }
}

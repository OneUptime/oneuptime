//! What a run that read its team's notes is told about the language it writes in
//! (`InvestigationReportLanguagePrompt.ts`).
//!
//! The notes may ask for another language, and the card lays a report out by its headings: so
//! the run is given each language's words for the headings and labels that its own instructions
//! ask for. English stays the language where the notes ask for none.

use super::languages::{Term, ENGLISH, LANGUAGES};
use crate::ai_context::AiContextActivity;

/// What the table says, and what stays as it is in any language
/// (`REPORT_LANGUAGE_INSTRUCTIONS`).
const INSTRUCTIONS: &str = r#"The team's notes at the start of this prompt may ask you to write in a language other than English. If they do, write your whole answer in that language, and write each heading and label the table below names in English exactly as that language's row gives it; write any other heading in that language's own words. If they do not, write in English. In any language, keep these as they are: code, commands, queries, identifiers, metric and service names, citation markers like [C1], quoted data, an incident or an alert you name, written "incident #12" or "alert #3", and every line, key, value or block the instructions above require in a fixed form."#;

/// A run's instructions with its team's notes in front, and behind them the words of every
/// language for the headings they ask for (`AIInvestigationEngine.getSystemInstructions`). A run
/// that read no notes is told what it always was.
pub fn with_ai_context(ai_context: Option<&AiContextActivity>, mut instructions: String) -> String {
    let Some(ai_context) = ai_context else {
        return instructions;
    };
    if let Some(table) = words_for(&instructions) {
        instructions.push_str("\n\n");
        instructions.push_str(&table);
    }
    ai_context.with_prompt(&instructions)
}

/// The terms a run's instructions ask for, by their words in English: a heading in bold
/// ("**Summary**"), the label of an impact's line in bold with its colon ("**Users:**").
fn terms_of(instructions: &str) -> Vec<Term> {
    Term::ALL
        .into_iter()
        .filter(|term| {
            let word = ENGLISH.of(*term);
            let colon = if term.is_impact_label() { ":" } else { "" };
            instructions.contains(&format!("**{word}{colon}**"))
        })
        .collect()
}

/// [`INSTRUCTIONS`] and the table, a row for each language; `None` where the instructions ask for
/// none of its words.
fn words_for(instructions: &str) -> Option<String> {
    let terms = terms_of(instructions);
    if terms.is_empty() {
        return None;
    }
    let row = |name: &str, word: &dyn Fn(Term) -> &'static str| {
        let words: Vec<&str> = terms.iter().map(|term| word(*term)).collect();
        format!("| {name} | {} |", words.join(" | "))
    };
    let mut lines = vec![
        INSTRUCTIONS.to_string(),
        String::new(),
        row("Language", &|term| ENGLISH.of(term)),
        row("---", &|_| "---"),
    ];
    lines.extend(
        LANGUAGES
            .iter()
            .map(|language| row(language.name, &|term| language.words.of(term))),
    );
    Some(lines.join("\n"))
}

#[cfg(test)]
#[path = "instructions_tests.rs"]
mod tests;

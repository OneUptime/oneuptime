use super::*;
use crate::investigation_engine::INVESTIGATION_PERSONA;
use crate::report_text::sections::Report;

/// A fix's instructions, as far as they say what to write.
const FIX: &str = "Write your final answer with exactly these markdown sections:
**Summary** — one or two sentences: what is wrong and what you propose.
**Diagnosis** — what you found, each factual claim cited [C#].
**Recommendations** — anything a person should still do.";

/// A security case's, the same.
const SECURITY_CASE: &str = "Write a short note with these sections, in this order:
**Summary** - one or two sentences.
**Assessment** - what it most likely is.
**Evidence** - the findings behind it, each cited [C#].
**Suggested next steps** - concrete actions for the analyst.";

fn notes(text: &str) -> Option<AiContextActivity> {
    AiContextActivity::compose(Some(text), &[])
}

/// The table's rows, each a list of its cells.
fn rows(prompt: &str) -> Vec<Vec<&str>> {
    prompt
        .lines()
        .filter_map(|line| line.strip_prefix("| ")?.strip_suffix(" |"))
        .map(|row| row.split(" | ").collect())
        .collect()
}

#[test]
fn a_run_that_read_notes_is_told_the_words_for_the_headings_it_is_asked_for() {
    for (instructions, words, chinese) in [
        (
            INVESTIGATION_PERSONA,
            vec![
                "Summary",
                "Impact",
                "Most likely root cause",
                "Evidence",
                "Ruled out",
                "Suggested next steps",
                "Users",
                "Services",
                "SLOs",
            ],
            "| Chinese (Simplified), 简体中文 | 摘要 | 影响 | 最可能的根本原因 | 证据 | 已排除的原因 | 建议的后续步骤 | 用户 | 服务 | SLOs |",
        ),
        (
            SECURITY_CASE,
            vec!["Summary", "Evidence", "Suggested next steps"],
            "| Chinese (Simplified), 简体中文 | 摘要 | 证据 | 建议的后续步骤 |",
        ),
        (
            FIX,
            vec!["Summary"],
            "| Chinese (Simplified), 简体中文 | 摘要 |",
        ),
    ] {
        let ai_context = notes("用中文回复");
        let prompt = with_ai_context(ai_context.as_ref(), instructions.to_string());

        // The notes, what the run is asked, then the table: a header and a row a language.
        let (before, table) = prompt.split_once(INSTRUCTIONS).unwrap_or_default();
        assert!(before.contains("用中文回复"), "{prompt}");
        assert!(before.ends_with(&format!("{instructions}\n\n")), "{prompt}");
        assert!(table.starts_with("\n\n| Language | Summary |"), "{prompt}");
        assert!(prompt.lines().any(|line| line == chinese), "{prompt}");
        let rows = rows(table);
        assert_eq!(rows.len(), LANGUAGES.len() + 2);
        assert_eq!(rows[0][1..], words);
        assert!(rows[1].iter().all(|cell| *cell == "---"), "{prompt}");
        for (row, language) in rows[2..].iter().zip(&LANGUAGES) {
            assert_eq!(row[0], language.name);
            assert_eq!(row.len(), words.len() + 1, "{prompt}");
        }
    }
}

#[test]
fn a_run_without_notes_is_told_what_it_always_was() {
    for instructions in [INVESTIGATION_PERSONA, SECURITY_CASE, FIX] {
        let prompt = with_ai_context(None, instructions.to_string());
        assert_eq!(prompt, instructions);
    }
}

#[test]
fn instructions_that_ask_for_no_heading_get_no_table() {
    let instructions = "Write a summary, then the evidence, then the impact on users.";
    let ai_context = notes("用中文回复");
    let prompt = with_ai_context(ai_context.as_ref(), instructions.to_string());
    let expected = ai_context.map(|ai_context| ai_context.with_prompt(instructions));
    assert_eq!(Some(prompt), expected);
}

#[test]
fn a_report_written_by_a_row_is_read_as_the_english_one() {
    let ai_context = notes("Antworte auf Deutsch.");
    let prompt = with_ai_context(ai_context.as_ref(), INVESTIGATION_PERSONA.to_string());
    let report = |words: &[&str]| {
        let text = |at: usize, body: &str| format!("**{}**\n{body}\n\n", words[at]);
        let impact = format!(
            "- **{}:** 30\n- **{}：** api\n- **{}:** 1",
            words[7], words[8], words[9]
        );
        [
            text(1, "S [C1]."),
            text(2, &impact),
            text(3, "R [C1]."),
            text(4, "- E [C1]"),
            text(5, "- **X:** Y [C2]."),
            text(6, "1. N."),
        ]
        .concat()
    };
    let rows = rows(&prompt);
    let kinds = |row: &[&str]| -> Vec<_> {
        Report::read(&report(row))
            .sections
            .iter()
            .map(|(kind, _)| *kind)
            .collect()
    };
    let english = kinds(&rows[0]);
    assert_eq!(english.len(), 6);
    for row in &rows[2..] {
        assert_eq!(kinds(row), english, "{row:?}");
    }
}

use super::*;
use crate::report_text::languages::LANGUAGES;
use SectionKind::{Evidence, Impact, NextSteps, RootCause, RuledOut, Summary};

/// The section a line's label names and what follows it on the line.
fn section_and_body(line: &str) -> Option<(SectionKind, &str)> {
    match label_line(line)? {
        LabelLine {
            label: Some(Label::Section(kind)),
            body,
            ..
        } => Some((kind, body)),
        _ => None,
    }
}

/// The ways a section's label is written, with its text on the line below.
fn alone(label: &str) -> Vec<String> {
    vec![
        format!("**{label}**"),
        format!("**{label}:**"),
        format!("**{label}：**"),
        format!("**{label}**:"),
        format!("__{label}__"),
        format!("***{label}***"),
        format!("## {label}"),
        format!("### {label}："),
        format!("# {label} #"),
        format!("## **{label}:**"),
        format!("## 🔍 {label}"),
        format!("## 3. {label}"),
        format!("{label}:"),
        format!("  **{label}**"),
        format!("**{label} (high confidence)**"),
        format!("**{label}（高置信度）**"),
        format!("**{label}** (medium confidence)"),
        format!("**{label}**（中等置信度）"),
        format!("## {label}（草稿）"),
    ]
}

/// The ways it is written with its text behind it, each with "Text." for a body.
fn with_text(label: &str) -> Vec<String> {
    vec![
        format!("**{label}:** Text."),
        format!("**{label}：** Text."),
        format!("**{label}**: Text."),
        format!("**{label}**：Text."),
        format!("**{label}** — Text."),
        format!("**{label}** – Text."),
        format!("**{label}** - Text."),
        format!("**{label}** -- Text."),
        format!("**{label}**—Text."),
        format!("***{label}*** — Text."),
        format!("**{label}** (medium confidence) — Text."),
        format!("**{label}:** (medium confidence) Text."),
        format!("**{label}**（中等置信度）：Text."),
        format!("## {label}: Text."),
        format!("## {label} — Text."),
        format!("## {label} - Text."),
        format!("## **{label}** — Text."),
        format!("{label}: Text."),
        format!("{label}：Text."),
        format!("{label} (urgent): Text."),
        format!("{label}（可能）：Text."),
    ]
}

#[test]
fn a_known_word_heads_its_section_however_it_is_written() {
    let english = [
        (Summary, vec!["Summary", "TL;DR", "TLDR", "SUMMARY"]),
        (
            Impact,
            vec![
                "Impact",
                "Customer impact",
                "Blast radius",
                "Who is affected",
            ],
        ),
        (
            RootCause,
            vec![
                "Most likely root cause",
                "Likely root cause",
                "Probable root cause",
                "Root cause",
                "most likely ROOT cause",
                "Root cause hypothesis",
            ],
        ),
        (
            Evidence,
            vec![
                "Evidence",
                "Key evidence",
                "Supporting evidence",
                "Key findings",
                "Findings",
            ],
        ),
        (
            RuledOut,
            vec![
                "Ruled out",
                "What was ruled out",
                "Other causes checked",
                "Hypotheses ruled out",
            ],
        ),
        (
            NextSteps,
            vec![
                "Suggested next steps",
                "Next steps",
                "Recommended next steps",
                "Recommended actions",
                "Recommendations",
            ],
        ),
    ];
    let mut words: Vec<(SectionKind, &str)> = Vec::new();
    for (kind, labels) in &english {
        words.extend(labels.iter().map(|label| (*kind, *label)));
    }
    for language in &LANGUAGES {
        for term in Term::ALL {
            if let Some(kind) = section_of(term) {
                words.extend(language.words_for(term).map(|word| (kind, word)));
            }
        }
    }
    assert!(words.len() > 200, "{}", words.len());

    for (kind, word) in words {
        for line in &alone(word) {
            assert_eq!(section_and_body(line), Some((kind, "")), "{line}");
        }
        for line in &with_text(word) {
            assert_eq!(section_and_body(line), Some((kind, "Text.")), "{line}");
        }
    }
}

#[test]
fn a_word_within_a_text_heads_nothing() {
    for line in [
        // Bold words a sentence goes on from.
        "**Root cause** is still unclear.",
        "**Root cause** (low confidence) is unclear.",
        "**连接池**很小。",
        "**Root cause: pool exhaustion** is likely",
        // Words the server does not know, with a text behind them.
        "**Customers:** (high) users could not pay.",
        "Customers: checkout is down.",
        "结账服务：仍然失败。",
        "https://example.com/summary",
        // An item of a list, a quote and code.
        "- **Root cause** — in a list",
        "1. Evidence: pool at 100%",
        "> **Evidence** — in a quote",
        "    **Most likely root cause** — in code",
        "\tRoot cause: in code",
        // No heading: a number of a record, an empty heading, a rule across the page.
        "#6954 had the same cause.",
        "##",
        "## ###",
        "---",
        "*****",
        "**_**",
        "** **",
        "",
    ] {
        let label = label_line(line);
        assert!(label.is_none(), "{line}: {label:?}");
    }
}

#[test]
fn a_label_of_the_models_own_stands_alone() {
    for (line, level) in [
        ("**Scope**", 0),
        ("**Confidence: medium**", 0),
        ("**诊断**", 0),
        // Without its full stop a sentence in bold is a heading.
        ("**连接池在发布后被调小**", 0),
        ("## Timeline:", 2),
        ("### on-call rotation", 3),
        ("## Notes on C#", 2),
        ("### Rollout ###", 3),
        ("## Summary-ish", 2),
        // The word of an impact's line heads no section of the report.
        ("**用户**", 0),
        ("**Benutzer:**", 0),
    ] {
        let expected = LabelLine {
            label: None,
            body: "",
            is_bare: true,
            level,
        };
        assert_eq!(label_line(line), Some(expected), "{line}");
    }
    for line in [
        "**The pool was exhausted at 18:01.**",
        "**Wait time spiked [C2]**",
        &format!("**{}long emphasis**", "very ".repeat(20)),
        // A sentence ends as its script ends one.
        "**连接池在发布后被调小。**",
        "**连接池被调小了吗？**",
        "**接続プールが縮小されました！**",
        "**هل تم تقليص المجمع؟**",
        "**पूल छोटा किया गया।**",
    ] {
        assert_eq!(label_line(line), None, "{line}");
    }
}

#[test]
fn the_evidence_oneuptime_lists_is_no_section_of_the_models() {
    for line in [
        "**Evidence checked**",
        "## Evidence checked",
        "Evidence checked:",
    ] {
        let label = label_line(line).map(|line| line.label);
        assert_eq!(label, Some(Some(Label::EvidenceChecked)), "{line}");
    }
}

#[test]
fn a_heading_says_how_deep_it_is() {
    for (line, level) in [
        ("# Summary", 1),
        ("## Summary: text", 2),
        ("   ### **Summary**", 3),
        ("###### Summary", 6),
        ("**Summary**", 0),
        ("Summary: text", 0),
    ] {
        assert_eq!(
            label_line(line).map(|line| line.level),
            Some(level),
            "{line}"
        );
    }
    assert_eq!(label_line("####### Summary"), None);
}

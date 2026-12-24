use super::*;
use crate::governance::{AIAgentRunLimits, AIRunStopReason, AIRunTimeLimitSource};

/// A report's sections, each as its kind and its text.
fn sections(markdown: &str) -> Vec<String> {
    Report::read(markdown)
        .sections
        .iter()
        .map(|(kind, text)| format!("{kind:?}: {text}"))
        .collect()
}

#[test]
fn a_report_is_cut_at_the_words_that_are_known() {
    let report = "Checkout is down.\n\n\
        **Summary:** The pool ran dry [C1].\nCheckout fails.\n\n\
        **Impact**\n- **Users:** 1,240 failed requests [C2].\n\n\
        **Most likely root cause** (medium confidence) — Release 2026.09.14 set the pool to 10 [C1].\n\n\
        Nothing else changed.\n\n\
        Evidence:\n- waits rose from 0 to 1,900 [C1]\n\n\
        ### Ruled out\n- **A traffic spike:** requests were flat [C2].\n\n\
        ## Next steps - on-call first\n1. Roll back.";
    assert_eq!(
        sections(report),
        [
            "Summary: The pool ran dry [C1].\nCheckout fails.",
            "Impact: - **Users:** 1,240 failed requests [C2].",
            "RootCause: Release 2026.09.14 set the pool to 10 [C1].\n\nNothing else changed.",
            "Evidence: - waits rose from 0 to 1,900 [C1]",
            "RuledOut: - **A traffic spike:** requests were flat [C2].",
            "NextSteps: on-call first\n1. Roll back.",
        ]
    );
    // Any line end is read as one.
    for end in ["\r\n", "\r"] {
        assert_eq!(sections(&report.replace('\n', end)), sections(report));
    }
    // The first section of a kind that says something is the one that counts.
    let report = Report::read("**Summary**\n\n## Summary\nFirst.\n\nTL;DR: Second.");
    assert_eq!(report.section(SectionKind::Summary), Some("First."));
    assert_eq!(report.section(SectionKind::RootCause), None);
}

#[test]
fn a_text_without_a_known_word_has_no_sections() {
    for text in [
        "",
        "  \n\t\n",
        "Checkout fails since 14:02.",
        "## Context\nSomething odd.\n\n**Background**\nMore.",
        "**Summary**\n\n**Most likely root cause**",
    ] {
        assert!(sections(text).is_empty(), "{text}");
        assert_eq!(Report::read(text).text, text.trim(), "{text}");
    }
}

#[test]
fn a_label_with_nothing_under_it_is_no_section() {
    for (report, expected) in [
        (
            "**Summary**\n\n**Most likely root cause**\n\n**Evidence**\n- A.",
            vec!["Evidence: - A."],
        ),
        // It is a line of the section before it.
        (
            "**Summary** — A.\n\n**Suggested next steps**\n1. Roll back\n**Confidence: medium**\n\n## Owner",
            vec!["Summary: A.", "NextSteps: 1. Roll back\n**Confidence: medium**\n\n## Owner"],
        ),
        // A heading as high as another stands beside it, never under it.
        (
            "## Summary\nA.\n## Scope\n## Timeline\n- 18:01\n## Most likely root cause\n## Open questions\n- Why?",
            vec!["Summary: A.\n## Scope", "Other: - 18:01", "Other: - Why?"],
        ),
    ] {
        assert_eq!(sections(report), expected, "{report}");
    }
}

#[test]
fn what_a_section_groups_stays_in_it() {
    for (report, expected) in [
        (
            "## Summary\nLatency rose.\n## Most likely root cause\n### Inconclusive\n## Evidence\n- x",
            vec!["Summary: Latency rose.", "RootCause: ### Inconclusive", "Evidence: - x"],
        ),
        (
            "## Most likely root cause\n### Pool exhaustion\nThe pool hit 100%.",
            vec!["RootCause: ### Pool exhaustion\nThe pool hit 100%."],
        ),
        (
            "## Evidence\n### Metrics\n- pool 100% [C1]\n### Logs\n- timeouts\n\n## Timeline\n- 18:01 deploy",
            vec![
                "Evidence: ### Metrics\n- pool 100% [C1]\n### Logs\n- timeouts",
                "Other: - 18:01 deploy",
            ],
        ),
        (
            "**Suggested next steps**\n### Immediate\n- Roll back\n### Later\n- Add an alert\n\n**Evidence**\n- x",
            vec![
                "NextSteps: ### Immediate\n- Roll back\n### Later\n- Add an alert",
                "Evidence: - x",
            ],
        ),
        // What was ruled out and who is affected, where a section's findings are grouped so.
        (
            "**Evidence**\n**Ruled out:**\n- the network\n**Supports:**\n- pool 100%",
            vec!["Evidence: **Ruled out:**\n- the network\n**Supports:**\n- pool 100%"],
        ),
        (
            "## Evidence\n- pool 100%\n### Ruled out\n- the network\n## Ruled out\n- a deploy",
            vec!["Evidence: - pool 100%\n### Ruled out\n- the network", "RuledOut: - a deploy"],
        ),
        (
            "**证据**\n**已排除的原因**\n- 网络",
            vec!["Evidence: **已排除的原因**\n- 网络"],
        ),
        // A label of the model's own groups what stands under it too.
        (
            "**Summary** — A.\n\n**Scope**\n**Customers**\n- EU checkout down\n\n## Timeline\n### Before\n- 18:01",
            vec!["Summary: A.", "Other: **Customers**\n- EU checkout down", "Other: ### Before\n- 18:01"],
        ),
    ] {
        assert_eq!(sections(report), expected, "{report}");
    }
}

#[test]
fn a_heading_of_the_models_own_ends_a_section_and_is_not_read_as_another() {
    let report =
        "## Context\nOdd.\n\n**Summary** — A.\n\n**Scope**\nEU users.\n\n## Timeline:\n- 18:01\n\n\
        **Suggested next steps**\n- Roll back.\n\n### Open questions\nWhy did the canary pass?";
    assert_eq!(
        sections(report),
        [
            "Summary: A.",
            "Other: EU users.",
            "Other: - 18:01",
            "NextSteps: - Roll back.",
            "Other: Why did the canary pass?",
        ]
    );
}

#[test]
fn a_line_that_goes_on_with_an_item_of_a_list_names_nothing() {
    for items in [
        "1. Roll back\n   **Why**\n   because the pool is dry\n2. Page the database team",
        "- pool dry\n  **Detail**\n  more\n- errors up",
        "1. Roll back\n   Evidence: pool at 100%\n2. Page the database team",
        "1. Pool at 100% [C1].\n   **Root cause:** a missing release [C2].\n2. Errors up [C3].",
        "- pool dry\n  ## Detail\n- errors up",
        "1. Roll back\n\n   **Why**\n\n   because the pool is dry\n2. Page the database team",
        "- pool dry\n  still the same item",
    ] {
        let report =
            format!("**Summary** — A.\n\n**Suggested next steps**\n{items}\n\n**Evidence**\n- x");
        let expected = [
            "Summary: A.",
            &format!("NextSteps: {items}"),
            "Evidence: - x",
        ];
        assert_eq!(sections(&report), expected, "{report}");
    }
    // An indented label outside of a list is one.
    assert_eq!(
        sections("- Roll back\n\nThen:\n  **Most likely root cause** — B."),
        ["RootCause: B."]
    );
}

#[test]
fn nothing_in_a_block_of_code_is_a_label() {
    for (code, is_open_to_the_end) in [
        ("```\n## Evidence\nRoot cause: fake\n```", false),
        ("~~~markdown\n**Suggested next steps**\n~~~", false),
        // A longer fence, or one of another mark, does not close it.
        ("````\n```\n**Evidence** — fake\n````", false),
        ("~~~\n```\n**Evidence** — fake\n~~~", false),
        ("```\n```bash\n**Evidence** — fake\n```", false),
        ("1. Run:\n   ```bash\n   **Evidence** — fake\n   ```", false),
        ("```\n**Evidence**\n\n## Impact", true),
    ] {
        let report = format!("**Summary**\n{code}\n\n**Suggested next steps**\n- B.");
        let expected = if is_open_to_the_end {
            vec![format!("Summary: {code}\n\n**Suggested next steps**\n- B.")]
        } else {
            vec![format!("Summary: {code}"), "NextSteps: - B.".to_string()]
        };
        assert_eq!(sections(&report), expected, "{report}");
    }
    // Three marks within a line open no block.
    assert_eq!(
        sections("**Summary** — A.\n```kubectl get pods``` is code.\n\n**Evidence**\n- B."),
        [
            "Summary: A.\n```kubectl get pods``` is code.",
            "Evidence: - B."
        ]
    );
}

/// Every note a limit ends a report with.
fn stop_notes() -> Vec<String> {
    let limits = |time_limit_source| AIAgentRunLimits {
        max_llm_calls: Some(7),
        max_tool_calls: Some(7),
        max_tokens: Some(7_000_000),
        time_limit_source,
        ..AIAgentRunLimits::default()
    };
    let mut notes = Vec::new();
    for source in [
        AIRunTimeLimitSource::Default,
        AIRunTimeLimitSource::Project,
        AIRunTimeLimitSource::IncidentInvestigation,
        AIRunTimeLimitSource::AlertInvestigation,
        AIRunTimeLimitSource::ChatApp,
    ] {
        for reason in [
            AIRunStopReason::TimeLimit,
            AIRunStopReason::ModelCalls,
            AIRunStopReason::ToolCalls,
            AIRunStopReason::Tokens,
            AIRunStopReason::Loop,
        ] {
            for url in [
                None,
                Some("https://oneuptime.example.com/dashboard/settings/ai"),
            ] {
                notes.push(limits(source).stop_note(reason, url));
            }
        }
    }
    notes
}

#[test]
fn the_note_of_a_limit_is_no_part_of_the_analysis() {
    let analysis = "**Summary** — A.\n\n**Suggested next steps**\n1. Roll back.";
    let notes = stop_notes();
    assert_eq!(notes.len(), 50);
    for note in &notes {
        let report = Report::read(&format!("{analysis}\n\n{note}\n"));
        assert_eq!(report, Report::read(analysis), "{note}");
        assert_eq!(Report::read(note).text, "", "{note}");
    }
    // The same words elsewhere are the model's own.
    let note = &notes[0];
    for (report, expected) in [
        (
            format!("**Summary** — A.\n{note}"),
            format!("Summary: A.\n{note}"),
        ),
        (
            format!("**Summary** — A.\n\n{note}\n\nB."),
            format!("Summary: A.\n\n{note}\n\nB."),
        ),
        (
            format!("**Summary** — A.\n\n```\n\n{note}"),
            format!("Summary: A.\n\n```\n\n{note}"),
        ),
        (
            "**Summary** — A.\n\n_This runner stopped at a limit._".to_string(),
            "Summary: A.\n\n_This runner stopped at a limit._".to_string(),
        ),
    ] {
        assert_eq!(sections(&report), [expected], "{report}");
    }
}

#[test]
fn a_long_report_is_read_in_time_in_line_with_its_length() {
    const LENGTH: usize = 200_000;
    let long = |unit: &str| unit.repeat(LENGTH / unit.len());
    let spaces = " ".repeat(LENGTH);
    let started = std::time::Instant::now();
    for report in [
        format!("## a{spaces}#b"),
        format!("**Summary{spaces}x**"),
        format!("Summary{spaces}x"),
        format!("## Summary{spaces}-{spaces}x"),
        format!("**Summary**\n{}body", long("**Label**\n")),
        format!("**Summary** — a\n{}", long("### Label\n")),
        format!("**Summary** — a\n- item\n{}", long("   **Why**\n")),
        format!("摘要：{}", long("摘")),
        format!("摘要{}", long("：")),
        format!("**{}**", long("摘要：")),
        format!("**摘要**（{}", long("中")),
        format!("**摘要**{}）", long("（")),
        format!("## {}", long("ـ\u{200C}")),
        long("**影响**："),
        long("**摘要**\n结账失败。\n"),
        long("**_"),
        long("**Finding**\nA line with **bold** text [C1].\n\n"),
    ] {
        let read = Report::read(&report);
        assert!(read.text.len() <= report.len());
    }
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}

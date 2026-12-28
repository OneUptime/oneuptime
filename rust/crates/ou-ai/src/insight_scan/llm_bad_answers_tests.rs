use std::collections::HashSet;

use super::{evaluate_bad_answer_rows, AnswerIssue, BadAnswerSliceRow, IssueBreakdown};

fn bad_row(
    service: &str,
    op: &str,
    recent_calls: u64,
    recent_bad: u64,
    base_calls: u64,
    base_bad: u64,
) -> BadAnswerSliceRow {
    BadAnswerSliceRow {
        service_id: service.to_string(),
        model: "gpt-4o".to_string(),
        operation_name: op.to_string(),
        provider: "openai".to_string(),
        recent_call_count: recent_calls,
        recent_bad_answer_count: recent_bad,
        baseline_call_count: base_calls,
        baseline_bad_answer_count: base_bad,
        issue_breakdown: IssueBreakdown {
            failed: recent_bad,
            refused: 0,
            cut_off: 0,
            empty: 0,
            flagged: 0,
        },
        sample_trace_id: "0123456789abcdef0123456789abcdef".to_string(),
    }
}

#[test]
fn answer_issue_labels_and_evaluate_bad_answer_rows_tiebreakers() {
    for (issue, wire, title) in [
        (AnswerIssue::Failed, "failed", "Failed"),
        (AnswerIssue::Refused, "refused", "Refused"),
        (AnswerIssue::CutOff, "cut_off", "Cut off"),
        (AnswerIssue::Empty, "empty", "Empty"),
        (AnswerIssue::Flagged, "flagged", "Flagged"),
    ] {
        assert_eq!(issue.as_str(), wire);
        assert_eq!(issue.title(), title);
    }

    // Same rate delta (+20pp: 25% vs 5%), tiebreak by recent_bad_answer_count, then multiplier, then fingerprint
    let rows = vec![
        bad_row("svc-1", "z_op", 100, 25, 100, 5), // delta 20pp, bad 25, mult 5x
        bad_row("svc-1", "a_op", 100, 25, 100, 5), // delta 20pp, bad 25, mult 5x (wins fp over z_op)
        bad_row("svc-2", "m_op", 200, 50, 200, 10), // delta 20pp, bad 50 (wins count)
        bad_row("svc-3", "mult_op", 100, 25, 100, 5), // same
        bad_row("svc-restricted", "r_op", 100, 80, 100, 1),
    ];
    let restricted: HashSet<String> = ["svc-restricted".to_string()].into_iter().collect();
    let findings = evaluate_bad_answer_rows(&rows, &restricted, 1.0);
    assert_eq!(findings.len(), 4);
    assert_eq!(findings[0].row.operation_name, "m_op");
    assert_eq!(findings[1].row.operation_name, "a_op");
    assert_eq!(findings[2].row.operation_name, "z_op");
}

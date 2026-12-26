use super::*;
use crate::draft_prompts::NoteAudience;
use crate::state::DraftKind;

#[test]
fn parse_transcript_lines_handles_tsv_vtt_srt_plaintext_and_empty() {
    ou_testkit::trace_everything();
    assert!(parse_transcript_lines("   \n\t \n").is_empty());

    // Stored TSV format
    let tsv =
        "00:00:01\tAlice\tPrimary DB fell over\n00:00:05\t\tRestarting pool\n00:00:09\tBob\t   ";
    let tsv_lines = parse_transcript_lines(tsv);
    assert_eq!(tsv_lines.len(), 2);
    assert_eq!(tsv_lines[0].time.as_deref(), Some("00:00:01"));
    assert_eq!(tsv_lines[0].speaker.as_deref(), Some("Alice"));
    assert_eq!(tsv_lines[1].speaker, None);

    // WebVTT with <v Speaker>, NOTE/STYLE/REGION blocks, HTML entities, and Speaker: fallback
    let vtt = "\
WEBVTT

NOTE ignored header

STYLE
::cue { color: white; }

REGION
id:r1

00:00:02.500 --> 00:00:05.000
<v Priya Shah>DB &amp; cache &lt;ok&gt; &quot;yes&quot; &#39;now&#39;&nbsp;&lrm;&rlm;</v>

01:02:03.000 --> 01:02:06.000
Bob Smith: Checked failover &apos;done&apos;
";
    let vtt_lines = parse_transcript_lines(vtt);
    assert_eq!(vtt_lines.len(), 2);
    assert_eq!(vtt_lines[0].time.as_deref(), Some("00:00:02"));
    assert_eq!(vtt_lines[0].speaker.as_deref(), Some("Priya Shah"));
    assert_eq!(vtt_lines[0].text, "DB & cache <ok> \"yes\" 'now'");
    assert_eq!(vtt_lines[1].time.as_deref(), Some("01:02:03"));
    assert_eq!(vtt_lines[1].speaker.as_deref(), Some("Bob Smith"));
    assert_eq!(vtt_lines[1].text, "Checked failover 'done'");

    // SRT with numeric cue ids & comma decimals
    let srt = "1\n00:01:10,200 --> 00:01:15,000\nDana：Scaled replicas\n";
    let srt_lines = parse_transcript_lines(srt);
    assert_eq!(srt_lines.len(), 1);
    assert_eq!(srt_lines[0].time.as_deref(), Some("00:01:10"));
    assert_eq!(srt_lines[0].speaker.as_deref(), Some("Dana"));
    assert_eq!(srt_lines[0].text, "Scaled replicas");

    // Plain text with standalone timestamp, inline [MM:SS] timestamp, http:// non-speaker, and digits non-speaker
    let plain = "\
00:03:00
Alice: Rollback started
[04:15] https://status.example.com/123 is live
123user: plain text with digits before colon
";
    let plain_lines = parse_transcript_lines(plain);
    assert_eq!(plain_lines.len(), 3);
    assert_eq!(plain_lines[0].time.as_deref(), Some("00:03:00"));
    assert_eq!(plain_lines[0].speaker.as_deref(), Some("Alice"));
    assert_eq!(plain_lines[1].time.as_deref(), Some("00:04:15"));
    assert_eq!(plain_lines[1].speaker, None);
    assert_eq!(plain_lines[2].speaker, None);
}

/// What a model is given of a line holds no token or password, and all else that was said.
#[test]
fn a_transcripts_line_is_written_for_a_model_without_its_secrets() {
    const TOKEN: &str = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N";
    let written = |speaker: &str, text: String| {
        let line = TranscriptLine {
            time: Some("00:00:01".to_string()),
            speaker: Some(speaker.to_string()),
            text,
        };
        format_transcript_line(7, &line)
    };
    let line = written(
        "Priya Shah",
        format!("Sign in with {TOKEN} and look at L8."),
    );
    assert!(!line.contains(TOKEN), "{line}");
    assert!(
        line.starts_with("L7 [00:00:01] Priya Shah: Sign in with "),
        "{line}"
    );
    assert!(line.ends_with(" and look at L8."), "{line}");
    // The name before the colon is what a value is called here, and nobody who spoke.
    let line = written("Password", "correct-horse-battery".to_string());
    assert!(!line.contains("correct-horse-battery"), "{line}");
}

/// A transcript is read to its end, however many of the remarks it may have it has.
#[test]
fn a_transcript_is_read_to_its_last_remark() {
    let kept: Vec<String> = (1..=MAX_TRANSCRIPT_LINES)
        .map(|number| format!("00:00:01\tAna\tremark {number}"))
        .collect();
    let read = parse_transcript_lines(&kept.join("\n"));
    assert_eq!(read.len(), MAX_TRANSCRIPT_LINES);
    assert_eq!(
        read.last().map(|line| line.text.clone()),
        Some(format!("remark {MAX_TRANSCRIPT_LINES}"))
    );
}

#[test]
fn format_split_and_parse_call_summary_part_answer_cover_all_validation_rules() {
    ou_testkit::trace_everything();
    let lines = vec![
        TranscriptLine {
            time: Some("00:00:01".to_string()),
            speaker: Some("Alice".to_string()),
            text: "Found root cause: connection pool leak in v2.4".to_string(),
        },
        TranscriptLine {
            time: None,
            speaker: None,
            text: "Rolled back deployment to v2.3".to_string(),
        },
        TranscriptLine {
            time: Some("00:02:00".to_string()),
            speaker: Some("Bob".to_string()),
            text: "Will add connection pool metrics tomorrow".to_string(),
        },
    ];
    assert_eq!(
        format_transcript_line(1, &lines[0]),
        "L1 [00:00:01] Alice: Found root cause: connection pool leak in v2.4"
    );
    assert_eq!(
        format_transcript_line(2, &lines[1]),
        "L2 Rolled back deployment to v2.3"
    );

    assert!(split_transcript_into_parts(&[], 100).is_empty());
    let written: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| format_transcript_line(index + 1, line))
        .collect();
    let parts = split_transcript_into_parts(&written, 75);
    assert_eq!(parts.len(), 3);
    assert_eq!(
        parts
            .iter()
            .map(|part| (part.first_line_number, part.lines))
            .collect::<Vec<_>>(),
        [(1, &written[..1]), (2, &written[1..2]), (3, &written[2..])]
    );

    // Invalid JSON / missing braces -> BadData
    assert!(parse_call_summary_part_answer("no json here", &lines, 1..=3).is_err());
    assert!(parse_call_summary_part_answer("{bad json}", &lines, 1..=3).is_err());
    assert!(parse_call_summary_part_answer("} {", &lines, 1..=3).is_err());

    // Valid answer wrapped in prose with numeric & "L" line ids, duplicate/out-of-range ids,
    // confirmed finding with & without citation (uncited downgrades to Hypothesis!), owner trimming
    let raw = r#"Here is the JSON:
    {
      "rootCause": {
        "outcome": "suggested",
        "summary": "  Connection   pool leak in v2.4  ",
        "basis": "stated_on_call",
        "lines": ["L1", 1, "L99", "L0", "bad", true]
      },
      "findings": [
        { "text": "Pool leaked", "kind": "confirmed", "lines": ["l1"] },
        { "text": "Uncited guess", "kind": "confirmed", "lines": [] },
        { "text": "   ", "kind": "confirmed", "lines": ["L1"] }
      ],
      "stepsTried": [{ "text": "Rolled back to v2.3", "lines": [2] }],
      "decisions": [{ "text": "Keep v2.3 until patched", "lines": ["L2"] }],
      "actions": [
        { "text": "Add pool metrics", "owner": "  Bob ", "lines": ["L3"] },
        { "text": "Update runbook", "owner": "  ", "lines": [] }
      ],
      "openQuestions": [{ "text": "Why did CI pass?", "lines": [] }]
    }
    thanks!"#;
    let parsed = parse_call_summary_part_answer(raw, &lines, 1..=3);
    assert!(parsed.is_ok());
    if let Ok(ans) = parsed {
        assert_eq!(ans.root_cause.outcome, "Suggested");
        assert_eq!(ans.root_cause.basis.as_deref(), Some("StatedOnCall"));
        assert_eq!(
            ans.root_cause.summary.as_deref(),
            Some("Connection pool leak in v2.4")
        );
        assert_eq!(ans.root_cause.citations.len(), 1);
        assert_eq!(ans.findings.len(), 2);
        assert_eq!(ans.findings[0].kind, "Confirmed");
        assert_eq!(ans.findings[1].kind, "Hypothesis");
        assert_eq!(ans.actions.len(), 2);
        assert_eq!(ans.actions[0].owner.as_deref(), Some("Bob"));
        assert_eq!(ans.actions[1].owner, None);
    }

    // Root cause without citations or with inferred basis
    let inferred_raw = r#"{
        "rootCause": { "outcome": "suggested", "summary": "Leak", "basis": "inferred", "lines": ["L1"] }
    }"#;
    let inferred = parse_call_summary_part_answer(inferred_raw, &lines, 1..=3);
    assert!(inferred.is_ok_and(|a| a.root_cause.basis.as_deref() == Some("Inferred")));

    let uncited_raw = r#"{
        "rootCause": { "outcome": "suggested", "summary": "Guess", "basis": "inferred", "lines": [] }
    }"#;
    let uncited = parse_call_summary_part_answer(uncited_raw, &lines, 1..=3);
    assert!(uncited.is_ok_and(|a| a.root_cause.outcome == "NotEnoughDiscussion"));
}

#[test]
fn reference_call_summary_output_fallbacks_and_draft_features_cover_all_variants() {
    ou_testkit::trace_everything();
    // Empty transcript
    let empty = reference_call_summary("call-1", "   ");
    assert!(empty.is_ok());
    if let Ok(out) = empty {
        assert_eq!(out.summary_text, "Call transcript summarized.");
        assert_eq!(out.suggested_root_cause, None);
    }

    // Transcript with database keyword -> Suggested root cause
    let with_rc = reference_call_summary("call-2", "Alice: The database connection timed out");
    assert!(with_rc.is_ok());
    if let Ok(out) = with_rc {
        assert!(out.suggested_root_cause.is_some());
    }

    // Transcript without keywords -> NotEnoughDiscussion
    let no_rc = reference_call_summary("call-3", "Everyone joined the call");
    assert!(no_rc.is_ok());
    if let Ok(out) = no_rc {
        assert!(out.suggested_root_cause.is_none());
    }

    // call_summary_v1_to_output fallback priority: decisions -> steps_tried -> default
    let mut v1 = CallSummaryV1 {
        version: CALL_SUMMARY_VERSION,
        run_id: "r1".to_string(),
        generated_at: "2026-01-01T00:00:00Z".to_string(),
        root_cause: CallSummaryRootCause {
            outcome: "NotEnoughDiscussion".to_string(),
            summary: None,
            basis: None,
            citations: Vec::new(),
        },
        findings: Vec::new(),
        steps_tried: vec![CallSummaryPoint {
            text: "Checked logs".to_string(),
            citations: Vec::new(),
        }],
        decisions: vec![CallSummaryPoint {
            text: "Fail over".to_string(),
            citations: Vec::new(),
        }],
        actions: Vec::new(),
        open_questions: Vec::new(),
        lines_read: 1,
        parts_read: 1,
    };
    assert!(call_summary_v1_to_output(&v1).is_ok_and(|o| o.summary_text == "Fail over"));
    v1.decisions.clear();
    assert!(call_summary_v1_to_output(&v1).is_ok_and(|o| o.summary_text == "Checked logs"));

    // All 7 DraftKind variants
    assert_eq!(
        draft_feature(DraftKind::IncidentPostmortem),
        AI_INCIDENT_POSTMORTEM_FEATURE
    );
    assert_eq!(
        draft_feature(DraftKind::IncidentNote(NoteAudience::Public)),
        AI_INCIDENT_PUBLIC_NOTE_FEATURE
    );
    assert_eq!(
        draft_feature(DraftKind::IncidentNote(NoteAudience::Internal)),
        AI_INCIDENT_INTERNAL_NOTE_FEATURE
    );
    assert_eq!(
        draft_feature(DraftKind::EpisodePostmortem),
        AI_INCIDENT_EPISODE_POSTMORTEM_FEATURE
    );
    assert_eq!(
        draft_feature(DraftKind::AlertNote),
        AI_ALERT_INTERNAL_NOTE_FEATURE
    );
    assert_eq!(
        draft_feature(DraftKind::ScheduledMaintenanceNote(NoteAudience::Public)),
        AI_SCHEDULED_MAINTENANCE_PUBLIC_NOTE_FEATURE
    );
    assert_eq!(
        draft_feature(DraftKind::ScheduledMaintenanceNote(NoteAudience::Internal)),
        AI_SCHEDULED_MAINTENANCE_INTERNAL_NOTE_FEATURE
    );
}
